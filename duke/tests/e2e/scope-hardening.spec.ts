import { expect, test, type Locator, type Page } from '@playwright/test';
import { dryRunRecord, emptyScope, ex, failedDryRun, tabTo, workspaceId } from '../fixtures/audit';
import { approvedChanges, approvedWithChanges, draftChanges, draftId, draftedScope, dryRunId, expectLayoutClean, invalidDraft, mockScope, requirement, savedScope, validDraft } from '../fixtures/scope-hardening';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const panel = (page: Page, heading: string) => page.locator('section.scope-panel').filter({ has: page.getByRole('heading', { name: heading, exact: true }) });
const scopePath = `/workspaces/${workspaceId}/scope`;
const draftPath = `${scopePath}/draft`;
const dryRunPath = `${scopePath}/dry-run`;
// Playwright exposes a fieldset as the group role.
const requirementFieldset = (page: Page, index: number) => page.getByRole('group', { name: `Requirement ${index}`, exact: true });
const requirementArea = (page: Page, index: number) => requirementFieldset(page, index).getByRole('combobox', { name: 'Area', exact: true });
const requirementStatement = (page: Page, index: number) => requirementFieldset(page, index).getByRole('textbox', { name: /^Statement/ });
const unknownRows = (page: Page) => page.locator('.requirement-readonly').filter({ hasText: 'Unknown' });
const draftReceipt = (status: string, extra: Record<string, unknown> = {}) => ({ operationId: draftId, kind: 'scope.draft', status, ...extra });
const dryRunReceipt = (status: string, extra: Record<string, unknown> = {}) => ({ operationId: dryRunId, kind: 'scope.dryRun', status, ...extra });
const failedDraft = ex.scopeDraftFailed.params;
const notReadyDryRun = ex.scopeDryRunNotReady.params;

async function openScope(page: Page) {
  await page.goto('/projects/p1?view=scope');
}

// Draft

test('no draft offers Draft Scope and says that nothing is saved or approved', async ({ page }) => {
  await mockScope(page, emptyScope());
  await openScope(page);
  const draft = panel(page, 'Draft');
  await expect(draft.getByText("Mentat's agent reads the copy and proposes a scope. Nothing is saved or approved until you do it.")).toBeVisible();
  await expect(button(draft, 'Draft Scope')).toBeEnabled();
  await expect(button(draft, 'Load Draft into Form')).toHaveCount(0);
});

test('a running draft shows its progress and holds Draft Scope', async ({ page }) => {
  await mockScope(page, { ...emptyScope(), running: { draft: draftId } }, { receipts: { [draftId]: draftReceipt('running') } });
  await openScope(page);
  const draft = panel(page, 'Draft');
  await expect(draft.getByRole('status')).toHaveText('Drafting the Scope… This usually takes a few minutes.');
  await expect(button(draft, 'Draft Scope')).toBeDisabled();
});

for (const [next, link] of [['sign_in_codex', true], ['none', false]] as const) {
  test(`a failed draft names the error, and ${link ? 'offers' : 'omits'} Open Setup for next "${next}"`, async ({ page }) => {
    await mockScope(page, emptyScope(), { start: { draft: draftReceipt('failed', { error: failedDraft.error, next }) } });
    await openScope(page);
    const draft = panel(page, 'Draft');
    await button(draft, 'Draft Scope').click();
    await expect(page.getByRole('alert')).toContainText(failedDraft.error);
    if (link) await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveAttribute('href', '/settings');
    else await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveCount(0);
    await expect(button(draft, 'Draft Scope')).toBeEnabled();
  });
}

test('a draft refused as a conflict shows Mentat\'s 409 message, and Draft Scope stays usable', async ({ page }) => {
  await mockScope(page, emptyScope(), { refuse: { draft: 'A runner start is in progress. Wait for it to finish.' } });
  await openScope(page);
  const draft = panel(page, 'Draft');
  await button(draft, 'Draft Scope').click();
  await expect(page.getByRole('alert')).toHaveText('A runner start is in progress. Wait for it to finish.');
  await expect(draft.getByRole('status')).toHaveCount(0);
  await expect(button(draft, 'Draft Scope')).toBeEnabled();
});

