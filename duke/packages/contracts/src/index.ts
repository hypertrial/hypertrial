import { z } from 'zod';

// Duke's API shapes and the Mentat bridge results Duke reads. Bridge results are checked here as Mentat returns them.
export interface Project { id: string; name: string; path: string; branch: string; baseRevision: string; createdAt: string }
export interface Settings { theme: 'system' | 'dark' | 'light' }
// Mentat names the next runner action; Duke keys guidance on it, never on message text.
export type NextAction = 'install_colima' | 'start_runner' | 'recreate_runner' | 'build_image' | 'build_lean_image' | 'none';
export interface ReadinessCheck { id: string; label: string; status: 'ready' | 'missing' | 'error' | 'unknown'; detail: string; next?: NextAction }
export interface Snapshot { projects: Project[]; readiness: ReadinessCheck[]; settings: Settings; revision: number }
export interface RunnerStatus { state: 'missing' | 'stopped' | 'running' | 'drift' | 'error'; mounts: 'unshared' | 'mounted' | 'unknown'; resources?: { cpu: number; memory: number; disk: number }; versions: Record<string, string | null>; detail: string; next: NextAction }
export type ApiKeyStatus = { set: true; last4: string; error?: string } | { set: false; last4: null; error?: string };
export interface SystemStatus { mentat: MentatPin; runner: RunnerStatus; apiKey: ApiKeyStatus; operations?: { runner?: string; image?: { operationId: string; repo: string } } }
// Runner operations report progress through operation.get; `result` is method-specific.
export interface OperationReceipt { operationId: string; kind?: string; status: 'running' | 'completed' | 'failed' | 'incomplete' | 'cancel_requested' | 'interrupted' | 'canceled'; result?: unknown; error?: string; next?: NextAction }
export type MentatPin = { version: string; packageDigest: string };

// "Needs you": every moment where a person is the next actor. The server derives it from readiness and decides nothing.
export type NeedKind = 'setup';
export interface NeedItem { id: string; kind: NeedKind; title: string; detail: string; action: string }
export interface NeedsList { items: NeedItem[] }

export const createProjectSchema = z.object({ path: z.string().trim().min(1).max(4096) });
export const settingsSchema = z.object({ theme: z.enum(['system', 'dark', 'light']).optional() }).strict();
export const runnerStartSchema = z.object({ recreate: z.boolean().optional() }).strict();
export const setApiKeyParamsSchema = z.object({ key: z.string().regex(/^sk-[A-Za-z0-9_-]{20,200}$/) }).strict();

const sha256Schema = z.string().regex(/^[a-f0-9]{64}$/);
export const mentatPinSchema = z.object({ version: z.string().min(1).max(64), packageDigest: sha256Schema }).strict();
const nextActionSchema = z.enum(['install_colima', 'start_runner', 'recreate_runner', 'build_image', 'build_lean_image', 'none']);
const runnerStatusSchema = z.object({ next: nextActionSchema, state: z.enum(['missing', 'stopped', 'running', 'drift', 'error']), mounts: z.enum(['unshared', 'mounted', 'unknown']), resources: z.object({ cpu: z.number().int(), memory: z.number().int(), disk: z.number().int() }).optional(), versions: z.record(z.string(), z.string().nullable()), detail: z.string() });
const apiKeyLast4Schema = z.string().regex(/^[A-Za-z0-9_-]{4}$/);
const apiKeySetResultSchema = z.object({ set: z.literal(true), last4: apiKeyLast4Schema }).strict();
const apiKeyClearResultSchema = z.object({ set: z.literal(false), last4: z.null() }).strict();
const apiKeyStatusSchema = z.union([apiKeySetResultSchema.extend({ error: z.string().min(1).optional() }), apiKeyClearResultSchema.extend({ error: z.string().min(1).optional() })]);
const initializeSchema = z.object({ protocol: z.literal(2), instanceId: z.string().regex(/\S/), mentat: mentatPinSchema.passthrough() });
const systemStatusSchema = z.object({
  mentat: mentatPinSchema.passthrough(),
  runner: runnerStatusSchema,
  apiKey: apiKeyStatusSchema,
  operations: z.object({ runner: z.string().optional(), image: z.object({ operationId: z.string(), repo: z.string() }).optional() }).passthrough().optional(),
}).passthrough();
// A receipt that names a completed image build carries the image result, checked as it arrives.
export const imageBuildResultSchema = z.object({ imageId: z.string().regex(/^sha256:[a-f0-9]{64}$/), dockerfileSha256: sha256Schema, revision: z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/), logTail: z.string().max(65536) });
const operationReceiptSchema = z.object({ operationId: z.string(), kind: z.string().optional(), status: z.enum(['running', 'completed', 'failed', 'incomplete', 'cancel_requested', 'interrupted', 'canceled']), result: z.unknown().optional(), error: z.string().optional(), next: nextActionSchema.optional() }).passthrough();

export function validateBridgeResult(method: string, value: unknown): any {
  if (method === 'initialize') return initializeSchema.parse(value);
  if (method === 'system.status') return systemStatusSchema.parse(value);
  if (method === 'runner.stop') return runnerStatusSchema.parse(value);
  if (method === 'runner.start' || method === 'runner.image.build') return z.object({ operationId: z.string().min(1) }).parse(value);
  if (method === 'operation.get') return operationReceiptSchema.parse(value);
  if (method === 'settings.setApiKey') return apiKeySetResultSchema.parse(value);
  if (method === 'settings.clearApiKey') return apiKeyClearResultSchema.parse(value);
  if (!value || typeof value !== 'object') throw new Error('Mentat returned an invalid result.');
  return value;
}
