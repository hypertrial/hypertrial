import { z } from 'zod';
import { auditHoldActions } from './constants.js';

export { auditHoldActions, auditHoldSentences, defaultAuditBudget, type AuditHoldAction } from './constants.js';

// Duke's API shapes and the Hypertrial bridge results Duke reads. Bridge results are checked here as Hypertrial returns them.
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string }
export interface Settings { theme: 'system' | 'dark' | 'light' }
// Hypertrial names the next runner action; Duke keys guidance on it, never on message text.
export type NextAction = 'install_colima' | 'start_runner' | 'recreate_runner' | 'build_image' | 'build_lean_image' | 'build_z3_image' | 'none';
export interface ReadinessCheck { id: string; label: string; status: 'ready' | 'missing' | 'error' | 'unknown'; detail: string; next?: NextAction }
export interface Snapshot { projects: Project[]; readiness: ReadinessCheck[]; settings: Settings; revision: number }
export interface RunnerStatus { state: 'missing' | 'stopped' | 'running' | 'drift' | 'error'; mounts: 'unshared' | 'mounted' | 'unknown'; resources?: { cpu?: number; memory?: number; disk?: number }; versions: Record<string, string | null>; detail: string; next: NextAction }
export type ApiKeyStatus = { set: true; last4: string; error?: string } | { set: false; last4: null; error?: string };
export interface ClaudeStatus { ready: boolean; detail: string; models: { id: string; label: string }[] }
// A proof tool's version and its checker image: imageId is null until the image is built.
export interface ProofToolStatus { version: string; imageId: string | null; next: NextAction; detail?: string }
export type ProofTemplate = 'z3' | 'lean';
export interface SystemStatus { core: CorePin; runner: RunnerStatus; apiKey: ApiKeyStatus; claude: ClaudeStatus; lean: ProofToolStatus; z3: ProofToolStatus; operations?: { runner?: string; leanImage?: string; z3Image?: string; image?: { operationId: string; repo: string } } }
// Runner operations report progress through operation.get; `result` is method-specific.
export interface OperationReceipt { operationId: string; kind?: string; status: 'running' | 'completed' | 'failed' | 'incomplete' | 'cancel_requested' | 'interrupted' | 'canceled'; result?: unknown; error?: string; next?: NextAction }
export type CorePin = { version: string; packageDigest: string };

// "Needs you": every moment where a person is the next actor. The server derives it from readiness and audit states and decides nothing.
export type NeedKind = 'setup' | 'approve-cas' | 'review-report' | 'audit-held' | 'audit-interrupted';
export interface NeedItem { id: string; kind: NeedKind; title: string; detail: string; action: string; href: string; projectId?: string; auditId?: string }
export interface NeedsList { items: NeedItem[]; dismissed: NeedItem[] }
// The one server-sent event for audits: sent when a run starts, changes status or meter, and ends.
export interface AuditEvent { auditId: string; status: AuditStatus }

export const createProjectSchema = z.object({ path: z.string().trim().min(1).max(4096) });
export const renameProjectSchema = z.object({ name: z.string().trim().min(1) }).strict();
export const settingsSchema = z.object({ theme: z.enum(['system', 'dark', 'light']).optional() }).strict();
export const runnerStartSchema = z.object({ recreate: z.boolean().optional() }).strict();
export const setApiKeyParamsSchema = z.object({ key: z.string().regex(/^sk-ant-[A-Za-z0-9_-]{20,300}$/) }).strict();

