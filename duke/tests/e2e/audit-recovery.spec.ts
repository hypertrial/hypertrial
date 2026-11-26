import { test, expect } from '@playwright/test';
import { detail, mock, snapshot } from '../fixtures/ui';

for (const revertRunner of [false, true]) test(`a stale settings tab preserves the host runner when its runner was ${revertRunner ? 'reverted' : 'untouched'}`, async ({ context }) => {
  const stale = await context.newPage();
  const other = await context.newPage();
  let settings = { ...snapshot.settings };
  const patches: Record<string, unknown>[] = [];
  const observed: string[] = [];
  for (const page of [stale, other]) {
    await page.route('**/api/v1/**', async route => {
      const path = new URL(route.request().url()).pathname;
      if (path.endsWith('/events')) return route.abort();
      if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'fixture' } });
      if (path.endsWith('/state')) {
        if (page === stale) observed.push(settings.runner);
        return route.fulfill({ json: { ...snapshot, settings } });
      }
      if (path.endsWith('/settings') && route.request().method() === 'PATCH') {
        const values = route.request().postDataJSON();
        patches.push(values);
        settings = { ...settings, ...values };
        return route.fulfill({ json: settings });
      }
      return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
    });
  }
  await stale.clock.install();
  await stale.goto('/settings');
  await stale.getByLabel('Theme').selectOption('light');
  if (revertRunner) {
    await stale.getByLabel('Runner').selectOption('host');
    await stale.getByLabel('Runner').selectOption('docker');
  }
  await other.goto('/settings');
  await other.getByLabel('Runner').selectOption('host');
  const save = other.getByRole('button', { name: 'Save Settings' });
  await expect(save).toBeDisabled();
  await other.getByRole('checkbox').check();
  await save.click();
  await expect.poll(() => settings.runner).toBe('host');
  await stale.clock.runFor(12000);
  await expect.poll(() => observed).toContain('host');
  await stale.getByRole('button', { name: 'Save Settings' }).click();
  await expect.poll(() => patches.length).toBe(2);
  expect(patches[1]).toEqual({ theme: 'light' });
  expect(settings.runner).toBe('host');
});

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
  await page.getByLabel('Runner').selectOption('host');
  await page.getByRole('checkbox').check();
  const save = page.getByRole('button', { name: 'Save Settings' });
  await save.click();
  await expect(page.getByText('Workspace data may be stale.')).toBeVisible();
  await expect(page.getByText('Settings saved')).toBeVisible();
  await expect(page.getByLabel('Runner')).toHaveValue('host');
  await page.getByLabel('Theme').selectOption('light');
  await save.click();
  await expect.poll(() => patches).toEqual([{ runner: 'host' }, { theme: 'light' }]);
  await expect(page.getByRole('button', { name: 'Save Settings' })).toBeEnabled();
  settings.runner = 'docker';
  refreshFailed = false;
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(page.getByLabel('Runner')).toHaveValue('docker');
});

test('a refreshed summary keeps later pages pinned to their original snapshot', async ({ page }) => {
  await page.clock.install();
  let current: 'before' | 'after' = 'before';
  const requested: string[] = [];
  const rows = { before: ['a', 'b', 'c', 'd', 'e', 'f'], after: ['new', 'a', 'b', 'c', 'd', 'e', 'f'] };
  await page.route('**/api/v1/**', async route => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace('/api/v1', '');
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'fixture' } });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, mentatSessionMonitoring: true } });
    if (path === '/mentat-session') return route.fulfill({ json: { status: 'available', snapshotId: current, serverId: 'server', storeId: 'store', sessionId: 'session', observedAt: 1806080400, expiresAt: 2806080430, revision: `${current}-revision`, base: 'base', lifecycle: 'running', controller: 'available', freshness: 'current', counts: { jobs: rows[current].length, findings: 0, evidence: 0 } } });
    if (path === '/mentat-session/jobs') {
      const id = url.searchParams.get('snapshot') as 'before' | 'after';
      const offset = Number(url.searchParams.get('offset'));
      requested.push(`${id}:${offset}`);
      if (id === 'before' && offset === 4 && current === 'after') return route.fulfill({ status: 409, json: { error: 'Mentat snapshot expired or changed. Refresh the session.' } });
      const data = rows[id];
      return route.fulfill({ json: { snapshotId: id, resource: 'jobs', offset, total: data.length, nextOffset: offset + 2 < data.length ? offset + 2 : null, items: data.slice(offset, offset + 2).map(item => ({ id: `job ${item}`, unavailableFields: [] })) } });
    }
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/mentat-session');
  await expect(page.getByText('job a', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(page.getByText('job c', { exact: true })).toBeVisible();
  current = 'after';
  await page.clock.runFor(5500);
  await expect(page.getByRole('button', { name: 'Jobs 6' })).toBeVisible();
  await expect(page.getByLabel('Session summary')).toContainText('before-revision');
  await expect(page.getByText('job c', { exact: true })).toBeVisible();
  expect(requested).toContain('before:2');
  expect(requested).not.toContain('after:2');
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(page.getByText('job new', { exact: true })).toBeVisible();
  await expect(page.getByLabel('Session summary')).toContainText('after-revision');
  await expect(page.getByRole('button', { name: 'Jobs 7' })).toBeVisible();
  expect(requested).toContain('before:4');
  expect(requested).toContain('after:0');
  expect(requested).not.toContain('after:4');
  await expect(page.getByRole('button', { name: 'Previous' })).toBeDisabled();
});

