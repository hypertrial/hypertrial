import { expect, test, type Locator, type Page } from '@playwright/test';
import { ex, tabTo } from '../fixtures/audit';
import { changed, changedDigest, downloadUrl, drafted, expectReadable, firstApproval, firstDigest, mockContractReview, openspecIncomplete, projectWith, summaryOf, titleCaseProblems, visibleControls } from '../fixtures/contract-review';

// The Project Rules page compares the committed rules with the last approved base (M10), and the task page exports the
// candidate's evidence bundle from its Checks Details. Every state names its next action.
const contractPage = '/projects/p1?view=rules';
const assurancePage = '/projects/p1?view=task&task=t1';
const changesHeading = 'Changed Since Last Approval';
// Export Evidence sits in the Checks Details of the task page.
const openChecks = (page: Page) => page.locator('#task-checks > details > summary').click();
// The rules Details holds the changes by category, the scope and the baseline.
const openRulesDetails = (page: Page) => page.locator('section.contract-review > details > summary', { hasText: 'Details' }).click();
const citation = (item: { path: string; start_line: number; end_line: number }) => `${item.path}:${item.start_line}–${item.end_line}`;
const heading = (page: Page, name: string) => page.getByRole('heading', { name, exact: true });
const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const exportReady = (page: Page) => page.getByRole('main').getByRole('status').filter({ has: heading(page, 'Export Ready') });

// Changed Since Last Approval

test('a first approval says so and names Approve Project Rules as the next action', async ({ page }) => {
  const mock = await mockContractReview(page, { project: projectWith('needs-approval', firstDigest), changes: firstApproval });
  await page.goto(contractPage);
  await expect(heading(page, 'First Approval')).toBeVisible();
  await expect(page.getByText('No earlier rules for this repository were approved. Read every rule below, then approve.', { exact: true })).toBeVisible();
  await expect(button(page, 'Approve Project Rules')).toBeEnabled();
  await expect(page.getByRole('heading', { name: /^Changed Since Last Approval/ })).toHaveCount(0);
  expect(mock.reads).toEqual(['changes']);
});

test('changes since the approved base count each category, and each disclosure shows before and after', async ({ page }) => {
  await mockContractReview(page);
  await page.goto(contractPage);
  await expect(heading(page, changesHeading)).toBeVisible();
  await openRulesDetails(page);
  for (const label of ['Rules Added · 1', 'Rules Changed · 1', 'Rules Removed · 1', 'Checks Changed · 1', 'Settings Changed · 0', 'Files Changed · 1']) {
    await expect(summaryOf(page, label)).toBeVisible();
  }
  const removed = page.locator('details').filter({ has: summaryOf(page, 'Rules Removed · 1') }).last();
  await expect(removed).not.toHaveAttribute('open', '');
  await summaryOf(page, 'Rules Removed · 1').click();
  await expect(removed.locator('code', { hasText: 'retired-claim' })).toBeVisible();
  await expect(removed.locator('pre').nth(0)).toContainText('"statement": "Retired claim statement"');
  await expect(removed.locator('pre').nth(1)).toHaveText('None');

  const modified = page.locator('details').filter({ has: summaryOf(page, 'Rules Changed · 1') }).last();
  await summaryOf(page, 'Rules Changed · 1').click();
  await expect(modified.locator('code', { hasText: 'clamp' }).first()).toBeVisible();
  await expect(modified.locator('pre').nth(0)).toContainText('"statement": "Map inputs to 0 through 2 and preserve inputs already in range."');
  await expect(modified.locator('pre').nth(1)).toContainText('"statement": "Changed example statement"');

  // A category with no change says so, rather than showing an empty list.
  await summaryOf(page, 'Settings Changed · 0').click();
  await expect(page.locator('details').filter({ has: summaryOf(page, 'Settings Changed · 0') }).last().getByText('None', { exact: true })).toBeVisible();
});

test('the comparison shows its status until the changes arrive', async ({ page }) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const mock = await mockContractReview(page, { changeReplies: [{ json: changed, wait: gate }] });
  await page.goto(contractPage);
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Comparing with the last approval…' })).toBeVisible();
  await expect(page.getByRole('heading', { name: /^Changed Since/ })).toHaveCount(0);
  release();
  await expect(heading(page, changesHeading)).toBeVisible();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Comparing with the last approval…' })).toHaveCount(0);
  expect(mock.reads).toEqual(['changes']);
});

