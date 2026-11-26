import type { Snapshot, TaskDetail, TaskLogPage, TaskChanges, DecisionReview } from '@hypertrial/contracts';
let csrf = '';
let pendingToken: string | null = null;
let attemptedBootstrap = false;
export async function bootstrap() {
  const token = new URLSearchParams(location.hash.slice(1)).get('token');
  if (token) {
    pendingToken = token;
    history.replaceState(null, '', location.pathname + location.search);
    attemptedBootstrap = false;
  }
  const retry = attemptedBootstrap;
  attemptedBootstrap = true;
  if (retry) {
    try {
      const session = await request<{ csrfToken: string }>('/session');
      csrf = session.csrfToken;
      pendingToken = null;
      return;
    } catch (error) {
      if (!(error instanceof RequestError) || error.status !== 401 || !pendingToken) throw error;
    }
  }
  if (pendingToken) await request('/session', { method: 'POST', body: JSON.stringify({ token: pendingToken }) });
  const session = await request<{ csrfToken: string }>('/session');
  csrf = session.csrfToken;
  pendingToken = null;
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
export const getState = (signal?: AbortSignal, priority?: {projectId?:string;taskId?:string}) => { const params = new URLSearchParams(); if (priority?.projectId) params.set('projectId',priority.projectId); if (priority?.taskId) params.set('taskId',priority.taskId); return request<Snapshot>('/state' + (params.size ? '?' + params : ''), { signal }); };
export const getTask = (id: string, view: 'summary' | 'history' = 'summary') => request<TaskDetail>(`/tasks/${encodeURIComponent(id)}?view=${view}`);
export const getTaskLog = (id: string, before?: string) => request<TaskLogPage>(`/tasks/${encodeURIComponent(id)}/log${before ? `?before=${encodeURIComponent(before)}` : ''}`);
export const getTaskChanges = (id: string, revision?: string) => request<TaskChanges>(`/tasks/${encodeURIComponent(id)}/changes${revision ? `?revision=${encodeURIComponent(revision)}` : ''}`);
export const post = <T = unknown>(path: string, body?: unknown) => request<T>(path, { method: 'POST', ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
export const patch = <T = unknown>(path: string, body: unknown) => request<T>(path, { method: 'PATCH', body: JSON.stringify(body) });
export type { DecisionReview };
