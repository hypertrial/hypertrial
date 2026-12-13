import { test, expect, type Page } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { FakeAudits, auditId, casView, detail, head, reportDigest, reportRecords } from '../fixtures/audit';
import { project, snapshot } from '../fixtures/ui';

const path = `/projects/${project.id}/audits/${auditId}`;
const casDigest = '1'.repeat(64);

// Overrides only review reads and local progress. Every other request is handled by the existing audit double.
async function reviewFixture(page: Page, report = false, longText = false, missing = false) {
  const fake = new FakeAudits(page);
  const cas = casView(
    longText
      ? {
          claims: [
            {
              id: 'c1',
              parent: null,
              text: 'longidentifier'.repeat(80),
              kind: 'observation',
              sources: [],
              acceptance: [],
              dependsOn: [],
              assumptions: [],
            },
          ],
        }
      : {}
  );
  fake.seed(
    detail(
      report
        ? {
            status: 'awaiting_review',
            report: { digest: reportDigest, state: 'draft', htmlPath: null },
            head: {
              audit: '4'.repeat(64),
              cas: casDigest,
              approvedCas: casDigest,
              fas: '6'.repeat(64),
              report: reportDigest,
            },
          }
        : { status: 'awaiting_cas_approval' }
    ),
    cas
  );
  const records = reportRecords();
  for (const [digest, value] of records) fake.records.set(digest, value);
  await fake.install();
  const progress = new Map<string, { reviewed: string[]; selected: string | null }>();
  const mutations: string[] = [];
  await page.route('**/api/v1/**', async (route) => {
    const request = route.request(),
      url = new URL(request.url()),
      action = url.pathname;
    if (!['GET', 'HEAD'].includes(request.method())) mutations.push(`${request.method()} ${action}`);
    if (action.endsWith('/state'))
      return route.fulfill({ json: { ...snapshot, settings: { ...snapshot.settings, workspace: 'review' } } });
    if (action.endsWith('/cas/history'))
      return route.fulfill({ json: { versions: [{ digest: casDigest, version: 1, status: 'qualified' }], partial: false } });
    if (action.endsWith('/progress')) return route.fulfill({ json: { claims: 2, obligations: 2, checks: 1, settled: 1 } });
    if (action.endsWith('/review-progress')) {
      const key = `${url.searchParams.get('kind')}/${url.searchParams.get('digest')}`;
      const value = progress.get(key) ?? { reviewed: [], selected: null };
      if (request.method() === 'PATCH') {
        const body = request.postDataJSON();
        if ('selected' in body) value.selected = body.selected;
        if ('item' in body)
          value.reviewed = body.reviewed
            ? [...new Set([...value.reviewed, body.item])]
            : value.reviewed.filter((id) => id !== body.item);
        progress.set(key, value);
      }
      return route.fulfill({ json: value });
    }
    if (action.endsWith('/source'))
      return route.fulfill({
        json: { revision: head, path: 'src/queue.py', first: 1, last: 2, total: 2, text: 'class Queue:\n    pass\n' },
      });
    if (action.endsWith('/report-view')) {
      const record = records.get(reportDigest)!;
      const obligations = ['7', '8'].map((c) => ({ ...records.get(c.repeat(64)), digest: c.repeat(64) }));
      return route.fulfill({
        json: {
          ...record,
          digest: reportDigest,
          total: 4,
          offset: 0,
          next: null,
          obligations,
          findings: [{ ...records.get('e'.repeat(64)), digest: 'e'.repeat(64) }],
          gaps: [{ ...records.get('f'.repeat(64)), digest: 'f'.repeat(64) }],
          missing: missing ? ['missing-run'] : [],
        },
      });
    }
    if (action.endsWith('/evidence'))
      return route.fulfill({ json: { run: records.get('d'.repeat(64)), check: records.get('c'.repeat(64)) } });
    return route.fallback();
  });
  return { fake, progress, mutations };
}

