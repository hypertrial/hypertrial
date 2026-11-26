import { z } from 'zod';
export const API_VERSION = 1;
export type TaskStatus = 'queued' | 'starting' | 'running' | 'waiting' | 'capturing' | 'verifying' | 'review' | 'interrupted' | 'failed' | 'canceled' | 'accepted';
export type AssuranceStatus = 'unconfigured' | 'pending' | 'running' | 'pass' | 'fail' | 'incomplete';
export interface Claim { id: string; statement: string; assumptions: string[]; formal?: string; status?: string; checks?: { id: string; kind: string; status: string; detail: string }[] }
export type ContractCheckKind = 'behavior' | 'z3' | 'lean' | 'lean-comparator';
export interface ContractClaim extends Claim { title?: string; expectedOutcome?: string; plannedChecks?: ContractCheckKind[]; plannedSignals?: { id: string; kind: ContractCheckKind }[] }
export interface ContractSummary { status: 'unconfigured' | 'needs-approval' | 'approved' | 'error'; digest?: string; claims: ContractClaim[]; runner: 'docker' | 'host'; detail?: string; approvedSource?: string; files?: string[] }
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string; contract: ContractSummary; demo?: boolean }
export interface Assurance { status: AssuranceStatus; runId?: string; revision?: string; base?: string; contractDigest?: string; qualification?: string; eligible: boolean; accepted: boolean; freshness: 'current' | 'historical' | 'unknown'; claims: Claim[]; detail?: string; method?: string; omissions?: string[]; acceptanceSource?: string; reviewDecision?: { status: 'pending' | 'defer' | 'reject'; receipt?: ReviewReceipt } }
export interface Task { id: string; projectId: string; title: string; goal: string; model: string; effort: string; status: TaskStatus; createdAt: string; updatedAt: string; baseRevision: string; candidateRevision?: string; worktreePath?: string; branch?: string; threadId?: string; turnId?: string; error?: string; assurance: Assurance; tokens?: number; archived?: boolean; workspaceRemoved?: boolean }
export interface Message { id: string; role: 'user' | 'assistant' | 'tool' | 'system'; text: string; createdAt: string; toolName?: string }
export interface ApprovalRequest { id: string; taskId: string; title: string; detail: string; status: 'pending' | 'approved' | 'declined' | 'expired'; kind: 'command' | 'file' | 'question'; canApprove?: boolean; options?: { id: string; label: string }[]; questions?: { id: string; question: string; options?: { id: string; label: string }[] }[] }
export interface ControlTarget { identity: string; status: TaskStatus; threadId?: string; turnId?: string; operationId?: string }
export interface ControlReceipt { requestId: string; taskId: string; actor: 'local-operator'; source: 'cockpit'; requestedAt: string; target: ControlTarget; outcome: 'requested' | 'confirmed' | 'unknown'; detail: string }
export interface TaskRunHistory { runId: string; revision: string; base: string; contractDigest?: string; status: AssuranceStatus; observedAt: string; accepted: boolean; acceptanceSource?: string; reviewDecision?: { status: 'pending' | 'defer' | 'reject'; receipt?: ReviewReceipt } }
export interface ReviewDecisionAttempt { requestId: string; runId: string; revision: string; action: 'reject' | 'defer' | 'resume'; reason: string; outcome: 'unknown' | 'confirmed'; evaluation: ReviewReceipt['evaluation']; receipt?: ReviewReceipt }
export interface TaskDetail { task: Task; messages: Message[]; diff: string; requests: ApprovalRequest[]; controlTarget?: ControlTarget; controlReceipts?: ControlReceipt[]; runHistory?: TaskRunHistory[]; reviewDecisionAttempts?: ReviewDecisionAttempt[] }
export interface ReadinessCheck { id: string; label: string; status: 'ready' | 'missing' | 'error' | 'unknown'; detail: string }
export interface Model { id: string; name: string; efforts: string[]; defaultEffort: string }
export interface Settings { theme: 'system' | 'dark' | 'light'; model: string; effort: string; concurrency: number; runner: 'docker' | 'host' }
export interface AttentionItem { id: string; taskId?: string; projectId: string; title: string; detail: string; kind: 'permission' | 'violation' | 'incomplete' | 'interrupted' | 'unconfigured' | 'review'; severity: 'high' | 'medium' | 'low'; createdAt: string }
export type MentatResource = 'jobs' | 'findings' | 'evidence';
export type MentatSession = { status:'not-configured' | 'unavailable'; detail:string } | { status:'available'; snapshotId:string; serverId:string; storeId:string; sessionId:string|null; observedAt:number; revision:string|null; base:string|null; lifecycle:string; controller:string; freshness:string; counts:Record<MentatResource,number>; expiresAt:number };
export interface MentatSessionPage { snapshotId:string; resource:MentatResource; offset:number; total:number; nextOffset:number|null; omissions?:number|null; items:{id:string; status?:string; freshness?:string; summary?:string; role?:string; loop?:string; severity?:string; method?:string; reason?:string; unavailableFields:string[]}[] }
export interface RequirementCitation { path: string; revision: string; source: string }
export interface Requirement { id: string; area: string; statement: string; origin: string; specPath: string; citations: RequirementCitation[]; status: string; claims: { id: string; statement: string; active: boolean; gap?: string }[] }
export interface ProjectRequirements { projectId: string; base: string; status: 'available' | 'missing' | 'invalid' | 'unavailable'; requirements: Requirement[]; unmatchedClaims: { id: string; statement: string; reason: string }[] }
export interface TaskEvidence { taskId: string; runId?: string; revision?: string; status: 'available' | 'unavailable' | 'invalid'; assurance?: Assurance; record?: { recordedAt?: string; status: string; behaviorSkipped?: boolean; runner?: string; artifactNames: string[]; toolVersions: { name: string; version: string }[]; omissions: string[] } }
export interface Snapshot { observation?: { generation: string; observedAt: string }; version: 1; projects: Project[]; tasks: Task[]; attention: AttentionItem[]; readiness: ReadinessCheck[]; models: Model[]; settings: Settings; mode: 'live' | 'fixture'; revision: number; mentatSessionMonitoring?:true }
export interface DecisionReview { token: string; kind: 'approval' | 'acceptance' | 'reviewDecision'; runId?: string; action?: 'reject' | 'defer' | 'resume'; reason?: string; scope: { repo: string; base: string; revision?: string; digest: string; runner: string }; detail: string; expiresAt: string; files?: string[]; artifacts?: { path: string; content: string; truncated?: boolean }[]; presentation?: (ContractClaim & { id: string })[] }
export const createProjectSchema = z.object({ path: z.string().trim().min(1).max(4096) });
export const createTaskSchema = z.object({ projectId: z.string().min(1), title: z.string().trim().min(1).max(160), goal: z.string().trim().min(1).max(24000), model: z.string().max(200).optional(), effort: z.string().max(40).optional() });
export const messageSchema = z.object({ text: z.string().trim().min(1).max(24000) });
export const settingsSchema = z.object({ theme: z.enum(['system','dark','light']).optional(), model: z.string().max(200).optional(), effort: z.string().max(40).optional(), concurrency: z.number().int().min(1).max(4).optional(), runner: z.enum(['docker','host']).optional() });
export const interruptSchema = z.object({ requestId: z.string().regex(/^[A-Za-z0-9_-]{1,128}$/).optional(), expectedIdentity: z.string().min(1).max(1024).optional(), expectedStatus: z.enum(['queued','starting','running','waiting','capturing','verifying','review','interrupted','failed','canceled','accepted']).optional(), expectedThreadId: z.string().max(256).optional(), expectedTurnId: z.string().max(256).optional(), expectedOperationId: z.string().max(256).optional() }).strict();
export const decisionSchema = z.object({ token: z.string().min(16).max(256) });
export const verificationSchema = z.object({ hostConsent: z.boolean().optional(), revision: z.string().regex(/^[a-f0-9]{40,64}$/).optional() });
export const requestDecisionSchema = z.object({ decision: z.enum(['approved','declined']), answers: z.record(z.string(), z.string()).optional() });

