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
  await expect(page.getByText('Signed In With ant', { exact: true })).toBeVisible(); // ready without a key: the ant sign-in
  await page.getByRole('textbox', { name: 'API Key', exact: true }).fill(`sk-ant-${'A'.repeat(24)}`);
  await page.getByRole('button', { name: 'Set', exact: true }).click();
  await expect(page.getByText('Set · Ends in ab12')).toBeVisible();
  expect(saved).toEqual({ key: `sk-ant-${'A'.repeat(24)}` });
});

test('the sidebar shows the Hypertrial version from system status', async ({ page }) => {
  await mock(page, snapshot);
  await page.goto('/');
  await expect(page.getByText('v0.1.3.dev0', { exact: true })).toBeVisible();
});

test('Settings builds the Z3 image on the runner and then shows it as ready', async ({ page }) => {
  const image = `sha256:${'8'.repeat(64)}`;
  let built = false;
  const posted: unknown[] = [];
  await mock(page, snapshot, () => ({ ...runningSystem, z3: { version: '5.5.0', imageId: built ? image : null, next: built ? 'none' : 'build_z3_image' } }));
  await page.route('**/api/v1/images', route => { posted.push(route.request().postDataJSON()); return route.fulfill({ status: 202, json: { operationId: 'image-1' } }); });
  await page.route('**/api/v1/operations/image-1', route => { built = true; return route.fulfill({ json: { operationId: 'image-1', kind: 'runner.image.build', status: 'completed', result: { imageId: image, version: '5.5.0', archiveSha256: 'c'.repeat(64), dockerfileSha256: 'd'.repeat(64) } } }); });
  await page.goto('/settings');
  await expect(page.getByRole('heading', { name: 'Proof Tools', exact: true })).toBeVisible();
  await expect(page.getByText('Not Built', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Build Z3 Image', exact: true }).click();
  await expect(page.getByText('The Z3 image is built.', { exact: true })).toBeVisible();
  expect(posted).toEqual([{ template: 'z3' }]);
  await page.getByRole('button', { name: 'Check Again', exact: true }).click();
  await expect(page.getByText('Ready', { exact: true }).first()).toBeVisible();
  await expect(page.getByRole('button', { name: 'Build Z3 Image', exact: true })).toHaveCount(0);
});

test('an image build cannot start while the runner is stopped, and a failed build names its error', async ({ page }) => {
  await mock(page, snapshot, { ...runningSystem, runner: { ...runningSystem.runner, state: 'stopped', next: 'start_runner' }, lean: { version: '4.35.0', imageId: null, next: 'build_lean_image' } });
  await page.goto('/settings');
  await expect(page.getByRole('button', { name: 'Build Lean Image', exact: true })).toBeDisabled();
  await expect(page.getByText('Start the runner before building the Lean image.', { exact: true })).toBeVisible();
  await mock(page, snapshot, { ...runningSystem, lean: { version: '4.35.0', imageId: null, next: 'build_lean_image' } });
  await page.route('**/api/v1/images', route => route.fulfill({ status: 202, json: { operationId: 'image-2' } }));
  await page.route('**/api/v1/operations/image-2', route => route.fulfill({ json: { operationId: 'image-2', kind: 'runner.image.build', status: 'failed', error: 'Docker could not build the Lean image.' } }));
  await page.reload();
  await page.getByRole('button', { name: 'Build Lean Image', exact: true }).click();
  await expect(page.getByRole('alert')).toHaveText('Docker could not build the Lean image.');
});

test('a running image build shows one status sentence and no build button', async ({ page }) => {
  await mock(page, snapshot, { ...runningSystem, operations: { z3Image: 'image-3' }, z3: { version: '5.5.0', imageId: null, next: 'build_z3_image' } });
  await page.route('**/api/v1/operations/image-3', route => route.fulfill({ json: { operationId: 'image-3', kind: 'runner.image.build', status: 'running' } }));
  await page.goto('/settings');
  await expect(page.getByText('The Z3 image is building. This can take several minutes.', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Build Z3 Image', exact: true })).toHaveCount(0);
});

test('Settings lists only the runner resources Hypertrial reports', async ({ page }) => {
  await mock(page, snapshot, { ...runningSystem, runner: { ...runningSystem.runner, resources: { cpu: 4 } } });
  await page.goto('/settings');
  await expect(page.getByText('CPUs 4', { exact: true })).toBeVisible();
  await expect(page.getByText(/undefined/)).toHaveCount(0);
});
