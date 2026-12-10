import { expect, test, type Locator, type Page } from '@playwright/test';
import { contrast, ex, tabTo } from '../fixtures/audit';
import { canceledQueuedAfterPause, cancelingQueued, launchPath, mockAutonomy, notify, numbered, pausedAtTimeLimit, pullRequest, resumeError, runId, sessionId, setRun, setSession, stage, startAgain, type Stage } from '../fixtures/autonomy';

// Autonomy runs on the bridge: the view starts, follows, stops and resumes sessions, and reads their records (M9).
const view = '/projects/p1?view=autonomy';
const hex = /^[0-9a-f]{32}$/;
const root = (page: Page) => page.getByTestId('autonomy-view');
const records = (page: Page) => page.getByTestId('autonomy-records');
const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const heading = (page: Page, name: string) => page.getByRole('heading', { name, exact: true });
const log = (page: Page) => page.getByRole('log', { name: 'Run Log', exact: true });
const cancelPath = `/autonomy/runs/${runId}/cancel`;
const feedbackPath = `/projects/p1/autonomy/sessions/${sessionId}/feedback`;

// Each stage names its state and its next action.
const stageCases: { stage: Stage; heading?: string; status?: string; next: string[] }[] = [
  { stage: 'start', heading: 'Start an Autonomy Session', next: ['Start Session'] },
  { stage: 'queued', status: 'Queued: Position 2. Waiting for the runner.', next: ['Cancel Run'] },
  { stage: 'running', status: 'Stopping pauses the session; you can resume it.', next: ['Stop Session'] },
  { stage: 'stopping', status: 'Stopping agents and containers…', next: [] },
  { stage: 'paused', heading: 'Session Paused', next: ['Resume Session', 'Start New Session'] },
  { stage: 'blocked', heading: 'Session Blocked', next: ['Send Feedback', 'Resume Session', 'Start New Session'] },
  { stage: 'completed', heading: 'Session Completed', next: ['Start New Session'] },
  { stage: 'invalidated', heading: 'Session Invalidated: The Source or Policy Changed', next: ['Start New Session'] },
  { stage: 'failed', heading: 'Run Failed', next: ['Start New Session'] },
  { stage: 'interrupted', heading: 'Mentat Stopped Unexpectedly', next: ['Resume Session'] },
];

for (const item of stageCases) {
  test(`the ${item.stage} stage names its state and its next action`, async ({ page }) => {
    await mockAutonomy(page, stage(item.stage));
    await page.goto(view);
    await expect(root(page)).toHaveAttribute('data-stage', item.stage);
    if (item.heading) await expect(heading(page, item.heading)).toBeVisible();
    if (item.status) await expect(page.getByText(item.status, { exact: true })).toBeVisible();
    for (const name of item.next) await expect(button(page, name)).toBeVisible();
    if (!item.next.length) await expect(root(page).getByRole('button', { name: /Start|Stop|Resume|Cancel/ })).toHaveCount(0);
  });
}

test('the Autonomy view is the project view, and the Mentat Session link and route are gone', async ({ page }) => {
  await mockAutonomy(page);
  await page.goto(view);
  const nav = page.getByRole('navigation', { name: 'Project Views' });
  await expect(nav.getByRole('link', { name: 'Autonomy', exact: true })).toHaveAttribute('aria-current', 'page');
  await expect(page.getByRole('link', { name: 'Mentat Session', exact: true })).toHaveCount(0);
  await page.goto('/?view=all');
  await expect(page.getByRole('link', { name: 'Mentat Session', exact: true })).toHaveCount(0);
  await page.goto('/mentat-session');
  await expect(heading(page, 'Page Not Found')).toBeVisible();
});

test('an uninitialized repository pins the merge policy and trust choices, and a refused init keeps the form', async ({ page }) => {
  const mock = await mockAutonomy(page, { initialized: false, configCommitted: false, initFailures: [{ status: 409, error: 'merge authority changed; start a new Mentat state to change it' }] });
  await page.goto(view);
  await expect(heading(page, 'Autonomy Not Initialized')).toBeVisible();
  await expect(page.getByText('They cannot change later without a new Mentat state.')).toBeVisible();
  await expect(page.getByLabel('Merge Policy', { exact: true })).toHaveValue('github-protected');
  await expect(page.getByLabel('Trust Configured Checks', { exact: true })).not.toBeChecked();
  await page.getByLabel('Merge Policy', { exact: true }).selectOption({ label: 'Controller Private' });
  await page.getByLabel('Trust Configured Checks', { exact: true }).check();
  await button(page, 'Initialize Autonomy').click();
  await expect(page.getByRole('alert')).toHaveText('merge authority changed; start a new Mentat state to change it');
  await expect(heading(page, 'Autonomy Not Initialized')).toBeVisible();
  await button(page, 'Initialize Autonomy').click();
  await expect(heading(page, 'Commit the Autonomy Configuration')).toBeVisible();
  await expect(page.getByText('Mentat wrote .mentat/workspace.json. Review and commit it in the repository, then start a session.')).toBeVisible();
  const init = { method: 'POST', path: '/projects/p1/autonomy/init', body: { mergePolicy: 'controller-private', trustConfiguredChecks: true } };
  expect(mock.bodies).toEqual([init, init]);
});

