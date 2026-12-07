import { z } from 'zod';
export const API_VERSION = 1;
export type TaskStatus = 'queued' | 'starting' | 'running' | 'waiting' | 'capturing' | 'verifying' | 'review' | 'interrupted' | 'failed' | 'canceled' | 'accepted';
export type AssuranceStatus = 'unconfigured' | 'pending' | 'running' | 'pass' | 'fail' | 'incomplete';
export interface Claim { id: string; statement: string; assumptions: string[]; formal?: string; status?: string; checks?: { id: string; kind: string; status: string; detail: string }[] }
export type ContractCheckKind = 'behavior' | 'z3' | 'lean' | 'lean-comparator';
export interface ContractClaim extends Claim { title?: string; expectedOutcome?: string; plannedChecks?: ContractCheckKind[]; plannedSignals?: { id: string; kind: ContractCheckKind }[] }
export interface ContractSummary { status: 'unconfigured' | 'needs-approval' | 'approved' | 'error'; digest?: string; claims: ContractClaim[]; detail?: string; approvedSource?: string; files?: string[] }
export interface ProjectReadiness { status: 'ready' | 'blocked' | 'unknown'; base: string; digest?: string; detail: string }
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string; contract: ContractSummary; demo?: boolean; unknownDecision?: { requestId: string } }
export interface Assurance { status: AssuranceStatus; runId?: string; revision?: string; base?: string; contractDigest?: string; qualification?: string; eligible: boolean; accepted: boolean; freshness: 'current' | 'historical' | 'unknown'; claims: Claim[]; detail?: string; method?: string; omissions?: string[]; acceptance?: DecisionEntry; review?: { status: 'pending' | 'defer' | 'reject'; entry?: DecisionEntry } }
export interface Task { id: string; projectId: string; title: string; goal: string; model: string; effort: string; status: TaskStatus; createdAt: string; updatedAt: string; baseRevision: string; candidateRevision?: string; baselineScope?: BaselineScope; worktreePath?: string; branch?: string; threadId?: string; turnId?: string; error?: string; assurance: Assurance; tokens?: number; archived?: boolean; workspaceRemoved?: boolean }
export interface Message { id: string; role: 'user' | 'assistant' | 'tool' | 'system'; text: string; createdAt: string; toolName?: string }
export interface ApprovalRequest { id: string; taskId: string; title: string; detail: string; status: 'pending' | 'approved' | 'declined' | 'expired'; kind: 'command' | 'file' | 'question'; canApprove?: boolean; options?: { id: string; label: string }[]; questions?: { id: string; question: string; options?: { id: string; label: string }[] }[] }
export interface ControlTarget { identity: string; status: TaskStatus; threadId?: string; turnId?: string; operationId?: string }
export interface ControlReceipt { requestId: string; taskId: string; actor: 'local-operator'; source: 'cockpit'; requestedAt: string; target: ControlTarget; outcome: 'requested' | 'confirmed' | 'unknown'; detail: string }
export interface TaskRunHistory { runId: string; revision: string; base: string; contractDigest?: string; status: AssuranceStatus; observedAt: string; accepted: boolean; acceptance?: DecisionEntry }
export type DecisionKind = 'contract.approval' | 'acceptance' | 'review';
export type DecisionChoice = 'approve' | 'accept' | 'reject' | 'defer' | 'resume';
export interface DecisionScope { repo: string; base: string; contract_digest: string }
export interface DecisionEvaluation { runId: string; manifest: string; revision: string; scope: DecisionScope; approval: DecisionScope & { approved_at: string; decision_source?: unknown } }
export type DecisionSubject = DecisionScope | DecisionEvaluation;
export interface DecisionEntry { seq: number; prev: string; digest: string; at: string; kind: DecisionKind; subject: DecisionSubject; subjectDigest: string; choice: DecisionChoice; reason?: string; requestId: string; actor: 'cli_tty' | 'cockpit_local_operator' }
export interface DecisionReview { token: string; kind: DecisionKind; subject: DecisionSubject; subjectDigest: string; choice: DecisionChoice; detail: string; artifacts?: { path: string; content: string; truncated?: boolean }[]; files?: string[]; expiresAt: string }
export type PreparedDecision = DecisionReview & { requestId: string; reason?: string; presentation?: (ContractClaim & { id: string })[] };
/** Cockpit's durable record of one decision request. Only `confirmed` carries a journal entry. */
export interface DecisionAttempt { requestId: string; kind: DecisionKind; target: string; subject: DecisionSubject; subjectDigest: string; choice: DecisionChoice; reason?: string; expiresAt: string; outcome: 'prepared' | 'unknown' | 'refused' | 'confirmed'; entry?: DecisionEntry }
export interface TaskLogPage { messages: Message[]; nextBefore: string | null }
export interface TaskChanges { diff: string; revision?: string }
export interface TaskDetail { task: Task; messages: Message[]; diff: string; requests: ApprovalRequest[]; controlTarget?: ControlTarget; controlReceipts?: ControlReceipt[]; runHistory?: TaskRunHistory[]; decisionAttempts?: DecisionAttempt[] }
// Mentat names the next Setup action; Cockpit keys guidance on it, never on message text.
export type NextAction = 'install_colima' | 'start_runner' | 'recreate_runner' | 'build_image' | 'install_codex' | 'sign_in_codex' | 'none';
export interface ReadinessCheck { id: string; label: string; status: 'ready' | 'missing' | 'error' | 'unknown'; detail: string; next?: NextAction }
export interface Model { id: string; name: string; efforts: string[]; defaultEffort: string }
export interface Settings { theme: 'system' | 'dark' | 'light'; model: string; effort: string; concurrency: number }
export interface RunnerStatus { state: 'missing' | 'stopped' | 'running' | 'drift' | 'error'; mounts: 'unshared' | 'mounted' | 'unknown'; resources?: { cpu: number; memory: number; disk: number }; versions: Record<string, string | null>; detail: string; next: NextAction }
// operations lists runner and image operations still in progress, so a reloaded page can attach to them.
export interface SystemStatus { mentat: { version: string; packageDigest: string; codex: string }; codex: { required: string; found: string | null; login: boolean; ready: boolean; detail: string; next: NextAction }; runner: RunnerStatus; operations?: { runner?: string; image?: { operationId: string; repo: string } } }
export interface ImageBuildResult { imageId: string; dockerfileSha256: string; revision: string; logTail: string }
// Runner and image operations report progress through operation.get; `result` is method-specific.
export interface OperationReceipt { operationId: string; kind?: string; status: 'running' | 'completed' | 'failed' | 'incomplete' | 'cancel_requested' | 'interrupted' | 'canceled'; runId?: string; assurance?: Assurance; result?: unknown; error?: string }
export interface AttentionItem { id: string; taskId?: string; projectId: string; title: string; detail: string; kind: 'permission' | 'violation' | 'incomplete' | 'interrupted' | 'unconfigured' | 'review'; severity: 'high' | 'medium' | 'low'; createdAt: string }
export type MentatResource = 'jobs' | 'findings' | 'evidence';
export type MentatSession = { status:'not-configured' | 'unavailable'; detail:string } | { status:'available'; snapshotId:string; serverId:string; storeId:string; sessionId:string|null; observedAt:number; revision:string|null; base:string|null; lifecycle:string; controller:string; freshness:string; counts:Record<MentatResource,number>; expiresAt:number };
export interface MentatSessionPage { snapshotId:string; resource:MentatResource; offset:number; total:number; nextOffset:number|null; omissions?:number|null; items:{id:string; status?:string; freshness?:string; summary?:string; role?:string; loop?:string; severity?:string; method?:string; reason?:string; unavailableFields:string[]}[] }
export interface RequirementCitation { path: string; revision: string; source: string }
export interface Requirement { id: string; area: string; statement: string; origin: string; specPath: string; citations: RequirementCitation[]; status: string; claims: { id: string; statement: string; active: boolean; gap?: string }[] }
export interface ProjectRequirements { projectId: string; base: string; status: 'available' | 'missing' | 'invalid' | 'unavailable'; requirements: Requirement[]; unmatchedClaims: { id: string; statement: string; reason: string }[] }
export interface TaskEvidence { taskId: string; runId?: string; revision?: string; status: 'available' | 'unavailable' | 'invalid'; assurance?: Assurance; record?: { recordedAt?: string; status: string; behaviorSkipped?: boolean; runner?: string; artifactNames: string[]; toolVersions: { name: string; version: string }[]; omissions: string[] } }
export interface EvidenceRunRef { runId: string; base: string; revision: string; runner: string; contractDigest: string }
export interface EvidenceProjection { run: EvidenceRunRef & { manifestDigest: string; status: string; qualificationStatus?: string }; claims: { id: string; statement: string; assumptions: string[]; locations?: {commit:string;blob:string;path:string;start_line:number;end_line:number}[]; assurance?: {implementation_checks?:{check_id:string;case_ids?:string[]}[];witness_checks?:{check_id:string;case_ids?:string[]}[];bounds?:{id:string;statement:string;kind:string;assumption?:string;checks?:{check_id:string;case_ids?:string[]}[]}[];exclusions?:{scenario:string;reason:string;effect:string;affected_claims:string[]}[];deviations?:{citation:{commit:string;blob:string;path:string;start_line:number;end_line:number};rationale:string;effect:string}[]}; checks: {id:string;method:string;status:string;engine?:string;artifacts:Record<string,{name:string;sha256:string}>;artifactOmissions:string[];logOmissions:string[];outcome?:string;qualified?:boolean;requiredCases?:string[];caseResults?:Record<string,string>}[] }[]; environment: {runner:string;tools:Record<string,string>;platform?:string;image?:string;image_id?:string}; omissions:string[] }
export interface ScopedComparison { mode: string; status: string; before: EvidenceProjection['run']; after: EvidenceProjection['run']; scopeDifferences:string[]; environmentChanged:boolean; inputChanges?:Record<string,string>; claims: {id:string;definition?:string;checks?:{id:string;kind?:string;before?:{status:string};after?:{status:string}}[];before?:{checks:{id:string;kind:string;status:string}[]}|null;after?:{checks:{id:string;kind:string;status:string}[]}|null}[]; omissions:string[] }
export interface Snapshot { observation?: { generation: string; observedAt: string }; version: 1; projects: Project[]; tasks: Task[]; attention: AttentionItem[]; readiness: ReadinessCheck[]; models: Model[]; settings: Settings; mode: 'live' | 'fixture'; revision: number; mentatSessionMonitoring?:true }
export const baselineScopeSchema = z.object({ base: z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/), digest: z.string().regex(/^[a-f0-9]{64}$/) }).strict();
export type BaselineScope = z.infer<typeof baselineScopeSchema>;
export const createProjectSchema = z.object({ path: z.string().trim().min(1).max(4096) });
export const createTaskSchema = z.object({ projectId: z.string().min(1), title: z.string().trim().min(1).max(160), goal: z.string().trim().min(1).max(24000), model: z.string().max(200).optional(), effort: z.string().max(40).optional() });
export const messageSchema = z.object({ text: z.string().trim().min(1).max(24000) });
export const settingsSchema = z.object({ theme: z.enum(['system','dark','light']).optional(), model: z.string().max(200).optional(), effort: z.string().max(40).optional(), concurrency: z.number().int().min(1).max(4).optional() }).strict();
export const interruptSchema = z.object({ requestId: z.string().regex(/^[A-Za-z0-9_-]{1,128}$/).optional(), expectedIdentity: z.string().min(1).max(1024).optional(), expectedStatus: z.enum(['queued','starting','running','waiting','capturing','verifying','review','interrupted','failed','canceled','accepted']).optional(), expectedThreadId: z.string().max(256).optional(), expectedTurnId: z.string().max(256).optional(), expectedOperationId: z.string().max(256).optional() }).strict();
export const decisionSchema = z.object({ token: z.string().min(16).max(256) });
export const runnerStartSchema = z.object({ recreate: z.boolean().optional() }).strict();
export const requestDecisionSchema = z.object({ decision: z.enum(['approved','declined']), answers: z.record(z.string(), z.string()).optional() });