test('claim review persists selection and reviewed marker without changing audit facts', async ({ page }) => {
  const { mutations } = await reviewFixture(page);
  await page.goto(path);
  await expect(page.getByText('0 of 2 reviewed')).toBeVisible();
  await page.getByRole('button', { name: /c2.*inference/ }).click();
  await expect(page).toHaveURL(/claim=c2/);
  await page.getByRole('button', { name: 'Mark Reviewed' }).click();
  await expect(page.getByText('1 of 2 reviewed')).toBeVisible();
  await page.reload();
  await expect(page.getByRole('button', { name: 'Mark Unreviewed' })).toBeVisible();
  expect(mutations.every((entry) => entry.includes('/review-progress'))).toBe(true);
});

test('report distinguishes model-only and stale outcomes and exposes unreached evidence', async ({ page }) => {
  const { mutations } = await reviewFixture(page, true);
  await page.goto(path);
  await expect(page.getByText('One supported bug was found: the second entry comes back last.')).toBeVisible();
  await page.getByRole('button', { name: 'Show Evidence' }).first().click();
  await expect(page.getByText(/Not reached/)).toBeVisible();
  await page.getByRole('button', { name: /model result with gap · o2@1/i }).click();
  await expect(page.getByText('Out of date', { exact: true })).toBeVisible();
  await expect(page.getByText(/original specification mapping is unavailable/)).toBeVisible();
  await expect(page.locator('.rw-mapping')).toHaveCount(0);
  await expect(page.getByText(/Model only/)).toBeVisible();
  expect(mutations.every((entry) => entry.includes('/review-progress'))).toBe(true);
});

for (const width of [320, 390, 768, 1024, 1440, 1920]) {
  test(`claim workspace fits ${width}px and primary action stays reachable`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await reviewFixture(page);
    await page.goto(path);
    await expect(page.getByRole('button', { name: 'Approve Specification' })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
}

test('claim workspace is keyboard reachable and has no critical or serious axe violations', async ({ page }) => {
  await reviewFixture(page);
  await page.goto(path);
  await expect(page.getByRole('button', { name: 'Approve Specification' })).toBeVisible();
  await page.keyboard.press('Tab');
  await expect(page.getByRole('link', { name: /Skip to Workspace/i })).toBeFocused();
  const results = await new AxeBuilder({ page }).analyze();
  expect(results.violations.filter((v) => v.impact === 'critical' || v.impact === 'serious')).toEqual([]);
});

test('long unbroken claim text stays within a phone viewport', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 900 });
  await reviewFixture(page, false, true);
  await page.goto(path);
  await expect(page.getByText('longidentifier'.repeat(80)).first()).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('a moving branch cannot replace the commit under review in an open form', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto(`/projects/${project.id}/audits/new`);
  const revision = page.getByRole('combobox', { name: 'Revision' });
  await expect(revision).toHaveValue(head);
  const newer = 'c'.repeat(40);
  await page.route('**/api/v1/projects/*/refs', (route) =>
    route.fulfill({ json: { head: newer, branches: [{ name: 'main', commit: newer }], tags: [], recent: [] } })
  );
  await page.evaluate(() => window.dispatchEvent(new Event('visibilitychange')));
  await expect(revision.locator('option', { hasText: 'main' })).toHaveAttribute('value', newer);
  await expect(revision).toHaveValue(head);
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect
    .poll(() => fake.requests.find((r) => r.method === 'POST' && r.path.endsWith('/audits'))?.body?.revision)
    .toBe(head);
});

test('an edit stays bound to its original version after a background refresh', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto(path);
  await page.getByRole('button', { name: 'Edit Claim', exact: true }).click();
  await page.getByLabel('Claim Text').fill('Change drafted against version one.');
  fake.reviseSpecification();
  await page.evaluate(() => window.dispatchEvent(new Event('visibilitychange')));
  await expect(page.locator('.audit-version')).toHaveText('Version 2');
  await page.getByRole('button', { name: 'Save Claim' }).click();
  await expect(page.getByText('This specification changed and was reloaded. Review it, then edit again.')).toBeVisible();
  expect(fake.requests.filter((r) => r.path.endsWith('/cas/edits')).every((r) => r.body?.baseDigest === casDigest)).toBe(
    true
  );
  expect(fake.casViews.get(auditId)?.version).toBe(2);
});

