import { z } from 'zod';
export const API_VERSION = 1;
export type TaskStatus = 'queued' | 'starting' | 'running' | 'waiting' | 'capturing' | 'verifying' | 'review' | 'interrupted' | 'failed' | 'canceled' | 'accepted';
export type AssuranceStatus = 'unconfigured' | 'pending' | 'running' | 'pass' | 'fail' | 'incomplete';
export interface Claim { id: string; statement: string; assumptions: string[]; formal?: string; status?: string; checks?: { id: string; kind: string; status: string; detail: string }[] }
export type ContractCheckKind = 'behavior' | 'z3' | 'lean' | 'lean-comparator';
export interface ContractClaim extends Claim { title?: string; expectedOutcome?: string; plannedChecks?: ContractCheckKind[]; plannedSignals?: { id: string; kind: ContractCheckKind }[] }
export interface ContractSummary { status: 'unconfigured' | 'needs-approval' | 'approved' | 'error'; digest?: string; claims: ContractClaim[]; detail?: string; approvedSource?: string; files?: string[] }
export interface ProjectReadiness { status: 'ready' | 'blocked' | 'unknown'; base: string; digest?: string; detail: string }
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string; contract: ContractSummary; demo?: boolean; unknownDecision?: { requestId: string }; claimsPage?: string }
export interface Assurance { status: AssuranceStatus; runId?: string; revision?: string; base?: string; contractDigest?: string; qualification?: string; eligible: boolean; accepted: boolean; freshness: 'current' | 'historical' | 'unknown'; claims: Claim[]; detail?: string; method?: string; omissions?: string[]; acceptance?: DecisionEntry; review?: { status: 'pending' | 'defer' | 'reject'; entry?: DecisionEntry } }
export type TaskBackend = 'claude' | 'codex';
// Absent only on verification-only baseline tasks (model 'Mentat'), which run no coding agent.
export interface Task { id: string; projectId: string; title: string; goal: string; model: string; effort: string; backend?: TaskBackend; status: TaskStatus; createdAt: string; updatedAt: string; baseRevision: string; candidateRevision?: string; baselineScope?: BaselineScope; worktreePath?: string; branch?: string; threadId?: string; turnId?: string; error?: string; assurance: Assurance; tokens?: number; archived?: boolean; workspaceRemoved?: boolean }
export interface Message { id: string; role: 'user' | 'assistant' | 'tool' | 'system'; text: string; createdAt: string; toolName?: string }
export interface ApprovalRequest { id: string; taskId: string; title: string; detail: string; status: 'pending' | 'approved' | 'declined' | 'expired'; kind: 'command' | 'file' | 'question'; canApprove?: boolean; options?: { id: string; label: string }[]; questions?: { id: string; question: string; options?: { id: string; label: string }[] }[] }
export interface ControlTarget { identity: string; status: TaskStatus; threadId?: string; turnId?: string; operationId?: string }
export interface ControlReceipt { requestId: string; taskId: string; actor: 'local-operator'; source: 'duke'; requestedAt: string; target: ControlTarget; outcome: 'requested' | 'confirmed' | 'unknown'; detail: string }
export interface TaskRunHistory { runId: string; revision: string; base: string; contractDigest?: string; status: AssuranceStatus; observedAt: string; accepted: boolean; acceptance?: DecisionEntry }
export type DecisionKind = 'contract.approval' | 'acceptance' | 'review' | 'scope.approval' | 'rule.decision' | 'intent.answers';
export type DecisionChoice = 'approve' | 'accept' | 'reject' | 'defer' | 'resume' | 'suggest' | 'unresolved' | 'answer';
export interface DecisionScope { repo: string; base: string; contract_digest: string }
export interface DecisionEvaluation { runId: string; manifest: string; revision: string; scope: DecisionScope; approval: DecisionScope & { approved_at: string; decision_source?: unknown } }
export interface ScopeApprovalSubject { workspaceId: string; copy: string; revision: string; scopeDigest: string; fasDigest: string; workspaceDigest: string; imageId: string }
export interface RuleDecisionSubject { auditId: string; obligationId: string; compositionDigest: string }
export interface IntentAnswersSubject { auditId: string; questionId: string; reportDigest: string }
export type DecisionSubject = DecisionScope | DecisionEvaluation | ScopeApprovalSubject | RuleDecisionSubject | IntentAnswersSubject;
export interface DecisionEntry { seq: number; prev: string; digest: string; at: string; kind: DecisionKind; subject: DecisionSubject; subjectDigest: string; choice: DecisionChoice; reason?: string; requestId: string; actor: 'cli_tty' | 'duke_local_operator' }
export interface DecisionReview { token: string; kind: DecisionKind; subject: DecisionSubject; subjectDigest: string; choice: DecisionChoice; detail: string; artifacts?: { path: string; content: string; truncated?: boolean }[]; files?: string[]; expiresAt: string }
export type PreparedDecision = DecisionReview & { requestId: string; reason?: string; presentation?: (ContractClaim & { id: string })[] };
/** Duke's durable record of one decision request. Only `confirmed` carries a journal entry. */
export interface DecisionAttempt { requestId: string; kind: DecisionKind; target: string; subject: DecisionSubject; subjectDigest: string; choice: DecisionChoice; reason?: string; expiresAt: string; outcome: 'prepared' | 'unknown' | 'refused' | 'confirmed'; entry?: DecisionEntry }
export interface TaskLogPage { messages: Message[]; nextBefore: string | null }
export interface TaskChanges { diff: string; revision?: string }
export interface TaskDetail { task: Task; messages: Message[]; diff: string; requests: ApprovalRequest[]; controlTarget?: ControlTarget; controlReceipts?: ControlReceipt[]; runHistory?: TaskRunHistory[]; decisionAttempts?: DecisionAttempt[] }
// Mentat names the next Setup action; Duke keys guidance on it, never on message text.
export type NextAction = 'install_colima' | 'start_runner' | 'recreate_runner' | 'build_image' | 'build_lean_image' | 'install_codex' | 'sign_in_codex' | 'none';
export interface ReadinessCheck { id: string; label: string; status: 'ready' | 'missing' | 'error' | 'unknown'; detail: string; next?: NextAction }
export interface Model { id: string; name: string; efforts: string[]; defaultEffort: string }
export interface Settings { theme: 'system' | 'dark' | 'light'; model: string; effort: string; concurrency: number }
export interface RunnerStatus { state: 'missing' | 'stopped' | 'running' | 'drift' | 'error'; mounts: 'unshared' | 'mounted' | 'unknown'; resources?: { cpu: number; memory: number; disk: number }; versions: Record<string, string | null>; detail: string; next: NextAction }
export type CodexLogin = 'chatgpt' | 'api key' | 'none';
// operations lists runner, image and Lean image operations still in progress, so a reloaded page can attach to them.
export interface SystemStatus { mentat: { version: string; packageDigest: string; codex: string }; claude: { installed: boolean; signedIn: boolean; model: string; detail: string }; codex: { required: string; found: string | null; login: CodexLogin; ready: boolean; detail: string; next: NextAction }; runner: RunnerStatus; apiKey: ApiKeyStatus; notionToken: NotionTokenStatus; queue: { length: number }; lean: LeanStatus; operations?: { runner?: string; image?: { operationId: string; repo: string }; leanImage?: string } }
export interface ImageBuildResult { imageId: string; dockerfileSha256: string; revision: string; logTail: string }
// Runner and image operations report progress through operation.get; `result` is method-specific.
export interface OperationReceipt { operationId: string; kind?: string; status: 'running' | 'completed' | 'failed' | 'incomplete' | 'cancel_requested' | 'interrupted' | 'canceled'; runId?: string; assurance?: Assurance; result?: unknown; error?: string; next?: NextAction; queuePosition?: number }
export interface RequirementCitation { path: string; revision: string; source: string }
export interface Requirement { id: string; area: string; statement: string; origin: string; specPath: string; citations: RequirementCitation[]; status: string; claims: { id: string; statement: string; active: boolean; gap?: string }[] }
export interface ProjectRequirements { projectId: string; base: string; status: 'available' | 'missing' | 'invalid' | 'unavailable'; requirements: Requirement[]; unmatchedClaims: { id: string; statement: string; reason: string }[] }
export interface TaskEvidence { taskId: string; runId?: string; revision?: string; status: 'available' | 'unavailable' | 'invalid'; assurance?: Assurance; record?: { recordedAt?: string; status: string; behaviorSkipped?: boolean; runner?: string; artifactNames: string[]; toolVersions: { name: string; version: string }[]; omissions: string[] } }
export interface EvidenceRunRef { runId: string; base: string; revision: string; contractDigest: string }
export interface EvidenceProjection { run: EvidenceRunRef & { manifestDigest: string; status: string; qualificationStatus?: string }; claims: { id: string; statement: string; assumptions: string[]; locations?: {commit:string;blob:string;path:string;start_line:number;end_line:number}[]; assurance?: {implementation_checks?:{check_id:string;case_ids?:string[]}[];witness_checks?:{check_id:string;case_ids?:string[]}[];bounds?:{id:string;statement:string;kind:string;assumption?:string;checks?:{check_id:string;case_ids?:string[]}[]}[];exclusions?:{scenario:string;reason:string;effect:string;affected_claims:string[]}[];deviations?:{citation:{commit:string;blob:string;path:string;start_line:number;end_line:number};rationale:string;effect:string}[]}; checks: {id:string;method:string;status:string;engine?:string;artifacts:Record<string,{name:string;sha256:string}>;artifactOmissions:string[];logOmissions:string[];outcome?:string;qualified?:boolean;requiredCases?:string[];caseResults?:Record<string,string>}[] }[]; environment: {runner:string;tools:Record<string,string>;platform?:string;image?:string;image_id?:string}; omissions:string[] }
export interface ScopedComparison { mode: string; status: string; before: EvidenceProjection['run']; after: EvidenceProjection['run']; scopeDifferences:string[]; environmentChanged:boolean; inputChanges?:Record<string,string>; claims: {id:string;statement?:string;definition?:string;checks?:{id:string;kind?:string;before?:{status:string};after?:{status:string}}[];before?:{checks:{id:string;kind:string;status:string}[]}|null;after?:{checks:{id:string;kind:string;status:string}[]}|null}[]; omissions:string[] }
export interface Snapshot { observation?: { generation: string; observedAt: string }; version: 1; projects: Project[]; tasks: Task[]; readiness: ReadinessCheck[]; models: Model[]; claudeModels: Model[]; settings: Settings; mode: 'live' | 'fixture'; revision: number }
// S1 exchange slice: bridge results for workspaces, scope, audit runs and rule decisions (bridge S1 amendment).
export type WorkspaceTemplate = 'rust' | 'python' | 'node';
export interface WorkspaceRecord { version: 1; workspaceId: string; sourceRepo: string; sourceHead: string; copy: string; branch: 'mentat-coverage'; template: WorkspaceTemplate; createdAt: string; configCommit: string; pinCommit: string; imageId: string; dockerfileSha256: string }
export type WorkspaceSnapshot = Omit<WorkspaceRecord, 'imageId'> & { head: string; clean: boolean; imageId: string | null };
export interface WorkspaceCreateResult { workspaceId: string; copy: string; sourceRepo: string; sourceHead: string; branch: 'mentat-coverage'; head: string; imageId: string; dockerfileSha256: string; logTail: string }
export interface WorkspaceList { workspaces: WorkspaceRecord[]; creating: { operationId: string; repo: string }[] }
export interface ScopeComponent { id: string; paths: string[] }
export interface ScopeWitness { command: string[]; exit_code: number; stdout_line: string }
export interface ScopeObligation { id: string; requirement_id: string; statement: string; source: string; components: string[]; depends_on: string[]; assumptions: string[]; checks: string[][]; witness?: ScopeWitness }
export interface ScopeManifest { version: 1; notes_path: string; components: ScopeComponent[]; obligations: ScopeObligation[] }
export interface ScopeFas { records: number; areas: number }
export interface ScopeApprovalState { status: 'approved' | 'needs-approval' | 'unavailable'; subject?: ScopeApprovalSubject; subjectDigest?: string; entry?: DecisionEntry; detail?: string }
export interface ScopeRequirement { id?: string; area: 'product' | 'functional' | 'nonfunctional' | 'architecture' | 'data-api' | 'acceptance'; statement: string; origin: 'intended' | 'observed' | 'inferred' | 'uncertain'; source?: string }
export interface ScopeForm { summary: string; plan: string[][]; manifest: ScopeManifest; requirements: ScopeRequirement[] }
export interface ScopeChange { path: string; before: unknown; after: unknown }
export interface ScopeDraft { version: 1; operationId: string; workspaceId: string; createdAt: string; revision: string; status: 'valid' | 'invalid'; form: ScopeForm; errors: string[]; agent: { backend: string; model: string; tokens: number; seconds: number } }
export interface DryRunRecord { version: 1; workspaceId: string; subjectDigest: string; revision: string; imageId: string; scopeDigest: string; startedAt: string; finishedAt: string; checks: { command: string[]; status: 'passed' | 'failed' | 'incomplete'; exitCode: number | null; stdoutTail: string; reason?: string }[]; obligations: { id: string; checks: { command: string[]; predicted: 'pass' | 'violation' | 'incomplete' }[] }[] }
export interface ScopeDraftResult { workspaceId: string; status: 'valid' | 'invalid'; errors: string[]; revision: string; tokens: number }
export interface ScopeDryRunResult { workspaceId: string; subjectDigest: string; passed: number; failed: number; incomplete: number }
export interface ScopeSnapshot { status: 'empty' | 'saved' | 'stale'; summary?: string; plan?: string[][]; manifest?: ScopeManifest; requirements?: ScopeRequirement[]; scopeDigest?: string; revision?: string; fas?: ScopeFas; approval: ScopeApprovalState; approved?: { subjectDigest: string; requestId: string; form: ScopeForm }; draft?: ScopeDraft; dryRun: { status: 'none' } | { status: 'done'; record: DryRunRecord }; changes: { draft: ScopeChange[] | null; approved: ScopeChange[] | null }; running: { draft?: string; dryRun?: string }; detail?: string }
export type ScopeSaveResult = { status: 'saved'; scopeDigest: string; revision: string; committed: boolean; fas: ScopeFas; subjectDigest: string } | { status: 'invalid'; errors: string[] };
export type AuditStatus = 'queued' | 'running' | 'cancel_requested' | 'completed' | 'failed' | 'canceled' | 'interrupted';
export type AuditPhase = 'waiting_for_runner' | 'preflight' | 'snapshot' | 'session' | 'report' | 'finished';
export type AuditJobStatus = 'queued' | 'running' | 'succeeded' | 'failed' | 'retrying' | 'stale';
export interface AuditJob { jobId: string; kind: string; role: string; loop: string; item: string; status: AuditJobStatus; attempt: number }
export type AuditBackend = 'claude' | 'codex' | 'responses';
export interface AuditUsage { tokens: number | null; calls: number; failed: number; elapsedSeconds: number; limitSeconds: number; spent: number | null; cap: number | null }
export type AuditStop = 'time limit' | 'plan limit' | 'cost cap' | 'interrupted' | 'failed';
export interface AuditExit { code: number; status: AuditStatus; stop: AuditStop | null }
export type AuditEvent = { seq: number; at: string } & ({ type: 'phase'; name: AuditPhase } | ({ type: 'job' } & AuditJob) | ({ type: 'usage' } & AuditUsage) | ({ type: 'exit' } & AuditExit) | { type: 'queue'; position: number } | { type: 'truncated' });
export interface AuditEvents { events: AuditEvent[]; next: number; done: boolean }
export interface AuditApproval { requestId: string; entryDigest: string; subjectDigest: string }
export interface AuditSnapshot { auditId: string; workspaceId: string; status: AuditStatus; createdAt: string; startedAt?: string; finishedAt?: string; seconds: number; backend: AuditBackend; costCap: number | null; queuePosition?: number; phase: AuditPhase | null; jobs: AuditJob[]; usage: AuditUsage | null; exit?: AuditExit; exitCode?: number; compositionDigest?: string; error?: string; logTail?: string; approval: AuditApproval; campaignId: string | null; run: number | null; againOf: string | null }
export interface AuditRuleDecision { status: 'none' | 'approve' | 'suggest' | 'unresolved'; entry?: DecisionEntry }
export interface AuditRule { obligationId: string; requirementId: string; statement: string; source: string; components: string[]; status: 'pass' | 'violation' | 'incomplete'; gaps: Record<string, unknown>[]; checks: { command: string[]; status: string; exitCode: number | null; failedLine: string | null }[]; decision: AuditRuleDecision; unknownDecision?: { requestId: string } }
export interface AuditQuestion { questionId: string; question: string; source: 'uncertain_requirement' | 'deferral' | 'agent'; requirementId: string | null; answer: { status: 'none' } | { status: 'answered'; entry: DecisionEntry; auditId: string } }
// campaignId, run, reportDigest and questions are H3 fields; the S1 result omits them all.
export interface AuditResult { auditId: string; compositionDigest: string; scopeDigest: string; sourceRevision: string; checkpoint: string; exitCode: number; rules: AuditRule[]; campaignId?: string | null; run?: number | null; reportDigest?: string; questions?: AuditQuestion[] }
export type AuditSummary = Omit<AuditSnapshot, 'phase' | 'jobs' | 'usage' | 'exit' | 'logTail'>;
export interface AuditList { audits: AuditSummary[] }
export interface AuditLogPage { text: string; next: number; size: number; done: boolean }
export interface AuditUpdated { auditId: string; workspaceId: string; status: AuditStatus; progressBytes: number; logBytes: number }
export type QueueEntry = { position: number; kind: 'audit' | 'verification' | 'autonomy'; running: boolean } & ({ local: true; ref: string; label: string; createdAt: string } | { local: false });
export interface QueueList { entries: QueueEntry[] }
export type ApiKeyStatus = { set: true; last4: string; error?: string } | { set: false; last4: null; error?: string };
export const baselineScopeSchema =z.object({ base: z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/), digest: z.string().regex(/^[a-f0-9]{64}$/) }).strict();
export type BaselineScope = z.infer<typeof baselineScopeSchema>;
export const createProjectSchema = z.object({ path: z.string().trim().min(1).max(4096) });
export const createTaskSchema = z.object({ projectId: z.string().min(1), title: z.string().trim().min(1).max(160), goal: z.string().trim().min(1).max(24000), backend: z.enum(['claude', 'codex']).optional(), model: z.string().max(200).optional(), effort: z.string().max(40).optional() }).strict();
export const messageSchema = z.object({ text: z.string().trim().min(1).max(24000) });
export const settingsSchema = z.object({ theme: z.enum(['system','dark','light']).optional(), model: z.string().max(200).optional(), effort: z.string().max(40).optional(), concurrency: z.number().int().min(1).max(4).optional() }).strict();
export const interruptSchema = z.object({ requestId: z.string().regex(/^[A-Za-z0-9_-]{1,128}$/).optional(), expectedIdentity: z.string().min(1).max(1024).optional(), expectedStatus: z.enum(['queued','starting','running','waiting','capturing','verifying','review','interrupted','failed','canceled','accepted']).optional(), expectedThreadId: z.string().max(256).optional(), expectedTurnId: z.string().max(256).optional(), expectedOperationId: z.string().max(256).optional() }).strict();
export const decisionSchema = z.object({ token: z.string().min(16).max(256) });
export const runnerStartSchema = z.object({ recreate: z.boolean().optional() }).strict();
export const requestDecisionSchema = z.object({ decision: z.enum(['approved','declined']), answers: z.record(z.string(), z.string()).optional() });

