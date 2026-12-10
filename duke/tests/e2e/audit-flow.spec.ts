import { expect, test, type Locator, type Page } from '@playwright/test';
import { approvedScope, audits, auditId, contrast, dryRunRecord, emptyScope, failedDryRun, fasRecord, finishCopy, manifest, mockAudit, needsApproval, openDisclosure, operationId, resultWith, rule, scopeDigest, tabTo, workspaceId, ex } from '../fixtures/audit';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const link = (scope: Page | Locator, name: string) => scope.getByRole('link', { name, exact: true });
const statusText = (page: Page) => page.getByRole('main').getByRole('status');
const copyRoute = '/projects/p1?view=audit&step=copy';
const rulesRoute = '/projects/p1?view=audit&step=rules';
const runRoute = '/projects/p1?view=audit&step=run';
const resultsRoute = '/projects/p1?view=audit&step=results';
const planText = ex.scopeSaveRequest.params.plan.map((argv: string[]) => JSON.stringify(argv)).join('\n');
const saveBody = { summary: ex.scopeSaveRequest.params.summary, plan: ex.scopeSaveRequest.params.plan, manifest, requirements: [] };
const scopeSavePath = `/workspaces/${workspaceId}/scope`;
const decisionPrepare = (action: string) => ({ method: 'POST', path: '/decisions/prepare', body: { kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action } });
const decisionCommit = { method: 'POST', path: '/decisions/commit', body: { requestId: 'rule-decision-1', token: 'rule-decision-token' } };
// The rule rows of a Results group. Each row is a list item directly under the group's list.
const group = (page: Page, name: string) => page.getByRole('region', { name, exact: true }).locator('ul.console-list > li');
const editRules = (page: Page) => openDisclosure(page.getByText('Edit Rules', { exact: true }));
const detailsToggle = (scope: Page | Locator) => scope.locator('summary').filter({ hasText: /^Details$/ }).first();
// Row buttons are named by their action and the rule or question they act on, as in "Approve: Cancel leaves no open orders."
const rowButton = (scope: Page | Locator, name: string) => scope.getByRole('button', { name: new RegExp(`^${name}: `) });

// The Approve Scope dialog shows plain facts first; the digests, tables and inputs are in its Details, which these tests read.
async function openScopeReview(page: Page) {
  await page.goto(rulesRoute);
  await button(page, 'Approve Scope').click();
  const dialog = page.getByRole('dialog', { name: 'Approve Scope' });
  await openDisclosure(detailsToggle(dialog));
  return dialog;
}

async function fillScopeForm(page: Page) {
  await editRules(page);
  await page.getByLabel('Summary').fill(ex.scopeSaveRequest.params.summary);
  await page.getByLabel('Capability').fill('exchange');
  await page.getByLabel('Components').fill('engine: src/engine.rs\ncontract: docs/contract.md');
  await page.getByLabel('Check Plan').fill(planText);
}

// Private Copy

test('no Private Copy offers templates, posts the chosen one, and then links to Rules', async ({ page }) => {
  const mock = await mockAudit(page, { workspace: null });
  await page.goto(copyRoute);
  await expect(page.getByText('Mentat clones this repository into the Private Copy. The original is never written.')).toBeVisible();
  await page.getByLabel('Template').selectOption('python');
  await button(page, 'Create Private Copy').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/projects/p1/workspace', body: { template: 'python' } }]);
  await expect(statusText(page)).toContainText('Creating Private Copy… Building the runner image can take several minutes.');
  finishCopy(mock);
  await expect(page.locator('.workspace-facts')).toContainText(ex.workspaceRecord.copy);
  await expect(link(page, 'Continue to Rules')).toHaveAttribute('href', rulesRoute);
});

test('a Private Copy still being built resumes its progress and then becomes ready', async ({ page }) => {
  const mock = await mockAudit(page, { workspace: null, creating: { operationId }, receipts: { [operationId]: { operationId, kind: 'workspace.create', status: 'running' } } });
  await page.goto(copyRoute);
  await expect(statusText(page)).toContainText('Creating Private Copy…');
  finishCopy(mock);
  await expect(page.locator('.workspace-facts')).toContainText(ex.workspaceRecord.branch);
});

