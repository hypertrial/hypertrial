import { readFileSync } from 'node:fs';
import { expect, type Locator, type Page, type Route } from '@playwright/test';
import { project, snapshot , needsEmpty } from './ui';

// Browser contract doubles built from the wire examples (tests/fixtures/duke-bridge-v2.json). The mock only
// reshapes them into the HTTP responses Duke returns, so the request and response bodies stay real.
type Json = Record<string, any>;
export const ex: Record<string, Json> = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8')).examples;
// Claude's status in system.status: the default backend is usable only when signed in.
export const claudeSignedIn: Json = { installed: true, signedIn: true, model: 'claude-haiku-5-5', detail: 'Signed in with your Anthropic account.' };
export const claudeNotSignedIn: Json = { ...claudeSignedIn, signedIn: false, detail: 'Not signed in. Sign in to Claude to use it for audits.' };

export const workspaceId: string = ex.workspaceRecord.workspaceId;
export const auditId: string = ex.auditCompletedCostCap.auditId;
export const operationId: string = ex.workspaceCreateCompleted.params.operationId;
export const scopeDigest: string = ex.scopeSaved.scopeDigest;
export const manifest: Json = ex.scopeSaveRequest.params.manifest;

// The H1 review's artifacts: the dry run and the FAS are read from them, so the Gate A mock reads the real shapes.
const reviewArtifact = (path: string): string => ex.scopeApprovalReviewH1.artifacts.find((item: Json) => item.path === path).content;
export const dryRunRecord: Json = JSON.parse(reviewArtifact('dry-run.json'));
export const fasRecord: Json = JSON.parse(reviewArtifact('.mentat/fas.json'));
const dryRunDone: Json = { status: 'done', record: dryRunRecord };

// A FAILED check: Mentat stores the first FAILED line in checks[].reason, and its output tail holds the same line.
export const failedDryRun: Json = {
  ...dryRunRecord,
  checks: [dryRunRecord.checks[0], { ...dryRunRecord.checks[1], status: 'failed', exitCode: 1, stdoutTail: 'x002: 96 passed, 1 failed\nFAILED XCHG-002 accepted quantity\n', reason: 'FAILED XCHG-002 accepted quantity' }],
  obligations: [{ id: 'XCHG-002', checks: [{ command: dryRunRecord.checks[1].command, predicted: 'violation' }] }],
};

// Scope snapshots as GET /workspaces/:id/scope returns them. The dry run is the one for the approval subject unless a test passes another.
export const scopeWith = (approval: Json, status = 'saved', dryRun: Json = dryRunDone): Json => ({ ...ex.scopeGet, status, approval, dryRun });
export const needsApproval = (dryRun: Json = dryRunDone) => scopeWith(ex.scopeGet.approval, 'saved', dryRun);
export const approvedScope = () => scopeWith({ ...ex.scopeGet.approval, status: 'approved', entry: ex.scopeApprovalEntry });
export const emptyScope = (): Json => ({ status: 'empty', approval: { status: 'unavailable' }, dryRun: { status: 'none' }, changes: { draft: null, approved: null }, running: {} });

// Audit snapshots by status, from the H2 examples (each carries backend and costCap). All share one auditId, so tests that need two audits set their own IDs.
const h2 = (example: Json, fields: Json = {}): Json => ({ ...example, auditId, ...fields });
export const audits = {
  queued: h2(ex.auditQueuedPosition),
  running: h2(ex.auditRunningResponses),
  cancelRequested: h2(ex.auditRunningResponses, { status: 'cancel_requested' }),
  completed: h2(ex.auditCompletedCostCap),
  failed: h2(ex.auditRunningResponses, { status: 'failed', phase: null, error: 'Docker build failed with exit status 1.', logTail: 'Step 3/3 : RUN verify\nerror: build failed\n' }),
  interrupted: h2(ex.auditRunningResponses, { status: 'interrupted', phase: null }),
  canceled: h2(ex.auditCompletedCostCap, { status: 'canceled', phase: null }),
};

