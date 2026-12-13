import { expect, test } from '@playwright/test';
import { detail, FakeAudits, reportDigest, reportRecords } from '../fixtures/audit';

// Three audits: one still running, and two published. The list serves the running one first and the newer report last,
// so Reports must order by creation itself. The fake numbers them oldest first: the older report is Audit 1, the running one
// Audit 2, the newer report Audit 3. Only the newer report has an exported HTML file.
function seedReports(fake: FakeAudits) {
  fake.seed(detail({ id: 'audit-live', revision: 'b'.repeat(40), created: '2026-12-10T12:00:00+00:00', status: 'verifying' }));
  fake.seed(detail({
    id: 'audit-older', revision: 'a'.repeat(40), created: '2026-12-08T12:00:00+00:00', status: 'published',
    counts: { bugs: 1, established: 2, modelResults: 0, gaps: 0 }, report: { digest: reportDigest, state: 'published' },
  }));
  fake.seed(detail({
    id: 'audit-newer', revision: 'c'.repeat(40), created: '2026-12-11T12:00:00+00:00', status: 'published',
    counts: { bugs: 0, established: 4, modelResults: 1, gaps: 2 }, report: { digest: reportDigest, state: 'published', htmlPath: '/Volumes/Reports/audit-newer.html' },
  }));
  for (const [key, value] of reportRecords()) fake.records.set(key, value);
}

const newerTitle = 'Clamp · Audit 3 · ccccccc';

test('the Reports link in the sidebar opens the page', async ({ page }) => {
  const fake = new FakeAudits(page);
  await fake.install();
  await page.goto('/');
  await page.getByRole('link', { name: 'Reports', exact: true }).click();
  await expect(page).toHaveURL(/\/reports$/);
  await expect(page.getByRole('heading', { name: 'Reports', exact: true })).toBeVisible();
  await expect(page.getByText('No Reports Yet', { exact: true })).toBeVisible();
});

test('published audits list newest first with their counts, and only an exported report has the file actions', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReports(fake);
  await fake.install();
  await page.goto('/reports');
  const rows = page.locator('.work-row');
  await expect(rows.locator('strong')).toHaveText([newerTitle, 'Clamp · Audit 1 · aaaaaaa']);
  await expect(rows.nth(0)).toContainText('0 Bugs · 4 Established · 2 Gaps · 1 Model Result');
  await expect(rows.nth(1)).toContainText('1 Bug · 2 Established · 0 Gaps');
  await expect(rows.nth(0).getByRole('link', { name: `Open HTML in a New Tab: ${newerTitle}`, exact: true })).toBeVisible();
  await expect(rows.nth(0).getByRole('button', { name: `Reveal File: ${newerTitle}`, exact: true })).toBeVisible();
  await expect(rows.nth(1).getByRole('link', { name: /Open HTML/ })).toHaveCount(0);
  await expect(rows.nth(1).getByRole('button', { name: /Reveal File/ })).toHaveCount(0);
});

test('the filter narrows the list by project or revision, and says when nothing matches', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReports(fake);
  await fake.install();
  await page.goto('/reports');
  const filter = page.getByLabel('Filter by Project or Revision', { exact: true });
  const rows = page.locator('.work-row');
  await filter.fill('CCCCCCC');
  await expect(rows.locator('strong')).toHaveText([newerTitle]);
  // The row shows seven characters of a revision, so a longer query finds nothing, even though the full revision starts with it.
  await filter.fill('cccccccc');
  await expect(rows).toHaveCount(0);
  await filter.fill('nothing');
  await expect(rows).toHaveCount(0);
  await expect(page.getByText('No reports match “nothing”.', { exact: true })).toBeVisible();
  await filter.fill('CLAMP');
  await expect(rows).toHaveCount(2);
});

test('Open Report opens the audit, and Open HTML links to the exported page', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReports(fake);
  await fake.install();
  await page.goto('/reports');
  const row = page.locator('.work-row', { hasText: 'Audit 3' });
  const openHtml = row.getByRole('link', { name: `Open HTML in a New Tab: ${newerTitle}`, exact: true });
  await expect(openHtml).toHaveAttribute('href', '/api/v1/audits/audit-newer/report.html');
  await expect(openHtml).toHaveAttribute('target', '_blank');
  await page.getByRole('link', { name: `Open Report: ${newerTitle}`, exact: true }).click();
  await expect(page).toHaveURL(/\/projects\/p1\/audits\/audit-newer$/);
  await expect(page.getByText('Report Fingerprint', { exact: true })).toBeVisible();
  // The audit page offers the same file actions.
  await expect(page.getByRole('link', { name: 'Open HTML', exact: true })).toHaveAttribute('href', '/api/v1/audits/audit-newer/report.html');
});

test('Reveal File posts to the audit and shows no error', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReports(fake);
  await fake.install();
  await page.goto('/reports');
  const reveal = page.locator('.work-row', { hasText: 'Audit 3' }).getByRole('button', { name: `Reveal File: ${newerTitle}`, exact: true });
  const [response] = await Promise.all([
    page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/api/v1/audits/audit-newer/reveal')),
    reveal.click(),
  ]);
  expect(response.status()).toBe(204);
  await expect(page.getByRole('alert')).toHaveCount(0);
});

test('a failed Reveal File shows its error', async ({ page }) => {
  const fake = new FakeAudits(page);
  seedReports(fake);
  await fake.install();
  await page.route('**/api/v1/audits/audit-newer/reveal', route => route.fulfill({ status: 500, json: { error: 'Finder could not show the file.' } }));
  await page.goto('/reports');
  await page.locator('.work-row', { hasText: 'Audit 3' }).getByRole('button', { name: `Reveal File: ${newerTitle}`, exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Finder could not show the file.');
});
