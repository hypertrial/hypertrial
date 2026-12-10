import { expect, test, type Locator, type Page } from '@playwright/test';
import { snapshot } from '../fixtures/ui';

const operation = '11111111-1111-4111-8111-111111111111';
const digest = 'a'.repeat(64);
const project = snapshot.projects[0];
const pinned = { mentat: { version: '0.1.3.dev0', packageDigest: digest, codex: '0.174.0' }, claude: { installed: true, signedIn: true, model: 'claude-haiku-5-5', detail: 'Signed in with your Anthropic account.' }, codex: { required: '0.174.0', found: 'codex-cli 0.174.0', login: 'chatgpt', ready: true, detail: 'Native sandbox and no-inference thread initialization passed.', next: 'none' }, apiKey: { set: false, last4: null }, notionToken: { set: false, last4: null }, queue: { length: 0 } };
const runnerStatus = (state: string, detail: string, next: string) => ({ state, mounts: 'unshared', resources: { cpu: 4, memory: 8, disk: 60 }, versions: { colima: '0.10.3', docker: '29.5.2', buildx: '0.36.1' }, detail, next });
const runners = {
  missing: runnerStatus('missing', 'The runner VM does not exist.', 'start_runner'),
  stopped: runnerStatus('stopped', 'The runner VM is stopped.', 'start_runner'),
  running: runnerStatus('running', 'Runner is running.', 'build_image'),
  drift: runnerStatus('drift', 'The runner configuration differs from the pinned runner.', 'recreate_runner'),
  error: runnerStatus('error', 'Colima could not report the runner status.', 'recreate_runner'),
  errorStart: runnerStatus('error', 'Host mounts could not be verified.', 'start_runner'),
};
const completedImage = { operationId: operation, kind: 'runner.image.build', status: 'completed', result: { imageId: 'sha256:' + 'b'.repeat(64), dockerfileSha256: 'c'.repeat(64), revision: project.baseRevision, logTail: 'Step 3/3 : RUN verify\nSuccessfully built' } };
const failedImage = { operationId: operation, kind: 'runner.image.build', status: 'failed', error: 'Docker build failed with exit status 1.' };
const runningRunner = { operationId: operation, kind: 'runner.start', status: 'running' };

type Live = { runner: keyof typeof runners; receipt?: Record<string, unknown>; inProgress?: { runner?: string; image?: { operationId: string; repo: string } }; codex?: Record<string, unknown>; claude?: Record<string, unknown>; readiness?: unknown[]; theme?: string; bodies: { path: string; body: unknown }[] };

// The mock is live: a test changes its fields, then notifies the page as the SSE revision stream would.
async function mockSetup(page: Page, initial: Omit<Partial<Live>, 'bodies'> & { runner: Live['runner'] }) {
  const live: Live = { bodies: [], ...initial };
  await page.addInitScript(() => {
    class FakeEvents {
      onopen: (() => void) | null = null; onmessage: (() => void) | null = null; onerror: (() => void) | null = null;
      constructor() { (window as any).__fixtureEvents = this; queueMicrotask(() => this.onopen?.()); }
      addEventListener() {}
      close() {}
    }
    (window as any).EventSource = FakeEvents;
  });
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, readiness: live.readiness ?? [], settings: { ...snapshot.settings, theme: live.theme ?? 'light' } } });
    if (path.endsWith('/system')) return route.fulfill({ json: { ...pinned, codex: { ...pinned.codex, ...live.codex }, claude: { ...pinned.claude, ...live.claude }, runner: runners[live.runner], ...(live.inProgress ? { operations: live.inProgress } : {}) } });
    // The browser sign-in is counted as done, so the next status read shows the Claude row signed in.
    if (path.endsWith('/settings/claude-sign-in')) {
      live.bodies.push({ path, body: null }); live.claude = { ...live.claude, signedIn: true };
      return route.fulfill({ status: 202, json: { started: true } });
    }
    if (path.endsWith('/settings/claude-check')) {
      live.bodies.push({ path, body: null });
      return route.fulfill({ status: 202, json: { started: true } });
    }
    if (path.endsWith('/runner/stop')) {
      live.bodies.push({ path, body: null }); live.runner = 'stopped';
      return route.fulfill({ json: runners.stopped });
    }
    if (path.endsWith('/runner/start') || path.endsWith('/image')) {
      live.bodies.push({ path, body: request.postDataJSON() });
      return route.fulfill({ status: 202, json: { operationId: operation } });
    }
    if (path.endsWith('/operations/' + operation)) return route.fulfill({ json: live.receipt ?? completedImage });
    return route.fulfill({ status: 400, json: { error: 'Simulated request failure' } });
  });
  return live;
}
const notify = (page: Page) => page.evaluate(() => (window as any).__fixtureEvents.onmessage());
// Tabs until the target has focus, so keyboard tests never click.
async function tabTo(page: Page, target: Locator) {
  for (let presses = 0; presses < 50; presses++) {
    if (await target.evaluate(element => element === document.activeElement)) return;
    await page.keyboard.press('Tab');
  }
  await expect(target).toBeFocused();
}