const sha256Schema = z.string().regex(/^[a-f0-9]{64}$/);
export const corePinSchema = z.object({ version: z.string().min(1).max(64), packageDigest: sha256Schema }).strict();
const nextActionSchema = z.enum(['install_colima', 'start_runner', 'recreate_runner', 'build_image', 'build_lean_image', 'build_z3_image', 'none']);
const runnerStatusSchema = z.object({ next: nextActionSchema, state: z.enum(['missing', 'stopped', 'running', 'drift', 'error']), mounts: z.enum(['unshared', 'mounted', 'unknown']), resources: z.object({ cpu: z.number().int().optional(), memory: z.number().int().optional(), disk: z.number().int().optional() }).optional(), versions: z.record(z.string(), z.string().nullable()), detail: z.string() });
const apiKeyLast4Schema = z.string().regex(/^[A-Za-z0-9_-]{4}$/);
const apiKeySetResultSchema = z.object({ set: z.literal(true), last4: apiKeyLast4Schema }).strict();
const apiKeyClearResultSchema = z.object({ set: z.literal(false), last4: z.null() }).strict();
const apiKeyStatusSchema = z.union([apiKeySetResultSchema.extend({ error: z.string().min(1).optional() }), apiKeyClearResultSchema.extend({ error: z.string().min(1).optional() })]);
const claudeStatusSchema = z.object({ ready: z.boolean(), detail: z.string(), models: z.array(z.object({ id: z.string().min(1), label: z.string().min(1) }).strict()) }).strict();
const initializeSchema = z.object({ protocol: z.literal(3), instanceId: z.string().regex(/\S/), core: corePinSchema.passthrough() });
const proofToolStatusSchema = z.object({ version: z.string().min(1), imageId: z.string().min(1).nullable(), next: nextActionSchema, detail: z.string().min(1).optional() }).strict();
const systemStatusSchema = z.object({
  core: corePinSchema.passthrough(),
  runner: runnerStatusSchema,
  apiKey: apiKeyStatusSchema,
  claude: claudeStatusSchema,
  lean: proofToolStatusSchema,
  z3: proofToolStatusSchema,
  operations: z.object({
    runner: z.string().optional(),
    leanImage: z.string().optional(),
    z3Image: z.string().optional(),
    image: z.object({ operationId: z.string().min(1), repo: z.string().min(1) }).strict().optional(),
  }).strict().optional(),
}).passthrough();
export const imageBuildSchema = z.object({ template: z.enum(['z3', 'lean']) }).strict();
// The result of a completed runner.image.build for a proof tool.
const proofImageBuildSchema = z.object({ imageId: z.string().regex(/^sha256:[a-f0-9]{64}$/), version: z.string().min(1), archiveSha256: sha256Schema, dockerfileSha256: sha256Schema }).strict();
const operationReceiptSchema = z.object({ operationId: z.string(), kind: z.string().optional(), status: z.enum(['running', 'completed', 'failed', 'incomplete', 'cancel_requested', 'interrupted', 'canceled']), result: z.unknown().optional(), error: z.string().optional(), next: nextActionSchema.optional() }).passthrough();

const commitIdSchema = z.string().regex(/^([0-9a-f]{40}|[0-9a-f]{64})$/);
const refSchema = z.object({ name: z.string().min(1), commit: commitIdSchema }).strict();
const repoRefsSchema = z.object({
  head: commitIdSchema,
  branches: z.array(refSchema),
  tags: z.array(refSchema),
  recent: z.array(z.object({ commit: commitIdSchema, subject: z.string(), date: z.string().min(1) }).strict()),
}).strict();
const auditStatusSchema = z.enum(['drafting_cas', 'awaiting_cas_approval', 'deriving_fas', 'verifying', 'awaiting_review', 'published', 'held', 'incomplete', 'interrupted']);
const auditRowSchema = z.object({
  id: z.string().min(1),
  repo: z.string().min(1),
  revision: commitIdSchema,
  status: auditStatusSchema,
  holdReason: z.string().min(1).nullable(),
  holdAction: z.enum(auditHoldActions),
  model: z.string().min(1),
  created: z.string().min(1),
  spentDollars: z.number().nonnegative(),
}).strict();
// The list's row. stoppedByUser: Cancel stopped the audit, so it needs nothing from a person. counts and htmlPath are set once the report is published.
const auditSummarySchema = auditRowSchema.extend({
  stoppedByUser: z.boolean(),
  counts: z.object({ bugs: z.number().int().nonnegative(), established: z.number().int().nonnegative(), modelResults: z.number().int().nonnegative(), gaps: z.number().int().nonnegative() }).strict().optional(),
  htmlPath: z.string().min(1).optional(),
}).strict();
export const budgetWireSchema = z.object({ dollars: z.number().positive(), wallClockSeconds: z.number().positive(), sclRounds: z.number().int().min(1), ivlRounds: z.number().int().min(1) }).strict();
const meterWireSchema = z.object({
  spentDollars: z.number().nonnegative(),
  elapsedSeconds: z.number().nonnegative(),
  rounds: z.object({ scl: z.number().int().nonnegative(), ivl: z.number().int().nonnegative() }).strict(),
  resumeFrom: auditStatusSchema.nullable(),
  running: z.object({ pid: z.number().int().positive(), since: z.string().min(1) }).strict().nullable(),
  inventory: sha256Schema.nullable(),
}).strict();
const auditEventSchema = z.object({ at: z.string().min(1), kind: z.string().min(1), record: z.union([sha256Schema, z.literal('')]), note: z.string() }).strict();
const auditDetailSchema = auditRowSchema.extend({
  head: z.object({ audit: sha256Schema, cas: sha256Schema.nullable(), fas: sha256Schema.nullable(), report: sha256Schema.nullable(), approvedCas: sha256Schema.nullable() }).strict(),
  // htmlPath is set once the published report is exported.
  report: z.object({ digest: sha256Schema, state: z.enum(['draft', 'published']), htmlPath: z.string().min(1).optional() }).strict().nullable(),
  // The audit this one re-audits: its revision, and its report when it has one.
  prior: z.object({ auditId: z.string().min(1), revision: commitIdSchema, reportDigest: sha256Schema.optional() }).strict().nullable(),
  budget: budgetWireSchema,
  meter: meterWireSchema,
  events: z.array(auditEventSchema),
}).strict();
const inventoryWireSchema = z.object({
  revision: commitIdSchema,
  total: z.number().int().nonnegative(),
  items: z.array(z.object({ path: z.string().min(1), kind: z.enum(['code', 'test', 'doc', 'other']), blobDigest: commitIdSchema }).strict()),
}).strict();