test('the view shows the merge policy pinned for the repository', async ({ page }) => {
  await mockAutonomy(page);
  await page.goto(view);
  await expect(page.getByLabel('Autonomy Policy', { exact: true })).toContainText('GitHub Protected');
});

test('Check Again starts the session once the configuration is committed', async ({ page }) => {
  const mock = await mockAutonomy(page, { configCommitted: false });
  await page.goto(view);
  await expect(heading(page, 'Commit the Autonomy Configuration')).toBeVisible();
  await expect(button(page, 'Start Session')).toHaveCount(0);
  mock.configCommitted = true;
  await button(page, 'Check Again').click();
  await expect(heading(page, 'Start an Autonomy Session')).toBeVisible();
});

test('Start Session sends a new run ID, Claude with its cost cap, and the default hour', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('start'));
  await page.goto(view);
  await expect(page.getByLabel('Time Limit', { exact: true })).toHaveValue('3600');
  await expect(page.getByLabel('Time Limit', { exact: true }).locator('option')).toHaveText(['30 Minutes', '60 Minutes', '120 Minutes']);
  await expect(page.getByLabel('Cost Cap', { exact: true })).toHaveValue('2');
  await button(page, 'Start Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2 } }]);
});

test('the API key backend sends the chosen two-hour limit and cost cap', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('start'), { apiKey: { set: true, last4: '7f3a' } });
  await page.goto(view);
  await page.getByRole('radio', { name: 'OpenAI API Key', exact: true }).check();
  await page.getByLabel('Time Limit', { exact: true }).selectOption({ label: '120 Minutes' });
  await page.getByLabel('Cost Cap', { exact: true }).selectOption({ label: '$5' });
  await button(page, 'Start Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'responses', seconds: 7200, costCap: 5 } }]);
});

test('without a saved key the API key backend is unavailable, and the view says how to set one', async ({ page }) => {
  await mockAutonomy(page, stage('start'));
  await page.goto(view);
  await expect(page.getByRole('radio', { name: 'OpenAI API Key', exact: true })).toBeDisabled();
  await expect(page.getByText('The OpenAI API Key backend needs a saved key.')).toBeVisible();
  await expect(page.getByRole('link', { name: 'Set the Key in Setup', exact: true })).toBeVisible();
});

test('a session starts with only Tab and Enter', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('start'));
  await page.goto(view);
  await tabTo(page, button(page, 'Start Session'));
  await page.keyboard.press('Enter');
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2 } }]);
});

test('Cancel Run stops a queued run', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('queued'));
  await page.goto(view);
  await button(page, 'Cancel Run').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'stopping');
  expect(mock.bodies).toEqual([{ method: 'POST', path: cancelPath }]);
});

test('a queued run canceled before its runner started says it is canceling the queued run', async ({ page }) => {
  await mockAutonomy(page, cancelingQueued());
  await page.goto(view);
  await expect(root(page)).toHaveAttribute('data-stage', 'stopping');
  await expect(page.getByText('Canceling the Queued Run…', { exact: true })).toBeVisible();
  await expect(page.getByText('Stopping agents and containers…', { exact: true })).toHaveCount(0);
});

