import { test, expect, type Page } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { FakeAudits, assumptions, auditId, casView, claims, detail, head, reportDigest, reportGaps, reportRecords } from '../fixtures/audit';
import { project, runningSystem, snapshot } from '../fixtures/ui';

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
              examples: [],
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
          rejected: [{ ...records.get('0'.repeat(64)), digest: '0'.repeat(64) }],
          gaps: reportGaps(records),
          missing: missing ? ['missing-run'] : [],
        },
      });
    }
    if (action.endsWith('/evidence')) {
      const recorded = records.get(url.searchParams.get('run') ?? 'd'.repeat(64))!;
      // A native run is not a run: it has no check to show or replay.
      if ('command' in recorded) return route.fulfill({ json: { native: recorded } });
      const replays = fake.replays.filter((item) => item.run === url.searchParams.get('run'));
      return route.fulfill({ json: { run: recorded, check: records.get(String((recorded as { check: string }).check)), replays } });
    }
    return route.fallback();
  });
  return { fake, progress, mutations, records };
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
  await expect(page.getByText(/Not reached/).first()).toBeVisible();
  await page.getByRole('button', { name: /model result with gap · o2@1/i }).click();
  await expect(page.getByText('Out of date', { exact: true })).toBeVisible();
  await expect(page.getByText(/original specification mapping is unavailable/)).toBeVisible();
  await expect(page.locator('.rw-mapping')).toHaveCount(0);
  await expect(page.getByText(/Model only/)).toBeVisible();
  expect(mutations.every((entry) => entry.includes('/review-progress'))).toBe(true);
});

test('a result lists what it does not cover as separate items', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  await page.getByRole('button', { name: /model result with gap · o2@1/i }).click();
  const facts = page.locator('.rw-facts > div', { has: page.getByText('Not Covered', { exact: true }) });
  await expect(facts.locator('li')).toHaveText(['Model only.']);
});

test('a result shows its cost in one line, and the report shows the cost no obligation holds', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  await expect(page.getByText(/Cost Not Tied to an Obligation · \$0\.03 · 1 model call · 1 run · 12 s/)).toBeVisible();
  await page.getByRole('button', { name: /model result with gap · o2@1/i }).click();
  const facts = page.locator('.rw-facts > div', { has: page.getByText('Cost', { exact: true }) });
  await expect(facts.locator('dd')).toHaveText('$0.04 · 2 model calls · 0 runs · 9 s');
});

test('rejected findings sit in a collapsed section, and opening it shows each review with its reason', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  const section = page.locator('details.rw-rejected');
  await expect(section.locator('summary')).toHaveText('Rejected Findings · 1');
  await expect(section.getByText('The second entry may come back last.')).toBeHidden();
  await section.locator('summary').click();
  await expect(section.getByText('The second entry may come back last.')).toBeVisible();
  await expect(section.getByText('Blind review, assessed open')).toBeVisible();
  await expect(section.getByText('assessed open: the runs do not settle it')).toBeVisible();
});

test('a suspected defect is listed as a question with its sources and the reason, and only when there is one', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  const section = page.locator('details.rw-suspected');
  await expect(section.locator('summary')).toHaveText('Suspected Defect, Not Reproduced · 1');
  await expect(section.getByText('The README says a full queue raises an error, while enqueue returns None.')).toBeVisible();
  await expect(section.getByText('README.md:12-14')).toBeVisible();
  await expect(section.getByText('src/queue.py', { exact: true })).toBeVisible();
  await expect(section.getByText('No check could show it.')).toBeVisible();
  await expect(section).toContainText('not bugs');
});

test('a result shows its conflicting evidence, and each conflict opens without a Replay button', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  const count = page.locator('.rw-facts > div', { has: page.getByText('Conflicting Evidence', { exact: true }) });
  await expect(count).toContainText('2');
  const conflicts = page.locator('.rw-evidence', { hasText: 'Conflicts With This Result' });
  await expect(conflicts).toHaveCount(2);
  const trace = conflicts.first();
  await trace.getByRole('button', { name: 'Show Evidence' }).click();
  await expect(trace.getByRole('heading', { name: 'Recorded Trace' })).toBeVisible();
  await expect(trace.getByRole('button', { name: 'Replay', exact: true })).toHaveCount(0);
  const native = conflicts.last();
  await native.getByRole('button', { name: 'Show Evidence' }).click();
  await expect(native.getByRole('heading', { name: "Target's Own Tests" })).toBeVisible();
  await expect(native.locator('.rw-record p').filter({ hasText: /^Passed$/ })).toBeVisible();
  await expect(native.locator('code', { hasText: 'uv run pytest tests/unit' })).toBeVisible();
  await expect(native.getByText('3 passed in 0.12s')).toHaveCount(1);
  await expect(native.getByRole('button', { name: 'Replay', exact: true })).toHaveCount(0);
});

