import { expect, test, type Locator, type Page } from '@playwright/test';
import { dryRunRecord, emptyScope, ex, failedDryRun, openDisclosure, tabTo, workspaceId } from '../fixtures/audit';
import { approvedChanges, approvedWithChanges, draftChanges, draftId, draftedScope, dryRunId, expectLayoutClean, invalidDraft, mockScope, requirement, savedScope, validDraft } from '../fixtures/scope-hardening';

// The Rules step under hardening: drafting, the form, owner requirements, changes since approval and the trial run.
const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const draftPanel = (page: Page) => page.locator('section.scope-panel').filter({ has: page.getByRole('heading', { name: 'Proposed Rules', exact: true }) });
const status = (page: Page) => page.getByRole('main').getByRole('status');
const rulesRoute = '/projects/p1?view=audit&step=rules';
const scopePath = `/workspaces/${workspaceId}/scope`;
const draftPath = `${scopePath}/draft`;
const dryRunPath = `${scopePath}/dry-run`;
const detailsToggle = (page: Page) => page.locator('.scope-view > details > summary', { hasText: /^Details$/ });
const editRules = (page: Page) => openDisclosure(page.getByText('Edit Rules', { exact: true }));
// Playwright exposes a fieldset as the group role.
const requirementFieldset = (page: Page, index: number) => page.getByRole('group', { name: `Requirement ${index}`, exact: true });
const requirementArea = (page: Page, index: number) => requirementFieldset(page, index).getByRole('combobox', { name: 'Area', exact: true });
const requirementStatement = (page: Page, index: number) => requirementFieldset(page, index).getByRole('textbox', { name: /^Statement/ });
const unknownRows = (page: Page) => page.locator('.requirement-readonly').filter({ hasText: 'Unknown' });
const draftReceipt = (status: string, extra: Record<string, unknown> = {}) => ({ operationId: draftId, kind: 'scope.draft', status, ...extra });
const dryRunReceipt = (status: string, extra: Record<string, unknown> = {}) => ({ operationId: dryRunId, kind: 'scope.dryRun', status, ...extra });
const failedDraft = ex.scopeDraftFailed.params;
const notReadyDryRun = ex.scopeDryRunNotReady.params;
const confirmDraft = (page: Page) => button(page.getByRole('dialog', { name: 'Draft Rules?' }), 'Draft Rules');

// Drafting asks first: the status line and the Proposed Rules panel both open the same confirm dialog.

test('an empty scope offers Draft Rules and shows no proposal yet', async ({ page }) => {
  await mockScope(page, emptyScope());
  await page.goto(rulesRoute);
  await expect(status(page)).toHaveText('No rules yet. Draft them from the Private Copy, or write them in Edit Rules.');
  await expect(button(page, 'Draft Rules')).toBeEnabled();
  await expect(draftPanel(page)).toHaveCount(0);
});

test('a running draft shows its progress in Proposed Rules and holds Draft Rules', async ({ page }) => {
  await mockScope(page, { ...emptyScope(), running: { draft: draftId } }, { receipts: { [draftId]: draftReceipt('running') } });
  await page.goto(rulesRoute);
  const draft = draftPanel(page);
  await expect(draft.getByRole('status')).toHaveText('Drafting the Rules… This usually takes a few minutes.');
  await expect(button(draft, 'Draft Rules')).toBeDisabled();
});

for (const [next, link] of [['sign_in_codex', true], ['none', false]] as const) {
  test(`a failed draft names the error, and ${link ? 'offers' : 'omits'} Open Settings for next "${next}"`, async ({ page }) => {
    await mockScope(page, emptyScope(), { start: { draft: draftReceipt('failed', { error: failedDraft.error, next }) } });
    await page.goto(rulesRoute);
    await button(page, 'Draft Rules').click();
    await confirmDraft(page).click();
    const draft = draftPanel(page);
    await expect(page.getByRole('alert')).toContainText(failedDraft.error);
    if (link) await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveAttribute('href', '/settings');
    else await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveCount(0);
    await expect(button(draft, 'Draft Rules')).toBeEnabled();
  });
}

