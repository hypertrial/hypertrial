import { expect, test } from '@playwright/test';
import { auditId, casView, detail, FakeAudits, head, reportDigest, reportRecords } from '../fixtures/audit';
import { project } from '../fixtures/ui';

const auditPath = `/projects/${project.id}/audits/${auditId}`;
const digest = (char: string) => char.repeat(64);
const editedNotice = 'The specification changed. Check it again before approving.';
// A held item as Hypertrial sends it: its stored index, its kind and what the answer would change.
const heldItem = (overrides: Record<string, unknown>) => ({
  index: 0, kind: 'question', consequence: 'Arrival order would change.', material: true, example: null,
  affectedClaimIds: ['c1'], resolution: null, assumptions: [], sources: [], ...overrides,
});

// An audit whose report is ready for review, with its records served from the fake.
function reportDetail(overrides: Record<string, unknown> = {}) {
  return detail({
    status: 'awaiting_review',
    head: { audit: digest('4'), cas: digest('1'), fas: digest('6'), report: reportDigest, approvedCas: digest('1') },
    report: { digest: reportDigest, state: 'draft' },
    ...overrides,
  });
}
function seedReport(fake: FakeAudits, bug: boolean) {
  for (const [key, value] of reportRecords({ bug })) fake.records.set(key, value);
}

