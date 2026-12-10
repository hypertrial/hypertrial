import { expect, test, type Locator, type Page } from '@playwright/test';
import { contrast, ex, needsApproval, tabTo, workspaceId } from '../fixtures/audit';
import { advance, caseAudit, cohortId, downloadUrl, folder, hexSlots, mockCohort, obligations, olderCohort, olderCohortId, stageRecord, type CohortMock } from '../fixtures/cohort';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const heading = (page: Page, name: string) => page.getByRole('heading', { name, exact: true });
const nav = (page: Page, name: string) => page.getByRole('navigation', { name: 'Project Views' }).getByRole('link', { name, exact: true });
const cohortRoute = '/projects/p1?view=cohort';
const cases = (page: Page) => page.getByRole('region', { name: 'Cohort Cases' });
const caseRow = (page: Page, name: string) => cases(page).getByRole('row', { name: new RegExp(`^${name}\\b`) });
// A refetch runs every 2 s while a cohort is running, so the assertions after a change wait longer than the default.
const refresh = { timeout: 10_000 };
const importedId = (mock: CohortMock): string => mock.bodies[0].body!.cohortId;

// The cells after the row header are the status, then one per obligation. Each is checked by position.
async function expectCells(row: Locator, texts: string[]) {
  for (const [index, text] of texts.entries()) await expect(row.getByRole('cell').nth(index)).toHaveText(text, refresh);
}

async function importCohort(page: Page) {
  await page.getByLabel('Cohort Folder').fill(folder);
  await button(page, 'Import Cohort').click();
  await expect(heading(page, 'Cohort Imported')).toBeVisible();
}

// Import form

test('no approved scope names the gate and offers no import', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished } }, { scope: needsApproval() });
  await page.goto(cohortRoute);
  await expect(heading(page, 'No Approved Scope')).toBeVisible();
  await expect(page.getByText('Approve the scope at Gate A before importing a cohort.')).toBeVisible();
  await expect(button(page, 'Import Cohort')).toHaveCount(0);
});

test('an empty workspace opens the import form, and Import Cohort waits for a folder', async ({ page }) => {
  await mockCohort(page, { cohorts: {} });
  await page.goto(cohortRoute);
  await expect(page.getByLabel('Cohort Folder')).toHaveAccessibleDescription(/Duke reads it; nothing in it changes/);
  await expect(page.getByLabel('Earlier Cohorts')).toHaveCount(0);
  await expect(button(page, 'Import Cohort')).toBeDisabled();
  await page.getByLabel('Cohort Folder').fill(folder);
  await expect(button(page, 'Import Cohort')).toBeEnabled();
});

test('Import Another Cohort lists the earlier cohorts, and an earlier one shows its stop', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished, [olderCohortId]: olderCohort } });
  await page.goto(cohortRoute);
  await expect(heading(page, 'Cohort Finished')).toBeVisible();
  await button(page, 'Import Another Cohort').click();
  const earlier = page.getByLabel('Earlier Cohorts');
  // The placeholder option, then the two cohorts, newest first.
  await expect(earlier.locator('option')).toHaveCount(3);
  await earlier.selectOption(olderCohortId);
  await expect(heading(page, 'Cohort Stopped: The Control Did Not Pass')).toBeVisible();
});

// Imported

test('an imported cohort names its deviation and requirements, and an API key backend needs a saved key', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: ex.cohortImported } });
  await page.goto(cohortRoute);
  await expect(heading(page, 'Cohort Imported')).toBeVisible();
  await expect(page.getByText('Each case runs the approved scope with its source revision set to the case’s commit. This is recorded as a deviation.')).toBeVisible();
  await expect(page.getByText('File Mappings from the Reviewed Run 1f6c3b8e5')).toBeVisible();
  await expect(page.getByRole('radio', { name: 'Claude (Haiku 5.5)', exact: true })).toBeChecked();
  await expect(page.getByLabel('Cost Cap')).toHaveValue('2');
  await expect(page.getByRole('radio', { name: 'OpenAI API Key', exact: true })).toBeDisabled();
  await expect(page.getByRole('link', { name: 'Set the Key in Setup' })).toHaveAttribute('href', '/setup');
  await expect(page.getByLabel('Time Limit')).toHaveValue('1800');
  await expect(page.getByText('Control runs first. If any control rule does not pass, the remaining cases are skipped.')).toBeVisible();
});