test('a draft answered with another kind of receipt shows no draft progress or failure', async ({ page }) => {
  await mockScope(page, emptyScope(), { start: { draft: { operationId: draftId, kind: 'runner.start', status: 'failed', error: 'Runner failed to start.' } } });
  await openScope(page);
  const draft = panel(page, 'Draft');
  await Promise.all([page.waitForResponse(response => response.url().includes(`/operations/${draftId}`)), button(draft, 'Draft Scope').click()]);
  await expect(page.getByRole('alert')).toHaveCount(0);
  await expect(draft.getByRole('status')).toHaveCount(0);
  await expect(button(draft, 'Draft Scope')).toBeEnabled();
});

test('a valid draft shows its revision, validity, tokens and changes from the saved scope', async ({ page }) => {
  await mockScope(page, draftedScope());
  await openScope(page);
  const draft = panel(page, 'Draft');
  await expect(draft).toContainText(`Draft from ${validDraft.revision.slice(0, 7)} · Valid · 9,120 tokens`);
  await expect(button(draft, 'Load Draft into Form')).toBeEnabled();
  await expect(button(draft, 'Draft Scope Again')).toBeEnabled();
  const changes = draft.getByRole('region', { name: 'Changes from Saved Scope' });
  await expect(changes.getByRole('columnheader')).toHaveText(['Field', 'Before', 'After']);
  await expect(changes.getByRole('row').nth(1)).toContainText(`Requirement ${draftChanges[0].path.split('/')[1]}`);
  await expect(changes.getByRole('row').nth(1)).toContainText('None');
});

test('an invalid draft lists each error and asks for a fix before saving', async ({ page }) => {
  await mockScope(page, draftedScope({ draft: invalidDraft, changes: { draft: null, approved: null } }));
  await openScope(page);
  const draft = panel(page, 'Draft');
  await expect(draft).toContainText('Invalid');
  await expect(draft.getByRole('listitem')).toHaveText([invalidDraft.errors[0]]);
  await expect(draft).toContainText('Load Draft into Form, fix these errors, then save the scope.');
});

