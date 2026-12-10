import { expect, test, type Locator, type Page } from '@playwright/test';
import { approvedScope, audits, auditId, claudeNotSignedIn, dryRunRecord, emptyScope, failedDryRun, ex, mockAudit, needsApproval, openDisclosure, resultWith, resultWithQuestions, rule, workspaceId } from '../fixtures/audit';
import { mockScope, savedScope } from '../fixtures/scope-hardening';
import { needsEmpty } from '../fixtures/ui';

// The one Audit page: its routes, its step stepper, the Rules step's status, the Run step's spend sentence and the Results decisions.

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const link = (scope: Page | Locator, name: string) => scope.getByRole('link', { name, exact: true });
const statusText = (page: Page) => page.getByRole('main').getByRole('status');
const stepper = (page: Page) => page.getByRole('navigation', { name: 'Audit steps' });
const needsAt = (step: string) => ({ ...needsEmpty, audit: { p1: step } });
const rulesRoute = '/projects/p1?view=audit&step=rules';
const runRoute = '/projects/p1?view=audit&step=run';
const resultsRoute = '/projects/p1?view=audit&step=results';
const copyRoute = '/projects/p1?view=audit&step=copy';
const idPattern = /^[0-9a-f]{32}$/;
const draftPath = `/workspaces/${workspaceId}/scope/draft`;
const violated = (page: Page) => page.getByRole('region', { name: 'Violated' }).locator('ul.console-list > li');
const passed = (page: Page) => page.getByRole('region', { name: 'Passed' }).locator('ul.console-list > li');
// Row buttons are named by their action and the rule or question they act on, as in "Approve: Cancel leaves no open orders."
const rowButton = (scope: Page | Locator, name: string) => scope.getByRole('button', { name: new RegExp(`^${name}: `) });
const passedRegion = (page: Page) => page.getByRole('region', { name: 'Passed' });

// Incomplete: the second check could not run. The trial is matched to the approval subject, as the real trial is.
const incompleteTrial = { status: 'done', record: { ...dryRunRecord, checks: [dryRunRecord.checks[0], { ...dryRunRecord.checks[1], status: 'incomplete', exitCode: null, stdoutTail: '', reason: 'Docker was not running.' }] } };
const failedTrial = { status: 'done', record: failedDryRun };
const ruleStatement = approvedScope().manifest.obligations[0].statement;

// Three passing rules, one violated rule and one unresolved-by-Mentat rule, with one passing rule whose outcome is unknown.
const passing = (obligationId: string, statement: string) => rule({ obligationId, statement, status: 'pass', gaps: [], checks: [], decision: { status: 'none' } });
const decisionRules = () => [
  passing('XCHG-003', 'Cancel leaves no open orders.'),
  rule({ obligationId: 'XCHG-002', decision: { status: 'none' } }),
  passing('XCHG-004', 'Fills never exceed the order quantity.'),
  { ...passing('XCHG-005', 'Prices stay within the band.'), unknownDecision: { requestId: 'rule-decision-9' } },
  rule({ obligationId: 'XCHG-006', statement: 'Replays are deterministic.', status: 'incomplete', gaps: [], checks: [], decision: { status: 'none' } }),
  passing('XCHG-007', 'Orders are acknowledged.'),
];
const decide = (obligationId: string) => ({ method: 'POST', path: '/decisions/prepare', body: { kind: 'rule.decision', auditId, obligationId, action: 'approve' } });
const commit = { method: 'POST', path: '/decisions/commit', body: { requestId: 'rule-decision-1', token: 'rule-decision-token' } };

// (a) Routes and the stepper

const bareCases = [
  { step: 'copy', current: 'Private Copy', marker: (page: Page) => expect(page.getByText('The Private Copy is ready.', { exact: true })).toBeVisible(), scope: emptyScope() },
  { step: 'rules', current: 'Rules', marker: (page: Page) => expect(button(page, 'Approve Scope')).toBeEnabled(), scope: needsApproval() },
  { step: 'run', current: 'Run Audit', marker: (page: Page) => expect(button(page, 'Run Audit')).toBeEnabled(), scope: approvedScope() },
  { step: 'results', current: 'Review Results', marker: (page: Page) => expect(page.getByRole('heading', { name: 'No Results Yet' })).toBeVisible(), scope: approvedScope() },
] as const;
for (const { step, current, marker, scope } of bareCases) {
  test(`a bare view=audit opens the ${step} step the needs list names, and marks it current`, async ({ page }) => {
    await mockAudit(page, { needs: needsAt(step), scope, audits: [] });
    await page.goto('/projects/p1?view=audit');
    await marker(page);
    await expect(stepper(page).locator('li[data-state="current"]')).toHaveText(current);
    // The pill of the page on screen is the page; the same pill is the audit's step here, so it keeps the step style.
    await expect(stepper(page).getByRole('link', { name: current, exact: true })).toHaveAttribute('aria-current', 'page');
  });
}

