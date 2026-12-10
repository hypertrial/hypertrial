import { expect, test, type Page, type Locator } from '@playwright/test';
import { deriveNeeds } from '../../packages/server/src/needs.js';
import { snapshot, needsEmpty } from '../fixtures/ui';

// The one task page: its status sentence and action, the decisions it offers, what loads lazily, and its read-only state.
// Every response is a browser double; no verification or agent runs.
type Json = Record<string, any>;

const T = '2026-01-01T00:00:00Z';
const base = 'a'.repeat(40), revision = 'b'.repeat(40), oldRevision = 'c'.repeat(40), digest = 'e'.repeat(64);
const runId = 'f'.repeat(32);
const href = '/projects/p1?view=task&task=t1';
const project: Json = { id: 'p1', name: 'Clamp', path: '/tmp/clamp', branch: 'main', baseRevision: base, createdAt: T, contract: { status: 'approved', digest, claims: [] } };
const passing: Json = {
  status: 'pass', runId, revision, base, contractDigest: digest, qualification: 'qualified', freshness: 'current', eligible: true, accepted: false,
  claims: [{ id: 'c1', statement: 'Clamp respects bounds', assumptions: [], checks: [{ id: 'm', kind: 'behavior', status: 'pass', detail: 'Behavior check passed' }] }],
};
const unconfigured: Json = { status: 'unconfigured', freshness: 'unknown', eligible: false, accepted: false, claims: [] };
const pendingCommand = { id: 'r1', taskId: 't1', title: 'Run tests?', detail: 'Allow command', status: 'pending', kind: 'command' };
const unknownAcceptance = { requestId: 'unknown-1', kind: 'acceptance', choice: 'accept', outcome: 'unknown', target: 'review', subject: { runId, manifest: '4'.repeat(64), revision, scope: { repo: '/tmp/clamp', base, contract_digest: digest }, approval: { repo: '/tmp/clamp', base, contract_digest: digest, approved_at: T } }, subjectDigest: 'subject-digest', expiresAt: '2099-01-01T00:00:00Z' };

function taskWith(status: string, assurance: Json = passing, extra: Json = {}): Json {
  return { id: 't1', projectId: 'p1', title: 'Repair clamp', goal: 'Repair the clamp', backend: 'claude', model: 'claude-haiku-5-5', effort: 'xhigh', status, createdAt: T, updatedAt: T, baseRevision: base, candidateRevision: revision, assurance, ...extra };
}

interface Fixture { task: Json; requests?: Json[]; decisionAttempts?: Json[]; offline?: boolean }

// Serves the task page from `fixture`, which the test may replace between navigations. Every request is recorded.
async function serve(page: Page, fixture: Fixture) {
  const calls: { method: string; path: string; search: string; body?: Json }[] = [];
  let current = fixture;
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    calls.push({ method: request.method(), path, search: url.search, body });
    const task = current.task;
    const detail = { task, messages: [], diff: '--- a/clamp\n+++ b/clamp\n- old\n+ new', requests: current.requests ?? [], decisionAttempts: current.decisionAttempts ?? [] };
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, projects: [project], tasks: [task], readiness: [], ...(current.offline ? { observation: { generation: 'offline-fixture', observedAt: T } } : {}) } });
    if (path === '/tasks/t1' && url.searchParams.get('view') === 'history') return route.fulfill({ json: detail });
    if (path === '/tasks/t1') return route.fulfill({ json: detail });
    if (path === '/tasks/t1/changes') return route.fulfill({ json: { diff: detail.diff, revision } });
    if (path === '/tasks/t1/log') return route.fulfill({ json: { messages: [{ id: 'm1', role: 'assistant', text: 'Working on the clamp', createdAt: T }], nextBefore: null } });
    if (path === '/tasks/t1/evidence') return route.fulfill({ json: { taskId: 't1', runId, revision, status: 'unavailable' } });
    if (path === '/decisions/prepare') return route.fulfill({ json: prepared(body) });
    if (path === '/decisions/commit') return route.fulfill({ json: { entry: { requestId: body.requestId } } });
    if (path === '/decisions/reconcile') return route.fulfill({ json: { entry: null } });
    if (path.startsWith('/tasks/t1/requests/')) return route.fulfill({ json: {} });
    return route.fulfill({ status: 404, json: { error: 'Unexpected fixture request' } });
  });
  return { calls, set(next: Fixture) { current = next; } };
}

