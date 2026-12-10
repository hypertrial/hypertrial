import { expect, test, type Locator, type Page } from '@playwright/test';
import { approvedScope, audits, auditId, contrast, dryRunRecord, emptyScope, ex, failedDryRun, fasRecord, finishCopy, manifest, mockAudit, needsApproval, operationId, resultWith, rule, scopeDigest, tabTo, workspaceId } from '../fixtures/audit';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const planText = ex.scopeSaveRequest.params.plan.map((argv: string[]) => JSON.stringify(argv)).join('\n');
const saveBody = { summary: ex.scopeSaveRequest.params.summary, plan: ex.scopeSaveRequest.params.plan, manifest, requirements: [] };
const scopeSavePath = `/workspaces/${workspaceId}/scope`;

async function openScopeReview(page: Page) {
  await page.goto('/projects/p1?view=scope');
  await button(page, 'Review Scope').click();
  return page.getByRole('dialog', { name: 'Approve Audit Scope' });
}

async function fillScopeForm(page: Page) {
  await page.getByLabel('Summary').fill(ex.scopeSaveRequest.params.summary);
  await page.getByLabel('Capability').fill('exchange');
  await page.getByLabel('Components').fill('engine: src/engine.rs\ncontract: docs/contract.md');
  await page.getByLabel('Check Plan').fill(planText);
}

// Workspace

test('no Audit Copy offers templates, posts the chosen one, and then links to Scope', async ({ page }) => {
  const mock = await mockAudit(page, { workspace: null });
  await page.goto('/projects/p1?view=workspace');
  await expect(page.getByText('Mentat clones this repository into a private copy. The original is never written.')).toBeVisible();
  await page.getByLabel('Template').selectOption('python');
  await button(page, 'Create Audit Copy').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/projects/p1/workspace', body: { template: 'python' } }]);
  await expect(page.getByRole('main').getByRole('status')).toContainText('Creating Audit Copy… Building the runner image can take several minutes.');
  finishCopy(mock);
  await expect(page.locator('.workspace-facts')).toContainText(ex.workspaceRecord.copy);
  await expect(page.getByRole('link', { name: 'Define the Scope' })).toHaveAttribute('href', '/projects/p1?view=scope');
});

test('an Audit Copy still being built resumes its progress and then becomes ready', async ({ page }) => {
  const mock = await mockAudit(page, { workspace: null, creating: { operationId }, receipts: { [operationId]: { operationId, kind: 'workspace.create', status: 'running' } } });
  await page.goto('/projects/p1?view=workspace');
  await expect(page.getByRole('main').getByRole('status')).toContainText('Creating Audit Copy…');
  finishCopy(mock);
  await expect(page.locator('.workspace-facts')).toContainText(ex.workspaceRecord.branch);
});

test('a failed Audit Copy shows the error and Open Setup when Mentat names a setup action', async ({ page }) => {
  await mockAudit(page, { workspace: null, receipts: { [operationId]: { operationId, kind: 'workspace.create', status: 'failed', error: 'Docker build failed with exit status 1.', next: 'start_runner' } } });
  await page.goto('/projects/p1?view=workspace');
  await button(page, 'Create Audit Copy').click();
  await expect(page.getByRole('alert')).toContainText('Docker build failed with exit status 1.');
  await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveAttribute('href', '/settings');
  await expect(button(page, 'Create Audit Copy')).toBeEnabled();
});

test('a failed Audit Copy without a setup action omits Open Setup', async ({ page }) => {
  await mockAudit(page, { workspace: null, receipts: { [operationId]: { operationId, kind: 'workspace.create', status: 'failed', error: 'Clone failed.', next: 'none' } } });
  await page.goto('/projects/p1?view=workspace');
  await button(page, 'Create Audit Copy').click();
  await expect(page.getByRole('alert')).toContainText('Clone failed.');
  await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveCount(0);
  await expect(page.getByText('Fix the reported error, then select Create Audit Copy again.')).toBeVisible();
});

// Scope