test('the OpenAI API Key backend starts with the chosen limit and cost cap', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: { [cohortId]: ex.cohortImported } }, { apiKey: { set: true, last4: '7f3a' } });
  await page.goto(cohortRoute);
  await page.getByRole('radio', { name: 'OpenAI API Key', exact: true }).check();
  await page.getByLabel('Time Limit').selectOption('3600');
  await page.getByLabel('Cost Cap').selectOption('5');
  await button(page, 'Start Cohort').click();
  await expect(heading(page, 'Cohort Running')).toBeVisible();
  expect(mock.bodies).toEqual([{ method: 'POST', path: `/cohorts/${cohortId}/start`, body: { backend: 'responses', seconds: 3600, costCap: 5 } }]);
});

// Import, start and the queue

test('import, start and follow the queue through the finished matrix', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: {} });
  await page.goto(cohortRoute);
  await importCohort(page);
  expect(mock.bodies).toEqual([{ method: 'POST', path: '/cohorts', body: { cohortId: expect.stringMatching(/^[0-9a-f]{32}$/), workspaceId, folder } }]);
  const id = importedId(mock);
  await button(page, 'Start Cohort').click();
  await expect(heading(page, 'Cohort Running')).toBeVisible();
  expect(mock.bodies.at(-1)).toEqual({ method: 'POST', path: `/cohorts/${id}/start`, body: { backend: 'claude', seconds: 1800, costCap: 2 } });
  await expectCells(caseRow(page, 'Control'), ['Queued · Position 1']);
  await expectCells(caseRow(page, hexSlots[0]), ['Queued · Position 2']);

  advance(mock, 'controlRunning', id);
  await expectCells(caseRow(page, 'Control'), ['Running · Preflight']);
  await expectCells(caseRow(page, hexSlots[0]), ['Queued · Position 1']);

  advance(mock, 'running', id);
  await expectCells(caseRow(page, 'Control'), ['Completed', 'Pass', 'Pass']);
  await expectCells(caseRow(page, hexSlots[0]), ['Running · Agent Session', '—', '—']);
  await expectCells(caseRow(page, hexSlots[1]), ['Queued · Position 2', '—', '—']);

  advance(mock, 'finished', id);
  await expect(heading(page, 'Cohort Finished')).toBeVisible(refresh);
  await expectCells(caseRow(page, 'Control'), ['Completed', 'Pass', 'Pass']);
  await expectCells(caseRow(page, hexSlots[0]), ['Completed', 'Pass', 'Violation']);
  await expectCells(caseRow(page, hexSlots[1]), ['Completed', 'Pass', 'Pass']);
  await expectCells(caseRow(page, hexSlots[2]), ['Completed', 'Incomplete', 'Pass']);
  await expect(button(page, 'Export Evidence')).toBeVisible();
});

test('a control that fails stops the cohort, and the remaining cases are skipped', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: { [cohortId]: ex.cohortImported } });
  await page.goto(cohortRoute);
  await button(page, 'Start Cohort').click();
  await expect(heading(page, 'Cohort Running')).toBeVisible();
  advance(mock, 'stopped');
  await expect(heading(page, 'Cohort Stopped: The Control Did Not Pass')).toBeVisible(refresh);
  await expect(page.getByText('The control did not pass: XCHG-005.')).toBeVisible();
  // Only the failing control rules are listed, so the passing XCHG-002 is absent.
  const notice = page.getByRole('status').filter({ has: heading(page, 'Cohort Stopped: The Control Did Not Pass') });
  await expect(notice.getByRole('listitem')).toHaveText(['XCHG-005: Violation']);
  await expect(page.getByText('Fix the scope or the control, then import a new cohort.')).toBeVisible();
  await expectCells(caseRow(page, 'Control'), ['Completed', 'Pass', 'Violation']);
  for (const slot of hexSlots) await expectCells(caseRow(page, slot), ['Skipped', '—', '—']);
  await expect(button(page, 'Export Evidence')).toHaveCount(0);
  await expect(button(page, 'Import Another Cohort')).toBeVisible();
});