const reviewRequestIdSchema = z.string().regex(/^[A-Za-z0-9_-]{1,128}$/);
const revisionSchema = z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
const sha256Schema = z.string().regex(/^[a-f0-9]{64}$/);
const uuidSchema = z.string().regex(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
const auditIdSchema = z.string().regex(/^[a-f0-9]{32}$/);
const campaignIdSchema = z.string().regex(/^[a-f0-9]{64}$/);
const cohortIdSchema = z.string().regex(/^[a-f0-9]{32}$/);
const cohortSlotSchema = z.string().regex(/^(?:control|[a-f0-9]{8,64})$/);
const runIdSchema = z.string().regex(/^[a-f0-9]{32}$/);
const questionIdSchema = z.string().regex(/^Q-[a-f0-9]{10}$/);
const imageIdSchema = z.string().regex(/^sha256:[a-f0-9]{64}$/);
// Mentat's audit-scope identifier grammar.
const labelSchema = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9_.-]{0,79}$/);
const absolutePathSchema = z.string().max(4096).regex(/^\//);
const reviewScopeSchema = z.object({ repo: z.string().min(1), base: revisionSchema, contract_digest: sha256Schema }).strict();
const reviewEvaluationSchema = z.object({ runId: z.string().regex(/^[a-f0-9]{32}$/), manifest: sha256Schema, revision: revisionSchema, scope: reviewScopeSchema, approval: reviewScopeSchema.extend({ approved_at: z.string().min(1), decision_source: z.unknown().optional() }).passthrough() }).strict().refine(e => Object.entries(e.scope).every(([key, value]) => e.approval[key as keyof typeof e.scope] === value));
const reviewReasonSchema = z.string().max(2000).refine(value => !value.includes('\0'));
// Approval subjects are the approval payload; a later journal write may add approved_at and decision_source.
const approvalSubjectSchema = z.object({ repo: z.string().min(1), base: revisionSchema, contract_digest: sha256Schema }).passthrough();
const scopeApprovalSubjectSchema = z.object({ workspaceId: uuidSchema, copy: absolutePathSchema, revision: revisionSchema, scopeDigest: sha256Schema, fasDigest: sha256Schema, workspaceDigest: sha256Schema, imageId: imageIdSchema }).strict();
const ruleDecisionSubjectSchema = z.object({ auditId: auditIdSchema, obligationId: labelSchema, compositionDigest: sha256Schema }).strict();
const intentAnswersSubjectSchema = z.object({ auditId: auditIdSchema, questionId: questionIdSchema, reportDigest: sha256Schema }).strict();
const decisionSubjectSchema = z.union([approvalSubjectSchema, reviewEvaluationSchema, scopeApprovalSubjectSchema, ruleDecisionSubjectSchema, intentAnswersSubjectSchema]);
const decisionKindSchema = z.enum(['contract.approval', 'acceptance', 'review', 'scope.approval', 'rule.decision', 'intent.answers']);
const decisionChoiceSchema = z.enum(['approve', 'accept', 'reject', 'defer', 'resume', 'suggest', 'unresolved', 'answer']);
// The subject's shape decides which kind and choices are valid: a candidate evaluation (runId), a scope (workspaceId), a question (questionId), a rule (auditId), or a contract.
const decisionShape = (kind: string, choice: string, subject: object) => 'runId' in subject
  ? kind === 'acceptance' ? choice === 'accept' : kind === 'review' && ['reject', 'defer', 'resume'].includes(choice)
  : 'workspaceId' in subject ? kind === 'scope.approval' && choice === 'approve'
  : 'questionId' in subject ? kind === 'intent.answers' && choice === 'answer'
  : 'auditId' in subject ? kind === 'rule.decision' && ['approve', 'suggest', 'unresolved'].includes(choice)
  : kind === 'contract.approval' && choice === 'approve';
// Reviews and rule decisions carry a reason (suggest needs a non-blank one); answers need a non-blank one; scope approvals are stored without one.
const decisionReasonShape = (kind: string, choice: string, reason?: string) => kind === 'review' ? choice === 'resume' || !!reason?.trim()
  : kind === 'rule.decision' ? reason !== undefined && (choice !== 'suggest' || !!reason.trim())
  : kind === 'intent.answers' ? !!reason?.trim()
  : kind !== 'scope.approval' || reason === undefined;
export const decisionEntrySchema = z.object({ seq: z.number().int().min(1), prev: sha256Schema, digest: sha256Schema, at: z.string().datetime({ offset: true }), kind: decisionKindSchema, subject: decisionSubjectSchema, subjectDigest: sha256Schema, choice: decisionChoiceSchema, reason: reviewReasonSchema.optional(), requestId: reviewRequestIdSchema, actor: z.enum(['cli_tty', 'duke_local_operator']) }).strict()
  .refine(e => decisionShape(e.kind, e.choice, e.subject) && decisionReasonShape(e.kind, e.choice, e.reason), { message: 'Decision entry is inconsistent.' });
const decisionReviewSchema = z.object({ token: z.string().min(16).max(256), kind: decisionKindSchema, subject: decisionSubjectSchema, subjectDigest: sha256Schema, choice: decisionChoiceSchema, detail: z.string(), artifacts: z.array(z.object({ path: z.string(), content: z.string(), truncated: z.boolean().optional() })).optional(), files: z.array(z.string()).optional(), expiresAt: z.string().datetime({ offset: true }) }).strict()
  .refine(v => decisionShape(v.kind, v.choice, v.subject), { message: 'Decision review is inconsistent.' });
const reviewStatusByChoice: Record<string, string> = { reject: 'reject', defer: 'defer', resume: 'pending' };
const reviewSummarySchema = z.object({ status: z.enum(['pending', 'defer', 'reject']), entry: decisionEntrySchema.optional() }).strict().refine(value => value.entry ? value.entry.kind === 'review' && reviewStatusByChoice[value.entry.choice] === value.status : value.status === 'pending');
// The route body has no requestId: Duke generates it, as for the other kinds.
const scopeApprovalPrepareSchema = z.object({ kind: z.literal('scope.approval'), workspaceId: uuidSchema }).strict();
const ruleDecisionPrepareBaseSchema = z.object({ kind: z.literal('rule.decision'), auditId: auditIdSchema, obligationId: labelSchema, action: z.enum(['approve', 'suggest', 'unresolved']), reason: reviewReasonSchema.optional() }).strict();
const ruleDecisionReasonRequired = (value: { action: string; reason?: string }) => value.action !== 'suggest' || !!value.reason?.trim();
const ruleDecisionPrepareSchema = ruleDecisionPrepareBaseSchema.refine(ruleDecisionReasonRequired, { message: 'A reason is required.' });
const intentAnswerPrepareBaseSchema = z.object({ kind: z.literal('intent.answers'), auditId: auditIdSchema, questionId: questionIdSchema, reason: reviewReasonSchema }).strict();
const intentAnswerReasonRequired = (value: { reason: string }) => !!value.reason.trim();
const intentAnswerPrepareSchema = intentAnswerPrepareBaseSchema.refine(intentAnswerReasonRequired, { message: 'A reason is required.' });
export type DecisionPrepareInput = z.infer<typeof decisionPrepareSchema>;
export const decisionPrepareSchema = z.union([
  z.object({ kind: z.literal('contract.approval'), projectId: z.string().min(1) }).strict(),
  z.object({ kind: z.literal('acceptance'), taskId: z.string().min(1) }).strict(),
  z.object({ kind: z.literal('review'), taskId: z.string().min(1), action: z.enum(['reject', 'defer', 'resume']), reason: reviewReasonSchema.optional() }).strict()
    .refine(value => value.action === 'resume' || !!value.reason?.trim(), { message: 'A reason is required.' }),
  scopeApprovalPrepareSchema,
  ruleDecisionPrepareSchema,
  intentAnswerPrepareSchema,
]);
export const decisionCommitSchema = z.object({ requestId: reviewRequestIdSchema, token: z.string().min(16).max(256) }).strict();
export const decisionReconcileSchema = z.object({ requestId: reviewRequestIdSchema }).strict();
export const mentatPinSchema = z.object({ version: z.string().min(1).max(64), packageDigest: sha256Schema, codex: z.string().regex(/^\d+\.\d+\.\d+$/) }).strict();
export type MentatPin = z.infer<typeof mentatPinSchema>;
const bridgeClaimSchema = z.object({ id: z.string(), statement: z.string(), assumptions: z.array(z.string()), checks: z.array(z.object({ id: z.string(), kind: z.string(), status: z.string(), detail: z.string() })).optional() }).passthrough();
const assuranceSchema = z.object({ status: z.enum(['unconfigured','pending','running','pass','fail','incomplete']), eligible: z.boolean(), accepted: z.boolean(), freshness: z.enum(['current','historical','unknown']), claims: z.array(bridgeClaimSchema), runId: z.string().optional(), revision: z.string().optional(), review: reviewSummarySchema.optional(), acceptance: decisionEntrySchema.optional() }).passthrough();
const projectedRun = z.object({runId:z.string(),base:z.string(),revision:z.string(),contractDigest:z.string(),manifestDigest:z.string(),status:z.string(),qualificationStatus:z.string().optional()});
const citation = z.object({commit:z.string(),blob:z.string(),path:z.string(),start_line:z.number(),end_line:z.number()});
const evidenceRef = z.object({check_id:z.string(),case_ids:z.array(z.string()).optional()});
const projectedAssurance = z.object({implementation_checks:z.array(evidenceRef).optional(),witness_checks:z.array(evidenceRef).optional(),bounds:z.array(z.object({id:z.string(),statement:z.string(),kind:z.string(),checks:z.array(evidenceRef).optional(),assumption:z.string().optional()})).optional(),exclusions:z.array(z.object({scenario:z.string(),reason:z.string(),effect:z.string(),affected_claims:z.array(z.string())})).optional(),deviations:z.array(z.object({citation,rationale:z.string(),effect:z.string()})).optional()});
const projectedCheck = z.object({id:z.string(),method:z.string(),status:z.string(),engine:z.string().optional(),artifacts:z.record(z.string(),z.object({name:z.string(),sha256:z.string()})),artifactOmissions:z.array(z.string()),logOmissions:z.array(z.string()),outcome:z.string().optional(),qualified:z.boolean().optional(),requiredCases:z.array(z.string()).optional(),caseResults:z.record(z.string(),z.string()).optional()});
const comparedCheck = z.object({id:z.string(),kind:z.string().optional(),before:z.object({status:z.string()}).optional(),after:z.object({status:z.string()}).optional()});
const comparedSide = z.object({checks:z.array(z.object({id:z.string(),kind:z.string(),status:z.string()}))}).nullable().optional();
const codexVersionSchema = z.string().regex(/^\d+\.\d+\.\d+$/);
const nextActionSchema = z.enum(['install_colima','start_runner','recreate_runner','build_image','build_lean_image','install_codex','sign_in_codex','none']);
const runnerStatusSchema = z.object({next:nextActionSchema,state:z.enum(['missing','stopped','running','drift','error']),mounts:z.enum(['unshared','mounted','unknown']),resources:z.object({cpu:z.number().int(),memory:z.number().int(),disk:z.number().int()}).optional(),versions:z.record(z.string(),z.string().nullable()),detail:z.string()});
// Image builds are checked as they arrive, so the Setup view only renders a complete receipt.
export const imageBuildResultSchema = z.object({imageId:z.string().regex(/^sha256:[a-f0-9]{64}$/),dockerfileSha256:sha256Schema,revision:revisionSchema,logTail:z.string().max(65536)});
// S1 exchange slice. Params are strict, and results are checked as Mentat returns them.
const datetimeSchema = z.string().datetime({ offset: true });
const workspaceTemplateSchema = z.enum(['rust', 'python', 'node']);
const argvSchema = z.array(z.string().min(1)).min(1);
const oneLineSchema = z.string().max(500).regex(/^[^\r\n\0]+$/);
export const workspaceCreateParamsSchema = z.object({ operationId: z.string().min(1), repo: absolutePathSchema, template: workspaceTemplateSchema }).strict();
export const workspaceIdParamsSchema = z.object({ workspaceId: uuidSchema }).strict();
export const workspaceListParamsSchema = z.object({ repo: absolutePathSchema.optional() }).strict();
export const workspaceRecordSchema = z.object({ version: z.literal(1), workspaceId: uuidSchema, sourceRepo: absolutePathSchema, sourceHead: revisionSchema, copy: absolutePathSchema, branch: z.literal('mentat-coverage'), template: workspaceTemplateSchema, createdAt: datetimeSchema, configCommit: revisionSchema, pinCommit: revisionSchema, imageId: imageIdSchema, dockerfileSha256: sha256Schema }).strict();
const workspaceSnapshotSchema = workspaceRecordSchema.extend({ head: revisionSchema, clean: z.boolean(), imageId: imageIdSchema.nullable() });
// The operation.updated result of workspace.create.
export const workspaceCreateResultSchema = z.object({ workspaceId: uuidSchema, copy: absolutePathSchema, sourceRepo: absolutePathSchema, sourceHead: revisionSchema, branch: z.literal('mentat-coverage'), head: revisionSchema, imageId: imageIdSchema, dockerfileSha256: sha256Schema, logTail: z.string().max(65536) }).strict();
const scopeWitnessSchema = z.object({ command: argvSchema, exit_code: z.number().int().min(1).max(125), stdout_line: z.string().max(1024).refine(value => value.trim().length > 0 && !/[\r\n\0]/.test(value)) }).strict();
const scopeObligationSchema = z.object({ id: labelSchema, requirement_id: uuidSchema.optional(), statement: z.string().min(1).refine(value => value.trim().length > 0 && !value.includes('\0')), source: z.string().min(1), components: z.array(labelSchema), depends_on: z.array(labelSchema), assumptions: z.array(z.string()), checks: z.array(argvSchema), witness: scopeWitnessSchema.optional() }).strict();
// The manifest without source_revision; requirement_id is optional on input and always present in scope.get.
export const scopeManifestSchema = z.object({ version: z.literal(1), notes_path: z.string().regex(/^openspec\/specs\/[^/]+\/spec\.md$/), components: z.array(z.object({ id: labelSchema, paths: z.array(z.string().min(1)).min(1) }).strict()), obligations: z.array(scopeObligationSchema) }).strict();
const scopeFasSchema = z.object({ records: z.number().int().min(0), areas: z.number().int().min(0).max(6) }).strict();
const operationIdSchema = z.string().min(1).max(256);
const scopeRequirementSchema = z.object({ id: uuidSchema.optional(), area: z.enum(['product', 'functional', 'nonfunctional', 'architecture', 'data-api', 'acceptance']), statement: z.string().min(1).max(1000).refine(value => value.trim().length > 0 && !value.includes('\0')), origin: z.enum(['intended', 'observed', 'inferred', 'uncertain']), source: z.string().min(1).max(4096).optional() }).strict();
// A scope form is what scope.save takes, what a draft proposes and what approval records.
const scopeFormSchema = z.object({ summary: oneLineSchema, plan: z.array(argvSchema).min(1).max(32), manifest: scopeManifestSchema, requirements: z.array(scopeRequirementSchema).max(64) }).strict();
export const scopeSaveParamsSchema = scopeFormSchema.extend({ workspaceId: uuidSchema }).strict();
// Mentat's largest diff of two valid forms: 1 summary + 1 notes_path + 32 plan + 2*64 components + 8*500 obligation fields + 4*64 requirement fields.
const scopeChangesSchema = z.array(z.object({ path: z.string().min(1).max(512), before: z.unknown(), after: z.unknown() }).strict()).max(4418);
// A draft is valid exactly when it has no errors.
const scopeDraftStatusMatchesErrors = (value: { status: string; errors: string[] }) => value.status === 'valid' ? value.errors.length === 0 : value.errors.length > 0;
// Mentat's scope_draft keeps at most 200 errors, the last one counting the rest.
const scopeDraftErrorsSchema = z.array(z.string().min(1).max(2000)).max(200);
export const scopeDraftParamsSchema = z.object({ operationId: operationIdSchema, workspaceId: uuidSchema }).strict();
export const scopeDryRunParamsSchema = z.object({ operationId: operationIdSchema, workspaceId: uuidSchema }).strict();
export const scopeDiffParamsSchema = z.object({ workspaceId: uuidSchema, against: z.enum(['draft', 'approved']) }).strict();
const scopeDraftSchema = z.object({ version: z.literal(1), operationId: operationIdSchema, workspaceId: uuidSchema, createdAt: datetimeSchema, revision: revisionSchema, status: z.enum(['valid', 'invalid']), form: scopeFormSchema, errors: scopeDraftErrorsSchema, agent: z.object({ backend: z.string().min(1).max(64), model: z.string().min(1).max(200), tokens: z.number().int().min(0), seconds: z.number().min(0) }).strict() }).strict()
  .refine(scopeDraftStatusMatchesErrors, { message: 'Draft status does not match its errors.' });
// The operation.updated result of scope.draft.
export const scopeDraftResultSchema = z.object({ workspaceId: uuidSchema, status: z.enum(['valid', 'invalid']), errors: scopeDraftErrorsSchema, revision: revisionSchema, tokens: z.number().int().min(0) }).strict()
  .refine(scopeDraftStatusMatchesErrors, { message: 'Draft status does not match its errors.' });
const dryRunRecordSchema = z.object({ version: z.literal(1), workspaceId: uuidSchema, subjectDigest: sha256Schema, revision: revisionSchema, imageId: imageIdSchema, scopeDigest: sha256Schema, startedAt: datetimeSchema, finishedAt: datetimeSchema, checks: z.array(z.object({ command: argvSchema, status: z.enum(['passed', 'failed', 'incomplete']), exitCode: z.number().int().nullable(), stdoutTail: z.string().max(4096), reason: z.string().max(2000).optional() }).strict()).max(32), obligations: z.array(z.object({ id: labelSchema, checks: z.array(z.object({ command: argvSchema, predicted: z.enum(['pass', 'violation', 'incomplete']) }).strict()).max(32) }).strict()).max(500) }).strict();
// The operation.updated result of scope.dryRun.
export const scopeDryRunResultSchema = z.object({ workspaceId: uuidSchema, subjectDigest: sha256Schema, passed: z.number().int().min(0), failed: z.number().int().min(0), incomplete: z.number().int().min(0) }).strict();
const scopeApprovalStateSchema = z.object({ status: z.enum(['approved', 'needs-approval', 'unavailable']), subject: scopeApprovalSubjectSchema.optional(), subjectDigest: sha256Schema.optional(), entry: decisionEntrySchema.optional(), detail: z.string().max(2000).optional() }).strict()
  .refine(value => value.status === 'approved' ? !!value.entry : !value.entry, { message: 'Scope approval state is inconsistent.' });
const scopeGetSchema = z.object({ status: z.enum(['empty', 'saved', 'stale']), summary: oneLineSchema.optional(), plan: z.array(argvSchema).min(1).max(32).optional(), manifest: scopeManifestSchema.optional(), scopeDigest: sha256Schema.optional(), revision: revisionSchema.optional(), fas: scopeFasSchema.optional(), approval: scopeApprovalStateSchema, detail: z.string().optional(), requirements: z.array(scopeRequirementSchema).max(64).optional(), approved: z.object({ subjectDigest: sha256Schema, requestId: reviewRequestIdSchema, form: scopeFormSchema }).strict().optional(), draft: scopeDraftSchema.optional(), dryRun: z.union([z.object({ status: z.literal('none') }).strict(), z.object({ status: z.literal('done'), record: dryRunRecordSchema }).strict()]), changes: z.object({ draft: scopeChangesSchema.nullable(), approved: scopeChangesSchema.nullable() }).strict(), running: z.object({ draft: operationIdSchema.optional(), dryRun: operationIdSchema.optional() }).strict() }).strict()
  .refine(value => (value.approved !== undefined) === (value.changes.approved !== null), { message: 'Approved form and approved changes disagree.' });
const scopeSaveResultSchema = z.union([
  z.object({ status: z.literal('saved'), scopeDigest: sha256Schema, revision: revisionSchema, committed: z.boolean(), fas: scopeFasSchema, subjectDigest: sha256Schema }).strict(),
  z.object({ status: z.literal('invalid'), errors: z.array(z.string().min(1)).min(1) }).strict(),
]);
const auditBackendSchema = z.enum(['claude', 'codex', 'responses']);
const costCapSchema = z.number().min(0.5).max(50);
// claude and responses take a cost cap; codex does not.
const costCapBackend = (backend: string) => backend === 'claude' || backend === 'responses';
const costCapMessage = { message: 'costCap is only valid with the claude and responses backends.' };
// claude takes at least $1: one call reserves $0.82, its worst case. responses keeps $0.50.
const claudeCostCapFloor = (value: { backend: string; costCap?: number }) => value.backend !== 'claude' || value.costCap === undefined || value.costCap >= 1;
const claudeCostCapFloorMessage = { message: 'costCap must be at least 1 for the claude backend.' };
const auditStartBaseSchema = z.object({ auditId: auditIdSchema, workspaceId: uuidSchema, seconds: z.number().int().min(60).max(3600).optional() });
// Run Again inherits backend and costCap from its parent, so it takes neither.
export const auditStartParamsSchema = z.union([
  auditStartBaseSchema.extend({ backend: auditBackendSchema, costCap: costCapSchema.optional() }).strict()
    .refine(value => costCapBackend(value.backend) || value.costCap === undefined, costCapMessage)
    .refine(claudeCostCapFloor, claudeCostCapFloorMessage),
  auditStartBaseSchema.extend({ againOf: auditIdSchema }).strict(),
]);
export const auditLogParamsSchema = z.object({ auditId: auditIdSchema, after: z.number().int().min(0).optional(), limit: z.number().int().min(1).max(65536).optional() }).strict();
export const auditIdParamsSchema = z.object({ auditId: auditIdSchema }).strict();
export const auditEventsParamsSchema = z.object({ auditId: auditIdSchema, after: z.number().int().min(0).optional(), limit: z.number().int().min(1).max(1000).optional() }).strict();
const auditStatusSchema = z.enum(['queued', 'running', 'cancel_requested', 'completed', 'failed', 'canceled', 'interrupted']);
const auditPhaseSchema = z.enum(['waiting_for_runner', 'preflight', 'snapshot', 'session', 'report', 'finished']);
const auditJobSchema = z.object({ jobId: z.string().min(1), kind: z.string().min(1), role: z.string().min(1), loop: z.string().min(1), item: z.string().min(1), status: z.enum(['queued', 'running', 'succeeded', 'failed', 'retrying', 'stale']), attempt: z.number().int().min(0) }).strict();
const auditUsageSchema = z.object({ tokens: z.number().int().min(0).nullable(), calls: z.number().int().min(0), failed: z.number().int().min(0), elapsedSeconds: z.number().min(0), limitSeconds: z.number().min(0), spent: z.number().nullable(), cap: z.number().nullable() }).strict();
const auditStopSchema = z.enum(['time limit', 'plan limit', 'cost cap', 'interrupted', 'failed']);
const auditExitSchema = z.object({ code: z.number().int(), status: auditStatusSchema, stop: auditStopSchema.nullable() }).strict();
// A cohort audit is not a campaign member, so its campaignId and run are null (M8).
const auditSnapshotSchema = z.object({ auditId: auditIdSchema, workspaceId: uuidSchema, status: auditStatusSchema, createdAt: datetimeSchema, startedAt: datetimeSchema.optional(), finishedAt: datetimeSchema.optional(), seconds: z.number().int().min(60).max(3600), backend: auditBackendSchema, costCap: costCapSchema.nullable(), queuePosition: z.number().int().min(1).optional(), phase: auditPhaseSchema.nullable(), jobs: z.array(auditJobSchema).max(500), usage: auditUsageSchema.nullable(), exit: auditExitSchema.optional(), exitCode: z.number().int().optional(), compositionDigest: sha256Schema.optional(), error: z.string().optional(), logTail: z.string().optional(), approval: z.object({ requestId: reviewRequestIdSchema, entryDigest: sha256Schema, subjectDigest: sha256Schema }).strict(), campaignId: campaignIdSchema.nullable(), run: z.number().int().min(1).nullable(), againOf: auditIdSchema.nullable() }).strict();
const auditSummarySchema = auditSnapshotSchema.omit({ phase: true, jobs: true, usage: true, exit: true, logTail: true });
const auditEventBase = { seq: z.number().int().min(1), at: datetimeSchema };
const auditEventSchema = z.discriminatedUnion('type', [
  z.object({ ...auditEventBase, type: z.literal('phase'), name: auditPhaseSchema }).strict(),
  z.object({ ...auditEventBase, type: z.literal('job') }).extend(auditJobSchema.shape).strict(),
  z.object({ ...auditEventBase, type: z.literal('usage') }).extend(auditUsageSchema.shape).strict(),
  z.object({ ...auditEventBase, type: z.literal('exit') }).extend(auditExitSchema.shape).strict(),
  z.object({ ...auditEventBase, type: z.literal('queue'), position: z.number().int().min(1) }).strict(),
  z.object({ ...auditEventBase, type: z.literal('truncated') }).strict(),
]);
const auditEventsSchema = z.object({ events: z.array(auditEventSchema).max(1000), next: z.number().int().min(0), done: z.boolean() }).strict();
const auditRuleDecisionSchema = z.object({ status: z.enum(['none', 'approve', 'suggest', 'unresolved']), entry: decisionEntrySchema.optional() }).strict()
  .refine(value => value.entry ? value.entry.kind === 'rule.decision' && value.entry.choice === value.status : value.status === 'none', { message: 'Rule decision status does not match its entry.' });
// M8: exitCode is the check's returncode when its row matches the base and head, and failedLine is the witness line when it is among the stdout lines; each is null otherwise, and always present.
const auditRuleSchema = z.object({ obligationId: labelSchema, requirementId: uuidSchema, statement: z.string().min(1), source: z.string().min(1), components: z.array(labelSchema), status: z.enum(['pass', 'violation', 'incomplete']), gaps: z.array(z.record(z.string(), z.unknown())), checks: z.array(z.object({ command: argvSchema, status: z.string().min(1), exitCode: z.number().int().nullable(), failedLine: z.string().nullable() }).strict()), decision: auditRuleDecisionSchema }).strict();
// An answer names the run it was given on; its entry is the campaign's latest answer to that question.
const auditAnswerSchema = z.discriminatedUnion('status', [
  z.object({ status: z.literal('none') }).strict(),
  z.object({ status: z.literal('answered'), auditId: auditIdSchema, entry: decisionEntrySchema }).strict(),
]);
const auditQuestionSchema = z.object({ questionId: questionIdSchema, question: z.string().min(1), source: z.enum(['uncertain_requirement', 'deferral', 'agent']), requirementId: uuidSchema.nullable(), answer: auditAnswerSchema }).strict()
  .refine(value => value.answer.status === 'none' || (value.answer.entry.kind === 'intent.answers' && value.answer.entry.choice === 'answer'
    && 'questionId' in value.answer.entry.subject && value.answer.entry.subject.questionId === value.questionId && value.answer.entry.subject.auditId === value.answer.auditId), { message: 'Audit answer does not match its question.' });
// The H3 fields arrive together or not at all, so the S1 result stays a valid subset.
const auditResultSchema = z.object({ auditId: auditIdSchema, compositionDigest: sha256Schema, scopeDigest: sha256Schema, sourceRevision: revisionSchema, checkpoint: revisionSchema.nullable(), exitCode: z.number().int(), rules: z.array(auditRuleSchema), campaignId: campaignIdSchema.nullable().optional(), run: z.number().int().min(1).nullable().optional(), reportDigest: sha256Schema.optional(), questions: z.array(auditQuestionSchema).optional() }).strict()
  .refine(value => [value.campaignId, value.run, value.reportDigest, value.questions].every(field => field === undefined) || [value.campaignId, value.run, value.reportDigest, value.questions].every(field => field !== undefined), { message: 'Audit result is missing H3 fields.' });
export const auditLogPageSchema = z.object({ text: z.string(), next: z.number().int().min(0), size: z.number().int().min(0), done: z.boolean() }).strict().refine(value => value.next <= value.size, { message: 'Log page ends past its size.' });
export const auditUpdatedSchema = z.object({ auditId: auditIdSchema, workspaceId: uuidSchema, status: auditStatusSchema, progressBytes: z.number().int().min(0), logBytes: z.number().int().min(0) }).strict();
export const auditUpdatedNotificationSchema = z.object({ method: z.literal('audit.updated'), params: auditUpdatedSchema }).strict();
export const campaignGetParamsSchema = z.object({ campaignId: campaignIdSchema }).strict();
const campaignRuleSchema = z.object({ obligationId: labelSchema, status: z.enum(['pass', 'violation', 'incomplete']), decision: z.enum(['none', 'approve', 'suggest', 'unresolved']) }).strict();
// Rules and passed are only set on a completed run; a passed run has only passing rules.
const campaignRunSchema = z.object({ auditId: auditIdSchema, run: z.number().int().min(1), againOf: auditIdSchema.nullable(), status: auditStatusSchema, exitCode: z.number().int().optional(), passed: z.boolean(), rules: z.array(campaignRuleSchema) }).strict()
  .refine(run => run.status === 'completed' ? !run.passed || run.rules.every(rule => rule.status === 'pass') : !run.passed && run.rules.length === 0, { message: 'Campaign run does not match its status.' });
const campaignStopSchema = z.discriminatedUnion('reason', [
  z.object({ reason: z.literal('all_pass'), detail: z.literal('Every rule passes.') }).strict(),
  z.object({ reason: z.literal('run_cap'), detail: z.literal('Three runs reached.') }).strict(),
  z.object({ reason: z.literal('two_cutoffs'), detail: z.literal('Two runs in a row stopped at the time limit.') }).strict(),
]);
const campaignAgainSchema = z.object({ allowed: z.boolean(), from: auditIdSchema.nullable(), detail: z.string().min(1).optional(), carries: z.object({ suggestions: z.number().int().min(0), answers: z.number().int().min(0), fasFrom: auditIdSchema.nullable() }).strict().optional() }).strict()
  .refine(value => value.allowed ? value.from !== null && value.detail === undefined && value.carries !== undefined : value.carries === undefined && (value.detail !== undefined) === (value.from !== null), { message: 'Run Again state is inconsistent.' });
export const campaignGetResultSchema = z.object({ campaignId: campaignIdSchema, workspaceId: uuidSchema, cap: z.literal(3), runs: z.array(campaignRunSchema), stop: campaignStopSchema.nullable(), again: campaignAgainSchema }).strict()
  .refine(value => value.stop === null || !value.again.allowed, { message: 'A finished campaign cannot run again.' });
export type CampaignGetResult = z.infer<typeof campaignGetResultSchema>;
const queueKindSchema = z.enum(['audit', 'verification', 'autonomy']);
// A foreign entry (another STATE) shows only its kind, position and running state.
const queueEntrySchema = z.discriminatedUnion('local', [
  z.object({ position: z.number().int().min(1), kind: queueKindSchema, running: z.boolean(), local: z.literal(true), ref: z.string().min(1).max(256), label: absolutePathSchema, createdAt: datetimeSchema }).strict(),
  z.object({ position: z.number().int().min(1), kind: queueKindSchema, running: z.boolean(), local: z.literal(false) }).strict(),
]);
export const queueListSchema = z.object({ entries: z.array(queueEntrySchema) }).strict();
export const queueUpdatedNotificationSchema = z.object({ method: z.literal('queue.updated'), params: queueListSchema }).strict();
// A bridge error object, e.g. the audit.start conflict while a runner operation is active.
export const bridgeErrorSchema = z.object({ code: z.enum(['invalid_request', 'unsupported', 'not_found', 'conflict', 'stale', 'internal']), message: z.string().min(1), operationId: z.string().min(1).optional(), next: nextActionSchema.optional() }).strict();
// The runner guard while queued work is live. The error has no operationId.
export const queueBusyErrorSchema = bridgeErrorSchema.omit({ operationId: true }).extend({ code: z.literal('conflict'), message: z.literal('The runner queue is not empty; wait for queued work to finish before changing the runner') });
// Run Again refusals: the latest run has an undecided rule, or the campaign has stopped (its message is the stop detail).
export const againBlockedErrorSchema = bridgeErrorSchema.omit({ operationId: true }).extend({ code: z.literal('conflict'), message: z.string().regex(/^Decide every rule of run [1-9][0-9]* before running again\.$/) });
export const campaignCapConflictErrorSchema = bridgeErrorSchema.omit({ operationId: true }).extend({ code: z.literal('conflict'), message: z.enum(['Campaign finished: Every rule passes.', 'Campaign finished: Three runs reached.', 'Campaign finished: Two runs in a row stopped at the time limit.']) });
export const setApiKeyParamsSchema = z.object({ key: z.string().regex(/^sk-[A-Za-z0-9_-]{20,200}$/) }).strict();
const apiKeyLast4Schema = z.string().regex(/^[A-Za-z0-9_-]{4}$/);
export const apiKeySetResultSchema = z.object({ set: z.literal(true), last4: apiKeyLast4Schema }).strict();
export const apiKeyClearResultSchema = z.object({ set: z.literal(false), last4: z.null() }).strict();
// Mentat starts `ant auth login` detached; Duke polls system status until it reports the sign-in.
export const claudeSignInResultSchema = z.object({ started: z.literal(true) }).strict();
// error is set when the Keychain could not be read (for example, it is locked); the key state is then unknown.
export const apiKeyStatusSchema = z.union([apiKeySetResultSchema.extend({ error: z.string().min(1).optional() }), apiKeyClearResultSchema.extend({ error: z.string().min(1).optional() })]);
export const queueStatusSchema = z.object({ length: z.number().int().min(0) }).strict();
// Mentat's decision.prepare params for the S1 kinds: the route body plus the requestId that Duke generates.
export const s1DecisionPrepareParamsSchema = z.union([
  scopeApprovalPrepareSchema.extend({ requestId: reviewRequestIdSchema }),
  ruleDecisionPrepareBaseSchema.extend({ requestId: reviewRequestIdSchema }).refine(ruleDecisionReasonRequired, { message: 'A reason is required.' }),
  intentAnswerPrepareBaseSchema.extend({ requestId: reviewRequestIdSchema }).refine(intentAnswerReasonRequired, { message: 'A reason is required.' }),
]);
// M8 cohort runs and evidence bundles. Params are strict, and results are checked as Duke returns them.
export const cohortImportParamsSchema = z.object({ cohortId: cohortIdSchema, workspaceId: uuidSchema, folder: absolutePathSchema }).strict();
export const cohortStartParamsSchema = z.object({ cohortId: cohortIdSchema, backend: auditBackendSchema, seconds: z.number().int().min(60).max(3600).optional(), costCap: costCapSchema.optional() }).strict()
  .refine(value => costCapBackend(value.backend) || value.costCap === undefined, costCapMessage)
  .refine(claudeCostCapFloor, claudeCostCapFloorMessage);
export const cohortIdParamsSchema = z.object({ cohortId: cohortIdSchema }).strict();
export const cohortListParamsSchema = z.object({ workspaceId: uuidSchema }).strict();
const cohortStatusSchema = z.enum(['imported', 'running', 'stopped', 'finished']);
const cohortRuleSchema = z.object({ obligationId: labelSchema, status: z.enum(['pass', 'violation', 'incomplete']) }).strict();
// rules is empty unless the case is completed, and a case has a receipt unless it is not_started.
const cohortCaseSchema = z.object({ slot: cohortSlotSchema, revision: revisionSchema, auditId: auditIdSchema.nullable(), status: z.enum(['not_started', 'queued', 'running', 'cancel_requested', 'completed', 'failed', 'canceled', 'interrupted', 'skipped']), queuePosition: z.number().int().min(1).optional(), phase: auditPhaseSchema.optional(), exitCode: z.number().int().optional(), rules: z.array(cohortRuleSchema) }).strict()
  .refine(value => (value.status === 'not_started') === (value.auditId === null), { message: 'Cohort case does not match its receipt.' })
  .refine(value => value.status === 'completed' || value.rules.length === 0, { message: 'Only a completed case has rules.' });
const cohortStopSchema = z.discriminatedUnion('reason', [
  z.object({ reason: z.literal('control_failed'), detail: z.string().regex(/^The control did not pass: .+\.$/), rules: z.array(cohortRuleSchema) }).strict(),
  z.object({ reason: z.literal('control_incomplete'), detail: z.literal('The control run did not complete.') }).strict(),
]);
const cohortStartSchema = z.object({ backend: auditBackendSchema, seconds: z.number().int().min(60).max(3600), costCap: costCapSchema.nullable() }).strict();
// A cohort is imported, then running once started, then stopped or finished; start and stop follow from its receipts.
export const cohortResultSchema = z.object({ cohortId: cohortIdSchema, workspaceId: uuidSchema, folder: absolutePathSchema, createdAt: datetimeSchema, status: cohortStatusSchema, approval: z.object({ requestId: reviewRequestIdSchema, entryDigest: sha256Schema, subjectDigest: sha256Schema }).strict(), fas: z.object({ origin: z.enum(['reviewed', 'approved']), fromAudit: auditIdSchema.nullable() }).strict(), obligations: z.array(labelSchema), deviations: z.array(z.object({ kind: z.literal('source_revision_replaced'), detail: z.string().min(1) }).strict()), start: cohortStartSchema.nullable(), cases: z.array(cohortCaseSchema).min(1), stop: cohortStopSchema.nullable() }).strict()
  .refine(value => (value.status === 'imported') === (value.start === null), { message: 'Cohort status does not match its start.' })
  .refine(value => (value.status === 'stopped') === (value.stop !== null), { message: 'Cohort status does not match its stop.' });
export const cohortListResultSchema = z.object({ cohorts: z.array(z.object({ cohortId: cohortIdSchema, createdAt: datetimeSchema, status: cohortStatusSchema, cases: z.number().int().min(1) }).strict()) }).strict();
// M10: one export shape for every kind. Run bundles carry no repo or base; the run is named by its ID alone.
export const evidenceExportParamsSchema = z.union([
  z.object({ runId: runIdSchema, out: absolutePathSchema }).strict(),
  z.object({ campaignId: campaignIdSchema, out: absolutePathSchema }).strict(),
  z.object({ cohortId: cohortIdSchema, out: absolutePathSchema }).strict(),
]);
export const evidenceExportResultSchema = z.discriminatedUnion('kind', [
  z.object({ path: absolutePathSchema, kind: z.literal('run'), id: runIdSchema, manifestDigest: sha256Schema, files: z.number().int().min(0) }).strict(),
  z.object({ path: absolutePathSchema, kind: z.literal('campaign'), id: campaignIdSchema, manifestDigest: sha256Schema, files: z.number().int().min(0) }).strict(),
  z.object({ path: absolutePathSchema, kind: z.literal('cohort'), id: cohortIdSchema, manifestDigest: sha256Schema, files: z.number().int().min(0) }).strict(),
]);
export const evidenceVerifyParamsSchema = z.object({ path: absolutePathSchema }).strict();
// Each kind names its checks in order; a run bundle has its own five.
const evidenceVerifyCheckList = (names: readonly [string, ...string[]]) => z.array(z.object({ name: z.enum(names), status: z.enum(['pass', 'violation']), detail: z.string().min(1) }).strict()).length(names.length);
const bundleVerifyChecks = ['files', 'journal', 'approved_scope', 'gate_b', 'inputs', 'deviations'] as const;
const runVerifyChecks = ['files', 'journal', 'run', 'approved_contract', 'decisions'] as const;
const evidenceVerifyBase = { status: z.enum(['pass', 'violation']), counts: z.object({ audits: z.number().int().min(0), entries: z.number().int().min(0), files: z.number().int().min(0) }).strict() };
// A bundle passes exactly when every check passes; deviations always passes.
export const evidenceVerifyResultSchema = z.discriminatedUnion('kind', [
  z.object({ ...evidenceVerifyBase, kind: z.literal('campaign'), id: campaignIdSchema, checks: evidenceVerifyCheckList(bundleVerifyChecks) }).strict(),
  z.object({ ...evidenceVerifyBase, kind: z.literal('cohort'), id: cohortIdSchema, checks: evidenceVerifyCheckList(bundleVerifyChecks) }).strict(),
  z.object({ ...evidenceVerifyBase, kind: z.literal('run'), id: runIdSchema, checks: evidenceVerifyCheckList(runVerifyChecks) }).strict(),
]).refine(value => value.status === 'pass' ? value.checks.every(check => check.status === 'pass') : value.checks.some(check => check.status === 'violation'), { message: 'Evidence status does not match its checks.' });
export type CohortResult = z.infer<typeof cohortResultSchema>;
export type CohortCase = z.infer<typeof cohortCaseSchema>;
export type CohortStop = z.infer<typeof cohortStopSchema>;
export type CohortList = z.infer<typeof cohortListResultSchema>;
export type CohortImportParams = z.infer<typeof cohortImportParamsSchema>;
export type CohortStartParams = z.infer<typeof cohortStartParamsSchema>;
// M10 contract review, OpenSpec drafts and evidence compare. Results are checked as Mentat returns them.
const specCheckChangeSchema = z.object({ before: z.unknown(), after: z.unknown() }).strict();
const specCheckDeltaSchema = z.object({ against: revisionSchema, against_digest: sha256Schema, base: revisionSchema, contract_digest: sha256Schema, claims: z.record(z.string(), specCheckChangeSchema), formal: z.record(z.string(), specCheckChangeSchema), behavior: z.record(z.string(), specCheckChangeSchema), order: z.record(z.string(), specCheckChangeSchema), settings: z.record(z.string(), specCheckChangeSchema), approved_files: z.record(z.string(), specCheckChangeSchema), base_files: z.record(z.string(), specCheckChangeSchema), git_diff: z.string().min(1) }).strict();
const specCheckContractSchema = z.object({ version: z.literal(1), claims: z.array(z.object({ id: z.string(), statement: z.string() }).passthrough()), formal: z.array(z.object({ id: z.string() }).passthrough()), behavior: z.array(z.object({ id: z.string() }).passthrough()) }).passthrough();
// `delta` is null until there is an earlier approval to compare with (or `against` names one).
export const specCheckResultSchema = z.object({ repo: absolutePathSchema, base: revisionSchema, contract_digest: sha256Schema, contract: specCheckContractSchema, approved_files: z.record(z.string(), sha256Schema), base_files: z.record(z.string(), z.object({ staged: z.string(), sha256: sha256Schema }).strict()), review: z.array(z.object({ id: z.string(), statement: z.string(), formal: z.array(z.object({ id: z.string() }).passthrough()), behavior: z.array(z.object({ id: z.string() }).passthrough()) }).passthrough()), delta: specCheckDeltaSchema.nullable() }).strict();
const openspecClaimSchema = z.object({ claim: z.object({ id: z.string().regex(/^openspec\.[a-f0-9]{64}$/), title: z.string(), statement: z.string(), provenance: z.object({ origin: z.literal('declared'), citations: z.array(citation) }).strict() }).strict(), requires_behavior_check: z.literal(true) }).strict();
// Diagnostics make a draft incomplete; a draft with none is complete, even when it has no claims.
export const openspecDraftSchema = z.object({ schema_version: z.literal(1), status: z.enum(['pass', 'incomplete']), revision: revisionSchema, claims: z.array(openspecClaimSchema), diagnostics: z.array(z.object({ path: z.string().min(1), line: z.number().int().min(1), detail: z.string().min(1) }).strict()) }).strict()
  .refine(value => (value.status === 'incomplete') === (value.diagnostics.length > 0), { message: 'OpenSpec status does not match its diagnostics.' });
// Pinned refs name a run as it was when the caller read it; the service refuses a pin that no longer matches.
const evidencePinSchema = z.object({ runId: runIdSchema, base: revisionSchema, revision: revisionSchema, contractDigest: sha256Schema }).strict();
export const evidenceCompareParamsSchema = z.object({ repo: absolutePathSchema, before: evidencePinSchema, after: evidencePinSchema, acrossContracts: z.boolean().optional() }).strict();
export const evidenceCompareResultSchema = z.object({ mode: z.string(), status: z.string(), before: projectedRun, after: projectedRun, scopeDifferences: z.array(z.string()), environmentChanged: z.boolean(), inputChanges: z.record(z.string(), z.string()).optional(), claims: z.array(z.object({ id: z.string(), statement: z.string().optional(), definition: z.string().optional(), checks: z.array(comparedCheck).optional(), before: comparedSide, after: comparedSide })), omissions: z.array(z.string()) });
export type SpecCheckChange = z.infer<typeof specCheckChangeSchema>;
export type SpecCheckDelta = z.infer<typeof specCheckDeltaSchema>;
export type OpenspecDraftResult = z.infer<typeof openspecDraftSchema>;
export type EvidenceVerifyResult = z.infer<typeof evidenceVerifyResultSchema>;
// M11 Lean proofs in the Docker runner. Params are strict; results are checked as Mentat returns them. Campaign and attempt IDs are 32-hex UUIDs, unlike audit campaigns.
const proofIdSchema = z.string().regex(/^[a-f0-9]{32}$/);
const proofVerdictSchema = z.enum(['accepted', 'rejected', 'incomplete']);
const distinctValues = (values: string[]) => new Set(values).size === values.length;
export const leanStatusSchema = z.object({ version: z.literal('4.35.0'), imageId: imageIdSchema.nullable(), next: z.enum(['build_lean_image', 'start_runner', 'recreate_runner', 'none']) }).strict();
export const proofImageBuildParamsSchema = z.object({ operationId: operationIdSchema }).strict();
export const proofPrepareParamsSchema = z.object({ operationId: operationIdSchema, repo: absolutePathSchema, base: revisionSchema, revision: revisionSchema, out: absolutePathSchema, targets: z.array(z.string().min(1)).min(1).refine(distinctValues, { message: 'Targets must be distinct.' }).optional() }).strict();
export const proofCheckParamsSchema = z.object({ operationId: operationIdSchema, campaignId: proofIdSchema, submission: absolutePathSchema }).strict();
export const proofGetParamsSchema = z.object({ campaignId: proofIdSchema }).strict();
export const proofListParamsSchema = z.object({ repo: absolutePathSchema, base: revisionSchema.optional(), revision: revisionSchema.optional() }).strict();
export const verificationStartParamsSchema = z.object({ operationId: operationIdSchema, repo: absolutePathSchema, base: revisionSchema, revision: revisionSchema, proofCampaigns: z.array(proofIdSchema).min(1).max(8).refine(distinctValues, { message: 'Proof campaigns must be distinct.' }).optional() }).strict();
export const leanImageBuildResultSchema = z.object({ imageId: imageIdSchema, version: z.literal('4.35.0'), archiveSha256: sha256Schema, dockerfileSha256: sha256Schema }).strict();
export const proofPrepareResultSchema = z.object({ schema_version: z.literal(1), status: z.literal('pass'), campaign_id: proofIdSchema, targets: z.array(z.string().min(1)).min(1), task_directory: absolutePathSchema }).strict();
const proofTargetAttemptSchema = z.object({ id: z.string().min(1), attempt: proofIdSchema, target: z.string().min(1), status: proofVerdictSchema, detail: z.string().min(1), duration_seconds: z.number().min(0), logs: z.record(z.string().min(1), sha256Schema) }).strict();
// The check's status is the worst target verdict: incomplete, then violation, then pass.
const proofCheckStatus = (targets: { status: string }[]) => targets.some(target => target.status === 'incomplete') ? 'incomplete' : targets.some(target => target.status === 'rejected') ? 'violation' : 'pass';
// The CLI proof check --json result. completed_lemmas and usage are "unavailable" until the checker reports them.
export const proofCheckResultSchema = z.object({ schema_version: z.literal(1), status: z.enum(['pass', 'violation', 'incomplete']), campaign_id: proofIdSchema, targets: z.array(proofTargetAttemptSchema), duration_seconds: z.number().min(0), obligations: z.array(z.string().min(1)), dependencies: z.array(z.string().min(1)), completed_lemmas: z.literal('unavailable'), blockers: z.array(z.string().min(1)), usage: z.literal('unavailable') }).strict()
  .refine(value => value.status === proofCheckStatus(value.targets), { message: 'Proof check status does not match its targets.' });
const proofLatestSchema = z.object({ attempt: proofIdSchema, status: proofVerdictSchema, detail: z.string().min(1), durationSeconds: z.number().min(0) }).strict();
export const proofGetResultSchema = z.object({ campaignId: proofIdSchema, repo: absolutePathSchema, base: revisionSchema, revision: revisionSchema, taskDirectory: absolutePathSchema, checker: z.object({ version: z.literal('4.35.0'), imageId: imageIdSchema, current: z.boolean() }).strict(), targets: z.array(z.object({ id: z.string().min(1), claim: z.string().min(1), theorem: z.string().min(1), selected: z.boolean(), rounds: z.number().int().min(0).max(3), latest: proofLatestSchema.nullable() }).strict()), usage: z.object({ seconds: z.number().min(0), limitSeconds: z.literal(1800), attemptSeconds: z.literal(120), maxRounds: z.literal(3) }).strict() }).strict();
export const proofListResultSchema = z.object({ campaigns: z.array(z.object({ campaignId: proofIdSchema, base: revisionSchema, revision: revisionSchema, targets: z.array(z.string().min(1)), status: z.enum(['open', 'invalid']), detail: z.string().min(1).optional() }).strict()) }).strict();
export type LeanStatus = z.infer<typeof leanStatusSchema>;
export type LeanImageBuildResult = z.infer<typeof leanImageBuildResultSchema>;
export type ProofPrepareResult = z.infer<typeof proofPrepareResultSchema>;
export type ProofCheckResult = z.infer<typeof proofCheckResultSchema>;
export type ProofGetResult = z.infer<typeof proofGetResultSchema>;
export type ProofListResult = z.infer<typeof proofListResultSchema>;
// M9 autonomy runs and sessions. Params are strict; results and the notification are checked as Mentat returns them.
const utf8 = new TextEncoder();
const bytesAtMost = (limit: number) => (value: string) => utf8.encode(value).byteLength <= limit;
const sessionIdSchema = z.string().regex(/^[a-f0-9]{32}$/);
const autonomyRequestIdSchema = z.string().regex(/^[A-Za-z0-9._~-]{1,128}$/);
const autonomySecondsSchema = z.number().int().min(60).max(7200);
const specSurfaceSchema = z.string().min(1).refine(bytesAtMost(1024)).refine(value => !value.startsWith('/') && !value.includes('\0') && !value.split('/').includes('..'), { message: 'specSurface must be a repo-relative path.' });
const autonomyModeSchema = z.enum(['run', 'resume']);
const autonomySessionStatusSchema = z.enum(['queued', 'running', 'paused', 'completed', 'blocked', 'failed', 'stopped', 'invalidated']);
const autonomySessionEndSchema = z.enum(['paused', 'blocked', 'completed', 'invalidated']);
const autonomyPhaseSchema = z.enum(['waiting_for_runner', 'preflight', 'session', 'finished']);
const autonomyResourceSchema = z.enum(['requirements', 'claims', 'jobs', 'findings', 'decisions', 'evidence', 'inventory']);
const autonomyCostCapRule = (value: { backend: string; costCap?: number }) => costCapBackend(value.backend) || value.costCap === undefined;
const autonomyText = z.string().max(4096);
const autonomyRunFields = { runId: runIdSchema, repo: absolutePathSchema, mode: autonomyModeSchema, sessionId: sessionIdSchema.nullable(), specSurface: specSurfaceSchema.nullable(), seconds: autonomySecondsSchema, backend: auditBackendSchema, costCap: costCapSchema.nullable(), head: revisionSchema, createdAt: datetimeSchema, startedAt: datetimeSchema.optional(), finishedAt: datetimeSchema.optional(), status: auditStatusSchema, exitCode: z.number().int().nullable().optional(), stop: auditStopSchema.nullable().optional(), sessionStatus: autonomySessionEndSchema.nullable().optional(), error: z.string().min(1).optional(), next: nextActionSchema.optional() };
const autonomyExitSchema = z.object({ code: z.number().int(), status: auditStatusSchema, stop: auditStopSchema.nullable(), sessionStatus: autonomySessionEndSchema.nullable() }).strict();
// A resume names its session. Replays and the child's own write fill in the session of a run.
export const autonomyRunSummarySchema = z.object(autonomyRunFields).strict()
  .refine(run => run.mode === 'run' || run.sessionId !== null, { message: 'A resume names its session.' });
// The run snapshot: the receipt summary, plus the progress that the run's events carry.
export const autonomyRunSnapshotSchema = z.object({ ...autonomyRunFields, phase: autonomyPhaseSchema.nullable(), jobs: z.array(auditJobSchema).max(500), usage: auditUsageSchema.nullable(), exit: autonomyExitSchema.optional(), queuePosition: z.number().int().min(1).optional(), logTail: z.string().max(4096).refine(bytesAtMost(4096)).optional() }).strict()
  .refine(run => run.queuePosition === undefined || run.status === 'queued', { message: 'Only a queued run has a queue position.' })
  .refine(run => run.logTail === undefined || run.status === 'failed' || run.status === 'interrupted', { message: 'Only a failed or interrupted run has a log tail.' });
const autonomyEventSchema = z.discriminatedUnion('type', [
  z.object({ ...auditEventBase, type: z.literal('phase'), name: autonomyPhaseSchema }).strict(),
  z.object({ ...auditEventBase, type: z.literal('job') }).extend(auditJobSchema.shape).strict(),
  z.object({ ...auditEventBase, type: z.literal('usage') }).extend(auditUsageSchema.shape).strict(),
  z.object({ ...auditEventBase, type: z.literal('exit') }).extend(autonomyExitSchema.shape).strict(),
  z.object({ ...auditEventBase, type: z.literal('queue'), position: z.number().int().min(1) }).strict(),
  z.object({ ...auditEventBase, type: z.literal('truncated') }).strict(),
]);
export const autonomyEventsSchema = z.object({ events: z.array(autonomyEventSchema).max(1000), next: z.number().int().min(0), done: z.boolean() }).strict();
export const autonomyInitParamsSchema = z.object({ repo: absolutePathSchema, mergePolicy: z.enum(['github-protected', 'controller-private']).optional(), trustConfiguredChecks: z.boolean().optional() }).strict();
const autonomyPolicySchema = z.object({ mergePolicy: z.enum(['github-protected', 'controller-private']), autoMerge: z.boolean(), sessionSeconds: z.number().int().min(1), concurrency: z.number().int().min(1), maxAttempts: z.number().int().min(1), reviewRounds: z.number().int().min(0), localChecks: z.array(argvSchema), workerChecks: z.array(argvSchema), sourceChecks: z.array(argvSchema), imageId: imageIdSchema }).strict();
export const autonomyInitResultSchema = z.object({ repo: absolutePathSchema, configCommitted: z.boolean(), policy: autonomyPolicySchema }).strict();
export const autonomyRunParamsSchema = z.object({ runId: runIdSchema, repo: absolutePathSchema, backend: auditBackendSchema, seconds: autonomySecondsSchema.optional(), costCap: costCapSchema.optional(), specSurface: specSurfaceSchema.optional() }).strict()
  .refine(autonomyCostCapRule, costCapMessage).refine(claudeCostCapFloor, claudeCostCapFloorMessage);
export const autonomyResumeParamsSchema = z.object({ runId: runIdSchema, repo: absolutePathSchema, sessionId: sessionIdSchema, backend: auditBackendSchema, seconds: autonomySecondsSchema.optional(), costCap: costCapSchema.optional() }).strict()
  .refine(autonomyCostCapRule, costCapMessage).refine(claudeCostCapFloor, claudeCostCapFloorMessage);
export const autonomyRunIdParamsSchema = z.object({ runId: runIdSchema }).strict();
export const autonomyEventsParamsSchema = z.object({ runId: runIdSchema, after: z.number().int().min(0).optional(), limit: z.number().int().min(1).max(1000).optional() }).strict();
export const autonomyLogParamsSchema = z.object({ runId: runIdSchema, after: z.number().int().min(0).optional(), limit: z.number().int().min(1).max(65536).optional() }).strict();
export const autonomyListParamsSchema = z.object({ repo: absolutePathSchema }).strict();
export const autonomyListResultSchema = z.object({ initialized: z.boolean(), configCommitted: z.boolean(), policy: autonomyPolicySchema.nullable(), policyError: z.string().nullable(), runs: z.array(autonomyRunSummarySchema).max(100), sessions: z.array(z.object({ sessionId: sessionIdSchema, status: autonomySessionStatusSchema, head: revisionSchema, base: revisionSchema, createdAt: datetimeSchema, deadline: datetimeSchema }).strict()).max(100) }).strict();
export const autonomyStatusParamsSchema = z.object({ repo: absolutePathSchema, sessionId: sessionIdSchema }).strict();
const autonomyBlockedReasonSchema = z.enum(['failed_jobs', 'deferred_decisions', 'gap_findings', 'unresolved_claims']);
const autonomyCountsSchema = z.object({ requirements: z.number().int().min(0), claims: z.number().int().min(0), jobs: z.number().int().min(0), findings: z.number().int().min(0), decisions: z.number().int().min(0), evidence: z.number().int().min(0), inventory: z.number().int().min(0) }).strict();
export const autonomyStatusResultSchema = z.object({ sessionId: sessionIdSchema, status: autonomySessionStatusSchema, head: revisionSchema, base: revisionSchema, revision: z.number().int().min(0), freshness: z.object({ status: z.enum(['current', 'unknown']), observed_at: z.number().min(0) }).strict(), counts: autonomyCountsSchema, blockedBy: z.array(autonomyBlockedReasonSchema), publications: z.array(z.object({ head: revisionSchema, status: z.string().min(1), url: z.string().min(1).max(2048).optional() }).strict()), merges: z.array(z.object({ head: revisionSchema, status: z.string().min(1) }).strict()), pendingFeedback: z.number().int().min(0).max(100) }).strict();
export const autonomyRecordsParamsSchema = z.object({ repo: absolutePathSchema, sessionId: sessionIdSchema, resource: autonomyResourceSchema, offset: z.number().int().min(0).optional(), limit: z.number().int().min(1).max(100).optional(), revision: z.number().int().min(0).optional() }).strict();
// Record items keep the projection's names. Other fields are dropped, as the Duke view never reads them.
const autonomyRecordSchema = z.object({ id: z.string().min(1).max(256), unavailable_fields: z.array(z.string().max(128)).max(64).optional(), status: autonomyText.optional(), freshness: autonomyText.optional(), summary: autonomyText.optional(), statement: autonomyText.optional(), role: autonomyText.optional(), loop: autonomyText.optional(), severity: autonomyText.optional(), method: autonomyText.optional(), reason: autonomyText.optional() });
// An inventory item is a surface and its mapping status, as the projection gives it: no id.
const autonomyInventoryItemSchema = z.object({ path: autonomyText.min(1), status: z.enum(['mapped', 'unmapped']), reason: autonomyText });
const autonomyRecordsPageFields = { offset: z.number().int().min(0), total: z.number().int().min(0), next: z.number().int().min(0).nullable(), revision: z.number().int().min(0) };
export const autonomyRecordsResultSchema = z.discriminatedUnion('resource', [
  z.object({ resource: autonomyResourceSchema.exclude(['inventory']), ...autonomyRecordsPageFields, items: z.array(autonomyRecordSchema).max(100) }).strict(),
  z.object({ resource: z.literal('inventory'), ...autonomyRecordsPageFields, items: z.array(autonomyInventoryItemSchema).max(100) }).strict(),
]);
export const autonomyFeedbackParamsSchema = z.object({ repo: absolutePathSchema, sessionId: sessionIdSchema, requestId: autonomyRequestIdSchema, message: z.string().refine(value => value.trim().length > 0 && bytesAtMost(8192)(value), { message: 'message must be non-blank and at most 8192 bytes.' }) }).strict();
export const autonomyFeedbackResultSchema = z.object({ status: z.literal('recorded'), seq: z.number().int().min(1) }).strict();
export const autonomyUpdatedSchema = z.object({ runId: runIdSchema, repo: absolutePathSchema, sessionId: sessionIdSchema.nullable(), status: auditStatusSchema, progressBytes: z.number().int().min(0), logBytes: z.number().int().min(0) }).strict();
export const autonomyUpdatedNotificationSchema = z.object({ method: z.literal('autonomy.updated'), params: autonomyUpdatedSchema }).strict();
// M12 Claims Spec and the Notion token. Params are strict; results are checked as Mentat returns them. The token itself never appears in a schema.
const notionPageSchema = z.string().min(1).max(2048);
export const claimsRenderParamsSchema = z.object({ repo: absolutePathSchema, base: revisionSchema }).strict();
export const claimsRenderResultSchema = z.object({ base: revisionSchema, digest: sha256Schema, claims: z.number().int().min(0), inSync: z.boolean(), markdown: z.string() }).strict();
// claims.check and claims.publish take the same params; the operation's result is a claimsResultSchema value.
export const claimsOperationParamsSchema = z.object({ operationId: operationIdSchema, repo: absolutePathSchema, base: revisionSchema, notion: notionPageSchema }).strict();
const claimsOutcomeSchema = z.enum(['pass', 'violation']);
// Notion is not contacted when the local check fails, so notion is null exactly then.
export const claimsResultSchema = z.object({ local: claimsOutcomeSchema, notion: claimsOutcomeSchema.nullable(), pageId: uuidSchema, detail: z.string().min(1) }).strict()
  .refine(value => (value.local === 'pass') === (value.notion !== null), { message: 'Claims result does not match its local check.' });
export const setNotionTokenParamsSchema = z.object({ token: z.string().regex(/^(?:ntn|secret)_[A-Za-z0-9]{20,200}$/) }).strict();
export const notionTokenSetResultSchema = z.object({ set: z.literal(true), last4: apiKeyLast4Schema }).strict();
export const notionTokenClearResultSchema = z.object({ set: z.literal(false), last4: z.null() }).strict();
export const notionTokenStatusSchema = z.union([notionTokenSetResultSchema, notionTokenClearResultSchema]);
export type ClaimsRenderParams = z.infer<typeof claimsRenderParamsSchema>;
export type ClaimsRenderResult = z.infer<typeof claimsRenderResultSchema>;
export type ClaimsOperationParams = z.infer<typeof claimsOperationParamsSchema>;
export type ClaimsResult = z.infer<typeof claimsResultSchema>;
export type SetNotionTokenParams = z.infer<typeof setNotionTokenParamsSchema>;
export type NotionTokenStatus = z.infer<typeof notionTokenStatusSchema>;
// The wire types the Duke autonomy view reads.
export type AutonomySessionStatus = z.infer<typeof autonomySessionStatusSchema>;
export type AutonomyBlockedReason = z.infer<typeof autonomyBlockedReasonSchema>;
export type AutonomyResource = z.infer<typeof autonomyResourceSchema>;
export type AutonomyRunSummary = z.infer<typeof autonomyRunSummarySchema>;
export type AutonomyRunSnapshot = z.infer<typeof autonomyRunSnapshotSchema>;
export type AutonomyList = z.infer<typeof autonomyListResultSchema>;
export type AutonomySessionStatusResult = z.infer<typeof autonomyStatusResultSchema>;
export type AutonomyRecordsPage = z.infer<typeof autonomyRecordsResultSchema>;
export type AutonomyRecordItem = AutonomyRecordsPage['items'][number];
export function validateBridgeResult(method: string, value: unknown): any {
  if (method === 'evidence.inspect') return z.object({run:projectedRun,claims:z.array(z.object({id:z.string(),statement:z.string(),assumptions:z.array(z.string()),locations:z.array(citation).optional(),assurance:projectedAssurance.optional(),checks:z.array(projectedCheck)})),environment:z.object({runner:z.string(),tools:z.record(z.string(),z.string()),platform:z.string().optional(),image:z.string().optional(),image_id:z.string().optional()}),omissions:z.array(z.string())}).parse(value);
  if (method === 'evidence.compare') return evidenceCompareResultSchema.parse(value);
  if (method === 'spec.check') return specCheckResultSchema.parse(value);
  if (method === 'spec.importOpenspec') return openspecDraftSchema.parse(value);
  if (method === 'initialize') return z.object({protocol:z.literal(2),instanceId:z.string().regex(/\S/),mentat:z.object({version:z.string().min(1),packageDigest:sha256Schema,codex:codexVersionSchema})}).parse(value);
  if (method === 'system.status') return z.object({mentat:z.object({version:z.string().min(1),packageDigest:sha256Schema,codex:codexVersionSchema}).passthrough(),claude:z.object({installed:z.boolean(),signedIn:z.boolean(),model:z.string(),detail:z.string()}).strict(),codex:z.object({required:codexVersionSchema,found:z.string().nullable(),login:z.enum(['chatgpt','api key','none']),ready:z.boolean(),detail:z.string(),next:nextActionSchema}),runner:runnerStatusSchema,apiKey:apiKeyStatusSchema,notionToken:notionTokenStatusSchema,queue:queueStatusSchema,lean:leanStatusSchema,operations:z.object({runner:z.string().optional(),image:z.object({operationId:z.string(),repo:z.string()}).optional(),leanImage:z.string().optional()}).optional()}).parse(value);
  if (method === 'runner.stop') return runnerStatusSchema.parse(value);
  if (method === 'runner.start' || method === 'runner.image.build' || method === 'proof.image.build' || method === 'proof.prepare' || method === 'proof.check' || method === 'workspace.create' || method === 'scope.draft' || method === 'scope.dryRun' || method === 'claims.check' || method === 'claims.publish') return z.object({operationId:z.string().min(1)}).parse(value);
  if (method === 'claims.render') return claimsRenderResultSchema.parse(value);
  if (method === 'settings.setNotionToken') return notionTokenSetResultSchema.parse(value);
  if (method === 'settings.clearNotionToken') return notionTokenClearResultSchema.parse(value);
  if (method === 'project.inspect') return z.object({status:z.enum(['unconfigured','needs-approval','approved','error']),claims:z.array(bridgeClaimSchema)}).passthrough().parse(value);
  if (method === 'runs.get') return z.object({assurance:assuranceSchema,record:z.record(z.string(),z.unknown())}).parse(value);
  // An identical committed request returns its entry instead of a new review.
  if (method === 'decision.prepare') return z.union([decisionReviewSchema, z.object({entry:decisionEntrySchema}).strict()]).parse(value);
  if (method === 'decision.commit' || method === 'decision.get') return z.object({entry:decisionEntrySchema}).strict().parse(value);
  if (method === 'decision.list') return z.object({entries:z.array(decisionEntrySchema), truncated:z.boolean().optional()}).strict().parse(value);
  if (method === 'operation.get' || method === 'verification.cancel') return z.object({operationId:z.string(),kind:z.string().optional(),status:z.enum(['running','completed','failed','incomplete','cancel_requested','interrupted','canceled']),runId:z.string().optional(),assurance:assuranceSchema.optional(),result:z.unknown().optional(),error:z.string().optional(),queuePosition:z.number().int().min(1).optional()}).passthrough().parse(value);
  if (method === 'verification.start') return z.object({operationId:z.string()}).parse(value);
  if (method === 'proof.get') return proofGetResultSchema.parse(value);
  if (method === 'proof.list') return proofListResultSchema.parse(value);
  if (method === 'evidence.export') return evidenceExportResultSchema.parse(value);
  if (method === 'evidence.verify') return evidenceVerifyResultSchema.parse(value);
  if (method === 'cohort.import' || method === 'cohort.start' || method === 'cohort.get') return cohortResultSchema.parse(value);
  if (method === 'cohort.list') return cohortListResultSchema.parse(value);
  if (method === 'workspace.get') return workspaceSnapshotSchema.parse(value);
  if (method === 'workspace.list') return z.object({ workspaces: z.array(workspaceRecordSchema), creating: z.array(z.object({ operationId: z.string().min(1), repo: absolutePathSchema }).strict()) }).strict().parse(value);
  if (method === 'scope.get') return scopeGetSchema.parse(value);
  if (method === 'scope.save') return scopeSaveResultSchema.parse(value);
  if (method === 'scope.diff') return z.object({ changes: scopeChangesSchema }).strict().parse(value);
  if (method === 'audit.start' || method === 'audit.get' || method === 'audit.cancel') return auditSnapshotSchema.parse(value);
  if (method === 'audit.events') return auditEventsSchema.parse(value);
  if (method === 'audit.result') return auditResultSchema.parse(value);
  if (method === 'audit.list') return z.object({ audits: z.array(auditSummarySchema).max(100) }).strict().parse(value);
  if (method === 'campaign.get') return campaignGetResultSchema.parse(value);
  if (method === 'audit.log') return auditLogPageSchema.parse(value);
  if (method === 'queue.list') return queueListSchema.parse(value);
  if (method === 'settings.setApiKey') return apiKeySetResultSchema.parse(value);
  if (method === 'settings.clearApiKey') return apiKeyClearResultSchema.parse(value);
  if (method === 'settings.claudeSignIn') return claudeSignInResultSchema.parse(value);
  if (method === 'autonomy.init') return autonomyInitResultSchema.parse(value);
  if (method === 'autonomy.run' || method === 'autonomy.resume' || method === 'autonomy.get' || method === 'autonomy.cancel') return autonomyRunSnapshotSchema.parse(value);
  if (method === 'autonomy.events') return autonomyEventsSchema.parse(value);
  if (method === 'autonomy.log') return auditLogPageSchema.parse(value);
  if (method === 'autonomy.list') return autonomyListResultSchema.parse(value);
  if (method === 'autonomy.status') return autonomyStatusResultSchema.parse(value);
  if (method === 'autonomy.records') return autonomyRecordsResultSchema.parse(value);
  if (method === 'autonomy.feedback') return autonomyFeedbackResultSchema.parse(value);
  if (!value || typeof value !== 'object') throw new Error('Mentat returned an invalid result.');
  return value;
}

// "Needs you": every moment where a person is the next actor, across all loops. Duke's server derives it from recorded state and decides nothing.
export type NeedKind = 'agent-question' | 'accept-change' | 'checks-failed' | 'task-interrupted' | 'approve-rules' | 'approve-scope' | 'review-results' | 'audit-stopped' | 'autonomy-blocked' | 'blind-test-stopped' | 'decision-unconfirmed' | 'setup';
// Where a project's audit stands. 'running' covers a queued or active audit.
export type AuditStep = 'copy' | 'rules' | 'trial-run' | 'approve' | 'run' | 'running' | 'results' | 'done';
// The Audit page's steps, as the `step` query parameter names them.
export type AuditPage = 'copy' | 'rules' | 'run' | 'results';
// `view` is the project view that handles the item (omitted for setup, which opens Settings). `step` is the Audit page step for audit items. `action` is the button label.
export interface NeedItem { id: string; kind: NeedKind; projectId?: string; taskId?: string; title: string; detail: string; action: string; view?: string; step?: AuditPage }
// `items` are ordered most consequential first. `audit` is keyed by project ID; a project whose audit state could not be read is absent.
// `unavailable` lists the project IDs where any read failed or timed out, so their state is unknown rather than clear.
export interface NeedsList { items: NeedItem[]; audit: Record<string, AuditStep>; unavailable: string[] }
// The one acceptance gate: the task view and the server's needs both use it, so they name the same tasks.
export function evidenceFreshness(task: Task): Task['assurance']['freshness'] {
  const { freshness, revision } = task.assurance;
  if (freshness !== 'current') return freshness;
  if (!revision || !task.candidateRevision) return 'unknown';
  return revision === task.candidateRevision ? 'current' : 'historical';
}
export function canReviewAcceptance(task: Task) {
  const evidence = task.assurance;
  return (task.status === 'review' || task.status === 'accepted')
    && Boolean(task.candidateRevision && evidence.runId)
    && evidence.status === 'pass'
    && evidenceFreshness(task) === 'current'
    && evidence.eligible
    && !evidence.accepted
    && (!evidence.review || evidence.review.status === 'pending');
}
