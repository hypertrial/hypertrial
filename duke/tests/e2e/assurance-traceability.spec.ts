import { expect, test } from '@playwright/test';
import { base, detail, mock, oldRevision, revision, snapshot, task } from '../fixtures/ui';

// Browser contract doubles: the historical run and the current run have different scopes and verdicts.
const currentTask = { ...task, assurance: { ...task.assurance, runId: 'current', revision, freshness: 'current', status: 'pass', eligible: true, accepted: false, claims: [{ id: 'current-claim', statement: 'Current claim only', assumptions: [] }] } };
const runs = [
  { runId: 'current', revision, base, contractDigest: 'current-contract', status: 'pass', observedAt: task.updatedAt, accepted: false },
  { runId: 'historical', revision: oldRevision, base, contractDigest: 'old-contract', status: 'fail', observedAt: '2025-12-31T00:00:00Z', accepted: true },
];
const historical = {
  run: { runId: 'historical', base, revision: oldRevision, runner: 'docker', contractDigest: 'old-contract', manifestDigest: 'old-manifest', status: 'fail', qualificationStatus: 'qualified' },
  environment: { runner: 'docker', tools: { checker: '1.2.3' } }, omissions: [],
  claims: [{ id: 'old-claim', statement: 'Historical claim only', assumptions: ['Historical condition'], locations: [{ path: 'old.ts', start_line: 4, end_line: 8, commit: oldRevision, blob: 'old-blob' }], checks: [{ id: 'check-old', method: 'behavior', status: 'fail', artifacts: { report: { name: 'historical-report.json', sha256: 'abc123' } }, artifactOmissions: [], logOmissions: [] }] }],
};
const current = { ...historical, run: { ...historical.run, runId: 'current', revision, contractDigest: 'current-contract', status: 'pass' }, claims: [] };
const compared = {
  mode: 'across-contracts', status: 'changed', before: historical.run, after: current.run,
  scopeDifferences: ['contract'], environmentChanged: false, omissions: [],
  claims: [{ id: 'old-claim', definition: 'changed', checks: [{ id: 'check-old', kind: 'behavior', before: { status: 'fail' }, after: { status: 'pass' } }, { id: 'new-check', kind: 'behavior', after: { status: 'pass' } }] }],
};

async function setup(page: import('@playwright/test').Page) {
  await mock(page, { ...snapshot, tasks: [currentTask] });
  await page.route('**/api/v1/tasks/t1?*', route => route.fulfill({ json: { ...detail, task: currentTask, runHistory: runs, scopedEvidence: true } }));
  await page.route('**/api/v1/tasks/t1/evidence/inspect?*', route => {
    const run = new URL(route.request().url()).searchParams.get('run');
    return route.fulfill({ json: run === 'historical' ? historical : current });
  });
  await page.route('**/api/v1/tasks/t1/evidence/compare?*', route => route.fulfill({ json: compared }));
}

test('history opens the selected historical evidence with its own scope and disclosed details', async ({ page }) => {
  await setup(page);
  await page.goto('/projects/p1?view=history&task=t1');
  const row = page.locator('li').filter({ hasText: 'Run historical' });
  await row.getByRole('link', { name: 'Inspect Evidence' }).click();
  await expect(page).toHaveURL(/run=historical/);
  await expect(page.getByLabel('Inspect a Recorded Run')).toHaveValue('historical');
  await expect(page.locator('summary').filter({ hasText: 'Historical claim only' })).toBeVisible();
  const recorded = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Recorded Evidence' }) });
  await expect(recorded.getByText('Selected Historical Run', { exact: true })).toBeVisible();
  await expect(recorded.getByText('Current claim only', { exact: true })).toHaveCount(0);
  await expect(recorded.getByRole('button', { name: /Review Acceptance|Verify Candidate|Export/ })).toHaveCount(0);
  await expect(page.getByText('Current claim only', { exact: true })).toHaveCount(0);
  await expect(page.getByText('Eligible', { exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: /Review Acceptance|Verify Candidate|Export/ })).toHaveCount(0);
  const scope = page.locator('details').filter({ has: page.locator('summary').getByText('Recorded Scope', { exact: true }) });
  await expect(scope.getByText('old-contract', { exact: true })).toBeHidden();
  await scope.locator(':scope > summary').click();
  await expect(scope.getByText('old-contract', { exact: true })).toBeVisible();
  await expect(scope.getByText(oldRevision, { exact: true })).toBeVisible();
  const claim = page.locator('details').filter({ has: page.locator('summary').getByText(/Claim 1/) });
  await expect(claim.getByText('Historical condition', { exact: false })).toBeHidden();
  await claim.locator(':scope > summary').click();
  await expect(claim.getByText('Historical condition', { exact: false })).toBeVisible();
  await expect(claim.getByText(/old.ts:4/)).toBeVisible();
  await expect(claim.getByText(/check-old/)).toBeVisible();
  await expect(claim.getByText(/historical-report.json/)).toBeVisible();
});

