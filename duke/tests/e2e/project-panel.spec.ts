import { expect, test } from '@playwright/test';
import { auditId, casView, detail, FakeAudits } from '../fixtures/audit';
import { emptySnapshot, mock, project, snapshot } from '../fixtures/ui';

// Add Repository registers the path, then the app opens the new project's page.
test('Add Repository opens the new project page with its Details and an empty Audits section', async ({ page }) => {
  const bodies: unknown[] = [];
  let current: unknown = emptySnapshot;
  await mock(page, () => current);
  await page.route('**/api/v1/projects', async route => {
    bodies.push(route.request().postDataJSON());
    current = snapshot;
    return route.fulfill({ status: 201, json: project });
  });
  await page.goto('/');
  await page.getByRole('button', { name: 'Add Repository', exact: true }).first().click();
  const dialog = page.getByRole('dialog', { name: 'Add a Repository' });
  await dialog.getByLabel('Repository path').fill('/tmp/clamp');
  await dialog.getByRole('button', { name: 'Add Repository', exact: true }).click();
  await expect(page).toHaveURL(/\/projects\/p1$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Clamp', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Audits', exact: true })).toBeVisible();
  await expect(page.getByText('No Audits Yet', { exact: true })).toBeVisible();
  await page.getByText('Details', { exact: true }).click();
  await expect(page.getByText('/tmp/clamp')).toBeVisible();
  expect(bodies).toEqual([{ path: '/tmp/clamp' }]);
});

test('a registered project page shows its Audits section', async ({ page }) => {
  await mock(page, snapshot);
  await page.goto('/projects/p1');
  await expect(page.getByRole('heading', { name: 'Audits', exact: true })).toBeVisible();
  await expect(page.getByText('No Audits Yet', { exact: true })).toBeVisible();
});

test('a project is renamed from its Details', async ({ page }) => {
  const bodies: unknown[] = [];
  let current: unknown = snapshot;
  await mock(page, () => current);
  await page.route('**/api/v1/projects/p1', route => {
    if (route.request().method() !== 'PATCH') return route.fallback();
    bodies.push(route.request().postDataJSON());
    const renamed = { ...project, name: 'Clamp Core' };
    current = { ...snapshot, projects: [renamed] };
    return route.fulfill({ json: renamed });
  });
  await page.goto('/projects/p1');
  await page.getByText('Details', { exact: true }).click();
  await page.getByRole('button', { name: 'Rename', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Rename Project', exact: true });
  await dialog.getByLabel('Project Name', { exact: true }).fill('Clamp Core');
  await dialog.getByRole('button', { name: 'Save Name', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Clamp Core', exact: true })).toBeVisible();
  expect(bodies).toEqual([{ name: 'Clamp Core' }]);
});

test('a held audit is deleted from the project page after confirmation', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'Dollar budget reached: $5.00 of $5.00 spent', holdAction: 'raise_budget', spentDollars: 5, meter: { spentDollars: 5, elapsedSeconds: 12, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }), casView());
  await fake.install();
  await page.goto('/projects/p1');
  const row = page.getByRole('listitem').filter({ hasText: 'Audit 1 · bbbbbbb' });
  await expect(row.getByText('Held', { exact: true })).toBeVisible();
  await row.getByRole('button', { name: 'Delete', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Delete Audit?', exact: true });
  await expect(dialog.getByText('This erases Audit 1 from disk for good. It cannot be recovered.')).toBeVisible();
  await dialog.getByRole('button', { name: 'Delete Audit', exact: true }).click();
  await expect(page.getByText('No Audits Yet', { exact: true })).toBeVisible();
  // The Delete button the dialog opened from is gone, so focus lands on the Audits heading.
  await expect(page.getByRole('heading', { name: 'Audits', exact: true })).toBeFocused();
  expect(fake.requests.filter(request => request.method === 'DELETE').map(request => request.path)).toEqual([`/audits/${auditId}`]);
});

test('a delete Hypertrial refuses shows its message in the dialog, and the audit stays listed', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'Cancelled by the user', holdAction: 'resume', stoppedByUser: true, meter: { spentDollars: 0, elapsedSeconds: 3, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }), casView());
  await fake.install();
  await page.route(`**/api/v1/audits/${auditId}`, route => (route.request().method() === 'DELETE'
    ? route.fulfill({ status: 409, json: { error: 'Audit 1 is the basis of Audit 2, so it cannot be deleted.' } })
    : route.fallback()));
  await page.goto('/projects/p1');
  await page.getByRole('listitem').filter({ hasText: 'Audit 1 · bbbbbbb' }).getByRole('button', { name: 'Delete', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Delete Audit?', exact: true });
  await dialog.getByRole('button', { name: 'Delete Audit', exact: true }).click();
  await expect(dialog.getByRole('alert')).toHaveText('Audit 1 is the basis of Audit 2, so it cannot be deleted.');
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(page.getByRole('listitem').filter({ hasText: 'Audit 1 · bbbbbbb' })).toHaveCount(1);
});

test('the project lists audits newest first by number, whatever order Duke serves them in', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ id: 'audit-e2e-1', revision: 'a'.repeat(40), status: 'published', counts: { bugs: 0, established: 3, modelResults: 1, gaps: 0 } }));
  fake.seed(detail({ id: 'audit-e2e-2', revision: 'b'.repeat(40), status: 'awaiting_review' }));
  fake.seed(detail({ id: 'audit-e2e-3', revision: 'c'.repeat(40), status: 'verifying' }));
  await fake.install();
  await page.goto('/projects/p1');
  await expect(page.locator('.audit-row h3')).toHaveText([/^Audit 3 · ccccccc/, /^Audit 2 · bbbbbbb/, /^Audit 1 · aaaaaaa/]);
});

test('a keyboard reaches the row actions, and Enter on the row link opens the audit', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'Cancelled by the user', holdAction: 'resume', stoppedByUser: true, meter: { spentDollars: 0, elapsedSeconds: 3, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }), casView());
  await fake.install();
  await page.goto('/projects/p1');
  const link = page.getByRole('link', { name: /^Audit 1 · bbbbbbb/ });
  await link.focus();
  await page.keyboard.press('Tab');
  await expect(page.getByRole('button', { name: 'Resume', exact: true })).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(page.getByRole('button', { name: 'Delete', exact: true })).toBeFocused();
  await link.focus();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
});


test('the whole audit row opens the audit, and a stopped audit resumes from its row', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'held', holdReason: 'Cancelled by the user', holdAction: 'resume', stoppedByUser: true, meter: { spentDollars: 0, elapsedSeconds: 3, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: 'drafting_cas', running: null, inventory: null } }), casView());
  await fake.install();
  await page.goto('/projects/p1');
  const row = page.getByRole('listitem').filter({ hasText: 'Audit 1 · bbbbbbb' });
  await expect(row.getByText('Stopped', { exact: true })).toBeVisible();
  // A click on the row's padding is a click on its audit link.
  await row.click({ position: { x: 6, y: 6 } });
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText('The audit stopped before it finished. Resume it to continue.', { exact: true })).toBeVisible();
  await page.goto('/projects/p1');
  await page.getByRole('listitem').filter({ hasText: 'Audit 1 · bbbbbbb' }).getByRole('button', { name: 'Resume', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText('Agents are drafting the specification.', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Stop Audit', exact: true })).toBeVisible();
  expect(fake.requests.filter(request => request.method === 'POST' && request.path === `/audits/${auditId}/run`)).toHaveLength(1);
});
