import Database from 'better-sqlite3';
import { isDeepStrictEqual, promisify } from 'node:util';
import { execFile, type ChildProcess } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdirSync, chmodSync, realpathSync } from 'node:fs';
import { join } from 'node:path';
import type { Assurance, AttentionItem, ApprovalRequest, AuditBackend, AuditResult, AuditSummary, CampaignGetResult, IntentAnswersSubject, NeedsList, RuleDecisionSubject, TaskBackend, AuditUpdated, OperationReceipt, ContractSummary, DecisionAttempt, DecisionChoice, DecisionEntry, DecisionEvaluation, DecisionKind, DecisionPrepareInput, DecisionReview, DecisionSubject, Message, Model, PreparedDecision, Project, QueueList, ReadinessCheck, RunnerStatus, Settings, Snapshot, SystemStatus, Task, TaskDetail, ProjectRequirements, ProjectReadiness, TaskEvidence, ControlTarget, ControlReceipt, TaskRunHistory } from '@hypertrial/contracts';
import { auditUpdatedSchema, autonomyUpdatedSchema, claimsResultSchema, evidenceCompareParamsSchema, imageBuildResultSchema, leanImageBuildResultSchema, proofCheckResultSchema, proofPrepareResultSchema, queueListSchema, scopeDraftResultSchema, scopeDryRunResultSchema, validateBridgeResult, workspaceCreateResultSchema } from '@hypertrial/contracts';
import type { BaselineScope, CohortImportParams, CohortStartParams, ScopeForm, WorkspaceTemplate } from '@hypertrial/contracts';
import { MentatBridge, MentatError, MentatNotSent, assertPairedMentat } from './bridge.js';
import { advancedBranchBase, candidateDiff, captureCandidate, createWorktree, inspectRepository, recoverCheckpoint, git, readLocalGitBlob } from './git.js';
import { realpath } from 'node:fs/promises';
import { CodexClient } from './codex.js';
import { ClaudeClient, claudeChecking, sweepStaleTempDirs } from './claude.js';
import { createDemo } from './demo.js';
import { readContractPresentation, withContractPresentation } from './contractPresentation.js';
import { TaskLog } from './task-log.js';
import { deriveNeeds, type AuditReads, type ProjectReads, type ScopeRead } from './needs.js';

const now = () => new Date().toISOString();
const emptyAssurance = (): Assurance => ({ status: 'unconfigured', eligible: false, accepted: false, freshness: 'unknown', claims: [], detail: 'No independently verified candidate.' });
const emptyContract = (): ContractSummary => ({ status: 'unconfigured', claims: [], detail: 'No approved verification contract.' });
const matchesBaseline = (contract: ContractSummary, base: string, scope: BaselineScope) =>
  contract.status === 'approved' && base === scope.base && contract.digest === scope.digest;
// Approvals have no task lock, so a new approval waits until Mentat's answer for the unknown one is known.
const unknownTaskDecision = 'A previous decision for this task has an unknown outcome. Check its decision receipt before deciding again.';
// The stored record adds the token's SHA-256. The token itself is never stored.
type DecisionRecord = DecisionAttempt & { tokenDigest: string };
const tokenDigest = (token: string) => createHash('sha256').update(token).digest('hex');
const assertToken = (attempt: DecisionRecord, token: string) => { if (tokenDigest(token) !== attempt.tokenDigest) throw new ServiceError('This decision token does not match the prepared request. Review the current scope again.', 409); };
// Mentat refusals that journal nothing. Every other commit failure (internal, a timeout, a lost reply) stays unknown until decision.get answers.
const definiteRefusals = new Set(['invalid_request', 'unsupported', 'not_found', 'conflict', 'stale']);
const unknownApproval = 'A previous contract approval has an unknown outcome. Check Decision to learn whether Mentat recorded it before approving again.';
const unknownDecisionTarget = 'A previous decision for this target has an unknown outcome. Check its decision receipt before deciding again.';
const readinessHelp = 'Check the runner and the pinned verifier image in Setup, then select Check Again.';
const runnerReadiness: Record<RunnerStatus['state'], ReadinessCheck['status']> = { running: 'ready', stopped: 'missing', missing: 'missing', drift: 'error', error: 'error' };
type OperationScope = { operationId:string; repo:string; base:string; revision:string; digest?:string; producer?:string };
const taskMatchesEvaluation = (task: Task, project: Project, evaluation: DecisionEvaluation) => task.assurance.runId === evaluation.runId && task.candidateRevision === evaluation.revision && task.baseRevision === evaluation.scope.base && task.assurance.contractDigest === evaluation.scope.contract_digest && project.path === evaluation.scope.repo;
const decisionEntryMatches = (entry: DecisionEntry, attempt: DecisionAttempt) => entry.requestId === attempt.requestId && entry.kind === attempt.kind && entry.choice === attempt.choice && entry.subjectDigest === attempt.subjectDigest && (entry.reason ?? '') === (attempt.reason ?? '');
// A different journal entry under our request is closed as refused, so the target is not blocked forever.
const mismatchedEntry = (entry: DecisionEntry) => new ServiceError(`Mentat journaled a different decision for this request, so it was closed without confirming. Journaled entry: ${JSON.stringify(entry)}`, 409);
type EvaluationEvidence = {record?: {kind?:string; run_id?:string; revision?:string; repo?:string; base?:string; contract_digest?:string; approval?:unknown}; assurance?:Assurance};
const matchesEvaluationEvidence = (result: EvaluationEvidence, evaluation: DecisionEvaluation) => {
  const record = result.record, assurance = result.assurance, scope = evaluation.scope;
  return record?.kind === 'project-verification' && record.run_id === evaluation.runId && record.revision === evaluation.revision && record.repo === scope.repo && record.base === scope.base && record.contract_digest === scope.contract_digest && isDeepStrictEqual(record.approval, evaluation.approval) && assurance?.runId === evaluation.runId && assurance.revision === evaluation.revision && assurance.base === scope.base && assurance.contractDigest === scope.contract_digest;
};
type VerificationIntent = { queueId?: string; priorStatus?: Task['status']; proofCampaigns?: string[] };
type Inspection = Awaited<ReturnType<typeof CodexClient.inspect>>;
// A readiness check that throws reads as not ready, with its message.
async function inspectBackend(client: { inspect(manual?: boolean): Promise<Inspection> }, manual = false): Promise<Inspection> {
  try { return await client.inspect(manual); }
  catch (error) { return { models: [], authenticated: false, version: '', sandboxSupported: false, detail: (error as Error).message }; }
}
const backendNames: Record<TaskBackend, string> = { claude: 'Claude', codex: 'Codex' };
// Records written before the backend field ran Codex. Verification-only baseline tasks (model 'Mentat') run no agent.
const withBackend = (task: Task): Task => task.backend || task.model === 'Mentat' ? task : { ...task, backend: 'codex' };
const occupiesSlot = (task: Task, quarantined: boolean) => ['starting','running','waiting','capturing','verifying'].includes(task.status) || quarantined;
const execReadiness = promisify(execFile);
export class ServiceError extends Error { constructor(message: string, public status = 400) { super(message); } }
export interface ServiceOptions { dataDir: string; mentatBin: string; codex?: typeof CodexClient; claude?: typeof ClaudeClient; bridge?: MentatBridge }
// The autonomy notification with its repository replaced by the project it belongs to.
type AutonomyUpdate = Omit<ReturnType<typeof autonomyUpdatedSchema.parse>, 'repo'> & { projectId: string };