test('the stepper pills move between steps, and the selected pill is marked', async ({ page }) => {
  await mockAudit(page, { needs: needsAt('rules'), scope: approvedScope(), audits: [] });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toHaveText('Scope approved.');
  await expect(stepper(page).getByRole('link', { name: 'Rules', exact: true })).toHaveClass(/selected/);
  await expect(stepper(page).getByRole('link', { name: /Private Copy$/ })).not.toHaveClass(/selected/);

  await stepper(page).getByRole('link', { name: 'Run Audit', exact: true }).click();
  await expect(page).toHaveURL(/step=run/);
  await expect(button(page, 'Run Audit')).toBeEnabled();
  await expect(stepper(page).getByRole('link', { name: 'Run Audit', exact: true })).toHaveClass(/selected/);
  await expect(stepper(page).getByRole('link', { name: 'Rules', exact: true })).not.toHaveClass(/selected/);

  await stepper(page).getByRole('link', { name: 'Review Results', exact: true }).click();
  await expect(page).toHaveURL(/step=results/);
  await expect(page.getByRole('heading', { name: 'No Results Yet' })).toBeVisible();
  await expect(stepper(page).getByRole('link', { name: 'Review Results', exact: true })).toHaveClass(/selected/);

  await stepper(page).getByRole('link', { name: /Private Copy$/ }).click();
  await expect(page).toHaveURL(/step=copy/);
  await expect(page.getByText('The Private Copy is ready.', { exact: true })).toBeVisible();
  await expect(stepper(page).getByRole('link', { name: /Private Copy$/ })).toHaveClass(/selected/);
  await expect(stepper(page).getByRole('link', { name: 'Review Results', exact: true })).not.toHaveClass(/selected/);
});

// (b) Rules step: each state names its status, its primary action and each rule's trial outcome

const ruleCases = [
  { name: 'no rules', scope: () => emptyScope(), message: 'No rules yet. Draft them from the Private Copy, or write them in Edit Rules.', actions: ['Draft Rules'], verdict: undefined },
  { name: 'no trial', scope: () => savedScope(), message: 'Run the trial to see whether each check passes on current code.', actions: ['Run Trial'], verdict: 'Not tried yet' },
  { name: 'trial incomplete', scope: () => needsApproval(incompleteTrial), message: 'Checks could not run for these rules:', actions: ['Run Trial', 'Approve Scope'], verdict: 'Check could not run' },
  { name: 'trial with a failed check', scope: () => needsApproval(failedTrial), message: '1 of 2 checks pass on current code. Approve the rules before the audit starts.', actions: ['Approve Scope', 'Run Trial Again'], verdict: 'Check fails on current code' },
  { name: 'ready to approve', scope: () => needsApproval(), message: '2 of 2 checks pass on current code. Approve the rules before the audit starts.', actions: ['Approve Scope', 'Run Trial Again'], verdict: 'Check passes on current code' },
  { name: 'approved', scope: () => approvedScope(), message: 'Scope approved.', actions: [], verdict: 'Check passes on current code' },
] as const;