test('a bug shows its smallest reproduction as a step count, and that run opens with its trace', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  const fact = page.locator('.rw-facts > div', { has: page.getByText('Smallest Reproduction', { exact: true }) });
  await expect(fact).toContainText('3 → 2 steps');
  const reduced = page.locator('.rw-evidence', { has: page.locator(`code[title="${'2'.repeat(64)}"]`) });
  await reduced.getByRole('button', { name: 'Show Evidence' }).click();
  await expect(reduced.getByRole('heading', { name: 'Recorded Trace' })).toBeVisible();
});

test('a proof run shows its checked statement beside the obligation, its assumptions and its checker', async ({ page }) => {
  await reviewFixture(page, true);
  const check = {
    id: 'z1',
    kind: 'z3',
    obligations: ['o1@1'],
    controls: { known_good: [], known_bad: [] },
    coverage: 'src/queue.py',
    qualification: { status: 'qualified', notes: '' },
    depends: ['7'.repeat(64)],
    body: {
      source: '(assert (! (not true) :named negated_property))',
      stated_property: 'Every dequeue returns the oldest entry of a non-empty queue.',
      assumptions: ['One consumer'],
      model_of: [{ path: 'src/queue.py', lines: [1, 2], target: 'Queue', operation: 'dequeue', transitions: 'removes the head' }],
    },
  };
  const run = {
    check: 'h'.repeat(64),
    revision: head,
    image: 'hypertrial-z3:4.13.4',
    tool: { package_version: '0.1.3', package_digest: '9'.repeat(64), checker: { engine: 'z3', version: '4.13.4', image_id: 'sha256:1' } },
    outcome: 'passed',
    observations: [],
    unattempted: [],
    limits: [],
    proof: { status: 'validated', detail: 'z3 proved the negation unsatisfiable', counterexample: null },
    depends: ['h'.repeat(64)],
  };
  // The bug row's replayed run is served as this proof, so the proof section is the one under test.
  await page.route('**/api/v1/audits/*/evidence**', (route) =>
    new URL(route.request().url()).searchParams.get('run') === 'd'.repeat(64)
      ? route.fulfill({ json: { run, check, replays: [] } })
      : route.fallback()
  );
  await page.goto(path);
  await page.getByRole('button', { name: 'Show Evidence' }).first().click();
  const proof = page.locator('.rw-record', { has: page.getByText('Checked Statement', { exact: true }) });
  await expect(proof.getByText('Obligation', { exact: true })).toBeVisible();
  await expect(proof.getByText('Dequeue returns the oldest entry.')).toBeVisible();
  await expect(proof.getByText('Every dequeue returns the oldest entry of a non-empty queue.', { exact: true })).toBeVisible();
  await expect(proof.getByText('One consumer', { exact: true })).toBeVisible();
  await expect(proof.locator('code', { hasText: 'Queue.dequeue' })).toBeVisible();
  await expect(proof.getByText('z3 4.13.4', { exact: true })).toBeVisible();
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

test('a reviewer changes one example of a claim, and the edit saves that example with its claim', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto(`${path}?claim=c1`);
  await page.getByRole('button', { name: 'Edit Claim', exact: true }).click();
  await page.getByLabel('Result').nth(1).fill('B is returned twice');
  await page.getByRole('button', { name: 'Save Claim' }).click();
  await expect(page.locator('.audit-version')).toHaveText('Version 2');
  await expect(page.getByText('B is returned twice')).toBeVisible();
  const edit = fake.requests.filter((r) => r.path.endsWith('/cas/edits')).at(-1)?.body as {
    edits: { op: string; claim: { id: string; examples: unknown[] } }[];
  };
  expect(edit.edits[0].op).toBe('update_claim');
  expect(edit.edits[0].claim.id).toBe('c1');
  expect(edit.edits[0].claim.examples).toEqual([
    { kind: 'accepted', start: 'Queue holds A, then B', action: 'Dequeue', result: 'A is returned' },
    { kind: 'forbidden', start: 'Queue holds A, then B', action: 'Dequeue', result: 'B is returned twice' },
  ]);
});

test('a comparison states each changed example and assumption, and selects an affected claim from the summary', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  const currentDigest = '2'.repeat(64);
  // Version 2 changes one accepted example of c2 and the text of assumption a1, which c2 cites.
  const changedClaims = claims.map((claim) =>
    claim.id === 'c2'
      ? { ...claim, examples: claim.examples.map((example) => (example.kind === 'accepted' ? { ...example, result: 'A is returned once and the queue stays empty' } : example)) }
      : claim
  );
  const changedAssumptions = assumptions.map((item) => ({ ...item, version: 2, text: 'Two consumers never read at once.' }));
  fake.casViews.set(auditId, casView({ digest: currentDigest, version: 2, claims: changedClaims, assumptions: changedAssumptions }));
  // Version 1 is the comparison: the history lists it, and a read of it returns the first version.
  await page.route('**/api/v1/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/cas/history'))
      return route.fulfill({ json: { versions: [{ digest: currentDigest, version: 2, status: 'unqualified' }, { digest: casDigest, version: 1, status: 'qualified' }], partial: false } });
    if (url.pathname.endsWith('/cas') && url.searchParams.get('digest') === casDigest) return route.fulfill({ json: casView() });
    return route.fallback();
  });
  await page.goto(`${path}?claim=c1`);
  await page.getByLabel('Compare With Version').selectOption(casDigest);
  const summary = page.getByRole('region', { name: 'What Changed' });
  await expect(summary.getByText('Claim c2 changed what it accepts: now Queue holds A → Dequeue twice → A is returned once and the queue stays empty, was Queue holds A → Dequeue twice → A is returned once, then the queue is empty.')).toBeVisible();
  await expect(summary.getByText('Assumption a1 changed from version 1 to version 2 (text).')).toBeVisible();
  await summary.getByRole('button', { name: 'Show Claim c2', exact: true }).first().click();
  await expect(page).toHaveURL(/claim=c2/);
  await expect(page.locator('article#claim-c2')).toBeVisible();
});