test('an empty scope shows the form and no approval status', async ({ page }) => {
  await mockAudit(page, { scope: emptyScope() });
  await page.goto('/projects/p1?view=scope');
  await expect(page.getByLabel('Summary')).toBeVisible();
  await expect(page.getByLabel('Capability')).toBeVisible();
  await expect(page.getByText('Paste Manifest JSON')).toBeVisible();
  await expect(button(page, 'Save Scope')).toBeVisible();
  await expect(button(page, 'Review Scope')).toHaveCount(0);
});

test('client-side errors name each unreadable line and send nothing', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto('/projects/p1?view=scope');
  await page.getByLabel('Summary').fill('Exchange order book');
  await page.getByLabel('Capability').fill('exchange');
  await page.getByLabel('Components').fill('engine src/engine.rs');
  await page.getByLabel('Check Plan').fill('cargo test\n["sh","scripts/run-suite.sh","x002","--locked"]');
  await button(page, 'Save Scope').click();
  const errors = page.getByRole('alert');
  await expect(errors).toContainText('The scope was not saved.');
  await expect(errors).toContainText('Check plan line 1 must be a JSON list of arguments, such as ["cargo", "test"].');
  await expect(errors).toContainText('Component line 1 must read "id: path".');
  await expect(errors).not.toContainText('Check plan line 2');
  expect(mock.bodies).toEqual([]);
});

test('a valid scope posts the exact save body and reports the seeded requirements', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto('/projects/p1?view=scope');
  await fillScopeForm(page);
  await page.getByRole('button', { name: 'Add Obligation' }).click();
  const obligation = page.locator('fieldset.scope-obligation').first();
  await obligation.getByLabel('ID', { exact: true }).fill('XCHG-002');
  await obligation.getByLabel('Requirement ID (Optional)').fill(manifest.obligations[0].requirement_id);
  await obligation.getByLabel('Source', { exact: true }).fill('docs/contract.md');
  await obligation.getByLabel('Components', { exact: true }).fill('engine');
  await obligation.getByLabel('Statement').fill(manifest.obligations[0].statement);
  await obligation.getByRole('checkbox', { name: 'sh scripts/run-suite.sh x002 --locked', exact: true }).check();
  await button(page, 'Save Scope').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: scopeSavePath, body: saveBody }]);
  await expect(page.getByRole('main').getByRole('status')).toContainText('6 requirements seeded across 6 areas');
  await expect(page.getByRole('main').getByRole('status')).toContainText(scopeDigest);
});

test('a rejected scope lists the server errors, and a failed request shows its message', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope(), scopeSaved: ex.scopeInvalid });
  await page.goto('/projects/p1?view=scope');
  await page.getByLabel('Summary').fill('Exchange order book');
  await page.getByLabel('Capability').fill('exchange');
  await button(page, 'Save Scope').click();
  await expect(page.getByRole('alert')).toContainText(ex.scopeInvalid.errors[0]);
  mock.saveError = 'Mentat could not write the audit copy.';
  await button(page, 'Save Scope').click();
  await expect(page.getByRole('alert')).toContainText('Mentat could not write the audit copy.');
  await expect(page.getByRole('alert')).not.toContainText(ex.scopeInvalid.errors[0]);
});

test('a pasted manifest fills the form and posts without source_revision', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto('/projects/p1?view=scope');
  await page.getByText('Paste Manifest JSON').click();
  await page.getByLabel('Manifest JSON').fill(JSON.stringify({ ...manifest, source_revision: ex.scopeSaved.revision }));
  await button(page, 'Fill Form from Manifest').click();
  await expect(page.getByLabel('Capability')).toHaveValue('exchange');
  await expect(page.locator('fieldset.scope-obligation').first().getByLabel('ID', { exact: true })).toHaveValue('XCHG-002');
  await page.getByLabel('Summary').fill(ex.scopeSaveRequest.params.summary);
  await page.getByLabel('Check Plan').fill(planText);
  await button(page, 'Save Scope').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: scopeSavePath, body: saveBody }]);
  expect(JSON.stringify(mock.bodies)).not.toContain('source_revision');
});

