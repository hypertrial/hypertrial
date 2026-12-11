import { expect, test, type Page } from '@playwright/test';
import { emptySnapshot, mock } from '../fixtures/ui';

// The inbox reads GET /needs. Each test replaces the shared empty reply with its own list.
async function needs(page: Page, reply: { json: unknown }) {
  await page.route('**/api/v1/needs', route => route.fulfill(reply));
}

test('with no repositories, the empty inbox offers Add Repository', async ({ page }) => {
  await mock(page, emptySnapshot);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Nothing Needs You', exact: true })).toBeVisible();
  await expect(page.getByText('No Projects Yet', { exact: true })).toBeVisible();
  await expect(page.locator('.quiet-state').getByRole('button', { name: 'Add Repository', exact: true })).toBeVisible();
  await expect(page.locator('.count')).toHaveCount(0);
});

test('a setup need is listed, and its action opens Settings', async ({ page }) => {
  await mock(page, emptySnapshot);
  await needs(page, { json: { items: [{ id: 'setup:runner', kind: 'setup', title: 'Runner', detail: 'The runner is stopped.', action: 'Open Settings', href: '/settings' }] } });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '1 Thing Needs You', exact: true })).toBeVisible();
  await expect(page.locator('.count')).toHaveText('1');
  const row = page.locator('.work-row');
  await expect(row.locator('strong')).toHaveText('Runner');
  await expect(row.locator('small').first()).toHaveText('The runner is stopped.');
  await row.getByRole('link', { name: 'Open Settings: Runner', exact: true }).click();
  await expect(page).toHaveURL(/\/settings$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Settings', exact: true })).toBeVisible();
});