test('a failed Private Copy shows the error and Open Settings when Mentat names a setup action', async ({ page }) => {
  await mockAudit(page, { workspace: null, receipts: { [operationId]: { operationId, kind: 'workspace.create', status: 'failed', error: 'Docker build failed with exit status 1.', next: 'start_runner' } } });
  await page.goto(copyRoute);
  await button(page, 'Create Private Copy').click();
  await expect(page.getByRole('alert')).toContainText('Docker build failed with exit status 1.');
  await expect(link(page, 'Open Settings')).toHaveAttribute('href', '/settings');
  await expect(button(page, 'Create Private Copy')).toBeEnabled();
});

test('a failed Private Copy without a setup action omits Open Settings', async ({ page }) => {
  await mockAudit(page, { workspace: null, receipts: { [operationId]: { operationId, kind: 'workspace.create', status: 'failed', error: 'Clone failed.', next: 'none' } } });
  await page.goto(copyRoute);
  await button(page, 'Create Private Copy').click();
  await expect(page.getByRole('alert')).toContainText('Clone failed.');
  await expect(link(page, 'Open Settings')).toHaveCount(0);
  await expect(page.getByText('Fix the reported error, then select Create Private Copy again.')).toBeVisible();
});

// Rules

test('an empty scope shows the form under Edit Rules and no approval', async ({ page }) => {
  await mockAudit(page, { scope: emptyScope() });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toHaveText('No rules yet. Draft them from the Private Copy, or write them in Edit Rules.');
  await editRules(page);
  await expect(page.getByLabel('Summary')).toBeVisible();
  await expect(page.getByLabel('Capability')).toBeVisible();
  await expect(page.getByText('Paste Manifest JSON')).toBeVisible();
  await expect(button(page, 'Save Rules')).toBeVisible();
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
});

test('client-side errors name each unreadable line and send nothing', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto(rulesRoute);
  await editRules(page);
  await page.getByLabel('Summary').fill('Exchange order book');
  await page.getByLabel('Capability').fill('exchange');
  await page.getByLabel('Components').fill('engine src/engine.rs');
  await page.getByLabel('Check Plan').fill('cargo test\n["sh","scripts/run-suite.sh","x002","--locked"]');
  await button(page, 'Save Rules').click();
  const errors = page.getByRole('alert');
  await expect(errors).toContainText('The rules were not saved.');
  await expect(errors).toContainText('Check plan line 1 must be a JSON list of arguments, such as ["cargo", "test"].');
  await expect(errors).toContainText('Component line 1 must read "id: path".');
  await expect(errors).not.toContainText('Check plan line 2');
  expect(mock.bodies).toEqual([]);
});

test('a valid scope posts the exact save body and reports the seeded requirements', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto(rulesRoute);
  await fillScopeForm(page);
  await button(page, 'Add Rule').click();
  const obligation = page.locator('fieldset.scope-obligation').first();
  await obligation.getByLabel('ID', { exact: true }).fill('XCHG-002');
  await obligation.getByLabel('Requirement ID (Optional)').fill(manifest.obligations[0].requirement_id);
  await obligation.getByLabel('Source', { exact: true }).fill('docs/contract.md');
  await obligation.getByLabel('Components', { exact: true }).fill('engine');
  await obligation.getByLabel('Statement').fill(manifest.obligations[0].statement);
  await obligation.getByRole('checkbox', { name: 'sh scripts/run-suite.sh x002 --locked', exact: true }).check();
  await button(page, 'Save Rules').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: scopeSavePath, body: saveBody }]);
  await expect(page.getByRole('status').filter({ hasText: 'requirements seeded across 6 areas' })).toHaveText('Saved · 6 requirements seeded across 6 areas');
});

test('a rejected scope lists the server errors, and a failed request shows its message', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope(), scopeSaved: ex.scopeInvalid });
  await page.goto(rulesRoute);
  await editRules(page);
  await page.getByLabel('Summary').fill('Exchange order book');
  await page.getByLabel('Capability').fill('exchange');
  await button(page, 'Save Rules').click();
  await expect(page.getByRole('alert')).toContainText(ex.scopeInvalid.errors[0]);
  mock.saveError = 'Mentat could not write the audit copy.';
  await button(page, 'Save Rules').click();
  await expect(page.getByRole('alert')).toContainText('Mentat could not write the audit copy.');
  await expect(page.getByRole('alert')).not.toContainText(ex.scopeInvalid.errors[0]);
});

