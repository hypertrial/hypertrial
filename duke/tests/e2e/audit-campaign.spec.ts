import { expect, test, type Locator, type Page } from '@playwright/test';
import { approvedScope, audits, auditId, ex, mockAudit, resultWithQuestions, rule, tabTo, workspaceId } from '../fixtures/audit';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const resultsRoute = '/projects/p1?view=results';
const idPattern = /^[0-9a-f]{32}$/;
const again = (mock: { bodies: { method: string; path: string; body?: Record<string, any> }[] }) => mock.bodies.filter(item => item.path.endsWith('/again'));
const answerPrepare = { method: 'POST', path: '/decisions/prepare', body: { kind: 'intent.answers', auditId, questionId: 'Q-7c2e9d4a1b', reason: 'Yes. Add a fill case.' } };
const answerCommit = { method: 'POST', path: '/decisions/commit', body: { requestId: 'intent-answer-1', token: 'example-intent-answer-token' } };
const stoppedRuns: { auditId: string; run: number; againOf: string | null; exitCode: number }[] = ex.campaignStopped.runs;
const [run1Id, , run3Id] = stoppedRuns.map(run => run.auditId);
// A completed member of the campaign, as audit.get returns it. Only the run number, parent and exit code differ between members.
const member = (run: { auditId: string; run: number; againOf: string | null; exitCode: number }) => ({ ...audits.completed, auditId: run.auditId, run: run.run, againOf: run.againOf, exitCode: run.exitCode, exit: { code: run.exitCode, status: 'completed', stop: run.exitCode === 3 ? 'time limit' : null } });

// Answer and Run Again. Each test below runs the Results view against the fake Duke.

test('an open question is answered in the review, and it shows as Recorded', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  const questions = page.getByRole('region', { name: 'Audit Questions' });
  const answered = questions.getByRole('row', { name: /Is this intended/ });
  const open = questions.getByRole('row', { name: /Should a cancel that races a fill/ });
  await expect(answered).toContainText('Recorded');
  await expect(open).toContainText('Not Answered');
  await button(open, 'Answer Question').click();
  const choose = page.getByRole('dialog', { name: 'Answer Question' });
  const review = button(choose, 'Review Answer');
  await expect(review).toBeDisabled();
  await choose.getByLabel('Answer', { exact: true }).fill('   ');
  await expect(review).toBeDisabled();
  await choose.getByLabel('Answer', { exact: true }).fill('Yes. Add a fill case.');
  await review.click();
  const record = page.getByRole('dialog', { name: 'Review Answer' });
  await expect(record.getByText(auditId, { exact: true })).toBeVisible();
  await expect(record.getByText('Q-7c2e9d4a1b', { exact: true })).toBeVisible();
  await expect(record.getByText('Yes. Add a fill case.', { exact: true })).toBeVisible();
  await button(record, 'Record Answer').click();
  await expect.poll(() => mock.bodies).toEqual([answerPrepare, answerCommit]);
  await expect(open).toContainText('Recorded');
  await expect(open).toContainText('Yes. Add a fill case.');
  await expect(open.getByRole('button')).toHaveCount(0);
});