test('a failed comparison says so, and Check Again loads it again', async ({ page }) => {
  const mock = await mockContractReview(page, { changeReplies: [{ status: 500, json: { error: 'Mentat could not read the approved base.' } }] });
  await page.goto(contractPage);
  const section = page.locator('section.contract-review');
  await expect(heading(page, 'Changes Unavailable')).toBeVisible();
  await expect(section.getByRole('alert')).toHaveText('Mentat could not read the approved base.');
  await expect(page.getByText('Choose Check Again to compare these rules with the last approval again.', { exact: true })).toBeVisible();
  await expect(button(page, 'Approve Project Rules')).toBeEnabled();
  await button(section, 'Check Again').click();
  await expect(heading(page, changesHeading)).toBeVisible();
  await expect(section.getByRole('alert')).toHaveCount(0);
  expect(mock.reads).toEqual(['changes', 'changes']);
});

// Unconfigured and OpenSpec draft

test('an unconfigured project offers the OpenSpec draft as its primary action', async ({ page }) => {
  const mock = await mockContractReview(page, { project: projectWith('unconfigured') });
  await page.goto(contractPage);
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'There are no project rules yet.' })).toBeVisible();
  await expect(page.getByText('Draft claims from committed OpenSpec specs, or add .mentat/contract.json and commit.', { exact: true })).toBeVisible();
  await expect(button(page, 'Draft Claims from OpenSpec')).toHaveClass(/\bprimary\b/);
  await expect(button(page, 'Approve Project Rules')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Draft Claims from OpenSpec', exact: true })).toHaveCount(1);
  expect(mock.reads).toEqual([]);
});

test('the OpenSpec draft says it is reading the specs until the draft arrives', async ({ page }) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const mock = await mockContractReview(page, { project: projectWith('unconfigured'), openspecReplies: [{ json: ex.openspecDraft, wait: gate }] });
  await page.goto(contractPage);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Reading OpenSpec Specs…' })).toBeVisible();
  release();
  await expect(heading(page, '1 Draft Claim')).toBeVisible();
  expect(mock.reads).toEqual(['openspec']);
});

test('a draft lists each claim with its provenance and behavior check, and writes nothing', async ({ page }) => {
  await mockContractReview(page, { project: projectWith('unconfigured') });
  await page.goto(contractPage);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(heading(page, '1 Draft Claim')).toBeVisible();
  const row = page.locator('dl.openspec-claim');
  await expect(row.getByText(drafted.id, { exact: true })).toBeVisible();
  await expect(row.getByText(drafted.title, { exact: true })).toBeVisible();
  await expect(row.getByText(drafted.statement, { exact: true })).toBeVisible();
  for (const item of drafted.provenance.citations) await expect(row.getByText(citation(item), { exact: true })).toBeVisible();
  await expect(page.getByText('Needs a Behavior Check', { exact: true })).toBeVisible();
  await expect(page.getByText('Nothing was written. Copy the claims you keep into .mentat/contract.json, give each a behavior check, commit, then reload this project.', { exact: true })).toBeVisible();
  await expect(button(page, 'Draft Claims from OpenSpec')).toBeEnabled();
});

test('a repository without OpenSpec specs names the missing directory, then drafts again', async ({ page }) => {
  const mock = await mockContractReview(page, { project: projectWith('unconfigured'), openspec: ex.openspecEmpty });
  await page.goto(contractPage);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(heading(page, 'OpenSpec Draft Incomplete')).toBeVisible();
  await expect(page.getByRole('list', { name: 'Diagnostics', exact: true }).getByRole('listitem')).toHaveText('openspec/specs:1 · no capability specs found');
  await expect(page.getByText('Add openspec/specs/<capability>/spec.md, or fix the listed lines, commit, then draft again.', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: /Draft Claim/ })).toHaveCount(0);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect.poll(() => mock.reads.length).toBe(2);
});

