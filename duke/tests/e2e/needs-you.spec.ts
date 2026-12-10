import { expect, test, type Page } from '@playwright/test';
import { mock } from '../fixtures/ui';

// The "Needs You" inbox reads GET /needs. Each test replaces the shared empty reply with its own list.
const approve = { id: 'approve-rules:p1', kind: 'approve-rules', projectId: 'p1', title: 'Approve rules for Clamp', detail: 'The verification rules changed.', action: 'Review Contract', view: 'contract' };
const accept = { id: 'accept-change:t1', kind: 'accept-change', projectId: 'p1', taskId: 't1', title: 'Repair clamp is ready to accept', detail: 'Its evidence is current.', action: 'Review Acceptance', view: 'assurance' };

async function needs(page: Page, reply: { status?: number; json: unknown }) {
  await page.route('**/api/v1/needs', route => route.fulfill(reply));
}

test('the inbox lists items in server order, with their context, and each action opens its project view', async ({ page }) => {
  await mock(page);
  await needs(page, { json: { items: [accept, approve], audit: {} } });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: '2 Things Need You', exact: true })).toBeVisible();
  const rows = page.locator('.work-row');
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0).locator('strong')).toHaveText('Repair clamp is ready to accept');
  await expect(rows.nth(0).locator('small').first()).toHaveText('Clamp · Repair clamp');
  await expect(rows.nth(1).locator('strong')).toHaveText('Approve rules for Clamp');
  await expect(rows.nth(1).locator('small').first()).toHaveText('Clamp');
  await expect(rows.nth(0).getByRole('link', { name: 'Review Acceptance', exact: true })).toHaveAttribute('href', '/projects/p1?view=assurance&task=t1');
  await rows.nth(1).getByRole('link', { name: 'Review Contract', exact: true }).click();
  await expect(page).toHaveURL(/\/projects\/p1\?view=contract$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Contract', exact: true })).toBeVisible();
});

test('an empty inbox says nothing needs the person, and the sidebar shows no count', async ({ page }) => {
  await mock(page);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Nothing Needs You', exact: true })).toBeVisible();
  await expect(page.getByText('Nothing is waiting for you right now.', { exact: true })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Workspace' }).locator('.count')).toHaveCount(0);
});

test('a failed read shows a retry line, and Retry reads the list again', async ({ page }) => {
  await mock(page);
  let reads = 0;
  await page.route('**/api/v1/needs', route => {
    reads++;
    // The query retries once on its own, so the first two reads fail.
    return reads <= 2 ? route.fulfill({ status: 500, json: { error: 'Needs unavailable' } }) : route.fulfill({ json: { items: [approve], audit: {} } });
  });
  await page.goto('/');
  const retryLine = page.getByRole('main').getByRole('status').filter({ hasText: 'Couldn’t load what needs you.' });
  await expect(retryLine).toBeVisible();
  await expect(page.getByText('Nothing is waiting for you right now.', { exact: true })).toHaveCount(0);
  const failedReads = reads;
  await retryLine.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect.poll(() => reads).toBeGreaterThan(failedReads);
  await expect(page.getByRole('heading', { name: '1 Thing Needs You', exact: true })).toBeVisible();
  await expect(retryLine).toHaveCount(0);
});

test('the sidebar counts the items, and each project they concern has a dot', async ({ page }) => {
  await mock(page);
  await needs(page, { json: { items: [accept, approve], audit: {} } });
  await page.goto('/');
  await expect(page.getByRole('navigation', { name: 'Workspace' }).locator('.count')).toHaveText('2');
  await expect(page.locator('.project-link', { hasText: 'Clamp' }).locator('.readiness-dot')).toHaveAttribute('data-status', 'missing');
});

test('the project page names its first item and action, marks the audit step in progress, and lists tasks', async ({ page }) => {
  await mock(page);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/needs', async route => {
    await gate;
    await route.fulfill({ json: { items: [approve, accept], audit: { p1: 'run' } } });
  });
  await page.goto('/projects/p1');
  await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Checking…' })).toBeVisible();
  release();
  await expect(page.getByText('Checking…', { exact: true })).toHaveCount(0);
  await expect(page.locator('.project-status')).toContainText('Approve rules for Clamp');
  await expect(page.locator('.project-status').getByRole('link', { name: 'Review Contract', exact: true })).toHaveAttribute('href', '/projects/p1?view=contract');
  const steps = page.getByRole('navigation', { name: 'Audit steps' });
  await expect(steps.getByRole('link', { name: 'Run Audit', exact: true })).toHaveAttribute('aria-current', 'step');
  await expect(steps.locator('[aria-current="step"]')).toHaveCount(1);
  await expect(page.getByRole('link', { name: 'Repair clamp', exact: true })).toHaveAttribute('href', '/projects/p1?view=operations&task=t1');
});

test('/setup redirects to Settings, where the This Mac section holds the setup', async ({ page }) => {
  await mock(page);
  await page.goto('/setup');
  await expect(page).toHaveURL(/\/settings$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Settings', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'This Mac', exact: true })).toBeVisible();
});
