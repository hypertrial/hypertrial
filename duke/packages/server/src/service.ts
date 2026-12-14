import Database from 'better-sqlite3';
import { randomUUID } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, realpathSync } from 'node:fs';
import { execFile } from 'node:child_process';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { defaultAuditBudget, validateBridgeResult, type ApiKeyStatus, type AuditBudget, type AuditDetail, type AuditListItem, type AuditStatus, type AuditEvent, type AuditSummary, type CasEditInput, type CommitDecisionInput, type CreateAuditInput, type NeedsList, type OperationReceipt, type PrepareDecisionInput, type ProofTemplate, type ProofToolStatus, type Project, type ReadinessCheck, type RunnerStatus, type Settings, type Snapshot, type SystemStatus } from '@hypertrial/contracts';
import { CoreBridge, CoreError, CoreNotSent } from './bridge.js';
import { inspectRepository, RepositoryError } from './git.js';
import { auditNeedIds, auditOfNeed, deriveNeeds, needSignature } from './needs.js';

const now = () => new Date().toISOString();
const runnerReadiness: Record<RunnerStatus['state'], ReadinessCheck['status']> = { running: 'ready', stopped: 'missing', missing: 'missing', drift: 'error', error: 'error' };
export class ServiceError extends Error { constructor(message: string, public status = 400) { super(message); } }
// A preflight step that Hypertrial reported as not completed. Its message is the operation's own error text.
class PreflightError extends Error {}
// A proof tool's checker image is a setup item until it is built; its Settings row builds it.
const proofImageCheck = (name: string, tool?: ProofToolStatus): ReadinessCheck => {
  const id = `${name.toLowerCase()}-image`, label = `${name} Image`;
  if (!tool) return { id, label, status: 'unknown', detail: `${name} image status is unavailable.` };
  if (tool.imageId) return { id, label, status: 'ready', detail: `${name} image is built.`, next: tool.next };
  return { id, label, status: 'missing', detail: tool.detail ?? `The ${name} image is not built. Build it in Settings.`, next: tool.next };
};
const auditBusy = () => new ServiceError('Another audit is already running. Wait for it to finish.', 409);
const execFileAsync = promisify(execFile);
const revealInFinder = async (path: string) => { await execFileAsync('open', ['-R', path]); };
// A status that a live run is still working toward. With no live run in Duke it reads as interrupted, so it can be resumed.
const runningStatuses: AuditStatus[] = ['drafting_cas', 'deriving_fas', 'verifying'];
// Failed reads are retried this many times, then tracking ends, so a run Hypertrial no longer answers does not hold the reservation forever.
const MAX_FOLLOW_FAILURES = 10;
// A preparation step that has not finished by then is given up, so its reservation is released.
const PREPARE_STEP_LIMIT_MS = 30 * 60 * 1000;
const pause = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));
export interface ServiceOptions { dataDir: string; coreBin: string; bridge?: CoreBridge; reveal?: (path: string) => Promise<void> }