export const rule = (fields: Json = {}): Json => ({ ...ex.auditResult.rules[0], ...fields });
export const resultWith = (rules: Json[]): Json => ({ ...ex.auditResult, rules });
// The H3 result carries the run's questions. By default one is answered in this run and one is not.
export const resultWithQuestions = (rules: Json[], questions: Json[] = ex.auditResultWithQuestions.questions): Json => ({ ...ex.auditResultWithQuestions, rules, questions });

// Pending decisions are keyed by token and consumed by commit, as the server journal does.
// The Gate A review carries dry-run.json and .mentat/fas.json, which the dialog reads by path.
function scopeReview(mock: AuditMock): Json {
  const content: Record<string, Json> = { 'dry-run.json': mock.review.dryRun, '.mentat/fas.json': mock.review.fas };
  const artifacts = ex.scopeApprovalReviewH1.artifacts.map((item: Json) => content[item.path] ? { ...item, content: JSON.stringify(content[item.path], null, 2) } : item);
  return { ...ex.scopeApprovalReviewH1, requestId: ex.scopeApprovalRequest.params.requestId, expiresAt: mock.reviewExpiresAt, artifacts };
}
function ruleReview(body: Json): Json {
  return {
    token: 'rule-decision-token',
    requestId: ex.ruleDecisionRequest.params.requestId,
    kind: 'rule.decision',
    choice: body.action,
    subject: { auditId: body.auditId, obligationId: body.obligationId, compositionDigest: ex.auditResult.compositionDigest },
    subjectDigest: ex.ruleDecisionEntry.subjectDigest,
    detail: `Record the ${body.action} decision for ${body.obligationId}.`,
    ...(body.reason ? { reason: body.reason } : {}),
    expiresAt: '2099-01-01T00:00:00+00:00',
  };
}

function intentReview(body: Json): Json {
  return {
    ...ex.intentAnswerReview,
    requestId: ex.intentAnswerRequest.params.requestId,
    subject: { auditId: body.auditId, questionId: body.questionId, reportDigest: ex.intentAnswerReview.subject.reportDigest },
    reason: body.reason,
    expiresAt: '2099-01-01T00:00:00+00:00',
  };
}

// Results by audit ID. A run without its own entry is served the shared `result`, as Duke serves each run's report.
function resultFor(mock: AuditMock, auditId: string): Json {
  return mock.results[auditId] ?? { ...mock.result, auditId };
}

// Run Again follows the H3 amendment: no member is active, no stop rule applies, and every rule of the latest completed run is decided.
function campaignNow(mock: AuditMock): Json {
  const latest = mock.campaign.runs.filter((run: Json) => run.status === 'completed').at(-1);
  if (mock.campaign.stop || !latest) return mock.campaign;
  const result = resultFor(mock, latest.auditId);
  const questions: Json[] = result.questions ?? [];
  const active = mock.campaign.runs.some((run: Json) => ['queued', 'running', 'cancel_requested'].includes(run.status));
  const again = active ? { allowed: false, from: latest.auditId, detail: 'An audit is already active for this copy' }
    : result.rules.some((item: Json) => item.decision.status === 'none') ? { allowed: false, from: latest.auditId, detail: `Decide every rule of run ${latest.run} before running again.` }
    : { allowed: true, from: latest.auditId, carries: { suggestions: result.rules.filter((item: Json) => item.decision.status === 'suggest').length, answers: questions.filter(item => item.answer.status === 'answered').length, fasFrom: latest.auditId } };
  return { ...mock.campaign, again };
}