test('an expired snapshot resets pagination and loads the latest first page', async ({ page }) => {
  let latest = false;
  const requested: string[] = [];
  await page.route('**/api/v1/**', async route => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace('/api/v1', '');
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'fixture' } });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, mentatSessionMonitoring: true } });
    if (path === '/mentat-session') return route.fulfill({ json: { status: 'available', snapshotId: latest ? 'new' : 'old', serverId: 'server', storeId: 'store', sessionId: 'session', observedAt: 1806080400, expiresAt: 2806080430, revision: 'revision', base: 'base', lifecycle: 'running', controller: 'available', freshness: 'current', counts: { jobs: 3, findings: 0, evidence: 0 } } });
    if (path === '/mentat-session/jobs') {
      const id = url.searchParams.get('snapshot');
      const offset = Number(url.searchParams.get('offset'));
      requested.push(`${id}:${offset}`);
      if (id === 'old' && offset === 2) {
        latest = true;
        return route.fulfill({ status: 409, json: { error: 'Mentat snapshot expired or changed. Refresh the session.' } });
      }
      return route.fulfill({ json: { snapshotId: id, resource: 'jobs', offset, total: 3, nextOffset: offset === 0 ? 2 : null, items: [{ id: id === 'new' ? 'latest job' : 'old job', unavailableFields: [] }] } });
    }
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/mentat-session');
  await expect(page.getByText('old job')).toBeVisible();
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(page.getByText('latest job')).toBeVisible();
  expect(requested).toContain('old:2');
  expect(requested).toContain('new:0');
  expect(requested).not.toContain('new:2');
  await expect(page.getByRole('button', { name: 'Previous' })).toBeDisabled();
});

for (const cookieEstablished of [false, true]) {
  test(`launch exchange retries after a lost response (cookie established: ${cookieEstablished})`, async ({ page }) => {
    let authenticated = false;
    const posts: unknown[] = [];
    const hashes: string[] = [];
    await page.route('**/api/v1/**', async route => {
      const path = new URL(route.request().url()).pathname;
      if (path.endsWith('/events')) return route.abort();
      if (path.endsWith('/session')) {
        if (route.request().method() === 'POST') {
          hashes.push(await page.evaluate(() => location.hash));
          posts.push(route.request().postDataJSON());
          if (posts.length === 1) {
            authenticated = cookieEstablished;
            return route.abort('failed');
          }
          if (authenticated) return route.fulfill({ status: 401, json: { error: 'Launch link expired or consumed.' } });
          authenticated = true;
          return route.fulfill({ json: { csrfToken: 'fixture' } });
        }
        return authenticated ? route.fulfill({ json: { csrfToken: 'fixture' } }) : route.fulfill({ status: 401, json: { error: 'Open the local launch link to connect.' } });
      }
      if (path.endsWith('/state')) return route.fulfill({ json: snapshot });
      return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
    });
    await page.goto('/?view=all#token=temporary-fixture');
    await expect(page.getByRole('heading', { name: 'Can’t Connect to Cockpit' })).toBeVisible();
    expect(await page.evaluate(() => location.hash)).toBe('');
    expect(await page.evaluate(() => location.search)).toBe('?view=all');
    await page.getByRole('button', { name: /retry|try again/i }).click();
    await expect(page.getByRole('heading', { name: 'Flight Board' })).toBeVisible();
    expect(hashes.every(hash => hash === '')).toBe(true);
    expect(posts[0]).toEqual({ token: 'temporary-fixture' });
    expect(posts).toHaveLength(cookieEstablished ? 1 : 2);
    if (!cookieEstablished) expect(posts[1]).toEqual(posts[0]);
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

test('returning to the first page adopts the latest session and activity', async ({ page }) => {
  await page.clock.install(); let current = 'old'; let summaries = 0;
  await page.route('**/api/v1/**', async route => {
    const url = new URL(route.request().url()), path = url.pathname.replace('/api/v1', '');
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'fixture' } });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, mentatSessionMonitoring: true } });
    if (path === '/mentat-session') { summaries++; return route.fulfill({ json: { status: 'available', snapshotId: current, serverId: 'server', storeId: 'store', sessionId: 'session', observedAt: 1806080400, expiresAt: 2806080430, revision: `${current}-revision`, base: 'base', lifecycle: 'running', controller: 'available', freshness: 'current', counts: { jobs: current === 'old' ? 3 : 4, findings: 0, evidence: 0 } } }); }
    if (path === '/mentat-session/jobs') { const id = url.searchParams.get('snapshot'), offset = Number(url.searchParams.get('offset')); return route.fulfill({ json: { snapshotId: id, resource: 'jobs', offset, total: id === 'old' ? 3 : 4, nextOffset: offset === 0 ? 2 : null, items: [{ id: `${id}-job-${offset}`, unavailableFields: [] }] } }); }
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/mentat-session'); await expect(page.getByText('old-job-0')).toBeVisible();
  await page.getByRole('button', { name: 'Next', exact: true }).click(); await expect(page.getByText('old-job-2')).toBeVisible();
  current = 'new'; await page.clock.runFor(5500); await expect.poll(() => summaries).toBeGreaterThan(1);
  await expect(page.getByLabel('Session summary')).toContainText('old-revision'); await expect(page.getByRole('button', { name: 'Jobs 3' })).toBeVisible();
  await page.getByRole('button', { name: 'Previous' }).click();
  await expect(page.getByText('new-job-0')).toBeVisible(); await expect(page.getByLabel('Session summary')).toContainText('new-revision'); await expect(page.getByRole('button', { name: 'Jobs 4' })).toBeVisible();
});
