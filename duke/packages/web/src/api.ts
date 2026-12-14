import type { AuditProgress, CasHistory, NativeEvidence, ReportPage, ReportEvidence, ReportReplay, ReviewProgress, SourceExcerpt, AuditBudget, AuditDetail, AuditEvent, AuditInventory, AuditListItem, AuditSummary, CasEditInput, CasView, ChatSent, ChatTurn, CommitDecisionInput, CreateAuditInput, DecisionPrepared, PrepareDecisionInput, Project, RepoRefs, RepoTree, Snapshot } from '@hypertrial/contracts';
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

// Audit routes. Each returns what Hypertrial reports; the commit token travels in a request body, never in a URL.
// Ids and digests are path segments, so each one is encoded before it joins a route.
const segment = encodeURIComponent;
export const getRepoRefs = (projectId: string) => request<RepoRefs>(`/projects/${segment(projectId)}/refs`);
export const getRepoTree = (projectId: string, revision: string) => request<RepoTree>(`/projects/${segment(projectId)}/tree?${new URLSearchParams({ revision })}`);
export const listAudits = () => request<{ audits: AuditListItem[] }>('/audits');
export const listProjectAudits = (projectId: string) => request<{ audits: AuditListItem[] }>(`/projects/${segment(projectId)}/audits`);
export const createAudit = (projectId: string, input: CreateAuditInput) => post<AuditSummary>(`/projects/${segment(projectId)}/audits`, input);
export const renameProject = (projectId: string, name: string) => patch<Project>(`/projects/${segment(projectId)}`, { name });
export const getAudit = (auditId: string) => request<AuditDetail>(`/audits/${segment(auditId)}`);
export const deleteAudit = (auditId: string) => request<void>(`/audits/${segment(auditId)}`, { method: 'DELETE' });
export const dismissNeed = (needId: string) => post<void>(`/needs/${segment(needId)}/dismissal`);
export const restoreNeed = (needId: string) => request<void>(`/needs/${segment(needId)}/dismissal`, { method: 'DELETE' });
export const runAudit = (auditId: string) => post<{ operationId: string }>(`/audits/${segment(auditId)}/run`);
// The exported report is a link the browser opens in a tab, so it is an href rather than a request. Reveal shows the file in Finder.
export const reportHtmlHref = (auditId: string) => `/api/v1/audits/${segment(auditId)}/report.html`;
export const revealAudit = (auditId: string) => post<void>(`/audits/${segment(auditId)}/reveal`);
export const cancelAudit = (auditId: string) => post<AuditSummary & { cancelRequested: true }>(`/audits/${segment(auditId)}/cancel`);
export const setAuditBudget = (auditId: string, budget: AuditBudget) => request<AuditSummary>(`/audits/${segment(auditId)}/budget`, { method: 'PUT', body: JSON.stringify(budget) });
export const getInventory = (auditId: string, offset: number, limit: number) => request<AuditInventory>(`/audits/${segment(auditId)}/inventory?${new URLSearchParams({ offset: String(offset), limit: String(limit) })}`);
export const getRecord = <T = Record<string, unknown>>(auditId: string, digest: string) => request<T>(`/audits/${segment(auditId)}/records/${segment(digest)}`);
export const getCas = (auditId: string, digest?: string) => request<CasView>(`/audits/${segment(auditId)}/cas${digest ? `?digest=${segment(digest)}` : ''}`);
export const editCas = (auditId: string, input: CasEditInput) => post<CasView>(`/audits/${segment(auditId)}/cas/edits`, input);
export const prepareDecision = (auditId: string, input: PrepareDecisionInput) => post<DecisionPrepared>(`/audits/${segment(auditId)}/decisions`, input);
export const commitDecision = (input: CommitDecisionInput) => post<AuditSummary>('/decisions/commit', input);
export const getChat = (auditId: string) => request<{ turns: ChatTurn[] }>(`/audits/${segment(auditId)}/chat`);
export const sendChat = (auditId: string, message: string) => post<ChatSent>(`/audits/${segment(auditId)}/chat`, { message });

// The server sends audit progress as a named event on the stream the app already holds open.
export const auditEventName = 'audit';
export function onAuditEvent(events: EventSource, listener: (event: AuditEvent) => void) {
  const handler = (message: MessageEvent<string>) => listener(JSON.parse(message.data) as AuditEvent);
  events.addEventListener(auditEventName, handler);
  return () => events.removeEventListener(auditEventName, handler);
}

// Artifact reads pin the digest even when the head changes during review.
export const getProgress = (id: string) => request<AuditProgress>(`/audits/${segment(id)}/progress`);
export const getCasHistory = (id: string) => request<CasHistory>(`/audits/${segment(id)}/cas/history`);
export async function getReportPage(id: string, digest: string, offset = 0) {
  const page = await request<ReportPage>(`/audits/${segment(id)}/report-view?${new URLSearchParams({ digest, offset: String(offset), limit: '50' })}`);
  if (page.digest !== digest || page.offset !== offset || (page.next !== null && (page.next <= offset || page.next >= page.total))) {
    throw new Error('The report page does not match the requested snapshot. Reload the report.');
  }
  return page;
}
export const getEvidence = (id: string, digest: string, run: string) =>
  request<ReportEvidence | NativeEvidence>(`/audits/${segment(id)}/evidence?${new URLSearchParams({ digest, run })}`);
// A replay re-runs a recorded check on the pinned revision. It is a POST because it runs work, and it stores the replay under its run.
export const replayEvidence = (id: string, digest: string, run: string) => post<ReportReplay>(`/audits/${segment(id)}/replay`, { digest, run });
export const getSourceExcerpt = (id: string, digest: string, path: string, first: number, last: number) =>
  request<SourceExcerpt>(`/audits/${segment(id)}/source?${new URLSearchParams({ digest, path, first: String(first), last: String(last) })}`);

export type ReviewKind = 'cas' | 'report';
export type ReviewUpdate = { selected: string } | { item: string; reviewed: boolean };
const progressPath = (id: string, kind: ReviewKind, digest: string) =>
  `/audits/${segment(id)}/review-progress?${new URLSearchParams({ kind, digest })}`;
export const getReviewProgress = (id: string, kind: ReviewKind, digest: string) =>
  request<ReviewProgress>(progressPath(id, kind, digest));
export const updateReviewProgress = (id: string, kind: ReviewKind, digest: string, change: ReviewUpdate) =>
  patch<ReviewProgress>(progressPath(id, kind, digest), change);