test('a pasted manifest fills the form and posts without source_revision', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto(rulesRoute);
  await editRules(page);
  await openDisclosure(page.getByText('Paste Manifest JSON', { exact: true }));
  await page.getByLabel('Manifest JSON').fill(JSON.stringify({ ...manifest, source_revision: ex.scopeSaved.revision }));
  await button(page, 'Fill Form from Manifest').click();
  await expect(page.getByLabel('Capability')).toHaveValue('exchange');
  await expect(page.locator('fieldset.scope-obligation').first().getByLabel('ID', { exact: true })).toHaveValue('XCHG-002');
  await page.getByLabel('Summary').fill(ex.scopeSaveRequest.params.summary);
  await page.getByLabel('Check Plan').fill(planText);
  await button(page, 'Save Rules').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: scopeSavePath, body: saveBody }]);
  expect(JSON.stringify(mock.bodies)).not.toContain('source_revision');
});

test('a malformed pasted manifest explains what it needs', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto(rulesRoute);
  await editRules(page);
  await openDisclosure(page.getByText('Paste Manifest JSON', { exact: true }));
  await page.getByLabel('Manifest JSON').fill('{"components": []}');
  await button(page, 'Fill Form from Manifest').click();
  await expect(page.getByRole('alert')).toContainText('It needs notes_path, components and obligations.');
  expect(mock.bodies).toEqual([]);
});

test('a scope that needs approval offers Approve Scope with the trial result', async ({ page }) => {
  await mockAudit(page, { scope: needsApproval() });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toHaveText('2 of 2 checks pass on current code. Approve the rules before the audit starts.');
  await expect(button(page, 'Approve Scope')).toBeEnabled();
  await expect(button(page, 'Run Trial Again')).toBeVisible();
});

test('an approved scope names the next step and offers no approval', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope() });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toHaveText('Scope approved.');
  await expect(link(page, 'Continue to Run Audit')).toHaveAttribute('href', runRoute);
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
});

test('a stale scope asks to be saved again', async ({ page }) => {
  await mockAudit(page, { scope: { ...needsApproval(), status: 'stale', approval: { status: 'unavailable' } } });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toHaveText('The copy changed since these rules were saved. Save the rules again in Edit Rules.');
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
  // Edit Rules opens and takes focus from the status line.
  await button(page.locator('.scope-status'), 'Edit Rules').click();
  await expect(page.getByLabel('Summary')).toBeVisible();
  await expect(page.locator('summary').filter({ hasText: /^Edit Rules$/ })).toBeFocused();
});

test('an unavailable approval asks to be saved again', async ({ page }) => {
  await mockAudit(page, { scope: { ...needsApproval(), approval: { status: 'unavailable' } } });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toContainText('Approval is unavailable for these rules');
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
});

// Run

test('the Run step requires an approved scope before auditing', async ({ page }) => {
  await mockAudit(page, { scope: needsApproval(), audits: [] });
  await page.goto(runRoute);
  await expect(statusText(page)).toHaveText('Approve Scope before running an audit. Open Rules');
  await expect(link(page, 'Open Rules')).toHaveAttribute('href', rulesRoute);
  await expect(button(page, 'Run Audit')).toHaveCount(0);
});

test('an approved scope starts the default 30 minute audit', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [] });
  await page.goto(runRoute);
  await openDisclosure(page.getByText('Change Limits and Backend', { exact: true }));
  await expect(page.getByLabel('Time Limit').locator('option')).toHaveText(['30 Minutes', '60 Minutes']);
  await button(page, 'Run Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(/^[0-9a-f]{32}$/), workspaceId, backend: 'claude', seconds: 1800, costCap: 2 } }]);
  await expect(statusText(page)).toContainText('Round 1 of 3 is queued. Position 2 in the queue. Waiting for the runner.');
});

test('a queued audit can be canceled, and then shows that it is stopping', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.queued] });
  await page.goto(runRoute);
  await expect(statusText(page)).toContainText('Round 1 of 3 is queued. Position 2 in the queue. Waiting for the runner.');
  await button(page, 'Cancel Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: `/audits/${auditId}/cancel` }]);
  await expect(statusText(page).filter({ hasText: 'Stopping agents and containers…' })).toBeVisible();
  await expect(button(page, 'Cancel Audit')).toHaveCount(0);
});