for (const item of ruleCases) {
  test(`Rules step, ${item.name}: its status, primary action and rule outcome`, async ({ page }) => {
    await mockAudit(page, { scope: item.scope() });
    await page.goto(rulesRoute);
    await expect(statusText(page)).toContainText(item.message);
    const actions: string[] = [...item.actions];
    for (const name of ['Run Trial', 'Run Trial Again', 'Approve Scope']) {
      if (actions.includes(name)) await expect(button(page, name), name).toBeEnabled();
      else await expect(button(page, name), name).toHaveCount(0);
    }
    if (item.name === 'no rules') await expect(button(page.locator('.scope-status'), 'Draft Rules')).toBeEnabled();
    if (item.name === 'approved') await expect(link(page, 'Continue to Run Audit')).toHaveAttribute('href', runRoute);
    if (item.verdict === undefined) {
      await expect(page.getByRole('region', { name: 'Rules', exact: true })).toHaveCount(0);
      return;
    }
    const row = page.getByRole('region', { name: 'Rules', exact: true }).locator('.work-row').filter({ hasText: ruleStatement });
    await expect(row).toContainText(ruleStatement);
    await expect(row).toContainText(item.verdict);
    // The outcome keeps its sentence case on screen, as its text does.
    await expect(row.locator('.status')).toHaveCSS('text-transform', 'none');
  });
}

test('Rules step, checks that could not run are listed by rule', async ({ page }) => {
  await mockAudit(page, { scope: needsApproval(incompleteTrial) });
  await page.goto(rulesRoute);
  await expect(statusText(page).getByRole('listitem')).toHaveText([ruleStatement]);
});

// (c) Draft Rules asks first

test('Draft Rules posts nothing until its confirm dialog is confirmed, and Cancel posts nothing', async ({ page }) => {
  const mock = await mockScope(page, emptyScope());
  const drafts = () => mock.bodies.filter(item => item.path === draftPath);
  await page.goto(rulesRoute);
  await button(page, 'Draft Rules').click();
  const dialog = page.getByRole('dialog', { name: 'Draft Rules?' });
  await expect(dialog.getByText('Nothing is saved or approved until you do it.')).toBeVisible();
  await expect(button(dialog, 'Cancel')).toBeFocused();
  await button(dialog, 'Cancel').click();
  await expect(dialog).toHaveCount(0);
  await expect.poll(drafts).toEqual([]);

  await button(page, 'Draft Rules').click();
  await button(page.getByRole('dialog', { name: 'Draft Rules?' }), 'Draft Rules').click();
  await expect.poll(drafts).toHaveLength(1);
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

// (d) Run step: the spend sentence follows the settings, and Run Audit posts once

test('the Run sentences follow the limits and backend, and Run Audit posts one start', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [] });
  await page.goto(runRoute);
  await expect(page.getByText('Mentat will check 1 rule on the Private Copy.', { exact: true })).toBeVisible();
  await expect(page.getByText('Up to 30 minutes and up to $2 on Claude (Haiku 5.5).', { exact: true })).toBeVisible();
  await openDisclosure(page.getByText('Change Limits and Backend', { exact: true }));
  await page.getByLabel('Time Limit').selectOption({ label: '60 Minutes' });
  await page.getByLabel('Cost Cap').selectOption({ label: '$5' });
  await expect(page.getByText('Up to 60 minutes and up to $5 on Claude (Haiku 5.5).', { exact: true })).toBeVisible();
  await page.getByRole('radio', { name: 'Codex (ChatGPT Plan)' }).check();
  await expect(page.getByText('Up to 60 minutes on Codex (ChatGPT Plan). The plan has no cost cap here; its own plan limit applies.', { exact: true })).toBeVisible();
  await page.getByRole('radio', { name: 'Claude (Haiku 5.5)' }).check();
  await expect(page.getByText('Up to 60 minutes and up to $5 on Claude (Haiku 5.5).', { exact: true })).toBeVisible();

  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(idPattern), workspaceId, backend: 'claude', seconds: 3600, costCap: 5 } }]);
  await expect(statusText(page)).toHaveText('Round 1 of 3 is queued. Position 2 in the queue. Waiting for the runner.');
  expect(mock.bodies.filter(item => item.path === '/audits')).toHaveLength(1);
});

// (e) Results: Accept All Passed and the answer path

