import { expect, test } from '@playwright/test';
import { auditId, casView, detail, FakeAudits, head } from '../fixtures/audit';
import { project } from '../fixtures/ui';

const auditPath = `/projects/${project.id}/audits/${auditId}`;
const digest = (char: string) => char.repeat(64);

test('Start Audit from the project page starts a run, then the specification waits for approval', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.casViews.set(auditId, casView());
  await fake.install();
  await page.goto(`/projects/${project.id}`);
  await expect(page.getByRole('heading', { name: 'Audits', exact: true })).toBeVisible();
  await expect(page.getByText('No Audits Yet', { exact: true })).toBeVisible();
  await page.getByRole('link', { name: 'Start Audit', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Start Audit', exact: true })).toBeVisible();
  await page.getByLabel('Scope Paths').fill('src/');
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText('Agents are drafting the specification.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Cancel Audit', exact: true })).toBeVisible();
  const created = fake.requests.find(request => request.method === 'POST' && request.path === `/projects/${project.id}/audits`);
  expect(created?.body).toEqual({
    revision: head, scope: { paths: ['src'], note: '' }, model: 'claude-haiku-5-5',
    budget: { dollars: 10, wallClockSeconds: 3600, sclRounds: 6, ivlRounds: 6 },
  });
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
  await expect(page.getByText('The specification must be checked again before you can approve it.')).toBeVisible();
  const edit = fake.requests.find(request => request.path === `/audits/${auditId}/cas/edits`);
  expect(edit?.body).toMatchObject({ baseDigest: digest('1'), edits: [{ op: 'update_claim', claim: { id: 'c1', text: 'Queue entries are ordered by arrival time.' } }] });
  await page.getByRole('button', { name: 'Check Specification Again', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Approve Specification', exact: true })).toBeEnabled();
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  const approval = page.getByRole('dialog', { name: 'Approve Specification', exact: true });
  await expect(approval.getByText('You are approving exactly this version.')).toBeVisible();
  await expect(approval.locator('.fingerprint code')).toHaveText(digest('3'));
  await approval.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(page.getByText('Agents are deriving obligations from the approved specification.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Cancel Audit', exact: true })).toBeVisible();
  expect(fake.requests.find(request => request.path === `/audits/${auditId}/decisions`)?.body).toEqual({ kind: 'cas.approval', digest: digest('3') });
  expect(fake.requests.find(request => request.path === '/decisions/commit')?.body).toEqual({ token: 'token-1', requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) });
});

test('a budget hold is raised, saved, and the audit resumes', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({
    status: 'held', holdReason: 'Dollar budget reached: $5.00 of $5.00 spent', spentDollars: 5,
    budget: { dollars: 5, wallClockSeconds: 3600, sclRounds: 3, ivlRounds: 5 },
    meter: { spentDollars: 5, elapsedSeconds: 12.5, rounds: { scl: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null },
  }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('Dollar budget reached: $5.00 of $5.00 spent.')).toBeVisible();
  await page.getByRole('button', { name: 'Raise Budget', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Raise Budget', exact: true });
  await dialog.getByLabel('Dollar Budget').fill('10');
  await dialog.getByRole('button', { name: 'Save and Resume', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Cancel Audit', exact: true })).toBeVisible();
  const put = fake.requests.findIndex(request => request.method === 'PUT' && request.path === `/audits/${auditId}/budget`);
  const run = fake.requests.findIndex(request => request.path === `/audits/${auditId}/run`);
  expect(put).toBeGreaterThanOrEqual(0);
  expect(run).toBeGreaterThan(put);
  expect(fake.requests[put].body).toEqual({ dollars: 10, wallClockSeconds: 3600, sclRounds: 3, ivlRounds: 5 });
});

test('a held intent item is listed at the specification and resolved with an answer', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView({ held: [{ question: 'Is arrival order intended?', affectedClaimIds: ['c1'], resolution: null }] }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByRole('heading', { name: 'Held Items', exact: true })).toBeVisible();
  await expect(page.getByText('Is arrival order intended?')).toBeVisible();
  await page.getByRole('button', { name: 'Resolve Held Item 1', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Resolve Held Item', exact: true });
  await dialog.getByLabel('Resolution').fill('Arrival order is intended.');
  await dialog.getByRole('button', { name: 'Save Resolution', exact: true }).click();
  await expect(page.getByText('Resolved: Arrival order is intended.')).toBeVisible();
  await expect(page.getByText('The specification must be checked again before you can approve it.')).toBeVisible();
  expect(fake.requests.find(request => request.path === `/audits/${auditId}/cas/edits`)?.body).toEqual({
    baseDigest: digest('1'), edits: [{ op: 'resolve_held', index: 0, resolution: 'Arrival order is intended.' }],
  });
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

test('an approval that expired is said so in plain words, and the version is prepared again', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'awaiting_cas_approval' }), casView());
  await fake.install();
  let refused = false;
  await page.route('**/api/v1/decisions/commit', route => {
    if (refused) return route.fallback();
    refused = true;
    return route.fulfill({ status: 400, json: { error: 'The approval expired.' } });
  });
  await page.goto(auditPath);
  await page.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Specification', exact: true });
  await dialog.getByRole('button', { name: 'Approve Specification', exact: true }).click();
  await expect(dialog.getByRole('alert')).toHaveText('This approval expired. Try again to get a new one.');
  await expect(dialog.getByRole('button', { name: 'Approve Specification', exact: true })).toBeVisible();
  expect(fake.requests.filter(request => request.path === `/audits/${auditId}/decisions`)).toHaveLength(2);
});

test('an interrupted audit says so and offers Resume Audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'interrupted' }));
  await fake.install();
  await page.goto(auditPath);
  await expect(page.getByText('The audit was interrupted. Resume it to continue.')).toBeVisible();
  await page.getByRole('button', { name: 'Resume Audit', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Cancel Audit', exact: true })).toBeVisible();
});