// The prepared decision the server returns; the request ID and token name the kind and choice so the commit can be checked.
function prepared(body: Json): Json {
  const choice = body.kind === 'acceptance' ? 'accept' : body.action;
  const subject = { runId, manifest: '4'.repeat(64), revision, scope: { repo: '/tmp/clamp', base, contract_digest: digest }, approval: { repo: '/tmp/clamp', base, contract_digest: digest, approved_at: T } };
  return { token: `token-${choice}`, requestId: `request-${choice}`, kind: body.kind === 'acceptance' ? 'acceptance' : 'review', choice, subjectDigest: 'subject-digest', subject,
    detail: 'Review the candidate before it is recorded.', ...(body.reason ? { reason: body.reason } : {}), expiresAt: '2099-01-01T00:00:00Z' };
}

const posts = (calls: { method: string; path: string; body?: Json }[]) => calls.filter(call => call.method !== 'GET').map(({ path, body }) => ({ path, body }));
// The task page's own reads: the summary, the diff, the log and the history. App-level reads are not counted.
const reads = (calls: { method: string; path: string; search: string }[]) => calls.filter(call => call.method === 'GET' && call.path.startsWith('/tasks/t1')).map(call => call.path + call.search);
const status = (page: Page) => page.locator('.task-page .project-status');
const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });

// (a) The status sentence and its action, and the needs item the server derives for the same task.

const scenarios = [
  { name: 'running', fixture: { task: taskWith('running', unconfigured) }, sentence: 'The agent is working on this change.', action: undefined, needs: [] },
  { name: 'waiting on an agent request', fixture: { task: taskWith('waiting', unconfigured), requests: [pendingCommand] }, sentence: 'The agent is waiting for your answer.', action: undefined, needs: ['agent-question'] },
  { name: 'interrupted', fixture: { task: taskWith('interrupted', unconfigured) }, sentence: 'The task was interrupted before it finished.', action: 'Recover Task', needs: ['task-interrupted'] },
  { name: 'failed', fixture: { task: taskWith('failed', unconfigured) }, sentence: 'The task failed before it finished.', action: 'Start Follow-Up', needs: ['task-interrupted'] },
  { name: 'checks failed', fixture: { task: taskWith('review', { ...passing, status: 'fail', claims: [{ ...passing.claims[0], checks: [{ id: 'm', kind: 'behavior', status: 'violation', detail: 'Upper bound violated' }] }] }) }, sentence: 'Checks failed on this change.', action: 'Show Checks', needs: ['checks-failed'] },
  { name: 'ready for decision', fixture: { task: taskWith('review', passing) }, sentence: 'This change is ready for your decision.', action: 'Review Acceptance', needs: ['accept-change'] },
  { name: 'deferred', fixture: { task: taskWith('review', { ...passing, review: { status: 'defer' } }) }, sentence: 'This review is deferred.', action: 'Resume Review', needs: [] },
  { name: 'accepted', fixture: { task: taskWith('accepted', { ...passing, accepted: true }) }, sentence: 'You accepted this change.', action: undefined, needs: [] },
  { name: 'stale evidence', fixture: { task: taskWith('review', { ...passing, revision: oldRevision }) }, sentence: 'These checks ran on an earlier change and are out of date.', action: 'Verify Candidate', needs: [] },
  { name: 'unknown acceptance decision', fixture: { task: taskWith('review', passing), decisionAttempts: [unknownAcceptance] }, sentence: 'A decision needs checking. Duke sent it, but Mentat has not confirmed whether it was recorded.', action: undefined, needs: ['decision-unconfirmed'] },
] as const;

for (const scenario of scenarios) {
  test(`status sentence and action for ${scenario.name}, matching the needs item`, async ({ page }) => {
    await serve(page, scenario.fixture);
    await page.goto(href);
    await expect(status(page)).toContainText(scenario.sentence);
    if (scenario.action) await expect(button(status(page), scenario.action)).toBeVisible();
    else await expect(status(page).getByRole('button')).toHaveCount(0);

    // The needs list names this task with the same kind of item the sentence describes, or none where the sentence says nothing is needed.
    const fixture = scenario.fixture as Fixture;
    const unknownDecisions = (fixture.decisionAttempts ?? []).map(item => ({ requestId: item.requestId, kind: item.kind, projectId: 'p1', taskId: 't1' }));
    const derived = deriveNeeds({ projects: [project as any], tasks: [fixture.task as any], requests: (fixture.requests ?? []) as any, unknownDecisions: unknownDecisions as any, readiness: [], reads: {} });
    expect(derived.items.filter(item => item.taskId === 't1').map(item => item.kind)).toEqual(scenario.needs);
  });
}

// (b) Accept, Reject and Decide Later: the row button opens a dialog that prepares, and a second action commits.