export interface AuditMock {
  theme: 'light' | 'dark';
  workspace: Json | null;
  creating: { operationId: string } | null;
  receipts: Record<string, Json>;
  scope: Json;
  scopeSaved: Json;
  saveError?: string;
  reviewExpiresAt: string;
  review: { dryRun: Json; fas: Json };
  startAs: Json;
  audits: Json[];
  result: Json;
  pending: Record<string, Json>;
  bodies: { method: string; path: string; body?: Json }[];
  apiKey: Json;
  claude: Json;
  queue: Json[];
  // The run log by audit ID. Without an entry, a failed or interrupted audit serves its logTail, as Duke does.
  logs: Record<string, string>;
  // The campaign.get result. Its `again` is recomputed on each read from the runs and their results, as Duke does.
  campaign: Json;
  // Results that differ from `result`, by audit ID.
  results: Record<string, Json>;
  // The needs list: its audit steps name the step each project's audit is on.
  needs: Json;
  // Marks the state as observed, so the UI is read-only while the events stream is not connected.
  observed: boolean;
  // Run Again responses that fail, in order, before one succeeds.
  againFailures: { status: number; error: string }[];
  startUnavailable: boolean;
  // While down, every request and the events stream fail, as they do when Duke is stopped.
  down: boolean;
  stream?: Route;
  // Sends frames on the held events stream, as Duke does, and waits for the browser to connect first.
  emit: (...frames: [string, Json][]) => Promise<void>;
  disconnect: () => Promise<void>;
}