test('a run canceled while queued hands its paused session to Resume and the records', async ({ page }) => {
  const mock = await mockAutonomy(page, canceledQueuedAfterPause());
  await page.goto(view);
  await expect(heading(page, 'Session Paused')).toBeVisible();
  await expect(records(page).getByLabel('Session Summary')).toContainText(sessionId);
  await button(page, 'Resume Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2, sessionId } }]);
});

test('Stop Session pauses the run, and Resume Session continues the same session', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('running'));
  await page.goto(view);
  await button(page, 'Stop Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'stopping');
  await expect(page.getByText('Stopping agents and containers…', { exact: true })).toBeVisible();
  expect(mock.bodies).toEqual([{ method: 'POST', path: cancelPath }]);
  // Mentat settles the run, checkpoints the session as paused and tells the browser.
  setRun(mock, { ...ex.autonomyCanceledPaused, runId });
  setSession(mock, { status: 'paused' });
  await notify(mock);
  await expect(root(page)).toHaveAttribute('data-stage', 'paused');
  await expect(heading(page, 'Session Paused')).toBeVisible();
  await button(page, 'Resume Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies.at(-1)).toEqual({ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2, sessionId } });
});

test('Resume Session sends the chosen backend, limit and cost cap with the session ID', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('paused'), { apiKey: { set: true, last4: '7f3a' } });
  await page.goto(view);
  await page.getByRole('radio', { name: 'OpenAI API Key', exact: true }).check();
  await page.getByLabel('Time Limit', { exact: true }).selectOption({ label: '30 Minutes' });
  await page.getByLabel('Cost Cap', { exact: true }).selectOption({ label: '$10' });
  await button(page, 'Resume Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'responses', seconds: 1800, costCap: 10, sessionId } }]);
});

test('Start New Session from a paused session starts a run without the session ID', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('paused'));
  await page.goto(view);
  await button(page, 'Start New Session').click();
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2 } }]);
});

test('a session paused at its time limit says so', async ({ page }) => {
  await mockAutonomy(page, pausedAtTimeLimit());
  await page.goto(view);
  await expect(heading(page, 'Session Paused')).toBeVisible();
  await expect(page.getByText('Stopped at the Time Limit', { exact: true })).toBeVisible();
});

test('an interrupted session resumes the same session', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('interrupted'));
  await page.goto(view);
  await button(page, 'Resume Session').click();
  expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2, sessionId } }]);
});

for (const { error, action, sent } of [
  { error: startAgain, action: 'Start New Session', sent: {} },
  { error: resumeError, action: 'Resume Session', sent: { sessionId } },
]) {
  test(`a failed run offers the action its error names: ${action}`, async ({ page }) => {
    const failed = stage('failed');
    failed.runs[0].error = error;
    const mock = await mockAutonomy(page, failed);
    await page.goto(view);
    await expect(heading(page, 'Run Failed')).toBeVisible();
    await expect(page.getByRole('alert')).toHaveText(error);
    await expect(button(page, action)).toBeVisible();
    await button(page, action).click();
    expect(mock.bodies).toEqual([{ method: 'POST', path: launchPath, body: { runId: expect.stringMatching(hex), backend: 'claude', seconds: 3600, costCap: 2, ...sent } }]);
  });
}

test('a reload while running reattaches to the run, its jobs and its log', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('running'));
  mock.logs[runId] = 'Session started\nChecking XCHG-002\n';
  await page.goto(view);
  const jobs = page.getByRole('region', { name: 'Session Jobs', exact: true });
  await expect(page.getByText('Agent Session', { exact: true })).toBeVisible();
  await expect(jobs.getByRole('row', { name: /XCHG-002/ })).toHaveCount(2);
  await expect(log(page)).toContainText('Checking XCHG-002');
  await page.reload();
  await expect(root(page)).toHaveAttribute('data-stage', 'running');
  await expect(jobs.getByRole('row', { name: /XCHG-002/ })).toHaveCount(2);
  await expect(log(page)).toContainText('Checking XCHG-002');
});

test('an autonomy event refetches the run and appends the new log bytes', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('queued'));
  await page.goto(view);
  await expect(root(page)).toHaveAttribute('data-stage', 'queued');
  // Mentat starts the run and writes its first lines before the browser hears of it.
  Object.assign(mock, stage('running'));
  mock.logs[runId] = 'Session started\n';
  const reads = mock.runReads;
  await notify(mock);
  await expect(root(page)).toHaveAttribute('data-stage', 'running');
  await expect(log(page)).toContainText('Session started');
  expect(mock.runReads).toBeGreaterThan(reads);
  mock.logs[runId] += 'Checking XCHG-002\n';
  await notify(mock);
  await expect(log(page)).toContainText('Checking XCHG-002');
  await expect(log(page)).toContainText('Session started');
});