test('Approve All Passed records each passing rule in its own request, in order, and nothing else', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith(decisionRules()) });
  await page.goto(resultsRoute);
  await button(passedRegion(page), 'Approve All Passed (3)').click();
  const dialog = page.getByRole('dialog', { name: 'Approve All Passed' });
  await expect(dialog.getByText('Round 1 of 3.', { exact: false })).toBeVisible();
  await expect(dialog.locator('ul.audit-list > li')).toHaveText(['Cancel leaves no open orders.', 'Fills never exceed the order quantity.', 'Orders are acknowledged.']);
  await button(dialog, 'Approve 3 Rules').click();
  await expect(dialog.getByRole('status')).toHaveText('3 of 3 recorded');
  await expect.poll(() => mock.bodies).toEqual([decide('XCHG-003'), commit, decide('XCHG-004'), commit, decide('XCHG-007'), commit]);
  await button(dialog.locator('.dialog-actions'), 'Close').click();
  await expect(passed(page).filter({ hasText: 'Approved' })).toHaveCount(3);
  await expect(button(passedRegion(page), 'Approve All Passed (3)')).toHaveCount(0);
});

test('a failed commit stops Approve All Passed and lists what was recorded, what is not confirmed and what was not recorded', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith(decisionRules()) });
  let commits = 0;
  await page.route('**/api/v1/decisions/commit', async route => {
    commits++;
    if (commits === 2) return route.fulfill({ status: 500, json: { error: 'Mentat could not record the decision.' } });
    return route.fallback();
  });
  await page.goto(resultsRoute);
  await button(passedRegion(page), 'Approve All Passed (3)').click();
  const dialog = page.getByRole('dialog', { name: 'Approve All Passed' });
  await button(dialog, 'Approve 3 Rules').click();
  await expect(dialog.getByRole('alert')).toHaveText('Mentat could not record the decision.');
  await expect(dialog.getByRole('status')).toHaveText('1 of 3 recorded');
  await expect(dialog.getByText('Recorded:', { exact: true }).locator('xpath=following-sibling::ul[1]/li')).toHaveText(['Cancel leaves no open orders.']);
  await expect(dialog.getByText('Not Confirmed:', { exact: true }).locator('xpath=following-sibling::ul[1]/li')).toHaveText(['Fills never exceed the order quantity.']);
  await expect(dialog.getByText('Not Recorded:', { exact: true }).locator('xpath=following-sibling::ul[1]/li')).toHaveText(['Orders are acknowledged.']);
  await expect(dialog.getByText('If this rule shows Decision Unconfirmed, use Check Decision on its row before approving it again.')).toBeVisible();
  await expect(button(dialog, 'Approve 3 Rules')).toHaveCount(0);
  // The first failure ends the batch: the rule after it is never prepared, and only two commits were sent.
  expect(commits).toBe(2);
  await expect.poll(() => mock.bodies).toEqual([decide('XCHG-003'), commit, decide('XCHG-004')]);
});

// (f) Read-only: while Duke is offline, decisions cannot be made

test('while Duke is offline, the Results decision buttons, Approve All Passed, Check Decision and Answer are disabled', async ({ page }) => {
  await mockAudit(page, { observed: true, scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWithQuestions(decisionRules()) });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Round 1 of 3', exact: true })).toBeVisible();
  await expect(page.getByText('Live updates paused')).toBeVisible();
  const row = violated(page);
  for (const name of ['Approve', 'Suggest a Change', 'Leave Unresolved']) await expect(rowButton(row, name), name).toBeDisabled();
  await expect(button(passedRegion(page), 'Approve All Passed (3)')).toBeDisabled();
  for (const name of ['Approve', 'Leave Unresolved']) await expect(rowButton(passed(page).first(), name), name).toBeDisabled();
  await expect(rowButton(page.locator('li').filter({ hasText: 'Should a cancel that races a fill' }), 'Answer')).toBeDisabled();
  await expect(rowButton(page.locator('li').filter({ hasText: 'Prices stay within the band' }), 'Check Decision')).toBeDisabled();
});

test('while Duke is offline, Run Another Round is disabled although the next round is allowed', async ({ page }) => {
  await mockAudit(page, { observed: true, scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ status: 'pass', gaps: [], checks: [], decision: { status: 'approve' } })]) });
  await page.goto(resultsRoute);
  await expect(page.getByText('Run Another Round starts round 2 of 3', { exact: false })).toBeVisible();
  await expect(button(page, 'Run Another Round')).toBeDisabled();
});

test('while Duke is offline, the Rules step cannot draft, trial, save or approve', async ({ page }) => {
  await mockAudit(page, { observed: true, scope: needsApproval() });
  await page.goto(rulesRoute);
  await expect(page.getByText('Live updates paused')).toBeVisible();
  await expect(button(page, 'Run Trial Again')).toBeDisabled();
  await expect(button(page, 'Approve Scope')).toBeDisabled();
  await openDisclosure(page.getByText('Edit Rules', { exact: true }));
  await expect(button(page, 'Draft Rules Again')).toBeDisabled();
  await expect(button(page, 'Save Rules')).toBeDisabled();
});