test('a malformed pasted manifest explains what it needs', async ({ page }) => {
  const mock = await mockAudit(page, { scope: emptyScope() });
  await page.goto('/projects/p1?view=scope');
  await page.getByText('Paste Manifest JSON').click();
  await page.getByLabel('Manifest JSON').fill('{"components": []}');
  await button(page, 'Fill Form from Manifest').click();
  await expect(page.getByRole('alert')).toContainText('It needs notes_path, components and obligations.');
  expect(mock.bodies).toEqual([]);
});

test('a scope that needs approval offers Review Scope', async ({ page }) => {
  await mockAudit(page, { scope: needsApproval() });
  await page.goto('/projects/p1?view=scope');
  await expect(page.getByText('Review the saved scope before the audit starts.')).toBeVisible();
  await expect(button(page, 'Review Scope')).toBeEnabled();
});

test('an approved scope names the next step', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope() });
  await page.goto('/projects/p1?view=scope');
  await expect(page.getByText('Scope Approved · Next: Start the Audit')).toBeVisible();
  await expect(button(page, 'Review Scope')).toHaveCount(0);
});

test('a stale scope asks to be saved again', async ({ page }) => {
  await mockAudit(page, { scope: { ...needsApproval(), status: 'stale', approval: { status: 'unavailable' } } });
  await page.goto('/projects/p1?view=scope');
  await expect(page.getByText('The copy changed since this scope was saved. Save the scope again.')).toBeVisible();
  await expect(button(page, 'Review Scope')).toHaveCount(0);
});

test('an unavailable approval asks to be saved again', async ({ page }) => {
  await mockAudit(page, { scope: { ...needsApproval(), approval: { status: 'unavailable' } } });
  await page.goto('/projects/p1?view=scope');
  await expect(page.getByText('Approval is unavailable for this scope. Save the scope again.')).toBeVisible();
  await expect(button(page, 'Review Scope')).toHaveCount(0);
});

// Run

test('the Run view requires an approved scope before auditing', async ({ page }) => {
  await mockAudit(page, { scope: needsApproval(), audits: [] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByText('Approve the scope before auditing.')).toBeVisible();
  await expect(button(page, 'Start Audit')).toHaveCount(0);
});

test('an approved scope starts the default 30 minute audit', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByLabel('Time Limit').locator('option')).toHaveText(['30 Minutes', '60 Minutes']);
  await button(page, 'Start Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(/^[0-9a-f]{32}$/), workspaceId, backend: 'claude', seconds: 1800, costCap: 2 } }]);
  await expect(page.getByRole('main').getByRole('status')).toContainText('Queued: Position 2. Waiting for the runner.');
});

test('a 60 minute limit posts 3600 seconds', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [] });
  await page.goto('/projects/p1?view=run');
  await page.getByLabel('Time Limit').selectOption({ label: '60 Minutes' });
  await button(page, 'Start Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/audits', body: { auditId: expect.stringMatching(/^[0-9a-f]{32}$/), workspaceId, backend: 'claude', seconds: 3600, costCap: 2 } }]);
});

test('a queued audit can be canceled, and then shows that it is stopping', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.queued] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByRole('main').getByRole('status')).toContainText('Queued: Position 2. Waiting for the runner.');
  await button(page, 'Cancel Audit').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: `/audits/${auditId}/cancel` }]);
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Stopping agents and containers…' })).toBeVisible();
  await expect(button(page, 'Cancel Audit')).toHaveCount(0);
});

test('a running audit shows phase, elapsed time, spend and its job table', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.running] });
  await page.goto('/projects/p1?view=run');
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
  await page.goto('/projects/p1?view=run');
  await expect(page.getByText('30:00 of 30:00')).toBeVisible();
  await expect(page.getByText('Over Limit')).toHaveCount(0);
  mock.audits = [{ ...audits.running, usage: { ...usage, elapsedSeconds: 1801 } }];
  await page.reload();
  await expect(page.getByText('30:01 of 30:00 · Over Limit')).toBeVisible();
});

