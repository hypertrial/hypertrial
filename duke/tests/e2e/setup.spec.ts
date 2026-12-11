import { expect, test } from '@playwright/test';
import { mock, runningSystem, snapshot } from '../fixtures/ui';

test('Settings shows the runner status and stops a running runner', async ({ page }) => {
  const stops: string[] = [];
  await mock(page, snapshot);
  await page.route('**/api/v1/runner/stop', route => { stops.push(route.request().method()); return route.fulfill({ json: runningSystem.runner }); });
  await page.goto('/settings');
  await expect(page.getByRole('heading', { level: 1, name: 'Settings', exact: true })).toBeVisible();
  await expect(page.getByText('The runner is running.')).toBeVisible();
  await page.getByRole('button', { name: 'Stop Runner', exact: true }).click();
  expect(stops).toEqual(['POST']);
});

test('the Claude API key is set and then shown only by its last four characters', async ({ page }) => {
  let saved: unknown;
  let stored: { set: boolean; last4: string | null } = { set: false, last4: null };
  await mock(page, snapshot, () => ({ ...runningSystem, apiKey: stored }));
  await page.route('**/api/v1/settings/api-key', async route => {
    if (route.request().method() === 'PUT') { saved = route.request().postDataJSON(); stored = { set: true, last4: 'ab12' }; return route.fulfill({ json: stored }); }
    return route.fulfill({ json: { set: false, last4: null } });
  });
  await page.goto('/settings');
  await expect(page.getByText('Not Set', { exact: true })).toBeVisible();
  await page.getByRole('textbox', { name: 'API Key', exact: true }).fill(`sk-ant-${'A'.repeat(24)}`);
  await page.getByRole('button', { name: 'Set', exact: true }).click();
  await expect(page.getByText('Set · Ends in ab12')).toBeVisible();
  expect(saved).toEqual({ key: `sk-ant-${'A'.repeat(24)}` });
});

test('Settings lists only the runner resources Hypertrial reports', async ({ page }) => {
  await mock(page, snapshot, { ...runningSystem, runner: { ...runningSystem.runner, resources: { cpu: 4 } } });
  await page.goto('/settings');
  await expect(page.getByText('CPUs 4', { exact: true })).toBeVisible();
  await expect(page.getByText(/undefined/)).toHaveCount(0);
});
