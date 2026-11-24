import { test, expect } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { snapshot, detail, mock } from '../fixtures/ui';
const baseline=process.env.UI_AUDIT_PHASE==='before';
for(const theme of ['light','dark'] as const) test(`UI coverage ${theme}`,async({page})=>{
 const pageErrors:string[]=[];page.on('pageerror',error=>pageErrors.push(error.message));
 await mock(page,{...snapshot,settings:{...snapshot.settings,theme,model:'',effort:''},projects:[{...snapshot.projects[0],name:'A very long connected repository name with a meaningful engineering goal',path:'/Users/engineer/projects/'+'repository-path/'.repeat(12)}],tasks:[{...snapshot.tasks[0],title:'Repair the implementation while preserving every documented constraint and reviewing the candidate evidence carefully'}]});
 const rows=[];
 for(const width of [1100,1440,1920]){
  await page.setViewportSize({width,height:800});
  for(const route of ['/','/projects/p1','/tasks/t1','/settings','/unknown','/tasks/missing','/projects/missing']){
   await page.goto(route);await expect(page.locator('.main')).toBeVisible();
   const overflow=await page.locator('.page,.task-page').evaluateAll(els=>els.map(e=>({surface:e.className,overflow:e.scrollWidth-e.clientWidth})));
   rows.push({route,width,theme,overflow});
   if(width===1100 && ['/','/projects/p1','/tasks/t1','/settings'].includes(route))await page.screenshot({path:`output/ui-fix/${baseline?'before':'after'}-${theme}-${route.split('/')[1]||'overview'}.png`});
   if(!baseline)for(const row of overflow)expect(row.overflow,`${route} ${row.surface}`).toBeLessThanOrEqual(1);
  }
 }
 await page.goto('/tasks/t1');
 for(const name of ['Changes','Assurance','Activity']){await page.getByRole('tab',{name,exact:true}).click();await expect(page.getByRole('tab',{name,exact:true})).toHaveAttribute('aria-selected','true');rows.push({route:'/tasks/t1',state:name,theme});}
 await page.goto('/projects/p1');await page.getByRole('button',{name:'New task',exact:true}).last().click();await expect(page.getByRole('dialog')).toBeVisible();await page.keyboard.press('Escape');
 await page.goto('/');await page.getByRole('button',{name:'Add repository',exact:true}).first().click();if(!baseline)await expect(page.getByLabel('Repository path')).toBeFocused();await page.keyboard.press('Escape');
 await page.keyboard.press('Meta+k');await expect(page.getByRole('dialog',{name:'Jump to'})).toBeVisible();await page.keyboard.press('Escape');
 expect(pageErrors).toEqual([]);
 mkdirSync('output/ui-fix',{recursive:true});writeFileSync(`output/ui-fix/${baseline?'before':'after'}-coverage-${theme}.json`,JSON.stringify(rows,null,2));
});