test('feedback is sent with a new request ID, and the field clears', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('blocked'));
  await page.goto(view);
  const feedback = page.getByLabel('Feedback', { exact: true });
  await feedback.fill('   ');
  await expect(button(page, 'Send Feedback')).toBeDisabled();
  await feedback.fill('Retry the failed jobs against the same source.');
  await button(page, 'Send Feedback').click();
  await expect(page.getByText('Feedback recorded.', { exact: true })).toBeVisible();
  await expect(feedback).toHaveValue('');
  expect(mock.bodies).toEqual([{ method: 'POST', path: feedbackPath, body: { requestId: expect.stringMatching(hex), message: 'Retry the failed jobs against the same source.' } }]);
});

// The browser names each request. A 5xx or lost response keeps the name for the retry; a 4xx refusal gets a new one.
for (const { status, error, keeps } of [
  { status: 503, error: 'Duke is busy. Try again.', keeps: true },
  { status: 409, error: 'An autonomy run is already active for this repository', keeps: false },
]) {
  test(`a ${status} on Start Session ${keeps ? 'keeps' : 'replaces'} the run ID for the retry`, async ({ page }) => {
    const mock = await mockAutonomy(page, { ...stage('start'), launchFailures: [{ status, error }] });
    await page.goto(view);
    await button(page, 'Start Session').click();
    await expect(page.getByRole('alert')).toHaveText(error);
    await button(page, 'Start Session').click();
    await expect(root(page)).toHaveAttribute('data-stage', 'queued');
    const [first, second] = mock.bodies;
    expect(first.body!.runId).toMatch(hex);
    if (keeps) expect(second.body!.runId).toBe(first.body!.runId);
    else expect(second.body!.runId).not.toBe(first.body!.runId);
  });
}

for (const { status, error, keeps } of [
  { status: 503, error: 'Duke is busy. Try again.', keeps: true },
  { status: 409, error: 'The request ID was already used for another message', keeps: false },
]) {
  test(`a ${status} on feedback ${keeps ? 'keeps' : 'replaces'} the request ID for the retry`, async ({ page }) => {
    const mock = await mockAutonomy(page, { ...stage('blocked'), feedbackFailures: [{ status, error }] });
    await page.goto(view);
    await page.getByLabel('Feedback', { exact: true }).fill('Retry the failed jobs.');
    await button(page, 'Send Feedback').click();
    await expect(page.getByRole('alert')).toHaveText(error);
    await button(page, 'Send Feedback').click();
    await expect(page.getByText('Feedback recorded.', { exact: true })).toBeVisible();
    const [first, second] = mock.bodies;
    expect(first.body!.requestId).toMatch(hex);
    if (keeps) expect(second.body!.requestId).toBe(first.body!.requestId);
    else expect(second.body!.requestId).not.toBe(first.body!.requestId);
  });
}

test('a completed session links its pull request, names an unconfirmed publication and says when it merged', async ({ page }) => {
  await mockAutonomy(page, stage('completed'));
  await page.goto(view);
  await expect(heading(page, 'Session Completed')).toBeVisible();
  await expect(page.getByRole('link', { name: pullRequest, exact: true })).toHaveAttribute('href', pullRequest);
  await expect(page.getByText(`Pull Request Opened: ${pullRequest}`, { exact: true })).toBeVisible();
  await expect(page.getByText('Publication Unconfirmed: Check the Pull Request on GitHub', { exact: true })).toBeVisible();
  await expect(page.getByText('Merged', { exact: true })).toHaveCount(1);
});

test('records show the session summary and its tabs, and an empty tab says so', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('paused'));
  mock.records.evidence = [];
  await page.goto(view);
  const tabs = page.getByRole('group', { name: 'Session Records', exact: true });
  await expect(records(page).getByLabel('Session Summary')).toContainText(sessionId);
  await expect(records(page).getByLabel('Session Summary')).toContainText('Current');
  await expect(button(tabs, 'Claims 6')).toHaveAttribute('aria-pressed', 'true');
  await button(tabs, 'Findings 2').click();
  await expect(records(page).getByText('The reviewed requirement XCHG-005 has no evidence.', { exact: true })).toBeVisible();
  await button(tabs, 'Evidence 0').click();
  await expect(records(page).getByText('No Evidence Yet.', { exact: true })).toBeVisible();
});

