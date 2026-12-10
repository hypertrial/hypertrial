import { test, expect, type Page } from '@playwright/test';

// These are browser contract doubles, not claims about a real verification run.
const base = 'a'.repeat(40), revision = 'b'.repeat(40), oldRevision = 'c'.repeat(40);
const assurance = { status: 'fail', revision: oldRevision, freshness: 'historical', qualification: 'qualified', eligible: false, accepted: false, claims: [{ id: 'c1', statement: 'Clamp respects bounds', assumptions: [], checks: [{ id: 'm', kind: 'model', status: 'pass', detail: 'Model passed' }, { id: 'i', kind: 'implementation', status: 'fail', detail: 'Implementation violates upper bound' }] }] };
const task = { id: 't1', projectId: 'p1', title: 'Repair clamp', goal: 'Repair the clamp', backend: 'claude', model: 'claude-haiku-5-5', effort: 'xhigh', status: 'review', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', baseRevision: base, candidateRevision: revision, assurance };
const project = { id: 'p1', name: 'Clamp', path: '/tmp/clamp', branch: 'main', baseRevision: base, createdAt: task.createdAt, contract: { status: 'approved', claims: [] } };
const snapshot = { version: 1, projects: [project], tasks: [task], attention: [{ id: 'a1', taskId: 't1', projectId: 'p1', title: 'Permission needed', detail: 'Review command', kind: 'permission', severity: 'high', createdAt: task.createdAt }], readiness: [{ id: 'codex', label: 'Codex', status: 'ready', detail: 'Available' }, { id: 'claude', label: 'Claude', status: 'ready', detail: 'Signed in · claude-agent-sdk 0.3.337' }, { id: 'claude-sandbox', label: 'Claude Bounded Execution', status: 'ready', detail: 'Native sandbox probe passed with the task configuration.' }], models: [{ id: 'codex', name: 'Codex', efforts: ['low', 'high'], defaultEffort: 'high' }], claudeModels: [{ id: 'claude-haiku-5-5', name: 'Claude Haiku 5.5', efforts: ['xhigh'], defaultEffort: 'xhigh' }], settings: { theme: 'dark', model: 'codex', effort: 'high', concurrency: 1 }, mode: 'live', revision: 1 };
const detail = { task, messages: [{ id: 'm1', role: 'assistant', text: 'Candidate captured', createdAt: task.createdAt }], diff: '--- a/clamp\n+++ b/clamp\n- old\n+ new', requests: [{ id: 'r1', taskId: 't1', title: 'Run tests?', detail: 'Allow command', status: 'pending', kind: 'command' }] };
async function mock(page: Page, state: unknown = snapshot) {
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: state });
    if (path.endsWith('/tasks/t1/log')) return route.fulfill({ json: {messages:detail.messages,nextBefore:null} });
    if (path.endsWith('/tasks/t1/changes')) return route.fulfill({ json: {diff:detail.diff,revision} });
    if (path.endsWith('/tasks/t1')) return route.fulfill({ json: detail });
    return route.fulfill({ status: 400, json: { error: 'Simulated request failure' } });
  });
}

test('empty workspace distinguishes missing prerequisites and disables task creation', async ({ page }) => {
  await mock(page, { ...snapshot, projects: [], tasks: [], attention: [], models: [], readiness: [{ id: 'codex', label: 'Codex', status: 'missing', detail: 'Install Codex' }] });
  await page.goto('/');
  await expect(page.getByText('No Tasks Yet')).toBeVisible();
  await expect(page.getByText('Codex: Missing')).toBeVisible();
  const readiness = page.getByText('Codex: Missing', { exact: true });
  await readiness.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByText('Install Codex', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'New Task', exact: true }).first()).toBeDisabled();
  await expect(page.getByText('Live Updates Paused', { exact: true })).toBeVisible();
});

test('workspace readiness labels and states use Chicago title case', async ({ page }) => {
  await mock(page, { ...snapshot, readiness: [
    ...snapshot.readiness,
    { id: 'sandbox', label: 'Bounded Execution', status: 'error', detail: 'Execution check failed.' },
    { id: 'mentat', label: 'Mentat Bridge', status: 'unknown', detail: 'Bridge status is unknown.' },
  ] });
  await page.goto('/');
  const readiness = page.getByLabel('Workspace Readiness');
  await expect(readiness.getByText('Codex: Ready', { exact: true })).toBeVisible();
  await expect(readiness.getByText('Bounded Execution: Error', { exact: true })).toBeVisible();
  await expect(readiness.getByText('Mentat Bridge: Unknown', { exact: true })).toBeVisible();
});

