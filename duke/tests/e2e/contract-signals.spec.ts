import { expect, test } from '@playwright/test';
import { base, mock, project, snapshot, task } from '../fixtures/ui';

// These responses are isolated browser fixtures, not verification results.
test('project claims expose compact planned checks and their exact conditions on demand', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  const titledClaim = 'Preserve in-range values across every supported representation when a committed input reaches the formatter after being read from a fully initialized local registry';
  const titledStatement = 'Every input in range remains unchanged.';
  const untitledStatement = 'Inputs above the upper bound return the upper bound.';
  const state = { ...snapshot, projects: [{ ...project, contract: {
    ...project.contract, status: 'needs-approval', digest: 'project-digest', approvedSource: 'reviewer', claims: [
      { id: 'identity', title: titledClaim, statement: titledStatement, assumptions: ['Input is an integer.', 'Input is in range.'], expectedOutcome: 'Values stay unchanged.', plannedChecks: ['behavior', 'z3'] },
      { id: 'upper', statement: untitledStatement, assumptions: ['Input exceeds the upper bound.'], plannedChecks: ['lean-comparator'] },
      { id: 'unconditional', statement: 'Bounds are ordered.', assumptions: [] },
    ],
  } }] };
  await mock(page, state);
  await page.goto('/projects/p1?view=rules');
  await expect(page.getByRole('button', { name: 'Approve Project Rules', exact: true })).toHaveCount(1);
  // The Docker baseline lives in the Details of the rules page.
  await page.locator('section.console-content > details > summary', { hasText: 'Details' }).click();
  await expect(page.getByText('Docker', { exact: true })).toBeVisible();

  const title = page.locator('summary').getByText(titledClaim, { exact: true });
  const titledRow = page.locator('details').filter({ has: title });
  await expect(titledRow).toHaveCount(1);
  await expect(titledRow.getByText('Rule 1', { exact: true })).toBeVisible();
  await expect(titledRow.locator(':scope > summary')).toContainText(/behavior/i);
  await expect(titledRow.locator(':scope > summary')).toContainText(/z3/i);
  await expect(titledRow.locator(':scope > summary')).toContainText('Values stay unchanged.');
  await expect(titledRow.getByText('Input is an integer.', { exact: true })).toBeHidden();
  await expect(page.locator('summary .contract-outcome').filter({ hasText: untitledStatement })).toBeVisible();
  await expect(page.locator('summary').filter({ hasText: untitledStatement })).toContainText(/lean.*comparator/i);
  const isTitleClipped = () => title.evaluate(element => element.scrollHeight > element.clientHeight);
  expect(await isTitleClipped()).toBe(true);

  await titledRow.locator(':scope > summary').focus();
  await page.keyboard.press('Enter');
  expect(await isTitleClipped()).toBe(false);
  await expect(titledRow.getByText('Expect', { exact: true }).locator('..')).toContainText(titledStatement);
  await expect(titledRow.getByText('Condition 1.1', { exact: true }).locator('..')).toBeVisible();
  await expect(titledRow.getByText('Condition 1.1', { exact: true }).locator('..')).toContainText('Input is an integer.');
  await expect(titledRow.getByText('Condition 1.2', { exact: true }).locator('..')).toContainText('Input is in range.');
  const verification = titledRow.getByText(/^Checks/).locator('..');
  await expect(verification).toContainText(/behavior/i);
  await expect(verification).toContainText(/z3/i);

  await page.getByText('Rule 2', { exact: true }).click();
  await expect(page.getByText('Condition 2.1', { exact: true })).toBeVisible();
  await expect(page.getByText('Condition 1.2', { exact: true })).toBeHidden();
  await page.getByText('Rule 3', { exact: true }).click();
  await expect(page.getByText('Condition 3.1', { exact: true })).toHaveCount(0);

  // The scope is in the same Details that the Docker baseline opened.
  await expect(page.getByText('/tmp/clamp', { exact: true })).toBeVisible();
  await expect(page.getByText(base, { exact: true })).toBeVisible();
  await expect(page.getByText('project-digest', { exact: true })).toBeVisible();
  await expect(page.getByText('reviewer', { exact: true })).toBeVisible();
});