test('a reviewer edits an assumption text, and the edit saves it by ID as set_assumption', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto(`${path}?claim=c2`);
  await page.getByRole('button', { name: 'Edit Assumption a1', exact: true }).click();
  await page.getByLabel('Assumption Text').fill('Two consumers never read at once.');
  await page.getByRole('button', { name: 'Save Assumption' }).click();
  await expect(page.locator('.audit-version')).toHaveText('Version 2');
  const edit = fake.requests.filter((r) => r.path.endsWith('/cas/edits')).at(-1)?.body as {
    edits: { op: string; assumption: unknown }[];
  };
  expect(edit.edits[0].op).toBe('set_assumption');
  expect(edit.edits[0].assumption).toEqual({
    id: 'a1',
    text: 'Two consumers never read at once.',
    justification: 'The only reader is the worker loop.',
    scope: 'The in-process queue.',
    invalidatedWhen: 'A second reader starts.',
    dependsOn: [],
  });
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
  fake.records.set(old, { ...fake.records.get('a'.repeat(64)), examples: [{ kind: 'accepted', start: 'Original start', action: 'Original action', result: 'Original result' }] });
  fake.chats.set(auditId, [
    { role: 'assistant', text: 'Earlier draft', links: [{ digest: old, kind: 'claim', label: 'Previous claim' }] },
  ]);
  await page.goto(path);
  await page.getByRole('button', { name: 'Chat', exact: true }).click();
  await page.getByRole('button', { name: 'Previous claim' }).click();
  const record = page.getByRole('dialog', { name: 'Linked Record' });
  await record.getByText('Full Record').click();
  await expect(record.getByText(/Original start/)).toBeVisible();
  await expect(page).toHaveURL(path);
});

test('a run lists its stored replays newest last, with environment differences and unavailable reasons, and a new replay joins them', async ({ page }) => {
  const { fake } = await reviewFixture(page, true);
  const records = reportRecords();
  const check = records.get('c'.repeat(64))!;
  const recorded = records.get('d'.repeat(64))!;
  await page.goto(path);
  await page.getByRole('button', { name: 'Show Evidence for Run dddddddddd' }).first().click();
  const list = page.locator('.rw-replays li');
  await expect(list).toHaveCount(2);
  await expect(list.nth(0)).toContainText('Environment differs; observations match.');
  await expect(list.nth(0)).toContainText('Environment · image · recorded python:3.12 · replayed python:3.13');
  await expect(list.nth(1)).toHaveAttribute('data-unavailable', 'true');
  await expect(list.nth(1)).toContainText('Unavailable · The runner VM is not running');

  const replay = page.getByRole('button', { name: 'Replay Run dddddddddd' }).first();
  const changed = structuredClone(recorded);
  changed.observations[1].observed = { kind: 'returns', value: 'a' };
  changed.observations[1].matched = true;
  fake.replay = { recorded, check, replayed: changed, differences: [{ step: 's2', observation: 'e2', field: null, recorded: recorded.observations[1], replayed: changed.observations[1] }], missing: null };
  await replay.click();
  await expect(list).toHaveCount(3);
  await expect(list.nth(2)).toContainText('First difference · step s2');
  await expect(page.locator('.rw-record span[aria-live="polite"]')).toHaveText('First difference · step s2');
  await expect(list.nth(2)).toContainText('Step s2 · e2 · recorded Returns "b" · replayed Returns "a"');
  await expect(page.locator('.rw-trace li').nth(1).getByText('Differs', { exact: true })).toBeVisible();
  await expect(page.locator('.rw-trace li').nth(0).getByText('Differs', { exact: true })).toHaveCount(0);
  await expect(page.locator('.rw-trace li').nth(1).getByText('Replayed')).toBeVisible();

  const gap = 'The runner cannot replay this check: The runner VM is not running';
  fake.replay = { recorded, check, replayed: null, differences: [], missing: gap };
  await replay.click();
  await expect(list).toHaveCount(4);
  await expect(list.nth(3)).toContainText(`Unavailable · ${gap}`);
  await expect(page.locator('.rw-trace li').nth(1).getByText('Differs', { exact: true })).toBeVisible();
  await expect(page.getByText('Recorded Trace')).toBeVisible();
  await expect(replay).toBeEnabled();
});