const reviewActionSchema = z.enum(['reject', 'defer', 'resume']);
const reviewRequestIdSchema = z.string().regex(/^[A-Za-z0-9_-]{1,128}$/);
const revisionSchema = z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
const reviewScopeSchema = z.object({ repo: z.string().min(1), base: revisionSchema, runner: z.enum(['docker', 'host']), contract_digest: z.string().regex(/^[a-f0-9]{64}$/) }).strict();
const reviewEvaluationSchema = z.object({ runId: z.string().regex(/^[a-f0-9]{32}$/), manifest: z.string().regex(/^[a-f0-9]{64}$/), revision: revisionSchema, scope: reviewScopeSchema, approval: reviewScopeSchema.extend({ approved_at: z.string().min(1), decision_source: z.unknown().optional() }).passthrough() }).strict().refine(e => Object.entries(e.scope).every(([key, value]) => e.approval[key as keyof typeof e.scope] === value));
const reviewReasonSchema = z.string().max(2000).refine(value => !value.includes('\0'));
const reviewReceiptSchema = z.object({ requestId: reviewRequestIdSchema, action: reviewActionSchema, reason: reviewReasonSchema, actor: z.literal('cockpit_local_operator'), evaluation: reviewEvaluationSchema, committedAt: z.string().datetime({ offset: true }) }).strict().refine(value => value.action === 'resume' || !!value.reason.trim());
const reviewSummarySchema = z.object({ status: z.enum(['pending', 'defer', 'reject']), receipt: reviewReceiptSchema.optional() }).strict().refine(value => value.receipt ? value.status === (value.receipt.action === 'resume' ? 'pending' : value.receipt.action) : value.status === 'pending');
export type ReviewReceipt = z.infer<typeof reviewReceiptSchema>;
export const reviewDecisionInputSchema = z.object({ action: reviewActionSchema, reason: reviewReasonSchema.optional() }).strict().refine(value => value.action === 'resume' || !!value.reason?.trim(), { message: 'A reason is required.' });