test('a missing runner names its start action', async ({ page }) => {
  await mockSetup(page, { runner: 'missing' });
  await page.goto('/setup');
  await expect(page.getByRole('heading', { name: 'Setup', exact: true })).toBeVisible();
  await expect(page.getByText('Start the runner before verifying candidates.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Start Runner', exact: true })).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Stop Runner', exact: true })).toHaveCount(0);
});

test('a stopped runner starts without recreating it', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'stopped' });
  await page.goto('/setup');
  await page.getByRole('button', { name: 'Start Runner', exact: true }).click();
  await expect.poll(() => live.bodies).toEqual([{ path: '/api/v1/runner/start', body: { recreate: false } }]);
});

test('a running runner stops, and recreate waits for confirmation', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'running' });
  await page.goto('/setup');
  await expect(page.getByText('Build each project image below to check its committed .mentat/Dockerfile.')).toBeVisible();
  await page.getByRole('button', { name: 'Recreate Runner', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Recreate Runner?' });
  await expect(dialog).toContainText('Deletes the runner VM and all its images.');
  await expect(dialog.getByRole('button', { name: 'Cancel', exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  expect(live.bodies).toEqual([]);
  await page.getByRole('button', { name: 'Stop Runner', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Start Runner', exact: true })).toBeVisible();
  expect(live.bodies.map(item => item.path)).toEqual(['/api/v1/runner/stop']);
});

test('a drifted runner recreates after confirmation', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'drift' });
  await page.goto('/setup');
  await expect(page.getByText('The runner configuration differs from the pinned runner.')).toBeVisible();
  await expect(page.getByText('Recreate the runner, then select Check Again.')).toBeVisible();
  await page.getByRole('button', { name: 'Recreate Runner', exact: true }).click();
  await page.getByRole('dialog', { name: 'Recreate Runner?' }).getByRole('button', { name: 'Recreate Runner', exact: true }).click();
  await expect.poll(() => live.bodies).toEqual([{ path: '/api/v1/runner/start', body: { recreate: true } }]);
});

test('an errored runner shows its detail and offers recreate', async ({ page }) => {
  await mockSetup(page, { runner: 'error' });
  await page.goto('/setup');
  await expect(page.getByText('Colima could not report the runner status.')).toBeVisible();
  await expect(page.getByText('Recreate the runner, then select Check Again.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Recreate Runner', exact: true })).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Recreate Runner', exact: true })).toHaveClass(/primary/);
});

test('an errored runner with a start action starts without a destructive primary action', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'errorStart' });
  await page.goto('/setup');
  await expect(page.getByText('Host mounts could not be verified.')).toBeVisible();
  await expect(page.getByText('Start the runner before verifying candidates.')).toBeVisible();
  const start = page.getByRole('button', { name: 'Start Runner', exact: true });
  await expect(start).toBeEnabled();
  await expect(start).toHaveClass(/primary/);
  await expect(page.getByRole('button', { name: 'Recreate Runner', exact: true })).not.toHaveClass(/primary/);
  await start.click();
  await expect.poll(() => live.bodies).toEqual([{ path: '/api/v1/runner/start', body: { recreate: false } }]);
});

