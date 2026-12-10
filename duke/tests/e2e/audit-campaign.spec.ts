import { expect, test, type Locator, type Page } from '@playwright/test';
import { approvedScope, audits, auditId, ex, mockAudit, resultWithQuestions, rule, tabTo, workspaceId } from '../fixtures/audit';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
// Answer is named by its action and the question it answers, as in "Answer: Should a cancel that races a fill be covered?".
const rowButton = (scope: Page | Locator, name: string) => scope.getByRole('button', { name: new RegExp(`^${name}: `) });
const resultsRoute = '/projects/p1?view=audit&step=results';
const runStep = /step=run/;
const idPattern = /^[0-9a-f]{32}$/;
const again = (mock: { bodies: { method: string; path: string; body?: Record<string, any> }[] }) => mock.bodies.filter(item => item.path.endsWith('/again'));
const status = (page: Page) => page.getByRole('main').getByRole('status');
const violated = (page: Page) => page.getByRole('region', { name: 'Violated' }).locator('ul.console-list > li');
const answerPrepare = { method: 'POST', path: '/decisions/prepare', body: { kind: 'intent.answers', auditId, questionId: 'Q-7c2e9d4a1b', reason: 'Yes. Add a fill case.' } };
const answerCommit = { method: 'POST', path: '/decisions/commit', body: { requestId: 'intent-answer-1', token: 'example-intent-answer-token' } };
const stoppedRuns: { auditId: string; run: number; againOf: string | null; exitCode: number }[] = ex.campaignStopped.runs;
const [run1Id, , run3Id] = stoppedRuns.map(run => run.auditId);
// A completed member of the campaign, as audit.get returns it. Only the run number, parent and exit code differ between members.
const member = (run: { auditId: string; run: number; againOf: string | null; exitCode: number }) => ({ ...audits.completed, auditId: run.auditId, run: run.run, againOf: run.againOf, exitCode: run.exitCode, exit: { code: run.exitCode, status: 'completed', stop: run.exitCode === 3 ? 'time limit' : null } });
const openQuestion = (page: Page) => page.locator('li').filter({ hasText: 'Should a cancel that races a fill' });

// Answers and Run Another Round. Each test below runs the Results step against the fake Duke.

test('an open question is answered inline, in one step with no review dialog, and then shows as answered', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  await expect(page.getByText('Answered (1)', { exact: true })).toBeVisible();
  const open = openQuestion(page);
  await expect(open.getByLabel('Your Answer', { exact: true })).toBeVisible();
  const answer = rowButton(open, 'Answer');
  await expect(answer).toBeDisabled();
  await open.getByLabel('Your Answer', { exact: true }).fill('   ');
  await expect(answer).toBeDisabled();
  await open.getByLabel('Your Answer', { exact: true }).fill('Yes. Add a fill case.');
  await answer.click();
  await expect.poll(() => mock.bodies).toEqual([answerPrepare, answerCommit]);
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByText('Answered (2)', { exact: true })).toBeVisible();
  await expect(openQuestion(page).getByLabel('Your Answer', { exact: true })).toHaveCount(0);
});

test('a suggested change makes Run Another Round available, Round shows the new run, and round 2 shows in Results', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignAgainBlocked, result: resultWithQuestions([rule({ decision: { status: 'none' } })]) });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Round 1 of 3', exact: true })).toBeVisible();
  await expect(status(page).filter({ hasText: 'Decide every rule above to run another round.' })).toBeVisible();
  await expect(button(page, 'Run Another Round')).toBeDisabled();
  const row = violated(page);
  await rowButton(row, 'Suggest a Change').click();
  await row.getByLabel('Feedback', { exact: true }).fill('Add a case where a cancel races a fill.');
  await button(row, 'Review Suggestion').click();
  await button(page.getByRole('dialog', { name: 'Review Decision' }), 'Record Decision').click();
  await expect(row).toContainText('Suggested a Change');
  await expect(status(page).filter({ hasText: 'Run Another Round starts round 2 of 3' })).toHaveText('Run Another Round starts round 2 of 3 with a fresh state. It carries 1 suggestion, 1 answer and the reviewed file mappings from round 1.');
  await expect(button(page, 'Run Another Round')).toBeEnabled();
  await page.getByLabel('Time Limit', { exact: true }).selectOption({ label: '60 Minutes' });
  await button(page, 'Run Another Round').click();
  await expect(page).toHaveURL(runStep);
  await expect(status(page)).toHaveText('Round 2 of 3 is queued. Position 1 in the queue. Waiting for the runner.');
  await expect.poll(() => again(mock)).toEqual([{ method: 'POST', path: `/audits/${auditId}/again`, body: { auditId: expect.stringMatching(idPattern), seconds: 3600 } }]);
  // Duke finishes round 2 with its own result. The audit event refreshes Run and the campaign, as it does in the app.
  const run2Id: string = again(mock)[0].body!.auditId;
  mock.audits = [{ ...audits.completed, auditId: run2Id, run: 2, againOf: auditId, exitCode: 0, exit: { code: 0, status: 'completed', stop: null } }, audits.completed];
  mock.campaign = { ...mock.campaign, runs: mock.campaign.runs.map((run: Record<string, any>) => run.auditId === run2Id ? { ...run, status: 'completed', exitCode: 0, passed: false, rules: [{ obligationId: 'XCHG-002', status: 'violation', decision: 'none' }] } : run) };
  mock.results[run2Id] = resultWithQuestions([rule({ decision: { status: 'none' } })], []);
  await mock.emit(['audit', { auditId: run2Id, workspaceId, status: 'completed', progressBytes: 2048, logBytes: 0 }]);
  await expect(page.getByRole('heading', { name: 'Audit Finished', level: 2 })).toBeVisible();
  await expect(status(page).filter({ hasText: 'Next: Review Results' })).toHaveText('Next: Review Results, then Run Another Round.');
  const requested = page.waitForRequest(request => request.url().endsWith(`/audits/${run2Id}/result`));
  await page.locator('.audit-progress').getByRole('link', { name: 'Review Results', exact: true }).click();
  expect(new URL((await requested).url()).pathname).toBe(`/api/v1/audits/${run2Id}/result`);
  await expect(page.getByRole('heading', { name: 'Round 2 of 3', exact: true })).toBeVisible();
  const roundSelect = page.getByLabel('Round', { exact: true });
  await expect(roundSelect.locator('option')).toHaveText(['Round 1', 'Round 2']);
  await expect(roundSelect).toHaveValue(run2Id);
  await expect(violated(page).first()).toContainText('Each order');
  await expect(status(page).filter({ hasText: 'Decide every rule above to run another round.' })).toBeVisible();
});

