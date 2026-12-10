import { expect, test, type Locator, type Page } from '@playwright/test';
import { approvedScope, audits, auditId, claudeNotSignedIn, contrast, ex, mockAudit, openDisclosure, tabTo, workspaceId } from '../fixtures/audit';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const runLog = (page: Page) => page.getByRole('log', { name: 'Run Log' });
const runText = (page: Page) => runLog(page).evaluate(element => element.textContent);
const queuedStatus = (page: Page, position: number) => page.getByRole('main').getByRole('status').filter({ hasText: `is queued. Position ${position} in the queue. Waiting for the runner.` });
const runRoute = '/projects/p1?view=audit&step=run';
// The run's log, jobs and meter sit in the Details disclosure, which a test opens before it reads them.
const details = (page: Page) => page.locator('summary').filter({ hasText: /^Details$/ }).first();
const openDetails = (page: Page) => openDisclosure(details(page));
const changeLimits = (page: Page) => openDisclosure(page.getByText('Change Limits and Backend', { exact: true }));
const idPattern = /^[0-9a-f]{32}$/;
const savedKey = { set: true, last4: '0001' };
const update = (logBytes: number, status = 'running') => ({ auditId, workspaceId, status, progressBytes: 2048, logBytes });
const lines = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, index) => `line ${from + index}\n`).join('');

// Backend and caps

test('signed in to Claude, Claude is the default and starts with the posted body and its cost cap', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [] });
  await page.goto(runRoute);
  await changeLimits(page);
  await expect(page.getByRole('radio', { name: 'Claude (Haiku 5.5)' })).toBeChecked();
  await expect(page.getByRole('radio', { name: 'OpenAI API Key' })).toBeDisabled();
  await expect(page.getByRole('link', { name: 'Set the Key in Settings' })).toHaveAttribute('href', '/settings');
  await expect(page.getByLabel('Cost Cap')).toHaveValue('2');
  await expect(page.getByLabel('Time Limit')).toHaveValue('1800');
  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(idPattern), workspaceId, backend: 'claude', seconds: 1800, costCap: 2 } }]);
  await expect(queuedStatus(page, 2)).toBeVisible();
});

test('without a Claude sign-in, Claude is disabled and blocks the start, and Codex starts with the posted body', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [], claude: claudeNotSignedIn });
  await page.goto(runRoute);
  await expect(page.getByRole('radio', { name: 'Claude (Haiku 5.5)' })).toBeDisabled();
  await expect(page.getByText('The Claude backend needs a sign-in.')).toBeVisible();
  await expect(page.getByRole('link', { name: 'Sign In to Claude in Settings' })).toHaveAttribute('href', '/settings');
  await expect(button(page, 'Run Audit')).toBeDisabled();
  await page.getByRole('radio', { name: 'Codex (ChatGPT Plan)' }).check();
  await expect(page.getByLabel('Cost Cap')).toHaveCount(0);
  await expect(button(page, 'Run Audit')).toBeEnabled();
  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(idPattern), workspaceId, backend: 'codex', seconds: 1800 } }]);
  await expect(queuedStatus(page, 2)).toBeVisible();
});

test('with a saved key, the API key backend shows Cost Cap, defaulting to $2, and posts the chosen cap', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [], apiKey: savedKey });
  await page.goto(runRoute);
  await changeLimits(page);
  await expect(page.getByRole('link', { name: 'Set the Key in Settings' })).toHaveCount(0);
  await page.getByRole('radio', { name: 'OpenAI API Key' }).check();
  const cap = page.getByLabel('Cost Cap');
  await expect(cap.locator('option')).toHaveText(['$1', '$2', '$5', '$10']);
  await expect(cap).toHaveValue('2');
  await page.getByLabel('Time Limit').selectOption({ label: '60 Minutes' });
  await cap.selectOption({ label: '$10' });
  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(idPattern), workspaceId, backend: 'responses', seconds: 3600, costCap: 10 } }]);
});

// docs/interfaces.md: the browser sends auditId so a retried request keeps its identity. A 5xx keeps the ID; a 4xx replaces it (next test).
test('a retried start after a 503 resends the same audit ID', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [], startUnavailable: true });
  await page.goto(runRoute);
  await button(page, 'Run Audit').click();
  await expect(page.getByRole('alert')).toContainText('Duke is busy. Try again.');
  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies.length).toBe(2);
  expect(mock.bodies[1].body?.auditId).toBe(mock.bodies[0].body?.auditId);
  await expect(queuedStatus(page, 2)).toBeVisible();
});