test('the runner primary action and recreate confirmation work from the keyboard', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'drift' });
  await page.goto('/setup');
  const recreate = page.getByRole('button', { name: 'Recreate Runner', exact: true });
  await tabTo(page, recreate);
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Recreate Runner?' });
  await expect(dialog.getByRole('button', { name: 'Cancel', exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(recreate).toBeFocused();
  expect(live.bodies).toEqual([]);
  await page.keyboard.press('Space');
  await expect(dialog).toBeVisible();
  await tabTo(page, dialog.getByRole('button', { name: 'Recreate Runner', exact: true }));
  await page.keyboard.press('Enter');
  await expect.poll(() => live.bodies).toEqual([{ path: '/api/v1/runner/start', body: { recreate: true } }]);
});

test('Setup offers Check Again when the Claude readiness check could not run, and sends one more check', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'running', readiness: [
    { id: 'claude-sandbox', label: 'Claude Bounded Execution', status: 'error', detail: 'Claude readiness check could not run; use Check Again in Setup' },
  ] });
  await page.goto('/setup');
  const section = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Claude', exact: true }) });
  await section.getByRole('button', { name: 'Check Again', exact: true }).click();
  await expect.poll(() => live.bodies).toEqual([{ path: '/api/v1/settings/claude-check', body: null }]);
});

test('setup shows the New Task sandbox result for Claude beside Codex', async ({ page }) => {
  await mockSetup(page, { runner: 'running', readiness: [
    { id: 'sandbox', label: 'Bounded Execution', status: 'ready', detail: 'Codex sandbox passed.' },
    { id: 'claude-sandbox', label: 'Claude Bounded Execution', status: 'error', detail: 'Native sandbox probe failed: secret unreadable.' },
  ] });
  await page.goto('/setup');
  await expect(page.locator('.settings-section', { has: page.locator('#setup-codex') }).getByText('Codex sandbox passed.')).toBeVisible();
  await expect(page.locator('.settings-section', { has: page.locator('#setup-claude') }).getByText('Native sandbox probe failed: secret unreadable.')).toBeVisible();
});

test('a Codex version mismatch names the pinned version and the next action', async ({ page }) => {
  await mockSetup(page, { runner: 'running', codex: { found: 'codex-cli 0.173.0', ready: false, detail: 'Unsupported Codex version; expected 0.174.0.' } });
  await page.goto('/setup');
  await expect(page.getByText('Unsupported Codex version; expected 0.174.0.')).toBeVisible();
  await expect(page.getByText('Resolve the detail above, then select Check Again.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Check Again', exact: true })).toBeEnabled();
});

test('Setup shows Claude not signed in, and Sign In to Claude starts the sign-in and then shows it signed in', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'running', claude: { signedIn: false, detail: 'Not signed in. Sign in to Claude to use it for audits.' } });
  await page.goto('/setup');
  const section = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Claude', exact: true }) });
  await expect(section.getByText('Not Signed In', { exact: true })).toBeVisible();
  await expect(section.getByText('Not signed in. Sign in to Claude to use it for audits.')).toBeVisible();
  await section.getByRole('button', { name: 'Sign In to Claude', exact: true }).click();
  await expect.poll(() => live.bodies).toEqual([{ path: '/api/v1/settings/claude-sign-in', body: null }]);
  await expect(section.getByText('Signed In', { exact: true })).toBeVisible();
  await expect(section.getByRole('button', { name: 'Sign In to Claude', exact: true })).toHaveCount(0);
});

test('a not-ready readiness indicator with a Setup action links to Setup', async ({ page }) => {
  await mockSetup(page, { runner: 'stopped', readiness: [{ id: 'runner', label: 'Runner', status: 'missing', detail: 'The runner VM is stopped.', next: 'start_runner' }] });
  await page.goto('/');
  await page.getByText('Runner: Missing').click();
  await page.getByRole('link', { name: 'Open Setup', exact: true }).click();
  await expect(page).toHaveURL(/\/setup$/);
  await expect(page.getByRole('heading', { name: 'Setup', exact: true })).toBeVisible();
});

