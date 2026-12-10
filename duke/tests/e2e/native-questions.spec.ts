import { expect, test } from '@playwright/test';
import { needsEmpty } from '../fixtures/ui';

test('native multi-question request sends every answer under its own ID', async ({ page }) => {
  const rev = 'a'.repeat(40), timestamp = '2026-01-01T00:00:00Z';
  const task = { id: 't', projectId: 'p', title: 'Resolve questions', goal: 'Work', model: 'codex', effort: 'high', status: 'waiting', createdAt: timestamp, updatedAt: timestamp, baseRevision: rev, assurance: { status: 'unconfigured', freshness: 'unknown', eligible: false, accepted: false, claims: [] } };
  const state = { version: 1, mode: 'live', revision: 1, projects: [{ id: 'p', name: 'Repo', path: '/tmp/repo', branch: 'main', baseRevision: rev, createdAt: timestamp, contract: { status: 'unconfigured', claims: [] } }], tasks: [task], readiness: [], models: [{ id: 'codex', name: 'Codex', efforts: ['high'], defaultEffort: 'high' }], settings: { theme: 'light', model: 'codex', effort: 'high', concurrency: 1 } };
  const detail = { task, messages: [], diff: '', requests: [{ id: 'request', taskId: 't', title: 'Choose details', detail: 'Two answers needed', status: 'pending', kind: 'question', questions: [{ id: 'q1', question: 'Which environment?', options: [{ id: 'dev', label: 'Development' }, { id: 'prod', label: 'Production' }] }, { id: 'q2', question: 'What is the reason?' }] }] };
  let payload: unknown;
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/state')) return route.fulfill({ json: state });
    if (path.endsWith('/tasks/t')) return route.fulfill({ json: detail });
    if (path.endsWith('/requests/request')) { payload = route.request().postDataJSON(); return route.fulfill({ json: { decision: 'approved' } }); }
    return route.fulfill({ status: 404, json: { error: 'Unexpected request' } });
  });
  await page.goto('/projects/p?view=task&task=t');
  const send = page.getByRole('button', { name: 'Send Answer' });
  await expect(send).toBeDisabled();
  await page.getByLabel('Which environment?').selectOption('dev');
  await expect(send).toBeDisabled();
  await page.getByLabel('What is the reason?').fill('  ');
  await expect(send).toBeDisabled();
  await page.getByLabel('What is the reason?').fill('Test safely');
  // The log sits inside the closed Details; the answers must survive opening and closing it.
  await page.locator('.task-page > details > summary').click();
  await page.getByText('Execution Log', { exact: true }).click();
  await page.getByText('Execution Log', { exact: true }).click();
  await expect(page.getByLabel('Which environment?')).toHaveValue('dev');
  await expect(page.getByLabel('What is the reason?')).toHaveValue('Test safely');
  await expect(send).toBeEnabled(); await send.click();
  await expect.poll(() => payload).toEqual({ decision: 'approved', answers: { q1: 'dev', q2: 'Test safely' } });
});
