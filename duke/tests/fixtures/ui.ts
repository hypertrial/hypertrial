import { test, expect, type Page } from '@playwright/test';

// These are browser contract doubles, not claims about a real verification run.
export const base = 'a'.repeat(40), revision = 'b'.repeat(40), oldRevision = 'c'.repeat(40);
export const assurance = { status: 'fail', revision: oldRevision, freshness: 'historical', qualification: 'qualified', eligible: false, accepted: false, claims: [{ id: 'c1', statement: 'Clamp respects bounds', assumptions: [], checks: [{ id: 'm', kind: 'model', status: 'pass', detail: 'Model passed' }, { id: 'i', kind: 'implementation', status: 'fail', detail: 'Implementation violates upper bound' }] }] };
export const task = { id: 't1', projectId: 'p1', title: 'Repair clamp', goal: 'Repair the clamp', backend: 'codex', model: 'codex', effort: 'high', status: 'review', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', baseRevision: base, candidateRevision: revision, assurance };
export const project = { id: 'p1', name: 'Clamp', path: '/tmp/clamp', branch: 'main', baseRevision: base, createdAt: task.createdAt, contract: { status: 'approved', claims: [] } };
export const snapshot = { version: 1, projects: [project], tasks: [task], attention: [{ id: 'a1', taskId: 't1', projectId: 'p1', title: 'Permission needed', detail: 'Review command', kind: 'permission', severity: 'high', createdAt: task.createdAt }], readiness: [{ id: 'codex', label: 'Codex', status: 'ready', detail: 'Available' }, { id: 'claude', label: 'Claude', status: 'ready', detail: 'Signed in · claude-agent-sdk 0.3.337' }, { id: 'claude-sandbox', label: 'Claude Bounded Execution', status: 'ready', detail: 'Native sandbox probe passed with the task configuration.' }], models: [{ id: 'codex', name: 'Codex', efforts: ['low', 'high'], defaultEffort: 'high' }], claudeModels: [{ id: 'claude-haiku-5-5', name: 'Claude Haiku 5.5', efforts: ['xhigh'], defaultEffort: 'xhigh' }], settings: { theme: 'dark', model: 'codex', effort: 'high', concurrency: 1 }, mode: 'live', revision: 1 };
export const detail = { task, messages: [{ id: 'm1', role: 'assistant', text: 'Candidate captured', createdAt: task.createdAt }], diff: '--- a/clamp\n+++ b/clamp\n- old\n+ new', requests: [{ id: 'r1', taskId: 't1', title: 'Run tests?', detail: 'Allow command', status: 'pending', kind: 'command' }] };
// The inbox and the sidebar read GET /needs; specs that test it register their own route after mock().
export const needsEmpty = { items: [], audit: {} };
export async function mock(page: Page, state: unknown = snapshot) {
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
    if (path.endsWith('/state')) return route.fulfill({ json: state });
    if (path.endsWith('/tasks/t1/log')) return route.fulfill({ json: {messages:detail.messages,nextBefore:null} });
    if (path.endsWith('/tasks/t1/changes')) return route.fulfill({ json: {diff:detail.diff,revision} });
    if (path.endsWith('/tasks/t1')) return route.fulfill({ json: detail });
    return route.fulfill({ status: 400, json: { error: 'Simulated request failure' } });
  });
}
