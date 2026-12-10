import { expect, test, type Locator } from '@playwright/test';
import { needsEmpty } from '../fixtures/ui';

// Compute the visible background by compositing each ancestor, including transparent layers.
async function contrast(locator: Locator) {
  return locator.evaluate(element => {
    const parse = (color: string) => {
      const values = color.match(/[\d.]+/g)?.map(Number);
      if (!values || values.length < 3) throw new Error(`Unsupported computed color: ${color}`);
      return [values[0], values[1], values[2], values[3] ?? 1];
    };
    const over = (front: number[], back: number[]) => {
      const alpha = front[3] + back[3] * (1 - front[3]);
      return [0, 1, 2].map(i => (front[i] * front[3] + back[i] * back[3] * (1 - front[3])) / alpha).concat(alpha);
    };
    const layers: number[][] = [];
    for (let node: Element | null = element; node; node = node.parentElement) layers.push(parse(getComputedStyle(node).backgroundColor));
    const background = layers.reverse().reduce((back, front) => over(front, back), [255, 255, 255, 1]);
    const foreground = over(parse(getComputedStyle(element).color), background);
    const luminance = (rgb: number[]) => rgb.slice(0, 3).map(v => v / 255).map(v => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4).reduce((sum, value, i) => sum + value * [0.2126, 0.7152, 0.0722][i], 0);
    const a = luminance(foreground), b = luminance(background);
    return { ratio: (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05), foreground, background };
  });
}

for (const { theme, scheme } of [
  { theme: 'light', scheme: 'light' },
  { theme: 'system', scheme: 'dark' },
  { theme: 'dark', scheme: 'light' },
] as const) {
  test(`${theme} theme with ${scheme} system has readable task text`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    const revision = 'a'.repeat(40), timestamp = '2026-01-01T00:00:00Z';
    const assurance = { status: 'fail', freshness: 'historical', qualification: 'qualified', revision, eligible: false, accepted: false, claims: [] };
    const task = { id: 't', projectId: 'p', title: 'Review candidate', goal: 'Repair', model: 'codex', effort: 'high', status: 'review', createdAt: timestamp, updatedAt: timestamp, baseRevision: revision, candidateRevision: revision, assurance };
    const project = { id: 'p', name: 'Repo', path: '/tmp/repo', branch: 'main', baseRevision: revision, createdAt: timestamp, contract: { status: 'approved', claims: [] } };
    const snapshot = { version: 1, mode: 'live', revision: 1, projects: [project], tasks: [task], readiness: [], models: [], settings: { theme, model: 'codex', effort: 'high', concurrency: 1 } };
    const detail = { task, messages: [{ id: 'm', role: 'assistant', text: 'Review the captured implementation and evidence.', createdAt: timestamp }], diff: '', requests: [] };
    await page.route('**/api/v1/**', async route => {
      const path = new URL(route.request().url()).pathname;
      if (path.endsWith('/events')) return route.abort();
      if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
      if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'test-token' } });
      if (path.endsWith('/state')) return route.fulfill({ json: snapshot });
      if (path.endsWith('/tasks/t/log')) return route.fulfill({ json: { messages:detail.messages, nextBefore:null } });
      if (path.endsWith('/tasks/t')) return route.fulfill({ json: detail });
      return route.fulfill({ status: 404, json: { error: 'Unexpected request' } });
    });
    await page.goto('/projects/p?view=task&task=t');
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await page.locator('.task-page > details > summary').click();
    await page.getByText('Execution Log', { exact: true }).click();
    await expect(page.locator('.message-body')).toBeVisible();
    const messageContrast = await contrast(page.locator('.message-body'));
    expect(messageContrast.ratio, `message: ${JSON.stringify(messageContrast)}`).toBeGreaterThanOrEqual(4.5);
    await page.goto('/projects/p?view=task&task=t');
    await page.locator('#task-checks > details > summary').click();
    const checks: [string, Locator][] = [
      ['view heading', page.getByRole('heading', { name: 'Review candidate', exact: true })],
      ['verification status', page.locator('.assurance-summary .status-fail')],
      ['freshness', page.locator('.assurance-summary strong').filter({ hasText: 'historical' })],
      ['qualification', page.locator('.assurance-summary strong').filter({ hasText: 'qualified' })],
      ['revision', page.locator('.assurance-summary code')],
    ];
    for (const [name, locator] of checks) {
      await expect(locator, name).toBeVisible();
      const result = await contrast(locator);
      expect(result.ratio, `${name}: ${JSON.stringify(result)}`).toBeGreaterThanOrEqual(4.5);
    }
  });
}
