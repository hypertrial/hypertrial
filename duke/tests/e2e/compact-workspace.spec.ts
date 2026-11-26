import { expect, test } from '@playwright/test';
import { base, detail, mock, project, snapshot, task } from '../fixtures/ui';

const longName = 'A very long connected repository name containing meaningful project context';
const longTitle = 'Repair the implementation while preserving every documented constraint and reviewing the candidate evidence carefully';

test('compact navigation keeps every project and workspace link reachable', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  const projects = Array.from({ length: 10 }, (_, i) => ({
    ...project, id: i === 0 ? 'p1' : `p${i + 1}`, name: i === 0 ? longName : `Repository ${i + 1}`,
  }));
  await mock(page, { ...snapshot, projects });
  await page.goto('/?view=all');
  await expect(page.getByRole('heading', { name: 'Flight Board' })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
  const sidebar = page.locator('.sidebar');
  await sidebar.getByRole('button', { name: 'Navigation', exact: true }).click();
  for (const name of ['Overview', 'Settings']) {
    const link = sidebar.getByRole('link', { name, exact: true });
    await link.scrollIntoViewIfNeeded();
    await expect(link).toBeInViewport({ ratio: 1 });
  }
  const longProject = sidebar.getByRole('link', { name: longName });
  await longProject.scrollIntoViewIfNeeded();
  await expect(longProject).toBeInViewport({ ratio: 1 });
  const last = sidebar.getByRole('link', { name: 'Repository 10' });
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 1 });
  await last.click();
  await expect(page).toHaveURL(/\/projects\/p10/);
});

test('compact inspector keeps tabs and log content reachable with long names', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 700 });
  const longTask = { ...task, title: longTitle };
  await mock(page, { ...snapshot, projects: [{ ...project, name: longName }], tasks: [longTask] });
  await page.route('**/api/v1/tasks/t1?*', route => route.fulfill({ json: { ...detail, task: longTask, messages: [] } }));
  await page.route('**/api/v1/tasks/t1/log', route => route.fulfill({ json: {
    messages: Array.from({ length: 30 }, (_, i) => ({ ...detail.messages[0], id: `m${i}`, text: `Log entry ${i}` })), nextBefore: null,
  } }));
  await page.goto('/tasks/t1?tab=controls');
  const controls = page.getByRole('tab', { name: 'Controls' });
  await expect(controls).toBeVisible();
  const panel = page.getByRole('tabpanel', { name: 'Controls' });
  expect((await panel.boundingBox())!.width).toBeGreaterThan(200);
  await controls.focus();
  await page.keyboard.press('End');
  const log = page.getByRole('tab', { name: 'Log' });
  await expect(log).toBeFocused();
  await expect(log).toHaveAttribute('aria-selected', 'true');
  const logPanel = page.getByRole('tabpanel', { name: 'Log' });
  await expect(logPanel).toBeVisible();
  const last = logPanel.getByText('Log entry 29', { exact: true });
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
});

test('compact board preserves readable task signals and task navigation', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 800 });
  await mock(page, {
    ...snapshot,
    projects: [{ ...project, name: longName.repeat(3) }],
    tasks: [task, { ...task, id: 'archived', title: 'Prior clamp task', archived: true, status: 'accepted' }],
  });
  await page.goto('/?view=all');
  const table = page.getByRole('table', { name: 'Tasks' });
  const headers = table.getByRole('columnheader');
  await expect(headers).toHaveText(['Task', 'Phase', 'Verification', 'Next Action']);
  const cells = table.getByRole('row').last().getByRole('cell');
  await expect(cells).toHaveCount(4);
  for (const [index, label] of [[1, 'Phase'], [2, 'Verification'], [3, 'Next Action']] as const) {
    await expect(cells.nth(index).getByText(label, { exact: true })).toBeVisible();
  }
  const boxes = await cells.evaluateAll(elements => elements.map(element => element.getBoundingClientRect().toJSON()));
  expect(Math.min(boxes[1].width, boxes[2].width)).toBeGreaterThanOrEqual(100);
  expect(Math.max(boxes[1].width, boxes[2].width) / Math.min(boxes[1].width, boxes[2].width)).toBeLessThan(1.5);
  expect(boxes[0].width).toBeGreaterThan(boxes[1].width);
  expect(boxes[3].width).toBeGreaterThan(boxes[2].width);
  await page.getByRole('button', { name: 'Settled', exact: true }).click();
  const archived = table.getByRole('row').filter({ hasText: 'Prior clamp task' }).getByText(/Archived$/);
  await expect(archived).toBeInViewport({ ratio: 1 });
  await page.getByRole('button', { name: 'All', exact: true }).click();
  const link = table.getByRole('link', { name: /Repair clamp/ });
  await link.click();
  await expect(page).toHaveURL(/\/tasks\/t1/);
});

test('contract conditions adapt to the project pane at tablet width', async ({ page }) => {
  await page.setViewportSize({ width: 780, height: 800 });
  await mock(page, { ...snapshot, projects: [{ ...project, contract: { ...project.contract, digest: 'project-digest', claims: [
    { id: 'c1', statement: 'The result stays within the permitted bounds.', assumptions: ['The input is within the permitted bounds.'], plannedChecks: ['behavior'] },
  ] } }] });
  await page.goto('/projects/p1?view=contract');
  await page.getByText('Claim 1', { exact: true }).click();
  const condition = page.getByText('Condition 1.1', { exact: true }).locator('..');
  await expect(condition).toContainText('The input is within the permitted bounds.');
  const matrix = page.locator('.contract-matrix');
  const cells = matrix.locator(':scope > div');
  const boxes = await cells.evaluateAll(elements => elements.map(element => element.getBoundingClientRect().toJSON()));
  expect(boxes.length).toBeGreaterThanOrEqual(2);
  expect(boxes[1].top).toBeGreaterThanOrEqual(boxes[0].bottom - 1);
  await page.getByText('Exact Scope', { exact: true }).click();
  await expect(page.getByText(base, { exact: true })).toBeVisible();
  await expect(page.getByText('project-digest', { exact: true })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(780);
});
