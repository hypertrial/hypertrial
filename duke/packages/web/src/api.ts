import type { Snapshot, TaskDetail, DecisionReview } from '@hypertrial/contracts';
let csrf = '';
export async function bootstrap() {
  const params = new URLSearchParams(location.hash.slice(1));
  const token = params.get('token');
  if (token) { history.replaceState(null, '', location.pathname + location.search); await request('/session', { method: 'POST', body: JSON.stringify({ token }) }); }
  const session = await request<{ csrfToken: string }>('/session');
  csrf = session.csrfToken;
}
export async function request<T>(path: string, options: RequestInit = {}): Promise<T> {
  const response = await fetch('/api/v1' + path, { credentials: 'same-origin', ...options, headers: { ...(options.body ? { 'Content-Type': 'application/json' } : {}), ...(csrf ? { 'X-CSRF-Token': csrf } : {}), ...options.headers } });
  if (!response.ok) { let message = `Request failed (${response.status})`; try { message = (await response.json()).error || message; } catch { /* retain status */ } throw new Error(message); }
  if (response.status === 204) return undefined as T;
  return response.json();
}
export const getState = (signal?: AbortSignal) => request<Snapshot>('/state', { signal });
export const getTask = (id: string) => request<TaskDetail>(`/tasks/${encodeURIComponent(id)}`);
export const post = <T = unknown>(path: string, body?: unknown) => request<T>(path, { method: 'POST', ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
export const patch = <T = unknown>(path: string, body: unknown) => request<T>(path, { method: 'PATCH', body: JSON.stringify(body) });
export type { DecisionReview };