// Live mock: tests change fields between steps, and commit or reconcile update state the way Mentat would.
export async function mockAudit(page: Page, patch: Partial<AuditMock> = {}): Promise<AuditMock> {
  const mock: AuditMock = {
    theme: 'light', workspace: ex.workspaceRecord, creating: null, receipts: {}, scope: needsApproval(), scopeSaved: ex.scopeSaved,
    reviewExpiresAt: '2099-01-01T00:00:00+00:00', review: { dryRun: dryRunRecord, fas: fasRecord }, startAs: ex.auditQueuedPosition, audits: [], result: ex.auditResult, pending: {}, bodies: [],
    apiKey: { set: false, last4: null }, claude: claudeSignedIn, queue: [], logs: {}, campaign: ex.campaignEmpty, results: {}, needs: needsEmpty, observed: false, againFailures: [], startUnavailable: false, down: false,
    emit: async (...frames) => {
      const stream = await held();
      await stream.fulfill({ status: 200, contentType: 'text/event-stream', body: frames.map(([name, data]) => `event: ${name}\ndata: ${JSON.stringify(data)}\n\n`).join('') });
    },
    disconnect: async () => (await held()).abort(),
    ...patch,
  };
  const held = async (): Promise<Route> => {
    await expect.poll(() => mock.stream !== undefined, { timeout: 15_000 }).toBe(true);
    const stream = mock.stream!;
    mock.stream = undefined;
    return stream;
  };
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const method = request.method();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (mock.down) return route.abort();
    // The stream stays open until a test calls emit or disconnect; the browser connects once per page.
    if (path === '/events') {
      mock.stream = route;
      return;
    }
    if (path === '/needs') return route.fulfill({ json: mock.needs });
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (method !== 'GET') mock.bodies.push({ method, path, body });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, projects: [project], tasks: [], settings: { ...snapshot.settings, theme: mock.theme }, ...(mock.observed && { observation: { generation: 'audit-test', observedAt: '2026-01-01T00:00:00+00:00' } }) } });
    if (path === `/projects/${project.id}/workspace`) {
      if (method === 'POST') {
        mock.creating = { operationId };
        mock.receipts[operationId] ??= { operationId, kind: 'workspace.create', status: 'running' };
        return route.fulfill({ status: 202, json: { operationId } });
      }
      return route.fulfill({ json: { workspace: mock.workspace, creating: mock.creating } });
    }
    if (path.startsWith('/operations/')) {
      const receipt = mock.receipts[decodeURIComponent(path.slice('/operations/'.length))];
      return receipt ? route.fulfill({ json: receipt }) : route.fulfill({ status: 404, json: { error: 'Unknown operation' } });
    }
    if (path === `/workspaces/${workspaceId}/scope`) {
      if (method === 'POST') return mock.saveError ? route.fulfill({ status: 500, json: { error: mock.saveError } }) : route.fulfill({ json: mock.scopeSaved });
      return route.fulfill({ json: mock.scope });
    }
    if (path === `/workspaces/${workspaceId}/audits`) return route.fulfill({ json: { audits: mock.audits } });
    if (path === `/campaigns/${ex.campaignOpen.campaignId}`) return route.fulfill({ json: campaignNow(mock) });
    if (path === '/audits' && method === 'POST') {
      if (mock.startUnavailable) {
        mock.startUnavailable = false;
        return route.fulfill({ status: 503, json: { error: 'Duke is busy. Try again.' } });
      }
      // The browser names the audit; the cap is stored only on the responses backend, as Duke stores it.
      const started = { ...mock.startAs, auditId: body.auditId, workspaceId: body.workspaceId, seconds: body.seconds ?? 1800, backend: body.backend, costCap: body.backend === 'responses' ? body.costCap ?? 2 : null };
      mock.audits = [started, ...mock.audits];
      // Duke queues the audit behind the runner; the browser learns of the new entry from a queue event.
      const position = mock.queue.length + 1;
      mock.queue = [...mock.queue, { position, kind: 'audit', ref: body.auditId, label: `/repo-copy-${position}`, local: true, running: false }];
      return route.fulfill({ status: 202, json: started });
    }
    const audit = /^\/audits\/([^/]+)(\/cancel|\/result|\/log|\/again)?$/.exec(path);
    if (audit) {
      const [, id, action] = audit;
      // The result names the audit it was requested for, as Duke's does.
      if (action === '/result') return route.fulfill({ json: resultFor(mock, id) });
      const current = mock.audits.find(item => item.auditId === id);
      if (!current) return route.fulfill({ status: 404, json: { error: 'Unknown audit' } });
      if (action === '/log') {
        // The mock's logs are ASCII, so characters are bytes. Without `after`, the whole log is returned as the tail.
        const text: string = mock.logs[id] ?? current.logTail ?? '';
        const after = new URL(request.url()).searchParams.get('after');
        const done = !['queued', 'running', 'cancel_requested'].includes(current.status);
        return route.fulfill({ json: { text: after === null ? text : text.slice(Number(after)), next: text.length, size: text.length, done } });
      }
      if (action === '/cancel') {
        const canceled = { ...current, status: 'cancel_requested' };
        mock.audits = mock.audits.map(item => item === current ? canceled : item);
        return route.fulfill({ json: canceled });
      }
      if (action === '/again') {
        const failure = mock.againFailures.shift();
        if (failure) return route.fulfill({ status: failure.status, json: { error: failure.error } });
        // Run Again queues the next member of the campaign, as audit.start does, and the browser sees it in the list and the campaign.
        const started: Json = { ...ex.auditAgainQueued, auditId: body.auditId, seconds: body.seconds };
        mock.audits = [started, ...mock.audits];
        mock.campaign = { ...mock.campaign, runs: [...mock.campaign.runs, { auditId: started.auditId, run: started.run, againOf: id, status: 'queued', passed: false, rules: [] }] };
        return route.fulfill({ status: 202, json: started });
      }
      return route.fulfill({ json: current });
    }
    if (path === '/system') return route.fulfill({ json: { apiKey: mock.apiKey, claude: mock.claude, notionToken: { set: false, last4: null }, queue: { length: mock.queue.length } } });
    if (path === '/queue') return route.fulfill({ json: { entries: mock.queue } });
    // Duke answers with the key's status only, never the key.
    if (path === '/settings/api-key') {
      mock.apiKey = method === 'PUT' ? { set: true, last4: body.key.slice(-4) } : { set: false, last4: null };
      return route.fulfill({ json: mock.apiKey });
    }
    // Mentat starts the browser sign-in; the fixture counts it as done, so the next status read shows it.
    if (path === '/settings/claude-sign-in') {
      mock.claude = { ...mock.claude, signedIn: true };
      return route.fulfill({ status: 202, json: { started: true } });
    }
    if (path === '/decisions/prepare') {
      const prepared = body.kind === 'scope.approval' ? scopeReview(mock) : body.kind === 'intent.answers' ? intentReview(body) : ruleReview(body);
      mock.pending[prepared.token] = prepared;
      return route.fulfill({ json: prepared });
    }
    if (path === '/decisions/commit') {
      const prepared = mock.pending[body.token];
      if (!prepared || prepared.requestId !== body.requestId) return route.fulfill({ status: 400, json: { error: 'Unknown review' } });
      delete mock.pending[body.token];
      if (prepared.kind === 'scope.approval') {
        mock.scope = approvedScope();
        return route.fulfill({ json: { entry: ex.scopeApprovalEntry } });
      }
      if (prepared.kind === 'intent.answers') {
        const current = resultFor(mock, prepared.subject.auditId);
        const entry = { ...ex.intentAnswerEntry, subject: prepared.subject, reason: prepared.reason };
        mock.results[prepared.subject.auditId] = { ...current, questions: current.questions.map((item: Json) => item.questionId === prepared.subject.questionId ? { ...item, answer: { status: 'answered', entry, auditId: prepared.subject.auditId } } : item) };
        return route.fulfill({ json: { entry } });
      }
      const decision = { status: prepared.choice, entry: { ...ex.ruleDecisionEntry, choice: prepared.choice, subject: prepared.subject, reason: prepared.reason } };
      const current = resultFor(mock, prepared.subject.auditId);
      mock.results[prepared.subject.auditId] = { ...current, rules: current.rules.map((item: Json) => item.obligationId === prepared.subject.obligationId ? { ...item, decision } : item) };
      return route.fulfill({ json: { entry: decision.entry } });
    }
    if (path === '/decisions/reconcile') {
      if (mock.scope.unknownDecision?.requestId === body.requestId) mock.scope = { ...mock.scope, unknownDecision: undefined };
      mock.result = { ...mock.result, rules: mock.result.rules.map((item: Json) => item.unknownDecision?.requestId === body.requestId
        ? { ...item, unknownDecision: undefined, decision: { status: 'suggest', entry: ex.ruleDecisionEntry } } : item) };
      return route.fulfill({ json: { entry: ex.ruleDecisionEntry } });
    }
    return route.fulfill({ status: 404, json: { error: `Unexpected request: ${method} ${path}` } });
  });
  return mock;
}

