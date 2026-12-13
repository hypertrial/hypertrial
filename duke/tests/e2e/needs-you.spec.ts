import { expect, test, type Page } from '@playwright/test';
import { emptySnapshot, mock, snapshot } from '../fixtures/ui';

// Home reads GET /needs. Each test replaces the shared empty reply with its own list.
async function needs(page: Page, reply: { json: unknown }) {
  await page.route('**/api/v1/needs', route => route.fulfill(reply));
}

test('with no repositories, Home says nothing needs you and offers Add Repository', async ({ page }) => {
  await mock(page, emptySnapshot);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Nothing Needs You', exact: true })).toBeVisible();
  await expect(page.getByText('No Projects Yet', { exact: true })).toBeVisible();
  await expect(page.locator('.quiet-state').getByRole('button', { name: 'Add Repository', exact: true })).toBeVisible();
  await expect(page.locator('.count')).toHaveCount(0);
});

test('a setup need is listed, and its action opens Settings', async ({ page }) => {
  await mock(page, emptySnapshot);
  await needs(page, { json: { items: [{ id: 'setup:mac', kind: 'setup', title: 'This Mac Is Not Ready', detail: 'Claude API Key is not ready.', action: 'Open Settings', href: '/settings' }], dismissed: [] } });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '1 Thing Needs You', exact: true })).toBeVisible();
  await expect(page.locator('.count')).toHaveText('1');
  const row = page.locator('.work-row');
  await expect(row.locator('strong')).toHaveText('This Mac Is Not Ready');
  await expect(row.locator('small').first()).toHaveText('Claude API Key is not ready.');
  // A setup need is not dismissable: it is fixed by Hypertrial, not by a person.
  await expect(row.getByRole('button', { name: /^Dismiss/ })).toHaveCount(0);
  await row.getByRole('link', { name: 'Open Settings: This Mac Is Not Ready', exact: true }).click();
  await expect(page).toHaveURL(/\/settings$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Settings', exact: true })).toBeVisible();
});

test('a need is dismissed, found under Show Dismissed, and restored', async ({ page }) => {
  const title = 'Clamp · Audit 1 · bbbbbbb';
  const item = { id: 'approve-cas:audit-e2e-1', kind: 'approve-cas', title, detail: 'The specification is ready for your approval.', action: 'Review Specification', href: '/projects/p1/audits/audit-e2e-1' };
  let items: unknown[] = [item];
  let dismissed: unknown[] = [];
  const calls: string[] = [];
  await mock(page, snapshot);
  await page.route('**/api/v1/needs', route => route.fulfill({ json: { items, dismissed } }));
  // The dismissal route names the need in its path, encoded; the fake moves the need between the two lists.
  await page.route('**/api/v1/needs/**', route => {
    const method = route.request().method();
    const id = decodeURIComponent(new URL(route.request().url()).pathname.split('/').at(-2)!);
    calls.push(`${method} ${id}`);
    if (method === 'POST') { dismissed = [...dismissed, ...items.filter(need => (need as { id: string }).id === id)]; items = items.filter(need => (need as { id: string }).id !== id); }
    else { items = [...items, ...dismissed.filter(need => (need as { id: string }).id === id)]; dismissed = dismissed.filter(need => (need as { id: string }).id !== id); }
    return route.fulfill({ status: 204 });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '1 Thing Needs You', exact: true })).toBeVisible();
  await page.getByRole('button', { name: `Dismiss: ${title}`, exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Nothing Needs You', exact: true })).toBeVisible();
  await expect(page.locator('.work-row')).toHaveCount(0);
  await page.getByRole('button', { name: 'Show Dismissed (1)', exact: true }).click();
  await page.getByRole('button', { name: `Restore: ${title}`, exact: true }).click();
  await expect(page.getByRole('heading', { name: '1 Thing Needs You', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: /Show Dismissed/ })).toHaveCount(0);
  expect(calls).toEqual(['POST approve-cas:audit-e2e-1', 'DELETE approve-cas:audit-e2e-1']);
});