test('a finding walks to its obligation, the claim and its pinned source, and back from the claim to the obligation and its run', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  await page.getByRole('button', { name: /Finding · f1/ }).click();
  await page.locator('.rw-detail p', { hasText: 'Obligation · ' }).getByRole('button', { name: 'o1@1', exact: true }).click();
  await expect(page.locator('.rw-result-label')).toContainText('o1@1');
  const mapping = page.locator('.rw-mapping');
  await expect(mapping).toContainText('Queue entries are ordered by arrival.');
  await mapping.locator('details summary', { hasText: 'src/queue.py' }).click();
  await mapping.getByRole('button', { name: 'View Pinned Source' }).click();
  await expect(mapping).toContainText('class Queue:');

  await mapping.getByRole('button', { name: 'o1@1', exact: true }).click();
  await page.locator('.rw-detail .rw-evidence').first().getByRole('button', { name: 'Show Evidence' }).click();
  const evidence = page.locator('.rw-detail .rw-record').first();
  await expect(evidence.getByRole('button', { name: 'f1', exact: true })).toBeVisible();
  await evidence.getByRole('button', { name: 'f1', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Finding · f1' })).toBeVisible();
});

test('a result states its method from its runs, and an established result observed only in traces says so', async ({ page }) => {
  const { records } = await reviewFixture(page, true);
  records.get(reportDigest)!.results[0].result = 'established';
  await page.goto(path);
  const method = page.locator('.rw-facts > div', { has: page.getByText('Method', { exact: true }) });
  await expect(method).toContainText('Trace');
  await expect(method).toContainText('Observed within the executions run, not proven for all inputs.');
  await expect(page.getByText('Established within the recorded checks and their limits.')).toHaveCount(0);
});

test('a link to an item the filters hide clears the filters and opens that item', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  await page.getByLabel('Filter Items').selectOption('bug');
  await page.getByRole('button', { name: 'Show Evidence for Run dddddddddd' }).first().click();
  await page.locator('.rw-detail .rw-record').first().getByRole('button', { name: 'f1', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Finding · f1' })).toBeVisible();
  await expect(page.getByLabel('Filter Items')).toHaveValue('all');
});

test('the observed-only note waits for every run and is withheld when one run fails', async ({ page }) => {
  const { records } = await reviewFixture(page, true);
  records.get(reportDigest)!.results[0].result = 'established';
  // The reduced run is the second run of the result; the first run's trace loads before it fails.
  await page.route('**/api/v1/audits/*/evidence**', (route) =>
    new URL(route.request().url()).searchParams.get('run') === '2'.repeat(64)
      ? route.fulfill({ status: 500, json: { error: 'Evidence unavailable.' } })
      : route.fallback()
  );
  await page.goto(path);
  const method = page.locator('.rw-facts > div', { has: page.getByText('Method', { exact: true }) });
  await expect(method).toContainText('Unavailable');
  await expect(method).not.toContainText('Observed within the executions run');
});

test('a result states its evidence standard beside its verdict', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  const standard = page.locator('.rw-facts > div', { has: page.getByText('Evidence Standard', { exact: true }) });
  await expect(standard).toContainText('Behavioral · observed in executions, not proven for every input');
});

test('a claim gap is labelled as a claim, not as an obligation', async ({ page }) => {
  const { records } = await reviewFixture(page, true);
  records.get('p'.repeat(64))!.ref = 'c1';
  await page.goto(path);
  await page.getByRole('button', { name: 'Gap Record · c1' }).click();
  await expect(page.locator('.rw-detail p', { hasText: 'Claim · c1' })).toBeVisible();
  await expect(page.locator('.rw-detail p', { hasText: 'Obligation · ' })).toHaveCount(0);
});

test('a gap record shows the assumptions of its obligation', async ({ page }) => {
  const { records } = await reviewFixture(page, true);
  records.get('7'.repeat(64))!.assumptions = ['A1'];
  await page.goto(path);
  await page.getByRole('button', { name: 'Gap Record · o1@1' }).click();
  await expect(page.getByText('Assumptions · A1')).toBeVisible();
});

test('a cornerstone gap is marked and lists its affected claims, apart from a peripheral gap', async ({ page }) => {
  await reviewFixture(page, true);
  await page.goto(path);
  const cornerstone = page.getByRole('button', { name: /Cornerstone Gap Record · o1@1/ });
  const peripheral = page.getByRole('button', { name: /^Gap Record · o2@1/ });
  await expect(peripheral).toBeVisible();
  await cornerstone.click();
  await expect(page.locator('.rw-detail .rw-cornerstone')).toHaveText('Cornerstone');
  await expect(page.locator('.rw-detail p', { hasText: 'Affected Claims · 1' })).toBeVisible();
  await expect(page.locator('.rw-mapping')).toContainText('Queue entries are ordered by arrival.');
  await peripheral.click();
  await expect(page.locator('.rw-detail .rw-cornerstone')).toHaveCount(0);
  await expect(page.locator('.rw-mapping')).toContainText('Each entry is returned once.');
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
  await page.route('**/api/v1/audits/*/evidence**', (route) => route.fulfill({ json: { check, run, replays: [] } }));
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
    examples: [],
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
      formal_coverage: 'none',
      concrete_coverage: '',
      limits: [],
      applicability: 'implementation',
      fresh: true,
      replay: [],
      conflicts: [],
      cost: { dollars: 0, model_calls: 0, checker_runs: 0, seconds: 0 },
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
        guidance: [],
        obligations,
        findings: [],
        rejected: [],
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
        total: isPrior ? 1 : 2,
        offset: 0,
        next: null,
        results: [{ ...baseReport.results[0], replay: ['d'.repeat(64)], prior_note: isPrior ? null : 'The prior audit reported this obligation as established.' },
          // A gap whose obligation the prior audit settled is not fresh, so it is listed as historical.
          ...(isPrior ? [] : [{ ...baseReport.results[0], obligation: 'o9@1', result: 'gap', fresh: false, replay: [], prior_note: 'The prior audit reported o9 as a bug.' }])],
        guidance: [],
        obligations: isPrior ? [obligation] : [obligation, { ...obligation, digest: '9'.repeat(64), id: 'o9', version: 1 }],
        findings: [],
        rejected: [],
        gaps: [],
        missing: [],
      },
    });
  });
  await page.route('**/api/v1/audits/*/evidence**', (route) => {
    const isPrior = new URL(route.request().url()).pathname.includes(priorId);
    const check = structuredClone(records.get('c'.repeat(64))!);
    check.body.initial_state = { input: isPrior ? 'before' : 'after' };
    return route.fulfill({ json: { run: records.get('d'.repeat(64)), check, replays: [] } });
  });
  await page.goto(`/projects/${project.id}/compare?to=${auditId}`);
  await expect(page.getByText(/Scope changed/)).toBeVisible();
  await expect(page.getByText(/Different inputs · initial state/)).toBeVisible();
  await expect(page.getByText('Prior Result · The prior audit reported this obligation as established.')).toHaveCount(1);
  await expect(page.getByText('Prior Result · The prior audit reported o9 as a bug.')).toBeVisible();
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
  audit.meter.rounds.cas = audit.budget.sclRounds;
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

