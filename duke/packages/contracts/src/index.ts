import { z } from 'zod';
import { auditHoldActions } from './constants.js';

export { auditHoldActions, auditHoldSentences, defaultAuditBudget, type AuditHoldAction } from './constants.js';

// Duke's API shapes and the Hypertrial bridge results Duke reads. Bridge results are checked here as Hypertrial returns them.
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string }
export interface Settings { theme: 'system' | 'dark' | 'light'; workspace?: 'classic' | 'review'; density?: 'compact' | 'comfortable'; sidebarCollapsed?: boolean; navigationWidth?: number; inspectorWidth?: number; auditDefaults?: AuditBudget }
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
export const budgetWireSchema = z.object({ dollars: z.number().positive(), wallClockSeconds: z.number().positive(), sclRounds: z.number().int().min(1), ivlRounds: z.number().int().min(1) }).strict();
export const settingsSchema = z.object({ theme: z.enum(['system', 'dark', 'light']).optional(), workspace: z.enum(['classic', 'review']).optional(), density: z.enum(['compact', 'comfortable']).optional(), sidebarCollapsed: z.boolean().optional(), navigationWidth: z.number().int().min(160).max(600).optional(), inspectorWidth: z.number().int().min(200).max(800).optional(), auditDefaults: budgetWireSchema.optional() }).strict();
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
  needsRecheck: z.literal(true).optional(),
}).strict();
// The list's row. stoppedByUser: Cancel stopped the audit, so it needs nothing from a person. counts and htmlPath are set once the report is published.
const auditSummarySchema = auditRowSchema.extend({
  stoppedByUser: z.boolean(),
  counts: z.object({ bugs: z.number().int().nonnegative(), established: z.number().int().nonnegative(), modelResults: z.number().int().nonnegative(), gaps: z.number().int().nonnegative() }).strict().optional(),
  htmlPath: z.string().min(1).optional(),
}).strict();
const meterWireSchema = z.object({
  spentDollars: z.number().nonnegative(),
  elapsedSeconds: z.number().nonnegative(),
  rounds: z.object({ cas: z.number().int().nonnegative(), fas: z.number().int().nonnegative(), reentry: z.number().int().nonnegative(), ivl: z.number().int().nonnegative() }).strict(),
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
  sources: z.array(z.object({ path: z.string().min(1), lines: z.array(z.number().int().positive()).length(2).nullable(), basis: z.enum(['observation', 'inference', 'unknown']) }).strict()),
  examples: z.array(z.object({ kind: z.enum(['accepted', 'forbidden', 'boundary']), start: z.string().min(1), action: z.string().min(1), result: z.string().min(1) }).strict()),
  dependsOn: z.array(z.string()),
  assumptions: z.array(z.string()),
}).strict();
const casAssumptionSchema = z.object({
  id: z.string().min(1),
  version: z.number().int().positive(),
  text: z.string().min(1),
  justification: z.string().min(1),
  scope: z.string().min(1),
  invalidatedWhen: z.string().min(1),
  dependsOn: z.array(z.string()),
}).strict();
// A held item in the order a person reads them; index is its stored position, which resolve_held names.
const casHeldSchema = z.object({
  index: z.number().int().nonnegative(),
  kind: z.enum(['question', 'weakness', 'overconstraint', 'disagreement', 'dispute']),
  question: z.string().min(1),
  consequence: z.string().min(1),
  material: z.boolean(),
  example: z.string().min(1).nullable(),
  affectedClaimIds: z.array(z.string()),
  resolution: z.string().min(1).nullable(),
  assumptions: z.array(z.string()),
  sources: z.array(z.object({ path: z.string().min(1), lines: z.array(z.number().int().positive()).length(2).nullable(), side: z.enum(['a', 'b']).nullish() }).strict()),
}).strict();
const casViewSchema = z.object({
  digest: sha256Schema,
  version: z.number().int().positive(),
  approved: z.boolean(),
  stale: z.boolean(),
  qualification: z.object({ status: z.enum(['unqualified', 'qualified', 'rejected']), notes: z.string() }).strict(),
  claims: z.array(casClaimSchema),
  assumptions: z.array(casAssumptionSchema),
  coverage: z.record(z.string(), z.object({ status: z.enum(['mapped', 'unresolved', 'out_of_scope']), claimIds: z.array(z.string()) }).strict()),
  held: z.array(casHeldSchema),
  merges: z.record(z.string(), z.array(z.string())),
}).strict();
const scopeWireSchema = z.object({ paths: z.array(z.string().min(1)), note: z.string() }).strict();
const casDecisionSummarySchema = z.object({
  version: z.number().int().positive(),
  digest: sha256Schema,
  claims: z.number().int().nonnegative(),
  heldItems: z.number().int().nonnegative(),
  materialHeldItems: z.number().int().nonnegative(),
  coverage: z.object({ mapped: z.number().int().nonnegative(), unresolved: z.number().int().nonnegative(), outOfScope: z.number().int().nonnegative() }).strict(),
  leftOut: z.array(z.string()),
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
  nativeCommand: z.string().min(1).max(2000).optional(),
}).strict();
export const casEditSchema = z.object({ baseDigest: sha256Schema, edits: z.array(z.record(z.string(), z.unknown())).min(1) }).strict();
export const prepareDecisionSchema = z.object({ kind: z.enum(['cas.approval', 'review.complete']), digest: sha256Schema }).strict();
export const commitDecisionSchema = z.object({ token: z.string().min(1).max(256), requestId: z.string().min(1).max(128) }).strict();
export const inventoryQuerySchema = z.object({ offset: z.coerce.number().int().min(0).default(0), limit: z.coerce.number().int().min(1).max(1000).default(100) }).strict();
export const casQuerySchema = z.object({ digest: sha256Schema.optional() }).strict();