test('a running audit shows its progress sentence, and its meter and job table in Details', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.running] });
  await page.goto(runRoute);
  await expect(statusText(page)).toContainText('Round 1 of 3 is running. 1 minute 35 seconds of 30 minutes elapsed, $0.42 spent so far.');
  await openDisclosure(detailsToggle(page));
  const meter = page.locator('.audit-meter');
  await expect(meter.getByText('Agent Session')).toBeVisible();
  await expect(meter.getByText('1:35 of 30:00')).toBeVisible();
  // The API key backend reports spend in dollars, not tokens.
  await expect(meter.getByText('$0.42 of $2.00')).toBeVisible();
  const jobs = page.getByRole('region', { name: 'Audit Jobs' });
  await expect(jobs.getByRole('columnheader')).toHaveText(['Job', 'Kind', 'Role', 'Status', 'Attempt']);
  await expect(jobs.getByRole('row')).toHaveCount(3);
  await expect(jobs.getByRole('row').nth(2)).toContainText('XCHG-002');
  await expect(jobs.getByRole('row').nth(2)).toContainText('auditor');
  await expect(jobs.getByRole('row').nth(2)).toContainText('running');
  await expect(button(page, 'Cancel Audit')).toBeEnabled();
});

test('elapsed time is flagged only once it passes the limit', async ({ page }) => {
  const usage = audits.running.usage;
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [{ ...audits.running, usage: { ...usage, elapsedSeconds: 1800 } }] });
  await page.goto(runRoute);
  await openDisclosure(detailsToggle(page));
  await expect(page.getByText('30:00 of 30:00')).toBeVisible();
  await expect(page.getByText('Over Limit')).toHaveCount(0);
  mock.audits = [{ ...audits.running, usage: { ...usage, elapsedSeconds: 1801 } }];
  await page.reload();
  await openDisclosure(detailsToggle(page));
  await expect(page.getByText('30:01 of 30:00 · Over Limit')).toBeVisible();
});

test('a stopping audit says so and offers no cancel', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.cancelRequested] });
  await page.goto(runRoute);
  await expect(statusText(page).filter({ hasText: 'Stopping agents and containers…' })).toBeVisible();
  await expect(button(page, 'Cancel Audit')).toHaveCount(0);
});

test('a completed audit offers Review Results, and notes its stop reason only when it stopped at a limit', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [{ ...audits.completed, exitCode: 0, exit: { code: 0, status: 'completed', stop: null } }] });
  await page.goto(runRoute);
  await expect(page.getByRole('heading', { name: 'Audit Finished', level: 2 })).toBeVisible();
  await expect(page.getByText(/^Stopped at/)).toHaveCount(0);
  await expect(button(page, 'Run Audit')).toBeEnabled();
  mock.audits = [{ ...audits.completed, exitCode: 3, exit: { code: 3, status: 'completed', stop: 'time limit' } }];
  // Duke records the run in the campaign once it is complete, so Run offers Review Results instead of Run Audit.
  mock.campaign = ex.campaignOpen;
  await page.reload();
  await expect(statusText(page).filter({ hasText: 'Stopped at' })).toHaveText('Stopped at the Time Limit');
  await expect(link(page.locator('.audit-progress'), 'Review Results')).toHaveAttribute('href', resultsRoute);
  await link(page.locator('.audit-progress'), 'Review Results').click();
  await expect(page).toHaveURL(/step=results/);
  await expect(page.getByRole('region', { name: 'Violated' })).toBeVisible();
});

test('a failed audit shows its error and its run log, and offers Run Audit', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.failed] });
  await page.goto(runRoute);
  await expect(page.getByRole('heading', { name: 'Audit Failed', level: 2 })).toBeVisible();
  await expect(page.getByRole('alert')).toContainText('Docker build failed with exit status 1.');
  await openDisclosure(detailsToggle(page));
  await expect(page.getByRole('log', { name: 'Run Log' })).toContainText('Step 3/3 : RUN verify');
  await expect(button(page, 'Run Audit')).toBeEnabled();
});

test('an interrupted audit says to start a new one', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.interrupted] });
  await page.goto(runRoute);
  await expect(statusText(page).filter({ hasText: 'Mentat stopped unexpectedly.' })).toContainText('Mentat stopped unexpectedly. Start a new audit.');
  await expect(button(page, 'Run Audit')).toBeEnabled();
});

test('a canceled audit says to start a new one when ready', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.canceled] });
  await page.goto(runRoute);
  await expect(statusText(page).filter({ hasText: 'Canceled.' })).toContainText('Canceled. Start a new audit when ready.');
  await expect(button(page, 'Run Audit')).toBeEnabled();
});