// Completes the Audit Copy: the receipt settles, and the workspace record appears on the next refetch.
export function finishCopy(mock: AuditMock) {
  mock.receipts[operationId] = { ...ex.workspaceCreateCompleted.params };
  mock.workspace = ex.workspaceRecord;
  mock.creating = null;
}

// Computes the visible background by compositing each ancestor, including transparent layers.
export async function contrast(locator: Locator) {
  return locator.evaluate(element => {
    const parse = (color: string) => {
      const values = color.match(/[\d.]+/g)?.map(Number);
      if (!values || values.length < 3) throw new Error(`Unsupported computed color: ${color}`);
      return [values[0], values[1], values[2], values[3] ?? 1];
    };
    const over = (front: number[], back: number[]) => {
      const alpha = front[3] + back[3] * (1 - front[3]);
      return [0, 1, 2].map(i => (front[i] * front[3] + back[i] * back[3] * (1 - front[3])) / alpha).concat(alpha);
    };
    const layers: number[][] = [];
    for (let node: Element | null = element; node; node = node.parentElement) layers.push(parse(getComputedStyle(node).backgroundColor));
    const background = layers.reverse().reduce((back, front) => over(front, back), [255, 255, 255, 1]);
    const foreground = over(parse(getComputedStyle(element).color), background);
    const luminance = (rgb: number[]) => rgb.slice(0, 3).map(v => v / 255).map(v => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4).reduce((sum, value, i) => sum + value * [0.2126, 0.7152, 0.0722][i], 0);
    const a = luminance(foreground), b = luminance(background);
    return { ratio: (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05), foreground, background };
  });
}

// Tabs until the target has focus, so keyboard tests never click.
export async function tabTo(page: Page, target: Locator) {
  await expect(target).toBeVisible();
  for (let presses = 0; presses < 150; presses++) {
    if (await target.evaluate(element => element === document.activeElement)) return;
    await page.keyboard.press('Tab');
  }
  await expect(target).toBeFocused();
}

// Opens a closed disclosure by its summary, unless it is already open, so its content can be read and used.
export async function openDisclosure(summary: Locator) {
  const details = summary.locator('xpath=..');
  if (!(await details.evaluate(element => (element as HTMLDetailsElement).open))) await summary.click();
  await expect(details).toHaveJSProperty('open', true);
}
