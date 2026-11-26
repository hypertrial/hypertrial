import { expect, test, type Page } from '@playwright/test';
import { detail, mock, snapshot, task } from '../fixtures/ui';

// Fixture requests never start or alter a real task.
async function boardFixture(page: Page) {
  const pending = { ...task, id: 'pending', title: 'Pending task', status: 'waiting' };
  const stale = { ...task, id: 'stale', title: 'Stale evidence' };
  const active = { ...task, id: 'active', title: 'Active task', status: 'running', assurance: { ...task.assurance, status: 'unconfigured', freshness: 'unknown' } };
  const archived = { ...task, id: 'archived', title: 'Archived task', status: 'accepted', archived: true };
  const state = { ...snapshot, tasks: [archived, active, stale, pending], attention: [
    { ...snapshot.attention[0], id: 'a1', taskId: pending.id },
    { ...snapshot.attention[0], id: 'a2', taskId: pending.id },
  ] };
  const requests = [detail.requests[0], { ...detail.requests[0], id: 'r2', title: 'Run lint?' }].map(r => ({ ...r, taskId: pending.id }));
  const mutations: string[] = [];
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (request.method() !== 'GET') mutations.push(`${request.method()} ${path}`);
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: state });
    const selected = state.tasks.find(t => path.endsWith(`/tasks/${t.id}`));
    if (selected) return route.fulfill({ json: { ...detail, task: selected, requests: selected.id === pending.id ? requests : [] } });
    return route.fulfill({ status: 400, json: { error: 'Simulated request failure' } });
  });
  return mutations;
}