// Results

test('no completed audit shows No Results Yet, and a running audit does not count', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.running] });
  await page.goto(resultsRoute);
  await expect(page.getByText('No Results Yet')).toBeVisible();
  await expect(page.getByText('Run Audit to see its results.')).toBeVisible();
});

test('results come from the newest completed audit, with the reason, the decision and the details of each rule', async ({ page }) => {
  const newer = { ...audits.running, auditId: '0'.repeat(32) };
  const gapRule = rule({ obligationId: 'XCHG-002', gaps: [{ unmapped_paths: ['src/engine.rs'] }, { unestablished_requirement: manifest.obligations[0].requirement_id }, { unestablished_dependencies: ['XCHG-001'] }], decision: { status: 'none' } });
  const passRule = rule({ obligationId: 'XCHG-003', statement: 'Cancel leaves no open orders.', status: 'pass', gaps: [], checks: [], decision: { status: 'approve', entry: { ...ex.ruleDecisionEntry, choice: 'approve', reason: undefined } } });
  await mockAudit(page, { scope: approvedScope(), audits: [newer, audits.completed], campaign: ex.campaignOpen, result: resultWith([gapRule, passRule]) });
  const requested = page.waitForRequest(request => request.url().includes('/result'));
  await page.goto(resultsRoute);
  expect(new URL((await requested).url()).pathname).toBe(`/api/v1/audits/${auditId}/result`);
  await expect(page.getByRole('heading', { name: 'Round 1 of 3', exact: true })).toBeVisible();
  const row = group(page, 'Violated').first();
  await expect(row).toContainText('Unmapped: src/engine.rs');
  await expect(rowButton(row, 'Approve')).toBeEnabled();
  await openDisclosure(row.locator('summary').filter({ hasText: /^Details$/ }));
  await expect(row).toContainText('Rule ID');
  await expect(row).toContainText('XCHG-002');
  await expect(row).toContainText('Requirement Not Established');
  await expect(row).toContainText('Dependencies Not Established: XCHG-001');
  await expect(row).toContainText('sh scripts/run-suite.sh x002 --locked');
  const passRow = group(page, 'Passed').first();
  await expect(passRow).toContainText('Approved');
  await expect(passRow.getByRole('button', { name: /^(Approve|Suggest a Change|Leave Unresolved): / })).toHaveCount(0);
  await openDisclosure(page.locator('.audit-results > details > summary'));
  await expect(page.locator('.audit-results').getByText(ex.auditResult.compositionDigest, { exact: true })).toBeVisible();
  await expect(page.locator('.audit-results').getByText(scopeDigest, { exact: true })).toBeVisible();
});

test('an unknown rule decision offers Check Decision, which reconciles it', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' }, unknownDecision: { requestId: 'rule-decision-2' } })]) });
  await page.goto(resultsRoute);
  const row = group(page, 'Violated').first();
  await expect(row).toContainText('Decision Unconfirmed');
  await rowButton(row, 'Check Decision').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/reconcile', body: { requestId: 'rule-decision-2' } }]);
  await expect(row).toContainText('Suggested a Change');
  await expect(row).not.toContainText('Decision Unconfirmed');
});

test('Suggest a Change needs non-blank feedback, then Record Decision posts the trimmed reason', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' } })]) });
  await page.goto(resultsRoute);
  const row = group(page, 'Violated').first();
  await rowButton(row, 'Suggest a Change').click();
  const feedback = row.getByLabel('Feedback', { exact: true });
  const review = button(row, 'Review Suggestion');
  await expect(review).toBeDisabled();
  await feedback.fill('   ');
  await expect(review).toBeDisabled();
  await feedback.fill('  Add a case where a cancel races a fill.  ');
  await expect(review).toBeEnabled();
  await review.click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/prepare', body: { kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action: 'suggest', reason: 'Add a case where a cancel races a fill.' } }]);
  const record = page.getByRole('dialog', { name: 'Review Decision' });
  await expect(record.getByText(auditId, { exact: true })).toBeVisible();
  await expect(record.getByText('XCHG-002', { exact: true })).toBeVisible();
  await expect(record.getByText(ex.auditResult.compositionDigest, { exact: true })).toBeVisible();
  await expect(record.getByText('Suggest a Change', { exact: true })).toBeVisible();
  await expect(record.getByText('Add a case where a cancel races a fill.', { exact: true })).toBeVisible();
  await button(record, 'Record Decision').click();
  await expect.poll(() => mock.bodies.at(-1)).toEqual(decisionCommit);
  await expect(row).toContainText('Suggested a Change');
});