const bridgeClaimSchema = z.object({ id: z.string(), statement: z.string(), assumptions: z.array(z.string()), checks: z.array(z.object({ id: z.string(), kind: z.string(), status: z.string(), detail: z.string() })).optional() }).passthrough();
const assuranceSchema = z.object({ status: z.enum(['unconfigured','pending','running','pass','fail','incomplete']), eligible: z.boolean(), accepted: z.boolean(), freshness: z.enum(['current','historical','unknown']), claims: z.array(bridgeClaimSchema), runId: z.string().optional(), revision: z.string().optional(), reviewDecision: reviewSummarySchema.optional() }).passthrough();
export function validateBridgeResult(method: string, value: unknown): any {
  if (method === 'initialize') return z.object({version:z.literal(1),capabilities:z.array(z.string()),instanceId:z.string()}).parse(value);
  if (method === 'project.inspect') return z.object({status:z.enum(['unconfigured','needs-approval','approved','error']),runner:z.enum(['docker','host']),claims:z.array(bridgeClaimSchema)}).passthrough().parse(value);
  if (method === 'runs.get') return z.object({assurance:assuranceSchema,record:z.record(z.string(),z.unknown())}).parse(value);
  if (method === 'reviewDecision.prepare') return z.union([
    z.object({receipt: reviewReceiptSchema}).strict(),
    z.object({token:z.string().min(16).max(256),kind:z.literal('reviewDecision'),scope:reviewScopeSchema,evaluation:reviewEvaluationSchema,action:reviewActionSchema,reason:reviewReasonSchema,requestId:reviewRequestIdSchema,expiresAt:z.string().datetime({offset:true})}).strict().refine(value => Object.entries(value.scope).every(([key, item]) => value.evaluation.scope[key as keyof typeof value.scope] === item) && (value.action === 'resume' || !!value.reason.trim()))
  ]).parse(value);
  if (method === 'reviewDecision.commit' || method === 'reviewDecision.get') return z.object({receipt:reviewReceiptSchema}).strict().parse(value);
  if (method.endsWith('.prepare')) return z.object({token:z.string().min(16),kind:z.enum(['approval','acceptance']),scope:z.object({repo:z.string(),base:z.string(),revision:z.string().optional(),digest:z.string(),runner:z.enum(['docker','host'])}),detail:z.string(),expiresAt:z.string(),files:z.array(z.string()).optional(),artifacts:z.array(z.object({path:z.string(),content:z.string(),truncated:z.boolean().optional()})).optional()}).parse(value);
  if (method === 'operation.get' || method === 'verification.cancel') return z.object({operationId:z.string(),status:z.enum(['running','completed','failed','incomplete','cancel_requested','interrupted','canceled']),runId:z.string().optional(),assurance:assuranceSchema.optional(),error:z.string().optional()}).passthrough().parse(value);
  if (method === 'verification.start') return z.object({operationId:z.string()}).parse(value);
  if (method === 'approval.commit') return z.object({approved:z.literal(true),source:z.string()}).parse(value);
  if (method === 'acceptance.commit') return z.object({accepted:z.literal(true),source:z.string(),assurance:assuranceSchema}).parse(value);
  if (method === 'evidence.export') return z.object({path:z.string(),runId:z.string()}).parse(value);
  if (!value || typeof value !== 'object') throw new Error('Mentat returned an invalid result.');
  return value;
}