test('board selects the relevant inspector without mutating work and counts tasks once', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const mutations = await boardFixture(page);
  await page.goto('/');
  const board = page.getByRole('region', { name: 'Flight Board' });
  await expect(board.getByRole('columnheader')).toHaveText(['Task', 'Phase', 'Verification', 'Next Action']);
  await expect(board.getByRole('button', { name: 'Needs Attention (2)' })).toBeVisible();
  const rows = board.getByRole('row').filter({ has: page.getByRole('link') });
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(0)).toContainText('Pending task');
  await expect(rows.nth(1)).toContainText('Stale evidence');
  await board.getByRole('link', { name: 'Pending task, Respond to Request' }).click();
  await expect(page).toHaveURL(/\/tasks\/pending\?tab=controls/);
  await expect(board).toBeVisible();
  await expect(page.getByRole('tab', { name: 'Controls' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByText('Run tests?')).toBeVisible();
  await expect(page.getByText('Run lint?')).toBeVisible();
  expect(mutations).toEqual([]);
  await board.getByRole('link', { name: 'Stale evidence, Verify Candidate' }).click();
  await expect(page.getByRole('tab', { name: 'Evidence' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('tabpanel', { name: 'Evidence' }).getByText('historical', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Review Acceptance' })).toBeDisabled();
  expect(mutations).toEqual([]);
});

test('narrow inspector returns to the filtered board and restores row focus', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  await boardFixture(page);
  await page.goto('/?view=attention&project=p1');
  await page.addStyleTag({ content: 'html { font-size: 125%; }' });
  const selected = page.getByRole('link', { name: 'Pending task, Respond to Request' });
  await selected.focus();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/view=attention.*project=p1.*tab=controls/);
  await expect(page.getByRole('tab', { name: 'Controls' })).toBeVisible();
  await page.getByRole('link', { name: 'Back to Board' }).click();
  await expect(page).toHaveURL(/\/?\?view=attention&project=p1$/);
  await expect(selected).toBeFocused();
  await expect(page.getByRole('button', { name: 'Needs Attention (2)' })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('combobox', { name: /Project/ })).toHaveValue('p1');
  await expect(page.getByRole('link', { name: /Archived task/ })).toHaveCount(0);
  expect(await page.locator('.flight-board').evaluate(e => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(1);
  await page.getByRole('button', { name: 'Settled', exact: true }).click();
  await expect(page.getByRole('link', { name: /Archived task/ })).toBeVisible();
});

test('a new task returns to the board filters that launched it', async ({ page }) => {
  const second = { ...snapshot.projects[0], id: 'p2', name: 'Second project' };
  const state = { ...snapshot, projects: [...snapshot.projects, second], tasks: [...snapshot.tasks] };
  await mock(page, state);
  let submittedProject: string | undefined;
  await page.route('**/api/v1/tasks', route => {
    const input = route.request().postDataJSON();
    submittedProject = input.projectId;
    const created = { ...task, id: 'new-task', projectId: input.projectId, title: input.title, goal: input.goal, status: 'queued' };
    state.tasks.push(created);
    return route.fulfill({ json: created });
  });
  await page.route('**/api/v1/tasks/new-task?*', route => route.fulfill({ json: { ...detail, task: state.tasks.at(-1), requests: [] } }));
  await page.goto('/?view=active&project=p2');
  await page.getByRole('button', { name: 'New Task', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Start a New Task' });
  await expect(dialog.getByLabel('Project')).toHaveValue('p2');
  await dialog.getByLabel('Title').fill('Inspect second project');
  await dialog.getByLabel('What should the agent do?').fill('Check the workbench');
  await dialog.getByRole('button', { name: 'Start Task' }).click();
  await expect(page.getByRole('heading', { name: 'Inspect second project' })).toBeVisible();
  expect(submittedProject).toBe('p2');
  await page.getByRole('link', { name: 'Back to Board' }).click();
  await expect(page).toHaveURL(/\/?\?view=active&project=p2$/);
  await expect(page.getByRole('combobox', { name: /Project/ })).toHaveValue('p2');
  await expect(page.getByRole('button', { name: 'Active', exact: true })).toHaveAttribute('aria-pressed', 'true');
});

test('direction and interrupt remain explicit actions and preserve failed input', async ({ page }) => {
  const mutations = await boardFixture(page);
  await page.goto('/tasks/active?tab=controls');
  await page.getByRole('button', { name: 'Send Direction' }).click();
  const direction = page.getByLabel('Direction for the task');
  await direction.fill('Keep the existing behavior');
  await page.getByRole('button', { name: 'Send Message' }).click();
  await expect(page.getByText('Simulated request failure')).toBeVisible();
  await expect(direction).toHaveValue('Keep the existing behavior');
  expect(mutations).toEqual(['POST /api/v1/tasks/active/message']);
  await page.getByRole('button', { name: 'Interrupt', exact: true }).click();
  await expect(page.getByText('Simulated request failure')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Interrupt', exact: true })).toBeEnabled();
  expect(mutations).toEqual(['POST /api/v1/tasks/active/message', 'POST /api/v1/tasks/active/interrupt']);
  await page.goto('/tasks/stale?tab=controls');
  await page.getByRole('button', { name: 'Start Follow-Up' }).click();
  await expect(page.getByLabel('Direction for the task')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Send Message' })).toBeDisabled();
});

// Emulate server events and responses; no native process or verification runs.
async function liveFixture(page: Page, initialStatus: string) {
  let currentTask = { ...task, status: initialStatus };
  let currentProject = { ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract, runner: 'host' } };
  const calls: string[] = [];
  await page.addInitScript(() => {
    class FakeEvents {
      onopen: (() => void) | null = null;
      onmessage: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor() { (window as any).__fixtureEvents = this; queueMicrotask(() => this.onopen?.()); }
      close() {}
    }
    (window as any).EventSource = FakeEvents;
  });
  await page.route('**/api/v1/**', async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, tasks: [currentTask], projects: [currentProject], attention: [] } });
    if (path.endsWith('/tasks/t1') && req.method() === 'GET') return route.fulfill({ json: { ...detail, task: currentTask, requests: [] } });
    if (path.endsWith('/interrupt') && req.method() === 'POST') {
      calls.push(path);
      if (currentTask.status === 'queued') currentTask = { ...currentTask, status: 'canceled' };
      return route.fulfill({ json: { ok: true } });
    }
    if (req.method() !== 'GET') calls.push(path);
    return route.fulfill({ status: 400, json: { error: 'Unexpected request' } });
  });
  return {
    calls,
    async update(next: { status?: string; candidateRevision?: string; runner?: string }) {
      currentTask = { ...currentTask, ...(next.status ? { status: next.status } : {}), ...(next.candidateRevision ? { candidateRevision: next.candidateRevision } : {}) };
      if (next.runner) currentProject = { ...currentProject, contract: { ...currentProject.contract, runner: next.runner } };
      await page.evaluate(() => (window as any).__fixtureEvents.onmessage());
    },
  };
}

test('cancel queued work and acknowledge an active interrupt until terminal update', async ({ page }) => {
  const fixture = await liveFixture(page, 'queued');
  await page.goto('/tasks/t1');
  await page.getByRole('button', { name: 'Cancel Queued Task' }).click();
  await expect(page.getByRole('tabpanel', { name: 'Controls' }).getByText('Canceled', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Cancel Queued Task' })).toHaveCount(0);
  expect(fixture.calls).toEqual(['/api/v1/tasks/t1/interrupt']);

  await fixture.update({ status: 'running' });
  await page.getByRole('button', { name: 'Interrupt', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Interrupt Request Sent' })).toBeDisabled();
  expect(fixture.calls).toEqual(['/api/v1/tasks/t1/interrupt', '/api/v1/tasks/t1/interrupt']);
  await fixture.update({ status: 'interrupted' });
  await expect(page.getByRole('button', { name: 'Recover Task' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Interrupt Request Sent' })).toHaveCount(0);
});

test('host verification consent closes when the candidate changes', async ({ page }) => {
  const fixture = await liveFixture(page, 'review');
  await page.goto('/tasks/t1?tab=evidence');
  await page.getByRole('button', { name: 'Verify Candidate' }).click();
  const dialog = page.getByRole('dialog', { name: 'Run Checks on This Host?' });
  await expect(dialog.getByText(task.candidateRevision, { exact: true })).toBeVisible();
  await fixture.update({ candidateRevision: 'e'.repeat(40) });
  await expect(dialog).toBeHidden();
  await expect(page.getByText('The candidate or runner changed. Review the current revision again.')).toBeVisible();
  expect(fixture.calls).toEqual([]);
});

test('an older task can still verify while the new project base needs approval', async ({ page }) => {
  await mock(page, {
    ...snapshot,
    projects: snapshot.projects.map(project => ({
      ...project,
      baseRevision: 'e'.repeat(40),
      contract: { ...project.contract, status: 'needs-approval' },
    })),
  });
  await page.goto('/tasks/t1');
  const controls = page.getByRole('tabpanel', { name: 'Controls' });
  await expect(controls.getByRole('button', { name: 'Verify Candidate' })).toBeEnabled();
  await expect(controls.getByRole('link', { name: 'Review Contract' })).toHaveCount(0);
});

test('clicking the next-action cell navigates through the row without mutation', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const mutations = await boardFixture(page);
  await page.goto('/?view=attention');
  const row = page.getByRole('row').filter({ has: page.getByRole('link', { name: 'Pending task, Respond to Request' }) });
  await expect(row.getByRole('link')).toHaveCount(1);
  const cell = row.getByRole('cell', { name: 'Respond to Request', exact: true });
  const box = await cell.boundingBox();
  expect(box).not.toBeNull();
  await page.mouse.click(box!.x + box!.width / 2, box!.y + box!.height / 2);
  await expect(page).toHaveURL(/\/tasks\/pending\?view=attention&tab=controls/);
  await expect(page.getByRole('tab', { name: 'Controls' })).toHaveAttribute('aria-selected', 'true');
  expect(mutations).toEqual([]);
});

test('switching from a scrolled log returns controls to the top and keeps tab keyboard navigation', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 700 });
  const waiting = { ...task, status: 'waiting' };
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, tasks: [waiting] } });
    if (path.endsWith('/tasks/t1/log')) return route.fulfill({ json: { messages: Array.from({ length: 30 }, (_, i) => ({ ...detail.messages[0], id: `m${i}`, text: `Log entry ${i}` })), nextBefore: null } });
    if (path.endsWith('/tasks/t1')) return route.fulfill({ json: { ...detail, task: waiting,
      messages: [],
      requests: Array.from({ length: 8 }, (_, i) => ({ ...detail.requests[0], id: `r${i}`, title: `Pending request ${i}` })) } });
    return route.fulfill({ status: 400, json: { error: 'Unexpected request' } });
  });
  await page.goto('/tasks/t1?tab=log');
  const panel = page.getByRole('tabpanel', { name: 'Log' });
  await expect(page.getByText('Log entry 29')).toBeAttached();
  await panel.evaluate(element => { element.scrollTop = element.scrollHeight; });
  await expect.poll(() => panel.evaluate(element => element.scrollTop)).toBeGreaterThan(200);
  const controls = page.getByRole('tab', { name: 'Controls' });
  await controls.click();
  await expect(controls).toBeFocused();
  const controlsPanel = page.getByRole('tabpanel', { name: 'Controls' });
  await expect.poll(() => controlsPanel.evaluate(element => element.scrollTop)).toBe(0);
  await expect(controlsPanel.getByText('Pending request 0')).toBeInViewport();
  await page.keyboard.press('ArrowRight');
  await expect(page.getByRole('tab', { name: 'Changes' })).toBeFocused();
  await expect(page.getByRole('tab', { name: 'Changes' })).toHaveAttribute('aria-selected', 'true');
});