test('a stopping audit says so and offers no cancel', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.cancelRequested] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Stopping agents and containers…' })).toBeVisible();
  await expect(button(page, 'Cancel Audit')).toHaveCount(0);
});

test('a completed audit offers View Results, and notes its stop reason only when it stopped at a limit', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [{ ...audits.completed, exitCode: 0, exit: { code: 0, status: 'completed', stop: null } }] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByRole('heading', { name: 'Audit Finished', level: 2 })).toBeVisible();
  await expect(page.getByText(/^Stopped at/)).toHaveCount(0);
  await expect(button(page, 'Start Audit')).toBeEnabled();
  mock.audits = [{ ...audits.completed, exitCode: 3, exit: { code: 3, status: 'completed', stop: 'time limit' } }];
  // Duke records the run in the campaign once it is complete, so Run offers Results instead of Start Audit.
  mock.campaign = ex.campaignOpen;
  await page.reload();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Stopped at' })).toHaveText('Stopped at the Time Limit');
  await button(page, 'View Results').click();
  await expect(page).toHaveURL(/view=results/);
  await expect(page.getByRole('region', { name: 'Audit Rules' })).toBeVisible();
});

test('a failed audit shows its error and its run log, and offers Start Audit', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.failed] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByRole('heading', { name: 'Audit Failed', level: 2 })).toBeVisible();
  await expect(page.getByRole('alert')).toContainText('Docker build failed with exit status 1.');
  await expect(page.getByRole('log', { name: 'Run Log' })).toContainText('Step 3/3 : RUN verify');
  await expect(button(page, 'Start Audit')).toBeEnabled();
});

test('an interrupted audit says to start a new one', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.interrupted] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Mentat stopped unexpectedly.' })).toContainText('Mentat stopped unexpectedly. Start a new audit.');
  await expect(button(page, 'Start Audit')).toBeEnabled();
});

test('a canceled audit says to start a new one when ready', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.canceled] });
  await page.goto('/projects/p1?view=run');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Canceled.' })).toContainText('Canceled. Start a new audit when ready.');
  await expect(button(page, 'Start Audit')).toBeEnabled();
});

// Results

test('no completed audit shows No Results Yet, and a running audit does not count', async ({ page }) => {
  await mockAudit(page, { scope: approvedScope(), audits: [audits.running] });
  await page.goto('/projects/p1?view=results');
  await expect(page.getByText('No Results Yet')).toBeVisible();
  await expect(page.getByText('Start an audit in Run to see its results.')).toBeVisible();
});

test('results come from the newest completed audit, with gaps, checks and decisions rendered', async ({ page }) => {
  const newer = { ...audits.running, auditId: '0'.repeat(32) };
  const gapRule = rule({ obligationId: 'XCHG-002', gaps: [{ unmapped_paths: ['src/engine.rs'] }, { unestablished_requirement: manifest.obligations[0].requirement_id }, { unestablished_dependencies: ['XCHG-001'] }], decision: { status: 'none' } });
  const passRule = rule({ obligationId: 'XCHG-003', statement: 'Cancel leaves no open orders.', status: 'pass', gaps: [], checks: [], decision: { status: 'approve', entry: { ...ex.ruleDecisionEntry, choice: 'approve', reason: undefined } } });
  await mockAudit(page, { scope: approvedScope(), audits: [newer, audits.completed], campaign: ex.campaignOpen, result: resultWith([gapRule, passRule]) });
  const requested = page.waitForRequest(request => request.url().includes('/result'));
  await page.goto('/projects/p1?view=results');
  expect(new URL((await requested).url()).pathname).toBe(`/api/v1/audits/${auditId}/result`);
  const table = page.getByRole('region', { name: 'Audit Rules' });
  const gapRow = table.getByRole('row', { name: /XCHG-002/ });
  await expect(gapRow).toContainText('Unmapped: src/engine.rs');
  await expect(gapRow).toContainText('Requirement Not Established');
  await expect(gapRow).toContainText('Dependencies Not Established: XCHG-001');
  await expect(gapRow).toContainText('sh scripts/run-suite.sh x002 --locked');
  await expect(gapRow).toContainText('Not Decided');
  await expect(button(gapRow, 'Decide Rule')).toBeEnabled();
  const passRow = table.getByRole('row', { name: /XCHG-003/ });
  await expect(passRow).toContainText('Approved');
  // Only a missing or unresolved decision can be recorded again, as the journal allows.
  await expect(passRow).toContainText('Recorded');
  await expect(passRow.getByRole('button')).toHaveCount(0);
  const radioBox = async () => {
    await button(gapRow, 'Decide Rule').click();
    const box = await page.getByRole('dialog', { name: 'Decide Rule' }).getByRole('radio', { name: 'Approve', exact: true }).boundingBox();
    await page.keyboard.press('Escape');
    return box;
  };
  expect((await radioBox())!.width).toBeLessThan(40);
  await page.setViewportSize({ width: 1100, height: 800 });
  expect((await gapRow.getByRole('cell').first().locator('code').boundingBox())!.height).toBeLessThan(28);
  await expect(page.locator('.review-scope').getByText(ex.auditResult.compositionDigest)).toBeVisible();
  await expect(page.locator('.review-scope').getByText(scopeDigest)).toBeVisible();
});