const reviewRequestIdSchema = z.string().regex(/^[A-Za-z0-9_-]{1,128}$/);
const revisionSchema = z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
const sha256Schema = z.string().regex(/^[a-f0-9]{64}$/);
const reviewScopeSchema = z.object({ repo: z.string().min(1), base: revisionSchema, contract_digest: sha256Schema }).strict();
const reviewEvaluationSchema = z.object({ runId: z.string().regex(/^[a-f0-9]{32}$/), manifest: sha256Schema, revision: revisionSchema, scope: reviewScopeSchema, approval: reviewScopeSchema.extend({ approved_at: z.string().min(1), decision_source: z.unknown().optional() }).passthrough() }).strict().refine(e => Object.entries(e.scope).every(([key, value]) => e.approval[key as keyof typeof e.scope] === value));
const reviewReasonSchema = z.string().max(2000).refine(value => !value.includes('\0'));
// Approval subjects are the approval payload; a later journal write may add approved_at and decision_source.
const approvalSubjectSchema = z.object({ repo: z.string().min(1), base: revisionSchema, contract_digest: sha256Schema }).passthrough();
const decisionSubjectSchema = z.union([approvalSubjectSchema, reviewEvaluationSchema]);
const decisionKindSchema = z.enum(['contract.approval', 'acceptance', 'review']);
const decisionChoiceSchema = z.enum(['approve', 'accept', 'reject', 'defer', 'resume']);
// A subject with runId is a candidate evaluation; kind and choice must agree with that shape.
const decisionShape = (kind: string, choice: string, subject: object) => 'runId' in subject
  ? kind === 'acceptance' ? choice === 'accept' : kind === 'review' && ['reject', 'defer', 'resume'].includes(choice)
  : kind === 'contract.approval' && choice === 'approve';