test('Accept opens one dialog that prepares the acceptance, shows the summary first and commits after confirmation', async ({ page }) => {
  const api = await serve(page, { task: taskWith('review', passing) });
  await page.goto(href);
  await button(page, 'Accept').click();
  const dialog = page.getByRole('dialog', { name: 'Review Candidate Acceptance' });
  await expect(dialog).toBeVisible();
  expect(posts(api.calls)).toEqual([{ path: '/decisions/prepare', body: { kind: 'acceptance', taskId: 't1' } }]);
  // The plain summary comes first. The digest, the run and the revision wait in the closed Details.
  await expect(dialog.getByRole('heading', { name: 'What You Asked For' })).toBeVisible();
  await expect(dialog.getByText('Clamp respects bounds', { exact: true })).toBeVisible();
  await expect(dialog.getByText(digest, { exact: true })).toBeHidden();
  await expect(dialog.getByText(runId, { exact: true })).toBeHidden();
  await dialog.getByText('Details', { exact: true }).click();
  await expect(dialog.getByText(digest, { exact: true })).toBeVisible();
  await expect(dialog.getByText(runId, { exact: true })).toBeVisible();
  await expect(dialog.getByText(revision, { exact: true })).toBeVisible();
  await button(dialog, 'Accept Candidate').click();
  await expect(dialog).toBeHidden();
  expect(posts(api.calls).slice(1)).toEqual([{ path: '/decisions/commit', body: { requestId: 'request-accept', token: 'token-accept' } }]);
});

// Reject and Decide Later take a reason in a first dialog, then open the review dialog that commits the decision.
for (const [name, action, confirm] of [['Reject', 'reject', 'Reject'], ['Decide Later', 'defer', 'Defer']] as const) {
  test(`${name} takes a reason, prepares the ${action} review, and commits it from the review dialog`, async ({ page }) => {
    const api = await serve(page, { task: taskWith('review', { ...passing, review: { status: 'pending' } }) });
    await page.goto(href);
    await button(page, name).click();
    const reason = page.getByRole('dialog', { name: name === 'Reject' ? 'Reject Evaluation' : 'Decide Later' });
    await expect(button(reason, 'Review Decision')).toBeDisabled();
    await reason.getByLabel('Reason').fill('Clamp still breaks the upper bound');
    await button(reason, 'Review Decision').click();
    expect(posts(api.calls)).toEqual([{ path: '/decisions/prepare', body: { kind: 'review', taskId: 't1', action, reason: 'Clamp still breaks the upper bound' } }]);
    const review = page.getByRole('dialog', { name: 'Review Decision' });
    await expect(review.getByText('Reason: Clamp still breaks the upper bound')).toBeVisible();
    await expect(review.getByText(runId, { exact: true })).toBeHidden();
    await button(review, confirm).click();
    await expect(review).toBeHidden();
    expect(posts(api.calls).slice(1)).toEqual([{ path: '/decisions/commit', body: { requestId: `request-${action}`, token: `token-${action}` } }]);
  });
}

// (c) Machine detail is requested only when its disclosure opens.

test('the diff, the execution log and the history are requested only when their disclosures open', async ({ page }) => {
  const api = await serve(page, { task: taskWith('review', passing) });
  await page.goto(href);
  await expect(page.getByRole('heading', { level: 1, name: 'Repair clamp', exact: true })).toBeVisible();
  expect(reads(api.calls)).toEqual(['/tasks/t1?view=summary']);

  await page.getByText('Show Changes', { exact: true }).click();
  await expect(page.locator('pre.diff')).toContainText('+ new');
  expect(reads(api.calls)).toContain(`/tasks/t1/changes?revision=${revision}`);
  expect(reads(api.calls).filter(path => path.includes('/log') || path.includes('view=history'))).toEqual([]);

  await page.locator('.task-page > details > summary').click();
  expect(reads(api.calls).filter(path => path.includes('/log') || path.includes('view=history'))).toEqual([]);
  await page.getByText('Execution Log', { exact: true }).click();
  await expect(page.locator('.message-body').getByText('Working on the clamp')).toBeVisible();
  expect(reads(api.calls)).toContain('/tasks/t1/log');
  expect(reads(api.calls).filter(path => path.includes('view=history'))).toEqual([]);

  await page.getByText('History', { exact: true }).click();
  await expect(page.locator('ul.console-list li', { hasText: 'Candidate ready' }).first()).toBeVisible();
  expect(reads(api.calls)).toContain('/tasks/t1?view=history');
});

// (d) Answering an agent request sends the existing request decision.