test('an unknown rule decision offers Check Decision, which reconciles it', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' }, unknownDecision: { requestId: 'rule-decision-2' } })]) });
  await page.goto('/projects/p1?view=results');
  const row = page.getByRole('row', { name: /XCHG-002/ });
  await expect(row).toContainText('Decision Unconfirmed');
  await button(row, 'Check Decision').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/reconcile', body: { requestId: 'rule-decision-2' } }]);
  await expect(row).toContainText('Suggested a Change');
  await expect(row).not.toContainText('Decision Unconfirmed');
});

// Gate B

test('Suggest a Change needs non-blank feedback, then Record Decision posts the trimmed reason', async ({ page }) => {
  const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' } })]) });
  await page.goto('/projects/p1?view=results');
  await button(page, 'Decide Rule').click();
  const choose = page.getByRole('dialog', { name: 'Decide Rule' });
  await choose.getByRole('radio', { name: 'Suggest a Change', exact: true }).check();
  const review = button(choose, 'Review Decision');
  await expect(review).toBeDisabled();
  await choose.getByLabel('Feedback').fill('   ');
  await expect(review).toBeDisabled();
  await choose.getByLabel('Feedback').fill('  Add a case where a cancel races a fill.  ');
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
  await expect.poll(() => mock.bodies.at(-1)).toEqual({ method: 'POST', path: '/decisions/commit', body: { requestId: 'rule-decision-1', token: 'rule-decision-token' } });
  await expect(page.getByRole('row', { name: /XCHG-002/ })).toContainText('Suggested a Change');
});

for (const [label, action, outcome] of [['Approve', 'approve', 'Approved'], ['Leave Unresolved', 'unresolved', 'Left Unresolved']] as const) {
  test(`${label} records its rule decision without feedback`, async ({ page }) => {
    const mock = await mockAudit(page, { scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen, result: resultWith([rule({ decision: { status: 'none' } })]) });
    await page.goto('/projects/p1?view=results');
    await button(page, 'Decide Rule').click();
    const choose = page.getByRole('dialog', { name: 'Decide Rule' });
    await choose.getByRole('radio', { name: label, exact: true }).check();
    await expect(choose.getByLabel('Feedback')).toHaveCount(0);
    await button(choose, 'Review Decision').click();
    await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/prepare', body: { kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action } }]);
    await button(page.getByRole('dialog', { name: 'Review Decision' }), 'Record Decision').click();
    await expect.poll(() => mock.bodies.at(-1)).toEqual({ method: 'POST', path: '/decisions/commit', body: { requestId: 'rule-decision-1', token: 'rule-decision-token' } });
    await expect(page.getByRole('row', { name: /XCHG-002/ })).toContainText(outcome);
  });
}

// Gate A

test('Review Scope prepares the approval, and Approve Scope commits its token', async ({ page }) => {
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
  await expect(page.getByText('Scope Approved · Next: Start the Audit')).toBeVisible();
});