const casClaimSchema = z.object({
  id: z.string().min(1),
  parent: z.string().min(1).nullable(),
  text: z.string().min(1),
  kind: z.enum(['observation', 'inference', 'unknown']),
  sources: z.array(z.object({ path: z.string().min(1), lines: z.array(z.number().int().positive()).length(2).nullable() }).strict()),
  acceptance: z.array(z.string()),
  dependsOn: z.array(z.string()),
  assumptions: z.array(z.string()),
}).strict();
const casViewSchema = z.object({
  digest: sha256Schema,
  version: z.number().int().positive(),
  approved: z.boolean(),
  stale: z.boolean(),
  qualification: z.object({ status: z.enum(['unqualified', 'qualified', 'rejected']), notes: z.string() }).strict(),
  claims: z.array(casClaimSchema),
  coverage: z.record(z.string(), z.object({ status: z.enum(['mapped', 'unresolved', 'out_of_scope']), claimIds: z.array(z.string()) }).strict()),
  held: z.array(z.object({ question: z.string().min(1), affectedClaimIds: z.array(z.string()), resolution: z.string().min(1).nullable(), assumptions: z.array(z.string()) }).strict()),
  merges: z.record(z.string(), z.array(z.string())),
}).strict();
const scopeWireSchema = z.object({ paths: z.array(z.string().min(1)), note: z.string() }).strict();
const casDecisionSummarySchema = z.object({
  version: z.number().int().positive(),
  digest: sha256Schema,
  claims: z.number().int().nonnegative(),
  heldItems: z.number().int().nonnegative(),
  coverage: z.object({ mapped: z.number().int().nonnegative(), unresolved: z.number().int().nonnegative(), outOfScope: z.number().int().nonnegative() }).strict(),
  revision: commitIdSchema,
  scope: scopeWireSchema,
}).strict();
// What completing review records: the report's digest and what it says, with the counts the reviewer sees.
const reviewDecisionSummarySchema = z.object({
  digest: sha256Schema,
  revision: commitIdSchema,
  scope: scopeWireSchema,
  supportedBugs: z.number().int().nonnegative(),
  establishedResults: z.number().int().nonnegative(),
  modelResultsWithGaps: z.number().int().nonnegative(),
  gaps: z.number().int().nonnegative(),
  stale: z.number().int().nonnegative(),
}).strict();
const decisionPreparedSchema = z.object({
  token: z.string().min(1),
  expiresAt: z.string().min(1),
  summary: z.union([casDecisionSummarySchema, reviewDecisionSummarySchema]),
}).strict();

// The scope picker's entries: the top two levels of a revision's tree.
const repoTreeSchema = z.object({
  commit: commitIdSchema,
  entries: z.array(z.object({ path: z.string().min(1), kind: z.enum(['file', 'dir']) }).strict()),
}).strict();
// Chat: a reply's links name stored records, and its proposed edits are against the head CAS they were made for.
const chatLinkSchema = z.object({ digest: sha256Schema, kind: z.string().min(1), label: z.string().min(1) }).strict();
const chatProposalSchema = z.object({ baseDigest: sha256Schema, edits: z.array(z.record(z.string(), z.unknown())).min(1) }).strict();
const chatSentSchema = z.object({ reply: z.string(), links: z.array(chatLinkSchema), proposedEdits: chatProposalSchema.optional() }).strict();
const chatHistorySchema = z.object({
  turns: z.array(z.object({ role: z.enum(['human', 'assistant']), text: z.string(), links: z.array(chatLinkSchema), proposedEdits: chatProposalSchema.optional() }).strict()),
}).strict();
export const chatMessageSchema = z.object({ message: z.string().min(1).max(4000) }).strict();
export const treeQuerySchema = z.object({ revision: z.string().min(1).max(256) }).strict();
export type ChatTurn = z.infer<typeof chatHistorySchema>['turns'][number];
export type ChatSent = z.infer<typeof chatSentSchema>;
export type RepoTree = z.infer<typeof repoTreeSchema>;