// A 4xx is a definite refusal, so the retry must not reuse the refused ID: AuditRun.tsx onError gives a new one below 500.
test('a retried start after a 409 sends a new audit ID', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [] });
  const starts: string[] = [];
  // Routes registered later run first. The first start is refused here; anything else falls through to the mock.
  await page.route('**/api/v1/audits', async route => {
    if (route.request().method() !== 'POST') return route.fallback();
    starts.push(route.request().postDataJSON().auditId);
    if (starts.length === 1) return route.fulfill({ status: 409, json: { error: 'Audit is already starting.' } });
    return route.fallback();
  });
  await page.goto(runRoute);
  await button(page, 'Run Audit').click();
  await expect(page.getByRole('alert')).toContainText('Audit is already starting.');
  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies.length).toBe(1);
  expect(starts).toHaveLength(2);
  expect(starts[1]).toMatch(idPattern);
  expect(starts[1]).not.toBe(starts[0]);
  expect(mock.bodies[0].body?.auditId).toBe(starts[1]);
  await expect(queuedStatus(page, 2)).toBeVisible();
});

// Queue

test('audit events append the new log bytes once, in order', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.running], logs: { [auditId]: 'Step 1\n' } });
  await page.goto(runRoute);
  await openDetails(page);
  await expect.poll(() => runText(page)).toBe('Step 1\n');
  mock.logs[auditId] = 'Step 1\nStep 2\nStep 3\n';
  // Two events in one stream, as Duke can send them back to back.
  await mock.emit(['audit', update(14)], ['audit', update(21)]);
  await expect.poll(() => runText(page)).toBe('Step 1\nStep 2\nStep 3\n');
});

test('Follow keeps the newest lines in view until it is turned off', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.running], logs: { [auditId]: lines(1, 200) } });
  await page.goto(runRoute);
  await openDetails(page);
  const follow = button(page, 'Follow');
  const output = runLog(page);
  const atBottom = () => output.evaluate(element => element.scrollTop + element.clientHeight >= element.scrollHeight - 2);
  await expect(follow).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(atBottom).toBe(true);
  await follow.click();
  await expect(follow).toHaveAttribute('aria-pressed', 'false');
  await expect(page.getByText('Not following. Select Follow to return to the newest lines.')).toBeVisible();
  await output.evaluate(element => { element.scrollTop = 0; });
  mock.logs[auditId] = lines(1, 201);
  await mock.emit(['audit', update(lines(1, 201).length)]);
  await expect(output).toContainText('line 201');
  await expect.poll(() => output.evaluate(element => element.scrollTop)).toBe(0);
  await follow.click();
  await expect(follow).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(atBottom).toBe(true);
});

// Stop reasons

const stopNotes = [
  { stop: 'time limit', note: 'Stopped at the Time Limit' },
  { stop: 'plan limit', note: 'Stopped at the ChatGPT Plan Limit' },
  { stop: 'cost cap', note: 'Stopped at the Cost Cap' },
] as const;
for (const { stop, note } of stopNotes) {
  test(`a completed audit stopped at its ${stop} says "${note}"`, async ({ page }) => {
    await mockAudit(page, { scope: approvedScope(), audits: [{ ...audits.completed, exit: { code: 3, status: 'completed', stop } }] });
    await page.goto(runRoute);
    await expect(page.getByRole('heading', { name: 'Audit Finished', level: 2 })).toBeVisible();
    await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Stopped at' })).toHaveText(note);
  });
}

test('an interrupted or failed audit names no stop reason', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [{ ...audits.failed, exit: { code: 1, status: 'failed', stop: 'failed' } }] });
  await page.goto(runRoute);
  await expect(page.getByRole('heading', { name: 'Audit Failed', level: 2 })).toBeVisible();
  await expect(page.getByText(/^Stopped at/)).toHaveCount(0);
  mock.audits = [{ ...audits.interrupted, exit: { code: null, status: 'interrupted', stop: 'interrupted' } }];
  await page.reload();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Mentat stopped unexpectedly.' })).toBeVisible();
  await expect(page.getByText(/^Stopped at/)).toHaveCount(0);
});

// Setup: API key