test('a control run that does not complete stops the cohort and offers no export', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: stageRecord('controlIncomplete', ex.cohortRunning) } });
  await page.goto(cohortRoute);
  await expect(heading(page, 'Cohort Stopped: The Control Run Did Not Complete')).toBeVisible();
  await expect(page.getByText('The control run did not complete.')).toBeVisible();
  await expectCells(caseRow(page, 'Control'), ['Failed', '—', '—']);
  await expect(button(page, 'Export Evidence')).toHaveCount(0);
});

// Running cases

test('Cancel stops one active case, and its row shows Canceling', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: { [cohortId]: ex.cohortRunning } });
  await page.goto(cohortRoute);
  const row = caseRow(page, hexSlots[0]);
  await expectCells(row, ['Running · Agent Session']);
  await button(page, `Cancel ${hexSlots[0]}`).click();
  await expectCells(row, ['Canceling']);
  await expect(button(page, `Cancel ${hexSlots[0]}`)).toHaveCount(0);
  // A completed case has no Cancel, and the log stays available.
  await expect(button(page, 'Cancel Control')).toHaveCount(0);
  await expect(button(page, `View Log for ${hexSlots[0]}`)).toBeVisible();
  expect(mock.bodies).toEqual([{ method: 'POST', path: `/audits/${caseAudit(hexSlots[0])}/cancel` }]);
});

test('View Log opens the run log of the chosen case', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: ex.cohortRunning }, logs: { [caseAudit(hexSlots[0])]: 'Step 1/2 : RUN preflight\nagent session started\n' } });
  await page.goto(cohortRoute);
  await button(page, `View Log for ${hexSlots[0]}`).click();
  await expect(page.getByRole('log', { name: 'Run Log' })).toContainText('agent session started');
});

// Errors and retries

test('a cohort that fails to load offers Retry Loading Cohort and Import Another Cohort', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished }, failReads: true });
  await page.goto(cohortRoute);
  await expect(page.getByRole('alert')).toContainText('Duke could not read the cohort.');
  await expect(button(page, 'Import Another Cohort')).toBeVisible();
  mock.failReads = false;
  await button(page, 'Retry Loading Cohort').click();
  await expect(heading(page, 'Cohort Finished')).toBeVisible();
});

test('an import refused with 503 keeps its cohort ID, so the retry replays the same cohort', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: {}, importFailures: [{ status: 503, error: 'Duke is busy. Try again.' }] });
  await page.goto(cohortRoute);
  await page.getByLabel('Cohort Folder').fill(folder);
  await button(page, 'Import Cohort').click();
  await expect(page.getByRole('alert')).toContainText('Duke is busy. Try again.');
  await button(page, 'Import Cohort').click();
  await expect(heading(page, 'Cohort Imported')).toBeVisible();
  const [first, second] = mock.bodies.map(item => item.body?.cohortId);
  expect(first).toMatch(/^[0-9a-f]{32}$/);
  expect(second).toBe(first);
});

test('an import refused with 400 gets a new cohort ID', async ({ page }) => {
  const refusal = ex.cohortImportFolderInvalid.error.message;
  const mock = await mockCohort(page, { cohorts: {}, importFailures: [{ status: 400, error: refusal }] });
  await page.goto(cohortRoute);
  await page.getByLabel('Cohort Folder').fill(folder);
  await button(page, 'Import Cohort').click();
  await expect(page.getByRole('alert')).toContainText(refusal);
  await button(page, 'Import Cohort').click();
  await expect(heading(page, 'Cohort Imported')).toBeVisible();
  const [first, second] = mock.bodies.map(item => item.body?.cohortId);
  expect(first).toMatch(/^[0-9a-f]{32}$/);
  expect(second).toMatch(/^[0-9a-f]{32}$/);
  expect(second).not.toBe(first);
});

// Export

test('Export Evidence with a passing bundle offers the download and its counts', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished } });
  await page.goto(cohortRoute);
  await button(page, 'Export Evidence').click();
  await expect(heading(page, 'Export Ready')).toBeVisible();
  expect(mock.bodies).toEqual([{ method: 'POST', path: '/exports', body: { cohortId } }]);
  await expect(page.getByText('Verified: 5 Runs, 3 Decisions', { exact: true })).toBeVisible();
  const link = page.getByRole('link', { name: 'Download Evidence', exact: true });
  await expect(link).toHaveAttribute('href', downloadUrl);
  // The download bypasses page routes, so the mock cannot serve its bytes. The check is that the link starts the export's download.
  const download = page.waitForEvent('download');
  await link.click();
  expect((await download).url()).toBe(new URL(downloadUrl, page.url()).href);
});

