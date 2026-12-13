import { test, expect } from '@playwright/test';
import { snapshot, needsEmpty } from '../fixtures/ui';

// The launcher opens /launch#n=<nonce>. The nonce is posted once and the URL is cleared before the app renders.
test('a launch nonce is exchanged once and the fragment is cleared', async ({ page }) => {
  const posts: unknown[] = [];
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/launch')) { posts.push(route.request().postDataJSON()); return route.fulfill({ json: { csrfToken: 'fixture' } }); }
    if (path.endsWith('/state')) return route.fulfill({ json: snapshot });
    if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/launch#n=nonce-fixture');
  await expect(page.getByRole('heading', { name: 'Nothing Needs You' })).toBeVisible();
  expect(new URL(page.url()).pathname).toBe('/');
  expect(new URL(page.url()).hash).toBe('');
  expect(posts).toEqual([{ nonce: 'nonce-fixture' }]);
});

test('an expired launch nonce shows the Dock state, reachable by keyboard', async ({ page }) => {
  const posts: unknown[] = [];
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/launch')) { posts.push(route.request().postDataJSON()); return route.fulfill({ status: 401, json: { error: 'This sign-in link expired. Click Duke in the Dock again.' } }); }
    if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
    if (path.endsWith('/session')) return route.fulfill({ status: 401, json: { error: 'Click Duke in the Dock to sign in.' } });
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/launch#n=expired-fixture');
  await expect(page.getByRole('heading', { name: 'Can’t Connect to Duke' })).toBeVisible();
  await expect(page.getByRole('paragraph').filter({ hasText: 'Click Duke in the Dock to sign in.' })).toBeVisible();
  expect(await page.evaluate(() => location.hash)).toBe('');
  await page.keyboard.press('Tab');
  await expect(page.getByRole('button', { name: 'Try Again' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('paragraph').filter({ hasText: 'Click Duke in the Dock to sign in.' })).toBeVisible();
  expect(posts).toEqual([{ nonce: 'expired-fixture' }]);
});

// A server restart clears its in-memory sessions, so /state answers 401 and the page shows the Dock state.
test('a 401 from /state after a restart shows the Dock state', async ({ page }) => {
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.abort();
    if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
    if (path.endsWith('/session')) return route.fulfill({ json: { csrfToken: 'fixture' } });
    if (path.endsWith('/state')) return route.fulfill({ status: 401, json: { error: 'Click Duke in the Dock to sign in.' } });
    return route.fulfill({ status: 404, json: { error: 'unexpected endpoint' } });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Can’t Connect to Duke' })).toBeVisible();
  await expect(page.getByRole('paragraph').filter({ hasText: 'Click Duke in the Dock to sign in.' })).toBeVisible();
  await expect(page.getByText('Couldn’t load workspace state.')).toHaveCount(0);
});

test('Try Again immediately reloads workspace state after a new session', async ({page}) => {
  let sessions = 0;
  await page.route('**/api/v1/**', route => {
    const path = new URL(route.request().url()).pathname;
    if(path.endsWith('/events')) return route.abort();
    if(path.endsWith('/session')) return route.fulfill({json:{csrfToken:'fixture-' + ++sessions}});
    if(path.endsWith('/state')) return sessions > 1 ? route.fulfill({json:snapshot}) : route.fulfill({status:401,json:{error:'Session expired.'}});
    if(path.endsWith('/audits')) return route.fulfill({json:{audits:[]}});
    if(path.endsWith('/system')) return route.fulfill({status:503,json:{error:'Unavailable'}});
    return route.fulfill({json:needsEmpty});
  });
  await page.goto('/');
  await page.getByRole('button',{name:'Try Again'}).click();
  await expect(page.getByRole('heading',{name:'Home',exact:true})).toBeVisible({timeout:3000});
  expect(sessions).toBe(2);
});