test('the API key is set, replaced and removed in Setup, and only its last four digits are shown', async ({ page }) => {
  const mock = await mockAudit(page, { apiKey: { set: false, last4: null } });
  const replacement = 'sk-fixture-not-a-real-key-0002';
  await page.goto('/settings');
  const section = page.locator('section.keychain-section').filter({ has: page.getByRole('heading', { name: 'OpenAI API Key' }) });
  const field = page.getByLabel('API Key', { exact: true });
  await expect(section.getByText('Not Set', { exact: true })).toBeVisible();
  await field.fill(ex.apiKeySetRequest.params.key);
  await button(section, 'Set').click();
  await expect(section.getByText('Set · Ends in 0001')).toBeVisible();
  await expect(field).toHaveCount(0);
  await button(section, 'Replace').click();
  await page.getByLabel('API Key', { exact: true }).fill(replacement);
  await button(section, 'Set').click();
  await expect(section.getByText('Set · Ends in 0002')).toBeVisible();
  await button(section, 'Clear').click();
  await button(page.getByRole('dialog', { name: 'Clear OpenAI API Key?' }), 'Clear').click();
  await expect(section.getByText('Not Set', { exact: true })).toBeVisible();
  await expect(page.getByLabel('API Key', { exact: true })).toBeVisible();
  expect(mock.bodies).toEqual([
    { method: 'PUT', path: '/settings/api-key', body: { key: ex.apiKeySetRequest.params.key } },
    { method: 'PUT', path: '/settings/api-key', body: { key: replacement } },
    { method: 'DELETE', path: '/settings/api-key' },
  ]);
  const html = await page.content();
  expect(html).not.toContain(replacement);
  expect(html).not.toContain(ex.apiKeySetRequest.params.key);
});

// Live updates and reattach

test('an unreadable Keychain shows its error instead of Not Set, and Check Again picks up the saved key', async ({ page }) => {
  const keychainError = 'Mentat could not read the macOS Keychain.';
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [], apiKey: { set: false, last4: null, error: keychainError } });
  await page.goto('/settings');
  const section = page.locator('section.keychain-section').filter({ has: page.getByRole('heading', { name: 'OpenAI API Key' }) });
  await expect(section.getByText(keychainError, { exact: true })).toBeVisible();
  await expect(section.getByText('Unlock your login keychain, then select Check Again.')).toBeVisible();
  await expect(section.getByText('Not Set', { exact: true })).toHaveCount(0);
  await expect(page.getByLabel('API Key', { exact: true })).toHaveCount(0);
  await page.goto(runRoute);
  await changeLimits(page);
  await expect(page.getByRole('radio', { name: 'OpenAI API Key' })).toBeDisabled();
  await expect(page.getByText('Unlock your login keychain, then select Check Again.')).toBeVisible();
  await page.goto('/settings');
  await expect(section.getByText(keychainError, { exact: true })).toBeVisible();
  mock.apiKey = savedKey;
  await button(section, 'Check Again').click();
  await expect(section.getByText('Set · Ends in 0001')).toBeVisible();
  await expect(section.getByText(keychainError)).toHaveCount(0);
});

test('an audit event refreshes the running audit and its log without a reload', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.running], logs: { [auditId]: 'Step 1\n' } });
  await page.goto(runRoute);
  await openDetails(page);
  const jobs = page.getByRole('region', { name: 'Audit Jobs' }).getByRole('row');
  await expect(jobs).toHaveCount(3);
  mock.audits = [{ ...audits.running, jobs: [...audits.running.jobs, { jobId: 'job-3', kind: 'check', role: 'auditor', loop: 'scl', item: 'XCHG-003', status: 'running', attempt: 1 }], usage: { ...audits.running.usage, elapsedSeconds: 120, spent: 0.55 } }];
  mock.logs[auditId] = 'Step 1\nStep 2\n';
  await mock.emit(['audit', update(14)]);
  await expect(jobs).toHaveCount(4);
  await expect(page.getByText('$0.55 of $2.00')).toBeVisible();
  await expect.poll(() => runText(page)).toBe('Step 1\nStep 2\n');
});