test('a suggested change makes Run Again available, Run shows the new run, and run 2 shows in Results', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignAgainBlocked, result: resultWithQuestions([rule({ decision: { status: 'none' } })]) });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Run 1 of 3', exact: true })).toBeVisible();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Decide every rule above to run again.' })).toBeVisible();
  await expect(button(page, 'Run Again')).toBeDisabled();
  const row = page.getByRole('region', { name: 'Audit Rules' }).getByRole('row', { name: /XCHG-002/ });
  await button(row, 'Decide Rule').click();
  const choose = page.getByRole('dialog', { name: 'Decide Rule' });
  await choose.getByRole('radio', { name: 'Suggest a Change', exact: true }).check();
  await choose.getByLabel('Feedback').fill('Add a case where a cancel races a fill.');
  await button(choose, 'Review Decision').click();
  await button(page.getByRole('dialog', { name: 'Review Decision' }), 'Record Decision').click();
  await expect(row).toContainText('Suggested a Change');
  await expect(row).toContainText('Recorded');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Run Again starts run 2 of 3' })).toHaveText('Run Again starts run 2 of 3 with a fresh state. It carries 1 suggestion, 1 answer and the reviewed file mappings from run 1.');
  await expect(button(page, 'Run Again')).toBeEnabled();
  await page.getByLabel('Time Limit', { exact: true }).selectOption({ label: '60 Minutes' });
  await button(page, 'Run Again').click();
  await expect(page).toHaveURL(/view=run/);
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Queued: Position 1. Waiting for the runner.' })).toBeVisible();
  await expect.poll(() => again(mock)).toEqual([{ method: 'POST', path: `/audits/${auditId}/again`, body: { auditId: expect.stringMatching(idPattern), seconds: 3600 } }]);
  // Duke finishes run 2 with its own result. The audit event refreshes Run and the campaign, as it does in the app.
  const run2Id: string = again(mock)[0].body!.auditId;
  mock.audits = [{ ...audits.completed, auditId: run2Id, run: 2, againOf: auditId, exitCode: 0, exit: { code: 0, status: 'completed', stop: null } }, audits.completed];
  mock.campaign = { ...mock.campaign, runs: mock.campaign.runs.map((run: Record<string, any>) => run.auditId === run2Id ? { ...run, status: 'completed', exitCode: 0, passed: false, rules: [{ obligationId: 'XCHG-002', status: 'violation', decision: 'none' }] } : run) };
  mock.results[run2Id] = resultWithQuestions([rule({ decision: { status: 'none' } })], []);
  await mock.emit(['audit', { auditId: run2Id, workspaceId, status: 'completed', progressBytes: 2048, logBytes: 0 }]);
  await expect(page.getByRole('heading', { name: 'Audit Finished', level: 2 })).toBeVisible();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Next: Review Results, Then Run Again.' })).toBeVisible();
  const requested = page.waitForRequest(request => request.url().endsWith(`/audits/${run2Id}/result`));
  await button(page, 'View Results').click();
  expect(new URL((await requested).url()).pathname).toBe(`/api/v1/audits/${run2Id}/result`);
  await expect(page.getByRole('heading', { name: 'Run 2 of 3', exact: true })).toBeVisible();
  const runSelect = page.getByLabel('Run', { exact: true });
  await expect(runSelect.locator('option')).toHaveText(['Run 1', 'Run 2']);
  await expect(runSelect).toHaveValue(run2Id);
  await expect(page.getByRole('region', { name: 'Audit Rules' }).getByRole('row', { name: /XCHG-002/ })).toContainText('Not Decided');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Decide every rule above to run again.' })).toBeVisible();
});

test('at run 3 of 3 the campaign is finished: Run Again is unavailable, and the reason says to edit the scope', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: stoppedRuns.map(member).reverse(), campaign: ex.campaignStopped, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Run 3 of 3', exact: true })).toBeVisible();
  const runSelect = page.getByLabel('Run', { exact: true });
  await expect(runSelect.locator('option')).toHaveText(['Run 1', 'Run 2', 'Run 3']);
  await expect(runSelect).toHaveValue(run3Id);
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Campaign Finished' })).toHaveText('Campaign Finished: Three Runs Edit and approve the scope to start a new campaign.');
  await expect(button(page, 'Run Again')).toBeDisabled();
  await expect(page.getByLabel('Time Limit', { exact: true })).toHaveCount(0);
  // The finished campaign also stops Run Again from an older run.
  await runSelect.selectOption(run1Id);
  await expect(page.getByRole('heading', { name: 'Run 1 of 3', exact: true })).toBeVisible();
  await expect(button(page, 'Run Again')).toBeDisabled();
  expect(again(mock)).toEqual([]);
});