test('records page 25 at a time, with each later page pinned to the revision it was read at', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('blocked'));
  mock.records.claims = numbered('Claim', 30);
  await page.goto(view);
  await expect(records(page).getByText('Claim 1', { exact: true })).toBeVisible();
  await expect(records(page).getByText('1–25 of 30', { exact: true })).toBeVisible();
  await expect(button(records(page), 'Previous')).toBeDisabled();
  const requested = page.waitForRequest(request => request.url().includes(`/sessions/${sessionId}/records`) && request.url().includes('offset=25'));
  await button(records(page), 'Next').click();
  const url = new URL((await requested).url());
  expect(url.searchParams.get('revision')).toBe(String(ex.autonomyStatus.revision));
  await expect(records(page).getByText('Claim 26', { exact: true })).toBeVisible();
  await expect(records(page).getByText('26–30 of 30', { exact: true })).toBeVisible();
  await expect(button(records(page), 'Next')).toBeDisabled();
  await button(records(page), 'Previous').click();
  await expect(records(page).getByText('1–25 of 30', { exact: true })).toBeVisible();
});

test('a session that changed before a later page was read goes back to the first page', async ({ page }) => {
  const mock = await mockAutonomy(page, stage('blocked'));
  mock.records.claims = numbered('Claim', 30);
  await page.goto(view);
  await expect(records(page).getByText('1–25 of 30', { exact: true })).toBeVisible();
  // The ledger moves on while the page is open. The next page is pinned to the old revision, so Mentat refuses it.
  setSession(mock, { revision: ex.autonomyStatus.revision + 1 });
  await button(records(page), 'Next').click();
  await expect(records(page).getByText('The Session Changed. Showing the First Page.', { exact: true })).toBeVisible();
  await expect(records(page).getByText('1–25 of 30', { exact: true })).toBeVisible();
  await expect(button(records(page), 'Previous')).toBeDisabled();
});

// Keyboard and themes

for (const theme of ['light', 'dark'] as const) {
  for (const name of ['running', 'paused'] as const) {
    test(`the ${name} view stays readable in ${theme} at 1280, 1440 and 1920`, async ({ page }) => {
      await mockAutonomy(page, stage(name), { theme });
      await page.goto(view);
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      const status = name === 'running' ? page.getByText('Stopping pauses the session; you can resume it.', { exact: true }) : heading(page, 'Session Paused');
      const action = button(page, name === 'running' ? 'Stop Session' : 'Resume Session');
      for (const width of [1280, 1440, 1920]) {
        await page.setViewportSize({ width, height: 900 });
        for (const locator of [page.locator('#console-view-title'), status, action]) {
          await expect(locator).toBeVisible();
          const result = await contrast(locator);
          expect(result.ratio, `${width}px: ${JSON.stringify(result)}`).toBeGreaterThanOrEqual(4.5);
        }
        expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
      }
    });
  }
}

// Chicago title case: the first and last word, the word after a colon, and every other word of more than a preposition,
// article or conjunction are capitalized. The listed short words are lowercase inside a title.
const lowercaseWords = new Set(['a', 'an', 'and', 'as', 'at', 'but', 'by', 'for', 'from', 'in', 'nor', 'of', 'on', 'or', 'the', 'to', 'up', 'via', 'with']);
function titleCaseProblems(text: string): string[] {
  const words = text.split(/\s+/);
  return words.flatMap((word, index) => {
    const bare = word.replace(/^[^A-Za-z]+|[^A-Za-z]+$/g, '');
    if (!bare) return [];
    const edge = index === 0 || index === words.length - 1 || /:$/.test(words[index - 1]);
    const lower = bare.toLowerCase();
    if (!edge && lowercaseWords.has(lower)) return bare === lower ? [] : [bare];
    return bare[0] === bare[0].toUpperCase() ? [] : [bare];
  });
}

test('every heading, button and label of the view is in Chicago title case', async ({ page }) => {
  const mock = await mockAutonomy(page, { initialized: false, configCommitted: false });
  const problems: string[] = [];
  let checked = 0;
  // The view sits in the project console, which the Autonomy initialization form shares with the run states.
  const collect = async (name: string) => {
    await page.goto(view);
    await expect(page.locator('#console-view-title')).toHaveText('Autonomy');
    for (const text of await page.locator('.console-content').locator('h3, button, label').allInnerTexts()) {
      if (!text.trim()) continue;
      checked++;
      for (const word of titleCaseProblems(text.trim())) problems.push(`${name}: ${word} in "${text.trim()}"`);
    }
  };
  await collect('initialize');
  mock.initialized = true;
  mock.configCommitted = true;
  for (const name of ['start', 'queued', 'running', 'paused', 'blocked', 'completed', 'invalidated', 'failed', 'interrupted'] as const) {
    Object.assign(mock, stage(name));
    await collect(name);
  }
  // The walk must read the names, or an empty walk would pass.
  expect(checked).toBeGreaterThan(60);
  expect(problems).toEqual([]);
});