test('a project image build shows its image ID and log tail', async ({ page }) => {
  await mockSetup(page, { runner: 'running' });
  await page.goto('/setup');
  await page.getByRole('button', { name: 'Build Image', exact: true }).click();
  await expect(page.getByText('sha256:' + 'b'.repeat(64))).toBeVisible();
  await expect(page.getByText('Successfully built')).toBeVisible();
});

test('a failed project image build names the error and the retry', async ({ page }) => {
  await mockSetup(page, { runner: 'running', receipt: failedImage });
  await page.goto('/setup');
  await page.getByRole('button', { name: 'Build Image', exact: true }).click();
  await expect(page.getByRole('alert').filter({ hasText: 'Docker build failed with exit status 1.' })).toBeVisible();
  await expect(page.getByText('Fix the reported error, then select Build Image again.')).toBeVisible();
});

test('a runner start runs to completion without a reload', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'stopped', receipt: runningRunner });
  await page.goto('/setup');
  await page.getByRole('button', { name: 'Start Runner', exact: true }).click();
  await expect(page.getByText('Runner operation running…')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Start Runner', exact: true })).toBeDisabled();
  live.receipt = { ...runningRunner, status: 'completed' }; live.runner = 'running';
  await notify(page);
  await expect(page.getByText('Runner operation running…')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Stop Runner', exact: true })).toBeEnabled();
});

for (const [status, text] of [
  ['interrupted', 'The operation was interrupted before it finished.'],
  ['canceled', 'The operation was canceled. Then select a runner action again.'],
] as const) test(`${status === "interrupted" ? "an" : "a"} ${status} runner start names the next action`, async ({ page }) => {
  await mockSetup(page, { runner: 'stopped', receipt: { ...runningRunner, status } });
  await page.goto('/setup');
  await page.getByRole('button', { name: 'Start Runner', exact: true }).click();
  await expect(page.getByText(text)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Start Runner', exact: true })).toBeEnabled();
});

test('an incomplete runner receipt shows its reason and the next action', async ({ page }) => {
  await mockSetup(page, { runner: 'stopped', receipt: { ...runningRunner, status: 'incomplete', error: 'Mentat returned an invalid operation receipt. Required' } });
  await page.goto('/setup');
  await page.getByRole('button', { name: 'Start Runner', exact: true }).click();
  await expect(page.getByRole('alert').filter({ hasText: 'Mentat returned an invalid operation receipt.' })).toBeVisible();
  await expect(page.getByText('Select Check Again, then select a runner action again.')).toBeVisible();
});

test('a reloaded page attaches to a runner operation still in progress', async ({ page }) => {
  const live = await mockSetup(page, { runner: 'stopped', inProgress: { runner: operation }, receipt: runningRunner });
  await page.goto('/setup');
  await expect(page.getByText('Runner operation running…')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Start Runner', exact: true })).toBeDisabled();
  live.receipt = { ...runningRunner, status: 'completed' }; live.runner = 'running'; delete live.inProgress;
  await page.reload();
  await expect(page.getByRole('button', { name: 'Stop Runner', exact: true })).toBeEnabled();
  await expect(page.getByText('Runner operation running…')).toHaveCount(0);
});

test('a reloaded page attaches to a project image build still in progress', async ({ page }) => {
  await mockSetup(page, { runner: 'running', inProgress: { image: { operationId: operation, repo: project.path } }, receipt: { ...completedImage, status: 'running' } });
  await page.goto('/setup');
  await expect(page.getByText('Building image…')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Build Image', exact: true })).toBeDisabled();
});

for (const theme of ['light', 'dark'] as const) for (const width of [1280, 1440, 1920]) {
  test(`setup fits ${theme} theme at ${width}px without overflow`, async ({ page }) => {
    await mockSetup(page, { runner: 'running', theme });
    await page.setViewportSize({ width, height: 900 });
    await page.goto('/setup');
    await expect(page.getByRole('heading', { name: 'Setup', exact: true })).toBeVisible();
    const overflow = await page.locator('.page').evaluate(element => element.scrollWidth - element.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
  });
}