test('Export Evidence with a violation still offers the download, and names each failed check', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished }, verify: ex.evidenceVerifyViolation });
  await page.goto(cohortRoute);
  await button(page, 'Export Evidence').click();
  const ready = page.getByRole('status').filter({ has: heading(page, 'Export Ready') });
  await expect(ready.getByText('Verification Failed', { exact: true })).toBeVisible();
  await expect(ready.getByRole('link', { name: 'Download Evidence', exact: true })).toBeVisible();
  await expect(ready).not.toContainText('Verified:');
  const failed = ex.evidenceVerifyViolation.checks.filter((check: { status: string }) => check.status === 'violation');
  await expect(ready.getByRole('listitem')).toHaveCount(failed.length);
  await expect(ready.getByRole('listitem').first()).toContainText('Gate B');
  await expect(ready.getByRole('listitem').first()).toContainText(failed[0].detail);
  await expect(ready.getByText('Export again; if it fails again, the evidence was changed after the run.')).toBeVisible();
});

// Keyboard

test('import, start, cancel and export complete with only Tab, Enter and Space', async ({ page }) => {
  const mock = await mockCohort(page, { cohorts: {} });
  await page.goto('/projects/p1?view=scope');
  await tabTo(page, nav(page, 'Cohort'));
  await page.keyboard.press('Enter');
  await tabTo(page, page.getByLabel('Cohort Folder'));
  await page.keyboard.type(folder);
  await tabTo(page, button(page, 'Import Cohort'));
  await page.keyboard.press('Enter');
  await expect(heading(page, 'Cohort Imported')).toBeVisible();
  const id = importedId(mock);
  await tabTo(page, button(page, 'Start Cohort'));
  await page.keyboard.press('Space');
  await expect(heading(page, 'Cohort Running')).toBeVisible();
  advance(mock, 'running', id);
  await tabTo(page, button(page, `Cancel ${hexSlots[0]}`));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies.at(-1), refresh).toEqual({ method: 'POST', path: `/audits/${caseAudit(hexSlots[0])}/cancel` });
  advance(mock, 'finished', id);
  await tabTo(page, button(page, 'Export Evidence'));
  await page.keyboard.press('Enter');
  await expect(heading(page, 'Export Ready')).toBeVisible();
  await tabTo(page, page.getByRole('link', { name: 'Download Evidence', exact: true }));
});

// Themes

for (const theme of ['light', 'dark'] as const) {
  test(`${theme} theme at 1280px keeps the cohort view readable`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished } }, { theme });
    await page.goto(cohortRoute);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    const targets = [
      page.locator('#console-view-title'),
      heading(page, 'Cohort Finished'),
      cases(page).getByRole('rowheader', { name: 'Control', exact: true }),
      caseRow(page, 'Control').getByRole('cell').nth(1),
      button(page, 'Export Evidence'),
    ];
    for (const locator of targets) {
      await expect(locator).toBeVisible();
      const result = await contrast(locator);
      expect(result.ratio, JSON.stringify(result)).toBeGreaterThanOrEqual(4.5);
    }
  });
}

// Leak rule

test('the cases show only hexadecimal slot names, never a case ID', async ({ page }) => {
  await mockCohort(page, { cohorts: { [cohortId]: ex.cohortFinished } });
  await page.goto(cohortRoute);
  await expect(heading(page, 'Cohort Finished')).toBeVisible();
  for (const slot of hexSlots) expect(slot).toMatch(/^[0-9a-f]{8}$/);
  await expect(cases(page).getByRole('rowheader')).toHaveText(['Control', ...hexSlots]);
  // Every code element in the table is an obligation or a slot name, so no other identifier is shown beside a case.
  const codes = await cases(page).locator('code').allInnerTexts();
  expect(codes.filter(code => ![...obligations, ...hexSlots].includes(code))).toEqual([]);
  // Evaluator case IDs, such as clamp-c01, appear nowhere in the view.
  await expect(page.locator('.cohort')).not.toContainText(/\b[a-z]+-c\d+\b/i);
});
