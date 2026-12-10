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
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Nothing Needs You' })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
  const sidebar = page.locator('.sidebar');
  await sidebar.getByRole('button', { name: 'Navigation', exact: true }).click();
  for (const name of ['Needs You', 'Settings']) {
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

test('compact task view keeps the controls and the log reachable with long names', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 700 });
  const longTask = { ...task, title: longTitle };
  await mock(page, { ...snapshot, projects: [{ ...project, name: longName }], tasks: [longTask] });
  await page.route('**/api/v1/tasks/t1?*', route => route.fulfill({ json: { ...detail, task: longTask, messages: [] } }));
  await page.route('**/api/v1/tasks/t1/log', route => route.fulfill({ json: {
    messages: Array.from({ length: 30 }, (_, i) => ({ ...detail.messages[0], id: `m${i}`, text: `Log entry ${i}` })), nextBefore: null,
  } }));
  await page.goto('/projects/p1?view=task&task=t1');
  await expect(page.getByRole('heading', { level: 1, name: longTitle, exact: true })).toBeVisible();
  const controls = page.getByRole('button', { name: 'Start Follow-Up' });
  await expect(controls).toBeVisible();
  expect((await controls.boundingBox())!.width).toBeGreaterThan(100);
  await page.locator('.task-page > details > summary').click();
  await page.getByText('Execution Log', { exact: true }).click();
  const last = page.getByText('Log entry 29', { exact: true });
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
});

test('contract conditions adapt to the project pane at tablet width', async ({ page }) => {
  await page.setViewportSize({ width: 780, height: 800 });
  await mock(page, { ...snapshot, projects: [{ ...project, contract: { ...project.contract, digest: 'project-digest', claims: [
    { id: 'c1', statement: 'The result stays within the permitted bounds.', assumptions: ['The input is within the permitted bounds.'], plannedChecks: ['behavior'] },
  ] } }] });
  await page.goto('/projects/p1?view=rules');
  await page.getByText('Rule 1', { exact: true }).click();
  const condition = page.getByText('Condition 1.1', { exact: true }).locator('..');
  await expect(condition).toContainText('The input is within the permitted bounds.');
  const matrix = page.locator('.contract-matrix');
  const cells = matrix.locator(':scope > div');
  const boxes = await cells.evaluateAll(elements => elements.map(element => element.getBoundingClientRect().toJSON()));
  expect(boxes.length).toBeGreaterThanOrEqual(2);
  expect(boxes[1].top).toBeGreaterThanOrEqual(boxes[0].bottom - 1);
  await page.locator('section.console-content > details > summary', { hasText: 'Details' }).click();
  await expect(page.getByText(base, { exact: true })).toBeVisible();
  await expect(page.getByText('project-digest', { exact: true })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(780);
});