test('approval displays the prepared artifact claims rather than the project snapshot', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 780 });
  const preparedBase = 'd'.repeat(40);
  const preparedStatement = 'Restarting with an existing valid empty registry preserves the empty state.';
  const preparedCondition = 'The registry exists with the required current schema.';
  const summary = { claims_and_checks: [{
    id: 'prepared', title: 'Prepared safety claim', statement: preparedStatement,
    assumptions: [preparedCondition], behavior: [{ id: 'prepared-behavior' }],
    formal: [{ id: 'prepared-proof', engine: 'lean' }],
  }, { id: 'mismatch', statement: 'Exact prepared wording.', assumptions: ['Current condition.'], behavior: [], formal: [] }] };
  await mock(page, { ...snapshot, projects: [{ ...project, path: '/tmp/prepared', baseRevision: preparedBase, contract: {
    ...project.contract, status: 'needs-approval', digest: 'prepared-digest', claims: [{ id: 'stale', title: 'Stale project claim', statement: 'The old statement.', assumptions: [], plannedChecks: ['z3'] }],
  } }] });
  await page.route('**/decisions/prepare', route => route.fulfill({ json: {
    token: 'prepared-token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/prepared', base: preparedBase, contract_digest: 'prepared-digest' },
    presentation: [{ id: 'prepared', statement: preparedStatement, assumptions: [preparedCondition], expectedOutcome: 'Prepared outcome.' }, { id: 'mismatch', statement: 'Exact prepared wording.', assumptions: ['Old condition.'], expectedOutcome: 'Stale outcome.' }],
    detail: 'Review the prepared scope.', expiresAt: '2099-01-01T00:00:00Z', files: ['src/prepared.ts'],
    artifacts: [{ path: '.mentat/contract.json', content: 'prepared exact contract' }, { path: 'Execution summary (derived)', content: JSON.stringify(summary) }],
  } }));
  await page.goto('/projects/p1?view=rules');
  await page.getByRole('button', { name: 'Approve Project Rules', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Project Rules' });
  await expect(dialog.getByText('Prepared safety claim', { exact: true })).toBeVisible();
  await expect(dialog.getByText('Stale project claim', { exact: true })).toHaveCount(0);
  await expect(dialog.getByText('Stale outcome.', { exact: true })).toHaveCount(0);
  await expect(dialog.locator('summary').filter({ hasText: 'Rule 2' })).toContainText('Exact prepared wording.');
  const row = dialog.locator('details').filter({ has: page.locator('summary').getByText('Prepared safety claim', { exact: true }) });
  await expect(row.getByText('Rule 1', { exact: true })).toBeVisible();
  await expect(row.locator(':scope > summary')).toContainText(/behavior/i);
  await expect(row.locator(':scope > summary')).toContainText(/lean/i);
  await expect(row.locator(':scope > summary')).toContainText('Prepared outcome.');
  await row.locator(':scope > summary').focus();
  await page.keyboard.press('Enter');
  const expected = row.getByText('Expect', { exact: true }).locator('..');
  await expect(row.getByText('Condition 1.1', { exact: true }).locator('..')).toContainText(preparedCondition);
  const condition = row.locator('.contract-conditions');
  await expect(expected).toContainText(preparedStatement);
  await expect(condition).toBeVisible();
  const verification = row.getByText(/^Checks/).locator('..');
  await expect(verification).toContainText(/behavior/i);
  await expect(verification).toContainText(/lean/i);
  const measure = async () => ({
    dialog: (await dialog.boundingBox())!,
    condition: (await condition.boundingBox())!,
    verification: (await verification.boundingBox())!,
    expected: (await expected.boundingBox())!,
  });
  let layout = await measure();
  expect(layout.dialog.width).toBeGreaterThanOrEqual(880);
  expect(layout.condition.width).toBeGreaterThan(layout.verification.width);
  expect(layout.expected.width).toBeGreaterThan(layout.condition.width);
  expect(layout.expected.y).toBeCloseTo(layout.condition.y, 0);
  const expectedLines = await expected.evaluate(element => {
    const statement = element.querySelector('dd')!.firstChild!;
    const range = document.createRange();
    range.selectNodeContents(statement);
    return new Set(Array.from(range.getClientRects(), rect => rect.top)).size;
  });
  expect(expectedLines).toBeLessThanOrEqual(2);
  await dialog.getByText('Details', { exact: true }).click();
  await expect(dialog.getByText('/tmp/prepared', { exact: true })).toBeVisible();
  await expect(dialog.getByText(preparedBase, { exact: true })).toBeVisible();
  await expect(dialog.getByText('prepared-digest', { exact: true })).toBeVisible();
  await expect(dialog.getByText('src/prepared.ts', { exact: true })).toBeVisible();
  await dialog.getByText('Verification Inputs (1 file)', { exact: true }).click();
  await dialog.getByText('.mentat/contract.json', { exact: true }).click();
  await expect(dialog.getByText('prepared exact contract', { exact: true })).toBeVisible();
  const approve = dialog.getByRole('button', { name: 'Approve Project Rules' });
  await expect(approve).toBeEnabled();

  await page.addStyleTag({ content: 'html { font-size: 125%; }' });
  await page.setViewportSize({ width: 760, height: 620 });
  layout = await measure();
  expect(layout.dialog.width).toBeLessThan(760);
  expect(layout.expected.x).toBeCloseTo(layout.condition.x, 0);
  expect(layout.expected.y).toBeGreaterThan(layout.condition.y);
  expect(layout.verification.y).toBeGreaterThan(layout.expected.y);
  await expect(approve).toBeInViewport();
});