test('OpenSpec diagnostics without claims name each line to fix', async ({ page }) => {
  await mockContractReview(page, { project: projectWith('unconfigured'), openspec: openspecIncomplete });
  await page.goto(contractPage);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(heading(page, 'OpenSpec Draft Incomplete')).toBeVisible();
  const list = page.getByRole('list', { name: 'Diagnostics', exact: true });
  await expect(list.getByRole('listitem')).toHaveText('openspec/specs/exchange/spec.md:7 · Requirement has no scenario');
  await expect(page.getByText('Add openspec/specs/<capability>/spec.md, or fix the listed lines, commit, then draft again.', { exact: true })).toBeVisible();
});

test('outside an unconfigured project the OpenSpec draft is a disclosure with a secondary action', async ({ page }) => {
  const mock = await mockContractReview(page, { project: projectWith('approved') });
  await page.goto(contractPage);
  await expect(summaryOf(page, 'Draft Rules from OpenSpec')).toBeVisible();
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'There are no project rules yet.' })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: /^Changed Since/ })).toHaveCount(0);
  await summaryOf(page, 'Draft Rules from OpenSpec').click();
  await expect(button(page, 'Draft Claims from OpenSpec')).toHaveClass(/\bsecondary\b/);
  expect(mock.reads).toEqual([]);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(heading(page, '1 Draft Claim')).toBeVisible();
  expect(mock.reads).toEqual(['openspec']);
});

// Export Evidence

test('Export Evidence offers the download and the run verification', async ({ page }) => {
  const mock = await mockContractReview(page);
  await page.goto(assurancePage);
  await openChecks(page);
  await button(page, 'Export Evidence').click();
  const ready = exportReady(page);
  await expect(heading(page, 'Export Ready')).toBeVisible();
  await expect(ready.getByText('Verified: Run, 2 Decisions', { exact: true })).toBeVisible();
  const link = ready.getByRole('link', { name: 'Download Evidence', exact: true });
  await expect(link).toHaveAttribute('href', downloadUrl);
  expect(mock.bodies).toEqual([{ method: 'POST', path: '/tasks/t1/export' }]);
  // The download bypasses page routes, so the mock cannot serve its bytes. The check is that the link starts the export's download.
  const download = page.waitForEvent('download');
  await link.click();
  expect((await download).url()).toBe(new URL(downloadUrl, page.url()).href);
});

test('a failed run verification still offers the download, and names each failed check', async ({ page }) => {
  await mockContractReview(page, { verify: ex.evidenceVerifyRunViolation });
  await page.goto(assurancePage);
  await openChecks(page);
  await button(page, 'Export Evidence').click();
  const ready = exportReady(page);
  await expect(ready.getByText('Verification Failed', { exact: true })).toBeVisible();
  await expect(ready.getByRole('link', { name: 'Download Evidence', exact: true })).toBeVisible();
  await expect(ready).not.toContainText('Verified:');
  const failed = ex.evidenceVerifyRunViolation.checks.filter((check: { status: string }) => check.status === 'violation');
  await expect(ready.getByRole('listitem')).toHaveCount(failed.length);
  await expect(ready.getByRole('listitem').first().locator('strong')).toHaveText('Run');
  await expect(ready.getByRole('listitem').first()).toContainText(failed[0].detail);
  await expect(ready.getByText('Inspect the run, then export again.', { exact: true })).toBeVisible();
});

test('an export the server refuses shows its error and offers no download', async ({ page }) => {
  await mockContractReview(page, { exportReplies: [{ status: 409, json: { error: 'No evidence exists for this task.' } }] });
  await page.goto(assurancePage);
  await openChecks(page);
  await button(page, 'Export Evidence').click();
  await expect(page.locator('.cohort-export').getByRole('alert')).toHaveText('No evidence exists for this task.');
  await expect(heading(page, 'Export Ready')).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Download Evidence', exact: true })).toHaveCount(0);
});

// Keyboard

