import { expect, test } from '@playwright/test';
import { base, mock, project, snapshot, task } from '../fixtures/ui';

test('checks the exact Docker scope before approving and running a baseline', async ({ page }) => {
 await page.setViewportSize({ width: 320, height: 640 });
 const digest = 'contract-digest';
 let approved = false, checks = 0, baselineBody: unknown;
 let baselineCreated = false;
 let releaseSecondCheck!: () => void;
 const secondCheck = new Promise<void>(resolve => { releaseSecondCheck = resolve; });
 const baseline = { ...task, id: 'baseline', model: 'Mentat', title: 'Check baseline', baseRevision: base, candidateRevision: base,
  assurance: { ...task.assurance, status: 'fail', revision: base, freshness: 'current', contractDigest: digest } };
 await page.route('**/api/v1/**', async route => {
  const path = new URL(route.request().url()).pathname;
  if (path.endsWith('/events')) return route.abort();
  if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
  if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, projects: [{ ...project, contract: { ...project.contract, digest, status: approved ? 'approved' : 'needs-approval' } }], tasks: baselineCreated ? [task, baseline] : [task] } });
  if (path.endsWith('/readiness')) {
   checks++;
   if (checks === 2) await secondCheck;
   return route.fulfill({ json: { status: checks === 1 ? 'blocked' : 'ready', base: checks === 2 ? 'stale-base' : base, digest, runner: 'docker', detail: checks === 1 ? 'Mentat image is missing; install it locally.' : 'Mentat is available.' } });
  }
  if (path.endsWith('/decisions/prepare')) return route.fulfill({ json: { token: 'token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: project.path, base, runner: 'docker', contract_digest: digest }, detail: 'Review scope', expiresAt: '2099-01-01T00:00:00Z', artifacts: [{ path: 'contract.yaml', content: 'contract', truncated: false }] } });
  if (path.endsWith('/decisions/commit')) { approved = true; return route.fulfill({ json: { entry: { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2099-01-01T00:00:00+00:00', kind: 'contract.approval', subject: { repo: project.path, base, runner: 'docker', contract_digest: digest, approved_at: '2099-01-01T00:00:00+00:00' }, subjectDigest: 'approval-digest', choice: 'approve', requestId: 'request-1', actor: 'cockpit_local_operator' } } }); }
  if (path.endsWith('/projects/p1/baseline')) { baselineBody = route.request().postDataJSON(); baselineCreated = true; return route.fulfill({ json: baseline }); }
  if (path.endsWith('/tasks/baseline')) return route.fulfill({ json: { task: baseline, requests: [], messages: [], diff: '' } });
  return route.fulfill({ status: 404, json: { error: 'Unexpected fixture request' } });
 });
 await page.goto('/projects/p1?view=contract&task=t1');
 const run = page.getByRole('button', { name: 'Verify Baseline', exact: true });
 const retry = page.getByRole('button', { name: 'Check Again' });
 await expect(page.getByText('Mentat Readiness: Blocked', { exact: true })).toBeInViewport();
 await expect(page.getByText('Mentat image is missing; install it locally.')).toBeVisible();
 await expect(run).toBeDisabled();
 await retry.click();
 await expect(page.getByText('Mentat Readiness: Checking')).toBeVisible();
 await expect(retry).toBeFocused();
 await expect(retry).toBeDisabled();
 releaseSecondCheck();
 await expect(page.getByText('Readiness did not match the current contract scope. Check again.')).toBeVisible();
 await expect(run).toBeDisabled();
 await expect(retry).toBeFocused();
 await retry.click();
 await expect(page.getByText('Mentat Readiness: Ready')).toBeVisible();
 await expect(run).toBeDisabled();
 await page.getByRole('button', { name: 'Review Contract' }).click();
 await page.getByRole('dialog', { name: 'Review Contract' }).getByRole('button', { name: 'Approve Contract' }).click();
 await expect(run).toBeEnabled();
 expect(checks).toBe(3);
 await run.click();
 expect(baselineBody).toEqual({ base, digest, runner: 'docker' });
 await expect(page).toHaveURL(/view=assurance&task=baseline/);
 await expect(page.locator('.console-signals').getByText('Violation', { exact: true })).toBeVisible();
 await expect(page.locator('.assurance-summary').getByText('current', { exact: true })).toBeVisible();
});

test('keeps a missing digest blocked', async ({ page }) => {
 await mock(page);
 await page.goto('/projects/p1?view=contract&task=t1');
 await expect(page.getByText('The contract digest is unavailable. Inspect the contract again.')).toBeVisible();
 await expect(page.getByRole('button', { name: 'Verify Baseline', exact: true })).toBeDisabled();
});

test('links to an in-flight baseline for the displayed scope', async ({ page }) => {
 const digest = 'contract-digest';
 const baseline = { ...task, id: 'baseline', model: 'Mentat', status: 'verifying' as const, baseRevision: base, candidateRevision: base, baselineScope: { base, digest, runner: 'docker' as const } };
 await mock(page, { ...snapshot, projects: [{ ...project, contract: { ...project.contract, digest } }], tasks: [task, baseline] });
 await page.goto('/projects/p1?view=contract&task=t1');
 await expect(page.getByRole('link', { name: 'View Baseline Verification' })).toHaveAttribute('href', /view=assurance&task=baseline/);
 await expect(page.getByRole('button', { name: 'Verify Baseline', exact: true })).toHaveCount(0);
});

test('resumes the last project, while Back to Board remains on the board', async ({ page }) => {
  await mock(page);
  await page.goto('/projects/p1?view=contract');
  await expect(page.getByRole('heading', { name: 'Contract', exact: true })).toBeVisible();
  await page.goto('/');
  await expect(page).toHaveURL(/\/projects\/p1\?view=operations$/);
  await page.getByRole('link', { name: /Back to Board/ }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByText('Repair clamp', { exact: true })).toBeVisible();
});

test('keeps the selected task in project context across views', async ({ page }) => {
  const otherTask = { ...task, id: 't2', title: 'Second task', updatedAt: '2026-01-02T00:00:00Z' };
  await mock(page, { ...snapshot, tasks: [task, otherTask] });
  await page.goto('/projects/p1?view=operations&task=t1');
  await expect(page.locator('.console-task-picker select')).toHaveValue('t1');
  await page.getByRole('link', { name: 'Changes', exact: true }).click();
  await expect(page).toHaveURL(/view=changes&task=t1/);
  await page.locator('.console-task-picker select').selectOption('t2');
  await page.getByRole('link', { name: 'Assurance', exact: true }).click();
  await expect(page).toHaveURL(/view=assurance&task=t2/);
  await expect(page.locator('.console-task-picker select')).toHaveValue('t2');
});

test('claim conditions and expectations remain readable at 320px without page overflow', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await mock(page, { ...snapshot, projects: [{ ...project, contract: { ...project.contract, claims: [
    { id: 'c1', statement: 'The result preserves values within the permitted bounds.', assumptions: ['The input is within the permitted bounds.'], plannedChecks: ['behavior'] },
  ] } }] });
  await page.goto('/projects/p1');
  await page.getByText('Claim 1', { exact: true }).click();
  await expect(page.getByText('Given', { exact: true })).toBeVisible();
  await expect(page.getByText('Condition 1.1', { exact: true }).locator('..')).toBeVisible();
  await expect(page.getByText('Expect', { exact: true })).toBeVisible();
  await expect(page.locator('.contract-statement')).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
});

test('disables a pending approval when the project scope changes during preparation', async ({ page }) => {
  let changed = false;
  let approvals = 0;
  const pending = { ...project, contract: { ...project.contract, status: 'needs-approval', digest: 'old-digest' } };
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, projects: [{ ...pending, contract: { ...pending.contract, digest: changed ? 'new-digest' : 'old-digest' } }] } });
    if (path.endsWith('/decisions/prepare')) {
      changed = true;
      return route.fulfill({ json: { token: 'old-token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: project.path, base, runner: 'docker', contract_digest: 'old-digest' }, detail: 'Review scope', expiresAt: '2099-01-01T00:00:00Z', artifacts: [] } });
    }
    if (path.endsWith('/decisions/commit')) { approvals++; return route.fulfill({ json: { entry: { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2099-01-01T00:00:00+00:00', kind: 'contract.approval', subject: { repo: project.path, base, runner: 'docker', contract_digest: 'old-digest', approved_at: '2099-01-01T00:00:00+00:00' }, subjectDigest: 'approval-digest', choice: 'approve', requestId: 'request-1', actor: 'cockpit_local_operator' } } }); }
    return route.fulfill({ status: 400, json: { error: 'Unexpected request' } });
  });
  await page.goto('/projects/p1');
  await page.getByRole('button', { name: 'Review Contract' }).click();
  const dialog = page.getByRole('dialog', { name: 'Review Contract' });
  await expect(dialog.getByText('This review no longer matches the current scope. Close it and review again.')).toBeVisible();
  await expect(dialog.getByRole('button', { name: 'Approve Contract' })).toBeDisabled();
  expect(approvals).toBe(0);
});

test('retains immutable evidence while live applicability becomes unknown', async ({ page }) => {
 const runId = 'd'.repeat(32);
 const active = { ...task, assurance: { ...task.assurance, runId, status:'pass', revision:task.candidateRevision, freshness:'current', eligible:true } };
 let disconnected = false;
 await page.addInitScript(() => {
  class FixtureEvents {
   onopen?: () => void;
   onmessage?: () => void;
   onerror?: () => void;
   constructor() {
    window.addEventListener('cockpit-test-refresh', () => this.onmessage?.());
    window.addEventListener('cockpit-test-disconnect', () => this.onerror?.());
    setTimeout(() => this.onopen?.(), 0);
   }
   close() {}
  }
  Object.defineProperty(window,'EventSource',{ value:FixtureEvents });
 });
 await page.route('**/api/v1/**', async route => {
  const path = new URL(route.request().url()).pathname;
  if (path.endsWith('/session')) return route.fulfill({json:{csrfToken:'test-token'}});
  if (path.endsWith('/state')) return route.fulfill({json:{
   ...snapshot, revision:disconnected ? 2 : 1, observation:{generation:'test',observedAt:task.updatedAt}, tasks:[active],
  }});
  if (path.endsWith('/evidence')) return route.fulfill({json:{
   taskId:task.id, runId, revision:task.candidateRevision, status:disconnected ? 'unavailable' : 'available',
   ...(!disconnected ? {assurance:active.assurance, record:{status:'pass',artifactNames:['verified-result.json']}} : {}),
  }});
  if (path.endsWith('/tasks/t1')) return route.fulfill({json:{task:active,requests:[],messages:[],diff:''}});
  return route.fulfill({status:404,json:{error:'Unexpected fixture request'}});
 });
 await page.goto('/projects/p1?view=assurance&task=t1');
 await page.getByText('Evidence Provenance',{exact:true}).click();
 await expect(page.getByText('Established for Acceptance',{exact:true})).toBeVisible();
 await expect(page.getByText('verified-result.json',{exact:true})).toBeVisible();
 await page.evaluate(() => window.dispatchEvent(new Event('cockpit-test-disconnect')));
 await expect(page.getByText('Live Updates Unavailable',{exact:true})).toBeVisible();
 await expect(page.getByText('Established for Acceptance',{exact:true})).toHaveCount(0);
 await expect(page.locator('.assurance-summary').getByText('Yes',{exact:true})).toHaveCount(0);
 await expect(page.locator('.assurance-summary').locator('strong').filter({hasText:/^unknown$/i})).toHaveCount(2);
 await expect(page.getByText('verified-result.json',{exact:true})).toBeVisible();
 disconnected = true;
 const refreshed = page.waitForResponse('**/tasks/t1/evidence');
 await page.evaluate(() => window.dispatchEvent(new Event('cockpit-test-refresh')));
 await refreshed;
 await expect(page.getByText('Last Observed · Currently Unavailable',{exact:true})).toBeVisible();
 await expect(page.getByText('verified-result.json',{exact:true})).toBeVisible();
});

test('restores live observation after the first reconnect snapshot fails', async ({ page }) => {
 let failSnapshot = false;
 await page.addInitScript(() => {
  class FixtureEvents {
   onopen?: () => void;
   onmessage?: () => void;
   constructor() {
    window.addEventListener('cockpit-test-open', () => this.onopen?.());
    window.addEventListener('cockpit-test-refresh', () => this.onmessage?.());
   }
   close() {}
  }
  Object.defineProperty(window, 'EventSource', { value: FixtureEvents });
 });
 await mock(page, { ...snapshot, observation:{generation:'service-generation',observedAt:task.updatedAt} });
 await page.route('**/api/v1/state*', route => failSnapshot
  ? route.fulfill({status:503,json:{error:'Snapshot unavailable'}})
  : route.fallback());
 await page.goto('/projects/p1?view=contract');
 await expect(page.getByText('Live Updates Unavailable',{exact:true})).toBeVisible();
 failSnapshot = true;
 const unavailable = page.waitForResponse(response => new URL(response.url()).pathname.endsWith('/api/v1/state') && response.status() === 503);
 await page.evaluate(() => window.dispatchEvent(new Event('cockpit-test-open')));
 await unavailable;
 const banner = page.getByText('Workspace data may be stale.');
 await expect(banner).toBeVisible();
 failSnapshot = false;
 await page.evaluate(() => window.dispatchEvent(new Event('cockpit-test-refresh')));
 await expect(banner).toHaveCount(0);
 await expect(page.getByText('Live Updates Unavailable',{exact:true})).toHaveCount(0);
});

test('keeps current task scope available during long reviews and readable at 320px', async ({ page }) => {
 const runId = 'd'.repeat(32);
 const active = { ...task, assurance: { ...task.assurance, runId } };
 await mock(page, { ...snapshot, tasks: [active] });
 await page.setViewportSize({ width: 1280, height: 900 });
 await page.goto('/projects/p1?view=assurance&task=t1&run=older-run');
 const scope = page.getByLabel('Current task scope');
 await expect(scope.getByText('Current Task Scope', { exact: true })).toBeVisible();
 await expect(scope.getByTitle(`${project.name} · ${project.path}`)).toHaveText(project.name);
 await expect(scope.getByTitle(base)).toHaveText(base.slice(0, 9));
 await expect(scope.getByTitle(task.candidateRevision)).toHaveText(task.candidateRevision.slice(0, 9));
 await expect(scope.getByTitle(runId)).toHaveText(runId.slice(0, 9));
 await expect(scope.getByTitle('older-run')).toHaveText('older-run');
 const disclosure = scope.locator('details');
 await disclosure.locator('summary').focus();
 await page.keyboard.press('Enter');
 for (const value of [project.path, base, task.candidateRevision, runId, 'older-run']) {
  await expect(disclosure.getByText(value, { exact: value !== project.path })).toBeVisible();
 }
 await page.keyboard.press('Enter');
 await page.locator('.console-content').evaluate(element => { const filler = document.createElement('div'); filler.style.height = '2000px'; element.append(filler); });
 await page.locator('.project-console').evaluate(element => { element.scrollTop = 1000; });
 expect(await scope.evaluate(element => element.getBoundingClientRect().top)).toBeGreaterThanOrEqual(0);
 expect(await scope.evaluate(element => element.getBoundingClientRect().top)).toBeLessThan(200);
 await page.getByRole('link', { name: 'Changes', exact: true }).click();
 await expect(scope.getByTitle(runId)).toBeVisible();
 await page.setViewportSize({ width: 320, height: 800 });
 await expect(scope.getByTitle(runId)).toBeVisible();
 await disclosure.locator('summary').focus();
 await page.keyboard.press('Enter');
 await expect(disclosure.getByText(runId, { exact: true })).toBeVisible();
 expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);

 await page.setViewportSize({ width: 1280, height: 680 });
 const sticky = page.locator('.console-sticky');
 await expect(sticky).toHaveCSS('position', 'static');
 await page.getByRole('link', { name: 'Operations', exact: true }).click();
 await expect(sticky).toHaveCSS('position', 'sticky');
});

test('an unconfirmed approval is checked with Mentat instead of approved again', async ({ page }) => {
 let unknown = true, reconcileBody: unknown, reviews = 0;
 const contract = { ...project.contract, digest: 'contract-digest', status: 'needs-approval' };
 await page.route('**/api/v1/**', async route => {
  const path = new URL(route.request().url()).pathname;
  if (path.endsWith('/events')) return route.abort();
  if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
  if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, projects: [{ ...project, contract, ...(unknown ? { unknownDecision: { requestId: 'unknown-request' } } : {}) }], tasks: [task] } });
  if (path.endsWith('/readiness')) return route.fulfill({ json: { status: 'ready', base, digest: 'contract-digest', runner: 'docker', detail: 'Mentat is available.' } });
  if (path.endsWith('/decisions/prepare')) { reviews++; return route.fulfill({ json: { token: 'token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: project.path, base, runner: 'docker', contract_digest: 'contract-digest' }, detail: 'Review scope', expiresAt: '2099-01-01T00:00:00Z', artifacts: [] } }); }
  if (path.endsWith('/decisions/reconcile')) { reconcileBody = route.request().postDataJSON(); unknown = false; return route.fulfill({ json: { entry: { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2099-01-01T00:00:00Z', kind: 'contract.approval', subject: contract, subjectDigest: 'approval-digest', choice: 'approve', requestId: 'unknown-request', actor: 'cockpit_local_operator' } } }); }
  return route.fulfill({ status: 404, json: { error: 'Unexpected fixture request' } });
 });
 await page.goto('/projects/p1?view=contract');
 await expect(page.getByText('Approval Unconfirmed', { exact: true })).toBeVisible();
 const review = page.getByRole('button', { name: 'Review Contract', exact: true });
 await expect(review).toBeDisabled();
 await page.getByRole('button', { name: 'Check Decision', exact: true }).click();
 await expect(page.getByText('Approval Unconfirmed', { exact: true })).toHaveCount(0);
 expect(reconcileBody).toEqual({ requestId: 'unknown-request' });
 expect(reviews).toBe(0);
});

test('a host approval asks for consent, and an unconfirmed commit is checked instead of approved again', async ({ page }) => {
 let unknown = false, commits = 0, prepareBody: unknown, reconcileBody: unknown;
 const contract = { ...project.contract, digest: 'contract-digest', status: 'needs-approval', runner: 'host' };
 await page.route('**/api/v1/**', async route => {
  const path = new URL(route.request().url()).pathname;
  if (path.endsWith('/events')) return route.abort();
  if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
  if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, projects: [{ ...project, contract, ...(unknown ? { unknownDecision: { requestId: 'request-1' } } : {}) }], tasks: [task] } });
  if (path.endsWith('/decisions/prepare')) { prepareBody = route.request().postDataJSON(); return route.fulfill({ json: { token: 'token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: project.path, base: project.baseRevision, runner: 'host', contract_digest: 'contract-digest' }, detail: 'Review scope', expiresAt: '2099-01-01T00:00:00Z', artifacts: [{ path: 'contract.json', content: '{}' }] } }); }
  if (path.endsWith('/decisions/commit')) { commits++; unknown = true; return route.fulfill({ status: 409, json: { error: 'This decision was sent but its outcome is unknown. Check Decision to learn whether Mentat recorded it.' } }); }
  if (path.endsWith('/decisions/reconcile')) { reconcileBody = route.request().postDataJSON(); unknown = false; return route.fulfill({ json: { entry: { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2099-01-01T00:00:00Z', kind: 'contract.approval', subject: contract, subjectDigest: 'approval-digest', choice: 'approve', requestId: 'request-1', actor: 'cockpit_local_operator' } } }); }
  return route.fulfill({ status: 404, json: { error: 'Unexpected fixture request' } });
 });
 await page.goto('/projects/p1?view=contract');
 await page.getByRole('button', { name: 'Review Contract', exact: true }).click();
 const consent = page.getByRole('dialog', { name: 'Review on This Host?' });
 await expect(consent).toContainText(project.baseRevision);
 await consent.getByRole('button', { name: 'Continue on This Host' }).click();
 await page.getByRole('dialog', { name: 'Review Contract' }).getByRole('button', { name: 'Approve Contract' }).click();
 await expect(page.getByRole('dialog', { name: 'Review Contract' })).toHaveCount(0);
 await expect(page.getByText('Approval Unconfirmed', { exact: true })).toBeVisible();
 await page.getByRole('button', { name: 'Check Decision', exact: true }).click();
 await expect(page.getByText('Approval Unconfirmed', { exact: true })).toHaveCount(0);
 expect(prepareBody).toMatchObject({ kind: 'contract.approval', hostConsent: true, revision: project.baseRevision });
 expect(commits).toBe(1);
 expect(reconcileBody).toEqual({ requestId: 'request-1' });
});
