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
    if (selected) return route.fulfill({ json: { ...detail, task: selected, requests: selected.id === pending.id ? requests : [], controlTarget: { identity: `control-${selected.id}`, status: selected.status } } });
    return route.fulfill({ status: 400, json: { error: 'Simulated request failure' } });
  });
  return mutations;
}

test('direction and interrupt remain explicit actions and preserve failed input', async ({ page }) => {
  const mutations = await boardFixture(page);
  await page.goto('/projects/p1?view=operations&task=active');
  await page.getByRole('button', { name: 'Send Direction' }).click();
  const direction = page.getByLabel('Direction for the task');
  await direction.fill('Keep the existing behavior');
  await page.getByRole('button', { name: 'Send Message' }).click();
  await expect(page.getByText('Simulated request failure')).toBeVisible();
  await expect(direction).toHaveValue('Keep the existing behavior');
  expect(mutations).toEqual(['POST /api/v1/tasks/active/message']);
  await page.getByRole('button', { name: 'Interrupt', exact: true }).click();
  await expect(page.getByText('Simulated request failure')).toBeVisible();
  // A failed interrupt with a known target is unconfirmed until the next read, so it cannot be sent again.
  await expect(page.getByRole('button', { name: 'Interrupt Unconfirmed', exact: true })).toBeDisabled();
  expect(mutations).toEqual(['POST /api/v1/tasks/active/message', 'POST /api/v1/tasks/active/interrupt']);
  await page.goto('/projects/p1?view=operations&task=stale');
  await page.getByRole('button', { name: 'Start Follow-Up' }).click();
  await expect(page.getByLabel('Direction for the task')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Send Message' })).toBeDisabled();
});

// Emulate server events and responses; no native process or verification runs.
async function liveFixture(page: Page, initialStatus: string) {
  let currentTask = { ...task, status: initialStatus };
  let receipts: unknown[] = [];
  let currentProject = { ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract } };
  const calls: string[] = [];
  await page.addInitScript(() => {
    class FakeEvents {
      onopen: (() => void) | null = null;
      onmessage: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor() { (window as any).__fixtureEvents = this; queueMicrotask(() => this.onopen?.()); }
      addEventListener() {}
      close() {}
    }
    (window as any).EventSource = FakeEvents;
  });
  await page.route('**/api/v1/**', async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: { ...snapshot, tasks: [currentTask], projects: [currentProject], attention: [] } });
    if (path.endsWith('/tasks/t1') && req.method() === 'GET') return route.fulfill({ json: { ...detail, task: currentTask, requests: [], controlTarget: { identity: `control-${currentTask.status}`, status: currentTask.status }, controlReceipts: receipts } });
    if (path.endsWith('/interrupt') && req.method() === 'POST') {
      calls.push(path);
      receipts = [{ requestId: 'r1', taskId: 't1', actor: 'local-operator', source: 'duke', requestedAt: '2026-01-01T00:00:00Z', target: { identity: `control-${currentTask.status}`, status: currentTask.status }, outcome: 'requested', detail: 'Interrupt requested' }];
      if (currentTask.status === 'queued') currentTask = { ...currentTask, status: 'canceled' };
      return route.fulfill({ json: { ok: true } });
    }
    if (req.method() !== 'GET') calls.push(path);
    return route.fulfill({ status: 400, json: { error: 'Unexpected request' } });
  });
  return {
    calls,
    async update(next: { status?: string; candidateRevision?: string }) {
      currentTask = { ...currentTask, ...(next.status ? { status: next.status } : {}), ...(next.candidateRevision ? { candidateRevision: next.candidateRevision } : {}) };
      await page.evaluate(() => (window as any).__fixtureEvents.onmessage());
    },
  };
}

test('cancel queued work and acknowledge an active interrupt until terminal update', async ({ page }) => {
  const fixture = await liveFixture(page, 'queued');
  await page.goto('/projects/p1?view=operations&task=t1');
  await page.getByRole('button', { name: 'Cancel Queued Task' }).click();
  await expect(page.getByText('Canceled', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Cancel Queued Task' })).toHaveCount(0);
  expect(fixture.calls).toEqual(['/api/v1/tasks/t1/interrupt']);

  await fixture.update({ status: 'running' });
  await page.getByRole('button', { name: 'Interrupt', exact: true }).click();
  await fixture.update({});
  await expect(page.getByRole('button', { name: 'Interrupt Requested' })).toBeDisabled();
  expect(fixture.calls).toEqual(['/api/v1/tasks/t1/interrupt', '/api/v1/tasks/t1/interrupt']);
  await fixture.update({ status: 'interrupted' });
  await expect(page.getByRole('button', { name: 'Recover Task' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Interrupt Requested' })).toHaveCount(0);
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
  await page.goto('/projects/p1?view=operations&task=t1');
  await expect(page.getByRole('button', { name: 'Verify Candidate' })).toBeEnabled();
  await expect(page.getByRole('link', { name: 'Review Contract' })).toHaveCount(0);
});