// The browser names each Run Again request, and a retry of the same form keeps that name unless Duke refused it.
async function retryRunAgain(page: Page, failure: { status: number; error: string }) {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions, againFailures: [failure] });
  await page.goto(resultsRoute);
  await button(page, 'Run Again').click();
  await expect(page.getByRole('alert')).toHaveText(failure.error);
  await button(page, 'Run Again').click();
  await expect(page).toHaveURL(/view=run/);
  const [first, second] = again(mock);
  return { first, second };
}

test('a Run Again retry after a 503 sends the same audit ID', async ({ page }) => {
  const { first, second } = await retryRunAgain(page, { status: 503, error: 'Duke is busy. Try again.' });
  expect(first.body).toEqual({ auditId: expect.stringMatching(idPattern), seconds: 1800 });
  expect(second).toEqual(first);
});

test('a Run Again retry after a 409 sends a new audit ID', async ({ page }) => {
  const { first, second } = await retryRunAgain(page, { status: 409, error: 'Decide every rule of run 1 before running again.' });
  expect(first.body?.auditId).toMatch(idPattern);
  expect(second.body?.auditId).toMatch(idPattern);
  expect(second.body?.auditId).not.toBe(first.body?.auditId);
});

test('an older run selected disables Run Again, and the note says to select the latest run', async ({ page }) => {
  // Runs 1 and 2 are completed and the campaign is open, so run 2 is the latest and Run Again is available from it.
  const campaign = { ...ex.campaignStopped, stop: null, runs: ex.campaignStopped.runs.slice(0, 2) };
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  await expect(page.getByRole('heading', { name: 'Run 2 of 3', exact: true })).toBeVisible();
  await expect(button(page, 'Run Again')).toBeEnabled();
  await page.getByLabel('Run', { exact: true }).selectOption(run1Id);
  await expect(page.getByRole('heading', { name: 'Run 1 of 3', exact: true })).toBeVisible();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Run Again is available from the latest run.' })).toBeVisible();
  await expect(button(page, 'Run Again')).toBeDisabled();
  expect(again(mock)).toEqual([]);
});

test('a Run Again refused with 409 refetches the campaign, so its stop note shows', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions, againFailures: [{ status: 409, error: 'Three runs reached.' }] });
  await page.goto(resultsRoute);
  await expect(button(page, 'Run Again')).toBeEnabled();
  // Duke finished the campaign after the page loaded; the browser learns of it from the refused request.
  mock.campaign = ex.campaignStopped;
  await button(page, 'Run Again').click();
  await expect(page.getByRole('alert')).toHaveText('Three runs reached.');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Campaign Finished' })).toHaveText('Campaign Finished: Three Runs Edit and approve the scope to start a new campaign.');
  await expect(button(page, 'Run Again')).toBeDisabled();
  expect(again(mock)).toHaveLength(1);
});

// Keyboard

test('a keyboard-only pass answers a question, reviews it and records it', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: ex.auditResultWithQuestions });
  await page.goto(resultsRoute);
  const row = page.getByRole('row', { name: /Should a cancel that races a fill/ });
  await tabTo(page, button(row, 'Answer Question'));
  await page.keyboard.press('Enter');
  const choose = page.getByRole('dialog', { name: 'Answer Question' });
  // The answer box has focus when the dialog opens, so the answer is typed without a click.
  await expect(choose.getByLabel('Answer', { exact: true })).toBeFocused();
  await page.keyboard.type('Yes. Add a fill case.');
  await tabTo(page, button(choose, 'Review Answer'));
  await expect(button(choose, 'Review Answer')).toBeEnabled();
  await page.keyboard.press('Enter');
  const record = page.getByRole('dialog', { name: 'Review Answer' });
  await tabTo(page, button(record, 'Record Answer'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies).toEqual([answerPrepare, answerCommit]);
  await expect(row).toContainText('Recorded');
});