test('a draft refused as a conflict shows Mentat\'s 409 message, and Draft Rules stays usable', async ({ page }) => {
  await mockScope(page, emptyScope(), { refuse: { draft: 'A runner start is in progress. Wait for it to finish.' } });
  await page.goto(rulesRoute);
  await button(page, 'Draft Rules').click();
  await confirmDraft(page).click();
  await expect(page.getByRole('alert')).toHaveText('A runner start is in progress. Wait for it to finish.');
  await expect(draftPanel(page).getByRole('status')).toHaveCount(0);
  await expect(button(draftPanel(page), 'Draft Rules')).toBeEnabled();
});

test('a draft answered with another kind of receipt shows no draft progress or failure', async ({ page }) => {
  await mockScope(page, emptyScope(), { start: { draft: { operationId: draftId, kind: 'runner.start', status: 'failed', error: 'Runner failed to start.' } } });
  await page.goto(rulesRoute);
  await button(page, 'Draft Rules').click();
  await Promise.all([page.waitForResponse(response => response.url().includes(`/operations/${draftId}`)), confirmDraft(page).click()]);
  await expect(page.getByRole('alert')).toHaveCount(0);
  await expect(draftPanel(page).getByRole('status')).toHaveCount(0);
  await expect(button(page, 'Draft Rules')).toBeEnabled();
});

test('a valid draft shows its validity, tokens, revision and changes from the saved rules', async ({ page }) => {
  await mockScope(page, draftedScope());
  await page.goto(rulesRoute);
  const draft = draftPanel(page);
  await expect(draft).toContainText('Valid · 9,120 tokens');
  await expect(button(draft, 'Load Draft into Form')).toBeEnabled();
  await expect(button(draft, 'Draft Rules Again')).toBeEnabled();
  await openDisclosure(draft.locator('summary', { hasText: /^Details$/ }));
  await expect(draft.getByText(validDraft.revision, { exact: true })).toBeVisible();
  const changes = draft.getByRole('region', { name: 'Changes from Saved Rules' });
  await expect(changes.getByRole('columnheader')).toHaveText(['Field', 'Before', 'After']);
  await expect(changes.getByRole('row').nth(1)).toContainText(`Requirement ${draftChanges[0].path.split('/')[1]}`);
  await expect(changes.getByRole('row').nth(1)).toContainText('None');
});

test('an invalid draft lists each error and asks for a fix before saving', async ({ page }) => {
  await mockScope(page, draftedScope({ draft: invalidDraft, changes: { draft: null, approved: null } }));
  await page.goto(rulesRoute);
  const draft = draftPanel(page);
  await expect(draft).toContainText('Invalid');
  await expect(draft.getByRole('listitem')).toHaveText([invalidDraft.errors[0]]);
  await expect(draft).toContainText('Load Draft into Form, fix these errors, then save the rules.');
});

test('Load Draft into Form fills the form from the draft and saves nothing', async ({ page }) => {
  const mock = await mockScope(page, draftedScope());
  await page.goto(rulesRoute);
  await button(draftPanel(page), 'Load Draft into Form').click();
  await editRules(page);
  await expect(page.getByLabel('Summary')).toHaveValue(validDraft.form.summary);
  await expect(page.getByLabel('Capability')).toHaveValue('exchange');
  await expect(page.getByLabel('Components').first()).toHaveValue('engine: src/engine.rs\ncontract: docs/contract.md');
  await expect(page.getByLabel('Check Plan')).toHaveValue('["sh","scripts/run-suite.sh","x001","--locked"]\n["sh","scripts/run-suite.sh","x002","--locked"]');
  await expect(page.locator('fieldset.scope-obligation').first().getByLabel('ID', { exact: true })).toHaveValue('XCHG-002');
  await expect(requirementStatement(page, 1)).toHaveValue(requirement.statement);
  expect(mock.bodies).toEqual([]);
});

// Requirements

