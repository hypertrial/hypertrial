import { expect, test } from '@playwright/test';
import { detail, revision, snapshot, task , needsEmpty } from '../fixtures/ui';

test('loads logs and revision-bound changes only when opened', async ({page}) => {
 const calls: string[] = [];
 let latest = detail.messages;
 await page.route('**/api/v1/**', async route => {
  const url = new URL(route.request().url()); calls.push(url.pathname + url.search);
  if (url.pathname.endsWith('/events')) return route.abort();
  if (url.pathname.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
  if (url.pathname.endsWith('/session')) return route.fulfill({json:{csrfToken:'test'}});
  if (url.pathname.endsWith('/state')) return route.fulfill({json:snapshot});
  if (url.pathname.endsWith('/tasks/t1/log')) return route.fulfill({json:url.searchParams.has('before') ? {messages:[{id:'old',role:'user',text:'Older message',createdAt:task.createdAt}],nextBefore:null} : {messages:latest,nextBefore:'m1'}});
  if (url.pathname.endsWith('/tasks/t1/changes')) return route.fulfill({json:{diff:detail.diff,revision}});
  if (url.pathname.endsWith('/tasks/t1')) return route.fulfill({json:{...detail,messages:[],diff:''}});
  return route.fulfill({status:404,json:{error:'unexpected endpoint'}});
 });
 await page.goto('/projects/p1?view=task&task=t1');
 await expect(page.getByRole('heading', { level: 1, name: task.title, exact: true })).toBeVisible();
 await expect.poll(() => calls.some(path=>path.includes('/tasks/t1?view=summary'))).toBe(true);
 expect(calls.some(path=>path.includes('/tasks/t1/log'))).toBe(false);
 expect(calls.some(path=>path.includes('/tasks/t1/changes'))).toBe(false);
 // The execution log sits inside the closed Details, so opening Details alone requests nothing.
 await page.locator('.task-page > details > summary').click();
 await expect(page.getByText('Execution Log',{exact:true})).toBeVisible();
 expect(calls.some(path=>path.includes('/tasks/t1/log'))).toBe(false);
 await page.getByText('Execution Log',{exact:true}).click();
 await expect(page.locator('.message-body').getByText('Candidate captured')).toBeVisible();
 await page.getByRole('button',{name:'Load Older Messages'}).click();
 const olderMessage = page.locator('.message-body').getByText('Older message',{exact:true});
 await expect(olderMessage).toBeVisible();
 expect(calls.filter(path=>path.includes('/tasks/t1/log')).length).toBe(2);
 latest = [...latest, {...latest[0], id:'m2', text:'Live update'}];
 await page.getByRole('button',{name:'Resume Live Log'}).click();
 await expect(page.getByText('Live update', {exact:true})).toBeVisible();
 await expect(olderMessage).toHaveCount(0);
 await page.goto('/projects/p1?view=task&task=t1');
 expect(calls.some(path=>path.includes('/tasks/t1/changes'))).toBe(false);
 await page.getByText('Show Changes',{exact:true}).click();
 await expect(page.getByText('+ new',{exact:false})).toBeVisible();
 expect(calls.some(path=>path.includes(`/tasks/t1/changes?revision=${revision}`))).toBe(true);
});
