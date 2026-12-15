import { expect, test } from '@playwright/test';
import { detail, FakeAudits } from '../fixtures/audit';

// Home lists audits by creation date, newest first, whatever order Duke serves them in.
test('Running Now sorts by creation, and Recently Finished shows counts and the total spend', async ({ page }) => {
  const fake = new FakeAudits(page);
  // Seeded oldest first: the server lists them in that order, and Home must not rely on it.
  fake.seed(detail({ id: 'audit-run-old', revision: 'c'.repeat(40), created: '2026-12-08T12:00:00+00:00', status: 'verifying', spentDollars: 1, meter: { spentDollars: 1, elapsedSeconds: 60, rounds: { cas: 1, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: null, running: { pid: 4242, since: '2026-12-08T12:00:01+00:00' }, inventory: null } }));
  fake.seed(detail({ id: 'audit-run-new', revision: 'd'.repeat(40), created: '2026-12-11T12:00:00+00:00', status: 'drafting_cas', spentDollars: 0.5 }));
  fake.seed(detail({
    id: 'audit-done', revision: 'a'.repeat(40), created: '2026-12-09T12:00:00+00:00', status: 'published', spentDollars: 12.5,
    counts: { bugs: 2, established: 9, modelResults: 0, gaps: 1 },
  }));
  await fake.install();
  await page.goto('/');

  const running = page.getByRole('region', { name: 'Running Now', exact: true });
  await expect(running.locator('strong')).toHaveText(['Clamp · Audit 3 · ddddddd', 'Clamp · Audit 1 · ccccccc']);

  const finished = page.getByRole('region', { name: 'Recently Finished', exact: true });
  await expect(finished.locator('strong')).toHaveText(['Clamp · Audit 2 · aaaaaaa']);
  await expect(finished.getByText('2 Bugs · 9 Established · 1 Gap', { exact: true })).toBeVisible();
  await expect(page.getByText('Total spent: $14.00 across 3 audits', { exact: true })).toBeVisible();
});