test('filtering claims and report outcomes keeps item actions on the visible selection', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto(path + '?claim=c2');
  await page.getByLabel('Filter Claims').selectOption('observation');
  await expect(page.getByRole('article').getByRole('heading', { name: 'c1' })).toBeVisible();
  await page.getByLabel('Search Claims').fill('nonexistent');
  await expect(page.getByRole('button', { name: 'Edit Claim' })).toHaveCount(0);
  fake.finish('awaiting_review', { report: { digest: reportDigest, state: 'draft' } });
  await page.goto(path);
  await page.getByLabel('Filter Items').selectOption('historical');
  await expect(page.getByText('Out of date', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Mark Reviewed', exact: true }).click();
  await expect(page.getByRole('button', { name: /✓ model result with gap · o2@1/i })).toBeVisible();
  await page.getByLabel('Search Report').fill('nonexistent');
  await expect(page.getByRole('button', { name: 'Mark Unreviewed' })).toHaveCount(0);
});

test('a chat link on a phone reveals the cited claim even when filters hide it', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 });
  const { fake } = await reviewFixture(page);
  fake.chats.set(auditId, [
    {
      role: 'assistant',
      text: 'See the specification.',
      links: [{ digest: 'a'.repeat(64), kind: 'claim', label: 'Claim c1' }],
    },
  ]);
  await page.goto(path);
  await page.getByLabel('Filter Claims').selectOption('inference');
  await page.getByRole('button', { name: 'Chat', exact: true }).click();
  await page.getByRole('button', { name: 'Claim c1' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.locator('#claim-c1')).toBeFocused();
  await expect(page.locator('#claim-c1')).toBeInViewport();
});

test('a chat citation to an older claim with identical text opens the exact linked record', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  const old = '5'.repeat(64);
  fake.records.set(old, { ...fake.records.get('a'.repeat(64)), acceptance: ['Original acceptance criterion'] });
  fake.chats.set(auditId, [
    { role: 'assistant', text: 'Earlier draft', links: [{ digest: old, kind: 'claim', label: 'Previous claim' }] },
  ]);
  await page.goto(path);
  await page.getByRole('button', { name: 'Chat', exact: true }).click();
  await page.getByRole('button', { name: 'Previous claim' }).click();
  const record = page.getByRole('dialog', { name: 'Linked Record' });
  await record.getByText('Full Record').click();
  await expect(record.getByText(/Original acceptance criterion/)).toBeVisible();
  await expect(page).toHaveURL(path);
});

test('the highlighted mismatch belongs to the selected obligation in a shared trace', async ({ page }) => {
  await reviewFixture(page, true);
  const records = reportRecords();
  const check = records.get('c'.repeat(64))!;
  const run = records.get('d'.repeat(64))!;
  check.obligations.push('other@1');
  check.body.steps[0].expect.obligations = ['other@1'];
  run.observations[0].matched = false;
  run.observations[0].observed = { kind: 'raises', exception: 'ValueError' };
  await page.route('**/api/v1/audits/*/evidence**', (route) => route.fulfill({ json: { check, run } }));
  await page.goto(path);
  await expect(page.getByText('First mismatch · s2')).toBeVisible();
  await page.getByRole('button', { name: 'Show Evidence' }).first().click();
  await expect(page.getByText('Raises ValueError')).toBeVisible();
});

test('new audit presents revision and limits without starting an audit on inspection', async ({ page }) => {
  const { fake, mutations } = await reviewFixture(page);
  await page.goto(`/projects/${project.id}/audits/new`);
  await expect(page.getByRole('button', { name: 'Start Audit', exact: true })).toBeVisible();
  await expect(page.getByText(/automatic|automatically/i).first()).toBeVisible();
  expect(fake.requests.filter((request) => request.method === 'POST' && request.path.endsWith('/audits'))).toEqual([]);
  expect(mutations).toEqual([]);
});

test('report identifies unavailable records rather than silently presenting complete evidence', async ({ page }) => {
  await reviewFixture(page, true, false, true);
  await page.goto(path);
  await expect(page.getByRole('status').filter({ hasText: 'missing-run' })).toBeVisible();
});