// One row button opens the one review dialog; Record Decision then commits what that dialog prepared.
for (const [label, action, outcome] of [['Approve', 'approve', 'Approved'], ['Leave Unresolved', 'unresolved', 'Left Unresolved']] as const) {
  test(`${label} records its rule decision with one review and no feedback`, async ({ page }) => {
    const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' } })]) });
    await page.goto(resultsRoute);
    const row = group(page, 'Violated').first();
    await rowButton(row, label).click();
    await expect(page.getByRole('dialog')).toHaveCount(1);
    await expect.poll(() => mock.bodies).toEqual([decisionPrepare(action)]);
    const record = page.getByRole('dialog', { name: 'Review Decision' });
    await button(record, 'Record Decision').click();
    await expect.poll(() => mock.bodies.at(-1)).toEqual(decisionCommit);
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(row).toContainText(outcome);
  });
}

// Gate A

test('Approve Scope prepares the approval, and commits its token', async ({ page }) => {
  const mock = await mockAudit(page);
  const subject = ex.scopeApprovalReview.subject;
  const dialog = await openScopeReview(page);
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/prepare', body: { kind: 'scope.approval', workspaceId } }]);
  await expect(dialog.getByText(subject.copy, { exact: true })).toBeVisible();
  await expect(dialog.getByText(subject.revision, { exact: true })).toBeVisible();
  await expect(dialog.getByText(subject.scopeDigest, { exact: true })).toBeVisible();
  await expect(dialog.getByText(subject.fasDigest, { exact: true })).toBeVisible();
  await expect(dialog.getByText(subject.workspaceDigest, { exact: true })).toBeVisible();
  await expect(dialog.getByText(subject.imageId, { exact: true })).toBeVisible();
  await expect(dialog.getByRole('heading', { name: 'Exact Scope Inputs' })).toBeVisible();
  await expect(dialog.getByText('audit-scope.json', { exact: true })).toBeVisible();
  await button(dialog, 'Approve Scope').click();
  await expect.poll(() => mock.bodies.at(-1)).toEqual({ method: 'POST', path: '/decisions/commit', body: { requestId: 'scope-approval-1', token: 'example-scope-approval-token' } });
  await expect(dialog).toBeHidden();
  await expect(statusText(page)).toHaveText('Scope approved.');
});

test('an expired Gate A review cannot be approved', async ({ page }) => {
  await mockAudit(page, { reviewExpiresAt: '2000-01-01T00:00:00+00:00' });
  const dialog = await openScopeReview(page);
  await expect(dialog.getByText('This review has expired. Close it and review again.')).toBeVisible();
  await expect(button(dialog, 'Approve Scope')).toBeDisabled();
});

test('an unknown scope outcome offers Check Decision and blocks a new review until it is reconciled', async ({ page }) => {
  const mock = await mockAudit(page, { scope: { ...needsApproval(), unknownDecision: { requestId: 'scope-approval-1' } } });
  await page.goto(rulesRoute);
  await expect(statusText(page)).toHaveText('A scope decision has an unknown outcome. Check it before approving again.');
  await expect(button(page, 'Approve Scope')).toBeDisabled();
  await button(page, 'Check Decision').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/reconcile', body: { requestId: 'scope-approval-1' } }]);
  await expect(button(page, 'Approve Scope')).toBeEnabled();
});

// §1.6: the Gate A dialog lists the obligations from the audit-scope.json review artifact.
test('the Gate A dialog lists each obligation in a table', async ({ page }) => {
  await mockAudit(page);
  const dialog = await openScopeReview(page);
  await expect(dialog.getByRole('table', { name: 'Rules' })).toContainText('XCHG-002');
});

