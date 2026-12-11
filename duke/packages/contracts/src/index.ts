import { z } from 'zod';

// Duke's API shapes and the Hypertrial bridge results Duke reads. Bridge results are checked here as Hypertrial returns them.
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string }
export interface Settings { theme: 'system' | 'dark' | 'light' }
// Hypertrial names the next runner action; Duke keys guidance on it, never on message text.
export type NextAction = 'install_colima' | 'start_runner' | 'recreate_runner' | 'build_image' | 'build_lean_image' | 'none';
export interface ReadinessCheck { id: string; label: string; status: 'ready' | 'missing' | 'error' | 'unknown'; detail: string; next?: NextAction }
export interface Snapshot { projects: Project[]; readiness: ReadinessCheck[]; settings: Settings; revision: number }
export interface RunnerStatus { state: 'missing' | 'stopped' | 'running' | 'drift' | 'error'; mounts: 'unshared' | 'mounted' | 'unknown'; resources?: { cpu?: number; memory?: number; disk?: number }; versions: Record<string, string | null>; detail: string; next: NextAction }
export type ApiKeyStatus = { set: true; last4: string; error?: string } | { set: false; last4: null; error?: string };
export interface ClaudeStatus { ready: boolean; detail: string; models: { id: string; label: string }[] }
export interface SystemStatus { core: CorePin; runner: RunnerStatus; apiKey: ApiKeyStatus; claude: ClaudeStatus; operations?: { runner?: string } }
// Runner operations report progress through operation.get; `result` is method-specific.
export interface OperationReceipt { operationId: string; kind?: string; status: 'running' | 'completed' | 'failed' | 'incomplete' | 'cancel_requested' | 'interrupted' | 'canceled'; result?: unknown; error?: string; next?: NextAction }
export type CorePin = { version: string; packageDigest: string };

// "Needs you": every moment where a person is the next actor. The server derives it from readiness and decides nothing.
export type NeedKind = 'setup';
export interface NeedItem { id: string; kind: NeedKind; title: string; detail: string; action: string }
export interface NeedsList { items: NeedItem[] }

export const createProjectSchema = z.object({ path: z.string().trim().min(1).max(4096) });
export const settingsSchema = z.object({ theme: z.enum(['system', 'dark', 'light']).optional() }).strict();
export const runnerStartSchema = z.object({ recreate: z.boolean().optional() }).strict();
export const setApiKeyParamsSchema = z.object({ key: z.string().regex(/^sk-ant-[A-Za-z0-9_-]{20,300}$/) }).strict();

const sha256Schema = z.string().regex(/^[a-f0-9]{64}$/);
export const corePinSchema = z.object({ version: z.string().min(1).max(64), packageDigest: sha256Schema }).strict();
const nextActionSchema = z.enum(['install_colima', 'start_runner', 'recreate_runner', 'build_image', 'build_lean_image', 'none']);
const runnerStatusSchema = z.object({ next: nextActionSchema, state: z.enum(['missing', 'stopped', 'running', 'drift', 'error']), mounts: z.enum(['unshared', 'mounted', 'unknown']), resources: z.object({ cpu: z.number().int().optional(), memory: z.number().int().optional(), disk: z.number().int().optional() }).optional(), versions: z.record(z.string(), z.string().nullable()), detail: z.string() });
const apiKeyLast4Schema = z.string().regex(/^[A-Za-z0-9_-]{4}$/);
const apiKeySetResultSchema = z.object({ set: z.literal(true), last4: apiKeyLast4Schema }).strict();
const apiKeyClearResultSchema = z.object({ set: z.literal(false), last4: z.null() }).strict();
const apiKeyStatusSchema = z.union([apiKeySetResultSchema.extend({ error: z.string().min(1).optional() }), apiKeyClearResultSchema.extend({ error: z.string().min(1).optional() })]);
const claudeStatusSchema = z.object({ ready: z.boolean(), detail: z.string(), models: z.array(z.object({ id: z.string().min(1), label: z.string().min(1) }).strict()) }).strict();
const initializeSchema = z.object({ protocol: z.literal(2), instanceId: z.string().regex(/\S/), core: corePinSchema.passthrough() });
const systemStatusSchema = z.object({
  core: corePinSchema.passthrough(),
  runner: runnerStatusSchema,
  apiKey: apiKeyStatusSchema,
  claude: claudeStatusSchema,
  operations: z.object({ runner: z.string().optional() }).passthrough().optional(),
}).passthrough();
const operationReceiptSchema = z.object({ operationId: z.string(), kind: z.string().optional(), status: z.enum(['running', 'completed', 'failed', 'incomplete', 'cancel_requested', 'interrupted', 'canceled']), result: z.unknown().optional(), error: z.string().optional(), next: nextActionSchema.optional() }).passthrough();

export function validateBridgeResult(method: string, value: unknown): any {
  if (method === 'initialize') return initializeSchema.parse(value);
  if (method === 'system.status') return systemStatusSchema.parse(value);
  if (method === 'runner.stop') return runnerStatusSchema.parse(value);
  if (method === 'runner.start') return z.object({ operationId: z.string().min(1) }).parse(value);
  if (method === 'operation.get') return operationReceiptSchema.parse(value);
  if (method === 'settings.setApiKey') return apiKeySetResultSchema.parse(value);
  if (method === 'settings.clearApiKey') return apiKeyClearResultSchema.parse(value);
  if (!value || typeof value !== 'object') throw new Error('Hypertrial returned an invalid result.');
  return value;
}