test('owner requirements can be added and removed, and obligation rows stay read-only', async ({ page }) => {
  await mockScope(page, savedScope());
  await page.goto(rulesRoute);
  await editRules(page);
  const obligation = page.locator('.requirement-readonly').filter({ hasText: 'From Obligation XCHG-002' });
  await expect(obligation).toHaveCount(1);
  await expect(obligation.locator('input, select, textarea, button')).toHaveCount(0);
  await expect(requirementArea(page, 1)).toHaveValue('nonfunctional');
  await expect(unknownRows(page)).toHaveCount(4);

  await button(page, 'Add Requirement').click();
  await expect(requirementArea(page, 2)).toHaveValue('functional');
  await requirementArea(page, 2).selectOption('product');
  await expect(unknownRows(page)).toHaveCount(3);

  await button(page, 'Remove Requirement 2').click();
  await expect(requirementFieldset(page, 2)).toHaveCount(0);
  await expect(button(page, 'Add Requirement')).toBeFocused();
  await expect(unknownRows(page)).toHaveCount(4);

  await button(page, 'Remove Requirement 1').click();
  await expect(requirementFieldset(page, 1)).toHaveCount(0);
  await expect(page.getByText('No owner requirements yet. Add one, or save the scope with none.')).toBeVisible();
});

// Changes

test('Changed Since Last Approval lists each approved change under a readable label, with its values in Details', async ({ page }) => {
  await mockScope(page, approvedWithChanges(approvedChanges));
  await page.goto(rulesRoute);
  const changed = page.getByRole('region', { name: 'Changed Since Last Approval', exact: true });
  await expect(changed.locator('li')).toHaveText(['Obligation XCHG-002 · Statement', 'Check Plan Item 1', 'Summary']);
  await openDisclosure(detailsToggle(page));
  const table = page.getByRole('region', { name: 'Changes Since Last Approval', exact: true });
  await expect(table.getByRole('columnheader')).toHaveText(['Field', 'Before', 'After']);
  await expect(table.getByRole('row').nth(1)).toContainText('Obligation XCHG-002 · Statement');
  await expect(table.getByRole('row').nth(2)).toContainText('Check Plan Item 1');
  await expect(table.getByRole('row').nth(2)).toContainText('None');
  await expect(table.getByRole('row').nth(3)).toContainText('Summary');
});

// With no approved change, the section is not shown at all: an unapproved scope has no changes to list.
test('no approved changes, before or after approval, hides the Changed Since Last Approval section', async ({ page }) => {
  await mockScope(page, approvedWithChanges([]));
  await page.goto(rulesRoute);
  await expect(page.getByRole('heading', { name: 'Changed Since Last Approval', exact: true })).toHaveCount(0);
  await expect(page.getByRole('region', { name: 'Changes Since Last Approval', exact: true })).toHaveCount(0);
});

// Trial run

test('a running trial shows its progress and offers neither Run Trial nor Approve Scope', async ({ page }) => {
  await mockScope(page, savedScope({ running: { dryRun: dryRunId } }), { receipts: { [dryRunId]: dryRunReceipt('running') } });
  await page.goto(rulesRoute);
  await expect(status(page)).toHaveText('Running the trial… Each check builds in a fresh container.');
  await expect(button(page, 'Run Trial')).toHaveCount(0);
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
});

test('a finished trial counts its passing checks, lists each check and predicts each obligation', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: dryRunRecord } }));
  await page.goto(rulesRoute);
  await expect(status(page)).toHaveText('2 of 2 checks pass on current code. Approve the rules before the audit starts.');
  await expect(button(page, 'Run Trial Again')).toBeEnabled();
  await openDisclosure(detailsToggle(page));
  const checks = page.getByRole('region', { name: 'Trial Run Checks' });
  await expect(checks.getByRole('columnheader')).toHaveText(['Check', 'Result', 'Exit', 'Output']);
  await expect(checks.getByRole('row')).toHaveCount(3);
  await expect(checks.getByRole('row').nth(1)).toContainText('sh scripts/run-suite.sh x001 --locked');
  await expect(checks.getByRole('row').nth(1)).toContainText('Passed');
  await expect(checks.locator('pre').first()).toContainText('x001: 214 passed');
  const verdicts = page.getByRole('region', { name: 'Predicted Verdicts' });
  await expect(verdicts.getByRole('row').nth(1)).toContainText('XCHG-002');
  await expect(verdicts.getByRole('row').nth(1)).toContainText('Pass');
});

