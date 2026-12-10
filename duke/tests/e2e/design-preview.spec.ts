import { expect, test } from '@playwright/test';

test('all sixteen synthetic presets share the project views and never call live APIs', async ({page}) => {
 const calls: string[] = [];
 await page.route('**/api/**', route => {
  calls.push(route.request().method() + ' ' + new URL(route.request().url()).pathname);
  return route.abort();
 });
 const scenario = page.getByLabel('Synthetic Scenario');
 await page.goto('/design-preview/archive?view=contract');
 await expect(scenario.locator('option')).toHaveCount(16);
 for (let index = 0; index < 16; index++) {
  await scenario.selectOption(String(index));
  await expect(page.getByRole('link', {name:/Archive Qualification/})).toBeVisible();
  await expect(page.getByRole('heading', {name:'Contract', exact:true})).toBeVisible();
  await expect(page.locator('.contract-signal')).toHaveCount(3);
 }
 // Each view is its own URL, so the scenario is chosen again after each navigation.
 await page.goto('/design-preview/archive?view=assurance');
 await scenario.selectOption('15');
 await page.getByText('Evidence Provenance', {exact:true}).click();
 await expect(page.getByText('Invalid', {exact:true})).toBeVisible();
 await scenario.selectOption('4');
 await expect(page.getByText(/second rule won/)).toBeVisible();
 await expect(page.getByText('Synthetic runner timeout.')).toBeVisible();
 await scenario.selectOption('9');
 await expect(page.getByText('Live Updates Unavailable')).toBeVisible();
 await expect(page.getByText('Evidence Provenance')).toBeVisible();
 await page.goto('/design-preview/archive?view=requirements');
 await scenario.selectOption('9');
 await expect(page.getByText('Clarify the archive retention period.')).toBeVisible();
 await page.getByRole('button',{name:'Design System'}).click();
 await expect(page.getByRole('heading',{name:'Design System'})).toBeVisible();
 expect(calls).toEqual([]);
});
