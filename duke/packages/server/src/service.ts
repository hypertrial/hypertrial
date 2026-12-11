import Database from 'better-sqlite3';
import { randomUUID } from 'node:crypto';
import { mkdirSync, chmodSync, realpathSync } from 'node:fs';
import { join } from 'node:path';
import { imageBuildResultSchema, validateBridgeResult, type ApiKeyStatus, type NeedsList, type OperationReceipt, type Project, type ReadinessCheck, type RunnerStatus, type Settings, type Snapshot, type SystemStatus } from '@hypertrial/contracts';
import { MentatBridge, MentatError } from './bridge.js';
import { inspectRepository } from './git.js';
import { deriveNeeds } from './needs.js';

const now = () => new Date().toISOString();
const runnerReadiness: Record<RunnerStatus['state'], ReadinessCheck['status']> = { running: 'ready', stopped: 'missing', missing: 'missing', drift: 'error', error: 'error' };
export class ServiceError extends Error { constructor(message: string, public status = 400) { super(message); } }
export interface ServiceOptions { dataDir: string; mentatBin: string; bridge?: MentatBridge }

// Duke stores its own records (projects, settings) in one SQLite table. Mentat owns every runner and image fact.
export class DukeService {
  readonly db: Database.Database;
  readonly bridge: MentatBridge;
  readonly dataDir: string;
  private systemCache?: { at: number; value: Promise<SystemStatus> };
  private systemLast?: SystemStatus; private systemError?: string;
  private listeners = new Set<(revision: number) => void>();
  private revision = 0;
  private refreshTimer?: ReturnType<typeof setTimeout>;
  private polling = new Map<string, ReturnType<typeof setTimeout>>();
  private closed = false;
  private readonly owner = randomUUID();
  constructor(options: ServiceOptions) {
    mkdirSync(options.dataDir, { recursive: true, mode: 0o700 });
    this.dataDir = realpathSync(options.dataDir);
    chmodSync(this.dataDir, 0o700);
    this.db = new Database(join(this.dataDir, 'duke.sqlite')); chmodSync(join(this.dataDir, 'duke.sqlite'), 0o600);
    this.db.pragma('journal_mode = WAL'); this.db.pragma('busy_timeout = 5000');
    this.db.exec('CREATE TABLE IF NOT EXISTS records (kind TEXT NOT NULL, id TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(kind,id))');
    try {
      this.db.transaction(() => {
        const previous = this.get<{ pid: number }>('runtime', 'owner');
        if (previous) {
          let alive = true;
          try { process.kill(previous.pid, 0); } catch (error) { if ((error as NodeJS.ErrnoException).code === 'ESRCH') alive = false; }
          if (alive) throw new ServiceError(`Duke is already using this data directory (process ${previous.pid}). Stop that service before starting another.`, 409);
        }
        this.put('runtime', 'owner', { pid: process.pid, nonce: this.owner });
      }).immediate();
    } catch (error) { this.db.close(); throw error; }
    this.bridge = options.bridge ?? new MentatBridge(options.mentatBin, join(this.dataDir, 'assurance'));
    this.bridge.on('connected', () => this.changed());
    this.bridge.on('disconnected', () => this.changed());
  }
  get<T>(kind: string, id: string): T | undefined { const row = this.db.prepare('SELECT value FROM records WHERE kind=? AND id=?').get(kind, id) as { value: string } | undefined; return row ? JSON.parse(row.value) : undefined; }
  all<T>(kind: string): T[] { return (this.db.prepare('SELECT value FROM records WHERE kind=? ORDER BY rowid').all(kind) as { value: string }[]).map(row => JSON.parse(row.value)); }
  put(kind: string, id: string, value: unknown) { this.db.prepare('INSERT OR REPLACE INTO records VALUES (?,?,?)').run(kind, id, JSON.stringify(value)); }
  // Stored settings may carry keys from older builds; only the current ones are read.
  settings(): Settings { const stored = this.get<Partial<Settings>>('settings', 'settings') ?? {}; return { theme: stored.theme ?? 'system' }; }
  updateSettings(input: Partial<Settings>) { const result = { ...this.settings(), ...input }; this.put('settings', 'settings', result); this.changed(); return result; }
  private changed() { if (this.closed || this.refreshTimer) return; this.refreshTimer = setTimeout(() => { this.refreshTimer = undefined; this.revision++; for (const listener of this.listeners) listener(this.revision); }, 80); }
  subscribe(listener: (revision: number) => void) { this.listeners.add(listener); listener(this.revision); return () => this.listeners.delete(listener); }
  // Cached for five seconds. Runner operations clear the cache when they change the runner.
  system(): Promise<SystemStatus> {
    if (!this.systemCache || Date.now() - this.systemCache.at >= 5000) {
      const value = this.bridge.call('system.status').then(result => {
        const status = validateBridgeResult('system.status', result) as SystemStatus;
        this.systemLast = status; this.systemError = undefined;
        return status;
      });
      this.systemCache = { at: Date.now(), value };
      value.catch(error => { this.systemError = (error as Error).message; if (this.systemCache?.value === value) this.systemCache = undefined; });
    }
    return this.systemCache.value;
  }
  private async startOperation(method: 'runner.start' | 'runner.image.build', params: { operationId: string } & Record<string, unknown>) {
    this.systemCache = undefined;
    try {
      const started = validateBridgeResult(method, await this.bridge.call(method, params));
      if (started.operationId !== params.operationId) throw new Error('Operation identity changed.');
      this.followOperation(params.operationId); return started;
    } catch (error) {
      // Mentat refuses a second runner or image operation and names the one in progress, so Duke attaches to it.
      if (error instanceof MentatError && error.code === 'conflict' && error.operationId) { this.followOperation(error.operationId); return { operationId: error.operationId }; }
      throw error;
    }
  }
  startRunner(recreate: boolean) { return this.startOperation('runner.start', { operationId: randomUUID(), recreate }); }
  async stopRunner() {
    this.systemCache = undefined;
    const status = validateBridgeResult('runner.stop', await this.bridge.call('runner.stop')) as RunnerStatus;
    this.changed(); return status;
  }
  // The image is built at the repository's current HEAD, which the project record keeps.
  async buildImage(id: string) {
    const project = this.project(id), info = await inspectRepository(project.path);
    this.put('project', project.id, { ...project, branch: info.branch, baseRevision: info.baseRevision }); this.changed();
    return this.startOperation('runner.image.build', { operationId: randomUUID(), repo: project.path, revision: info.baseRevision });
  }
  async setApiKey(key: string) {
    const result = validateBridgeResult('settings.setApiKey', await this.bridge.call('settings.setApiKey', { key })) as ApiKeyStatus;
    this.systemCache = undefined;
    return result;
  }
  async clearApiKey() {
    const result = validateBridgeResult('settings.clearApiKey', await this.bridge.call('settings.clearApiKey')) as ApiKeyStatus;
    this.systemCache = undefined;
    return result;
  }
  // A receipt that fails the schema is reported as incomplete with its reason, never as a silent stop.
  private async receipt(operationId: string): Promise<OperationReceipt> {
    const raw = await this.bridge.call('operation.get', { operationId });
    let receipt: OperationReceipt;
    try {
      receipt = validateBridgeResult('operation.get', raw) as OperationReceipt;
      if (receipt.kind === 'runner.image.build' && receipt.status === 'completed') receipt.result = imageBuildResultSchema.parse(receipt.result);
    } catch (error) {
      const kind = typeof (raw as { kind?: unknown } | null)?.kind === 'string' ? (raw as { kind: string }).kind : undefined;
      return { operationId, kind, status: 'incomplete', error: `Mentat returned an invalid operation receipt. ${(error as Error).message}`.slice(0, 500) };
    }
    if (receipt.operationId !== operationId) throw new Error('Operation identity changed.');
    return receipt;
  }
  // Only runner and image operations are answered: those in progress, or receipts of those kinds.
  async operation(operationId: string) {
    const receipt = await this.receipt(operationId);
    const inProgress = this.systemLast?.operations?.runner === operationId || this.systemLast?.operations?.image?.operationId === operationId;
    if (!inProgress && !receipt.kind?.startsWith('runner.')) throw new ServiceError('Operation not found.', 404);
    return receipt;
  }
  // Progress is published as revisions, so open browsers refresh the Setup view when an operation advances.
  // A failed read backs off (capped at 30 s) and keeps following, since the bridge may be restarting.
  private followOperation(operationId: string, status = '', delay = 1000) {
    if (this.closed || this.polling.has(operationId)) return;
    const timer = setTimeout(async () => {
      this.polling.delete(operationId);
      if (this.closed) return;
      try {
        const receipt = await this.receipt(operationId);
        if (receipt.status !== status) this.changed();
        if (['running', 'cancel_requested'].includes(receipt.status)) this.followOperation(operationId, receipt.status);
        else { this.systemCache = undefined; this.changed(); }
      } catch {
        if (!this.closed) { this.systemCache = undefined; this.changed(); this.followOperation(operationId, status, Math.min(delay * 2, 30000)); }
      }
    }, delay);
    this.polling.set(operationId, timer);
  }
  async snapshot(): Promise<Snapshot> {
    const readiness = await this.readinessChecks();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    return { projects: this.all<Project>('project'), readiness, settings: this.settings(), revision: this.revision };
  }
  // Needs you: the inbox is derived from readiness, which Duke reads from Mentat on every call.
  async needs(): Promise<NeedsList> {
    const readiness = await this.readinessChecks();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    return deriveNeeds({ projects: this.all<Project>('project'), readiness });
  }
  // Settings' checks. The runner reads its last known status and refreshes it in the background; a first read waits briefly at most.
  private async readinessChecks(): Promise<ReadinessCheck[]> {
    const mentat = await this.mentatBridge();
    const pending = this.system().catch(() => undefined);
    const status = this.systemLast ?? await Promise.race([pending, new Promise<undefined>(resolve => setTimeout(resolve, 500))]);
    const runner: ReadinessCheck = status
      ? { id: 'runner', label: 'Runner', status: runnerReadiness[status.runner.state], detail: status.runner.detail, next: status.runner.next }
      : { id: 'runner', label: 'Runner', status: 'unknown', detail: `Runner status is unavailable. ${this.systemError ?? ''}`.trim() };
    return [{ id: 'mentat', label: 'Mentat Bridge', status: mentat.ready ? 'ready' : 'missing', detail: mentat.detail }, runner];
  }
  // Initializes the bridge; a failure is the Mentat check's detail, not an error.
  private async mentatBridge(): Promise<{ ready: boolean; detail: string }> {
    try { await this.bridge.call('initialize'); return { ready: true, detail: 'Paired Mentat bridge connected.' }; }
    catch (error) { return { ready: false, detail: (error as Error).message }; }
  }
  private project(id: string) { const result = this.get<Project>('project', id); if (!result) throw new ServiceError('Repository not found.', 404); return result; }
  // Registers a local Git repository by its path. Adding the same repository again returns the existing project.
  async addProject(path: string) {
    const info = await inspectRepository(path);
    const existing = this.all<Project>('project').find(project => project.path === info.path); if (existing) return existing;
    const project: Project = { id: randomUUID(), ...info, createdAt: now() };
    this.put('project', project.id, project); this.changed(); return project;
  }
  // Removes Duke's record of the project. The repository on disk is not touched.
  removeProject(id: string) {
    this.project(id);
    this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('project', id); this.changed();
  }
  close() {
    if (this.closed) return; this.closed = true;
    if (this.refreshTimer) clearTimeout(this.refreshTimer);
    for (const timer of this.polling.values()) clearTimeout(timer);
    this.bridge.close();
    if (this.get<{ nonce: string }>('runtime', 'owner')?.nonce === this.owner) this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('runtime', 'owner');
    this.db.close();
  }
}