// Plain facts first: the rule statements and the trial outcome; the digests and tables are in Details.
test('the Approve Scope dialog shows the rules and the trial outcome first, and keeps the digests in Details', async ({ page }) => {
  await mockAudit(page);
  await page.goto(rulesRoute);
  await button(page, 'Approve Scope').click();
  const dialog = page.getByRole('dialog', { name: 'Approve Scope' });
  await expect(dialog.getByRole('heading', { name: 'Rules', exact: true }).locator('xpath=following-sibling::ul[1]/li')).toHaveText([manifest.obligations[0].statement]);
  await expect(dialog.getByText('Trial run: 2 of 2 checks pass.', { exact: true })).toBeVisible();
  await expect(dialog.getByText(ex.scopeApprovalReview.subject.scopeDigest, { exact: true })).toBeHidden();
  await openDisclosure(detailsToggle(dialog));
  await expect(dialog.getByText(ex.scopeApprovalReview.subject.scopeDigest, { exact: true })).toBeVisible();
  await expect(dialog.getByRole('table', { name: 'Rules' })).toContainText('XCHG-002');
});

// The Gate A dialog's sections are found by their headings, since the same commands also appear in the Dry Run table.
const gateSection = (dialog: Locator, heading: string) => dialog.getByRole('heading', { name: heading, exact: true }).locator('xpath=..');
const dryRunSentence = (record: Record<string, any>) => `${record.checks.filter((check: Record<string, any>) => check.status === 'passed').length} of ${record.checks.length} checks pass on ${record.revision.slice(0, 9)}. Healthy code should pass every check.`;

// §1.6: the check plan comes from workspace.json, and the Requirements table lists every FAS record from fas.json.
test('the Gate A dialog shows the check plan and the Requirements table', async ({ page }) => {
  await mockAudit(page);
  const dialog = await openScopeReview(page);
  await expect(gateSection(dialog, 'Check Plan').getByRole('listitem')).toHaveText(['sh scripts/run-suite.sh x001 --locked', 'sh scripts/run-suite.sh x002 --locked']);
  const requirements = gateSection(dialog, 'Requirements').getByRole('table', { name: 'Requirements' });
  await expect(requirements.getByRole('columnheader')).toHaveText(['ID', 'Area', 'Origin', 'Statement']);
  const row = requirements.getByRole('row').nth(1);
  await expect(row).toContainText(fasRecord.requirements[0].id);
  await expect(row).toContainText('Functional');
  await expect(row).toContainText(/intended/i);
  await expect(row).toContainText(fasRecord.requirements[0].statement);
});

test('an uncertain requirement is labelled Unknown in the Requirements table', async ({ page }) => {
  const uncertain = { ...fasRecord.requirements[0], id: '3f1c0a52-7d1e-4b9a-8c2e-5a6d9e0f1b23', area: 'data-api', origin: 'uncertain', statement: 'Orders are never lost on restart.' };
  await mockAudit(page, { review: { dryRun: dryRunRecord, fas: { ...fasRecord, requirements: [...fasRecord.requirements, uncertain] } } });
  const dialog = await openScopeReview(page);
  const row = gateSection(dialog, 'Requirements').getByRole('row', { name: new RegExp(uncertain.id) });
  await expect(row).toContainText(/unknown/i);
  await expect(row).toContainText('Data API');
});

// The Dry Run column and section come from dry-run.json in the review.
test('the Gate A dialog predicts each obligation and lists each dry-run check', async ({ page }) => {
  await mockAudit(page);
  const dialog = await openScopeReview(page);
  const obligation = dialog.getByRole('table', { name: 'Rules' }).getByRole('row', { name: /XCHG-002/ });
  await expect(obligation.getByRole('cell').last()).toContainText(/pass/i);
  await expect(obligation.getByRole('cell').last()).toContainText('Healthy: Pass');
  const dryRun = gateSection(dialog, 'Dry Run');
  await expect(dryRun.getByText(dryRunSentence(dryRunRecord), { exact: true })).toBeVisible();
  const checks = dryRun.getByRole('table', { name: 'Dry Run Checks' });
  await expect(checks.getByRole('columnheader')).toHaveText(['Check', 'Result', 'Exit', 'FAILED Line', 'Output']);
  const first = checks.getByRole('row').nth(1);
  await expect(first.getByRole('cell').nth(2)).toHaveText('0');
  await expect(first.getByRole('cell').nth(3)).toHaveText('None');
  await expect(first.locator('pre')).toContainText('x001: 214 passed');
});