// Duke stores its own records (projects, settings) in one SQLite table. Hypertrial owns every runner fact.
export class DukeService {
  readonly db: Database.Database;
  readonly bridge: CoreBridge;
  readonly dataDir: string;
  private systemCache?: { at: number; value: Promise<SystemStatus> };
  private systemLast?: SystemStatus;
  private listeners = new Set<(revision: number) => void>();
  private revision = 0;
  private refreshTimer?: ReturnType<typeof setTimeout>;
  private polling = new Map<string, ReturnType<typeof setTimeout>>();
  private closed = false;
  // The one audit run Duke follows, from its request until its end. Hypertrial also runs one audit at a time.
  // preparing names the step Duke is taking before it asks Hypertrial to run the audit.
  private auditRun?: { auditId: string; operationId: string; preparing?: string };
  // The last preparation's failure, in the operation's own words. A later successful preparation clears it.
  private preflightError?: string;
  // The last run error of each audit, in the words Hypertrial gave. A run that starts clears it, and so does deleting the audit.
  private runErrors = new Map<string, string>();
  readonly reveal: (path: string) => Promise<void>;
  private auditTimer?: ReturnType<typeof setTimeout>;
  private auditListeners = new Set<(event: AuditEvent) => void>();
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
    this.bridge = options.bridge ?? new CoreBridge(options.coreBin, join(this.dataDir, 'assurance'));
    this.reveal = options.reveal ?? revealInFinder;
    this.bridge.on('connected', () => this.changed());
    this.bridge.on('disconnected', () => this.changed());
  }
  get<T>(kind: string, id: string): T | undefined { const row = this.db.prepare('SELECT value FROM records WHERE kind=? AND id=?').get(kind, id) as { value: string } | undefined; return row ? JSON.parse(row.value) : undefined; }
  all<T>(kind: string): T[] { return (this.db.prepare('SELECT value FROM records WHERE kind=? ORDER BY rowid').all(kind) as { value: string }[]).map(row => JSON.parse(row.value)); }
  put(kind: string, id: string, value: unknown) { this.db.prepare('INSERT OR REPLACE INTO records VALUES (?,?,?)').run(kind, id, JSON.stringify(value)); }
  // Stored settings may carry keys from older builds; only the current ones are read.
  settings(): Settings { const stored = this.get<Partial<Settings>>('settings', 'settings') ?? {}; return { theme: stored.theme ?? 'system', ...(stored.workspace !== undefined && { workspace: stored.workspace }), ...(stored.density !== undefined && { density: stored.density }), ...(stored.sidebarCollapsed !== undefined && { sidebarCollapsed: stored.sidebarCollapsed }), ...(stored.navigationWidth !== undefined && { navigationWidth: stored.navigationWidth }), ...(stored.inspectorWidth !== undefined && { inspectorWidth: stored.inspectorWidth }), ...(stored.auditDefaults !== undefined && { auditDefaults: stored.auditDefaults }) }; }
  updateSettings(input: Partial<Settings>) { const result = { ...this.settings(), ...input }; this.put('settings', 'settings', result); this.changed(); return result; }
  private changed() { if (this.closed || this.refreshTimer) return; this.refreshTimer = setTimeout(() => { this.refreshTimer = undefined; this.revision++; for (const listener of this.listeners) listener(this.revision); }, 80); }
  subscribe(listener: (revision: number) => void) { this.listeners.add(listener); listener(this.revision); return () => this.listeners.delete(listener); }
  // Cached for five seconds. Runner operations clear the cache when they change the runner.
  system(): Promise<SystemStatus> {
    if (!this.systemCache || Date.now() - this.systemCache.at >= 5000) {
      const value = this.bridge.call('system.status').then(result => {
        const status = validateBridgeResult('system.status', result) as SystemStatus;
        this.systemLast = status;
        return status;
      });
      this.systemCache = { at: Date.now(), value };
      value.catch(error => { console.error(error); if (this.systemCache?.value === value) this.systemCache = undefined; });
    }
    return this.systemCache.value;
  }
  async startRunner(recreate: boolean) { return this.startOperation('runner.start', { recreate }); }
  async buildImage(template: ProofTemplate) { return this.startOperation('runner.image.build', { template }); }
  // Hypertrial refuses a second runner operation and names the one in progress, so Duke attaches to it.
  private async startOperation(method: 'runner.start' | 'runner.image.build', params: Record<string, unknown>) {
    const operationId = randomUUID();
    this.systemCache = undefined;
    try {
      const started = validateBridgeResult(method, await this.bridge.call(method, { ...params, operationId }));
      if (started.operationId !== operationId) throw new Error('Operation identity changed.');
      this.followOperation(operationId); return started;
    } catch (error) {
      if (error instanceof CoreError && error.code === 'conflict' && error.operationId) { this.followOperation(error.operationId); return { operationId: error.operationId }; }
      throw error;
    }
  }
  async stopRunner() {
    this.systemCache = undefined;
    const status = validateBridgeResult('runner.stop', await this.bridge.call('runner.stop')) as RunnerStatus;
    this.changed(); return status;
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
      // A completed runner.start carries the runner status, the shape runner.stop returns.
      if (receipt.kind === 'runner.start' && receipt.status === 'completed') receipt.result = validateBridgeResult('runner.stop', receipt.result);
      if (receipt.kind === 'runner.image.build' && receipt.status === 'completed') receipt.result = validateBridgeResult('image.build', receipt.result);
    } catch (error) {
      const kind = typeof (raw as { kind?: unknown } | null)?.kind === 'string' ? (raw as { kind: string }).kind : undefined;
      return { operationId, kind, status: 'incomplete', error: `Hypertrial returned an invalid operation receipt. ${(error as Error).message}`.slice(0, 500) };
    }
    if (receipt.operationId !== operationId) throw new Error('Operation identity changed.');
    return receipt;
  }
  // Duke starts only runner.start and runner.image.build, so only their receipts are answered.
  async operation(operationId: string) {
    const receipt = await this.receipt(operationId);
    if (receipt.kind !== 'runner.start' && receipt.kind !== 'runner.image.build') throw new ServiceError('Operation not found.', 404);
    return receipt;
  }
  // Progress is published as revisions, so open browsers refresh the Setup view when an operation advances.
  // A refusal ends following. Another failure may be a restart: it backs off (capped at 30 s) and is retried up to MAX_FOLLOW_FAILURES.
  private followOperation(operationId: string, status = '', delay = 1000, failures = 0) {
    if (this.closed || this.polling.has(operationId)) return;
    const timer = setTimeout(async () => {
      this.polling.delete(operationId);
      if (this.closed) return;
      try {
        const receipt = await this.receipt(operationId);
        if (receipt.status !== status) this.changed();
        if (['running', 'cancel_requested'].includes(receipt.status)) this.followOperation(operationId, receipt.status);
        else { this.systemCache = undefined; this.changed(); }
      } catch (error) {
        if (this.closed) return;
        this.systemCache = undefined; this.changed();
        if (!(error instanceof CoreError) && failures + 1 < MAX_FOLLOW_FAILURES) this.followOperation(operationId, status, Math.min(delay * 2, 30000), failures + 1);
      }
    }, delay);
    this.polling.set(operationId, timer);
  }
  // Audits belong to Hypertrial. Duke passes each request on and keeps no audit state; it follows the one live run to publish its progress.
  refs(projectId: string) { return this.bridge.call('repo.refs', { repo: this.project(projectId).path }); }
  async projectAudits(projectId: string): Promise<{ audits: AuditListItem[] }> {
    this.project(projectId);
    return { audits: (await this.listAudits()).filter(audit => audit.projectId === projectId) };
  }
  async createAudit(projectId: string, input: CreateAuditInput) {
    const { path } = this.project(projectId);
    if (input.priorAuditId && (await this.registeredAudit(input.priorAuditId)).repo !== path) {
      throw new ServiceError('Choose a prior audit from this project.', 400);
    }
    const audit = await this.bridge.call('audit.create', { ...input, repo: path, budget: { ...defaultAuditBudget, ...this.settings().auditDefaults, ...input.budget } });
    this.changed(); return audit;
  }
  async audit(auditId: string) { return this.presented(await this.bridge.call('audit.get', { auditId }) as AuditDetail); }
  // A run with no live run in Duke reads as interrupted: the process that ran it is gone. A reserved run is live, and while Duke prepares it, it names the step.
  // The stored status it was interrupted in is kept as the detail's meter.resumeFrom, which names the stage it stopped at.
  private presented<T extends Pick<AuditSummary, 'id' | 'status' | 'holdAction' | 'needsRecheck'> & { meter?: AuditDetail['meter'] }>(audit: T): T & { preparing?: string; runError?: string } {
    const runError = this.runErrors.get(audit.id);
    const shown: T & { runError?: string } = runError ? { ...audit, runError } : audit;
    if (this.auditRun?.auditId === audit.id) return this.auditRun.preparing ? { ...shown, preparing: this.auditRun.preparing } : shown;
    if (audit.needsRecheck && audit.status === 'drafting_cas') return shown;
    if (!runningStatuses.includes(audit.status)) return shown;
    return { ...shown, status: 'interrupted', holdAction: 'resume', ...(audit.meter ? { meter: { ...audit.meter, resumeFrom: audit.status } } : {}) };
  }
  // Hypertrial lists every audit. Duke keeps those of registered projects and numbers them per project. A number is stored when first seen, in creation order, from a counter that only goes up, so a deleted audit's number is never handed out again.
  private async listAudits(): Promise<AuditListItem[]> {
    const { audits }: { audits: AuditSummary[] } = validateBridgeResult('audit.list', await this.bridge.call('audit.list'));
    const listed: AuditListItem[] = [];
    for (const project of this.all<Project>('project')) {
      const mine = audits.filter(audit => audit.repo === project.path).sort((a, b) => Date.parse(a.created) - Date.parse(b.created));
      for (const audit of mine) {
        let number = this.get<number>('audit-number', audit.id);
        if (number === undefined) {
          number = (this.get<number>('audit-counter', project.path) ?? 0) + 1;
          this.put('audit-number', audit.id, number);
          this.put('audit-counter', project.path, number);
        }
        listed.push({ ...this.presented(audit), projectId: project.id, number });
      }
    }
    return listed;
  }
  async audits(): Promise<{ audits: AuditListItem[] }> { return { audits: await this.listAudits() }; }
  // Deleting removes an audit Hypertrial keeps unpublished and not running. Its number stays retired, and its dismissals go with it.
  async deleteAudit(auditId: string) {
    // Hypertrial does not see a run Duke is still preparing, so Duke refuses the delete itself.
    if (this.auditRun?.auditId === auditId) throw new ServiceError('This audit is running or being prepared, so it cannot be deleted.', 409);
    await this.bridge.call('audit.delete', { auditId });
    this.db.prepare("DELETE FROM records WHERE kind='audit-number' AND id=?").run(auditId);
    this.clearDismissals(auditId);
    this.db.prepare("DELETE FROM records WHERE kind='review-progress' AND id LIKE ? ESCAPE '\\'").run(`${auditId.replace(/[\\%_]/g, '\\$&')}/%`);
    this.runErrors.delete(auditId);
    this.changed();
  }
  // A dismissal holds only for the state it was made in. A new run, edit or decision on the audit clears it.
  private clearDismissals(auditId: string) {
    for (const id of auditNeedIds(auditId)) this.db.prepare("DELETE FROM records WHERE kind='dismissal' AND id=?").run(id);
  }
  // The exported page of a published report. Its path is absent until the report is published and exported.
  async reportPath(auditId: string) {
    const path = (await this.audit(auditId)).report?.htmlPath;
    if (!path || !existsSync(path)) throw new ServiceError('This audit has no exported report.', 404);
    return path;
  }
  async revealReport(auditId: string) { await this.reveal(await this.reportPath(auditId)); }
  // The top two levels of the revision's tree, for the scope picker.
  tree(projectId: string, revision: string) { return this.bridge.call('repo.tree', { repo: this.project(projectId).path, revision }); }
  // Questions about the audit. Hypertrial refuses one while a run is live or the budget is used up, with a conflict.
  chat(auditId: string, message: string) { return this.bridge.call('chat.send', { auditId, message }); }
  chatHistory(auditId: string) { return this.bridge.call('chat.history', { auditId }); }
  // The reservation is taken before the first await, so a second request in the meantime is refused too.
  // Duke makes this Mac ready in the background first, so the request returns at once with the run's operation ID.
  async runAudit(auditId: string) {
    if (this.auditRun) throw auditBusy();
    const run = { auditId, operationId: randomUUID(), preparing: 'Checking the runner' };
    this.auditRun = run;
    this.changed();
    void this.prepareAndRun(run);
    return { operationId: run.operationId };
  }
  // A failed preparation ends the reservation and is kept as the setup need. Once prepared, the audit is run.
  private async prepareAndRun(run: { auditId: string; operationId: string; preparing?: string }) {
    try {
      await this.prepare(run);
      this.preflightError = undefined;
    } catch (error) {
      if (this.closed) return;
      if (!(error instanceof PreflightError)) console.error(error);
      this.preflightError = error instanceof PreflightError ? error.message : 'Duke could not make this Mac ready. Try again in a moment.';
      this.endAuditRun(run.operationId);
      return;
    }
    // Preparing stays set until audit.run is answered, so the audit is never shown as interrupted in between.
    run.preparing = 'Starting the audit';
    this.changed();
    await this.startRun(run);
  }
  // Starts the runner if it is not running, then builds each proof image that is missing. Each step is an existing operation, awaited here, and the Mac is read again after it.
  private async prepare(run: { preparing?: string }) {
    const step = (preparing: string) => { run.preparing = preparing; this.changed(); };
    if ((await this.system()).runner.state !== 'running') {
      step('Starting the runner');
      await this.finishOperation((await this.startRunner(false)).operationId, 'runner.start', 'The runner did not start.');
      const runner = (await this.system()).runner;
      if (runner.state !== 'running') throw new PreflightError(runner.detail || 'The runner did not start.');
    }
    for (const [template, label] of [['lean', 'Lean'], ['z3', 'Z3']] as const) {
      if ((await this.system())[template].imageId) continue;
      step(`Building the ${label} image`);
      await this.finishOperation((await this.buildImage(template)).operationId, 'runner.image.build', `The ${label} image did not build.`);
      if (!(await this.system())[template].imageId) throw new PreflightError(`The ${label} image is still not built.`);
    }
  }
  // Waits for a runner operation Duke started to complete. Its receipt must be of the kind the step asked for, since Hypertrial attaches Duke to whatever operation is in progress.
  // A failed read is retried with backoff, as followOperation does, and the step ends after PREPARE_STEP_LIMIT_MS.
  private async finishOperation(operationId: string, kind: 'runner.start' | 'runner.image.build', fallback: string) {
    const deadline = Date.now() + PREPARE_STEP_LIMIT_MS;
    let failures = 0;
    for (;;) {
      if (this.closed) throw new ServiceError('The local service is stopping.', 503);
      let receipt: OperationReceipt;
      try {
        receipt = await this.receipt(operationId);
      } catch (error) {
        if (error instanceof CoreError || ++failures >= MAX_FOLLOW_FAILURES) throw new PreflightError(fallback);
        await pause(Math.min(1000 * 2 ** failures, 30000));
        continue;
      }
      failures = 0;
      if (!['completed', 'running', 'cancel_requested'].includes(receipt.status)) throw new PreflightError(receipt.error?.slice(0, 500) || fallback);
      if (receipt.kind !== kind) throw new PreflightError('Hypertrial is busy with another operation. Try again when it finishes.');
      if (receipt.status === 'completed') { this.systemCache = undefined; return; }
      if (Date.now() > deadline) throw new PreflightError(`${fallback} It took longer than 30 minutes.`);
      await pause(1000);
    }
  }
  // Asks Hypertrial to run the reserved audit. A conflict names the run that holds the core, which Duke follows. A refusal is kept as the audit's run error;
  // an unsent request ends the reservation without one. A lost reply keeps the operation followed.
  private async startRun(run: { auditId: string; operationId: string; preparing?: string }) {
    let started: { operationId: string };
    try {
      started = await this.bridge.call('audit.run', { operationId: run.operationId, auditId: run.auditId });
    } catch (error) {
      if (!(error instanceof CoreError && error.code === 'conflict')) console.error(error);
      if (error instanceof CoreError && error.code === 'conflict' && error.operationId && error.auditId) {
        this.auditRun = { auditId: error.auditId, operationId: error.operationId };
        this.followAudit(error.auditId, error.operationId, 0, { key: '' });
        this.changed();
      } else if (error instanceof CoreError) {
        this.runErrors.set(run.auditId, error.message.slice(0, 500) || 'Hypertrial did not start the audit.');
        this.endAuditRun(run.operationId);
      } else if (error instanceof CoreNotSent) {
        this.endAuditRun(run.operationId);
      } else {
        run.preparing = undefined;
        this.changed();
        this.followAudit(run.auditId, run.operationId, 0, { key: '' });
      }
      return;
    }
    if (started.operationId !== run.operationId) { this.endAuditRun(run.operationId); console.error(new Error('Operation identity changed.')); return; }
    run.preparing = undefined;
    this.runErrors.delete(run.auditId);
    this.clearDismissals(run.auditId);
    this.followAudit(run.auditId, run.operationId, 0, { key: '' });
    this.changed();
  }
  async cancelAudit(auditId: string) { const audit = await this.bridge.call('audit.cancel', { auditId }); this.changed(); return audit; }
  async setAuditBudget(auditId: string, budget: AuditBudget) { const audit = await this.bridge.call('audit.setBudget', { auditId, budget }); this.changed(); return audit; }
  // These reads are scoped to audits belonging to registered projects before forwarding.
  private async registeredAudit(auditId: string) {
    const audit = await this.bridge.call('audit.get', { auditId }) as AuditDetail;
    if (audit.id !== auditId || !this.all<Project>('project').some(project => project.path === audit.repo)) throw new ServiceError('Audit not found.', 404);
    return audit;
  }
  async reportView(auditId: string, query: { digest: string; offset: number; limit: number }) { await this.registeredAudit(auditId); return this.bridge.call('report.view', { auditId, ...query }); }
  async reportEvidence(auditId: string, query: { digest: string; run: string }) { await this.registeredAudit(auditId); return this.bridge.call('report.evidence', { auditId, ...query }); }
  // A replay stores a Replay record under its run, so it emits a change like the other writes.
  async reportReplay(auditId: string, query: { digest: string; run: string }) { await this.registeredAudit(auditId); const replay = await this.bridge.call('report.replay', { auditId, ...query }); this.changed(); return replay; }
  async sourceExcerpt(auditId: string, query: { digest: string; path: string; first: number; last: number }) { await this.registeredAudit(auditId); return this.bridge.call('source.excerpt', { auditId, ...query }); }
  async casHistory(auditId: string) { await this.registeredAudit(auditId); return this.bridge.call('cas.history', { auditId }); }
  async auditProgress(auditId: string) { await this.registeredAudit(auditId); return this.bridge.call('audit.progress', { auditId }); }
  private async progressKey(auditId: string, kind: 'cas' | 'report', digest: string) {
    const audit = await this.registeredAudit(auditId);
    // Core verifies its head pointers on audit.get. Only historical digests need a second membership check.
    if (kind === 'cas' && digest !== audit.head.cas) await this.bridge.call('cas.get', { auditId, digest });
    if (kind === 'report' && digest !== audit.head.report) await this.bridge.call('report.view', { auditId, digest, offset: 0, limit: 1 });
    return `${auditId}/${kind}/${digest}`;
  }
  async reviewProgress(auditId: string, kind: 'cas' | 'report', digest: string) {
    const key = await this.progressKey(auditId, kind, digest);
    return this.get<{ reviewed: string[]; selected: string | null }>('review-progress', key) ?? { reviewed: [], selected: null };
  }
  async updateReviewProgress(auditId: string, kind: 'cas' | 'report', digest: string, patch: { selected?: string | null; item?: string; reviewed?: boolean }) {
    const key = await this.progressKey(auditId, kind, digest);
    const result = this.db.transaction(() => {
      const current = this.get<{ reviewed: string[]; selected: string | null }>('review-progress', key) ?? { reviewed: [], selected: null };
      const reviewed = new Set(current.reviewed);
      if (patch.item !== undefined) { if (patch.reviewed) reviewed.add(patch.item); else reviewed.delete(patch.item); }
      const next = { reviewed: [...reviewed], selected: patch.selected === undefined ? current.selected : patch.selected };
      this.put('review-progress', key, next);
      return next;
    }).immediate();
    // A personal review marker is not a workspace revision. Broadcasting it
    // would refresh every audit and its evidence on each navigation click.
    return result;
  }
  inventory(auditId: string, offset: number, limit: number) { return this.bridge.call('inventory.get', { auditId, offset, limit }); }
  record(auditId: string, digest: string) { return this.bridge.call('record.get', { auditId, digest }); }
  cas(auditId: string, digest?: string) { return this.bridge.call('cas.get', { auditId, digest }); }
  async editCas(auditId: string, input: CasEditInput) { const view = await this.bridge.call('cas.edit', { auditId, ...input }); this.clearDismissals(auditId); this.changed(); return view; }
  prepareDecision(auditId: string, input: PrepareDecisionInput) { return this.bridge.call('decision.prepare', { auditId, ...input }); }
  // The commit token is a secret: it goes to Hypertrial and is neither logged nor stored by Duke.
  async commitDecision(input: CommitDecisionInput) { const audit = await this.bridge.call('decision.commit', input); this.clearDismissals(audit.id); this.changed(); return audit; }
  subscribeAudit(listener: (event: AuditEvent) => void) { this.auditListeners.add(listener); return () => this.auditListeners.delete(listener); }
  private publishAudit(event: AuditEvent) { for (const listener of this.auditListeners) listener(event); this.changed(); }
  // Polls every two seconds while the run is live. A status or meter change is published, and so is the end of the run.
  // A refusal means Hypertrial no longer knows the run. Any other failure may be a restart, so it is retried with backoff; after MAX_FOLLOW_FAILURES tracking ends and listeners refetch.
  private followAudit(auditId: string, operationId: string, wait: number, last: { key: string; status?: AuditStatus }, failures = 0) {
    if (this.closed) return;
    this.auditTimer = setTimeout(async () => {
      this.auditTimer = undefined;
      if (this.closed) return;
      try {
        const receipt = await this.receipt(operationId);
        if (receipt.status === 'failed') this.runErrors.set(auditId, receipt.error?.slice(0, 500) || 'The audit run failed.');
        const audit = await this.audit(auditId);
        const key = JSON.stringify([audit.status, audit.meter]);
        const live = receipt.status === 'running' || receipt.status === 'cancel_requested';
        if (key !== last.key || !live) this.publishAudit({ auditId, status: audit.status });
        if (live) this.followAudit(auditId, operationId, 2000, { key, status: audit.status });
        else this.endAuditRun(operationId);
      } catch (error) {
        if (this.closed) return;
        if (error instanceof CoreError) { this.endAuditRun(operationId); return; }
        if (failures + 1 < MAX_FOLLOW_FAILURES) { this.followAudit(auditId, operationId, Math.min(Math.max(wait * 2, 1000), 30000), last, failures + 1); return; }
        // The last status Duke read is published; a run never read is reported as interrupted.
        const audit = await this.audit(auditId).catch(() => undefined);
        this.endAuditRun(operationId);
        this.publishAudit({ auditId, status: audit?.status ?? last.status ?? 'interrupted' });
      }
    }, wait);
  }
  private endAuditRun(operationId: string) {
    if (this.auditRun?.operationId === operationId) this.auditRun = undefined;
    this.changed();
  }
  async snapshot(): Promise<Snapshot> {
    const readiness = await this.readinessChecks();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    return { projects: this.all<Project>('project'), readiness, settings: this.settings(), revision: this.revision };
  }
  // Needs you: the inbox is derived from readiness, which Duke reads from Hypertrial on every call.
  async needs(): Promise<NeedsList> {
    const readiness = await this.readinessChecks();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const projects = this.all<Project>('project');
    // Audits are Hypertrial's, so they are read only while the bridge is connected.
    // A failed read leaves the audit items out and keeps the setup items, which do not depend on audits.
    let audits: AuditListItem[] = [];
    if (projects.length && readiness.find(check => check.id === 'core')?.status === 'ready') {
      try { audits = await this.listAudits(); }
      catch (error) { console.error(error); }
    }
    return deriveNeeds({ projects, readiness, audits, dismissals: this.dismissals(), preflightError: this.preflightError });
  }
  private dismissals(): Map<string, string> {
    return new Map((this.db.prepare("SELECT id, value FROM records WHERE kind='dismissal'").all() as { id: string; value: string }[]).map(row => [row.id, JSON.parse(row.value) as string] as const));
  }
  // Dismissing hides a need while its audit stays in the state it had; a change to that state brings it back.
  async dismissNeed(needId: string) {
    const auditId = auditOfNeed(needId);
    if (!auditId) throw new ServiceError('Provide a need ID.');
    this.put('dismissal', needId, needSignature(await this.audit(auditId)));
    this.changed();
  }
  restoreNeed(needId: string) { this.db.prepare("DELETE FROM records WHERE kind='dismissal' AND id=?").run(needId); this.changed(); }
  // Settings' checks. The runner reads its last known status and refreshes it in the background; a first read waits briefly at most.
  private async readinessChecks(): Promise<ReadinessCheck[]> {
    const core = await this.coreBridge();
    const pending = this.system().catch(() => undefined);
    const status = this.systemLast ?? await Promise.race([pending, new Promise<undefined>(resolve => setTimeout(resolve, 500))]);
    const runner: ReadinessCheck = status
      ? { id: 'runner', label: 'Runner', status: runnerReadiness[status.runner.state], detail: status.runner.detail, next: status.runner.next }
      : { id: 'runner', label: 'Runner', status: 'unknown', detail: 'Runner status is unavailable.' };
    const claude: ReadinessCheck = status
      ? { id: 'claude', label: 'Claude API Key', status: status.claude.ready ? 'ready' : 'missing', detail: status.claude.detail }
      : { id: 'claude', label: 'Claude API Key', status: 'unknown', detail: 'Claude API key status is unavailable.' };
    return [{ id: 'core', label: 'Hypertrial Connection', status: core.ready ? 'ready' : 'missing', detail: core.detail }, runner, claude, proofImageCheck('Lean', status?.lean), proofImageCheck('Z3', status?.z3)];
  }
  // Initializes the bridge; a failure is the Hypertrial check's detail, not an error.
  private async coreBridge(): Promise<{ ready: boolean; detail: string }> {
    try { await this.bridge.call('initialize'); return { ready: true, detail: 'Connected to Hypertrial.' }; }
    catch (error) { console.error(error); return { ready: false, detail: 'Duke could not connect to Hypertrial.' }; }
  }
  private project(id: string) { const result = this.get<Project>('project', id); if (!result) throw new ServiceError('Repository not found.', 404); return result; }
  // Registers a local Git repository by its path. Adding the same repository again returns the existing project.
  async addProject(path: string) {
    const info = await inspectRepository(path).catch(error => { if (error instanceof RepositoryError) throw new ServiceError(error.message); throw error; });
    const existing = this.all<Project>('project').find(project => project.path === info.path); if (existing) return existing;
    const project: Project = { id: randomUUID(), ...info, createdAt: now() };
    this.put('project', project.id, project); this.changed(); return project;
  }
  // Renames a registered project. Its path and audits are unchanged.
  renameProject(id: string, name: string) {
    const project = { ...this.project(id), name };
    this.db.prepare("UPDATE records SET value=? WHERE kind='project' AND id=?").run(JSON.stringify(project), id);
    this.changed(); return project;
  }
  // Removes Duke's record of the project. The repository on disk is not touched.
  removeProject(id: string) {
    this.project(id);
    this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('project', id); this.changed();
  }
  async close() {
    if (this.closed) return; this.closed = true;
    if (this.refreshTimer) clearTimeout(this.refreshTimer);
    for (const timer of this.polling.values()) clearTimeout(timer);
    if (this.auditTimer) clearTimeout(this.auditTimer);
    await this.bridge.close();
    if (this.get<{ nonce: string }>('runtime', 'owner')?.nonce === this.owner) this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('runtime', 'owner');
    this.db.close();
  }
}