const stringList = z.array(z.string());
const costSchema = z.object({ dollars: z.number().nonnegative(), model_calls: z.number().nonnegative(), checker_runs: z.number().nonnegative(), seconds: z.number().nonnegative() }).strict();
// A bug's open questions: material disagreements no person has resolved that name one of its claims and cite two or more non-code files.
const disputedSchema = z.object({ question: z.string(), claims: stringList, sources: z.array(z.object({ path: z.string(), lines: z.tuple([z.number().int(), z.number().int()]).nullable(), side: z.enum(['a', 'b']).nullish() })) }).strict();
const resultRecordSchema = z.object({ obligation: z.string().min(1), cornerstone: z.boolean(), result: z.enum(['established', 'bug', 'model_result_with_gap', 'gap']), evidence: z.enum(['behavioral', 'proof']), formal_coverage: z.string(), concrete_coverage: z.string(), limits: stringList, applicability: z.string(), fresh: z.boolean(), replay: z.array(sha256Schema), conflicts: z.array(sha256Schema), guidance: z.array(sha256Schema), prior_note: z.string().nullish(), changed: z.array(sha256Schema).optional(), disputed: z.array(disputedSchema).optional(), cost: costSchema }).passthrough();
const obligationRecordSchema = z.object({ digest: sha256Schema, id: z.string().min(1), version: z.number().int().positive(), statement: z.string(), assumptions: stringList, evidence: z.enum(['behavioral', 'proof']), claim_ids: stringList, cornerstone: z.boolean() }).passthrough();
const findingRecordSchema = z.object({ digest: sha256Schema, id: z.string().min(1), obligation: z.string(), verdict: z.enum(['supports', 'contradicts', 'open']), state: z.enum(['candidate', 'corroborated', 'rejected']), statement: z.string(), runs: z.array(sha256Schema), reproduction: sha256Schema.nullable(), reduced: sha256Schema.nullable() }).passthrough();
const guidanceRecordSchema = z.object({ digest: sha256Schema, finding: sha256Schema, obligation: sha256Schema, witness: sha256Schema, proposal: z.string().min(1) }).passthrough();
const critiqueRecordSchema = z.object({ agent: z.string().min(1), verdict: z.enum(['reproduced', 'witness_confirmed', 'confirmed', 'rejected']), notes: z.string(), blind: z.boolean(), assessed: z.enum(['supports', 'contradicts', 'open']).nullable() }).passthrough();
const rejectedFindingSchema = findingRecordSchema.extend({ critiques: z.array(critiqueRecordSchema) });
const gapRecordSchema = z.object({ digest: sha256Schema, ref: z.string(), label: z.enum(['inconclusive', 'unsupported', 'unattempted']), reason: z.string(), cornerstone: z.boolean(), affected_claims: stringList }).passthrough();
const suspectedDefectSchema = z.object({ question: z.string(), claims: stringList, sources: z.array(z.object({ path: z.string(), lines: z.tuple([z.number().int(), z.number().int()]).nullable() })), reasons: stringList }).strict();
const reportPageSchema = z.object({ suspected: z.array(suspectedDefectSchema), digest: sha256Schema, revision: commitIdSchema, scope: scopeWireSchema, cas: sha256Schema, fas: sha256Schema, summary: z.string(), state: z.enum(['draft', 'published']), total: z.number().int().nonnegative(), offset: z.number().int().nonnegative(), next: z.number().int().nonnegative().nullable(), results: z.array(resultRecordSchema), guidance: z.array(guidanceRecordSchema), obligations: z.array(obligationRecordSchema), findings: z.array(findingRecordSchema), rejected: z.array(rejectedFindingSchema), gaps: z.array(gapRecordSchema), missing: z.array(z.string()), native: sha256Schema.nullable(), unattributed: costSchema }).strict();
const outcomeSchema = z.discriminatedUnion('kind', [z.object({ kind: z.literal('returns'), value: z.unknown() }).passthrough(), z.object({ kind: z.literal('raises'), exception: z.string() }).passthrough()]);
const traceStep = z.object({
  id: z.string(), args: z.array(z.unknown()),
  expect: z.object({ observation: z.string(), obligations: stringList, outcome: outcomeSchema }),
}).passthrough();
const callStep = traceStep.extend({ op: z.literal('call'), receiver: z.string(), method: z.string(), repeat: z.number().int().positive().optional() });
// A loop is setup: its call steps run in order `times` times, and it gives one observation.
const loopStep = z.object({ op: z.literal('loop'), id: z.string(), times: z.number().int().positive(), steps: z.array(callStep).min(1), expect: traceStep.shape.expect }).passthrough();
const executionStep = z.discriminatedUnion('op', [
  traceStep.extend({ op: z.literal('construct'), target: z.string() }),
  callStep,
  loopStep,
]);
const traceBody = z.object({
  entry_point: z.string(), initial_state: z.record(z.string(), z.unknown()),
  steps: z.array(executionStep).min(1),
}).passthrough();
const pairSchema = z.object({ left: z.string(), right: z.string() }).passthrough();
// A relation's two executions are traces of one entry point; its pairs name a call observation on each side.
const relationBody = z.object({
  entry_point: z.string(), premise: z.string(),
  premise_sources: z.array(z.object({ path: z.string(), lines: z.tuple([z.number(), z.number()]).nullable().optional() }).passthrough()),
  left: z.array(executionStep).min(1), right: z.array(executionStep).min(1), equal: z.array(pairSchema).min(1),
}).passthrough();
const observationSchema = z.object({ step: z.string(), observation: z.string(), observed: outcomeSchema, matched: z.boolean() }).passthrough();
const proofStatusSchema = z.enum(['validated', 'refuted', 'unknown', 'rejected', 'incomplete']);
const runSchema = z.object({
  check: sha256Schema, outcome: z.enum(['passed', 'failed', 'error', 'stopped']),
  observations: z.array(observationSchema),
  unattempted: stringList, limits: stringList.optional(), pairs: z.array(pairSchema).optional(),
  // A proof run records the checker that decided it; a trace run records null.
  tool: z.object({ checker: z.record(z.string(), z.unknown()).nullable().optional() }).passthrough(),
  proof: z.object({
    status: proofStatusSchema,
    detail: z.string(), counterexample: z.string().nullable().optional(),
  }).passthrough().nullable(),
}).passthrough();
const modelLinkSchema = z.object({ path: z.string(), lines: z.tuple([z.number(), z.number()]).nullable().optional(), target: z.string(), operation: z.string(), transitions: z.string() }).passthrough();
const proofBodySchema = z.object({ stated_property: z.string(), theorem: z.string().nullable().optional(), assumptions: stringList, model_of: z.array(modelLinkSchema) }).passthrough();
const checkSchema = z.discriminatedUnion('kind', [
  z.object({ id: z.string(), kind: z.literal('trace'), obligations: stringList, body: traceBody }).passthrough(),
  z.object({ id: z.string(), kind: z.literal('relation'), obligations: stringList, body: relationBody }).passthrough(),
  z.object({ id: z.string(), kind: z.enum(['z3', 'lean']), obligations: stringList, body: proofBodySchema }).passthrough(),
]);
// A step difference carries the observations; a proof difference, with no step, carries the two statuses; an environment
// difference names its field (image, or tool.<name>) and carries the two values.
const replayValueSchema = z.union([observationSchema, z.string(), z.record(z.string(), z.unknown()), z.null()]);
const replayDifferenceSchema = z.object({
  step: z.string().nullable(), observation: z.string().nullable(), field: z.string().nullable(),
  recorded: replayValueSchema, replayed: replayValueSchema,
}).strict();
// A stored replay of a run: its fresh run, or the reason it could not run. Its first observation or proof difference is the first row with no field.
const replaySchema = z.object({
  digest: sha256Schema, run: sha256Schema, replayed: runSchema.nullable(), unavailable: z.string().nullable(),
  differences: z.array(replayDifferenceSchema), depends: z.array(sha256Schema),
}).passthrough();
const runEvidenceSchema = z.object({ run: runSchema, check: checkSchema, replays: z.array(replaySchema) }).strict();
// A native run is the target's own test run. It is not a trace or proof run, so it has no check and no replay.
const nativeEvidenceSchema = z.object({
  native: z.object({
    command: stringList.min(1), revision: z.string(), image: z.string(), outcome: z.enum(['passed', 'failed', 'error']),
    returncode: z.number().int().nullable(), output: z.string(), depends: z.array(sha256Schema),
  }).passthrough(),
}).strict();
const reportEvidenceSchema = z.union([runEvidenceSchema, nativeEvidenceSchema]);
const reportReplaySchema = z.object({
  recorded: runSchema, check: checkSchema, replayed: runSchema.nullable(),
  differences: z.array(replayDifferenceSchema), missing: z.string().nullable(), replay: sha256Schema,
}).strict();
const sourceExcerptSchema = z.object({ revision: commitIdSchema, path: z.string().min(1), first: z.number().int().positive(), last: z.number().int().positive(), total: z.number().int().nonnegative(), text: z.string() }).strict();
const casHistorySchema = z.object({ versions: z.array(z.object({ digest: sha256Schema, version: z.number().int().positive(), status: z.string() }).strict()), partial: z.boolean() }).strict();
const countSchema = z.number().int().nonnegative().nullable();
const auditProgressSchema = z.object({ claims: countSchema, obligations: countSchema, checks: countSchema, settled: countSchema }).strict();
export const reportQuerySchema = z.object({ digest: sha256Schema, offset: z.coerce.number().int().min(0).default(0), limit: z.coerce.number().int().min(1).max(100).default(50) }).strict();
export const evidenceQuerySchema = z.object({ digest: sha256Schema, run: sha256Schema }).strict();
export const sourceQuerySchema = z.object({ digest: sha256Schema, path: z.string().min(1).max(4096), first: z.coerce.number().int().positive(), last: z.coerce.number().int().positive() }).strict().refine(v => v.last >= v.first && v.last - v.first < 200, 'Provide a range of at most 200 lines.');
export const reviewProgressQuerySchema = z.object({ kind: z.enum(['cas', 'report']), digest: sha256Schema }).strict();
export const reviewProgressPatchSchema = z.object({ selected: z.string().min(1).max(512).nullable().optional(), item: z.string().min(1).max(512).optional(), reviewed: z.boolean().optional() }).strict().refine(v => (v.item === undefined) === (v.reviewed === undefined) && (v.selected !== undefined || v.item !== undefined), 'Provide selected and/or item with reviewed.');
export type SuspectedDefect = z.infer<typeof suspectedDefectSchema>;
export type ReportPage = z.infer<typeof reportPageSchema>;
export type ReportEvidence = z.infer<typeof runEvidenceSchema>;
export type NativeEvidence = z.infer<typeof nativeEvidenceSchema>;
export type ReportReplay = z.infer<typeof reportReplaySchema>;
export type SourceExcerpt = z.infer<typeof sourceExcerptSchema>;
export type CasHistory = z.infer<typeof casHistorySchema>;
export type AuditProgress = z.infer<typeof auditProgressSchema>;
export interface ReviewProgress { reviewed: string[]; selected: string | null }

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
  if (method === 'report.view') return reportPageSchema.parse(value);
  if (method === 'report.evidence') return reportEvidenceSchema.parse(value);
  if (method === 'report.replay') return reportReplaySchema.parse(value);
  if (method === 'source.excerpt') return sourceExcerptSchema.parse(value);
  if (method === 'cas.history') return casHistorySchema.parse(value);
  if (method === 'audit.progress') return auditProgressSchema.parse(value);
  if (method === 'inventory.get') return inventoryWireSchema.parse(value);
  if (method === 'record.get') return z.record(z.string(), z.unknown()).parse(value);
  if (method === 'operation.get') return operationReceiptSchema.parse(value);
  if (method === 'settings.setApiKey') return apiKeySetResultSchema.parse(value);
  if (method === 'settings.clearApiKey') return apiKeyClearResultSchema.parse(value);
  if (!value || typeof value !== 'object') throw new Error('Hypertrial returned an invalid result.');
  return value;
}
