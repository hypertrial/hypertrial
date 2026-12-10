import { expect, test, type Locator, type Page } from '@playwright/test';
import { ex } from '../fixtures/audit';
import { claimsWith } from '../fixtures/claims';
import { base, changed, changedDigest, firstApproval, firstDigest, projectWith } from '../fixtures/contract-review';
import { snapshot, needsEmpty } from '../fixtures/ui';

// The one Project Rules page: its status sentence and action for each state, the approval dialog, what changed, what
// loads lazily, and its read-only state. Every response is a browser double.
type Json = Record<string, any>;

const rulesPage = '/projects/p1?view=rules';
const T = '2026-01-01T00:00:00Z';
const requirementsReply = { projectId: 'p1', base, status: 'available', unmatchedClaims: [], requirements: [] };

interface Fixture { project: Json; changes?: Json; openspec?: Json; offline?: boolean }

// Serves the rules page from `fixture`, which the test may replace between navigations. Every request is recorded.
async function serve(page: Page, fixture: Fixture) {
  const calls: { method: string; path: string; search: string; body?: Json }[] = [];
  let current = fixture;
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    calls.push({ method: request.method(), path, search: url.search, body });
    const project = current.project;
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, projects: [project], tasks: [], readiness: [], ...(current.offline ? { observation: { generation: 'offline-fixture', observedAt: T } } : {}) } });
    if (path === '/projects/p1/readiness') return route.fulfill({ json: { status: 'ready', base, digest: project.contract.digest, detail: 'Docker verification is ready.' } });
    if (path === '/projects/p1/contract/changes') return route.fulfill({ json: current.changes ?? changed });
    if (path === '/projects/p1/openspec') return route.fulfill({ json: current.openspec ?? ex.openspecDraft });
    if (path === '/projects/p1/requirements') return route.fulfill({ json: requirementsReply });
    if (path === '/projects/p1/claims') return route.fulfill({ json: claimsWith() });
    if (path === '/decisions/prepare') return route.fulfill({ json: prepared(body) });
    if (path === '/decisions/commit') return route.fulfill({ json: { entry: { requestId: body.requestId } } });
    if (path === '/decisions/reconcile') return route.fulfill({ json: { entry: { requestId: body.requestId } } });
    return route.fulfill({ status: 404, json: { error: 'Unexpected fixture request' } });
  });
  return { calls, set(next: Fixture) { current = next; } };
}

// The approval the server prepares: one committed input, so the dialog is complete and can be approved.
function prepared(body: Json): Json {
  return {
    token: 'token-approve', requestId: 'request-approve', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest',
    subject: { repo: '/repo/exchange', base, contract_digest: changedDigest }, detail: 'Review the rules before they are approved.',
    artifacts: [{ path: 'contract.json', content: '{"claims":[]}', truncated: false }], expiresAt: '2099-01-01T00:00:00Z',
  };
}

const posts = (calls: { method: string; path: string; body?: Json }[]) => calls.filter(call => call.method !== 'GET').map(({ path, body }) => ({ path, body }));
const statusLine = (page: Page) => page.getByRole('main').getByRole('status').filter({ hasText: /approved|approval|rules|changed|Rules/ }).first();
const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const approve = (page: Page) => button(page, 'Approve Project Rules');
// The page's own Details holds the digest, the Docker baseline, the rule identifiers and the recorded requirements.
const openRulesDetails = (page: Page) => page.locator('section.console-content > details > summary', { hasText: 'Details' }).click();
const changedDetails = (page: Page) => page.locator('section.contract-review > details > summary', { hasText: 'Details' });

// (g) The status sentence and action for each state of the rules.

const project = (status: 'approved' | 'needs-approval' | 'unconfigured' | 'error', digest = changedDigest): Json => projectWith(status === 'error' ? 'approved' : status, digest) as Json;

test('an approved project says its rules are approved, and offers no approval', async ({ page }) => {
  await serve(page, { project: project('approved') });
  await page.goto(rulesPage);
  await expect(statusLine(page)).toHaveText('These rules are approved.');
  await expect(approve(page)).toHaveCount(0);
});

test('a first approval says no rules were approved before, and offers Approve Project Rules', async ({ page }) => {
  await serve(page, { project: project('needs-approval', firstDigest), changes: firstApproval });
  await page.goto(rulesPage);
  await expect(statusLine(page)).toHaveText('These rules have not been approved yet.');
  await expect(approve(page)).toBeEnabled();
});

test('changed rules say how many rules changed, and offer Approve Project Rules', async ({ page }) => {
  await serve(page, { project: project('needs-approval') });
  await page.goto(rulesPage);
  await expect(statusLine(page)).toHaveText('3 rules changed since you last approved.');
  await expect(approve(page)).toBeEnabled();
});

test('an unconfirmed approval keeps its status, offers no approval, and offers Check Decision', async ({ page }) => {
  const unknownProject = { ...project('needs-approval'), unknownDecision: { requestId: 'unknown-approval' } };
  await serve(page, { project: unknownProject });
  await page.goto(rulesPage);
  await expect(statusLine(page)).toHaveText('3 rules changed since you last approved.');
  await expect(approve(page)).toHaveCount(0);
  await expect(page.getByText('Approval Unconfirmed', { exact: true })).toBeVisible();
  await expect(button(page, 'Check Decision')).toBeEnabled();
});

test('an unconfigured project says there are no rules yet, and offers the OpenSpec draft as its action', async ({ page }) => {
  await serve(page, { project: project('unconfigured') });
  await page.goto(rulesPage);
  await expect(statusLine(page)).toHaveText('There are no project rules yet.');
  await expect(approve(page)).toHaveCount(0);
  await expect(button(page, 'Draft Claims from OpenSpec')).toHaveClass(/\bprimary\b/);
});