test('the changes, the OpenSpec draft and the export complete with only Tab and Enter', async ({ page }) => {
  const mock = await mockContractReview(page);
  await page.goto(contractPage);
  await tabTo(page, page.locator('section.contract-review > details > summary', { hasText: 'Details' }));
  await page.keyboard.press('Enter');
  await tabTo(page, summaryOf(page, 'Rules Removed · 1'));
  await page.keyboard.press('Enter');
  await expect(page.locator('pre', { hasText: 'Retired claim statement' })).toBeVisible();
  await tabTo(page, summaryOf(page, 'Draft Rules from OpenSpec'));
  await page.keyboard.press('Enter');
  await tabTo(page, button(page, 'Draft Claims from OpenSpec'));
  await page.keyboard.press('Enter');
  await expect(heading(page, '1 Draft Claim')).toBeVisible();
  await page.goto(assurancePage);
  await openChecks(page);
  await tabTo(page, button(page, 'Export Evidence'));
  await page.keyboard.press('Enter');
  await expect(heading(page, 'Export Ready')).toBeVisible();
  await tabTo(page, page.getByRole('link', { name: 'Download Evidence', exact: true }));
  expect(mock.bodies).toEqual([{ method: 'POST', path: '/tasks/t1/export' }]);
});

// Themes and widths

for (const theme of ['light', 'dark'] as const) {
  test(`the changes stay readable in ${theme} at 1280, 1440 and 1920`, async ({ page }) => {
    await mockContractReview(page, { theme });
    await page.goto(contractPage);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    for (const width of [1280, 1440, 1920]) {
      await expectReadable(page, width, [
        ['view title', page.locator('#console-view-title')],
        ['changes heading', heading(page, changesHeading)],
        ['status', page.getByRole('main').getByRole('status').filter({ hasText: 'changed since you last approved.' })],
        ['primary action', button(page, 'Approve Project Rules')],
      ]);
    }
  });

  test(`the OpenSpec draft stays readable in ${theme} at 1280, 1440 and 1920`, async ({ page }) => {
    await mockContractReview(page, { theme, project: projectWith('unconfigured') });
    await page.goto(contractPage);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await button(page, 'Draft Claims from OpenSpec').click();
    await expect(heading(page, '1 Draft Claim')).toBeVisible();
    for (const width of [1280, 1440, 1920]) {
      await expectReadable(page, width, [
        ['view title', page.locator('#console-view-title')],
        ['draft heading', heading(page, '1 Draft Claim')],
        ['badge', page.getByText('Needs a Behavior Check', { exact: true })],
        ['draft action', button(page, 'Draft Claims from OpenSpec')],
      ]);
    }
  });

  test(`the export result stays readable in ${theme} at 1280, 1440 and 1920`, async ({ page }) => {
    await mockContractReview(page, { theme });
    await page.goto(assurancePage);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await openChecks(page);
    await button(page, 'Export Evidence').click();
    await expect(heading(page, 'Export Ready')).toBeVisible();
    for (const width of [1280, 1440, 1920]) {
      await expectReadable(page, width, [
        ['export heading', heading(page, 'Export Ready')],
        ['verified line', page.getByText('Verified: Run, 2 Decisions', { exact: true })],
        ['download action', page.getByRole('link', { name: 'Download Evidence', exact: true })],
      ]);
    }
  });
}

// Chicago title case over every state of the review and the export

test('every heading, button and summary of the contract review is in Chicago title case', async ({ page }) => {
  const mock = await mockContractReview(page, { project: projectWith('needs-approval', firstDigest), changes: firstApproval });
  const problems: string[] = [];
  let checked = 0;
  const collect = async (name: string) => {
    for (const text of await visibleControls(page)) {
      checked++;
      for (const word of titleCaseProblems(text)) problems.push(`${name}: ${word} in "${text}"`);
    }
  };
  await page.goto(contractPage);
  await expect(heading(page, 'First Approval')).toBeVisible();
  await collect('first approval');

  mock.changes = changed;
  await page.goto(contractPage);
  await expect(heading(page, changesHeading)).toBeVisible();
  await collect('changes');

  mock.project = projectWith('unconfigured');
  await page.goto(contractPage);
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(heading(page, '1 Draft Claim')).toBeVisible();
  await collect('draft');

  mock.openspec = openspecIncomplete;
  await button(page, 'Draft Claims from OpenSpec').click();
  await expect(heading(page, 'OpenSpec Draft Incomplete')).toBeVisible();
  await collect('diagnostics');

  mock.project = projectWith('needs-approval', changedDigest);
  await page.goto(assurancePage);
  await openChecks(page);
  await button(page, 'Export Evidence').click();
  await expect(heading(page, 'Export Ready')).toBeVisible();
  await collect('export');

  // The walk must read the names, or an empty walk would pass.
  expect(checked).toBeGreaterThan(20);
  expect(problems).toEqual([]);
});