test('a dollar hold while deriving obligations does not ask for more rounds when only the claims used theirs', async ({ page }) => {
  const { fake, mutations } = await reviewFixture(page);
  const audit = detail({ status: 'held', holdAction: 'raise_budget', holdReason: 'Dollar budget reached' });
  audit.meter.resumeFrom = 'deriving_fas';
  audit.meter.rounds = { cas: audit.budget.sclRounds, fas: 0, reentry: 0, ivl: 0 };
  fake.seed(audit);
  await page.goto(path);
  await page.getByRole('button', { name: 'Raise Budget' }).click();
  await expect(page.getByText('Specification rounds exhausted')).toHaveCount(0);
  await page.getByRole('button', { name: 'Save and Resume' }).click();
  await expect.poll(() => mutations).toEqual([`PUT /api/v1/audits/${auditId}/budget`, `POST /api/v1/audits/${auditId}/run`]);
});

test('phone drawer exposes the project links and restores keyboard focus on Escape', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await reviewFixture(page);
  await page.goto(path);
  const toggle = page.getByRole('button', { name: 'Toggle Navigation' });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByRole('link', { name: 'Inbox' })).toBeFocused();
  const link = page.getByRole('link', { name: 'Settings', exact: true });
  await expect(link).toBeInViewport();
  await page.keyboard.press('Escape');
  await expect(toggle).toBeFocused();
  await expect(link).not.toBeVisible();
  await toggle.click();
  await page.getByRole('link', { name: 'Inbox' }).click();
  await expect(page.getByRole('heading', { name: 'Inbox' })).toBeVisible();
});