test('an expired Gate A review cannot be approved', async ({ page }) => {
  await mockAudit(page, { reviewExpiresAt: '2000-01-01T00:00:00+00:00' });
  const dialog = await openScopeReview(page);
  await expect(dialog.getByText('This review has expired. Close it and review again.')).toBeVisible();
  await expect(button(dialog, 'Approve Scope')).toBeDisabled();
});

test('an unknown scope outcome offers Check Decision and blocks a new review until it is reconciled', async ({ page }) => {
  const mock = await mockAudit(page, { scope: { ...needsApproval(), unknownDecision: { requestId: 'scope-approval-1' } } });
  await page.goto('/projects/p1?view=scope');
  await expect(page.getByText('A scope decision has an unknown outcome. Check it before reviewing the scope again.')).toBeVisible();
  await expect(button(page, 'Review Scope')).toBeDisabled();
  await button(page, 'Check Decision').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/decisions/reconcile', body: { requestId: 'scope-approval-1' } }]);
  await expect(button(page, 'Review Scope')).toBeEnabled();
});

// §1.6: the Gate A dialog lists the obligations from the audit-scope.json review artifact.
test('the Gate A dialog lists each obligation in a table', async ({ page }) => {
  await mockAudit(page);
  const dialog = await openScopeReview(page);
  await expect(dialog.getByRole('table', { name: 'Obligations' })).toContainText('XCHG-002');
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
  const obligation = dialog.getByRole('table', { name: 'Obligations' }).getByRole('row', { name: /XCHG-002/ });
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
  await expect(dialog.getByRole('table', { name: 'Obligations' }).getByRole('row', { name: /XCHG-002/ }).getByRole('cell').last()).toContainText(/violation/i);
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
  await page.goto('/projects/p1?view=scope');
  await tabTo(page, button(page, 'Review Scope'));
  await page.keyboard.press('Enter');
  const approve = page.getByRole('dialog', { name: 'Approve Audit Scope' });
  await tabTo(page, button(approve, 'Approve Scope'));
  await page.keyboard.press('Space');
  await expect(approve).toBeHidden();
  await page.goto('/projects/p1?view=run');
  await tabTo(page, button(page, 'Start Audit'));
  await page.keyboard.press('Enter');
  await tabTo(page, button(page, 'View Results'));
  await page.keyboard.press('Enter');
  await tabTo(page, button(page, 'Decide Rule'));
  await page.keyboard.press('Enter');
  const choose = page.getByRole('dialog', { name: 'Decide Rule' });
  await tabTo(page, choose.getByRole('radio', { name: 'Approve', exact: true }));
  await page.keyboard.press('Space');
  await tabTo(page, button(choose, 'Review Decision'));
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
    { method: 'POST', path: '/decisions/commit', body: { requestId: 'rule-decision-1', token: 'rule-decision-token' } },
  ]);
  await expect(page.getByRole('row', { name: /XCHG-002/ })).toContainText('Approved');
});

// Themes

const viewChecks = [
  { view: 'workspace', target: (page: Page) => page.locator('.workspace-facts code').first() },
  { view: 'scope', target: (page: Page) => page.locator('.scope-status p') },
  { view: 'run', target: (page: Page) => page.locator('.audit-progress > h2') },
  { view: 'results', target: (page: Page) => page.locator('.audit-table td').nth(1) },
];
for (const width of [1280, 1440, 1920]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme} theme at ${width}px keeps every audit view readable`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await mockAudit(page, { theme, scope: approvedScope(), audits: [audits.completed], campaign: ex.campaignOpen });
      for (const { view, target } of viewChecks) {
        await page.goto(`/projects/p1?view=${view}`);
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        for (const locator of [page.locator('#console-view-title'), target(page)]) {
          await expect(locator, view).toBeVisible();
          const result = await contrast(locator);
          expect(result.ratio, `${view}: ${JSON.stringify(result)}`).toBeGreaterThanOrEqual(4.5);
        }
      }
    });
  }
}
