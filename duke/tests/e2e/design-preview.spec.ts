import { expect, test } from '@playwright/test';

test('all sixteen synthetic presets share the project views and never call live APIs', async ({page}) => {
 const calls: string[] = [];
 await page.route('**/api/**', route => {
  calls.push(route.request().method() + ' ' + new URL(route.request().url()).pathname);
  return route.abort();
 });
 await page.goto('/design-preview');
 const scenario = page.getByLabel('Synthetic Scenario');
 const views = page.getByRole('navigation', {name:'Project Views'});
 await expect(scenario.locator('option')).toHaveCount(16);
 await views.getByRole('link', {name:'Contract'}).click();
 for (let index = 0; index < 16; index++) {
  await scenario.selectOption(String(index));
  await expect(page.getByRole('heading', {name:'Archive Qualification', exact:true})).toBeVisible();
  await expect(page.getByRole('heading', {name:'Contract', exact:true})).toBeVisible();
  await expect(page.locator('.contract-signal')).toHaveCount(3);
 }
 await views.getByRole('link',{name:'Assurance'}).click();
 await page.getByText('Evidence Provenance', {exact:true}).click();
 await expect(page.getByText('Invalid', {exact:true})).toBeVisible();
 await scenario.selectOption('4');
 await expect(page.getByText(/second rule won/)).toBeVisible();
 await expect(page.getByText('Synthetic runner timeout.')).toBeVisible();
 await scenario.selectOption('9');
 await expect(page.getByText('Live Updates Unavailable')).toBeVisible();
 await expect(page.getByText('Evidence Provenance')).toBeVisible();
 await views.getByRole('link',{name:'Requirements'}).click();
 await expect(page.getByText('Clarify the archive retention period.')).toBeVisible();
 await page.getByRole('button',{name:'Design System'}).click();
 await expect(page.getByRole('heading',{name:'Design System'})).toBeVisible();
 expect(calls).toEqual([]);
});