for (const report of [false, true]) {
  test(
    'short phone exposes the first ' + (report ? 'report item' : 'claim') + ' below its filters and returns to it',
    async ({ page }) => {
      await page.setViewportSize({ width: 320, height: 660 });
      await reviewFixture(page, report);
      await page.goto(path);
      const list = page.getByRole('navigation', { name: 'Review items' });
      const selected = list.locator('button[aria-current="true"]');
      await expect(selected).toBeVisible();
      // Scrolling only the document must expose an actual choice, even with a short viewport.
      await list.evaluate((node) => node.scrollIntoView({ block: 'start' }));
      await expect(selected).toBeInViewport({ ratio: 1 });
      await expect
        .poll(() =>
          selected.evaluate((node) => {
            const rect = node.getBoundingClientRect();
            return node.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
          })
        )
        .toBe(true);
      await selected.click();
      await expect(page.locator('.review-reading')).toBeFocused();
      await page.getByRole('button', { name: 'Back to List' }).click();
      await expect(selected).toBeFocused();
      const search = page.getByLabel(report ? 'Search Report' : 'Search Claims');
      await search.fill('no-such-item');
      await page.getByRole('button', { name: 'Clear Filters' }).click();
      await expect(search).toHaveValue('');
      await expect(search).toBeFocused();
      await expect(selected).toBeVisible();
    }
  );
}

test('removing chat context preserves the question and sends only the remaining draft', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const { fake } = await reviewFixture(page);
  await page.goto(path);
  await page.getByRole('button', { name: 'Ask About Claim' }).click();
  const question = page.getByRole('textbox', { name: 'Question', exact: true });
  await question.fill('Which paths were read?');
  await page.getByRole('button', { name: 'Remove Context' }).click();
  await expect(question).toBeFocused();
  await expect(question).toHaveValue('Which paths were read?');
  await page.getByRole('button', { name: 'Ask', exact: true }).click();
  await expect
    .poll(() => fake.requests.filter((r) => r.method === 'POST' && r.path.endsWith('/chat')).map((r) => r.body))
    .toEqual([{ message: 'Which paths were read?' }]);
});

test('review overflow menus dismiss outside and return from a cancelled deletion to the visible summary', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const { mutations } = await reviewFixture(page);
  await page.goto('/projects/p1');
  const menu = page.getByLabel('More for Audit 1');
  await menu.click();
  const remove = page.getByRole('button', { name: 'Delete', exact: true });
  await expect(remove).toBeVisible();
  await expect(remove).toBeInViewport({ ratio: 1 });
  expect(
    await remove.evaluate((button) => {
      const label = document.createRange();
      label.selectNodeContents(button);
      return label.getClientRects().length;
    })
  ).toBe(1);
  await page.getByRole('heading', { name: 'Audits', exact: true }).click();
  await expect(remove).toBeHidden();
  await menu.focus();
  await page.keyboard.press('Enter');
  await remove.click();
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(menu).toBeFocused();
  await expect(remove).toBeHidden();
  expect(mutations).toEqual([]);
});

test('first-audit shortcut leads to setup and invalid limits or empty scope prevent submission', async ({ page }) => {
  const { fake, mutations } = await reviewFixture(page);
  fake.audits.clear();
  await page.goto('/');
  await page.getByRole('link', { name: 'Set Up Audit for Clamp' }).click();
  await expect(page).toHaveURL(/\/projects\/p1\/audits\/new$/);
  const start = page.getByRole('button', { name: 'Start Audit', exact: true });
  const whole = page.getByLabel('Whole Repository');
  await whole.uncheck();
  await expect(start).toBeDisabled();
  await expect(page.getByText('Select at least one path or choose Whole Repository.')).toBeVisible();
  const directory = page.getByRole('checkbox', { name: 'src', exact: true });
  await directory.check();
  await expect(start).toBeEnabled();
  const budget = page.getByLabel('Dollar Budget');
  await budget.fill('0');
  await expect(page.getByRole('alert')).toContainText('above zero');
  await expect(start).toBeDisabled();
  await budget.fill('2');
  await expect(start).toBeEnabled();
  const scan = await new AxeBuilder({ page }).withRules(['target-size', 'label-content-name-mismatch']).analyze();
  expect(scan.violations).toEqual([]);
  expect(mutations).toEqual([]);
});