test('while Duke is offline, Draft Rules, Run Trial and Create Private Copy are disabled', async ({ page }) => {
  await mockAudit(page, { observed: true, scope: emptyScope(), workspace: null });
  await page.goto(copyRoute);
  await expect(page.getByText('Live updates paused')).toBeVisible();
  await expect(button(page, 'Create Private Copy')).toBeDisabled();
  await mockAudit(page, { observed: true, scope: emptyScope() });
  await page.goto(rulesRoute);
  await expect(button(page.locator('.scope-status'), 'Draft Rules')).toBeDisabled();
  await mockAudit(page, { observed: true, scope: savedScope() });
  await page.goto(rulesRoute);
  await expect(button(page, 'Run Trial')).toBeDisabled();
});

// (g) Approve All Passed locks while it records; Stop ends it after the rule in flight

test('Escape does not close Approve All Passed while it records, Stop ends it, and it can be reopened', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith(decisionRules()) });
  let release = () => {};
  const held = new Promise<void>(resolve => { release = resolve; });
  let commits = 0;
  await page.route('**/api/v1/decisions/commit', async route => {
    commits++;
    if (commits === 1) await held;
    return route.fallback();
  });
  await page.goto(resultsRoute);
  await button(passedRegion(page), 'Approve All Passed (3)').click();
  const dialog = page.getByRole('dialog', { name: 'Approve All Passed' });
  await button(dialog, 'Approve 3 Rules').click();
  await expect.poll(() => commits).toBe(1);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeVisible();
  await expect(button(dialog, 'Stop')).toBeEnabled();
  await expect(button(passedRegion(page), 'Approve All Passed (3)')).toBeDisabled();
  await expect(rowButton(violated(page), 'Approve')).toBeDisabled();
  await expect(rowButton(passed(page).first(), 'Approve')).toBeDisabled();
  await button(dialog, 'Stop').click();
  release();
  await expect(dialog.getByRole('status')).toHaveText('1 of 3 recorded');
  await expect(dialog.getByText('Not Recorded:', { exact: true }).locator('xpath=following-sibling::ul[1]/li')).toHaveText(['Fills never exceed the order quantity.', 'Orders are acknowledged.']);
  expect(commits).toBe(1);
  await expect.poll(() => mock.bodies).toEqual([decide('XCHG-003'), commit]);
  await button(dialog.locator('.dialog-actions'), 'Close').click();
  await expect(dialog).toHaveCount(0);
  await button(passedRegion(page), 'Approve All Passed (2)').click();
  await expect(page.getByRole('dialog', { name: 'Approve All Passed' }).getByRole('button', { name: 'Approve 2 Rules', exact: true })).toBeVisible();
});

// (h) What Approve All Passed and the answers include

test('Approve All Passed leaves out a passed rule the person left unresolved', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([...decisionRules(), { ...passing('XCHG-008', 'Sequence numbers never repeat.'), decision: { status: 'unresolved' } }]) });
  await page.goto(resultsRoute);
  await button(passedRegion(page), 'Approve All Passed (3)').click();
  const dialog = page.getByRole('dialog', { name: 'Approve All Passed' });
  await expect(dialog.locator('ul.audit-list > li')).toHaveText(['Cancel leaves no open orders.', 'Fills never exceed the order quantity.', 'Orders are acknowledged.']);
  await button(dialog.locator('.dialog-actions'), 'Cancel').click();
  const unresolved = passed(page).filter({ hasText: 'Sequence numbers never repeat.' });
  await expect(unresolved).toContainText('Left Unresolved');
  await expect(rowButton(unresolved, 'Approve')).toBeEnabled();
});