test('a trial with a failed check counts it, shows the FAILED reason, and marks the rule as failing', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: failedDryRun } }));
  await page.goto(rulesRoute);
  await expect(status(page)).toHaveText('1 of 2 checks pass on current code. Approve the rules before the audit starts.');
  await expect(page.getByRole('region', { name: 'Rules', exact: true }).locator('.work-row').first()).toContainText('Check fails on current code');
  await openDisclosure(detailsToggle(page));
  const failed = page.getByRole('region', { name: 'Trial Run Checks' }).getByRole('row').nth(2);
  await expect(failed).toContainText('Failed');
  await expect(failed).toContainText('FAILED XCHG-002 accepted quantity');
  await expect(page.getByRole('region', { name: 'Predicted Verdicts' }).getByRole('row').nth(1)).toContainText('Violation');
});

test('a failed trial names the error, and offers Open Settings when Mentat names a step', async ({ page }) => {
  await mockScope(page, savedScope(), { start: { dryRun: dryRunReceipt('failed', { error: notReadyDryRun.error, next: notReadyDryRun.next }) } });
  await page.goto(rulesRoute);
  await button(page, 'Run Trial').click();
  await expect(page.getByRole('alert')).toContainText(notReadyDryRun.error);
  await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveAttribute('href', '/settings');
  await expect(button(page, 'Run Trial')).toBeEnabled();
});

// Approve Scope is offered only for a trial of this scope that has finished

test('a trial for an older subject does not unlock Approve Scope', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: { ...dryRunRecord, subjectDigest: '0'.repeat(64) } } }));
  await page.goto(rulesRoute);
  await expect(status(page)).toHaveText('Run the trial to see whether each check passes on current code.');
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
});

test('a new trial that is running blocks Approve Scope, even after an earlier trial passed', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: dryRunRecord }, running: { dryRun: dryRunId } }), { receipts: { [dryRunId]: dryRunReceipt('running') } });
  await page.goto(rulesRoute);
  await expect(status(page)).toHaveText('Running the trial… Each check builds in a fresh container.');
  await expect(button(page, 'Approve Scope')).toHaveCount(0);
});

// Keyboard

test('draft, load, edit a requirement, save, trial and approval complete with only the keyboard', async ({ page }) => {
  const mock = await mockScope(page, emptyScope());
  await page.goto(rulesRoute);
  await tabTo(page, button(page, 'Draft Rules'));
  await page.keyboard.press('Enter');
  await tabTo(page, confirmDraft(page));
  await page.keyboard.press('Enter');
  await tabTo(page, button(page, 'Load Draft into Form'));
  await page.keyboard.press('Enter');
  await tabTo(page, page.getByText('Edit Rules', { exact: true }));
  await page.keyboard.press('Enter');
  const statement = requirementStatement(page, 1);
  await tabTo(page, statement);
  const edited = 'Each order is acknowledged within 20 milliseconds at the 99th percentile.';
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.type(edited);
  await tabTo(page, button(page, 'Save Rules'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies.at(-1)?.body?.requirements).toEqual([{ ...requirement, statement: edited }]);
  await tabTo(page, button(page, 'Run Trial'));
  await page.keyboard.press('Enter');
  await expect(page.locator('.scope-status [role="status"]')).toContainText('2 of 2 checks pass on current code.');
  await tabTo(page, button(page, 'Approve Scope'));
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog', { name: 'Approve Scope' })).toBeVisible();
  expect(mock.bodies.map(item => item.path)).toEqual([draftPath, scopePath, dryRunPath, '/decisions/prepare']);
});

// Themes and widths

for (const width of [1280, 1440, 1920]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme} theme at ${width}px lays out a full Rules step without overflow or overlap`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await mockScope(page, savedScope({ dryRun: { status: 'done', record: failedDryRun }, draft: validDraft, changes: { draft: draftChanges, approved: approvedChanges } }), { theme });
      await page.goto(rulesRoute);
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.getByText('1 of 2 checks pass on current code.')).toBeVisible();
      await expectLayoutClean(page);
    });
  }
}
