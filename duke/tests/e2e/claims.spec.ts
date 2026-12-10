import { expect, test, type Locator, type Page } from '@playwright/test';
import { ex, tabTo } from '../fixtures/audit';
import { claimsWith, contractPath, mockClaims, notionPage, notionTokens } from '../fixtures/claims';

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const keychain = (page: Page, title: string) => page.locator('section.keychain-section').filter({ has: page.getByRole('heading', { name: title, exact: true }) });
const claimsView = (page: Page) => page.locator('section.claims-spec');
const notionField = (page: Page) => page.getByLabel('Notion Page', { exact: true });
const publishDialog = (page: Page) => page.getByRole('dialog', { name: 'Publish to Notion?' });
const heading = (scope: Page | Locator, name: string) => scope.getByRole('heading', { name, exact: true });
// The Claims Spec sits in the Details of Project Rules, so each test opens it first.
const openRulesDetails = (page: Page) => page.locator('section.console-content > details > summary', { hasText: 'Details' }).click();

// Setup: Notion token

test('the Notion token is set, replaced and cleared in Setup, and only its last four characters are shown', async ({ page }) => {
  const mock = await mockClaims(page, { notionToken: ex.notionTokenCleared });
  await page.goto('/settings');
  const section = keychain(page, 'Notion Token');
  const field = section.getByLabel('Notion Token', { exact: true });
  await expect(section.getByText('Not Set', { exact: true })).toBeVisible();
  await expect(field).toHaveAttribute('type', 'password');
  await field.fill(notionTokens.first);
  await button(section, 'Set').click();
  await expect(section.getByText('Set · Ends in Fx7q')).toBeVisible();
  await expect(field).toHaveCount(0);
  await button(section, 'Replace').click();
  await expect(section.getByLabel('Notion Token', { exact: true })).toHaveValue('');
  await section.getByLabel('Notion Token', { exact: true }).fill(notionTokens.second);
  await button(section, 'Set').click();
  await expect(section.getByText('Set · Ends in Zk3p')).toBeVisible();
  await button(section, 'Clear').click();
  await button(page.getByRole('dialog', { name: 'Clear Notion Token?' }), 'Clear').click();
  await expect(section.getByText('Not Set', { exact: true })).toBeVisible();
  expect(mock.bodies).toEqual([
    { method: 'PUT', path: '/settings/notion-token', body: { token: notionTokens.first } },
    { method: 'PUT', path: '/settings/notion-token', body: { token: notionTokens.second } },
    { method: 'DELETE', path: '/settings/notion-token' },
  ]);
  // The token body appears nowhere in the page, not even after a Replace.
  const html = await page.content();
  expect(html).not.toContain(notionTokens.first.slice(4));
  expect(html).not.toContain(notionTokens.second.slice(7));
});

test('a refused token is cleared from the field, is not echoed, and the field stays open', async ({ page }) => {
  await mockClaims(page, { notionToken: ex.notionTokenCleared, refuseToken: true });
  await page.goto('/settings');
  const section = keychain(page, 'Notion Token');
  const field = section.getByLabel('Notion Token', { exact: true });
  await field.fill('ntn_short');
  await button(section, 'Set').click();
  await expect(section.getByRole('alert')).toHaveText(ex.notionTokenInvalidError.error.message);
  await expect(field).toHaveValue('');
  await expect(section.getByText('Not Set', { exact: true })).toBeVisible();
  expect(await page.content()).not.toContain('ntn_short');
});

// Claims Spec states

test('a committed spec that is out of date says so, and names the next action with Publish disabled', async ({ page }) => {
  await mockClaims(page, { claims: claimsWith({ inSync: false }) });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await expect(heading(view, 'Claims Spec Out of Date')).toBeVisible();
  await expect(view).toContainText('Run mentat claims render in the repository and commit it.');
  await expect(button(view, 'Publish to Notion')).toBeDisabled();
});

test('a committed spec that is stale still shows Out of Date when the contract reports an error', async ({ page }) => {
  await mockClaims(page, {
    claims: claimsWith({ inSync: false }),
    contract: { status: 'error', claims: [], detail: 'stale .mentat/claims.md; run mentat claims render and commit it.' },
  });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await expect(heading(view, 'Claims Spec Out of Date')).toBeVisible();
  await expect(view).toContainText('Run mentat claims render in the repository and commit it.');
  await expect(button(view, 'Publish to Notion')).toBeDisabled();
});

test('a committed spec in sync shows its claim count and a Preview, and Publish is enabled for the saved page', async ({ page }) => {
  await mockClaims(page);
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await expect(heading(view, 'Claims Spec Matches the Project Rules · 2 Claims')).toBeVisible();
  await view.getByText('Preview', { exact: true }).click();
  await expect(view.locator('pre')).toContainText('# Claims Spec');
  await expect(notionField(page)).toHaveValue(notionPage);
  await expect(button(view, 'Publish to Notion')).toBeEnabled();
});

test('with the token unset, the Claims Spec links to Setup and disables the Notion controls', async ({ page }) => {
  await mockClaims(page, { notionToken: ex.notionTokenCleared });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await expect(view.getByText('Mentat needs the Notion token to check or publish this spec. Set it, then return here.')).toBeVisible();
  await expect(view.getByRole('link', { name: 'Set the Notion Token in Settings' })).toHaveAttribute('href', '/settings');
  await expect(notionField(page)).toBeDisabled();
  await expect(button(view, 'Check Notion')).toBeDisabled();
  await expect(button(view, 'Publish to Notion')).toBeDisabled();
  await view.getByRole('link', { name: 'Set the Notion Token in Settings' }).click();
  await expect(heading(page, 'Notion Token')).toBeVisible();
});