test('only activating Start Audit submits the limits, including from the keyboard', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto('/projects/p1/audits/new');
  const start = page.getByRole('button', { name: 'Start Audit', exact: true });
  await expect(start).toBeEnabled();
  const budget = page.getByLabel('Dollar Budget');
  await budget.fill('15');
  await budget.press('Enter');
  await expect(budget).toBeFocused();
  await budget.fill('17');
  await expect(start).toBeEnabled();
  await start.press('Enter');
  await expect(page).toHaveURL(path);
  const creates = fake.requests.filter((r) => r.method === 'POST' && r.path.endsWith('/audits'));
  expect(creates.map((r) => r.body?.budget.dollars)).toEqual([17]);
});

test('setup sends the test command trimmed', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto('/projects/p1/audits/new');
  const command = page.getByLabel('Test Command');
  await expect(command).toHaveAccessibleDescription(/Hypertrial runs this once inside the audit/);
  await command.fill('  uv run pytest tests/unit  ');
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect(page).toHaveURL(path);
  const creates = fake.requests.filter((r) => r.method === 'POST' && r.path.endsWith('/audits'));
  expect(creates.map((r) => r.body?.nativeCommand)).toEqual(['uv run pytest tests/unit']);
});

test('setup sends no test command when the field is blank', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  await page.goto('/projects/p1/audits/new');
  await page.getByLabel('Test Command').fill('   ');
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  await expect(page).toHaveURL(path);
  const creates = fake.requests.filter((r) => r.method === 'POST' && r.path.endsWith('/audits'));
  expect(creates.map((r) => 'nativeCommand' in (r.body ?? {}))).toEqual([false]);
});

test('setup shows missing Claude access even when model options are available', async ({ page }) => {
  const { mutations } = await reviewFixture(page);
  const claude = { ...runningSystem.claude, ready: false, detail: 'No Claude sign-in or API key.' };
  await page.route('**/api/v1/system', (route) => route.fulfill({ json: { ...runningSystem, claude } }));
  await page.goto('/projects/p1/audits/new');
  const section = page.getByRole('region', { name: 'Model & Budget' });
  await expect(section.getByLabel('Model')).toHaveValue(claude.models[0].id);
  const settings = section.getByRole('link', { name: /Settings/ });
  await expect(settings).toHaveAttribute('href', '/settings');
  await expect(settings).toHaveAttribute('target', '_blank');
  expect(mutations).toEqual([]);
});

test('setup requires a new choice if the selected model disappears on refresh', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  const sonnet = { id: 'claude-sonnet-5-5', label: 'Sonnet 5.5' };
  const claude = { ...runningSystem.claude, models: [...runningSystem.claude.models, sonnet] };
  await page.route('**/api/v1/system', (route) => route.fulfill({ json: { ...runningSystem, claude } }));
  await page.goto('/projects/p1/audits/new');
  const model = page.getByRole('combobox', { name: 'Model' });
  await model.selectOption(sonnet.id);
  claude.models = runningSystem.claude.models;
  await page.evaluate(() => window.dispatchEvent(new Event('visibilitychange')));
  await expect(model).toHaveValue('');
  const start = page.getByRole('button', { name: 'Start Audit', exact: true });
  await expect(start).toBeDisabled();
  await model.selectOption(claude.models[0].id);
  await start.click();
  await expect(page).toHaveURL(path);
  const creates = fake.requests.filter((r) => r.method === 'POST' && r.path.endsWith('/audits'));
  expect(creates.map((r) => r.body?.model)).toEqual([claude.models[0].id]);
});

test('setup must check for running audits before creating one and retry only the read', async ({ page }) => {
  const { mutations } = await reviewFixture(page);
  let unavailable = true;
  await page.route('**/api/v1/audits', (route) =>
    unavailable ? route.fulfill({ status: 503, json: { error: 'Audits unavailable.' } }) : route.fallback()
  );
  await page.goto('/projects/p1/audits/new');
  const start = page.getByRole('button', { name: 'Start Audit', exact: true });
  await expect(page.getByRole('alert')).toContainText('running');
  await expect(start).toBeDisabled();
  unavailable = false;
  await page.getByRole('button', { name: 'Retry' }).click();
  await expect(start).toBeEnabled();
  expect(mutations).toEqual([]);
});

