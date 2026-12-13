import type { Page } from '@playwright/test';

// Browser contract doubles: Duke's API shapes with fixed values. They are not a claim about a real runner or repository.
export const base = 'a'.repeat(40);
export const project = { id: 'p1', name: 'Clamp', path: '/tmp/clamp', branch: 'main', baseRevision: base, createdAt: '2026-01-01T00:00:00Z' };
export const readiness = [
  { id: 'core', label: 'Hypertrial Connection', status: 'ready', detail: 'Connected to Hypertrial.' },
  { id: 'runner', label: 'Runner', status: 'ready', detail: 'Runner is running.', next: 'none' },
];
export const snapshot = { projects: [project], readiness, settings: { theme: 'system', workspace: 'classic' }, revision: 1 };
export const emptySnapshot = { ...snapshot, projects: [] };
export const needsEmpty = { items: [], dismissed: [] };
export const runningSystem = {
  core: { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64) },
  runner: { state: 'running', mounts: 'mounted', resources: { cpu: 4, memory: 8, disk: 60 }, versions: { colima: '0.10.3', docker: '29.5.2', buildx: '0.36.1' }, detail: 'The runner is running.', next: 'none' },
  apiKey: { set: false, last4: null },
  claude: { ready: true, detail: 'Claude API key is set', models: [{ id: 'claude-haiku-5-5', label: 'Haiku 5.5' }] },
  lean: { version: '4.35.0', imageId: `sha256:${'8'.repeat(64)}`, next: 'none' },
  z3: { version: '5.5.0', imageId: `sha256:${'8'.repeat(64)}`, next: 'none' },
};

// Answers every /api/v1 request the pages make. `state` may be a function, so a test can change what the next read returns.
// Specs that need another reply register their own route after mock(); Playwright prefers the latest registration.
export async function mock(page: Page, state: unknown = snapshot, system: unknown = runningSystem) {
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
    if (path.endsWith('/audits')) return route.fulfill({ json: { audits: [] } });
    if (path.endsWith('/state')) return route.fulfill({ json: typeof state === 'function' ? state() : state });
    if (path.endsWith('/system')) return route.fulfill({ json: typeof system === 'function' ? system() : system });
    return route.fulfill({ status: 400, json: { error: 'Simulated request failure' } });
  });
}