test('a check that finds the local claims.md missing or stale names the fix and never reaches Notion', async ({ page }) => {
  const mock = await mockClaims(page, { claims: claimsWith({ inSync: false }), settled: { status: 'completed', result: ex.claimsResultLocalStale } });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await button(view, 'Check Notion').click();
  await expect(view.getByText(ex.claimsResultLocalStale.detail, { exact: true })).toBeVisible();
  await expect(heading(view, 'Notion Page Is Missing or Stale')).toHaveCount(0);
  expect(mock.bodies).toEqual([{ method: 'POST', path: '/projects/p1/claims/check', body: { page: notionPage } }]);
});

// Check and publish: operations are polled until they settle

test('a check polls its operation while Notion is checked, then reports a stale page and then a matching one', async ({ page }) => {
  const mock = await mockClaims(page, { running: 1, settled: { status: 'completed', result: ex.claimsResultStale } });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await button(view, 'Check Notion').click();
  await expect(view.getByRole('status').filter({ hasText: 'Checking Notion…' })).toBeVisible();
  await expect(heading(view, 'Notion Page Is Missing or Stale')).toBeVisible({ timeout: 15_000 });
  await expect(view.getByRole('status').filter({ hasText: 'Checking Notion…' })).toHaveCount(0);
  expect(mock.polls).toBeGreaterThanOrEqual(2);
  mock.settled = { status: 'completed', result: ex.claimsResultInSync };
  await button(view, 'Check Notion').click();
  await expect(heading(view, 'Notion Page Matches')).toBeVisible({ timeout: 15_000 });
  expect(mock.bodies.map(item => item.path)).toEqual(['/projects/p1/claims/check', '/projects/p1/claims/check']);
});

test('a failed check shows its error, then Check Claims Again runs the check once more', async ({ page }) => {
  const mock = await mockClaims(page, { settled: { status: 'failed', error: 'Notion did not accept the page ID.' } });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await button(view, 'Check Notion').click();
  await expect(view.getByRole('alert')).toHaveText('Notion did not accept the page ID.');
  await expect(view.getByText('Fix the reported error, then select Check Claims Again.')).toBeVisible();
  mock.settled = { status: 'completed', result: ex.claimsResultStale };
  await button(view, 'Check Claims Again').click();
  await expect(heading(view, 'Notion Page Is Missing or Stale')).toBeVisible();
  expect(mock.bodies).toHaveLength(2);
});

test('Publish to Notion asks first, Cancel sends nothing, and the confirmed publish is polled to Notion Page Matches', async ({ page }) => {
  const mock = await mockClaims(page, { running: 1 });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await button(view, 'Publish to Notion').click();
  const dialog = publishDialog(page);
  await expect(dialog).toContainText('Mentat replaces only the managed Claims Spec section on this page. Notes after the divider stay.');
  await button(dialog, 'Cancel').click();
  await expect(dialog).toHaveCount(0);
  expect(mock.bodies).toEqual([]);
  await button(view, 'Publish to Notion').click();
  await button(publishDialog(page), 'Publish to Notion').click();
  await expect(view.getByRole('status').filter({ hasText: 'Publishing to Notion…' })).toBeVisible();
  await expect(heading(view, 'Notion Page Matches')).toBeVisible({ timeout: 15_000 });
  expect(mock.bodies).toEqual([{ method: 'POST', path: '/projects/p1/claims/publish', body: { page: notionPage } }]);
});

// Keyboard

test('a keyboard-only pass enters the page, checks Notion, and publishes behind the confirm dialog', async ({ page }) => {
  const mock = await mockClaims(page, { claims: claimsWith({ page: null }), settled: { status: 'completed', result: ex.claimsResultStale } });
  await page.goto(contractPath);
  await openRulesDetails(page);
  const view = claimsView(page);
  await tabTo(page, notionField(page));
  await page.keyboard.type(notionPage);
  await tabTo(page, button(view, 'Check Notion'));
  await page.keyboard.press('Enter');
  await expect(heading(view, 'Notion Page Is Missing or Stale')).toBeVisible();
  mock.settled = { status: 'completed', result: ex.claimsResultInSync };
  await tabTo(page, button(view, 'Publish to Notion'));
  await page.keyboard.press('Enter');
  await tabTo(page, button(publishDialog(page), 'Publish to Notion'));
  await page.keyboard.press('Enter');
  await expect(heading(view, 'Notion Page Matches')).toBeVisible();
  expect(mock.bodies).toEqual([
    { method: 'POST', path: '/projects/p1/claims/check', body: { page: notionPage } },
    { method: 'POST', path: '/projects/p1/claims/publish', body: { page: notionPage } },
  ]);
});

// Themes and widths

for (const theme of ['light', 'dark'] as const) {
  test(`the Claims Spec stays usable in ${theme} at 1280, 1440 and 1920`, async ({ page }) => {
    await mockClaims(page, { theme });
    await page.goto(contractPath);
    await openRulesDetails(page);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    const view = claimsView(page);
    for (const width of [1280, 1440, 1920]) {
      await page.setViewportSize({ width, height: 900 });
      for (const locator of [heading(view, 'Claims Spec Matches the Project Rules · 2 Claims'), notionField(page), button(view, 'Check Notion'), button(view, 'Publish to Notion')]) {
        await expect(locator).toBeVisible();
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth), `${width}px`).toBeLessThanOrEqual(width);
    }
  });
}