test('Load Draft into Form fills the form from the draft and saves nothing', async ({ page }) => {
  const mock = await mockScope(page, draftedScope());
  await openScope(page);
  await button(panel(page, 'Draft'), 'Load Draft into Form').click();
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
  await openScope(page);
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

test('Changes Since Approval lists each approved change under a readable label', async ({ page }) => {
  await mockScope(page, approvedWithChanges(approvedChanges));
  await openScope(page);
  const changes = panel(page, 'Changes Since Approval').getByRole('region', { name: 'Changes Since Approval' });
  await expect(changes.getByRole('columnheader')).toHaveText(['Field', 'Before', 'After']);
  await expect(changes.getByRole('row').nth(1)).toContainText('Obligation XCHG-002 · Statement');
  await expect(changes.getByRole('row').nth(2)).toContainText('Check Plan Item 1');
  await expect(changes.getByRole('row').nth(2)).toContainText('None');
  await expect(changes.getByRole('row').nth(3)).toContainText('Summary');
});

test('no approved changes says so, and an unapproved scope says what the panel is for', async ({ page }) => {
  await mockScope(page, approvedWithChanges([]));
  await openScope(page);
  await expect(panel(page, 'Changes Since Approval').getByText(/No changes since approval/)).toBeVisible();
  await expect(panel(page, 'Changes Since Approval').getByRole('region')).toHaveCount(0);
});

test('before approval the Changes Since Approval panel waits for approval', async ({ page }) => {
  await mockScope(page, savedScope());
  await openScope(page);
  await expect(panel(page, 'Changes Since Approval').getByText('Review and approve the scope to track changes since approval.')).toBeVisible();
});

// Dry Run

for (const [label, scope, reason, enabled] of [
  ['a saved scope', savedScope(), undefined, true],
  ['an empty scope', emptyScope(), 'Save the scope before running the Dry Run.', false],
  ['a stale scope', { ...savedScope(), status: 'stale', approval: { status: 'unavailable' } }, 'The copy changed since this scope was saved. Save the scope again, then run the Dry Run.', false],
  ['an approved scope', { ...approvedWithChanges([]), dryRun: { status: 'none' } }, 'This scope is approved, so its Dry Run is final.', false],
] as const) {
  test(`Dry Run with no run yet, for ${label}, ${enabled ? 'can run' : 'says why it cannot'}`, async ({ page }) => {
    await mockScope(page, scope);
    await openScope(page);
    const dryRun = panel(page, 'Dry Run');
    await expect(button(dryRun, 'Run Dry Run')).toHaveCount(1);
    if (enabled) {
      await expect(dryRun.getByText('Runs every planned check once on the saved scope. On healthy code every check should pass.')).toBeVisible();
      await expect(button(dryRun, 'Run Dry Run')).toBeEnabled();
    } else {
      await expect(dryRun.getByText(reason!)).toBeVisible();
      await expect(button(dryRun, 'Run Dry Run')).toBeDisabled();
    }
  });
}

test('a running Dry Run shows progress and holds its button', async ({ page }) => {
  await mockScope(page, savedScope({ running: { dryRun: dryRunId } }), { receipts: { [dryRunId]: dryRunReceipt('running') } });
  await openScope(page);
  const dryRun = panel(page, 'Dry Run');
  await expect(dryRun.getByRole('status')).toHaveText('Running Checks… Each check builds in a fresh container.');
  await expect(button(dryRun, 'Run Dry Run')).toBeDisabled();
});

test('a finished Dry Run counts its passing checks and predicts each obligation', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: dryRunRecord } }));
  await openScope(page);
  const dryRun = panel(page, 'Dry Run');
  await expect(dryRun.getByRole('status')).toHaveText('2 of 2 Checks Pass.');
  await expect(dryRun).toContainText('Every check passed. Review the scope to approve it.');
  const checks = dryRun.getByRole('region', { name: 'Dry Run Checks' });
  await expect(checks.getByRole('columnheader')).toHaveText(['Check', 'Result', 'Exit', 'Output']);
  await expect(checks.getByRole('row')).toHaveCount(3);
  await expect(checks.getByRole('row').nth(1)).toContainText('sh scripts/run-suite.sh x001 --locked');
  await expect(checks.getByRole('row').nth(1)).toContainText('Passed');
  await expect(checks.locator('pre').first()).toContainText('x001: 214 passed');
  const verdicts = dryRun.getByRole('region', { name: 'Predicted Verdicts' });
  await expect(verdicts.getByRole('row').nth(1)).toContainText('XCHG-002');
  await expect(verdicts.getByRole('row').nth(1)).toContainText('Pass');
  await expect(button(dryRun, 'Run Dry Run Again')).toBeEnabled();
});

test('a Dry Run with a failed check counts it and shows the FAILED reason beside it', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: failedDryRun } }));
  await openScope(page);
  const dryRun = panel(page, 'Dry Run');
  await expect(dryRun.getByRole('status')).toHaveText('1 of 2 Checks Pass.');
  await expect(dryRun).toContainText('Open the output of each check that did not pass. Healthy code should pass every check.');
  const failed = dryRun.getByRole('region', { name: 'Dry Run Checks' }).getByRole('row').nth(2);
  await expect(failed).toContainText('Failed');
  await expect(failed).toContainText('FAILED XCHG-002 accepted quantity');
  await expect(dryRun.getByRole('region', { name: 'Predicted Verdicts' }).getByRole('row').nth(1)).toContainText('Violation');
});