export class DukeService {
  readonly db: Database.Database;
  readonly bridge: MentatBridge;
  readonly dataDir: string;
  private taskLog!: TaskLog;
  private codex: typeof CodexClient;
  private claude: typeof ClaudeClient;
  private mentatBin: string;
  private systemCache?: { at: number; value: Promise<SystemStatus> };
  private systemLast?: SystemStatus; private systemError?: string;
  private readonly readinessProcesses = new Set<ChildProcess>();
  private active = new Map<string, CodexClient | ClaudeClient>();
  private requests = new Map<string, ApprovalRequest[]>();
  private listeners = new Set<(revision: number) => void>();
  private runListeners = new Set<(name: 'audit' | 'queue' | 'autonomy', params: AuditUpdated | QueueList | AutonomyUpdate) => void>();
  private queueTimer?: ReturnType<typeof setTimeout>;
  private queueBackoff = 1000;
  private revision = 0;
  private refreshTimer?: ReturnType<typeof setTimeout>;
  private polling = new Map<string, ReturnType<typeof setTimeout>>();
  private readiness?: Record<TaskBackend, Inspection & { checking?: true }>;
  private claudeInspection?: Promise<void>;
  private inspectedAt = 0;
  private inspection?: Promise<void>;
  private closed = false;
  private readonly owner = randomUUID();
  private taskLocks = new Set<string>();
  // Commits in flight, by request ID and target. The target lets one approval per project reach Mentat at a time.
  private committing = new Map<string, string>();
  private evidenceRefreshedAt = new Map<string, number>();
  private evidenceQueue: {kind:'task' | 'project'; id:string; historical?:boolean}[] = [];
  private evidencePending = new Set<string>();
  private evidenceWorker?: Promise<void>;
  private contractPresentation = new Map<string, { base: string; path: string; read: ReturnType<typeof readContractPresentation> }>();
  constructor(options: ServiceOptions) {
    mkdirSync(options.dataDir, { recursive: true, mode: 0o700 });
    this.dataDir = realpathSync(options.dataDir); this.codex = options.codex ?? CodexClient; this.claude = options.claude ?? ClaudeClient;
    this.mentatBin = options.mentatBin;
    chmodSync(this.dataDir, 0o700);
    void sweepStaleTempDirs();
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
        this.taskLog = new TaskLog(this.db);
        this.put('runtime', 'owner', { pid: process.pid, nonce: this.owner });
      }).immediate();
    } catch (error) { this.db.close(); throw error; }
    this.bridge = options.bridge ?? new MentatBridge(options.mentatBin, join(this.dataDir, 'assurance'));
    this.bridge.on('connected', () => this.changed());
    // A throw here would stop the bridge from clearing its process, so a record without assurance is skipped.
    this.bridge.on('disconnected', () => { if (!this.closed) { for (const task of this.all<Task>('task')) if (task.assurance?.runId) { task.assurance = { ...task.assurance, freshness: 'unknown', eligible: false }; this.put('task', task.id, task); } this.changed(); } });
    this.bridge.on('disconnected', () => this.scheduleQueue());
    this.bridge.on('audit.updated', (params: unknown) => { const update = auditUpdatedSchema.safeParse(params); if (update.success) this.publishRun('audit', update.data); });
    // Mentat names the repository; Duke publishes the project, so the browser never sees a path. A repository with no project is not published.
    this.bridge.on('autonomy.updated', (params: unknown) => { const update = autonomyUpdatedSchema.safeParse(params); if (!update.success) return; const { repo, ...run } = update.data; const project = this.all<Project>('project').find(item => item.path === repo); if (project) this.publishRun('autonomy', { ...run, projectId: project.id }); });
    this.bridge.on('queue.updated', (params: unknown) => { const list = queueListSchema.safeParse(params); if (list.success) this.publishRun('queue', list.data); });
    this.db.transaction(() => {
      this.db.prepare('DELETE FROM records WHERE kind IN (?,?)').run('verifyIntent', 'codingQueue');
      for (const task of this.all<Task>('task')) {
        if (['queued', 'starting', 'running', 'waiting', 'capturing', 'verifying'].includes(task.status)) {
          this.put('quarantine', task.id, task.status !== 'queued');
          if (task.status !== 'queued' && task.model !== 'Mentat' && !task.worktreePath) task.worktreePath = join(this.dataDir, 'workspaces', task.id);
          task.status = 'interrupted'; task.error = 'The local service restarted. The previous operation was not replayed; inspect its preserved workspace and evidence before continuing.';
          task.assurance.freshness = 'unknown'; this.saveTask(task);
        }
      }
    })();
    // Eager connect: the bridge connects on its first call, so reading the queue reattaches to running audits. Deferred so the blocking identity check does not run in the constructor.
    setImmediate(() => void this.readQueue());
  }
  get<T>(kind: string, id: string): T | undefined { const row = this.db.prepare('SELECT value FROM records WHERE kind=? AND id=?').get(kind, id) as { value: string } | undefined; return row ? JSON.parse(row.value) : undefined; }
  all<T>(kind: string): T[] { return (this.db.prepare('SELECT value FROM records WHERE kind=? ORDER BY rowid').all(kind) as { value: string }[]).map(row => JSON.parse(row.value)); }
  put(kind: string, id: string, value: unknown) { this.db.prepare('INSERT OR REPLACE INTO records VALUES (?,?,?)').run(kind, id, JSON.stringify(value)); }
  // Stored settings may carry keys from older builds; only the current ones are read.
  settings(): Settings { const stored = this.get<Partial<Settings>>('settings', 'settings') ?? {}; return { theme: stored.theme ?? 'system', model: stored.model ?? '', effort: stored.effort ?? '', concurrency: stored.concurrency ?? 4 }; }
  updateSettings(input: Partial<Settings>) { const result = { ...this.settings(), ...input }; this.put('settings', 'settings', result); this.changed(); void this.drain(); return result; }
  private saveTask(task: Task) {
    task.updatedAt = now();
    this.db.transaction(() => {
      this.rememberRun(this.get<Task>('task', task.id));
      this.rememberRun(task);
      this.put('task', task.id, task);
    })();
    this.changed();
  }
  private rememberRun(task: Task | undefined) {
    const result = task?.assurance;
    if (!task || !result?.runId || !result.revision || !['pass','fail','incomplete'].includes(result.status)) return;
    const key = task.id + ':' + result.runId;
    const previous = this.get<TaskRunHistory>('taskRun', key);
    if (previous && (previous.accepted || !result.accepted)) return;
    const record: TaskRunHistory = {
      runId: result.runId, revision: result.revision, base: result.base ?? task.baseRevision,
      contractDigest: result.contractDigest, status: result.status, observedAt: task.updatedAt,
      accepted: result.accepted, acceptance: result.acceptance,
    };
    this.put('taskRun', key, record);
  }
  private scopedRecords<T>(kind: string, id: string, all = false): T[] {
    const prefix = id.split('').map(char => ['\\','%','_'].includes(char) ? '\\' + char : char).join('');
    const rows = this.db.prepare("SELECT value FROM records WHERE kind=? AND id LIKE ? ESCAPE '\\' ORDER BY rowid DESC" + (all ? "" : " LIMIT 100"))
      .all(kind, prefix + ':%') as {value: string}[];
    return rows.map(row => JSON.parse(row.value) as T);
  }
  private changed() { if (this.closed || this.refreshTimer) return; this.refreshTimer = setTimeout(() => { this.refreshTimer = undefined; this.revision++; for (const listener of this.listeners) listener(this.revision); }, 80); }
  subscribe(listener: (revision: number) => void) { this.listeners.add(listener); listener(this.revision); return () => this.listeners.delete(listener); }
  subscribeRun(listener: (name: 'audit' | 'queue' | 'autonomy', params: AuditUpdated | QueueList | AutonomyUpdate) => void) { this.runListeners.add(listener); return () => this.runListeners.delete(listener); }
  private publishRun(name: 'audit' | 'queue' | 'autonomy', params: AuditUpdated | QueueList | AutonomyUpdate) { if (!this.closed) for (const listener of this.runListeners) listener(name, params); }
  // A failed read retries with backoff, starting at 1 s and capped at 30 s. A disconnect retries at the current backoff.
  private scheduleQueue() {
    if (this.closed || this.queueTimer) return;
    this.queueTimer = setTimeout(() => { this.queueTimer = undefined; void this.readQueue(); }, this.queueBackoff);
  }
  private async readQueue() {
    try {
      const list = validateBridgeResult('queue.list', await this.bridge.call('queue.list')) as QueueList;
      this.queueBackoff = 1000; this.publishRun('queue', list);
    } catch {
      this.queueBackoff = Math.min(this.queueBackoff * 2, 30000); this.scheduleQueue();
    }
  }
  async inspectRuntime() {
    if (this.inspection) return this.inspection;
    if (this.readiness && Date.now() - this.inspectedAt < 30000) return;
    this.inspection = (async () => {
      const codex = await inspectBackend(this.codex);
      // Claude's check runs its probe, which can take a while, so it is not awaited: Claude reads as checking until it settles.
      this.readiness = { codex, claude: this.readiness?.claude ?? claudeChecking() };
      this.inspectedAt = Date.now(); this.changed();
      void this.inspectClaude();
    })().finally(() => { this.inspection = undefined; });
    return this.inspection;
  }
  // Automatic checks share one run; a manual check (Setup's Check Again, or starting a Claude task) always runs.
  private inspectClaude(manual = false): Promise<void> {
    if (!manual && this.claudeInspection) return this.claudeInspection;
    const run = inspectBackend(this.claude, manual).then(claude => {
      if (this.closed || !this.readiness) return;
      this.readiness = { ...this.readiness, claude }; this.changed();
    });
    if (manual) return run;
    this.claudeInspection = run.finally(() => { this.claudeInspection = undefined; });
    return this.claudeInspection;
  }
  // Setup's Check Again: one more attempt at Claude readiness. It runs in the background; the snapshot shows it as checking.
  recheckClaude(): { started: true } {
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    if (this.readiness) { this.readiness = { ...this.readiness, claude: claudeChecking() }; this.changed(); }
    void this.inspectClaude(true);
    return { started: true };
  }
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
  private async startOperation(method: 'runner.start' | 'runner.image.build' | 'proof.image.build' | 'proof.prepare' | 'proof.check' | 'workspace.create' | 'scope.draft' | 'scope.dryRun' | 'claims.check' | 'claims.publish', params: { operationId: string } & Record<string, unknown>) {
    this.systemCache = undefined;
    try {
      const started = validateBridgeResult(method, await this.bridge.call(method, params));
      if (started.operationId !== params.operationId) throw new Error('Operation identity changed.');
      this.followOperation(params.operationId); return started;
    } catch (error) {
      // Mentat refuses a second runner or image operation and names the one in progress, so Duke attaches to it.
      // A refused scope draft or dry run names some other operation, so it is surfaced as a 409 instead.
      if (error instanceof MentatError && error.code === 'conflict' && error.operationId && !method.startsWith('scope.')) { this.followOperation(error.operationId); return { operationId: error.operationId }; }
      throw error;
    }
  }
  startRunner(recreate: boolean) { return this.startOperation('runner.start', { operationId: randomUUID(), recreate }); }
  async stopRunner() {
    this.systemCache = undefined;
    const status = validateBridgeResult('runner.stop', await this.bridge.call('runner.stop')) as RunnerStatus;
    this.changed(); return status;
  }
  async buildImage(id: string) {
    const project = this.project(id);
    return this.startOperation('runner.image.build', { operationId: randomUUID(), repo: project.path, revision: project.baseRevision, pin: true });
  }
  // M11 Lean proofs. Campaigns are always read from Mentat; Duke stores nothing about them.
  async buildLeanImage() { return this.startOperation('proof.image.build', { operationId: randomUUID() }); }
  async prepareProof(projectId: string, input: { revision: string; targets?: string[] }) {
    const project = this.project(projectId), tasks = join(this.dataDir, 'proof-tasks');
    mkdirSync(tasks, { recursive: true, mode: 0o700 });
    return this.startOperation('proof.prepare', { operationId: randomUUID(), repo: project.path, base: project.baseRevision, revision: input.revision, out: join(tasks, randomUUID()), targets: input.targets });
  }
  async checkProof(campaignId: string, input: { submission: string }) {
    return this.startOperation('proof.check', { operationId: randomUUID(), campaignId, submission: input.submission });
  }
  async getProof(campaignId: string) { return validateBridgeResult('proof.get', await this.bridge.call('proof.get', { campaignId })); }
  async listProofs(projectId: string, revision?: string) {
    const project = this.project(projectId);
    return validateBridgeResult('proof.list', await this.bridge.call('proof.list', { repo: project.path, base: project.baseRevision, revision }));
  }
  // The browser cancels a proof preparation or check through verification.cancel. Other operations are not canceled here.
  async cancelProof(operationId: string) {
    const receipt = await this.receipt(operationId);
    if (receipt.kind !== 'proof.prepare' && receipt.kind !== 'proof.check') throw new ServiceError('Operation not found.', 404);
    const canceled = validateBridgeResult('verification.cancel', await this.bridge.call('verification.cancel', { operationId }));
    if (canceled.operationId !== operationId) throw new Error('Cancellation response identity mismatch.');
    return this.operation(operationId);
  }
  // S1 exchange slice. Each method forwards the bridge params exactly; Duke stores no workspace IDs.
  createWorkspace(projectId: string, template: WorkspaceTemplate) {
    return this.startOperation('workspace.create', { operationId: randomUUID(), repo: this.project(projectId).path, template });
  }
  async listWorkspaces(projectId: string) {
    const list = validateBridgeResult('workspace.list', await this.bridge.call('workspace.list', { repo: this.project(projectId).path }));
    return { workspace: list.workspaces[0] ?? null, creating: list.creating[0] ? { operationId: list.creating[0].operationId } : null };
  }
  async getWorkspaceScope(workspaceId: string) {
    return this.withUnknown(validateBridgeResult('scope.get', await this.bridge.call('scope.get', { workspaceId })), workspaceId);
  }
  async saveScope(workspaceId: string, form: ScopeForm) {
    return validateBridgeResult('scope.save', await this.bridge.call('scope.save', { workspaceId, ...form }));
  }
  // Draft and dry run are runner-kind operations: Mentat refuses them while an audit or runner change is in progress.
  scopeDraft(workspaceId: string) { return this.startOperation('scope.draft', { operationId: randomUUID(), workspaceId }); }
  scopeDryRun(workspaceId: string) { return this.startOperation('scope.dryRun', { operationId: randomUUID(), workspaceId }); }
  // Claims kinds are not runner operations, so Mentat does not exclude them. The page is saved only after Mentat accepts the start.
  async claimsRender(projectId: string) {
    const project = this.project(projectId);
    const result = validateBridgeResult('claims.render', await this.bridge.call('claims.render', { repo: project.path, base: project.baseRevision }));
    return { ...result, page: project.claimsPage ?? null };
  }
  async startClaims(method: 'claims.check' | 'claims.publish', projectId: string, page: string) {
    const project = this.project(projectId);
    const started = await this.startOperation(method, { operationId: randomUUID(), repo: project.path, base: project.baseRevision, notion: page });
    const current = this.project(projectId);
    this.put('project', current.id, { ...current, claimsPage: page }); this.changed();
    return started;
  }
  async listAudits(workspaceId: string) {
    return validateBridgeResult('audit.list', await this.bridge.call('audit.list', { workspaceId }));
  }
  // The browser names the audit, so a retried start keeps its identity.
  async startAudit(input: { auditId: string; workspaceId: string; seconds?: number } & ({ backend: AuditBackend; costCap?: number } | { againOf: string })) {
    return validateBridgeResult('audit.start', await this.bridge.call('audit.start', input));
  }
  // Run Again takes its workspace from the parent run, so the browser names only the new audit and its time limit.
  async runAgain(againOf: string, input: { auditId: string; seconds?: number }) {
    const parent = await this.getAudit(againOf);
    return this.startAudit({ ...input, workspaceId: parent.workspaceId, againOf });
  }
  async getCampaign(campaignId: string) {
    return validateBridgeResult('campaign.get', await this.bridge.call('campaign.get', { campaignId }));
  }
  // Cohorts are read from Mentat on every call; Duke stores no cohort records (M8).
  async listCohorts(workspaceId: string) {
    return validateBridgeResult('cohort.list', await this.bridge.call('cohort.list', { workspaceId }));
  }
  // The browser names the cohort, so a retried import replays.
  async importCohort(input: CohortImportParams) {
    return validateBridgeResult('cohort.import', await this.bridge.call('cohort.import', input));
  }
  async getCohort(cohortId: string) {
    return validateBridgeResult('cohort.get', await this.bridge.call('cohort.get', { cohortId }));
  }
  async startCohort(cohortId: string, input: Omit<CohortStartParams, 'cohortId'>) {
    return validateBridgeResult('cohort.start', await this.bridge.call('cohort.start', { cohortId, ...input }));
  }
  // M9 autonomy: Mentat owns the runs and the session ledger, so Duke stores nothing. The repository is the project's path.
  async listAutonomy(projectId: string) {
    return validateBridgeResult('autonomy.list', await this.bridge.call('autonomy.list', { repo: this.project(projectId).path }));
  }
  async initAutonomy(projectId: string, input: { mergePolicy?: 'github-protected' | 'controller-private'; trustConfiguredChecks?: boolean }) {
    return validateBridgeResult('autonomy.init', await this.bridge.call('autonomy.init', { ...input, repo: this.project(projectId).path }));
  }
  // The browser names the run, so a retried start keeps its identity. A body with a sessionId resumes that session.
  async startAutonomy(projectId: string, input: { runId: string; backend: AuditBackend; seconds?: number; costCap?: number; sessionId?: string }) {
    const method = 'sessionId' in input ? 'autonomy.resume' : 'autonomy.run';
    return validateBridgeResult(method, await this.bridge.call(method, { ...input, repo: this.project(projectId).path }));
  }
  async getAutonomy(runId: string) {
    return validateBridgeResult('autonomy.get', await this.bridge.call('autonomy.get', { runId }));
  }
  async autonomyLog(runId: string, after?: number) {
    return validateBridgeResult('autonomy.log', await this.bridge.call('autonomy.log', { runId, after }));
  }
  async cancelAutonomy(runId: string) {
    return validateBridgeResult('autonomy.cancel', await this.bridge.call('autonomy.cancel', { runId }));
  }
  async getAutonomySession(projectId: string, sessionId: string) {
    return validateBridgeResult('autonomy.status', await this.bridge.call('autonomy.status', { repo: this.project(projectId).path, sessionId }));
  }
  async autonomyRecords(projectId: string, sessionId: string, query: { resource: string; offset: number; revision?: number }) {
    return validateBridgeResult('autonomy.records', await this.bridge.call('autonomy.records', { ...query, repo: this.project(projectId).path, sessionId }));
  }
  // Feedback is written to the session ledger by Mentat, never to the journal.
  async autonomyFeedback(projectId: string, sessionId: string, input: { requestId: string; message: string }) {
    return validateBridgeResult('autonomy.feedback', await this.bridge.call('autonomy.feedback', { ...input, repo: this.project(projectId).path, sessionId }));
  }
  async auditLog(auditId: string, after?: number) {
    return validateBridgeResult('audit.log', await this.bridge.call('audit.log', { auditId, after }));
  }
  async listQueue() {
    return validateBridgeResult('queue.list', await this.bridge.call('queue.list'));
  }
  // The key goes to Mentat only; Duke keeps just the {set, last4} answer, which the system status shows after a refresh.
  async setApiKey(key: string) {
    const result = validateBridgeResult('settings.setApiKey', await this.bridge.call('settings.setApiKey', { key }));
    this.systemCache = undefined;
    return result;
  }
  async clearApiKey() {
    const result = validateBridgeResult('settings.clearApiKey', await this.bridge.call('settings.clearApiKey'));
    this.systemCache = undefined;
    return result;
  }
  // The token goes to Mentat only, which stores it in the Keychain. Duke keeps just the {set, last4} answer.
  async setNotionToken(token: string) {
    const result = validateBridgeResult('settings.setNotionToken', await this.bridge.call('settings.setNotionToken', { token }));
    this.systemCache = undefined;
    return result;
  }
  async clearNotionToken() {
    const result = validateBridgeResult('settings.clearNotionToken', await this.bridge.call('settings.clearNotionToken'));
    this.systemCache = undefined;
    return result;
  }
  // Mentat starts the sign-in detached; the cache is cleared so the next system read sees the sign-in as it completes.
  async claudeSignIn() {
    const result = validateBridgeResult('settings.claudeSignIn', await this.bridge.call('settings.claudeSignIn'));
    this.systemCache = undefined;
    return result;
  }
  async getAudit(auditId: string) {
    return validateBridgeResult('audit.get', await this.bridge.call('audit.get', { auditId }));
  }
  async cancelAudit(auditId: string) {
    return validateBridgeResult('audit.cancel', await this.bridge.call('audit.cancel', { auditId }));
  }
  async getAuditResult(auditId: string) {
    const result = validateBridgeResult('audit.result', await this.bridge.call('audit.result', { auditId }));
    return {
      ...result,
      rules: result.rules.map((rule: { obligationId: string }) => this.withUnknown(rule, `${auditId}:${rule.obligationId}`)),
      questions: result.questions?.map((question: { questionId: string }) => this.withUnknown(question, `${auditId}:${question.questionId}`)),
    };
  }
  // Names the unknown decision for a target, so the browser can offer Check Decision.
  private withUnknown<T extends object>(value: T, target: string): T & { unknownDecision?: { requestId: string } } {
    const attempt = this.decisionsFor(target).find(item => item.outcome === 'unknown');
    return attempt ? { ...value, unknownDecision: { requestId: attempt.requestId } } : value;
  }
  // A receipt that fails the schema is reported as incomplete with its reason, never as a silent stop.
  private async receipt(operationId: string): Promise<OperationReceipt> {
    const raw = await this.bridge.call('operation.get', { operationId });
    let receipt: OperationReceipt;
    try {
      receipt = validateBridgeResult('operation.get', raw) as OperationReceipt;
      if (receipt.kind === 'runner.image.build' && receipt.status === 'completed') receipt.result = imageBuildResultSchema.parse(receipt.result);
      if (receipt.kind === 'proof.image.build' && receipt.status === 'completed') receipt.result = leanImageBuildResultSchema.parse(receipt.result);
      if (receipt.kind === 'proof.prepare' && receipt.status === 'completed') receipt.result = proofPrepareResultSchema.parse(receipt.result);
      if (receipt.kind === 'proof.check' && receipt.status === 'completed') receipt.result = proofCheckResultSchema.parse(receipt.result);
      if (receipt.kind === 'workspace.create' && receipt.status === 'completed') receipt.result = workspaceCreateResultSchema.parse(receipt.result);
      if (receipt.kind === 'scope.draft' && receipt.status === 'completed') receipt.result = scopeDraftResultSchema.parse(receipt.result);
      if (receipt.kind === 'scope.dryRun' && receipt.status === 'completed') receipt.result = scopeDryRunResultSchema.parse(receipt.result);
      if ((receipt.kind === 'claims.check' || receipt.kind === 'claims.publish') && receipt.status === 'completed') receipt.result = claimsResultSchema.parse(receipt.result);
    } catch (error) {
      const kind = typeof (raw as { kind?: unknown } | null)?.kind === 'string' ? (raw as { kind: string }).kind : undefined;
      return { operationId, kind, status: 'incomplete', error: `Mentat returned an invalid operation receipt. ${(error as Error).message}`.slice(0, 500) };
    }
    if (receipt.operationId !== operationId) throw new Error('Operation identity changed.');
    return receipt;
  }
  // Only runner, image, proof, workspace, scope and claims operations are answered: those in progress, or receipts of those kinds.
  async operation(operationId: string) {
    const receipt = await this.receipt(operationId);
    const inProgress = this.systemLast?.operations?.runner === operationId || this.systemLast?.operations?.image?.operationId === operationId;
    const scopeKind = receipt.kind === 'scope.draft' || receipt.kind === 'scope.dryRun';
    const claimsKind = receipt.kind === 'claims.check' || receipt.kind === 'claims.publish';
    if (!inProgress && !receipt.kind?.startsWith('runner.') && !receipt.kind?.startsWith('proof.') && receipt.kind !== 'workspace.create' && !scopeKind && !claimsKind) throw new ServiceError('Operation not found.', 404);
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
  async snapshot(priority: {projectId?: string; taskId?: string} = {}): Promise<Snapshot> {
    await this.inspectRuntime();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const mentat = await this.mentatBridge();
    if (mentat.ready) this.scheduleEvidence(priority);
    else if (!this.closed) for (const task of this.all<Task>('task')) if (task.assurance.runId && (task.assurance.freshness === 'current' || task.assurance.eligible)) {
      task.assurance = {...task.assurance, freshness:task.assurance.freshness === 'historical' ? 'historical' : 'unknown', eligible:false}; this.put('task', task.id, task); this.changed();
    }
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const projects = this.all<Project>('project'), tasks = this.all<Task>('task').map(withBackend), attention: AttentionItem[] = [];
    for (const task of tasks) {
      for (const request of this.requests.get(task.id) ?? []) if (request.status === 'pending') {
        attention.push({ id: `request:${task.id}:${request.id}`, taskId: task.id, projectId: task.projectId, title: request.title, detail: request.detail, kind: 'permission', severity: 'high', createdAt: task.updatedAt });
      }
      const scope = task.assurance.runId ?? task.candidateRevision ?? 'unverified';
      const checks = task.assurance.claims.flatMap(claim => claim.checks ?? []);
      if (task.status === 'interrupted' || task.status === 'failed') {
        attention.push({ id: `operation:${task.id}:${task.turnId ?? scope}`, taskId: task.id, projectId: task.projectId, title: task.title, detail: task.error ?? 'Operation needs inspection.', kind: 'interrupted', severity: 'high', createdAt: task.updatedAt });
      }
      if (task.assurance.status === 'fail' || checks.some(check => check.status === 'violation')) {
        attention.push({ id: `violation:${task.id}:${scope}`, taskId: task.id, projectId: task.projectId, title: 'Verification Violation', detail: 'At least one recorded check reports a violation. Inspect its exact scope in Assurance.', kind: 'violation', severity: 'high', createdAt: task.updatedAt });
      }
      if (task.assurance.status === 'incomplete' || checks.some(check => check.status === 'incomplete')) {
        attention.push({ id: `incomplete:${task.id}:${scope}`, taskId: task.id, projectId: task.projectId, title: 'Verification Incomplete', detail: 'At least one required result is unresolved. Inspect the individual checks in Assurance.', kind: 'incomplete', severity: 'medium', createdAt: task.updatedAt });
      }
      if (task.assurance.eligible && !task.assurance.accepted) {
        attention.push({ id: `review:${task.id}:${scope}`, taskId: task.id, projectId: task.projectId, title: 'Ready for Acceptance Review', detail: 'Independent checks are complete. Inspect their scope before explicit acceptance.', kind: 'review', severity: 'low', createdAt: task.updatedAt });
      }
    }
    for (const project of projects) if (project.contract.status !== 'approved') attention.push({ id: `contract:${project.id}`, projectId: project.id, title: `${project.name}: assurance ${project.contract.status === 'needs-approval' ? 'needs adoption' : 'not configured'}`, detail: project.contract.detail ?? 'Connect an approved contract to independently verify candidates.', kind: 'unconfigured', severity: 'low', createdAt: project.createdAt });
    const codex = this.readiness?.codex, claude = this.readiness?.claude;
    const state: Snapshot = { observation: { generation: this.owner, observedAt: now() }, version: 1, projects, tasks, attention, settings: this.settings(), models: codex?.models ?? [], claudeModels: claude?.models ?? [], mode: 'live', revision: this.revision, readiness: await this.readinessChecks(mentat) };
    // An unknown approval has no task to carry it, so the project snapshot names it until reconciled.
    const unknownApprovals = new Map(this.all<DecisionAttempt>('decision').filter(attempt => attempt.kind === 'contract.approval' && attempt.outcome === 'unknown' && !this.committing.has(attempt.requestId)).map(attempt => [attempt.target, attempt.requestId] as const));
    state.projects = await Promise.all(projects.map(async project => {
      const requestId = unknownApprovals.get(project.id);
      const presented = await this.presentProject(project);
      return requestId ? { ...presented, unknownDecision: { requestId } } : presented;
    }));
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    return state;
  }
  // Setup's checks. The runner reads its last known status and refreshes it in the background; a first read waits briefly at most.
  private async readinessChecks(mentat: { ready: boolean; detail: string }): Promise<ReadinessCheck[]> {
    const pending = this.system().catch(() => undefined);
    const status = this.systemLast ?? await Promise.race([pending, new Promise<undefined>(resolve => setTimeout(resolve, 500))]);
    const runner: ReadinessCheck = status
      ? { id: 'runner', label: 'Runner', status: runnerReadiness[status.runner.state], detail: status.runner.detail, next: status.runner.next }
      : { id: 'runner', label: 'Runner', status: 'unknown', detail: `Runner status is unavailable. ${this.systemError ?? ''}`.trim() };
    const codex = this.readiness?.codex, claude = this.readiness?.claude;
    return [
      { id: 'codex', label: 'Codex', status: codex?.authenticated ? 'ready' : 'missing', detail: codex?.authenticated ? `Signed in · pinned ${codex.version.replace(/^codex-cli /, 'Codex ')}` : codex?.detail ?? 'Run codex login in your terminal.', next: this.systemLast?.codex.next },
      { id: 'sandbox', label: 'Bounded Execution', status: codex?.sandboxSupported ? 'ready' : 'error', detail: codex?.detail ?? 'Native sandbox readiness is unknown.' },
      { id: 'claude', label: 'Claude', status: claude?.authenticated ? 'ready' : claude?.checking ? 'unknown' : 'missing', detail: claude?.authenticated ? `Signed in · ${claude.version}` : claude?.detail ?? 'Sign in with ant (ant auth login) to use Claude.' },
      { id: 'claude-sandbox', label: 'Claude Bounded Execution', status: claude?.sandboxSupported ? 'ready' : claude?.checking ? 'unknown' : 'error', detail: claude?.detail ?? 'Native sandbox readiness is unknown.' },
      { id: 'mentat', label: 'Mentat Bridge', status: mentat.ready ? 'ready' : 'missing', detail: mentat.detail },
      runner,
    ];
  }
  // Initializes the bridge; a failure is the Mentat check's detail, not an error.
  private async mentatBridge(): Promise<{ ready: boolean; detail: string }> {
    try { await this.bridge.call('initialize'); return { ready: true, detail: 'Paired Mentat bridge connected.' }; }
    catch (error) { return { ready: false, detail: (error as Error).message }; }
  }
  // Needs you: Duke reads each project's state and Mentat's records, then names who is next. Duke decides nothing here.
  async needs(): Promise<NeedsList> {
    await this.inspectRuntime();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const mentat = await this.mentatBridge();
    const projects = this.all<Project>('project'), tasks = this.all<Task>('task').map(withBackend);
    // Maps each workspace and audit to its project, so decisions on them can name the project.
    const owner = new Map<string, string>();
    const reads = Object.fromEntries(await Promise.all(projects.map(async project => [project.id, await this.projectNeeds(project, owner)] as const)));
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const taskProject = new Map(tasks.map(task => [task.id, task.projectId] as const));
    const unknownDecisions = this.all<DecisionAttempt>('decision').filter(attempt => attempt.outcome === 'unknown' && !this.committing.has(attempt.requestId)).map(attempt => {
      const taskId = attempt.kind === 'acceptance' || attempt.kind === 'review' ? attempt.target : undefined;
      const projectId = attempt.kind === 'contract.approval' ? attempt.target
        : taskId ? taskProject.get(taskId)
        : attempt.kind === 'scope.approval' ? owner.get(attempt.target)
        : owner.get((attempt.subject as RuleDecisionSubject | IntentAnswersSubject).auditId);
      return { requestId: attempt.requestId, kind: attempt.kind, projectId, taskId };
    });
    return deriveNeeds({ projects, tasks, requests: [...this.requests.values()].flat(), unknownDecisions, readiness: await this.readinessChecks(mentat), reads });
  }
  // Demo projects have no Mentat state. A failed read leaves its section undefined, so only that section's items are left out.
  private async projectNeeds(project: Project, owner: Map<string, string>): Promise<ProjectReads> {
    if (project.demo) return {};
    const listed = await this.listWorkspaces(project.id).catch(() => undefined);
    const workspaceId = listed?.workspace?.workspaceId;
    const [audit, autonomy, cohorts] = await Promise.all([
      listed ? this.auditReads(project, workspaceId, owner).catch(() => undefined) : undefined,
      this.listAutonomy(project.id).catch(() => undefined),
      workspaceId ? this.listCohorts(workspaceId).catch(() => undefined) : undefined,
    ]);
    return { audit, autonomy, cohorts };
  }
  // The campaign is read only for an approved scope, and its latest completed run's result only for its questions.
  private async auditReads(project: Project, workspaceId: string | undefined, owner: Map<string, string>): Promise<AuditReads> {
    if (!workspaceId) return { copy: false };
    owner.set(workspaceId, project.id);
    const scope: ScopeRead = await this.getWorkspaceScope(workspaceId);
    const audits: AuditSummary[] = (await this.listAudits(workspaceId)).audits;
    for (const audit of audits) owner.set(audit.auditId, project.id);
    if (scope.approval.status !== 'approved' || !scope.approval.subjectDigest) return { copy: true, scope, audits };
    const campaign: CampaignGetResult = await this.getCampaign(scope.approval.subjectDigest);
    const latest = campaign.runs.filter(run => run.status === 'completed').at(-1);
    const result: AuditResult | undefined = latest ? await this.getAuditResult(latest.auditId) : undefined;
    return { copy: true, scope, audits, campaign, result };
  }
  private async presentProject(project: Project): Promise<Project> {
    if (!project.contract.digest || !project.contract.claims.length) return project;
    let cached = this.contractPresentation.get(project.id);
    if (!cached || cached.base !== project.baseRevision || cached.path !== project.path) {
      const read = readContractPresentation(project.path, project.baseRevision);
      cached = { base: project.baseRevision, path: project.path, read };
      this.contractPresentation.set(project.id, cached);
    }
    const presentation = await cached.read;
    if (!presentation && this.contractPresentation.get(project.id) === cached) this.contractPresentation.delete(project.id);
    return { ...project, contract: withContractPresentation(project.contract, presentation) };
  }
  private scheduleEvidence(priority: {projectId?: string; taskId?: string}) {
    const projects = this.all<Project>('project'), tasks = this.all<Task>('task');
    const entries: {kind:'task' | 'project'; id:string; priority:number; historical?:boolean}[] = [];
    for (const project of projects) entries.push({kind:'project', id:project.id, priority:project.id === priority.projectId ? 1 : 2});
    for (const task of tasks) {
      if (!task.assurance.runId || this.taskLocks.has(task.id)) continue;
      const selected = task.id === priority.taskId;
      const inProject = !!priority.projectId && task.projectId === priority.projectId;
      if ((task.archived || task.assurance.freshness === 'historical') && !selected) {
        if (task.assurance.eligible || (task.archived && task.assurance.freshness === 'current')) {
          task.assurance = {...task.assurance, eligible:false, freshness:task.assurance.freshness === 'historical' ? 'historical' : 'unknown'};
          this.put('task', task.id, task); this.changed();
        }
        continue;
      }
      entries.push({kind:'task', id:task.id, priority:selected ? 0 : inProject ? 1 : 2, historical:task.assurance.freshness === 'historical'});
    }
    entries.sort((a,b) => a.priority - b.priority);
    for (const entry of entries) {
      const key = entry.kind + ':' + entry.id;
      if (this.evidencePending.has(key)) continue;
      if (Date.now() - (this.evidenceRefreshedAt.get(key) ?? 0) < 30000) continue;
      this.evidencePending.add(key);
      if (entry.kind === 'task') {
        const task = this.task(entry.id);
        if (task.assurance.freshness === 'current' || task.assurance.eligible) {
          task.assurance = {...task.assurance, freshness:'unknown', eligible:false};
          this.put('task', task.id, task); this.changed();
        }
      }
      this.evidenceQueue.push(entry);
    }
    if (priority.taskId || priority.projectId) {
      const foregroundTasks = new Set(tasks.filter(task => task.projectId === priority.projectId && !task.archived && task.assurance.freshness !== 'historical').map(task => task.id));
      const rank = (item: {kind:'task' | 'project'; id:string}) => item.kind === 'task' && item.id === priority.taskId ? 0 : priority.projectId && (item.kind === 'project' ? item.id === priority.projectId : foregroundTasks.has(item.id)) ? 1 : 2;
      this.evidenceQueue.sort((a,b) => rank(a) - rank(b));
    }
    if (!this.evidenceWorker && this.evidenceQueue.length) {
      this.evidenceWorker = this.runEvidenceQueue().finally(() => { this.evidenceWorker = undefined; });
    }
  }
  private async runEvidenceQueue() {
    while (!this.closed && this.evidenceQueue.length) {
      const entry = this.evidenceQueue.shift()!, key = entry.kind + ':' + entry.id;
      try {
        if (entry.kind === 'project') await this.refreshProject(this.project(entry.id));
        else await this.refreshTaskEvidence(entry.id, !!entry.historical);
      } catch { /* A later snapshot retries unavailable evidence. */ }
      this.evidencePending.delete(key);
      this.evidenceRefreshedAt.set(key, Date.now());
      if (!this.closed && this.evidenceQueue.length) await new Promise<void>(resolve => setTimeout(resolve, 0));
    }
  }
  private async refreshTaskEvidence(id: string, historical: boolean) {
    const task = this.task(id), project = this.project(task.projectId);
    if (!task.assurance.runId || this.taskLocks.has(id)) return;
    const matches = (current: Task) => current.projectId === task.projectId && current.baseRevision === task.baseRevision && current.candidateRevision === task.candidateRevision && current.assurance.runId === task.assurance.runId && current.assurance.contractDigest === task.assurance.contractDigest && current.status === task.status && isDeepStrictEqual(current.assurance, task.assurance) && !this.taskLocks.has(id) && this.project(current.projectId).path === project.path && this.project(current.projectId).baseRevision === project.baseRevision && this.project(current.projectId).contract.digest === project.contract.digest;
    try {
      const result = await this.bridge.call('runs.get', {runId:task.assurance.runId, revision:task.candidateRevision});
      if (this.closed) return;
      const current = this.task(id); if (!matches(current)) return;
      let assurance: Assurance = result.assurance;
      if (!assurance || assurance.runId !== task.assurance.runId || assurance.revision !== task.candidateRevision || assurance.base !== task.baseRevision || (task.assurance.contractDigest && assurance.contractDigest !== task.assurance.contractDigest) || (result.record && (result.record.kind !== 'project-verification' || result.record.run_id !== task.assurance.runId || result.record.revision !== task.candidateRevision || result.record.base !== task.baseRevision || result.record.repo !== project.path || (task.assurance.contractDigest && result.record.contract_digest !== task.assurance.contractDigest)))) throw new Error('Evidence scope changed.');
      if (['queued','starting','running','waiting','capturing','interrupted'].includes(current.status) || historical) assurance = {...assurance, freshness:'historical', eligible:false};
      current.assurance = assurance; this.put('task', id, current); this.changed();
    } catch {
      if (this.closed) return;
      const current = this.task(id); if (!matches(current)) return;
      current.assurance = {...current.assurance, freshness:historical ? 'historical' : 'unknown', eligible:false}; this.put('task', id, current); this.changed();
    }
  }
  private async refreshProject(project: Project, required = false) {
    try {
      const base = await advancedBranchBase(project.path, project.branch, project.baseRevision);
      if (this.closed) return project;
      const contract = await this.bridge.call('project.inspect', { ...this.scope(project), base });
      if (this.closed) return project;
      const current = this.project(project.id);
      if (current.baseRevision !== project.baseRevision ||
          JSON.stringify(current.contract) !== JSON.stringify(project.contract)) return current;
      if (base === current.baseRevision && JSON.stringify(contract) === JSON.stringify(current.contract)) return current;
      const refreshed = { ...current, baseRevision: base, contract };
      this.put('project', current.id, refreshed);
      this.changed();
      return refreshed;
    } catch (error) {
      if (required && !this.closed) throw error;
      return this.closed ? project : this.project(project.id);
    }
  }
  private saveScopedContract(projectId: string, base: string, contract: ContractSummary) {
    const current = this.project(projectId);
    if (current.baseRevision !== base) return;
    this.put('project', current.id, { ...current, contract });
    this.changed();
  }
  private project(id: string) { const result = this.get<Project>('project', id); if (!result) throw new ServiceError('Repository not found.', 404); return result; }
  private task(id: string) { const result = this.get<Task>('task', id); if (!result) throw new ServiceError('Task not found.', 404); return withBackend(result); }
  private scope(project: Project, task?: Task) { return { repo: project.path, base: task?.baseRevision ?? project.baseRevision, revision: task?.candidateRevision }; }
  async addProject(path: string) {
    const info = await inspectRepository(path);
    const existing = this.all<Project>('project').find(project => project.path === info.path); if (existing) return existing;
    const project: Project = { id: randomUUID(), ...info, createdAt: now(), contract: emptyContract() };
    try { project.contract = await this.bridge.call('project.inspect', this.scope(project)); }
    catch (error) { project.contract.detail = `Mentat unavailable: ${(error as Error).message}`; }
    this.put('project', project.id, project); this.changed(); return project;
  }
  async demo() { const path = await createDemo(this.dataDir); const project = await this.addProject(path); project.demo = true; this.put('project', project.id, project); this.changed(); return project; }
  async projectReadiness(projectId: string): Promise<ProjectReadiness> {
    let project = this.project(projectId);
    const result = (status: ProjectReadiness['status'], detail: string): ProjectReadiness => ({ status, base: project.baseRevision, digest: project.contract.digest, detail });
    try { project = await this.refreshProject(project, true); } catch { return result('unknown', 'Unable to refresh the project scope.'); }
    if (this.closed) return result('unknown', 'The local service is stopping.');
    if (!project.contract.digest || !['approved', 'needs-approval'].includes(project.contract.status)) return result('unknown', 'Readiness requires a committed verification contract.');
    // Readiness is reported only by the paired build: the bridge's identity and the doctor binary's identity are both checked before the probe.
    try { await this.bridge.call('initialize'); assertPairedMentat(this.mentatBin); } catch (error) { return result('blocked', (error as Error).message); }
    const scope = { repo: project.path, base: project.baseRevision, contract_digest: project.contract.digest };
    let stdout: string, exit = 0;
    const check = execReadiness(this.mentatBin, ['--state', join(this.dataDir, 'assurance'), 'doctor', '--repo', project.path, '--base', project.baseRevision, '--json'], {
      // Mentat cleans up probe process groups as Python unwinds on SIGINT.
      killSignal: 'SIGINT', timeout: 75000, maxBuffer: 1024 * 1024,
      env: { PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: 'en_US.UTF-8' },
    });
    this.readinessProcesses.add(check.child);
    try {
      ({ stdout } = await check);
    } catch (error) {
      const failure = error as Error & { code?: number; stdout?: string; stderr?: string; killed?: boolean };
      // Mentat explains a refused invocation on stderr, so show that instead of guessing.
      if (!failure.killed && !failure.stdout?.trim() && failure.stderr?.trim()) return result('unknown', failure.stderr.replace(/[\x00-\x1f\x7f-\x9f]/g, ' ').trim().slice(0, 500));
      if (failure.code !== 2 || failure.killed || typeof failure.stdout !== 'string') return result('unknown', `Mentat readiness check failed or timed out. ${readinessHelp}`);
      stdout = failure.stdout; exit = 2;
    } finally {
      this.readinessProcesses.delete(check.child);
    }
    try {
      const value = JSON.parse(stdout);
      if (!value || typeof value !== 'object' || Array.isArray(value) || value.schema_version !== 2 || !['pass', 'incomplete'].includes(value.status) || Object.entries(scope).some(([key, item]) => value[key] !== item) || !value.runtime || typeof value.runtime !== 'object' || Array.isArray(value.runtime) || !value.tools || typeof value.tools !== 'object' || Array.isArray(value.tools)) return result('unknown', 'Mentat returned an invalid or stale readiness result.');
      const refreshed = await this.refreshProject(this.project(projectId), true);
      if (refreshed.path !== scope.repo || refreshed.baseRevision !== scope.base || refreshed.contract.digest !== scope.contract_digest || !['approved', 'needs-approval'].includes(refreshed.contract.status)) { project = refreshed; return result('unknown', 'Project scope changed during the readiness check.'); }
      if (value.status === 'pass' && exit === 0) {
        if (Object.values(value.tools).some(tool => tool && typeof tool === 'object' && 'error' in tool)) return result('blocked', 'Mentat could not check a required tool. Check the paired Mentat installation, then select Check Again.');
        return result('ready', 'Docker verification is ready.');
      }
      if (value.status === 'incomplete' && exit === 2 && typeof value.detail === 'string' && value.detail.trim()) return result('blocked', value.detail.replace(/[\x00-\x1f\x7f-\x9f]/g, ' ').slice(0, 500));
    } catch { /* Invalid output or a failed scope refresh cannot establish readiness. */ }
    return result('unknown', 'Mentat returned an invalid or stale readiness result.');
  }
  // M10 contract review: the change since the newest earlier approval. A base or digest that moves during the call is a conflict.
  async contractChanges(projectId: string) {
    const project = this.project(projectId);
    const result = validateBridgeResult('spec.check', await this.bridge.call('spec.check', { repo: project.path, base: project.baseRevision, against: 'approved' }));
    const current = this.project(projectId);
    if (current.baseRevision !== project.baseRevision || current.contract.digest !== project.contract.digest) throw new ServiceError('The project contract changed. Load the changes again.', 409);
    return { base: result.base, contractDigest: result.contract_digest, delta: result.delta };
  }
  async openspecDraft(projectId: string) {
    const project = this.project(projectId);
    return validateBridgeResult('spec.importOpenspec', await this.bridge.call('spec.importOpenspec', { repo: project.path, base: project.baseRevision }));
  }
  async baseline(projectId: string, guard?: BaselineScope) {
    const project = await this.refreshProject(this.project(projectId), !!guard);
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    if (guard) {
      if (!matchesBaseline(project.contract, project.baseRevision, guard)) throw new ServiceError('Project scope changed. Review the contract and readiness again.', 409);
      const inFlight = this.all<Task>('task').find(task => task.projectId === projectId && task.baselineScope?.base === guard.base && task.baselineScope?.digest === guard.digest
        && (['queued', 'starting', 'verifying'].includes(task.status) || this.get<boolean>('quarantine', task.id)));
      if (inFlight) return inFlight;
    }
    const task: Task = { id: randomUUID(), projectId, title: `Check ${project.name} baseline`, goal: 'Run the approved independent checks against the original committed implementation. This does not launch a coding agent.', model: 'Mentat', effort: 'independent verification', status: 'review', createdAt: now(), updatedAt: now(), baseRevision: project.baseRevision, candidateRevision: project.baseRevision, ...(guard ? { baselineScope: { base: guard.base, digest: guard.digest } } : {}), assurance: { ...emptyAssurance(), status: 'pending', revision: project.baseRevision, freshness: 'current' } };
    this.saveTask(task); this.appendMessage(task.id, { role: 'system', text: task.goal });
    await this.verify(task.id); return this.task(task.id);
  }
  async createTask(input: { projectId: string; title: string; goal: string; backend?: TaskBackend; model?: string; effort?: string }) {
    await this.inspectRuntime();
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const registered = this.project(input.projectId);
    const backend = input.backend ?? 'claude';
    // Starting a Claude task after its automatic attempts ran out gets one more attempt.
    if (backend === 'claude' && this.claude.probeExhausted) await this.inspectClaude(true);
    const runtime = this.readiness?.[backend];
    if (!runtime?.authenticated || !runtime.sandboxSupported) throw new ServiceError(runtime?.detail ?? `${backendNames[backend]} is not ready for bounded execution.`, 503);
    const project = await this.refreshProject(registered);
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    // Settings hold the Codex defaults; Claude has one fixed model and effort.
    const stored = backend === 'codex' ? this.settings() : undefined;
    const modelId = input.model || stored?.model || runtime.models[0]?.id;
    const model = runtime.models.find(item => item.id === modelId); if (!model) throw new ServiceError(`Choose a model available to the signed-in ${backendNames[backend]} runtime.`);
    const effort = input.effort || stored?.effort || model.defaultEffort;
    if (!model.efforts.includes(effort)) throw new ServiceError('The selected effort is not supported by this model.');
    const task: Task = { id: randomUUID(), projectId: project.id, title: input.title, goal: input.goal, backend, model: model.id, effort, status: 'queued', createdAt: now(), updatedAt: now(), baseRevision: project.baseRevision, assurance: emptyAssurance() };
    this.db.transaction(() => { this.put('codingQueue', task.id, randomUUID()); this.put('task', task.id, task); this.appendMessage(task.id, { role: 'user', text: input.goal }); })(); this.changed(); void this.drain(); return task;
  }
  private appendMessage(id: string, input: Omit<Message, 'id' | 'createdAt'>) {
    this.taskLog.append(id, input); this.changed();
  }
  logPage(id: string, before?: string, limit?: number) {
    this.task(id);
    return this.taskLog.page(id, before, limit);
  }
  async changes(id: string, revision?: string) {
    const task = this.task(id), project = this.project(task.projectId);
    if (revision !== undefined && revision !== task.candidateRevision) throw new ServiceError('The candidate changed. Refresh the task.', 409);
    const diff = await candidateDiff(project.path, task.baseRevision, task.candidateRevision, task.worktreePath);
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    const current = this.task(id), currentProject = this.project(current.projectId);
    if (current.projectId !== task.projectId || current.baseRevision !== task.baseRevision || current.candidateRevision !== task.candidateRevision || current.worktreePath !== task.worktreePath || currentProject.path !== project.path) throw new ServiceError('The candidate changed. Refresh the task.', 409);
    return { diff, ...(task.candidateRevision ? {revision: task.candidateRevision} : {}) };
  }
  async detail(id: string, view: 'full' | 'summary' | 'history' = 'full'): Promise<TaskDetail> {
    const task = this.task(id);
    const controlTarget = this.controlTarget(task);
    const controlReceipts = this.scopedRecords<{receipt: ControlReceipt}>('controlReceipt', id).map(record => record.receipt);
    const diff = view === 'full' ? (await this.changes(id, task.candidateRevision)).diff : '';
    return {
      task, messages: view === 'full' ? this.taskLog.all(id) : view === 'history' ? this.taskLog.system(id) : [], requests: this.requests.get(id) ?? [],
      diff,
      controlTarget, controlReceipts, runHistory: this.scopedRecords<TaskRunHistory>('taskRun', id), decisionAttempts: this.decisionsFor(id).filter(attempt => attempt.kind !== 'contract.approval' && attempt.outcome !== 'prepared' && !this.committing.has(attempt.requestId)).map(({ tokenDigest: _digest, ...attempt }) => attempt),
    };
  }
  private controlTarget(task: Task): ControlTarget {
    const operationId = task.status === 'verifying' ? this.get<string>('operation', task.id) : undefined;
    const queueId = task.status === 'queued' ? this.get<{queueId?: string}>('verifyIntent', task.id)?.queueId ?? this.get<string>('codingQueue', task.id) : undefined;
    const execution = task.status === 'queued' ? ['queue',queueId] : task.status === 'verifying' ? ['verification',operationId] : ['turn',task.threadId,task.turnId];
    const identity = JSON.stringify([this.owner, task.id, ...execution]);
    return {identity, status:task.status, ...(task.threadId ? {threadId:task.threadId} : {}), ...(task.turnId ? {turnId:task.turnId} : {}), ...(operationId ? {operationId} : {})};
  }
  private async drain() {
    if (this.closed) return;
    const tasks = this.all<Task>('task');
    const quarantine = new Set((this.db.prepare("SELECT id FROM records WHERE kind='quarantine' AND value='true'").all() as {id:string}[]).map(row => row.id));
    let occupied = tasks.filter(task => occupiesSlot(task, quarantine.has(task.id))).length;
    const concurrency = this.settings().concurrency;
    for (const task of tasks) {
      if (occupied >= concurrency) return;
      if (task.status !== 'queued' || this.active.has(task.id)) continue;
      // Reserve the task synchronously before any worktree or runtime awaits.
      const verification = this.get<VerificationIntent>('verifyIntent', task.id);
      this.db.transaction(() => {
        this.db.prepare('DELETE FROM records WHERE kind IN (?,?) AND id=?').run('verifyIntent', 'codingQueue', task.id);
        task.status = 'starting'; this.saveTask(task);
      })();
      if (!quarantine.has(task.id)) occupied++;
      if (verification) {
        task.status = 'review'; this.saveTask(task);
        void this.verify(task.id, true, verification.proofCampaigns).catch(error => { if (this.closed) return; const current = this.task(task.id); current.status = 'review'; current.assurance = { ...emptyAssurance(), status: 'incomplete', detail: error.message }; this.saveTask(current); });
        continue;
      }
      const client = this.makeClient(task); this.active.set(task.id, client);
      void this.launch(task, client);
    }
  }
  // A record without a Claude backend is a Codex task, as withBackend reads it.
  private makeClient(task: Task): CodexClient | ClaudeClient {
    const options: ConstructorParameters<typeof CodexClient>[0] = { cwd: task.worktreePath ?? join(this.dataDir, 'workspaces', task.id), threadId: task.threadId, model: task.model, effort: task.effort,
      // Claude sends a turn ID with each turn; Codex sends only the thread ID.
      onIdentity: (identity: { threadId: string; turnId?: string }) => { if (this.closed) return; const current = this.task(task.id); current.threadId = identity.threadId; current.turnId = identity.turnId ?? current.turnId; this.saveTask(current); },
      onMessage: message => { if (!this.closed) this.appendMessage(task.id, message); },
      onRequest: request => { if (this.closed) return; const current = this.task(task.id); const requests = this.requests.get(task.id) ?? []; requests.push({ ...request, taskId: task.id, status: 'pending' }); this.requests.set(task.id, requests); current.status = 'waiting'; this.saveTask(current); },
      onCompleted: result => { void this.completed(task.id, result); },
    };
    return task.backend === 'claude' ? new this.claude({ ...options, dataDir: this.dataDir }) : new this.codex(options);
  }
  private async launch(task: Task, client: CodexClient | ClaudeClient) {
    try {
      task.worktreePath ??= join(this.dataDir, 'workspaces', task.id); this.saveTask(task);
      const worktree = await createWorktree(this.project(task.projectId).path, task.baseRevision, this.dataDir, task.id); if (this.closed) return; task.worktreePath = worktree.path; task.branch = worktree.branch; this.saveTask(task);
      if (this.closed) return;
      task.status = 'running'; this.saveTask(task);
      const prompt = this.get<string>('nextPrompt', task.id) ?? task.goal;
      // Claude reports no turn ID, so its start result has no turnId.
      const identity: { threadId: string; turnId?: string } = await client.start(prompt); if (this.closed) { client.close(); return; } const current = this.task(task.id); current.threadId = identity.threadId; current.turnId = identity.turnId; this.saveTask(current);
    } catch (error) { if (this.closed) return; const current = this.task(task.id); if (!['starting','running','waiting'].includes(current.status)) return; current.status = 'failed'; current.error = (error as Error).message; this.saveTask(current); client.close(); this.active.delete(task.id); void this.drain(); }
  }
  private async completed(id: string, result: { status: 'completed' | 'interrupted' | 'failed'; error?: string; tokens?: number }) {
    if (this.closed) return;
    const client = this.active.get(id); if (!client) return;
    try {
      let task = this.task(id); task.tokens = result.tokens;
      for (const request of this.requests.get(id) ?? []) if (request.status === 'pending') request.status = 'expired';
      if (result.status !== 'completed') { task.status = result.status === 'interrupted' ? 'interrupted' : 'failed'; task.error = result.error ?? 'The coding turn was interrupted. Changes are preserved.'; this.saveTask(task); return; }
      task.status = 'capturing'; this.saveTask(task);
      const head = await git(task.worktreePath!, 'rev-parse', 'HEAD^{commit}');
      if (this.closed) return;
      this.put('captureIntent', id, { head });
      const candidate = await captureCandidate(this.project(task.projectId).path, task.worktreePath!, task.id, task.candidateRevision ?? task.baseRevision, head);
      if (this.closed) return;
      task = this.task(id);
      if (candidate) { task.candidateRevision = candidate; task.assurance = { ...emptyAssurance(), status: 'pending', freshness: 'current', revision: candidate }; }
      task.status = 'review'; this.db.transaction(() => { this.saveTask(task); this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('captureIntent', id); })();
      if (task.candidateRevision) await this.verify(id);
      else this.appendMessage(id, { role: 'system', text: 'The turn finished without implementation changes. No candidate or assurance result was manufactured.' });
    } catch (error) { if (this.closed) return; const task = this.task(id); const unfinishedCapture = !!this.get('captureIntent', id); task.status = unfinishedCapture ? 'interrupted' : 'failed'; if (unfinishedCapture) this.put('quarantine', id, true); task.error = (error as Error).message; this.saveTask(task); }
    finally { client.close(); this.active.delete(id); void this.drain(); }
  }
  async message(id: string, text: string) {
    const task = this.task(id); const active = this.active.get(id);
    if (task.workspaceRemoved) throw new ServiceError('This workspace was explicitly removed. Start a new task for further coding.', 409);
    if (task.model === 'Mentat') throw new ServiceError('This is a verification-only task. Start a coding task from its project.', 409);
    if (this.taskLocks.has(id)) throw new ServiceError('A candidate operation is in progress. Wait for its result.', 409);
    if (active && ['running', 'waiting'].includes(task.status)) { await active.send(text); this.appendMessage(id, { role: 'user', text }); return { sent: true }; }
    if (task.status === 'interrupted') throw new ServiceError('Interrupted work requires runtime reconciliation before resuming. The preserved workspace is available for inspection.', 409);
    if (!['review', 'accepted', 'failed'].includes(task.status)) throw new ServiceError('This task cannot receive a new turn yet.', 409);
    if (this.get('captureIntent', id)) throw new ServiceError('An unfinished checkpoint requires inspected recovery before another coding turn.', 409);
    this.db.transaction(() => {
      this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('verifyIntent', id);
      this.appendMessage(id, { role: 'user', text }); this.put('nextPrompt', id, text); this.put('codingQueue', id, randomUUID()); task.status = 'queued'; task.error = undefined; task.assurance = { ...task.assurance, accepted: false, freshness: 'historical' }; this.saveTask(task);
    })(); void this.drain(); return { queued: true };
  }
  async recover(id: string, confirmedStopped: boolean) {
    const task = this.task(id);
    if (!confirmedStopped || task.status !== 'interrupted' || this.active.has(id) || this.taskLocks.has(id)) throw new ServiceError('Inspect and confirm the previous operation has stopped before recovery.', 409);
    this.taskLocks.add(id);
    try {
      const candidate = task.model === 'Mentat' ? undefined : await recoverCheckpoint(this.project(task.projectId).path, task.baseRevision, this.dataDir, id, task.candidateRevision, this.get<{head:string}>('captureIntent', id));
      if (this.closed) throw new ServiceError('The local service is stopping.', 503);
      if (candidate && candidate !== task.candidateRevision) { task.candidateRevision = candidate; task.assurance = { ...emptyAssurance(), status: 'pending', revision: candidate }; }
      task.status = 'review'; task.error = undefined; task.assurance = { ...task.assurance, freshness: 'unknown', eligible: false };
      this.db.transaction(() => {
        this.db.prepare('DELETE FROM records WHERE kind IN (?,?) AND id=?').run('verifyIntent', 'captureIntent', id);
        this.put('quarantine', id, false); this.saveTask(task);
        this.appendMessage(id, { role: 'system', text: 'The local operator confirmed that prior work stopped. Proven committed checkpoints were reconciled without committing workspace changes. No earlier command, approval or verification was replayed. Inspect the preserved workspace and send fresh direction or explicitly verify the captured candidate.' });
      })();
      void this.drain(); return task;
    } catch (error) { if (this.closed) throw new ServiceError('The local service is stopping.', 503); if (error instanceof ServiceError) throw error; throw new ServiceError((error as Error).message, 409); }
    finally { this.taskLocks.delete(id); }
  }
  archive(id: string) {
    const task = this.task(id);
    if (!['review','accepted','failed','canceled'].includes(task.status) || this.active.has(id) || this.taskLocks.has(id) || this.get<boolean>('quarantine', id)) throw new ServiceError('Only settled tasks can be archived.', 409);
    task.archived = !task.archived; this.saveTask(task); return task;
  }
  async cleanup(id: string) {
    const task = this.task(id);
    if (!task.archived || !task.worktreePath || this.active.has(id) || this.taskLocks.has(id) || this.get<boolean>('quarantine', id)) throw new ServiceError('Archive and settle the task before workspace cleanup.', 409);
    this.taskLocks.add(id);
    try {
      const expected = join(this.dataDir, 'workspaces', id);
      if (task.worktreePath !== expected || await realpath(expected) !== expected) throw new ServiceError('Workspace identity changed; cleanup refused.', 409);
      if (await git(expected, 'status', '--porcelain', '--ignored', '--untracked-files=all')) throw new ServiceError('Workspace contains changed, untracked or ignored files. Inspect and preserve them with your Git tools before cleanup.', 409);
      await git(this.project(task.projectId).path, 'worktree', 'remove', expected);
      task.workspaceRemoved = true; task.worktreePath = undefined; this.saveTask(task); return task;
    } finally { this.taskLocks.delete(id); }
  }
  async interrupt(id: string, input: {requestId?:string; expectedIdentity?:string; expectedStatus?:Task['status']; expectedThreadId?:string; expectedTurnId?:string; expectedOperationId?:string} = {}): Promise<ControlReceipt> {
    const requestId=input.requestId ?? randomUUID(), key=`${id}:${requestId}`, intent={expectedIdentity:input.expectedIdentity,expectedStatus:input.expectedStatus,expectedThreadId:input.expectedThreadId,expectedTurnId:input.expectedTurnId,expectedOperationId:input.expectedOperationId};
    const previous=this.get<{intent:typeof intent;receipt:ControlReceipt}>('controlReceipt',key);
    if (previous) { if (JSON.stringify(previous.intent)!==JSON.stringify(intent)) throw new ServiceError('This request ID belongs to a different interrupt intent.',409); return previous.receipt; }
    const task=this.task(id), target=this.controlTarget(task);
    if ((intent.expectedIdentity !== undefined && intent.expectedIdentity !== target.identity) || (intent.expectedStatus !== undefined && intent.expectedStatus !== target.status) || (intent.expectedThreadId !== undefined && intent.expectedThreadId !== target.threadId) || (intent.expectedTurnId !== undefined && intent.expectedTurnId !== target.turnId) || (intent.expectedOperationId !== undefined && intent.expectedOperationId !== target.operationId)) throw new ServiceError('The operation changed. Refresh before interrupting.',409);
    const client=this.active.get(id);
    if (task.status === 'verifying' ? !target.operationId : task.status !== 'queued' && !client) throw new ServiceError('There is no confirmed active operation to interrupt.',409);
    if (this.scopedRecords<{receipt: ControlReceipt}>('controlReceipt', id).some(record => record.receipt.target.identity === target.identity)) {
      throw new ServiceError('An interruption request is already recorded for this operation. Inspect its receipt before taking further action.', 409);
    }
    const receipt:ControlReceipt={requestId,taskId:id,actor:'local-operator',source:'duke',requestedAt:now(),target,outcome:'unknown',detail:'Request recorded; outcome is not yet established.'};
    this.put('controlReceipt',key,{intent,receipt}); this.changed();
    try {
      if (task.status === 'queued') { this.db.transaction(() => { const verification = this.get<{priorStatus?: Task['status']}>('verifyIntent',id); this.db.prepare('DELETE FROM records WHERE kind IN (?,?) AND id=?').run('verifyIntent','codingQueue',id); task.status = verification ? (verification.priorStatus === 'accepted' ? 'accepted' : 'review') : 'canceled'; this.saveTask(task); })(); receipt.outcome='confirmed'; receipt.detail='Queued work was canceled before execution.'; }
      else if (task.status === 'verifying' && target.operationId) { const result=await this.bridge.call('verification.cancel',{operationId:target.operationId}); if (result.operationId !== target.operationId) throw new Error('Cancellation response identity mismatch.'); receipt.outcome=result.status === 'canceled' ? 'confirmed' : result.status === 'cancel_requested' ? 'requested' : 'unknown'; receipt.detail=result.status === 'canceled' ? 'Mentat confirmed cancellation.' : `Mentat reports ${result.status}; inspect the operation for its outcome.`; }
      else { await client!.interrupt(); receipt.outcome='requested'; receipt.detail='Interruption requested; runtime completion is not established.'; if (!this.closed) this.appendMessage(id,{role:'system',text:'Interruption requested. Waiting for the runtime to report its outcome.'}); }
    } catch { receipt.outcome='unknown'; receipt.detail='The interruption outcome is unknown; do not replay it automatically.'; }
    if (!this.closed) { this.put('controlReceipt',key,{intent,receipt}); this.changed(); } return receipt;
  }
  async respond(id: string, requestId: string, decision: 'approved' | 'declined', answers?: Record<string, string>) {
    const client = this.active.get(id), request = this.requests.get(id)?.find(item => item.id === requestId);
    if (!client || request?.status !== 'pending') throw new ServiceError('This native request has expired.', 409);
    await client.respond(requestId, decision, answers); if (this.closed) return { decision }; request.status = decision; const task = this.task(id); task.status = 'running'; this.saveTask(task); return { decision };
  }
  async verify(id: string, reserved = false, proofCampaigns?: string[]) {
    const task = this.task(id); if (!task.candidateRevision) throw new ServiceError('No committed candidate is available.', 409);
    if (!['review','accepted'].includes(task.status) || this.taskLocks.has(id)) throw new ServiceError('Verification requires an idle, captured candidate.', 409);
    const project = this.project(task.projectId);
    const occupied = reserved ? 0 : this.all<Task>('task').filter(item => item.id !== id && occupiesSlot(item, !!this.get<boolean>('quarantine', item.id))).length;
    if (!reserved && occupied >= this.settings().concurrency) { this.db.transaction(() => { this.put('verifyIntent', id, { queueId: randomUUID(), priorStatus: task.status, proofCampaigns }); task.status = 'queued'; this.saveTask(task); })(); return task; }
    this.taskLocks.add(id); this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('verifyIntent', id); task.status = 'starting'; this.saveTask(task);
    let requested = false;
    try {
      project.contract = await this.bridge.call('project.inspect', { ...this.scope(project), base: task.baseRevision });
      if (this.closed) return task;
      if (task.baselineScope && !matchesBaseline(project.contract, task.baseRevision, task.baselineScope)) {
        throw new ServiceError('Baseline scope changed. Review the current contract before starting a new baseline.', 409);
      }
      this.saveScopedContract(project.id, task.baseRevision, project.contract);
      if (project.contract.status !== 'approved') { task.status = 'review'; task.assurance = { ...emptyAssurance(), revision: task.candidateRevision, freshness: 'current', detail: project.contract.detail ?? 'Adopt the exact contract baseline before verification.' }; this.saveTask(task); return task; }
      const hello = await this.bridge.call('initialize');
      if (this.closed) return task;
      const operationId = randomUUID(); this.put('operation', id, operationId);
      const dispatched: OperationScope = {operationId, repo:project.path, base:task.baseRevision, revision:task.candidateRevision!, digest:project.contract.digest, producer:hello.instanceId};
      this.put('operationScope', id, dispatched);
      const current = this.task(id);
      const currentProject = this.project(task.projectId);
      if (current.candidateRevision !== task.candidateRevision || current.baseRevision !== task.baseRevision || currentProject.path !== project.path || (currentProject.baseRevision === task.baseRevision && currentProject.contract.digest !== project.contract.digest)) throw new ServiceError('Candidate changed during verification preparation.', 409);
      this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('verifyIntent', id);
      requested = true;
      await this.bridge.call('verification.start', { ...this.scope(project, task), operationId, proofCampaigns });
      if (this.closed) return task;
      task.status = 'verifying'; task.assurance = { ...task.assurance, status: 'running', eligible: false, accepted: false }; this.saveTask(task);
      this.pollOperation(id, operationId); return task;
    } catch (error) { if (this.closed) return task; task.status = requested ? 'interrupted' : 'review'; if (requested) this.put('quarantine', id, true); task.assurance = { ...emptyAssurance(), status: 'incomplete', revision: task.candidateRevision, freshness: 'unknown', detail: (error as Error).message }; this.saveTask(task); return task; }
    finally { this.taskLocks.delete(id); void this.drain(); }
  }
  private pollOperation(id: string, operationId: string) {
    const timer = setTimeout(async () => {
      this.polling.delete(id); if (this.closed) return;
      try {
        const operation = await this.bridge.call('operation.get', { operationId });
        if (this.closed) return;
        if (operation.operationId !== operationId) throw new Error('Verification operation identity changed.');
        if (operation.status === 'running' || operation.status === 'cancel_requested') { this.pollOperation(id, operationId); return; }
        const task = this.task(id); if (task.status !== 'verifying' || this.get<string>('operation', id) !== operationId) return;
        const dispatched = this.get<OperationScope>('operationScope', id), originalProject = this.project(task.projectId);
        if (dispatched && (dispatched.operationId !== operationId || dispatched.repo !== originalProject.path || dispatched.base !== task.baseRevision || dispatched.revision !== task.candidateRevision)) throw new Error('Verification operation scope changed.');
        const sameOperation = () => {
          const current = this.task(id);
          return current.status === 'verifying' && this.get<string>('operation', id) === operationId && current.candidateRevision === task.candidateRevision && current.baseRevision === task.baseRevision && current.projectId === task.projectId && this.project(current.projectId).path === originalProject.path;
        };
        if (operation.runId && operation.status === 'completed') {
          let assurance: Assurance | undefined;
          if (dispatched?.producer && dispatched.digest && operation.assurance && dispatched.operationId === operationId && dispatched.revision === task.candidateRevision && dispatched.base === task.baseRevision) {
            const hello = await this.bridge.call('initialize');
            if (this.closed) return;
            if (!sameOperation()) return;
            if (hello.instanceId === dispatched.producer && operation.assurance.runId === operation.runId && operation.assurance.revision === dispatched.revision && operation.assurance.base === dispatched.base && operation.assurance.contractDigest === dispatched.digest) assurance = operation.assurance;
          }
          if (!assurance) {
            const result = await this.bridge.call('runs.get', {runId:operation.runId, revision:task.candidateRevision});
            if (this.closed) return;
            if (!sameOperation()) return;
            assurance = result.assurance;
            if (!assurance || assurance.runId !== operation.runId || assurance.revision !== task.candidateRevision || (assurance.base !== undefined && assurance.base !== task.baseRevision) || (dispatched?.digest && assurance.contractDigest !== dispatched.digest)) throw new Error('Verification evidence scope changed.');
          }
          const project = this.project(task.projectId);
          const digest = dispatched ? dispatched.digest : originalProject.contract.digest;
          const scopeChanged = project.baseRevision === task.baseRevision && project.contract.digest !== digest;
          task.assurance = scopeChanged ? {...assurance, freshness:'historical', eligible:false} : assurance;
        } else task.assurance = { ...emptyAssurance(), status: 'incomplete', detail: operation.error ?? `Verification ${operation.status}; no complete result exists.` };
        const uncertain = operation.status === 'interrupted' || /termination is not established/i.test(operation.error ?? '');
        task.status = uncertain ? 'interrupted' : 'review'; this.put('quarantine', id, uncertain); this.saveTask(task); void this.drain();
      } catch (error) { if (this.closed) return; const task = this.task(id); if (task.status !== 'verifying' || this.get<string>('operation', id) !== operationId) return; task.status = 'interrupted'; task.error = `Verification outcome is unknown: ${(error as Error).message}`; this.put('quarantine', id, true); task.assurance.freshness = 'unknown'; this.saveTask(task); }
    }, 700); this.polling.set(id, timer);
  }
  // One durable path for every decision kind: prepare records the request, commit records "unknown" before the Mentat write,
  // and only a journal entry that matches the prepared request confirms it. Unknown outcomes are reconciled with decision.get, never replayed.
  private subjectMatches(kind: DecisionKind, subject: DecisionSubject, project: Project, task?: Task) {
    if (kind === 'contract.approval') return 'repo' in subject && subject.repo === project.path && subject.base === project.baseRevision && subject.contract_digest === project.contract.digest;
    return !!task && 'runId' in subject && taskMatchesEvaluation(task, project, subject);
  }
  // Review and acceptance decisions target a task. The other kinds target a project, a workspace or an audit rule.
  private decisionTask(attempt: DecisionAttempt) { return attempt.kind === 'acceptance' || attempt.kind === 'review' ? this.task(attempt.target) : undefined; }
  // The one precondition for prepare and commit, so a decision that was allowed at prepare is re-checked by the same rules at commit.
  // Task locks are not part of it: a locked task is retryable, not refused.
  private decisionPermitted(kind: DecisionKind, choice: DecisionChoice, task: Task) {
    const evidence = task.assurance;
    if (!['review', 'accepted'].includes(task.status) || !task.candidateRevision || evidence.revision !== task.candidateRevision || !evidence.runId || !evidence.contractDigest) return false;
    if (kind === 'acceptance') return evidence.freshness === 'current' && evidence.status === 'pass' && evidence.eligible && !evidence.accepted && this.acceptanceOpen(task);
    if (kind === 'review') return task.status === 'review' && !evidence.accepted && (choice === 'resume' ? evidence.review?.status === 'defer' : evidence.review?.status === 'pending');
    return true;
  }
  private decisionCurrent(attempt: DecisionAttempt) {
    if (attempt.kind === 'contract.approval') return this.subjectMatches(attempt.kind, attempt.subject, this.project(attempt.target));
    // Mentat rebuilds these subjects at commit, so Duke has nothing else to recheck.
    if (attempt.kind === 'scope.approval' || attempt.kind === 'rule.decision' || attempt.kind === 'intent.answers') return true;
    const task = this.task(attempt.target), project = this.project(task.projectId);
    return this.decisionPermitted(attempt.kind, attempt.choice, task) && this.subjectMatches(attempt.kind, attempt.subject, project, task);
  }
  // Decision records are keyed by request, so the target is read from each record body.
  private decisionsFor(target: string) { return (this.db.prepare("SELECT value FROM records WHERE kind='decision' AND json_extract(value,'$.target')=? ORDER BY rowid").all(target) as { value: string }[]).map(row => JSON.parse(row.value) as DecisionRecord); }
  private decisionUnknown(target: string) { return this.decisionsFor(target).some(attempt => attempt.outcome === 'unknown'); }
  // Acceptance needs an open review: none recorded, or still pending.
  private acceptanceOpen(task: Task) { return !task.assurance.review || task.assurance.review.status === 'pending'; }
  private expirePrepared() {
    for (const attempt of this.all<DecisionRecord>('decision')) if (attempt.outcome === 'prepared' && Date.parse(attempt.expiresAt) <= Date.now()) this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('decision', attempt.requestId);
  }
  async prepareDecision(input: DecisionPrepareInput): Promise<PreparedDecision> {
    this.expirePrepared();
    const requestId = randomUUID();
    let project: Project | undefined, task: Task | undefined, choice: DecisionChoice, target: string, params: Record<string, unknown>;
    if (input.kind === 'contract.approval') {
      if (this.decisionUnknown(input.projectId)) throw new ServiceError(unknownApproval, 409);
      project = await this.refreshProject(this.project(input.projectId), true);
      if (this.closed) throw new ServiceError('The local service is stopping.', 503);
      choice = 'approve'; target = project.id; params = this.scope(project);
    } else if (input.kind === 'scope.approval' || input.kind === 'rule.decision') {
      // The route body is the whole Mentat param set; the subject comes back from decision.prepare.
      choice = input.kind === 'scope.approval' ? 'approve' : input.action;
      target = input.kind === 'scope.approval' ? input.workspaceId : `${input.auditId}:${input.obligationId}`;
      if (this.decisionUnknown(target)) throw new ServiceError(unknownDecisionTarget, 409);
      params = input;
    } else if (input.kind === 'intent.answers') {
      // A question is answered once per run; Mentat refuses an unknown question or audit that is not completed.
      choice = 'answer'; target = `${input.auditId}:${input.questionId}`;
      if (this.decisionUnknown(target)) throw new ServiceError(unknownDecisionTarget, 409);
      params = input;
    } else {
      task = this.task(input.taskId); project = this.project(task.projectId); target = task.id;
      choice = input.kind === 'acceptance' ? 'accept' : input.action;
      if (input.kind === 'acceptance' && task.assurance.accepted) throw new ServiceError('This candidate is already accepted.', 409);
      if (input.kind === 'acceptance' && !this.acceptanceOpen(task)) throw new ServiceError('Resolve the deferred or rejected review before accepting this candidate.', 409);
      if (this.taskLocks.has(task.id) || task.assurance.freshness !== 'current' || !this.decisionPermitted(input.kind, choice, task)) throw new ServiceError(input.kind === 'review' ? 'The review decision is unavailable for this evaluation.' : 'Review requires an idle captured candidate.', 409);
      if (this.decisionUnknown(task.id)) throw new ServiceError(unknownTaskDecision, 409);
      params = { ...this.scope(project, task), runId: task.assurance.runId, ...(input.kind === 'review' ? { action: input.action, reason: input.reason ?? '' } : {}) };
    }
    let result: DecisionReview | { entry: DecisionEntry };
    try { result = validateBridgeResult('decision.prepare', await this.bridge.call('decision.prepare', { ...params, kind: input.kind, requestId })); }
    // Prepare journals nothing, so a Mentat refusal here is final, e.g. an approval for a subject that is already approved.
    // A missing audit or workspace is not_found, which keeps its 404 mapping.
    catch (error) { if (error instanceof MentatError && error.code !== 'not_found') throw new ServiceError(error.message, 409); throw error; }
    if (this.closed) throw new ServiceError('The local service is stopping.', 503);
    if ('entry' in result) throw new ServiceError('Mentat already recorded this request. Reconcile it instead of preparing again.', 409);
    const review: DecisionReview = result;
    if (review.kind !== input.kind || review.choice !== choice) throw new ServiceError('Mentat returned a different decision.', 409);
    if ((input.kind === 'contract.approval' || input.kind === 'scope.approval') && (!review.artifacts?.length || review.artifacts.some(file => file.truncated))) throw new ServiceError(`Mentat must provide complete committed verification inputs before ${input.kind === 'contract.approval' ? 'contract adoption' : 'scope approval'}. Upgrade the bridge or inspect this scope externally.`, 409);
    const reason = input.kind === 'review' ? input.reason ?? '' : input.kind === 'rule.decision' || input.kind === 'intent.answers' ? input.reason : undefined;
    const attempt: DecisionRecord = { requestId, kind: input.kind, target, subject: review.subject, subjectDigest: review.subjectDigest, choice, ...(reason !== undefined ? { reason } : {}), expiresAt: review.expiresAt, outcome: 'prepared', tokenDigest: tokenDigest(review.token) };
    if (!this.decisionCurrent(attempt)) throw new ServiceError('The reviewed scope changed. Review the current scope again.', 409);
    this.put('decision', requestId, attempt); this.changed();
    if (input.kind !== 'contract.approval') return { ...review, requestId, ...(reason !== undefined ? { reason } : {}) };
    const presentation = await readContractPresentation(project!.path, project!.baseRevision);
    return { ...review, requestId, ...(presentation ? { presentation: [...presentation].map(([claimId, value]) => ({ id: claimId, ...value })) } : {}) };
  }
  // Commit is single-flight per request. The guard checks and the unknown claim run with no await between them, so no second commit can reach Mentat with the same token.
  async commitDecision(requestId: string, token: string): Promise<{ entry: DecisionEntry }> {
    const current = this.get<DecisionRecord>('decision', requestId);
    if (!current) throw new ServiceError('Decision request not found. Review the current scope again.', 404);
    assertToken(current, token);
    // A confirmed request answers from its record: no Mentat or git call, and no wait for another approval.
    if (current.outcome === 'confirmed') return { entry: current.entry! };
    if (this.committing.has(requestId)) throw new ServiceError('This decision is already being committed. Check its decision receipt instead of deciding again.', 409);
    if (current.kind === 'contract.approval' && [...this.committing.values()].includes(current.target)) throw new ServiceError('A contract approval for this project is already being committed. Wait for it to settle, then check its decision receipt.', 409);
    this.committing.set(requestId, current.target);
    try {
      const blocked = this.blockedAttempt(current); if (blocked) throw blocked;
      if (current.kind === 'contract.approval') await this.refreshProject(this.project(current.target), true);
      if (this.closed) throw new ServiceError('The local service is stopping.', 503);
      const attempt = this.get<DecisionRecord>('decision', requestId);
      if (!attempt) throw new ServiceError('Decision request not found. Review the current scope again.', 404);
      const late = this.blockedAttempt(attempt); if (late) throw late;
      const task = this.decisionTask(attempt);
      if (this.decisionUnknown(attempt.target)) throw new ServiceError(attempt.kind === 'contract.approval' ? unknownApproval : task ? unknownTaskDecision : unknownDecisionTarget, 409);
      if (task && this.taskLocks.has(task.id)) throw new ServiceError('Another decision for this task is in progress. Check again when it settles.', 409);
      // Nothing was written, so this is a definite refusal: the attempt closes and the reviewer prepares again.
      if (!this.decisionCurrent(attempt)) { this.put('decision', requestId, { ...attempt, outcome: 'refused' }); this.changed(); throw new ServiceError('The reviewed scope changed. Review the current scope again.', 409); }
      // Recorded before the write, so a lost reply can only be reconciled, never replayed.
      attempt.outcome = 'unknown'; this.put('decision', requestId, attempt); this.changed();
      if (task) this.taskLocks.add(task.id);
      try {
        let entry: DecisionEntry;
        try { entry = validateBridgeResult('decision.commit', await this.bridge.call('decision.commit', { requestId, token })).entry; }
        catch (error) {
          if (error instanceof MentatNotSent && !this.closed) { this.put('decision', requestId, { ...attempt, outcome: 'prepared' }); this.changed(); }
          // A definite refusal journaled nothing. Anything else, including internal, a timeout or a lost reply, stays unknown for decision.get.
          else if (error instanceof MentatError && definiteRefusals.has(error.code) && !this.closed) this.settle(requestId, 'refused');
          throw error;
        }
        if (this.closed) return { entry };
        if (!decisionEntryMatches(entry, attempt)) { this.settle(requestId, 'refused'); throw mismatchedEntry(entry); }
        this.settle(requestId, 'confirmed', entry);
        await this.refreshDecided(attempt);
        return { entry };
      } finally { if (task) this.taskLocks.delete(task.id); }
    } finally { this.committing.delete(requestId); }
  }
  // Outcomes that cannot be committed. Each is answered from the record alone, without Mentat or git.
  private blockedAttempt(attempt: DecisionRecord) {
    if (attempt.outcome === 'unknown') return new ServiceError('This decision was sent but its outcome is unknown. Check its decision receipt instead of deciding again.', 409);
    if (attempt.outcome === 'refused') return new ServiceError('This decision was refused, so it cannot be committed. Review the current scope again.', 409);
    if (attempt.outcome !== 'prepared') return new ServiceError('This decision was already used. Review the current scope again.', 409);
    if (Date.parse(attempt.expiresAt) <= Date.now()) return new ServiceError('This decision expired. Review the current scope again.', 409);
    return undefined;
  }
  // Only the unknown record this call wrote may be settled. A confirmed or refused record is never overwritten.
  private settle(requestId: string, outcome: 'confirmed' | 'refused', entry?: DecisionEntry) {
    const attempt = this.get<DecisionRecord>('decision', requestId);
    if (!attempt || attempt.outcome !== 'unknown') return;
    this.put('decision', requestId, { ...attempt, outcome, ...(entry ? { entry } : {}) }); this.changed();
  }
  async reconcileDecision(requestId: string): Promise<{ entry: DecisionEntry }> {
    const attempt = this.get<DecisionRecord>('decision', requestId);
    if (!attempt) throw new ServiceError('Decision request not found.', 404);
    if (attempt.outcome === 'confirmed') return { entry: attempt.entry! };
    if (attempt.outcome !== 'unknown') throw new ServiceError('This decision has no unknown outcome to reconcile.', 409);
    if (this.committing.has(requestId)) throw new ServiceError('This decision is still being committed. Check again when it settles.', 409);
    let entry: DecisionEntry;
    try { entry = validateBridgeResult('decision.get', await this.bridge.call('decision.get', { requestId })).entry; }
    catch (error) {
      if (!(error instanceof MentatError) || error.code !== 'not_found') throw error;
      // The journal has no entry, so the write did not happen. The outcome is closed without replaying the decision.
      this.settle(requestId, 'refused');
      throw new ServiceError('Mentat has no journal entry for this decision, so it was not recorded. Prepare it again if it is still needed.', 409);
    }
    if (!decisionEntryMatches(entry, attempt)) { this.settle(requestId, 'refused'); throw mismatchedEntry(entry); }
    this.settle(requestId, 'confirmed', entry);
    // The entry is already confirmed. Evidence refresh is skipped while a candidate operation holds the task; the next snapshot catches up.
    const task = this.decisionTask(attempt);
    if (task && !this.taskLocks.has(task.id)) { this.taskLocks.add(task.id); try { await this.refreshDecided(attempt); } finally { this.taskLocks.delete(task.id); } }
    return { entry };
  }
  // The journal entry is authoritative, so evidence refresh failures never undo a confirmed decision.
  private async refreshDecided(attempt: DecisionRecord) {
    if (attempt.kind === 'scope.approval' || attempt.kind === 'rule.decision' || attempt.kind === 'intent.answers') return;
    try {
      if (attempt.kind === 'contract.approval') {
        const project = this.project(attempt.target);
        const contract = await this.bridge.call('project.inspect', this.scope(project));
        if (!this.closed) this.saveScopedContract(project.id, project.baseRevision, contract);
        return;
      }
      const evaluation = attempt.subject as DecisionEvaluation;
      const result = await this.bridge.call('runs.get', { runId: evaluation.runId, revision: evaluation.revision });
      // Read the task after the await: it may have changed while Mentat answered.
      const current = this.task(attempt.target);
      if (this.closed || !['review', 'accepted'].includes(current.status) || !matchesEvaluationEvidence(result, evaluation) || !taskMatchesEvaluation(current, this.project(current.projectId), evaluation)) return;
      current.assurance = result.assurance;
      if (['review', 'accepted'].includes(current.status)) current.status = current.assurance.accepted ? 'accepted' : 'review';
      this.saveTask(current);
    } catch { /* The next snapshot refreshes evidence. */ }
  }
  async requirements(id: string, requestedBase?: string): Promise<ProjectRequirements> {
    const project = this.project(id), base = project.baseRevision;
    if (requestedBase !== undefined && requestedBase !== base) throw new ServiceError('The project base changed. Refresh the project.', 409);
    const result: ProjectRequirements = { projectId: id, base, status: 'unavailable', requirements: [], unmatchedClaims: [] };
    if (!/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(base)) return result;
    const fasPath = '.mentat/fas.json', mappingPath = '.mentat/project-contract-links.json';
    let raw: string, rawMapping: string | undefined;
    try {
      const entries = (await git(project.path, 'ls-tree', base, '--', fasPath, mappingPath)).split('\n');
      const entryFor = (path: string) => entries.find(entry => entry.endsWith('\t' + path));
      const fasEntry = entryFor(fasPath), mappingEntry = entryFor(mappingPath);
      if (!fasEntry) return { ...result, status: 'missing' };
      if ([fasEntry, mappingEntry].some(entry => entry && !/^100(?:644|755) blob [a-f0-9]+\t/.test(entry))) return { ...result, status: 'invalid' };
      [raw, rawMapping] = await Promise.all([
        readLocalGitBlob(project.path, `${base}:${fasPath}`),
        mappingEntry ? readLocalGitBlob(project.path, `${base}:${mappingPath}`) : undefined,
      ]);
    } catch { return result; }
    try {
      const parse = (source: string) => {
        if (Buffer.byteLength(source) > 256 * 1024) throw Error();
        return JSON.parse(source);
      };
      const data = parse(raw), mapping = rawMapping === undefined ? undefined : parse(rawMapping);
      const str = (v: unknown, max = 4096): v is string => typeof v === 'string' && v.length > 0 && v.length <= max && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(v);
      if (data?.schema_version !== 1 || !Array.isArray(data.requirements) || data.requirements.length > 500 || !Array.isArray(data.claims) || data.claims.length > 500) throw Error();
      if (mapping !== undefined && (mapping?.schema_version !== 1 || mapping.path !== '.mentat/contract.json' || !Array.isArray(mapping.claims) || mapping.claims.length > 500)) throw Error();
      const ids = new Set<string>();
      for (const r of data.requirements) {
        if (!r || ![r.id,r.area,r.statement,r.origin,r.spec_path,r.status].every(v => str(v)) || ids.has(r.id) || !Array.isArray(r.citations) || r.citations.length > 100 || !r.citations.every((c: any) => c && str(c.path) && str(c.revision, 64) && str(c.source))) throw Error();
        ids.add(r.id); result.requirements.push({ id:r.id, area:r.area, statement:r.statement, origin:r.origin, specPath:r.spec_path, citations:r.citations.map((c: any) => ({path:c.path, revision:c.revision, source:c.source})), status:r.status, claims:[] });
      }
      const claimIds = new Set<string>(); let linkCount = 0;
      const mappings = mapping?.claims ?? [];
      const mappedIds = new Set<string>(mappings.map((claim: {id?: string} | null) => claim?.id));
      const allClaims = [...data.claims.filter((claim: {id?: string} | null) => !claim?.id || !mappedIds.has(claim.id)), ...mappings];
      for (const c of allClaims) {
        if (!c || !str(c.id) || !str(c.statement) || claimIds.has(c.id) || (c.gap !== undefined && !str(c.gap)) || !Array.isArray(c.requirement_ids) || c.requirement_ids.length > 500 || !c.requirement_ids.every((v: unknown) => str(v))) throw Error();
        claimIds.add(c.id); linkCount += c.requirement_ids.length; if (linkCount > 5000) throw Error();
        const active = project.contract.claims.some(claim => claim.id === c.id && claim.statement === c.statement);
        if (!active) result.unmatchedClaims.push({id:c.id, statement:c.statement, reason:'No exact active contract claim matches this ID and statement.'});
        for (const requirementId of c.requirement_ids) {
          const requirement = result.requirements.find(r => r.id === requirementId);
          if (requirement) requirement.claims.push({id:c.id, statement:c.statement, active, ...(c.gap ? {gap:c.gap} : {})});
          else result.unmatchedClaims.push({id:c.id, statement:c.statement, reason:`Unknown requirement ID: ${requirementId}`});
        }
      }
      for (const claim of project.contract.claims) if (!claimIds.has(claim.id)) result.unmatchedClaims.push({id:claim.id, statement:claim.statement, reason:'Active contract claim has no requirements mapping.'});
      result.status = 'available';
      const current = this.project(id); if (current.baseRevision !== base || JSON.stringify(current.contract) !== JSON.stringify(project.contract)) throw new ServiceError('The project scope changed. Refresh the project.', 409);
      return result;
    } catch (error) { if (error instanceof ServiceError) throw error; return { ...result, status:'invalid', requirements:[], unmatchedClaims:[] }; }
  }
  async evidence(id: string): Promise<TaskEvidence> {
    const task = this.task(id), runId = task.assurance.runId, revision = task.candidateRevision;
    const result: TaskEvidence = {taskId:id, ...(runId ? {runId} : {}), ...(revision ? {revision} : {}), status:'unavailable'};
    if (!runId || !revision) return result;
    let value: any;
    try { value = await this.bridge.call('runs.get', {runId, revision}); } catch { return result; }
    const current = this.task(id);
    if (current.assurance.runId !== runId || current.candidateRevision !== revision) throw new ServiceError('The task evidence changed. Refresh the task.', 409);
    const record = value?.record, assurance = value?.assurance, project = this.project(task.projectId);
    if (task.assurance.contractDigest && (record?.contract_digest !== task.assurance.contractDigest || assurance?.contractDigest !== task.assurance.contractDigest)) {
      return {...result, status:'invalid'};
    }
    if (!record || record.kind !== 'project-verification' || record.run_id !== runId || record.revision !== revision || record.base !== task.baseRevision || record.repo !== project.path || assurance?.runId !== runId || assurance?.revision !== revision || typeof record.status !== 'string' || record.status.length > 100 || (record.recorded_at !== undefined && (typeof record.recorded_at !== 'string' || record.recorded_at.length > 100)) || (record.behavior_skipped !== undefined && typeof record.behavior_skipped !== 'boolean')) return {...result, status:'invalid'};
    const safeAssurance: Assurance = { status:assurance.status, eligible:assurance.eligible, accepted:assurance.accepted, freshness:assurance.freshness, claims:assurance.claims.map((c: any) => ({id:c.id, statement:c.statement, assumptions:c.assumptions, ...(c.checks ? {checks:c.checks.map((check: any) => ({id:check.id,kind:check.kind,status:check.status,detail:check.detail}))} : {})})), runId:assurance.runId, revision:assurance.revision, ...(assurance.base ? {base:assurance.base} : {}), ...(assurance.contractDigest ? {contractDigest:assurance.contractDigest} : {}), ...(assurance.qualification ? {qualification:assurance.qualification} : {}), ...(assurance.detail ? {detail:assurance.detail} : {}), ...(assurance.method ? {method:assurance.method} : {}), ...(assurance.omissions ? {omissions:assurance.omissions} : {}), ...(assurance.acceptance ? {acceptance:assurance.acceptance} : {}) };
    const bounded = (v:unknown): v is string => typeof v === 'string' && v.length > 0 && v.length <= 256 && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(v);
    const artifactNames = record.artifacts && typeof record.artifacts === 'object' && !Array.isArray(record.artifacts) ? Object.keys(record.artifacts).filter(bounded).slice(0,100) : [];
    const toolVersions: {name:string;version:string}[] = record.tools && typeof record.tools === 'object' && !Array.isArray(record.tools) ? Object.entries(record.tools).slice(0,100).flatMap(([name, item]) => bounded(name) && item && typeof item === 'object' && bounded((item as any).version) ? [{name,version:(item as any).version}] : []) : [];
    const omissions = ['Formal-check execution location is not recorded separately.'];
    if (!artifactNames.length) omissions.push('Artifact names unavailable.'); if (!toolVersions.length) omissions.push('Tool versions unavailable.');
    return {...result, status:'available', assurance:safeAssurance, record:{status:record.status, artifactNames, toolVersions, omissions, ...(bounded(record.runner) ? {runner:record.runner} : {}), ...(record.recorded_at ? {recordedAt:record.recorded_at} : {}), ...(record.behavior_skipped !== undefined ? {behaviorSkipped:record.behavior_skipped} : {})}};
  }
  private async evidenceReference(id: string, runId: string) {
    const task = this.task(id), project = this.project(task.projectId);
    const history = this.scopedRecords<TaskRunHistory>('taskRun', id).find(run => run.runId === runId);
    const current = task.assurance.runId === runId && task.assurance.revision ? {
      runId, revision: task.assurance.revision, base: task.assurance.base ?? task.baseRevision,
      contractDigest: task.assurance.contractDigest,
    } : undefined;
    const observed = current ?? history;
    if (!observed || !observed.contractDigest) throw new ServiceError('Select a recorded task run with complete scope.', 409);
    const value = await this.bridge.call('runs.get', {runId, revision:observed.revision});
    const record = value?.record;
    if (!record || record.kind !== 'project-verification' || record.repo !== project.path || record.run_id !== runId || record.revision !== observed.revision || record.base !== observed.base || record.contract_digest !== observed.contractDigest || record.runner !== 'docker') throw new ServiceError('The selected evidence no longer matches its recorded scope.', 409);
    const latest = this.task(id);
    if (current && (latest.assurance.runId !== runId || latest.assurance.revision !== observed.revision || latest.assurance.contractDigest !== observed.contractDigest)) throw new ServiceError('The task evidence changed. Refresh the task.', 409);
    return {repo:project.path, ref:{runId, base:observed.base, revision:observed.revision, contractDigest:observed.contractDigest}};
  }
  async inspectEvidence(id: string, runId: string) {
    const {repo, ref} = await this.evidenceReference(id, runId);
    const result = await this.bridge.call('evidence.inspect', {repo, ...ref});
    const again = await this.evidenceReference(id, runId);
    if (JSON.stringify(again.ref) !== JSON.stringify(ref) || Object.entries(ref).some(([key,value]) => result.run?.[key] !== value)) throw new ServiceError('The selected evidence changed. Refresh the task.', 409);
    return result;
  }
  async compareEvidence(id: string, before: string, after: string) {
    const a = await this.evidenceReference(id, before), b = await this.evidenceReference(id, after);
    if (a.repo !== b.repo) throw new ServiceError('Runs use different repositories.', 409);
    const acrossContracts = a.ref.base !== b.ref.base || a.ref.contractDigest !== b.ref.contractDigest;
    const params = evidenceCompareParamsSchema.parse({repo:a.repo, before:a.ref, after:b.ref, acrossContracts});
    const result = await this.bridge.call('evidence.compare', params);
    const currentA = await this.evidenceReference(id, before), currentB = await this.evidenceReference(id, after);
    if (JSON.stringify(currentA.ref) !== JSON.stringify(a.ref) || JSON.stringify(currentB.ref) !== JSON.stringify(b.ref) || Object.entries(a.ref).some(([key,value]) => result.before?.[key] !== value) || Object.entries(b.ref).some(([key,value]) => result.after?.[key] !== value)) throw new ServiceError('The selected evidence changed. Refresh the task.', 409);
    return result;
  }
  async evidenceDiff(id: string, before: string, after: string) {
    const comparison = await this.compareEvidence(id, before, after);
    const a = await this.evidenceReference(id, before), b = await this.evidenceReference(id, after);
    if (a.repo !== b.repo || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(a.ref.revision) || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(b.ref.revision) || Object.entries(a.ref).some(([key,value]) => comparison.before?.[key] !== value) || Object.entries(b.ref).some(([key,value]) => comparison.after?.[key] !== value)) throw new ServiceError('The selected evidence changed. Refresh the task.', 409);
    const diff = await candidateDiff(a.repo, a.ref.revision, b.ref.revision);
    const currentA = await this.evidenceReference(id, before), currentB = await this.evidenceReference(id, after);
    if (JSON.stringify(currentA.ref) !== JSON.stringify(a.ref) || JSON.stringify(currentB.ref) !== JSON.stringify(b.ref)) throw new ServiceError('The selected evidence changed. Refresh the task.', 409);
    return {before:a.ref, after:b.ref, diff};
  }
  async exportTaskEvidence(id: string) { const runId = this.task(id).assurance.runId; if (!runId) throw new ServiceError('No evidence exists for this task.', 409); return this.exportEvidence({ runId }); }
  // The bundle is written to a new directory that the server names, then verified where it was written (M8).
  async exportEvidence(input: { runId: string } | { campaignId: string } | { cohortId: string }) {
    const exportId = randomUUID(), parent = join(this.dataDir, 'exports');
    mkdirSync(parent, { recursive: true, mode: 0o700 });
    const exported = validateBridgeResult('evidence.export', await this.bridge.call('evidence.export', { ...input, out: join(parent, exportId) }));
    // The server archives this path, so a bundle written anywhere else is refused before it is archived or verified.
    if (exported.path !== join(parent, exportId)) throw new Error('Mentat wrote the evidence bundle outside the export directory.');
    const verify = validateBridgeResult('evidence.verify', await this.bridge.call('evidence.verify', { path: exported.path }));
    return { exportId, path: exported.path, verify };
  }
  close() { if (this.closed) return; this.closed = true; for (const child of this.readinessProcesses) if (!child.killed) child.kill('SIGINT'); if (this.refreshTimer) clearTimeout(this.refreshTimer); if (this.queueTimer) clearTimeout(this.queueTimer); for (const timer of this.polling.values()) clearTimeout(timer); for (const client of this.active.values()) client.close(); this.bridge.close(); if (this.get<{nonce:string}>('runtime','owner')?.nonce === this.owner) this.db.prepare('DELETE FROM records WHERE kind=? AND id=?').run('runtime','owner'); this.db.close(); }
}