test('repository and task dialogs validate required input and surface server errors', async ({ page }) => {
  await mock(page); await page.goto('/');
  await page.getByRole('button', { name: 'Add Repository', exact: true }).first().click();
  const repo = page.getByRole('dialog');
  await expect(repo.getByRole('button', { name: 'Add Repository' })).toBeDisabled();
  await repo.getByLabel('Repository path').fill('/tmp/not-a-repo');
  await repo.getByRole('button', { name: 'Add Repository' }).click();
  await expect(repo.getByText('Simulated request failure')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(repo).toBeHidden();
  await page.getByRole('button', { name: 'New Task', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('button', { name: 'Start Task' })).toBeDisabled();
  await dialog.getByLabel('Title').fill('  ');
  await dialog.getByLabel('What should the agent do?').fill('Repair it');
  await expect(dialog.getByRole('button', { name: 'Start Task' })).toBeDisabled();
  await dialog.getByLabel('Title').fill('Repair');
  await expect(dialog.getByRole('button', { name: 'Start Task' })).toBeEnabled();
  await expect(dialog.getByLabel('Backend')).toHaveValue('claude');
  await expect(dialog.getByLabel('Model')).toHaveValue('claude-haiku-5-5');
  await expect(dialog.getByLabel('Effort')).toHaveValue('xhigh');
});

test('new task defaults to Claude and offers Codex as the other backend', async ({ page }) => {
  await mock(page); await page.goto('/');
  await page.getByRole('button', { name: 'New Task', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByLabel('Backend').locator('option').first()).toHaveText('Claude (Haiku 5.5)');
  await expect(dialog.getByLabel('Backend')).toHaveValue('claude');
  await expect(dialog.getByLabel('Model')).toBeDisabled();
  await expect(dialog.getByLabel('Effort')).toBeDisabled();
  await dialog.getByLabel('Backend').selectOption('codex');
  await expect(dialog.getByLabel('Model')).toHaveValue('codex');
  await expect(dialog.getByLabel('Model')).toBeEnabled();
  await expect(dialog.getByLabel('Effort')).toHaveValue('high');
});

test('new task starts on Codex with Claude disabled, its reason linked to the select, until Claude is ready', async ({ page }) => {
  await mock(page, { ...snapshot, readiness: [
    { id: 'claude', label: 'Claude', status: 'missing', detail: 'Sign in with ant to use Claude.' },
    { id: 'claude-sandbox', label: 'Claude Bounded Execution', status: 'error', detail: 'Sign in with ant to use Claude.' },
    ...snapshot.readiness.filter(check => !check.id.startsWith('claude')),
  ] });
  await page.goto('/');
  await page.getByRole('button', { name: 'New Task', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByLabel('Backend')).toHaveValue('codex');
  await expect(dialog.getByLabel('Backend').locator('option[value="claude"]')).toBeDisabled();
  await expect(dialog.getByText('Claude is not ready: Sign in with ant to use Claude.')).toBeVisible();
  await expect(dialog.getByLabel('Backend')).toHaveAttribute('aria-describedby', 'new-task-claude-reason');
  await expect(dialog.getByLabel('Backend')).toHaveAccessibleDescription(/Claude is not ready: Sign in with ant to use Claude\./);
  await dialog.getByLabel('Title').fill('Repair');
  await dialog.getByLabel('What should the agent do?').fill('Repair it');
  await expect(dialog.getByRole('button', { name: 'Start Task' })).toBeEnabled();
  await dialog.getByRole('link', { name: 'Open Setup' }).click();
  await expect(page).toHaveURL(/\/setup$/);
});

test('task view names the backend that ran the task', async ({ page }) => {
  await mock(page); await page.goto('/tasks/t1');
  await page.locator('.inspector-details > summary').click();
  await expect(page.locator('.inspector-details').getByText('Claude', { exact: true })).toBeVisible();
});

test('pending native request and historical failing assurance stay distinct from execution', async ({ page }) => {
  await mock(page); await page.goto('/tasks/t1');
  await expect(page.getByText('Run tests?')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Approve', exact: true })).toBeEnabled();
  await page.getByRole('tab', { name: 'Changes' }).click();
  await expect(page.getByText('+ new')).toBeVisible();
  await page.getByRole('tab', { name: 'Evidence' }).click();
  await expect(page.getByRole('tabpanel', { name: 'Evidence' }).getByText('historical', { exact: true })).toBeVisible();
  await expect(page.getByText('Model passed')).toBeVisible();
  await expect(page.getByText('Implementation violates upper bound')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Review Acceptance' })).toBeDisabled();
  await page.getByRole('tab', { name: 'Controls' }).click();
  await page.getByRole('button', { name: 'Approve', exact: true }).click();
  await expect(page.getByText('Simulated request failure')).toBeVisible();
  await expect(page.getByText('Run tests?')).toBeVisible();
});

test('startup errors offer recovery context', async ({ page }) => {
  await page.route('**/api/v1/session', route => route.fulfill({ status: 401, json: { error: 'Session expired' } }));
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Can’t Connect to Duke' })).toBeVisible();
  await expect(page.getByText('Session expired')).toBeVisible();
});

for (const theme of ['light', 'dark'] as const) for (const width of [1280, 1440, 1920]) {
  test(`workbench ${theme} at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    await mock(page, { ...snapshot, settings: { ...snapshot.settings, theme } });
    await page.goto('/');
    await expect(page.getByRole('link', { name: 'Repair clamp, Respond to Request' })).toBeVisible();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await page.screenshot({ path: info.outputPath(`workbench-${theme}-${width}.png`), fullPage: true });
    await page.keyboard.press('Meta+k');
    await expect(page.getByRole('dialog', { name: 'Jump To' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toBeHidden();
  });
}