test('keyboard search opens and closes without changing the audit', async ({ page }) => {
  const { mutations } = await reviewFixture(page);
  await page.goto(path);
  await expect(page.getByRole('button', { name: 'Approve Specification' })).toBeVisible();
  await page.keyboard.press('Control+k');
  await expect(page.getByRole('dialog', { name: 'Search Workspace' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: 'Search Workspace' })).toHaveCount(0);
  expect(mutations).toEqual([]);
});

test('settings switch persists workspace, density and theme across reloads', async ({ page }) => {
  await reviewFixture(page);
  let settings: Record<string, unknown> = { theme: 'system', workspace: 'classic' };
  await page.route('**/api/v1/**', async (route) => {
    const request = route.request(),
      pathname = new URL(request.url()).pathname;
    if (pathname.endsWith('/state')) return route.fulfill({ json: { ...snapshot, settings } });
    if (pathname.endsWith('/settings') && request.method() === 'PATCH') {
      settings = { ...settings, ...request.postDataJSON() };
      return route.fulfill({ json: settings });
    }
    return route.fallback();
  });
  await page.goto('/settings');
  await page.getByRole('combobox', { name: 'Workspace', exact: true }).selectOption('review');
  await expect(page.getByLabel('Density')).toBeVisible();
  await page.getByLabel('Density').selectOption('compact');
  await expect(page.getByLabel('Density')).toHaveValue('compact');
  await page.getByRole('combobox', { name: 'Theme', exact: true }).selectOption('dark');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await page.reload();
  await expect(page.getByRole('combobox', { name: 'Workspace', exact: true })).toHaveValue('review');
  await expect(page.getByLabel('Density')).toHaveValue('compact');
  await expect(page.getByRole('combobox', { name: 'Theme', exact: true })).toHaveValue('dark');
  await page.getByRole('combobox', { name: 'Workspace', exact: true }).selectOption('classic');
  await expect(page.getByLabel('Density')).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole('combobox', { name: 'Workspace', exact: true })).toHaveValue('classic');
});

test('thirty claims keep the approval action inside the initial viewport', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { fake } = await reviewFixture(page);
  const claims = Array.from({ length: 30 }, (_, i) => ({
    id: `c${i + 1}`,
    parent: null,
    text: `Claim ${i + 1}`,
    kind: 'observation',
    sources: [],
    acceptance: [],
    dependsOn: [],
    assumptions: [],
  }));
  fake.casViews.set(auditId, casView({ claims }));
  await page.goto(path);
  await expect(page.getByText('0 of 30 reviewed')).toBeVisible();
  const box = await page.getByRole('button', { name: 'Approve Specification' }).boundingBox();
  expect(box).not.toBeNull();
  expect(box!.y).toBeGreaterThanOrEqual(0);
  expect(box!.y + box!.height).toBeLessThanOrEqual(900);
});

test('thirteen gap outcomes keep review completion inside the initial viewport', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await reviewFixture(page, true);
  await page.route('**/api/v1/audits/*/report-view**', (route) => {
    const record = reportRecords().get(reportDigest)!;
    const results = Array.from({ length: 13 }, (_, i) => ({
      obligation: `o${i + 1}@1`,
      cornerstone: false,
      result: 'gap',
      evidence: 'behavioral',
      coverage: '',
      limits: '',
      applicability: 'implementation',
      fresh: true,
      replay: [],
    }));
    const obligations = results.map((_, i) => ({
      id: `o${i + 1}`,
      version: 1,
      statement: `Obligation ${i + 1}`,
      claim_ids: [],
      assumptions: [],
      cornerstone: false,
      evidence: 'behavioral',
      qualification: { status: 'qualified', notes: '' },
      depends: [],
      digest: i.toString(16).padStart(64, '0'),
    }));
    return route.fulfill({
      json: {
        ...record,
        digest: reportDigest,
        total: 13,
        offset: 0,
        next: null,
        results,
        obligations,
        findings: [],
        gaps: [],
        missing: [],
      },
    });
  });
  await page.goto(path);
  await expect(page.getByRole('button', { name: /gap · o13@1/i })).toBeVisible();
  const box = await page.getByRole('button', { name: 'Mark Review Complete' }).boundingBox();
  expect(box).not.toBeNull();
  expect(box!.y).toBeGreaterThanOrEqual(0);
  expect(box!.y + box!.height).toBeLessThanOrEqual(900);
});

