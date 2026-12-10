import { expect, test } from '@playwright/test';
import { base, project, revision, snapshot, task , needsEmpty } from '../fixtures/ui';

test('requires a reason and displays the exact run before deferring', async ({ page }) => {
 const runId='d'.repeat(32), digest='e'.repeat(64);
 const current={...task, assurance:{...task.assurance, revision, runId, contractDigest:digest, freshness:'current', review:{status:'pending'}}};
 const scope={repo:project.path,base,contract_digest:digest};
 let commits=0;
 await page.addInitScript(() => { class Events { onopen?:()=>void; constructor(){setTimeout(()=>this.onopen?.(),0);} addEventListener(){} close(){} } Object.defineProperty(window,'EventSource',{value:Events}); });
 await page.route('**/api/v1/**', async route => {
  const path=new URL(route.request().url()).pathname;
  if (path.endsWith('/needs')) return route.fulfill({ json: needsEmpty });
  if (path.endsWith('/session')) return route.fulfill({json:{csrfToken:'test'}});
  if(path.endsWith('/state')) return route.fulfill({json:{...snapshot,tasks:[current],projects:[{...project,contract:{...project.contract,digest}}],observation:{generation:'g',observedAt:task.updatedAt}}});
  if(path.endsWith('/tasks/t1')) return route.fulfill({json:{task:current,requests:[],messages:[],diff:''}});
  if(path.endsWith('/decisions/prepare')) return route.fulfill({json:{token:'test-token-123456789',requestId:'request-1',kind:'review',choice:'defer',subjectDigest:'review-digest',subject:{runId,manifest:'4'.repeat(64),revision,scope,approval:{...scope,approved_at:'2099-01-01T00:00:00Z'}},detail:'Review the deferred evaluation.',reason:'later',expiresAt:'2099-01-01T00:00:00Z'}});
  if(path.endsWith('/decisions/commit')) { commits++; return route.fulfill({json:{entry:{seq:1,prev:'0'.repeat(64), digest: '1'.repeat(64),at:'2099-01-01T00:00:00+00:00',kind:'review',subject:{runId,manifest:'4'.repeat(64),revision,scope,approval:{...scope,approved_at:'2099-01-01T00:00:00+00:00'}},subjectDigest:'review-digest',choice:'defer',reason:'later',requestId:'request-1',actor:'duke_local_operator'}}}); }
  return route.fulfill({status:404,json:{error:'unexpected'}});
 });
 await page.goto('/projects/p1?view=task&task=t1');
 await page.getByRole('button',{name:'Decide Later',exact:true}).click();
 const entry=page.getByRole('dialog',{name:'Decide Later'});
 await expect(entry.getByRole('button',{name:'Review Decision'})).toBeDisabled();
 await entry.getByLabel('Reason').fill('later');
 await entry.getByRole('button',{name:'Review Decision'}).click();
 const review=page.getByRole('dialog',{name:'Review Decision'});
 await expect(review.getByText('Reason: later')).toBeVisible();
 // The run, candidate and rules digest are machine facts, so they stay in the closed Details.
 await expect(review.getByText(runId)).toBeHidden();
 await review.getByText('Details',{exact:true}).click();
 await expect(review.getByText(runId)).toBeVisible();
 await expect(review.getByText(revision)).toBeVisible();
 await expect(review.getByText(digest)).toBeVisible();
 await review.getByRole('button',{name:'Defer',exact:true}).click();
 expect(commits).toBe(1);
});