test('a reload mid-run shows the same running audit with its log tail and jobs', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.running], logs: { [auditId]: 'Step 1\nStep 2\n' } });
  await page.goto(runRoute);
  await openDetails(page);
  await expect(page.locator('.audit-meter').getByText('Agent Session')).toBeVisible();
  const tail = page.waitForRequest(request => request.url().endsWith(`/audits/${auditId}/log`));
  await page.reload();
  await openDetails(page);
  // Reattach reads the tail, which has no `after` offset.
  expect(new URL((await tail).url()).search).toBe('');
  await expect(page.locator('.audit-meter').getByText('Agent Session')).toBeVisible();
  await expect(page.getByRole('region', { name: 'Audit Jobs' }).getByRole('row')).toHaveCount(3);
  await expect(page.getByRole('region', { name: 'Audit Jobs' }).getByRole('row').nth(2)).toContainText('XCHG-002');
  await expect.poll(() => runText(page)).toBe('Step 1\nStep 2\n');
  await expect(button(page, 'Cancel Audit')).toBeEnabled();
});

test('after Duke restarts mid-run, the UI reconnects and shows the audit as it now is', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.running], logs: { [auditId]: 'Step 1\n' } });
  await page.goto(runRoute);
  await openDetails(page);
  await mock.emit(['audit', update(7)]);
  // Duke stops: its events stream closes and every request fails until it starts again.
  await mock.disconnect();
  mock.down = true;
  // While Duke is down, the audit moves on: a new job and a longer log.
  mock.audits = [{ ...audits.running, jobs: [...audits.running.jobs, { jobId: 'job-3', kind: 'check', role: 'auditor', loop: 'scl', item: 'XCHG-003', status: 'running', attempt: 1 }] }];
  mock.logs[auditId] = 'Step 1\nStep 2\n';
  mock.down = false;
  // The browser reconnects to the restarted Duke, which sends the active audit on its first tick.
  await mock.emit(['audit', update(14)]);
  await expect(page.getByRole('region', { name: 'Audit Jobs' }).getByRole('row')).toHaveCount(4);
  await expect.poll(() => runText(page)).toBe('Step 1\nStep 2\n');
});

// Keyboard

test('a keyboard-only pass chooses the API key backend and starts the audit', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [], apiKey: savedKey });
  await page.goto(runRoute);
  await tabTo(page, page.getByText('Change Limits and Backend', { exact: true }));
  await page.keyboard.press('Enter');
  // Tab skips the other radio in a group, so the group is entered on Claude, and two ArrowDowns pick the API key backend.
  await tabTo(page, page.getByRole('radio', { name: 'Claude (Haiku 5.5)' }));
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await expect(page.getByRole('radio', { name: 'OpenAI API Key' })).toBeChecked();
  await tabTo(page, button(page, 'Run Audit'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(idPattern), workspaceId, backend: 'responses', seconds: 1800, costCap: 2 } }]);
  await expect(queuedStatus(page, 2)).toBeVisible();
});

// Themes

const themeChecks = [
  { view: 'run', path: runRoute, targets: ['.run-log-note', '.run-log-output'] },
  { view: 'inbox', path: '/', targets: ['.work-row small'] },
  { view: 'setup', path: '/settings', targets: ['.keychain-section h2', '.keychain-section .status'] },
];
for (const width of [1280, 1440, 1920]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme} theme at ${width}px keeps the run log, queue and API key readable`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await mockAudit(page, { theme, scope: approvedScope(), audits: [audits.running], logs: { [auditId]: 'Step 1\n' }, queue: [{ position: 1, kind: 'audit', ref: 'running-audit', label: '/repo-copy', local: true, running: true }], apiKey: savedKey });
      for (const { view, path, targets } of themeChecks) {
        await page.goto(path);
        if (view === 'run') await openDetails(page);
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        for (const selector of targets) {
          const locator = page.locator(selector).first();
          await expect(locator, `${view} ${selector}`).toBeVisible();
          const result = await contrast(locator);
          expect(result.ratio, `${view} ${selector}: ${JSON.stringify(result)}`).toBeGreaterThanOrEqual(4.5);
        }
      }
    });
  }
}

test('a second audit queues behind the running one, and the inbox lists both', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [], queue: [{ position: 1, kind: 'audit', ref: 'running-audit', label: '/repo-copy', local: true, running: true }] });
  await page.goto(runRoute);
  await button(page, 'Run Audit').click();
  await expect(queuedStatus(page, 2)).toBeVisible();
  // Duke announces the new queue entry on the events stream, which refreshes the queue the inbox reads.
  await mock.emit(['queue', { entries: mock.queue }]);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Working Without You', exact: true })).toBeVisible();
  await expect(page.getByText('Audit · Running', { exact: true })).toBeVisible();
  await expect(page.getByText('Audit · Waiting', { exact: true })).toBeVisible();
});