test('comparison pins both runs and shows mode and actual check verdicts', async ({ page }) => {
  await setup(page);
  await page.goto('/tasks/t1?tab=evidence');
  await page.getByLabel('Compare Recorded Runs').selectOption('historical');
  const comparisonRequest = page.waitForRequest(request => request.url().includes('/evidence/compare?'));
  await page.getByLabel('Compare Recorded Runs').locator('..').locator('..').getByRole('button', { name: 'Compare', exact: true }).click();
  const request = await comparisonRequest;
  expect(new URL(request.url()).searchParams.get('before')).toBe('historical');
  expect(new URL(request.url()).searchParams.get('after')).toBe('current');
  await expect(page.getByText('Cross-Contract History', { exact: true })).toBeVisible();
  await expect(page.getByText('Before · historical · fail')).toBeVisible();
  await expect(page.getByText('After · current · pass')).toBeVisible();
  await expect(page.getByText('check-old · behavior · fail → pass')).toBeVisible();
  await expect(page.getByText('new-check · behavior · Unavailable → pass')).toBeVisible();
  await page.getByLabel('Inspect a Recorded Run').selectOption('historical');
  await expect(page.getByText('Cross-Contract History', { exact: true })).toHaveCount(0);
  await expect(page.getByLabel('Compare Recorded Runs')).toHaveValue('');
  await expect(page.getByRole('button', { name: 'Compare', exact: true })).toBeDisabled();
});

test('a Requirements claim link opens and focuses the later claim after evidence loads', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 600 });
  const linkedTask = { ...currentTask, assurance: { ...currentTask.assurance, base, contractDigest: 'current-contract' } };
  await mock(page, { ...snapshot, projects: [{ ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract, digest: 'current-contract' } }], tasks: [linkedTask] });
  await page.route('**/api/v1/tasks/t1?*', route => route.fulfill({ json: { ...detail, task: linkedTask, runHistory: runs, scopedEvidence: true } }));
  await page.route('**/api/v1/projects/p1/requirements?*', route => route.fulfill({ json: {
    projectId: 'p1', base, status: 'available', unmatchedClaims: [], requirements: [{
      id: 'requirement', statement: 'The late claim is traceable.', origin: 'recorded', area: 'safety', status: 'active', specPath: 'spec.md', citations: [],
      claims: [{ id: 'late-claim', statement: 'Late claim', active: true }],
    }],
  } }));
  let releaseEvidence!: () => void;
  const evidenceGate = new Promise<void>(resolve => { releaseEvidence = resolve; });
  const claims = Array.from({ length: 16 }, (_, index) => ({
    id: index === 15 ? 'late-claim' : `claim-${index}`, statement: index === 15 ? 'Late claim' : `Earlier claim ${index}`,
    assumptions: ['Recorded condition'], checks: [],
  }));
  await page.route('**/api/v1/tasks/t1/evidence/inspect?*', async route => {
    await evidenceGate;
    await route.fulfill({ json: { ...current, claims } });
  });
  await page.goto('/projects/p1?view=requirements&task=t1');
  await page.getByText('Provenance', { exact: true }).click();
  const evidenceRequest = page.waitForRequest(request => request.url().includes('/evidence/inspect?'));
  await page.getByRole('link', { name: 'Inspect Recorded Claim' }).click();
  await evidenceRequest;
  await expect(page).toHaveURL(/run=current#claim-late-claim$/);
  await expect(page.getByText('Loading Evidence…')).toBeVisible();
  await expect(page.locator('[id="claim-late-claim"]')).toHaveCount(0);
  releaseEvidence();
  const target = page.locator('[id="claim-late-claim"]');
  const disclosure = target.locator('details');
  const summary = disclosure.locator('summary');
  await expect(disclosure).toHaveAttribute('open', '');
  await expect(summary).toBeFocused();
  await expect(summary).toBeInViewport();
  await expect(target.getByText('Recorded condition', { exact: false })).toBeVisible();
  await expect(page.locator('[id="claim-claim-0"] details')).not.toHaveAttribute('open');
});


test('unavailable scoped evidence is not requested and historical links stay distinct', async ({ page }) => {
  await mock(page, { ...snapshot, tasks: [currentTask] });
  await page.route('**/api/v1/tasks/t1?*', route => route.fulfill({json:{...detail, task:currentTask, runHistory:runs}}));
  let inspections = 0;
  page.on('request', request => { if (request.url().includes('/evidence/inspect?')) inspections++; });
  await page.goto('/tasks/t1?tab=evidence');
  await expect(page.locator('.claim-title').filter({hasText:'Current claim only'})).toBeVisible();
  await expect(page.getByLabel('Inspect a Recorded Run')).toHaveCount(0);
  expect(inspections).toBe(0);
  await page.goto('/tasks/t1?tab=evidence&run=historical');
  await expect(page.getByText('Detailed historical evidence is unavailable with this Mentat connection.')).toBeVisible();
  await expect(page.locator('.claim-title').filter({hasText:'Current claim only'})).toHaveCount(0);
  await expect(page.getByRole('button', {name:'Review Acceptance'})).toHaveCount(0);
  await page.getByRole('button', {name:'Return to Current Candidate'}).click();
  await expect(page.locator('.claim-title').filter({hasText:'Current claim only'})).toBeVisible();
  expect(inspections).toBe(0);
});