test('comparison shows scope and trace input differences, limits reports to this project, and prefills a re-audit', async ({
  page,
}) => {
  const { fake, mutations } = await reviewFixture(page, true);
  const priorId = 'audit-prior',
    otherId = 'audit-other-project';
  const priorDigest = '9'.repeat(64),
    targetDigest = reportDigest;
  fake.seed(
    detail({
      id: priorId,
      status: 'published',
      created: '2026-12-10T12:00:00Z',
      revision: 'c'.repeat(40),
      report: { digest: priorDigest, state: 'published' },
    })
  );
  fake.seed(
    detail({
      id: auditId,
      status: 'published',
      created: '2026-12-11T12:00:00Z',
      prior: { auditId: priorId, revision: 'c'.repeat(40), reportDigest: priorDigest },
      report: { digest: targetDigest, state: 'published' },
    })
  );
  fake.seed(
    detail({
      id: otherId,
      repo: '/tmp/other-project',
      status: 'published',
      report: { digest: '8'.repeat(64), state: 'published' },
    })
  );
  const records = reportRecords();
  const baseReport = records.get(reportDigest)!;
  const obligation = { ...records.get('7'.repeat(64)), digest: '7'.repeat(64) };
  await page.route('**/api/v1/audits/*/report-view**', (route) => {
    const isPrior = new URL(route.request().url()).pathname.includes(priorId);
    return route.fulfill({
      json: {
        ...baseReport,
        state: 'published',
        digest: isPrior ? priorDigest : targetDigest,
        revision: isPrior ? 'c'.repeat(40) : head,
        scope: isPrior ? { paths: ['src/old.py'], note: 'Old scope' } : { paths: ['src/queue.py'], note: 'Queue scope' },
        total: 1,
        offset: 0,
        next: null,
        results: [{ ...baseReport.results[0], replay: ['d'.repeat(64)] }],
        obligations: [obligation],
        findings: [],
        gaps: [],
        missing: [],
      },
    });
  });
  await page.route('**/api/v1/audits/*/evidence**', (route) => {
    const isPrior = new URL(route.request().url()).pathname.includes(priorId);
    const check = structuredClone(records.get('c'.repeat(64))!);
    check.body.initial_state = { input: isPrior ? 'before' : 'after' };
    return route.fulfill({ json: { run: records.get('d'.repeat(64)), check } });
  });
  await page.goto(`/projects/${project.id}/compare?to=${auditId}`);
  await expect(page.getByText(/Scope changed/)).toBeVisible();
  await expect(page.getByText(/Different inputs · initial state/)).toBeVisible();
  await expect(page.getByText('src/old.py')).toBeVisible();
  await expect(page.getByText('Scope: src/queue.py', { exact: true })).toBeVisible();
  await expect(page.getByRole('combobox', { name: 'From' }).locator('option')).toHaveCount(3);
  await page.getByRole('button', { name: 'Show Evidence' }).first().click();
  await page.getByRole('button', { name: 'Show Evidence' }).last().click();
  await expect(page.getByText('{"input":"before"}', { exact: true })).toBeVisible();
  await expect(page.getByText('{"input":"after"}', { exact: true })).toBeVisible();
  await page.getByRole('link', { name: 'Prepare Re-Audit' }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/${project.id}/audits/new\\?prior=${auditId}`));
  await expect(page.getByLabel('Note')).toHaveValue('Queue scope');
  await page.getByRole('button', { name: 'Expand src' }).click();
  await expect(page.getByRole('checkbox', { name: 'src/queue.py' })).toBeChecked();
  expect(mutations).toEqual([]);
});

for (const width of [320, 390, 768]) {
  test(`report evidence fits ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await reviewFixture(page, true);
    await page.goto(path);
    await page.getByRole('button', { name: 'Show Evidence' }).first().click();
    await expect(page.getByText('Not reached', { exact: true }).first()).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
}

test('report review has no critical or serious automated accessibility violations', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  await expect(page.getByRole('button', { name: 'Mark Review Complete' })).toBeVisible();
  const results = await new AxeBuilder({ page }).analyze();
  expect(results.violations.filter((v) => v.impact === 'critical' || v.impact === 'serious')).toEqual([]);
});

test('keyboard palette filters projects and navigates the selected result', async ({ page }) => {
  const { mutations } = await reviewFixture(page);
  await page.goto(path);
  await expect(page.getByRole('button', { name: 'Approve Specification' })).toBeVisible();
  await page.keyboard.press('Control+k');
  const input = page.getByRole('combobox', { name: 'Search projects, audits, revisions and actions' });
  await input.fill('not-a-match');
  await expect(page.getByRole('status').filter({ hasText: 'No matches' })).toBeVisible();
  await input.fill('Clamp');
  await expect(page.getByRole('option', { name: /New Audit · Clamp/ })).toBeVisible();
  await input.press('ArrowDown');
  await expect(page.getByRole('option', { name: /New Audit · Clamp/ })).toHaveAttribute('aria-selected', 'true');
  await input.press('Enter');
  await expect(page).toHaveURL(`/projects/${project.id}/audits/new`);
  expect(mutations).toEqual([]);
});

for (const report of [false, true]) {
  test(`one phone tap opens and focuses a different ${report ? 'report item' : 'claim'}`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 900 });
    await reviewFixture(page, report);
    await page.goto(path);
    const list = page.getByRole('navigation', { name: 'Review items' });
    const target = list.locator('button[data-review-item]:not([aria-current]):not(.button)').first();
    await target.click();
    const reading = page.locator('.review-reading');
    await expect(reading).toBeFocused();
    await expect.poll(async () => (await reading.boundingBox())!.y).toBeLessThan(160);
  });
}