test('a second Answer click cannot record the answer twice, and the control stays disabled until the question is answered', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWithQuestions(decisionRules()) });
  let release = () => {};
  const held = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/decisions/prepare', async route => {
    if (route.request().postDataJSON().kind === 'intent.answers') await held;
    return route.fallback();
  });
  await page.goto(resultsRoute);
  const card = page.locator('li').filter({ hasText: 'Should a cancel that races a fill' });
  await card.getByLabel('Your Answer').fill('Yes, the accepted quantity stays the same.');
  const answer = rowButton(card, 'Answer');
  await answer.click();
  await expect(answer).toBeDisabled();
  release();
  await expect(page.getByRole('button', { name: /^Answer: / })).toHaveCount(0);
  await expect.poll(() => mock.bodies.filter(item => item.path === '/decisions/prepare' && item.body?.kind === 'intent.answers')).toHaveLength(1);
  expect(mock.bodies.filter(item => item.path === '/decisions/commit')).toHaveLength(1);
});

test('an answered question whose outcome is unknown shows Decision Unconfirmed and Check Decision in the Answered group', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWithQuestions(decisionRules(), ex.auditResultWithQuestions.questions.map((item: Record<string, any>) => item.answer.status === 'answered' ? { ...item, unknownDecision: { requestId: 'intent-answer-1' } } : item)) });
  await page.goto(resultsRoute);
  await openDisclosure(page.getByText('Answered (1)', { exact: true }));
  const answered = page.locator('li').filter({ hasText: 'Is this intended?' });
  await expect(answered.getByText('Decision Unconfirmed', { exact: true })).toBeVisible();
  await rowButton(answered, 'Check Decision').click();
  await expect.poll(() => mock.bodies.filter(item => item.path === '/decisions/reconcile')).toEqual([{ method: 'POST', path: '/decisions/reconcile', body: { requestId: 'intent-answer-1' } }]);
});

test('questions name their source, and violation and passing reasons are plain', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWithQuestions(decisionRules()) });
  await page.goto(resultsRoute);
  await expect(page.locator('li').filter({ hasText: 'Should a cancel that races a fill' }).locator('.audit-note').first()).toHaveText('Deferred requirement');
  await openDisclosure(page.getByText('Answered (1)', { exact: true }));
  await expect(page.locator('li').filter({ hasText: 'Is this intended?' }).locator('.audit-note').first()).toContainText('Uncertain requirement');
  await expect(violated(page).locator('p.audit-note')).toHaveText('The check failed: x002: accepted quantity 4, filled 3, cancelled 0, remaining 0');
  await expect(passed(page).filter({ hasText: 'Cancel leaves no open orders.' }).locator('p.audit-note')).toHaveText('No check ran for this rule.');
});

// (i) Layout and the Rules and Run steps

test('the Round heading row and its select fit a 420 pixel screen', async ({ page }) => {
  await page.setViewportSize({ width: 420, height: 900 });
  await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignStopped, result: resultWith(decisionRules()) });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Round 3 of 3', exact: true })).toBeVisible();
  const select = page.getByLabel('Round', { exact: true });
  const box = await select.boundingBox();
  expect(box && box.x + box.width).toBeLessThanOrEqual(420);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(420);
});

test('the stepper renders without a needs step, marks no step current, and its pills still navigate', async ({ page }) => {
  await mockAudit(page, { needs: needsEmpty, scope: approvedScope(), audits: [] });
  await page.goto(rulesRoute);
  await expect(stepper(page)).toBeVisible();
  await expect(stepper(page).locator('li[data-state="current"]')).toHaveCount(0);
  await expect(stepper(page).getByRole('link', { name: 'Rules', exact: true })).toHaveAttribute('aria-current', 'page');
  await stepper(page).getByRole('link', { name: 'Run Audit', exact: true }).click();
  await expect(page).toHaveURL(/step=run/);
});

test('when Claude is not signed in, the Run sentence says so instead of promising a spend', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [], claude: claudeNotSignedIn });
  await page.goto(runRoute);
  await expect(page.getByText('Claude is not signed in. Choose another backend or sign in in Settings.', { exact: true })).toBeVisible();
  await expect(page.getByText('Up to 30 minutes', { exact: false })).toHaveCount(0);
  await expect(button(page, 'Run Audit')).toBeDisabled();
});

test('while Duke is offline, Approve Scope on the Rules step is disabled', async ({ page }) => {
  await mockAudit(page, { observed: true, scope: needsApproval() });
  await page.goto(rulesRoute);
  await expect(page.getByText('Live updates paused')).toBeVisible();
  await expect(button(page, 'Approve Scope')).toBeDisabled();
});