// Audit requests. Duke checks shape and bounds at the edge; Hypertrial validates the rest.
export const digestSchema = sha256Schema;
export const auditIdSchema = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/);
// The defaults for a new audit's budget. The server applies them; the UI shows them.
const budgetInputSchema = z.object({ dollars: z.number().positive().optional(), wallClockSeconds: z.number().positive().optional(), sclRounds: z.number().int().min(1).optional(), ivlRounds: z.number().int().min(1).optional() }).strict();
export const createAuditSchema = z.object({
  revision: commitIdSchema,
  scope: z.object({ paths: z.array(z.string().min(1).max(4096)), note: z.string().max(2000) }).strict(),
  model: z.string().min(1).max(128),
  budget: budgetInputSchema.optional(),
  priorAuditId: auditIdSchema.optional(),
}).strict();
export const casEditSchema = z.object({ baseDigest: sha256Schema, edits: z.array(z.record(z.string(), z.unknown())).min(1) }).strict();
export const prepareDecisionSchema = z.object({ kind: z.enum(['cas.approval', 'review.complete']), digest: sha256Schema }).strict();
export const commitDecisionSchema = z.object({ token: z.string().min(1).max(256), requestId: z.string().min(1).max(128) }).strict();
export const inventoryQuerySchema = z.object({ offset: z.coerce.number().int().min(0).default(0), limit: z.coerce.number().int().min(1).max(1000).default(100) }).strict();
export const casQuerySchema = z.object({ digest: sha256Schema.optional() }).strict();

export type AuditStatus = z.infer<typeof auditStatusSchema>;
export type AuditSummary = z.infer<typeof auditSummarySchema>;
// An audit as Duke lists it: its summary, its project, and its number within the project (Audit 7).
// preparing and runError are as on AuditDetail.
export type AuditListItem = AuditSummary & { projectId: string; number: number; preparing?: string; runError?: string };
// preparing names the step Duke is taking before Hypertrial runs the audit ("Starting the runner"); it is set only while that runs.
// runError is the message of the last refused or failed run of this audit, until a run starts or the audit is deleted.
export type AuditDetail = z.infer<typeof auditDetailSchema> & { preparing?: string; runError?: string };
export type AuditBudget = z.infer<typeof budgetWireSchema>;
export type AuditInventory = z.infer<typeof inventoryWireSchema>;
export type CasView = z.infer<typeof casViewSchema>;
export type DecisionPrepared = z.infer<typeof decisionPreparedSchema>;
export type RepoRefs = z.infer<typeof repoRefsSchema>;
export type CreateAuditInput = z.input<typeof createAuditSchema>;
export type CasEditInput = z.input<typeof casEditSchema>;
export type PrepareDecisionInput = z.input<typeof prepareDecisionSchema>;
export type CommitDecisionInput = z.input<typeof commitDecisionSchema>;

export function validateBridgeResult(method: string, value: unknown): any {
  if (method === 'initialize') return initializeSchema.parse(value);
  if (method === 'system.status') return systemStatusSchema.parse(value);
  if (method === 'runner.stop') return runnerStatusSchema.parse(value);
  if (method === 'runner.start' || method === 'runner.image.build' || method === 'audit.run') return z.object({ operationId: z.string().min(1) }).parse(value);
  if (method === 'image.build') return proofImageBuildSchema.parse(value);
  if (method === 'repo.refs') return repoRefsSchema.parse(value);
  if (method === 'audit.cancel') return auditSummarySchema.extend({ cancelRequested: z.literal(true) }).strict().parse(value);
  if (method === 'audit.create' || method === 'audit.setBudget') return auditSummarySchema.parse(value);
  if (method === 'audit.list') return z.object({ audits: z.array(auditSummarySchema) }).strict().parse(value);
  if (method === 'audit.get') return auditDetailSchema.parse(value);
  if (method === 'audit.delete') return z.null().parse(value);
  if (method === 'repo.tree') return repoTreeSchema.parse(value);
  if (method === 'chat.send') return chatSentSchema.parse(value);
  if (method === 'chat.history') return chatHistorySchema.parse(value);
  if (method === 'cas.get' || method === 'cas.edit') return casViewSchema.parse(value);
  if (method === 'decision.prepare') return decisionPreparedSchema.parse(value);
  if (method === 'decision.commit') return auditSummarySchema.parse(value);
  if (method === 'inventory.get') return inventoryWireSchema.parse(value);
  if (method === 'record.get') return z.record(z.string(), z.unknown()).parse(value);
  if (method === 'operation.get') return operationReceiptSchema.parse(value);
  if (method === 'settings.setApiKey') return apiKeySetResultSchema.parse(value);
  if (method === 'settings.clearApiKey') return apiKeyClearResultSchema.parse(value);
  if (!value || typeof value !== 'object') throw new Error('Hypertrial returned an invalid result.');
  return value;
}