test('at round 3 of 3 the campaign is finished: Run Another Round is unavailable, and the reason says to edit the scope', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: stoppedRuns.map(member).reverse(), campaign: ex.campaignStopped, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Round 3 of 3', exact: true })).toBeVisible();
  const roundSelect = page.getByLabel('Round', { exact: true });
  await expect(roundSelect.locator('option')).toHaveText(['Round 1', 'Round 2', 'Round 3']);
  await expect(roundSelect).toHaveValue(run3Id);
  await expect(status(page).filter({ hasText: 'No More Rounds' })).toHaveText('No More Rounds: Three Rounds Edit and approve the scope to start over.');
  await expect(button(page, 'Run Another Round')).toBeDisabled();
  await expect(page.getByLabel('Time Limit', { exact: true })).toHaveCount(0);
  // The finished campaign also stops Run Another Round from an older round.
  await roundSelect.selectOption(run1Id);
  await expect(page.getByRole('heading', { name: 'Round 1 of 3', exact: true })).toBeVisible();
  await expect(button(page, 'Run Another Round')).toBeDisabled();
  expect(again(mock)).toEqual([]);
});

// The browser names each Run Another Round request, and a retry of the same form keeps that name unless Duke refused it.
async function retryRunAgain(page: Page, failure: { status: number; error: string }) {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions, againFailures: [failure] });
  await page.goto(resultsRoute);
  await button(page, 'Run Another Round').click();
  await expect(page.getByRole('alert')).toHaveText(failure.error);
  await button(page, 'Run Another Round').click();
  await expect(page).toHaveURL(runStep);
  const [first, second] = again(mock);
  return { first, second };
}

test('a Run Another Round retry after a 503 sends the same audit ID', async ({ page }) => {
  const { first, second } = await retryRunAgain(page, { status: 503, error: 'Duke is busy. Try again.' });
  expect(first.body).toEqual({ auditId: expect.stringMatching(idPattern), seconds: 1800 });
  expect(second).toEqual(first);
});

test('a Run Another Round retry after a 409 sends a new audit ID', async ({ page }) => {
  const { first, second } = await retryRunAgain(page, { status: 409, error: 'Decide every rule of round 1 before running again.' });
  expect(first.body?.auditId).toMatch(idPattern);
  expect(second.body?.auditId).toMatch(idPattern);
  expect(second.body?.auditId).not.toBe(first.body?.auditId);
});

test('an older round selected disables Run Another Round, and the note says to select the latest round', async ({ page }) => {
  // Rounds 1 and 2 are completed and the campaign is open, so round 2 is the latest and Run Another Round is available from it.
  const campaign = { ...ex.campaignStopped, stop: null, runs: ex.campaignStopped.runs.slice(0, 2) };
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Round 2 of 3', exact: true })).toBeVisible();
  await expect(button(page, 'Run Another Round')).toBeEnabled();
  await page.getByLabel('Round', { exact: true }).selectOption(run1Id);
  await expect(page.getByRole('heading', { name: 'Round 1 of 3', exact: true })).toBeVisible();
  await expect(status(page).filter({ hasText: 'Run Another Round is available from the latest round.' })).toBeVisible();
  await expect(button(page, 'Run Another Round')).toBeDisabled();
  expect(again(mock)).toEqual([]);
});

test('a Run Another Round refused with 409 refetches the campaign, so its stop note shows', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions, againFailures: [{ status: 409, error: 'Three rounds reached.' }] });
  await page.goto(resultsRoute);
  await expect(button(page, 'Run Another Round')).toBeEnabled();
  // Duke finished the campaign after the page loaded; the browser learns of it from the refused request.
  mock.campaign = ex.campaignStopped;
  await button(page, 'Run Another Round').click();
  await expect(page.getByRole('alert')).toHaveText('Three rounds reached.');
  await expect(status(page).filter({ hasText: 'No More Rounds' })).toHaveText('No More Rounds: Three Rounds Edit and approve the scope to start over.');
  await expect(button(page, 'Run Another Round')).toBeDisabled();
  expect(again(mock)).toHaveLength(1);
});

// Keyboard

test('a keyboard-only pass answers a question and records it, with no dialog', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  const open = openQuestion(page);
  await tabTo(page, open.getByLabel('Your Answer', { exact: true }));
  await page.keyboard.type('Yes. Add a fill case.');
  await tabTo(page, rowButton(open, 'Answer'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies).toEqual([answerPrepare, answerCommit]);
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByText('Answered (2)', { exact: true })).toBeVisible();
});