const decisionEntrySchema = z.object({ seq: z.number().int().min(1), prev: sha256Schema, digest: sha256Schema, at: z.string().datetime({ offset: true }), kind: decisionKindSchema, subject: decisionSubjectSchema, subjectDigest: sha256Schema, choice: decisionChoiceSchema, reason: reviewReasonSchema.optional(), requestId: reviewRequestIdSchema, actor: z.enum(['cli_tty', 'cockpit_local_operator']) }).strict()
  .refine(e => decisionShape(e.kind, e.choice, e.subject) && (e.kind !== 'review' || e.choice === 'resume' || !!e.reason?.trim()), { message: 'Decision entry is inconsistent.' });
const decisionReviewSchema = z.object({ token: z.string().min(16).max(256), kind: decisionKindSchema, subject: decisionSubjectSchema, subjectDigest: sha256Schema, choice: decisionChoiceSchema, detail: z.string(), artifacts: z.array(z.object({ path: z.string(), content: z.string(), truncated: z.boolean().optional() })).optional(), files: z.array(z.string()).optional(), expiresAt: z.string().datetime({ offset: true }) }).strict()
  .refine(v => decisionShape(v.kind, v.choice, v.subject), { message: 'Decision review is inconsistent.' });
const reviewStatusByChoice: Record<string, string> = { reject: 'reject', defer: 'defer', resume: 'pending' };
const reviewSummarySchema = z.object({ status: z.enum(['pending', 'defer', 'reject']), entry: decisionEntrySchema.optional() }).strict().refine(value => value.entry ? value.entry.kind === 'review' && reviewStatusByChoice[value.entry.choice] === value.status : value.status === 'pending');
export type DecisionPrepareInput = z.infer<typeof decisionPrepareSchema>;
export const decisionPrepareSchema = z.union([
  z.object({ kind: z.literal('contract.approval'), projectId: z.string().min(1) }).strict(),
  z.object({ kind: z.literal('acceptance'), taskId: z.string().min(1) }).strict(),
  z.object({ kind: z.literal('review'), taskId: z.string().min(1), action: z.enum(['reject', 'defer', 'resume']), reason: reviewReasonSchema.optional() }).strict()
    .refine(value => value.action === 'resume' || !!value.reason?.trim(), { message: 'A reason is required.' }),
]);
export const decisionCommitSchema = z.object({ requestId: reviewRequestIdSchema, token: z.string().min(16).max(256) }).strict();
export const decisionReconcileSchema = z.object({ requestId: reviewRequestIdSchema }).strict();
export const mentatPinSchema = z.object({ version: z.string().min(1).max(64), packageDigest: sha256Schema, codex: z.string().regex(/^\d+\.\d+\.\d+$/) }).strict();
export type MentatPin = z.infer<typeof mentatPinSchema>;
const bridgeClaimSchema = z.object({ id: z.string(), statement: z.string(), assumptions: z.array(z.string()), checks: z.array(z.object({ id: z.string(), kind: z.string(), status: z.string(), detail: z.string() })).optional() }).passthrough();
const assuranceSchema = z.object({ status: z.enum(['unconfigured','pending','running','pass','fail','incomplete']), eligible: z.boolean(), accepted: z.boolean(), freshness: z.enum(['current','historical','unknown']), claims: z.array(bridgeClaimSchema), runId: z.string().optional(), revision: z.string().optional(), review: reviewSummarySchema.optional(), acceptance: decisionEntrySchema.optional() }).passthrough();
const projectedRun = z.object({runId:z.string(),base:z.string(),revision:z.string(),runner:z.string(),contractDigest:z.string(),manifestDigest:z.string(),status:z.string(),qualificationStatus:z.string().optional()});
const citation = z.object({commit:z.string(),blob:z.string(),path:z.string(),start_line:z.number(),end_line:z.number()});
const evidenceRef = z.object({check_id:z.string(),case_ids:z.array(z.string()).optional()});
const projectedAssurance = z.object({implementation_checks:z.array(evidenceRef).optional(),witness_checks:z.array(evidenceRef).optional(),bounds:z.array(z.object({id:z.string(),statement:z.string(),kind:z.string(),checks:z.array(evidenceRef).optional(),assumption:z.string().optional()})).optional(),exclusions:z.array(z.object({scenario:z.string(),reason:z.string(),effect:z.string(),affected_claims:z.array(z.string())})).optional(),deviations:z.array(z.object({citation,rationale:z.string(),effect:z.string()})).optional()});
const projectedCheck = z.object({id:z.string(),method:z.string(),status:z.string(),engine:z.string().optional(),artifacts:z.record(z.string(),z.object({name:z.string(),sha256:z.string()})),artifactOmissions:z.array(z.string()),logOmissions:z.array(z.string()),outcome:z.string().optional(),qualified:z.boolean().optional(),requiredCases:z.array(z.string()).optional(),caseResults:z.record(z.string(),z.string()).optional()});
const comparedCheck = z.object({id:z.string(),kind:z.string().optional(),before:z.object({status:z.string()}).optional(),after:z.object({status:z.string()}).optional()});
const comparedSide = z.object({checks:z.array(z.object({id:z.string(),kind:z.string(),status:z.string()}))}).nullable().optional();
const codexVersionSchema = z.string().regex(/^\d+\.\d+\.\d+$/);
const nextActionSchema = z.enum(['install_colima','start_runner','recreate_runner','build_image','install_codex','sign_in_codex','none']);
const runnerStatusSchema = z.object({next:nextActionSchema,state:z.enum(['missing','stopped','running','drift','error']),mounts:z.enum(['unshared','mounted','unknown']),resources:z.object({cpu:z.number().int(),memory:z.number().int(),disk:z.number().int()}).optional(),versions:z.record(z.string(),z.string().nullable()),detail:z.string()});
// Image builds are checked as they arrive, so the Setup view only renders a complete receipt.
export const imageBuildResultSchema = z.object({imageId:z.string().regex(/^sha256:[a-f0-9]{64}$/),dockerfileSha256:sha256Schema,revision:revisionSchema,logTail:z.string().max(65536)});
export function validateBridgeResult(method: string, value: unknown): any {
  if (method === 'evidence.inspect') return z.object({run:projectedRun,claims:z.array(z.object({id:z.string(),statement:z.string(),assumptions:z.array(z.string()),locations:z.array(citation).optional(),assurance:projectedAssurance.optional(),checks:z.array(projectedCheck)})),environment:z.object({runner:z.string(),tools:z.record(z.string(),z.string()),platform:z.string().optional(),image:z.string().optional(),image_id:z.string().optional()}),omissions:z.array(z.string())}).parse(value);
  if (method === 'evidence.compareScoped') return z.object({mode:z.string(),status:z.string(),before:projectedRun,after:projectedRun,scopeDifferences:z.array(z.string()),environmentChanged:z.boolean(),inputChanges:z.record(z.string(),z.string()).optional(),claims:z.array(z.object({id:z.string(),definition:z.string().optional(),checks:z.array(comparedCheck).optional(),before:comparedSide,after:comparedSide})),omissions:z.array(z.string())}).parse(value);
  if (method === 'initialize') return z.object({protocol:z.literal(2),instanceId:z.string().regex(/\S/),mentat:z.object({version:z.string().min(1),packageDigest:sha256Schema,codex:codexVersionSchema})}).parse(value);
  if (method === 'system.status') return z.object({mentat:z.object({version:z.string().min(1),packageDigest:sha256Schema,codex:codexVersionSchema}).passthrough(),codex:z.object({required:codexVersionSchema,found:z.string().nullable(),login:z.boolean(),ready:z.boolean(),detail:z.string(),next:nextActionSchema}),runner:runnerStatusSchema,operations:z.object({runner:z.string().optional(),image:z.object({operationId:z.string(),repo:z.string()}).optional()}).optional()}).parse(value);
  if (method === 'runner.stop') return runnerStatusSchema.parse(value);
  if (method === 'runner.start' || method === 'runner.image.build') return z.object({operationId:z.string().min(1)}).parse(value);
  if (method === 'project.inspect') return z.object({status:z.enum(['unconfigured','needs-approval','approved','error']),claims:z.array(bridgeClaimSchema)}).passthrough().parse(value);
  if (method === 'runs.get') return z.object({assurance:assuranceSchema,record:z.record(z.string(),z.unknown())}).parse(value);
  // An identical committed request returns its entry instead of a new review.
  if (method === 'decision.prepare') return z.union([decisionReviewSchema, z.object({entry:decisionEntrySchema}).strict()]).parse(value);
  if (method === 'decision.commit' || method === 'decision.get') return z.object({entry:decisionEntrySchema}).strict().parse(value);
  if (method === 'decision.list') return z.object({entries:z.array(decisionEntrySchema), truncated:z.boolean().optional()}).strict().parse(value);
  if (method === 'operation.get' || method === 'verification.cancel') return z.object({operationId:z.string(),kind:z.string().optional(),status:z.enum(['running','completed','failed','incomplete','cancel_requested','interrupted','canceled']),runId:z.string().optional(),assurance:assuranceSchema.optional(),result:z.unknown().optional(),error:z.string().optional()}).passthrough().parse(value);
  if (method === 'verification.start') return z.object({operationId:z.string()}).parse(value);
  if (method === 'evidence.export') return z.object({path:z.string(),runId:z.string()}).parse(value);
  if (!value || typeof value !== 'object') throw new Error('Mentat returned an invalid result.');
  return value;
}