test('Start Audit from the project page starts a run, then the specification waits for approval', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.casViews.set(auditId, casView());
  await fake.install();
  await page.goto(`/projects/${project.id}`);
  await expect(page.getByRole('heading', { name: 'Audits', exact: true })).toBeVisible();
  await expect(page.getByText('No Audits Yet', { exact: true })).toBeVisible();
  await page.getByRole('link', { name: 'Start Audit', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Start Audit', exact: true })).toBeVisible();
  await expect(page.getByLabel('Whole Repository')).toBeChecked();
  await page.getByRole('checkbox', { name: 'src', exact: true }).check();
  await expect(page.getByLabel('Whole Repository')).not.toBeChecked();
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText('Agents are drafting the specification.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
  const created = fake.requests.find(request => request.method === 'POST' && request.path === `/projects/${project.id}/audits`);
  expect(created?.body).toEqual({
    revision: head, scope: { paths: ['src'], note: '' }, model: 'claude-haiku-5-5',
    budget: { dollars: 10, wallClockSeconds: 7200, sclRounds: 20, ivlRounds: 60 },
  });
  expect(fake.requests.filter(request => request.method === 'POST' && request.path === `/projects/${project.id}/audits`)).toHaveLength(1);
  expect(fake.requests.some(request => request.method === 'POST' && request.path === `/audits/${auditId}/run`)).toBe(true);
  fake.finish('awaiting_cas_approval');
  await expect(page.getByText('The specification is ready for your approval.')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Specification', exact: true })).toBeVisible();
});

test('a claim is edited, checked again, approved through both dialog steps, and the next run starts', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval', spentDollars: 0.42 }), casView());
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('The specification is ready for your approval.')).toBeVisible();
  await page.getByRole('button', { name: 'Edit Claim c1', exact: true }).click();
  const editDialog = page.getByRole('dialog', { name: 'Edit Claim', exact: true });
  await editDialog.getByLabel('Claim Text').fill('Queue entries are ordered by arrival time.');
  await editDialog.getByRole('button', { name: 'Save Claim', exact: true }).click();
  // The edit moves the audit back to drafting: the approval is hidden until the specification is checked again.
  await expect(page.getByText(editedNotice, { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Approve Specification', exact: true })).toHaveCount(0);
  const edit = fake.requests.find(request => request.path === `/audits/${auditId}/cas/edits`);
  expect(edit?.body).toMatchObject({ baseDigest: digest('1'), edits: [{ op: 'update_claim', claim: { id: 'c1', text: 'Queue entries are ordered by arrival time.' } }] });
  await page.getByRole('button', { name: 'Check Specification Again', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Approve Specification', exact: true })).toBeEnabled();
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  const approval = page.getByRole('dialog', { name: 'Approve Specification', exact: true });
  await expect(approval.getByText('You are approving exactly this version.')).toBeVisible();
  await expect(approval.locator('.fingerprint code')).toHaveText(digest('3'));
  await expect(approval.getByText('Whole repository')).toBeVisible();
  await approval.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(page.getByText('Agents are deriving obligations from the approved specification.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
  expect(fake.requests.find(request => request.path === `/audits/${auditId}/decisions`)?.body).toEqual({ kind: 'cas.approval', digest: digest('3') });
  expect(fake.requests.find(request => request.path === '/decisions/commit')?.body).toEqual({ token: expect.stringMatching(/^token-/), requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) });
});

test('a budget hold says what it needs, shows the engine reason beneath, and the audit resumes once the budget is raised', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({
    status: 'held', holdReason: 'Dollar budget reached: $5.00 of $5.00 spent', holdAction: 'raise_budget', spentDollars: 5,
    budget: { dollars: 5, wallClockSeconds: 3600, sclRounds: 3, ivlRounds: 5 },
    meter: { spentDollars: 5, elapsedSeconds: 12.5, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null },
  }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('The audit reached a limit in its budget. Raise the budget to continue.', { exact: true })).toBeVisible();
  await expect(page.getByText('Dollar budget reached: $5.00 of $5.00 spent', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Raise Budget', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Raise Budget', exact: true });
  await dialog.getByLabel('Dollar Budget').fill('10');
  await dialog.getByRole('button', { name: 'Save and Resume', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
  const put = fake.requests.findIndex(request => request.method === 'PUT' && request.path === `/audits/${auditId}/budget`);
  const run = fake.requests.findIndex(request => request.path === `/audits/${auditId}/run`);
  expect(put).toBeGreaterThanOrEqual(0);
  expect(run).toBeGreaterThan(put);
  expect(fake.requests[put].body).toEqual({ dollars: 10, wallClockSeconds: 3600, sclRounds: 3, ivlRounds: 5 });
});

test('a held intent item is listed at the specification and resolved with an answer', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView({ held: [heldItem({ question: 'Is arrival order intended?' })] }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByRole('heading', { name: 'Held Items', exact: true })).toBeVisible();
  await expect(page.getByText('Is arrival order intended?')).toBeVisible();
  await page.getByRole('button', { name: 'Resolve Held Item 1', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Resolve Held Item', exact: true });
  await dialog.getByLabel('Resolution').fill('Arrival order is intended.');
  await dialog.getByRole('button', { name: 'Save Resolution', exact: true }).click();
  await expect(page.getByText('Resolved: Arrival order is intended.')).toBeVisible();
  await expect(page.getByText(editedNotice, { exact: true })).toBeVisible();
  expect(fake.requests.find(request => request.path === `/audits/${auditId}/cas/edits`)?.body).toEqual({
    baseDigest: digest('1'), edits: [{ op: 'resolve_held', index: 0, resolution: 'Arrival order is intended.' }],
  });
});

test('held items are listed in the order Hypertrial ranks them, with their kind and consequence, and resolving the second sends its stored index', async ({ page }) => {
  const fake = new FakeAudits(page);
  // Ranked first: a weakness with a concrete example, stored at index 1. Second: a question stored at index 0.
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView({ held: [
    heldItem({ index: 1, kind: 'weakness', question: 'Does a full queue drop its oldest entry?', consequence: 'Full queues would drop entries.', example: 'A full queue of A and B drops A.' }),
    heldItem({ index: 0, kind: 'question', question: 'Is arrival order intended?', consequence: 'Arrival order would change.', material: false }),
  ] }));
  await fake.install();
  await page.goto(auditPath);
  const items = page.locator('.held-item');
  await expect(items).toHaveCount(2);
  await expect(items.nth(0)).toContainText('Too Loose');
  await expect(items.nth(0)).toContainText('Does a full queue drop its oldest entry?');
  await expect(items.nth(0)).toContainText('Consequence: Full queues would drop entries.');
  await expect(items.nth(0)).toContainText('Example: A full queue of A and B drops A.');
  await expect(items.nth(1)).toContainText('Question');
  await expect(items.nth(1)).toContainText('Consequence: Arrival order would change.');
  await page.getByRole('button', { name: 'Resolve Held Item 2', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Resolve Held Item', exact: true });
  await expect(dialog).toContainText('Is arrival order intended?');
  await dialog.getByLabel('Resolution').fill('Arrival order is intended.');
  await dialog.getByRole('button', { name: 'Save Resolution', exact: true }).click();
  await expect(page.getByText(editedNotice, { exact: true })).toBeVisible();
  expect(fake.requests.find(request => request.path === `/audits/${auditId}/cas/edits`)?.body).toEqual({
    baseDigest: digest('1'), edits: [{ op: 'resolve_held', index: 0, resolution: 'Arrival order is intended.' }],
  });
});

test('a resolved held item offers no Resolve action', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView({ held: [heldItem({ question: 'Is arrival order intended?', resolution: 'Yes.', assumptions: ['the queue is in memory only'] })] }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('Resolved: Yes.')).toBeVisible();
  await expect(page.getByText('Assumes: the queue is in memory only', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Resolve Held Item 1', exact: true })).toHaveCount(0);
});

test('an approval need in the inbox opens its audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  fake.needs = [{ id: `approve-cas:${auditId}`, kind: 'approve-cas', title: project.name, detail: 'The specification is ready for your approval.', action: 'Review Specification', href: auditPath, projectId: project.id, auditId }];
  await fake.install();
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '1 Thing Needs You', exact: true })).toBeVisible();
  await page.locator('.work-row').getByRole('link', { name: 'Review Specification: Clamp', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByRole('heading', { name: 'Specification', exact: true })).toBeVisible();
});

test('a specification edited while its approval is open is refused, the dialog closes, and the next approval names the new version', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Specification', exact: true });
  await expect(dialog.locator('.fingerprint code')).toHaveText(digest('1'));
  // The head moves on while the dialog is open, so the commit names a version that is no longer current.
  fake.reviseSpecification();
  await dialog.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText('The specification changed and must be reviewed again.', { exact: true })).toBeVisible();
  await expect(page.getByText(editedNotice, { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Approve Specification', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: 'Check Specification Again', exact: true }).click();
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  const retry = page.getByRole('dialog', { name: 'Approve Specification', exact: true });
  await expect(retry.locator('.fingerprint code')).toHaveText(digest('3'));
  await retry.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(page.getByText('Agents are deriving obligations from the approved specification.')).toBeVisible();
  expect(fake.requests.filter(request => request.path === `/audits/${auditId}/decisions`).map(request => request.body?.digest)).toEqual([digest('1'), digest('3')]);
});

test('an approval the engine refuses for an expired token closes the dialog and says it changed; the next approval is prepared again', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  let refused = false;
  await page.route('**/api/v1/decisions/commit', route => {
    if (refused) return route.fallback();
    refused = true;
    return route.fulfill({ status: 400, json: { error: 'Duke could not accept that request. Check the entries and try again.' } });
  });
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Specification', exact: true });
  await dialog.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText('The specification changed and must be reviewed again.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await page.getByRole('dialog', { name: 'Approve Specification', exact: true }).getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(page.getByText('Agents are deriving obligations from the approved specification.')).toBeVisible();
  expect(fake.requests.filter(request => request.path === `/audits/${auditId}/decisions`)).toHaveLength(2);
});

test('an edit against a specification that moved on says it was reloaded, and the edit is not applied', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Edit Claim c1', exact: true }).click();
  const editDialog = page.getByRole('dialog', { name: 'Edit Claim', exact: true });
  await editDialog.getByLabel('Claim Text').fill('A change made from an old view.');
  fake.reviseSpecification();
  await editDialog.getByRole('button', { name: 'Save Claim', exact: true }).click();
  await expect(editDialog).toBeHidden();
  await expect(page.getByText('This specification changed and was reloaded. Review it, then edit again.', { exact: true })).toBeVisible();
  await expect(page.getByText('A change made from an old view.')).toHaveCount(0);
});

test('two claims removed in a row, with no check between, are both applied without a reload notice', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByRole('button', { name: 'Remove Claim c1', exact: true })).toBeVisible();
  // The reload after each removal is held open until the test releases it, so the second removal is attempted while it is in flight.
  let releaseReload!: () => void;
  const reloadReleased = new Promise<void>(resolve => { releaseReload = resolve; });
  await page.route(`**/api/v1/audits/${auditId}/cas`, async route => { await reloadReleased; await route.fallback(); });
  await page.getByRole('button', { name: 'Remove Claim c1', exact: true }).click();
  const firstDialog = page.getByRole('dialog', { name: 'Remove Claim?', exact: true });
  await firstDialog.getByRole('button', { name: 'Remove Claim', exact: true }).click();
  await expect(firstDialog).toBeHidden();
  // Until the new version is loaded, the next edit is not offered: it would carry the old digest.
  await expect(page.getByRole('button', { name: 'Remove Claim c2', exact: true })).toBeDisabled();
  releaseReload();
  await page.getByRole('button', { name: 'Remove Claim c2', exact: true }).click();
  const secondDialog = page.getByRole('dialog', { name: 'Remove Claim?', exact: true });
  await secondDialog.getByRole('button', { name: 'Remove Claim', exact: true }).click();
  await expect(secondDialog).toBeHidden();
  await expect(page.getByText('The specification has no claims.')).toBeVisible();
  await expect(page.getByText('This specification changed and was reloaded. Review it, then edit again.', { exact: true })).toHaveCount(0);
  // Each edit carries the digest the previous edit returned: the first from version 1, the second from version 2.
  const edits = fake.requests.filter(request => request.path === `/audits/${auditId}/cas/edits`);
  expect(edits.map(request => request.body?.baseDigest)).toEqual([digest('1'), digest('3')]);
});

test('an interrupted audit says so and offers Resume Audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'interrupted' }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('The audit was interrupted. Resume it to continue.')).toBeVisible();
  await page.getByRole('button', { name: 'Resume Audit', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
});

test('an audit held for a setting offers Open Settings and Resume Audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'The runner is stopped.', holdAction: 'open_settings' }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByRole('link', { name: 'Open Settings', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Resume Audit', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
});

test('an incomplete audit says why it stopped and offers Start New Audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'incomplete', holdReason: 'Scope path is not in the pinned revision: docs/' }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('The audit ended before it finished.', { exact: true })).toBeVisible();
  await expect(page.getByText('Scope path is not in the pinned revision: docs/', { exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Start New Audit', exact: true })).toBeVisible();
});

test('an audit of another project is not found here, with a link back to this project', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ repo: '/work/elsewhere' }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByRole('heading', { name: 'Audit Not Found', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Return to the Project', exact: true })).toHaveAttribute('href', `/projects/${project.id}`);
});

test('a report with a supported bug shows the replay, and review is completed in two steps', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReport(fake, true);
  fake.seed(reportDetail());
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('The draft report is ready for your review.', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Supported Bugs', exact: true })).toBeVisible();
  await expect(page.locator('details.rw-suspected summary')).toHaveText('Suspected Defect, Not Reproduced · 1');
  await expect(page.getByText('Dequeue returns the oldest entry.', { exact: true })).toBeVisible();
  await expect(page.getByText('The second entry comes back as the last one.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Replay', exact: true }).click();
  const table = page.getByRole('table', { name: /run 1$/ });
  await expect(table.getByRole('cell', { name: 'Returns "a"', exact: true })).toBeVisible();
  await expect(table.getByRole('cell', { name: 'Returns "b"' })).toBeVisible();
  await expect(table.locator('tr.mismatch')).toHaveCount(1);
  await expect(table.getByText('Does not match')).toBeVisible();
  await page.getByRole('button', { name: 'Mark Review Complete', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Complete Review', exact: true });
  await expect(dialog.getByText('You are completing review of exactly this report.')).toBeVisible();
  await expect(dialog.locator('.fingerprint code')).toHaveText(reportDigest);
  await dialog.getByRole('button', { name: 'Mark Review Complete', exact: true }).click();
  await expect(page.getByText('This report is published.', { exact: true })).toBeVisible();
  await expect(page.getByText('/Volumes/Reports/audit-e2e-1.html', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Mark Review Complete', exact: true })).toHaveCount(0);
  expect(fake.requests.find(request => request.path === `/audits/${auditId}/decisions`)?.body).toEqual({ kind: 'review.complete', digest: reportDigest });
});

test('an established result replays, and its replay shows the observation and obligation each step tests', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReport(fake, false);
  fake.seed(reportDetail());
  await fake.install();
  await page.goto(auditPath);
  const row = page.getByRole('listitem').filter({ hasText: 'Dequeue returns the oldest entry.' });
  await expect(row.locator('code', { hasText: /^o1@1$/ })).toBeVisible();
  await row.getByRole('button', { name: 'Replay', exact: true }).click();
  const table = row.getByRole('table', { name: 'o1@1, run 1', exact: true });
  await expect(table.getByRole('cell', { name: 'e2', exact: true })).toBeVisible();
  await expect(table.getByRole('cell', { name: 'o1@1', exact: true })).toHaveCount(2);
  await expect(table.locator('tr', { hasText: 'e2' })).toContainText('Returns "a"');
  await expect(table.locator('tr.mismatch')).toHaveCount(0);
  // The model result has no replay runs, which is shown as a gap rather than a Replay button.
  const modelRow = page.getByRole('listitem').filter({ hasText: 'The model keeps arrival order.' });
  await expect(modelRow.getByText('No replay runs are recorded.')).toBeVisible();
  await expect(modelRow.getByRole('button', { name: 'Replay', exact: true })).toHaveCount(0);
});

test('a report with no supported bugs says so', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReport(fake, false);
  fake.seed(reportDetail());
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('No supported bugs were found.', { exact: true })).toBeVisible();
  await expect(page.locator('.report-item').getByRole('button', { name: 'Replay', exact: true })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Gaps', exact: true })).toBeVisible();
  // The gap's own row is out of date, because its obligation's result is not fresh.
  await expect(page.getByRole('listitem').filter({ hasText: 'No trace reaches this model yet.' }).getByText('Out of date', { exact: true })).toBeVisible();
});

test('the scope picker opens a directory to pick one of its entries, and the audit covers just that path', async ({ page }) => {
  const fake = new FakeAudits(page);
  await fake.install();
  await page.goto(`/projects/${project.id}/audits/new`);
  await page.getByRole('button', { name: 'Expand src', exact: true }).click();
  await page.getByRole('checkbox', { name: 'src/queue.py', exact: true }).check();
  // The checkboxes line up: Whole Repository and a top-level row share a left edge, and a checkbox is not stretched to the field width.
  const whole = await page.getByRole('checkbox', { name: 'Whole Repository', exact: true }).boundingBox();
  const src = await page.getByRole('checkbox', { name: 'src', exact: true }).boundingBox();
  expect(Math.abs(whole!.x - src!.x)).toBeLessThan(1);
  expect(whole!.width).toBeLessThan(40);
  await page.getByLabel('Note').fill('Queue only.');
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  const created = fake.requests.find(request => request.method === 'POST' && request.path === `/projects/${project.id}/audits`);
  expect(created?.body).toMatchObject({ scope: { paths: ['src/queue.py'], note: 'Queue only.' } });
});

test('a re-audit starts from a published audit, says the approved specification must be approved again, and shows its base', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(reportDetail({ id: 'audit-prior-1', status: 'published', report: { digest: reportDigest, state: 'published', htmlPath: '/Volumes/Reports/prior.html' } }));
  await fake.install();
  await page.goto(`/projects/${project.id}`);
  await page.getByRole('link', { name: 'Audit a New Revision', exact: true }).click();
  await expect(page).toHaveURL(/\/projects\/p1\/audits\/new\?prior=audit-prior-1$/);
  await expect(page.getByText('The last approved specification will be the starting point. It must be checked and approved again.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText(`Based on the audit of ${head.slice(0, 7)}`, { exact: false })).toBeVisible();
  const created = fake.requests.find(request => request.method === 'POST' && request.path === `/projects/${project.id}/audits`);
  expect(created?.body).toMatchObject({ priorAuditId: 'audit-prior-1' });
});

test('a question is answered in the thread, its claim link scrolls to the claim, and a proposed change is applied', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  await page.goto(auditPath);
  await page.getByLabel('Question').fill('Is the queue ordered?');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  await expect(page.getByText('Queue entries are ordered by arrival.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Claim c1', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Linked Record', exact: true })).toHaveCount(0);
  await page.getByLabel('Question').fill('Please propose a coverage change.');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  const card = page.locator('.chat-turn').filter({ hasText: 'Map the guide to the queue claim.' });
  await expect(card.getByRole('heading', { name: 'Proposed Changes', exact: true })).toBeVisible();
  await expect(card.getByText('Set the coverage of docs/guide.md to mapped', { exact: true })).toBeVisible();
  await card.getByRole('button', { name: 'Apply Changes', exact: true }).click();
  await expect(card.getByRole('heading', { name: 'Proposed Changes', exact: true })).toHaveCount(0);
  const edit = fake.requests.find(request => request.path === `/audits/${auditId}/cas/edits`);
  expect(edit?.body).toEqual({ baseDigest: digest('1'), edits: [{ op: 'set_coverage', path: 'docs/guide.md', status: 'mapped', claimIds: ['c1'] }] });
});

test('a proposed change against a specification that moved on is refused, and the specification reloads', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  await page.goto(auditPath);
  await page.getByLabel('Question').fill('Please propose a coverage change.');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  const card = page.locator('.chat-turn').filter({ hasText: 'Map the guide to the queue claim.' });
  await expect(card.getByRole('heading', { name: 'Proposed Changes', exact: true })).toBeVisible();
  fake.reviseSpecification();
  await card.getByRole('button', { name: 'Apply Changes', exact: true }).click();
  await expect(page.getByText('This specification changed and was reloaded. Review it, then edit again.', { exact: true })).toBeVisible();
  await expect(card.getByRole('heading', { name: 'Proposed Changes', exact: true })).toHaveCount(0);
});

test('a held audit offers chat, and a question is answered; a proposed change is not offered unless the specification is editable', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'The runner is stopped.', holdAction: 'resume', meter: { spentDollars: 0, elapsedSeconds: 1, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'awaiting_cas_approval', running: null, inventory: null } }), casView());
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByRole('heading', { name: 'Ask About This Audit', exact: true })).toBeVisible();
  await page.getByLabel('Question').fill('Is the queue ordered?');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  await expect(page.getByText('Queue entries are ordered by arrival.', { exact: true })).toBeVisible();
  await page.getByLabel('Question').fill('Please propose a coverage change.');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  const card = page.locator('.chat-turn').filter({ hasText: 'Map the guide to the queue claim.' });
  await expect(card).toBeVisible();
  await expect(card.getByRole('heading', { name: 'Proposed Changes', exact: true })).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Apply Changes', exact: true })).toHaveCount(0);
});

test('a proposed change at report review is not offered, since the specification cannot be edited there', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReport(fake, false);
  fake.seed(reportDetail(), casView());
  await fake.install();
  await page.goto(auditPath);
  await page.getByLabel('Question').fill('Please propose a coverage change.');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  const card = page.locator('.chat-turn').filter({ hasText: 'Map the guide to the queue claim.' });
  await expect(card).toBeVisible();
  await expect(card.getByRole('heading', { name: 'Proposed Changes', exact: true })).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Apply Changes', exact: true })).toHaveCount(0);
});

test('chat is not available while a run is live, and a question refused by Hypertrial says so', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval', meter: { spentDollars: 0, elapsedSeconds: 1, rounds: { cas: 1, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: null, running: { pid: 4242, since: '2026-12-11T12:00:01+00:00' }, inventory: null } }), casView());
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('Chat is not available while a run is live.', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Ask', exact: true })).toBeDisabled();
  fake.finish('awaiting_cas_approval');
  await page.reload();
  await page.route('**/api/v1/audits/*/chat', route => (route.request().method() === 'POST' ? route.fulfill({ status: 409, json: { error: 'Another audit is running in this state directory' } }) : route.fallback()));
  await page.getByLabel('Question').fill('Is it ready?');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Another audit is running in this state directory' })).toBeVisible();
});

// A live run: Hypertrial is verifying, a discriminator is checking the obligations, and the journal has one agent call behind it.
function runningDetail(overrides: Record<string, unknown> = {}) {
  return detail({
    status: 'verifying', spentDollars: 1.5,
    meter: { spentDollars: 1.5, elapsedSeconds: 600, rounds: { cas: 2, fas: 0, reentry: 0, ivl: 1 }, resumeFrom: null, running: { pid: 4242, since: '2026-12-11T12:00:01+00:00' }, inventory: null },
    events: [
      { at: '2026-12-11T12:00:00Z', kind: 'created', record: digest('4'), note: '' },
      { at: '2026-12-11T12:00:02Z', kind: 'agent.call', record: digest('2'), note: JSON.stringify({ role: 'generator', task: 'cas.draft', cost: 0.42, status: 'succeeded' }) },
      { at: '2026-12-11T12:00:03Z', kind: 'agent.start', record: '', note: JSON.stringify({ call: 'c2', role: 'discriminator', task: 'fas.qualify', reserve: 0.5 }) },
    ],
    ...overrides,
  });
}

test('a running audit marks its stage, says what is happening, and shows its spend and time as bars', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(runningDetail());
  await fake.install();
  await page.goto(auditPath);
  const stages = page.getByRole('list', { name: 'Audit stages' });
  await expect(stages.locator('[aria-current="step"]')).toHaveText(/Verify/);
  await expect(stages.locator('.stage-done')).toHaveCount(3);
  await expect(page.getByText('A discriminator is checking the obligations.', { exact: true })).toBeVisible();
  await expect(page.getByRole('progressbar', { name: 'Spend' })).toHaveAttribute('aria-valuetext', '$1.50 of $10.00');
  await expect(page.getByRole('progressbar', { name: 'Time' })).toHaveAttribute('aria-valuetext', '10 of 60 minutes');
  await expect(page.getByText('Claim rounds 2 of 6 · Obligation rounds 0 of 6 · Verification rounds 1 of 6')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Raise Budget', exact: true })).toHaveCount(0);
});

test('a held audit marks the stage it stopped at, with a warning, and offers Raise Budget', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({
    status: 'held', holdReason: 'Dollar budget reached: $5.00 of $5.00 spent', holdAction: 'raise_budget', spentDollars: 5,
    budget: { dollars: 5, wallClockSeconds: 3600, sclRounds: 3, ivlRounds: 5 },
    meter: { spentDollars: 5, elapsedSeconds: 12.5, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'verifying', running: null, inventory: null },
  }));
  await fake.install();
  await page.goto(auditPath);
  const stages = page.getByRole('list', { name: 'Audit stages' });
  await expect(stages.locator('[aria-current="step"]')).toHaveText(/Verify/);
  await expect(stages.locator('[aria-current="step"]')).toHaveClass(/stage-stopped/);
  await expect(page.getByRole('button', { name: 'Raise Budget', exact: true })).toBeEnabled();
});

test('the Activity Log is closed until it is opened, and each agent call shows its cost there', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(runningDetail());
  await fake.install();
  await page.goto(auditPath);
  const log = page.locator('details.activity');
  await expect(log).not.toHaveAttribute('open', '');
  await expect(page.getByText('Generator drafted the specification ($0.42).', { exact: true })).toBeHidden();
  await page.getByText('Activity Log', { exact: true }).click();
  await expect(log).toHaveAttribute('open', '');
  await expect(log.getByText('Generator drafted the specification ($0.42).', { exact: true })).toBeVisible();
  await expect(log.getByText('Audit created.', { exact: true })).toBeVisible();
});

test('Stop Audit on the audit page stops the run; the audit then reads as Stopped, with Resume and Delete', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(runningDetail());
  await fake.install();
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Stop Audit', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Stopped', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Resume Audit', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Delete Audit', exact: true })).toBeVisible();
  expect(fake.requests.some(request => request.method === 'POST' && request.path === `/audits/${auditId}/cancel`)).toBe(true);
});

