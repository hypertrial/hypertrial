import { expect, test } from '@playwright/test';
import { emptySnapshot, mock, project, snapshot } from '../fixtures/ui';

// Add Repository registers the path, then the app opens the new project's page.
test('Add Repository opens the new project page with its Details and the Audit placeholder', async ({ page }) => {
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
  await expect(page.getByRole('heading', { name: 'Audit', exact: true })).toBeVisible();
  await expect(page.getByText('Audits arrive in the next version.')).toBeVisible();
  await page.getByText('Details', { exact: true }).click();
  await expect(page.getByText('/tmp/clamp')).toBeVisible();
  expect(bodies).toEqual([{ path: '/tmp/clamp' }]);
});

test('a project page shows the same placeholder for a registered project', async ({ page }) => {
  await mock(page, snapshot);
  await page.goto('/projects/p1');
  await expect(page.getByRole('heading', { name: 'Audit', exact: true })).toBeVisible();
  await expect(page.getByText('Audits arrive in the next version.')).toBeVisible();
});