test('approving an agent request sends its decision to the request route', async ({ page }) => {
  const api = await serve(page, { task: taskWith('waiting', unconfigured), requests: [pendingCommand] });
  await page.goto(href);
  await button(page, 'Approve').click();
  await expect.poll(() => posts(api.calls)).toEqual([{ path: '/tasks/t1/requests/r1', body: { decision: 'approved' } }]);
});

test('answering an agent question sends each answer under its question ID', async ({ page }) => {
  const question = { id: 'r2', taskId: 't1', title: 'Which target?', detail: 'Pick one', status: 'pending', kind: 'question', questions: [{ id: 'q1', question: 'Target', options: [{ id: 'a', label: 'Alpha' }] }] };
  const api = await serve(page, { task: taskWith('waiting', unconfigured), requests: [question] });
  await page.goto(href);
  await expect(button(page, 'Send Answer')).toBeDisabled();
  await page.getByLabel('Target').selectOption('a');
  await button(page, 'Send Answer').click();
  await expect.poll(() => posts(api.calls)).toEqual([{ path: '/tasks/t1/requests/r2', body: { decision: 'approved', answers: { q1: 'a' } } }]);
});

// (e) Offline or read-only: every button on the page is disabled.

const offlineStates = [
  { name: 'ready for decision', fixture: { task: taskWith('review', { ...passing, review: { status: 'pending' } }), offline: true }, expected: ['Accept', 'Reject', 'Decide Later', 'Review Acceptance', 'Verify Candidate', 'Export Evidence', 'Start Follow-Up', 'Archive'] },
  { name: 'waiting with a request', fixture: { task: taskWith('waiting', unconfigured), requests: [pendingCommand], offline: true }, expected: ['Approve', 'Decline', 'Interrupt', 'Send Direction'] },
  { name: 'interrupted', fixture: { task: taskWith('interrupted', unconfigured), offline: true }, expected: ['Recover Task'] },
  { name: 'accepted and archived', fixture: { task: taskWith('accepted', { ...passing, accepted: true }, { archived: true, worktreePath: '/tmp/preserved' }), offline: true }, expected: ['Unarchive', 'Clean Workspace'] },
] as const;

for (const scenario of offlineStates) {
  test(`offline, every button on the task page is disabled: ${scenario.name}`, async ({ page }) => {
    await serve(page, scenario.fixture as Fixture);
    await page.goto(href);
    await expect(page.getByRole('heading', { level: 1, name: 'Repair clamp', exact: true })).toBeVisible();
    await expect(page.getByText('Live Updates Unavailable', { exact: true })).toBeVisible();
    // Open each disclosure so the controls inside them are on screen too.
    await page.locator('.task-page > details > summary').click();
    await page.locator('#task-checks > details > summary').click();
    for (const name of scenario.expected) await expect(page.getByRole('button', { name, exact: true }).first()).toBeDisabled();
    // A button that is still enabled offline is a write control left on, which this test reports by name.
    const enabled = await page.locator('.task-page button:not([disabled])').evaluateAll(nodes => nodes.filter(node => (node as HTMLElement).offsetParent !== null).map(node => (node.textContent ?? '').trim()));
    expect(enabled, 'buttons still enabled while offline').toEqual([]);
  });
}

test('offline, New Task on the project page is disabled', async ({ page }) => {
  await serve(page, { task: taskWith('review', passing), offline: true });
  await page.goto('/projects/p1');
  await expect(page.getByText('Live Updates Unavailable', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'New Task', exact: true })).toBeDisabled();
});

// (f) An unknown acceptance decision: the unconfirmed notice, and Check Decision Receipt instead of Accept.

test('an unknown acceptance decision shows the unconfirmed notice with Check Decision Receipt and no enabled Accept', async ({ page }) => {
  const api = await serve(page, { task: taskWith('review', passing), decisionAttempts: [unknownAcceptance] });
  await page.goto(href);
  await expect(status(page)).toContainText('A decision needs checking.');
  await expect(page.getByRole('heading', { name: 'Review Candidate Acceptance' })).toHaveCount(0);
  const notice = page.locator('.task-page .notice', { hasText: 'Decision outcome unknown' });
  await expect(notice).toBeVisible();
  await expect(button(page, 'Review Acceptance')).toHaveCount(0);
  await expect(button(page, 'Accept')).not.toBeEnabled();
  await button(notice, 'Check Decision Receipt').click();
  await expect.poll(() => posts(api.calls)).toEqual([{ path: '/decisions/reconcile', body: { requestId: 'unknown-1' } }]);
});