test('verification round exhaustion focuses the limiting field and never silently resumes', async ({ page }) => {
  const { fake, mutations } = await reviewFixture(page);
  const audit = detail({ status: 'held', holdAction: 'raise_budget', holdReason: 'Verification round limit reached' });
  audit.meter.resumeFrom = 'verifying';
  audit.meter.rounds.scl = audit.budget.sclRounds;
  audit.meter.rounds.ivl = audit.budget.ivlRounds;
  fake.seed(audit);
  await page.goto(path);
  await expect(page.getByText('Verification rounds exhausted')).toBeVisible();
  await page.getByRole('button', { name: 'Raise Budget' }).click();
  await expect(page.getByLabel('Verification Rounds')).toBeFocused();
  await page.getByRole('button', { name: 'Save and Resume' }).click();
  await expect(page.getByRole('alert')).toContainText('verification rounds');
  expect(mutations).toEqual([]);
  await page.getByLabel('Verification Rounds').fill('7');
  await page.getByRole('button', { name: 'Save and Resume' }).click();
  await expect.poll(() => mutations).toEqual([`PUT /api/v1/audits/${auditId}/budget`, `POST /api/v1/audits/${auditId}/run`]);
  expect(fake.requests.find((r) => r.method === 'PUT')?.body).toMatchObject({ sclRounds: 6, ivlRounds: 7 });
});

test('phone drawer exposes the project links and restores keyboard focus on Escape', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await reviewFixture(page);
  await page.goto(path);
  const toggle = page.getByRole('button', { name: 'Toggle Navigation' });
  await toggle.click();
  const link = page.getByRole('link', { name: 'Settings', exact: true });
  await expect(link).toBeInViewport();
  await page.keyboard.press('Escape');
  await expect(toggle).toBeFocused();
  await expect(link).not.toBeVisible();
  await toggle.click();
  await page.getByRole('link', { name: 'Inbox' }).click();
  await expect(page.getByRole('heading', { name: 'Inbox' })).toBeVisible();
});
