import type { Snapshot } from '@hypertrial/contracts';
let csrf = '';
let pendingNonce: string | null = null;
// The launch nonce is single use: it is posted once and then dropped.
export function setLaunchNonce(nonce: string | null) { pendingNonce = nonce; }
export async function bootstrap() {
  if (pendingNonce) {
    const nonce = pendingNonce;
    pendingNonce = null;
    csrf = (await request<{ csrfToken: string }>('/launch', { method: 'POST', body: JSON.stringify({ nonce }) })).csrfToken;
    return;
  }
  csrf = (await request<{ csrfToken: string }>('/session')).csrfToken;
}
export class RequestError extends Error {
  constructor(message: string, public status: number) { super(message); }
}
export async function request<T>(path: string, options: RequestInit = {}): Promise<T> {
  const response = await fetch('/api/v1' + path, { credentials: 'same-origin', ...options, headers: { ...(options.body ? { 'Content-Type': 'application/json' } : {}), ...(csrf ? { 'X-CSRF-Token': csrf } : {}), ...options.headers } });
  if (!response.ok) { let message = `Request failed (${response.status})`; try { message = (await response.json()).error || message; } catch { /* retain status */ } throw new RequestError(message, response.status); }
  if (response.status === 204) return undefined as T;
  return response.json();
}
export const getState = (signal?: AbortSignal) => request<Snapshot>('/state', { signal });
export const post = <T = unknown>(path: string, body?: unknown, options: RequestInit = {}) => request<T>(path, { method: 'POST', ...(body === undefined ? {} : { body: JSON.stringify(body) }), ...options });
export const patch = <T = unknown>(path: string, body: unknown) => request<T>(path, { method: 'PATCH', body: JSON.stringify(body) });