// Mentat stores the first FAILED line in checks[].reason; it is shown once, in the FAILED Line column.
test('a failed check shows the FAILED line Mentat recorded', async ({ page }) => {
  await mockAudit(page, { review: { dryRun: failedDryRun, fas: fasRecord } });
  const dialog = await openScopeReview(page);
  const dryRun = gateSection(dialog, 'Dry Run');
  await expect(dryRun.getByText(dryRunSentence(failedDryRun), { exact: true })).toBeVisible();
  const row = dryRun.getByRole('table', { name: 'Dry Run Checks' }).getByRole('row').nth(2);
  await expect(row.getByRole('cell').nth(1)).toContainText('failed');
  await expect(row.getByRole('cell').nth(1)).not.toContainText('FAILED XCHG-002');
  await expect(row.getByRole('cell').nth(2)).toHaveText('1');
  await expect(row.getByRole('cell').nth(3)).toContainText('FAILED XCHG-002 accepted quantity');
  await expect(row.locator('pre')).toContainText('FAILED XCHG-002 accepted quantity');
  await expect(dialog.getByRole('table', { name: 'Rules' }).getByRole('row', { name: /XCHG-002/ }).getByRole('cell').last()).toContainText(/violation/i);
});

test('the FAILED Line column names the stored reason when the output tail cuts the FAILED line off', async ({ page }) => {
  const cut = { ...failedDryRun, checks: [dryRunRecord.checks[0], { ...failedDryRun.checks[1], stdoutTail: '.\n'.repeat(2000) }] };
  await mockAudit(page, { review: { dryRun: cut, fas: fasRecord } });
  const dialog = await openScopeReview(page);
  const row = gateSection(dialog, 'Dry Run').getByRole('table', { name: 'Dry Run Checks' }).getByRole('row').nth(2);
  await expect(row.getByRole('cell').nth(3)).toContainText('FAILED XCHG-002 accepted quantity');
});

// Keyboard

test('scope approval, a run and a rule decision complete with only Tab, Enter and Space', async ({ page }) => {
  const mock = await mockAudit(page, { campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' } })]), startAs: audits.completed });
  await page.goto(rulesRoute);
  await tabTo(page, button(page, 'Approve Scope'));
  await page.keyboard.press('Enter');
  const approve = page.getByRole('dialog', { name: 'Approve Scope' });
  await tabTo(page, button(approve, 'Approve Scope'));
  await page.keyboard.press('Space');
  await expect(approve).toBeHidden();
  await page.goto(runRoute);
  await tabTo(page, button(page, 'Run Audit'));
  await page.keyboard.press('Enter');
  await tabTo(page, link(page.locator('.audit-progress'), 'Review Results'));
  await page.keyboard.press('Enter');
  const row = group(page, 'Violated').first();
  await tabTo(page, rowButton(row, 'Approve'));
  await page.keyboard.press('Enter');
  const record = page.getByRole('dialog', { name: 'Review Decision' });
  await tabTo(page, button(record, 'Record Decision'));
  await page.keyboard.press('Space');
  await expect.poll(() => mock.bodies).toEqual([
    { method: 'POST', path: '/decisions/prepare', body: { kind: 'scope.approval', workspaceId } },
    { method: 'POST', path: '/decisions/commit', body: { requestId: 'scope-approval-1', token: 'example-scope-approval-token' } },
    { method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(/^[0-9a-f]{32}$/), workspaceId, backend: 'claude', seconds: 1800, costCap: 2 } },
    // The audit started here is the completed one, so its ID is the generated one.
    { method: 'POST', path: '/decisions/prepare', body: { kind: 'rule.decision', auditId: expect.stringMatching(/^[0-9a-f]{32}$/), obligationId: 'XCHG-002', action: 'approve' } },
    decisionCommit,
  ]);
  await expect(row).toContainText('Approved');
});

// Themes

const viewChecks = [
  { step: 'copy', target: (page: Page) => page.locator('.workspace-view > [role="status"]') },
  { step: 'rules', target: (page: Page) => page.locator('.scope-status [role="status"]') },
  { step: 'run', target: (page: Page) => page.locator('.audit-progress > h2') },
  { step: 'results', target: (page: Page) => page.locator('.audit-campaign > h2') },
];
for (const width of [1280, 1440, 1920]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme} theme at ${width}px keeps every audit step readable`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await mockAudit(page, { theme, scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen });
      for (const { step, target } of viewChecks) {
        await page.goto(`/projects/p1?view=audit&step=${step}`);
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        for (const locator of [page.locator('#console-view-title'), target(page)]) {
          await expect(locator, step).toBeVisible();
          const result = await contrast(locator);
          expect(result.ratio, `${step}: ${JSON.stringify(result)}`).toBeGreaterThanOrEqual(4.5);
        }
      }
    });
  }
}