test('a failed session refresh preserves the audit form until sign-in succeeds', async ({ page }) => {
  const { mutations } = await reviewFixture(page);
  await page.goto('/projects/p1/audits/new');
  const note = page.getByRole('textbox', { name: 'Note', exact: true });
  await note.fill('Review only the changed paths.');
  let signedIn = false;
  const expired = { status: 401, json: { error: 'Not signed in.' } };
  await page.route('**/api/v1/state', (route) => (signedIn ? route.fallback() : route.fulfill(expired)));
  await page.route('**/api/v1/session', (route) =>
    route.fulfill(signedIn ? { json: { csrfToken: 'replacement' } } : expired)
  );
  await page.evaluate(() => window.dispatchEvent(new Event('visibilitychange')));
  const refresh = page.getByRole('button', { name: 'Refresh', exact: true });
  const failed = page.waitForResponse('**/api/v1/session');
  await refresh.click();
  await failed;
  await expect(page.getByText(/Couldn’t reconnect.*Click Duke in the Dock/)).toBeVisible();
  await expect(note).toHaveValue('Review only the changed paths.');
  signedIn = true;
  await refresh.click();
  await expect(refresh).toBeHidden();
  await expect(note).toHaveValue('Review only the changed paths.');
  expect(mutations).toEqual([]);
  const created = page.waitForRequest((req) => req.method() === 'POST' && req.url().endsWith('/audits'));
  await page.getByRole('button', { name: 'Start Audit', exact: true }).click();
  expect((await created).headers()['x-csrf-token']).toBe('replacement');
});

test('a pending repository registration cannot be cancelled or accidentally resubmitted', async ({ page }) => {
  const { fake } = await reviewFixture(page);
  fake.audits.clear();
  let attempts = 0;
  let release!: () => void;
  const waiting = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route('**/api/v1/projects', async (route) => {
    attempts++;
    await waiting;
    await route.fulfill({ status: 400, json: { error: 'Choose a Git repository.' } });
  });
  await page.goto('/');
  const add = page.getByRole('button', { name: 'Add Repository', exact: true });
  await add.click();
  const dialog = page.getByRole('dialog');
  const input = dialog.getByLabel('Repository Path');
  await input.fill('/tmp/demo');
  await input.press('Enter');
  try {
    await expect(input).toBeDisabled();
    await expect(dialog.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    await page.keyboard.press('Escape');
    await page.keyboard.press('Enter');
    await expect(dialog).toBeVisible();
  } finally {
    release();
  }
  await expect(dialog.getByRole('alert')).toContainText('Choose a Git repository.');
  await expect(input).toHaveValue('/tmp/demo');
  await expect(input).toBeEnabled();
  await page.keyboard.press('Escape');
  await expect(add).toBeFocused();
  expect(attempts).toBe(1);
});

test('saving defaults protects the draft and keeps failures visible across appearance changes', async ({ page }) => {
  await reviewFixture(page);
  let settings = { ...snapshot.settings, workspace: 'review' };
  let release!: () => void;
  const waiting = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route('**/api/v1/state', (route) => route.fulfill({ json: { ...snapshot, settings } }));
  let attempts = 0;
  await page.route('**/api/v1/settings', async (route) => {
    const change = route.request().postDataJSON();
    if (change.auditDefaults && ++attempts === 1) {
      await waiting;
      return route.fulfill({ status: 503, json: { error: 'Could not save budget defaults.' } });
    }
    settings = { ...settings, ...change };
    await route.fulfill({ json: settings });
  });
  await page.goto('/settings');
  const budget = page.getByLabel('Dollar Budget');
  await budget.fill('23');
  const save = page.getByRole('button', { name: 'Save Defaults' });
  await save.click();
  try {
    await expect(save).toBeDisabled();
    await expect(budget).toBeDisabled();
    await expect(page.getByText('Saving defaults…')).toBeVisible();
    await page.getByLabel('Theme').selectOption('dark');
  } finally {
    release();
  }
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  const failure = page.locator('form').getByRole('alert');
  await expect(failure).toContainText('Could not save budget defaults.');
  await expect(page.getByText('Defaults saved.')).toBeHidden();
  await expect(budget).toHaveValue('23');
  await save.click();
  await expect(page.getByText('Defaults saved.')).toBeVisible();
  await expect(failure).toBeHidden();
  expect(attempts).toBe(2);
  await expect(budget).toHaveValue('23');
  await budget.fill('33');
  await expect(page.getByText('Defaults saved.')).toBeHidden();
});
