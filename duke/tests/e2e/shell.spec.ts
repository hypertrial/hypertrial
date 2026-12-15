import { expect, test } from '@playwright/test';
import { auditId, detail, FakeAudits } from '../fixtures/audit';
import { mock, snapshot } from '../fixtures/ui';

// A running audit is one the sidebar lists under its project, and Home lists under Running Now.
test('a running audit is reachable from Home and from the sidebar', async ({ page }) => {
  const fake = new FakeAudits(page);
  fake.seed(detail({ status: 'verifying', spentDollars: 1.5, meter: { spentDollars: 1.5, elapsedSeconds: 60, rounds: { cas: 1, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: null, running: { pid: 4242, since: '2026-12-11T12:00:01+00:00' }, inventory: null } }));
  await fake.install();
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Running Now', exact: true })).toBeVisible();
  await expect(page.getByText('$1.50 spent', { exact: true })).toBeVisible();
  await page.getByRole('link', { name: 'Open: Clamp · Audit 1 · bbbbbbb', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText('Agents are checking the implementation against the obligations.', { exact: true })).toBeVisible();
  // Leave the audit by Home, then come back to it from the sidebar.
  await page.getByRole('link', { name: 'Home', exact: true }).click();
  await expect(page).toHaveURL(/\/$/);
  await page.getByRole('link', { name: 'Audit 1 · Verifying', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/p1/audits/${auditId}$`));
  await expect(page.getByText('Agents are checking the implementation against the obligations.', { exact: true })).toBeVisible();
});

// Below 900px the sidebar is a top bar. Its menu opens the navigation, and choosing a page closes it again.
test('at 800px the navigation collapses to a menu, and the menu opens it', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 800 });
  await mock(page, snapshot);
  await page.goto('/');
  const menu = page.getByRole('button', { name: 'Menu', exact: true });
  await expect(menu).toBeVisible();
  await expect(menu).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByRole('link', { name: 'Home', exact: true })).toBeHidden();
  await menu.click();
  await expect(menu).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByRole('link', { name: 'Home', exact: true })).toBeVisible();
  await page.getByRole('link', { name: 'Clamp', exact: true }).click();
  await expect(page).toHaveURL(/\/projects\/p1$/);
  await expect(page.getByRole('link', { name: 'Home', exact: true })).toBeHidden();
});

// Choosing the page that is already open still closes the menu.
test('at 800px the menu closes when the link to the open page is chosen', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 800 });
  await mock(page, snapshot);
  await page.goto('/');
  const menu = page.getByRole('button', { name: 'Menu', exact: true });
  await menu.click();
  await page.getByRole('link', { name: 'Home', exact: true }).click();
  await expect(menu).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByRole('link', { name: 'Home', exact: true })).toBeHidden();
});

test('Classic mobile backdrop closes the menu and restores the page', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mock(page, snapshot);
  await page.goto('/');
  const menu = page.getByRole('button', { name: 'Menu', exact: true });
  await menu.click();
  await expect(page.getByRole('link', { name: 'Home', exact: true })).toBeFocused();
  await page.mouse.click(180, 810);
  await expect(menu).toHaveAttribute('aria-expanded', 'false');
  await expect(menu).toBeFocused();
  await expect(page.getByRole('main')).toBeVisible();
  await menu.click();
  await page.keyboard.press('Escape');
  await expect(menu).toBeFocused();
  await expect(page.getByRole('main')).toBeVisible();
});