test('task evidence numbers the claims and conditions recorded for that run', async ({ page }) => {
  const first = { ...task.assurance.claims[0], assumptions: ['First input is present.', 'Second input is present.'] };
  const second = { ...first, id: 'c2', statement: 'The result is recorded.', assumptions: ['The registry is open.'] };
  await mock(page, { ...snapshot, tasks: [{ ...task, assurance: { ...task.assurance, claims: [first, second] } }] });
  await page.goto('/projects/p1?view=task&task=t1');
  // The recorded claims sit in the Checks Details of the task page.
  await page.locator('#task-checks > details > summary').click();
  const evidence = page.locator('#task-checks');
  await expect(evidence.getByText('Claim 1', { exact: true }).locator('..')).toContainText(first.statement);
  await expect(evidence.getByText('Condition 1.2', { exact: true }).locator('..')).toContainText(first.assumptions[1]);
  await expect(evidence.getByText('Claim 2', { exact: true }).locator('..')).toContainText(second.statement);
  await expect(evidence.getByText('Condition 2.1', { exact: true }).locator('..')).toContainText(second.assumptions[0]);
});


test('long fallback outcomes stay compact until expanded at wide and narrow widths', async ({ page }) => {
  const statement = 'A long exact statement with all of its context. '.repeat(65);
  const plannedSignals = Array.from({ length: 12 }, (_, i) => ({ id: `behavior-${i}`, kind: 'behavior' }));
  await mock(page, { ...snapshot, projects: [{ ...project, contract: { ...project.contract, claims: [{ id: 'long', statement, assumptions: [], plannedChecks: ['behavior'], plannedSignals }] } }] });
  await page.goto('/projects/p1?view=rules');
  const row = page.locator('.contract-signal').first();
  for (const width of [1100, 390]) {
    await page.setViewportSize({ width, height: 800 });
    const summary = row.locator(':scope > summary');
    expect((await summary.boundingBox())!.height).toBeLessThan(200);
    await expect(summary.getByLabel('8 more planned checks; expand for details')).toBeVisible();
    await summary.click();
    await expect(row.locator('.contract-statement')).toHaveText(statement);
    await expect(row.locator('.contract-matrix dd').last()).toContainText('behavior-11');
    await summary.click();
  }
});

test('a malformed derived summary remains available among review inputs', async ({ page }) => {
  await mock(page, { ...snapshot, projects: [{ ...project, contract: { ...project.contract, status: 'needs-approval' } }] });
  const malformed = JSON.stringify({ claims_and_checks: [{ id: 'c', statement: 'Statement', assumptions: 'invalid' }] });
  await page.route('**/decisions/prepare', route => route.fulfill({ json: {
    token: 'prepared-token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/clamp', base, contract_digest: 'digest' },
    detail: 'Review', expiresAt: '2099-01-01T00:00:00Z',
    artifacts: [{ path: '.mentat/contract.json', content: 'original contract' }, { path: 'Execution summary (derived)', content: malformed }],
  } }));
  await page.goto('/projects/p1?view=rules');
  await page.getByRole('button', { name: 'Approve Project Rules', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Project Rules' });
  await dialog.getByText('Details', { exact: true }).click();
  await dialog.getByText('Verification Inputs (2 files)', { exact: true }).click();
  await dialog.getByText('Execution summary (derived)', { exact: true }).click();
  await expect(dialog.getByText(malformed, { exact: true })).toBeVisible();
  await dialog.getByText('.mentat/contract.json', { exact: true }).click();
  await expect(dialog.getByText('original contract', { exact: true })).toBeVisible();
});

test('planned checks of the same kind name their targets, and a single check stays short', async ({ page }) => {
  const state = { ...snapshot, projects: [{ ...project, contract: {
    ...project.contract, claims: [
      { id: 'first', statement: 'The first theorem holds.', assumptions: [], plannedSignals: [{ id: 'behavior.first', kind: 'behavior' }, { id: 'first', kind: 'lean-comparator' }, { id: 'second', kind: 'lean-comparator' }] },
    ],
  } }] };
  await mock(page, state);
  await page.goto('/projects/p1?view=rules');
  const badges = page.locator('summary .contract-check-badge');
  await expect(badges).toHaveText(['Behavior', 'Lean Comparator: first', 'Lean Comparator: second']);
});