test('a failed Dry Run names the error, and offers Open Setup when Mentat names a step', async ({ page }) => {
  await mockScope(page, savedScope(), { start: { dryRun: dryRunReceipt('failed', { error: notReadyDryRun.error, next: notReadyDryRun.next }) } });
  await openScope(page);
  const dryRun = panel(page, 'Dry Run');
  await button(dryRun, 'Run Dry Run').click();
  await expect(page.getByRole('alert')).toContainText(notReadyDryRun.error);
  await expect(page.getByRole('link', { name: 'Open Settings' })).toHaveAttribute('href', '/settings');
  await expect(button(dryRun, 'Run Dry Run')).toBeEnabled();
});

// Review Scope

test('Review Scope is disabled until a Dry Run for this scope passes, and gives the reason', async ({ page }) => {
  await mockScope(page, savedScope());
  await openScope(page);
  await expect(button(page, 'Review Scope')).toBeDisabled();
  await expect(page.getByText('Run the Dry Run before Review.')).toBeVisible();
});

test('Review Scope waits while the Dry Run runs', async ({ page }) => {
  await mockScope(page, savedScope({ running: { dryRun: dryRunId } }), { receipts: { [dryRunId]: dryRunReceipt('running') } });
  await openScope(page);
  await expect(button(page, 'Review Scope')).toBeDisabled();
  await expect(page.getByText('Wait for the Dry Run to finish before review.')).toBeVisible();
});

test('Review Scope waits while a new Dry Run runs, even after an earlier one passed', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: dryRunRecord }, running: { dryRun: dryRunId } }), { receipts: { [dryRunId]: dryRunReceipt('running') } });
  await openScope(page);
  await expect(button(page, 'Review Scope')).toBeDisabled();
  await expect(page.getByText('Wait for the Dry Run to finish before review.')).toBeVisible();
});

test('a Dry Run for an older subject does not unlock Review Scope', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: { ...dryRunRecord, subjectDigest: '0'.repeat(64) } } }));
  await openScope(page);
  await expect(button(page, 'Review Scope')).toBeDisabled();
  await expect(page.getByText('Run the Dry Run before Review.')).toBeVisible();
});

test('a finished Dry Run unlocks Review Scope', async ({ page }) => {
  await mockScope(page, savedScope({ dryRun: { status: 'done', record: dryRunRecord } }));
  await openScope(page);
  await expect(button(page, 'Review Scope')).toBeEnabled();
  await expect(page.getByText('Run the Dry Run before Review.')).toHaveCount(0);
});

// Keyboard

test('draft, load, edit a requirement, save, dry run and Review Scope complete with only the keyboard', async ({ page }) => {
  const mock = await mockScope(page, emptyScope());
  await openScope(page);
  await tabTo(page, button(page, 'Draft Scope'));
  await page.keyboard.press('Enter');
  await tabTo(page, button(page, 'Load Draft into Form'));
  await page.keyboard.press('Enter');
  const statement = requirementStatement(page, 1);
  await tabTo(page, statement);
  const edited = 'Each order is acknowledged within 20 milliseconds at the 99th percentile.';
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.type(edited);
  await tabTo(page, button(page, 'Save Scope'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies.at(-1)?.body?.requirements).toEqual([{ ...requirement, statement: edited }]);
  await tabTo(page, button(page, 'Run Dry Run'));
  await page.keyboard.press('Enter');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: '2 of 2 Checks Pass.' })).toBeVisible();
  await tabTo(page, button(page, 'Review Scope'));
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog', { name: 'Approve Audit Scope' })).toBeVisible();
  expect(mock.bodies.map(item => item.path)).toEqual([draftPath, scopePath, dryRunPath, '/decisions/prepare']);
});

// Themes and widths

for (const width of [1280, 1440, 1920]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme} theme at ${width}px lays out a full Scope view without overflow or overlap`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await mockScope(page, savedScope({ dryRun: { status: 'done', record: failedDryRun }, draft: validDraft, changes: { draft: draftChanges, approved: approvedChanges } }), { theme });
      await openScope(page);
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.getByText('1 of 2 Checks Pass.')).toBeVisible();
      await expectLayoutClean(page);
    });
  }
}