test('Delete Audit on the audit page erases a stopped audit and lands on the project', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'Cancelled by the user', holdAction: 'resume', stoppedByUser: true, meter: { spentDollars: 0, elapsedSeconds: 3, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }), casView());
  await fake.install();
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Delete Audit', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Delete Audit?', exact: true });
  await dialog.getByRole('button', { name: 'Delete Audit', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1$`));
  await expect(page.getByText('No Audits Yet', { exact: true })).toBeVisible();
  expect(fake.requests.filter(request => request.method === 'DELETE').map(request => request.path)).toEqual([`/audits/${auditId}`]);
});

test('while one audit runs, Start Audit and every Resume are disabled, with a note that links to the running audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(runningDetail());
  fake.seed(detail({ id: 'audit-waiting-2', status: 'interrupted' }));
  await fake.install();
  await page.goto(`/projects/${project.id}`);
  await expect(page.getByRole('button', { name: 'Start Audit', exact: true })).toBeDisabled();
  await expect(page.getByText('Audit 1 of Clamp is running.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Start Audit', exact: true })).toHaveAccessibleDescription(/Audit 1 of Clamp is running/);
  await page.goto(`/projects/${project.id}/audits/new`);
  await expect(page.getByRole('button', { name: 'Start Audit', exact: true })).toBeDisabled();
  await expect(page.getByText('Audit 1 of Clamp is running.')).toBeVisible();
  await page.goto(`/projects/${project.id}/audits/audit-waiting-2`);
  await expect(page.getByRole('button', { name: 'Resume Audit', exact: true })).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Resume Audit', exact: true })).toHaveAccessibleDescription(/Audit 1 of Clamp is running/);
  await page.getByRole('link', { name: 'Open Audit 1', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
});

test('a running row on the project page offers Stop, and Stop stops it', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(runningDetail());
  await fake.install();
  await page.goto(`/projects/${project.id}`);
  const row = page.getByRole('listitem').filter({ hasText: `Audit 1 · ${head.slice(0, 7)}` });
  await row.getByRole('button', { name: 'Stop', exact: true }).click();
  await expect(row.getByText('Stopped', { exact: true })).toBeVisible();
});

test('while Duke prepares a run, the page says which step it is on and offers neither Stop nor Resume', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'interrupted', preparing: 'Starting the runner', meter: { spentDollars: 0, elapsedSeconds: 0, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('Getting This Mac Ready: Starting the runner.', { exact: true })).toBeVisible();
  await expect(page.getByText('Getting Ready', { exact: true })).toBeVisible();
  await expect(page.getByRole('list', { name: 'Audit stages' }).locator('[aria-current="step"]')).toHaveText(/Draft Specification/);
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Resume Audit', exact: true })).toHaveCount(0);
});

test('Resume prepares the Mac first: the page names the step until the preparation ends, then the audit runs', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'interrupted', meter: { spentDollars: 0, elapsedSeconds: 0, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }));
  fake.holdPreparation = true;
  await fake.install();
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Resume Audit', exact: true }).click();
  await expect(page.getByText('Getting This Mac Ready: Starting the runner.', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toHaveCount(0);
  fake.releasePreparation();
  // The fake has no revision stream, so the page is reloaded to read the run that started.
  await page.reload();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
});

test('Home shows a running audit with its stage and the sentence on what it is doing', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(runningDetail());
  await fake.install();
  await page.goto('/');
  const running = page.getByRole('region', { name: 'Running Now', exact: true });
  await expect(running.getByText('A discriminator is checking the obligations.', { exact: true })).toBeVisible();
  await expect(running.locator('.stepper-compact [aria-current="step"]')).toHaveText(/Verify/);
});