test('a project whose rules cannot be read says so, and offers no approval', async ({ page }) => {
  await serve(page, { project: { ...project('approved'), contract: { status: 'error', claims: [], detail: 'The contract file is not valid JSON.' } } });
  await page.goto(rulesPage);
  await expect(statusLine(page)).toHaveText('The project rules could not be read.');
  await expect(approve(page)).toHaveCount(0);
  await expect(page.locator('.notice', { hasText: 'The contract file is not valid JSON.' })).toBeVisible();
});

// (h) Approve Project Rules opens one dialog that prepares, shows the plain summary first, and commits after confirmation.

test('Approve Project Rules opens one dialog with the plain summary first, then prepares and commits the approval', async ({ page }) => {
  const api = await serve(page, { project: project('needs-approval') });
  await page.goto(rulesPage);
  await approve(page).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Project Rules' });
  await expect(dialog).toBeVisible();
  expect(posts(api.calls)).toEqual([{ path: '/decisions/prepare', body: { kind: 'contract.approval', projectId: 'p1' } }]);
  await expect(dialog.getByText('Exchange has 1 rule.', { exact: true })).toBeVisible();
  await expect(dialog.getByText('A rule was changed: Changed example statement', { exact: true })).toBeVisible();
  // Machine facts stay in the closed Details until someone opens them.
  await expect(dialog.getByText(changedDigest, { exact: true })).toBeHidden();
  await dialog.getByText('Details', { exact: true }).click();
  await expect(dialog.getByText(changedDigest, { exact: true })).toBeVisible();
  await button(dialog, 'Approve Project Rules').click();
  await expect(dialog).toBeHidden();
  expect(posts(api.calls).slice(1)).toEqual([{ path: '/decisions/commit', body: { requestId: 'request-approve', token: 'token-approve' } }]);
});

// (i) Changed rules are sentences; the raw before and after JSON is only inside Details.

test('changed rules read as sentences, and their raw JSON appears only inside Details', async ({ page }) => {
  await serve(page, { project: project('needs-approval') });
  await page.goto(rulesPage);
  const changes = page.locator('section.contract-review');
  await expect(changes.getByRole('heading', { name: 'Changed Since Last Approval', exact: true })).toBeVisible();
  for (const sentence of ['A rule was changed: Changed example statement', 'A rule was added: Added claim statement', 'A rule was removed: Retired claim statement']) {
    await expect(changes.getByText(sentence, { exact: true })).toBeVisible();
  }
  const removedJson = changes.locator('pre', { hasText: '"statement": "Retired claim statement"' });
  await expect(removedJson).toBeHidden();
  await changedDetails(page).click();
  await changes.locator('details', { has: page.locator('summary', { hasText: 'Rules Removed · 1' }) }).last().locator('summary').click();
  await expect(removedJson).toBeVisible();
});

// (j) Recorded Requirements are requested only when the rules Details is open.

test('Recorded Requirements are not requested until the rules Details opens', async ({ page }) => {
  const api = await serve(page, { project: project('approved') });
  await page.goto(rulesPage);
  await expect(page.getByRole('heading', { name: 'Rules', exact: true })).toBeVisible();
  expect(api.calls.filter(call => call.path === '/projects/p1/requirements')).toEqual([]);
  await expect(page.getByRole('heading', { name: 'Recorded Requirements', exact: true })).toHaveCount(0);
  await openRulesDetails(page);
  await expect(page.getByRole('heading', { name: 'Recorded Requirements', exact: true })).toBeVisible();
  await expect.poll(() => api.calls.filter(call => call.path === '/projects/p1/requirements').map(call => call.search)).toEqual([`?base=${base}`]);
});

// (k) Offline or read-only: the approval, the baseline, the OpenSpec draft and Check Decision are all disabled.

test('offline, Approve Project Rules is disabled', async ({ page }) => {
  await serve(page, { project: project('needs-approval'), offline: true });
  await page.goto(rulesPage);
  await expect(page.getByText('Live Updates Unavailable', { exact: true })).toBeVisible();
  await expect(approve(page)).toBeDisabled();
});

test('offline, Verify Baseline and Check Again are disabled on an approved project', async ({ page }) => {
  await serve(page, { project: project('approved'), offline: true });
  await page.goto(rulesPage);
  await openRulesDetails(page);
  await expect(button(page, 'Verify Baseline')).toBeDisabled();
  await expect(button(page, 'Check Again')).toBeDisabled();
});

test('offline, the OpenSpec draft is disabled, both as the primary action and in its disclosure', async ({ page }) => {
  await serve(page, { project: project('unconfigured'), offline: true });
  await page.goto(rulesPage);
  await expect(button(page, 'Draft Claims from OpenSpec')).toBeDisabled();
  await serve(page, { project: project('approved'), offline: true });
  await page.goto(rulesPage);
  await page.locator('summary', { hasText: 'Draft Rules from OpenSpec' }).click();
  await expect(button(page, 'Draft Claims from OpenSpec')).toBeDisabled();
});

test('offline, an unconfirmed approval offers Check Decision disabled', async ({ page }) => {
  await serve(page, { project: { ...project('needs-approval'), unknownDecision: { requestId: 'unknown-approval' } }, offline: true });
  await page.goto(rulesPage);
  await expect(button(page, 'Check Decision')).toBeDisabled();
  await expect(approve(page)).toHaveCount(0);
});
