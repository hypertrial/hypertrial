import { test, expect } from '@playwright/test';
import { detail, mock, snapshot } from '../fixtures/ui';

test('saved settings stay visible after refresh fails and remain out of later patches', async ({ page }) => {
  let settings = { ...snapshot.settings };
  let refreshFailed = false;
  const patches: Record<string, unknown>[] = [];
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'fixture' } });
    if (path.endsWith('/state')) {
      if (refreshFailed) return route.fulfill({ status: 503, json: { error: 'Temporary workspace refresh failure' } });
      return route.fulfill({ json: { ...snapshot, settings } });
    }
    if (path.endsWith('/settings') && route.request().method() === 'PATCH') {
      const values = route.request().postDataJSON();
      patches.push(values);
      settings = { ...settings, ...values };
      refreshFailed = true;
      return route.fulfill({ json: settings });
    }
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/settings');
  await page.getByLabel('Theme').selectOption('light');
  const save = page.getByRole('button', { name: 'Save Settings' });
  await save.click();
  await expect(page.getByText('Workspace data may be stale.')).toBeVisible();
  await expect(page.getByText('Settings saved')).toBeVisible();
  await expect(page.getByLabel('Theme')).toHaveValue('light');
  await page.getByLabel('Theme').selectOption('system');
  await save.click();
  await expect.poll(() => patches).toEqual([{ theme: 'light' }, { theme: 'system' }]);
  await expect(page.getByRole('button', { name: 'Save Settings' })).toBeEnabled();
  settings.theme = 'dark';
  refreshFailed = false;
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(page.getByLabel('Theme')).toHaveValue('dark');
});

for (const cookieEstablished of [false, true]) {
  test(`launch exchange after a lost response (cookie established: ${cookieEstablished})`, async ({ page }) => {
    let authenticated = false;
    const posts: unknown[] = [];
    const hashes: string[] = [];
    await page.route('**/api/v1/**', async route => {
      const path = new URL(route.request().url()).pathname;
      if (path.endsWith('/events')) return route.abort();
      if (path.endsWith('/launch')) {
        hashes.push(await page.evaluate(() => location.hash));
        posts.push(route.request().postDataJSON());
        if (posts.length === 1) {
          authenticated = cookieEstablished;
          return route.abort('failed');
        }
        return route.fulfill({ status: 401, json: { error: 'This sign-in link expired. Click Duke in the Dock again.' } });
      }
      if (path.endsWith('/session')) {
        return authenticated ? route.fulfill({ json: { csrfToken: 'fixture' } }) : route.fulfill({ status: 401, json: { error: 'Click Duke in the Dock to sign in.' } });
      }
      if (path.endsWith('/state')) return route.fulfill({ json: snapshot });
      return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
    });
    await page.goto('/launch#n=temporary-fixture');
    await expect(page.getByRole('heading', { name: 'Can’t Connect to Duke' })).toBeVisible();
    expect(await page.evaluate(() => location.hash)).toBe('');
    expect(await page.evaluate(() => location.pathname)).toBe('/');
    await page.getByRole('button', { name: /retry|try again/i }).click();
    if (cookieEstablished) await expect(page.getByRole('heading', { name: 'Flight Board' })).toBeVisible();
    else await expect(page.getByRole('paragraph').filter({ hasText: 'Click Duke in the Dock to sign in.' })).toBeVisible();
    expect(hashes.every(hash => hash === '')).toBe(true);
    expect(posts).toEqual([{ nonce: 'temporary-fixture' }]);
  });
}

for (const succeeds of [true, false]) test(`a pending message ${succeeds ? 'success' : 'failure'} preserves newer direction`, async ({ page }) => {
  let release!: () => void, received!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const started = new Promise<void>(resolve => { received = resolve; });
  const sent: unknown[] = [];
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'fixture' } });
    if (path.endsWith('/state')) return route.fulfill({ json: snapshot });
    if (path.endsWith('/tasks/t1/message')) { sent.push(route.request().postDataJSON()); received(); await gate; return route.fulfill(succeeds ? { json: { sent: true } } : { status: 503, json: { error: 'Send failed' } }); }
    if (path.endsWith('/tasks/t1')) return route.fulfill({ json: detail });
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  try {
    await page.goto('/tasks/t1');
    await page.getByRole('button', { name: 'Start Follow-Up' }).click();
    const input = page.getByLabel('Direction for the task');
    await input.fill('First direction');
    await page.getByRole('button', { name: 'Send Message' }).click();
    await started; await input.fill('Newer direction');
    const response = page.waitForResponse('**/tasks/t1/message'); release(); await response;
    await expect(page.getByRole('button', { name: 'Send Message' })).toBeEnabled();
    await expect(input).toHaveValue('Newer direction');
    if (!succeeds) await expect(page.getByText('Send failed')).toBeVisible();
    expect(sent).toEqual([{ text: 'First direction' }]);
  } finally { release(); }
});

test('command palette Overview opens the board after visiting a project', async ({ page }) => {
  await mock(page); await page.goto('/projects/p1');
  await expect(page.getByRole('heading', { name: 'Clamp', exact: true })).toBeVisible();
  await page.keyboard.press('Meta+k');
  await page.getByRole('dialog', { name: 'Jump To' }).getByRole('button', { name: 'Overview' }).click();
  await expect(page.getByRole('heading', { name: 'Flight Board' })).toBeVisible();
  await expect(page).toHaveURL(/\/$/);
});