test('keyboard tabs, split extremes and expanded reading preserve access',async({page})=>{
 await page.setViewportSize({width:1100,height:700});await mock(page);await page.goto('/tasks/t1');
 await page.getByRole('tab',{name:'Changes',exact:true}).focus();await page.keyboard.press('ArrowRight');
 await expect(page.getByRole('tab',{name:'Assurance',exact:true})).toBeFocused();await expect(page.getByRole('tabpanel')).toHaveAttribute('aria-labelledby',await page.getByRole('tab',{name:'Assurance',exact:true}).getAttribute('id') as string);
 const separator=page.getByRole('separator');await separator.focus();
 for(const key of ['Home','End']){await page.keyboard.press(key);await expect(separator).toHaveAttribute('aria-valuenow',key==='Home'?'30':'70');expect(await page.locator('.task-split').evaluate(e=>e.scrollWidth-e.clientWidth)).toBeLessThanOrEqual(1);}
 await page.getByTitle('Expand reading view').click();await expect(page.getByRole('heading',{name:'Conversation',exact:true})).toBeHidden();await expect(separator).toBeHidden();await expect(page.getByRole('tabpanel')).toBeVisible();await page.getByTitle('Restore split view').click();await expect(separator).toHaveAttribute('aria-valuenow','70');
});
test('settings defaults, pending save and stale success feedback',async({page})=>{
 await mock(page,{...snapshot,settings:{...snapshot.settings,model:'',effort:''}});
 let release!:()=>void;const gate=new Promise<void>(r=>release=r);
 await page.route('**/api/v1/settings',async route=>{await gate;await route.fulfill({json:{}});});
 await page.goto('/settings');await expect(page.getByLabel('Model',{exact:true})).toHaveValue('');await expect(page.getByLabel('Effort',{exact:true})).toHaveValue('');
 await page.getByRole('button',{name:'Save settings'}).click();await expect(page.getByRole('button',{name:'Saving…'})).toBeDisabled();await expect(page.getByLabel('Theme')).toBeDisabled();release();await expect(page.getByRole('status')).toHaveText('Settings saved');await page.getByLabel('Concurrent tasks').fill('2');await expect(page.getByText('Settings saved')).toBeHidden();
});
test('unavailable saved model stays visible',async({page})=>{
 await mock(page,{...snapshot,settings:{...snapshot.settings,model:'retired-model',effort:'legacy'}});await page.goto('/settings');await expect(page.getByLabel('Model',{exact:true})).toHaveValue('retired-model');await expect(page.getByLabel('Effort',{exact:true})).toHaveValue('legacy');
});
test('approval errors stay inside the dialog and focus returns to its opener',async({page})=>{
 await mock(page,{...snapshot,projects:[{...snapshot.projects[0],contract:{...snapshot.projects[0].contract,status:'needs-approval'}}]});
 await page.route('**/approval/prepare',r=>r.fulfill({json:{token:'fixture-review',kind:'approval',scope:{repo:'/tmp/clamp',base:'a'.repeat(40),digest:'digest',runner:'docker'},detail:'Review exact inputs',expiresAt:'2099-01-01T00:00:00Z',artifacts:[{path:'contract.json',content:'fixture'}]}}));
 await page.goto('/projects/p1');const opener=page.getByRole('button',{name:'Review contract',exact:true});await opener.click();const dialog=page.getByRole('dialog');await dialog.getByText('contract.json',{exact:true}).click();await expect(dialog.getByText('fixture',{exact:true})).toBeVisible();await dialog.getByRole('button',{name:'Approve contract',exact:true}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');await page.screenshot({path:'output/ui-fix/after-approval-error.png'});await page.keyboard.press('Escape');await expect(opener).toBeFocused();
});
test('recovery confirmation resets on every opening',async({page})=>{
 const task={...snapshot.tasks[0],status:'interrupted',worktreePath:'/tmp/preserved'};await mock(page,{...snapshot,tasks:[task]});await page.route('**/api/v1/tasks/t1',r=>r.fulfill({json:{...detail,task}}));
 await page.goto('/tasks/t1');await page.getByRole('button',{name:'Recover task'}).click();await page.getByRole('checkbox').check();await page.keyboard.press('Escape');await page.getByRole('button',{name:'Recover task'}).click();await expect(page.getByRole('checkbox')).not.toBeChecked();await expect(page.getByRole('button',{name:'Confirm inspected recovery'})).toBeDisabled();
});

test('host verification and acceptance failures remain readable inside their reviews',async({page})=>{
 const task={...snapshot.tasks[0],assurance:{...snapshot.tasks[0].assurance,eligible:true,runId:'d'.repeat(32)}};
 await mock(page,{...snapshot,tasks:[task],projects:[{...snapshot.projects[0],contract:{...snapshot.projects[0].contract,runner:'host'}}]});await page.route('**/api/v1/tasks/t1',r=>r.fulfill({json:{...detail,task}}));
 await page.route('**/accept/prepare',r=>r.fulfill({json:{token:'fixture-review',kind:'acceptance',scope:{repo:'/tmp/clamp',base:task.baseRevision,revision:task.candidateRevision,digest:'digest',runner:'host'},expiresAt:'2099-01-01T00:00:00Z'}}));
 await page.goto('/tasks/t1');await page.getByRole('tab',{name:'Assurance',exact:true}).click();await page.getByRole('button',{name:'Verify candidate'}).click();let dialog=page.getByRole('dialog');await expect(dialog.getByText(task.candidateRevision,{exact:true})).toBeVisible();await dialog.getByRole('button',{name:'Run host verification'}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');await page.keyboard.press('Escape');
 await page.getByRole('button',{name:'Review acceptance'}).click();dialog=page.getByRole('dialog');await dialog.getByRole('button',{name:'Accept candidate'}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');
});
test('workspace cleanup keeps failure feedback and preserved path in the confirmation',async({page})=>{
 const task={...snapshot.tasks[0],archived:true,worktreePath:'/tmp/preserved-worktree'};await mock(page,{...snapshot,tasks:[task]});await page.route('**/api/v1/tasks/t1',r=>r.fulfill({json:{...detail,task}}));await page.goto('/tasks/t1');await page.getByRole('button',{name:'Clean workspace'}).click();const dialog=page.getByRole('dialog');await expect(dialog.getByText(task.worktreePath,{exact:true})).toBeVisible();await dialog.getByRole('button',{name:'Remove clean workspace'}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');
});

 test('workspace loading and retry recover without losing navigation',async({page})=>{
 await mock(page);let fail=true;let release!:()=>void;const gate=new Promise<void>(r=>release=r);
 await page.route('**/api/v1/state',async route=>{await gate;await route.fulfill(fail?{status:503,json:{error:'Workspace temporarily unavailable'}}:{json:snapshot});});
 await page.goto('/');await expect(page.getByRole('heading',{name:'Opening your workspace'})).toBeVisible();release();await page.getByRole('button',{name:'Try again'}).waitFor();fail=false;await page.getByRole('button',{name:'Try again'}).click();await expect(page.getByRole('heading',{name:'Your work, with evidence.'})).toBeVisible();
 });
