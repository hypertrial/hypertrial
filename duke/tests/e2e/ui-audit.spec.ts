import { test, expect } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { snapshot, detail, mock } from '../fixtures/ui';
const baseline=process.env.UI_AUDIT_PHASE==='before';
const readingText: Record<string, { selector: string; minimum: number }> = {
  '/?view=all': { selector: '.board-task-identity > a', minimum: 16 },
  '/tasks/t1': { selector: '.message-body', minimum: 16 },
  '/settings': { selector: '.settings-section p', minimum: 16 },
  '/unknown': { selector: '.empty p', minimum: 15 },
};
for(const theme of ['light','dark'] as const) test(`UI coverage ${theme}`,async({page})=>{
 const pageErrors:string[]=[];page.on('pageerror',error=>pageErrors.push(error.message));
 await mock(page,{...snapshot,settings:{...snapshot.settings,theme,model:'',effort:''},projects:[{...snapshot.projects[0],name:'A very long connected repository name with a meaningful engineering goal',path:'/Users/engineer/projects/'+'repository-path/'.repeat(12)}],tasks:[{...snapshot.tasks[0],title:'Repair the implementation while preserving every documented constraint and reviewing the candidate evidence carefully'}]});
 const rows=[];
 for(const width of [1100,1440,1920]){
  await page.setViewportSize({width,height:800});
  for(const route of ['/?view=all','/projects/p1','/tasks/t1','/settings','/unknown','/tasks/missing','/projects/missing']){
   await page.goto(route);await expect(page.locator('.main')).toBeVisible();
   const overflow=await page.locator('.page,.task-page,.project-console').evaluateAll(els=>els.map(e=>({surface:e.className,overflow:e.scrollWidth-e.clientWidth})));
   rows.push({route,width,theme,overflow});
   if (route === '/tasks/t1') await page.getByRole('tab', { name: 'Log' }).click();
   const sample = readingText[route];
   if (!baseline && sample) {
     const fontSize = await page.locator(sample.selector).first().evaluate(element => parseFloat(getComputedStyle(element).fontSize));
     expect(fontSize, `${route} reading text at ${width}px`).toBeGreaterThanOrEqual(sample.minimum);
   }
   if(width===1100 && ['/?view=all','/projects/p1','/tasks/t1','/settings'].includes(route))await page.screenshot({path:`output/ui-fix/${baseline?'before':'after'}-${theme}-${route.split('/')[1]?.split('?')[0]||'overview'}.png`});
   if(!baseline)for(const row of overflow)expect(row.overflow,`${route} ${row.surface}`).toBeLessThanOrEqual(1);
  }
 }
 await page.goto('/tasks/t1');
 for(const name of ['Controls','Changes','Evidence','Log']){await page.getByRole('tab',{name,exact:true}).click();await expect(page.getByRole('tab',{name,exact:true})).toHaveAttribute('aria-selected','true');rows.push({route:'/tasks/t1',state:name,theme});}
 await page.goto('/projects/p1');await page.getByRole('button',{name:'New Task',exact:true}).last().click();await expect(page.getByRole('dialog')).toBeVisible();await page.keyboard.press('Escape');
 await page.goto('/?view=all');await page.getByRole('button',{name:'Add Repository',exact:true}).first().click();if(!baseline)await expect(page.getByLabel('Repository path')).toBeFocused();await page.keyboard.press('Escape');
 await page.keyboard.press('Meta+k');await expect(page.getByRole('dialog',{name:'Jump To'})).toBeVisible();await page.keyboard.press('Escape');
 expect(pageErrors).toEqual([]);
 mkdirSync('output/ui-fix',{recursive:true});writeFileSync(`output/ui-fix/${baseline?'before':'after'}-coverage-${theme}.json`,JSON.stringify(rows,null,2));
});

test('keyboard tabs and expanded inspector preserve access',async({page})=>{
 await page.setViewportSize({width:1440,height:800});await mock(page);await page.goto('/tasks/t1');
 await page.getByRole('tab',{name:'Changes',exact:true}).focus();await page.keyboard.press('ArrowRight');
 await expect(page.getByRole('tab',{name:'Evidence',exact:true})).toBeFocused();await expect(page.getByRole('tabpanel')).toHaveAttribute('aria-labelledby',await page.getByRole('tab',{name:'Evidence',exact:true}).getAttribute('id') as string);
 await page.getByRole('button',{name:'Expand Inspector'}).click();await expect(page.getByRole('tabpanel')).toBeVisible();await page.getByRole('button',{name:'Restore Board'}).click();await expect(page.getByRole('heading',{name:'Flight Board'})).toBeVisible();
});

test('narrow navigation and readiness errors remain accessible', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await mock(page, { ...snapshot, mentatSessionMonitoring: true, readiness: [
    { id: 'codex', label: 'Codex', status: 'error', detail: 'Codex connection failed' },
  ] });
  await page.goto('/?view=all');
  const sidebar = page.locator('.sidebar');
  const toggle = sidebar.getByRole('button', { name: 'Navigation', exact: true });
  const settings = sidebar.getByRole('link', { name: 'Settings', exact: true });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(settings).toBeHidden();
  await toggle.focus();
  await page.keyboard.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  for (const name of ['Settings', 'Mentat Session', 'Clamp']) {
    const link = sidebar.getByRole('link', { name, exact: true });
    await link.scrollIntoViewIfNeeded();
    await expect(link).toBeInViewport({ ratio: 1 });
  }
  await settings.focus();
  await page.keyboard.press('Escape');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(toggle).toBeFocused();
  await expect(settings).toBeHidden();
  await toggle.click();
  await page.locator('main').click({ position: { x: 4, y: 120 } });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(settings).toBeHidden();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);

  const readiness = page.locator('.readiness-disclosure').filter({ hasText: 'Codex' });
  const dot = readiness.locator('.readiness-dot');
  const box = await dot.boundingBox();
  expect(box).not.toBeNull();
  expect(box!.width).toBeLessThanOrEqual(10);
  expect(box!.height).toBeLessThanOrEqual(10);
  await readiness.locator('summary').click();
  await expect(readiness.getByText('Codex connection failed')).toBeVisible();

  await page.setViewportSize({ width: 720, height: 800 });
  await expect(toggle).toBeVisible();
  await expect(settings).toBeHidden();
  await page.setViewportSize({ width: 721, height: 800 });
  await expect(toggle).toBeHidden();
  await expect(settings).toBeVisible();
  await expect(sidebar.getByRole('link', { name: 'Mentat Session', exact: true })).toBeVisible();
  await expect(sidebar.getByRole('link', { name: 'Clamp', exact: true })).toBeVisible();
});
test('settings defaults, pending save and stale success feedback',async({page})=>{
 await mock(page,{...snapshot,settings:{...snapshot.settings,model:'',effort:''}});
 let release!:()=>void;const gate=new Promise<void>(r=>release=r);
 await page.route('**/api/v1/settings',async route=>{await gate;await route.fulfill({json:{}});});
 await page.goto('/settings');await expect(page.getByLabel('Model',{exact:true})).toHaveValue('');await expect(page.getByLabel('Effort',{exact:true})).toHaveValue('');
 await page.getByRole('button',{name:'Save Settings'}).click();await expect(page.getByRole('button',{name:'Saving…'})).toBeDisabled();await expect(page.getByLabel('Theme')).toBeDisabled();release();await expect(page.getByRole('status')).toHaveText('Settings saved');await page.getByLabel('Concurrent tasks').fill('2');await expect(page.getByText('Settings saved')).toBeHidden();
});
test('unavailable saved model stays visible',async({page})=>{
 await mock(page,{...snapshot,settings:{...snapshot.settings,model:'retired-model',effort:'legacy'}});await page.goto('/settings');await expect(page.getByLabel('Model',{exact:true})).toHaveValue('retired-model');await expect(page.getByLabel('Effort',{exact:true})).toHaveValue('legacy');
});

test('all sidebar projects remain reachable with larger text', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 768 });
  const projects = Array.from({ length: 10 }, (_, index) => ({
    ...snapshot.projects[0], id: index === 0 ? snapshot.projects[0].id : `repo-${index}`, name: `Repository ${index + 1}`,
  }));
  await mock(page, { ...snapshot, projects });
  await page.goto('/');
  await page.addStyleTag({ content: 'html { font-size: 125%; }' });
  const sidebar = page.locator('.sidebar');
  const lastProject = sidebar.getByRole('link', { name: 'Repository 10' });
  await lastProject.scrollIntoViewIfNeeded();
  await expect(lastProject).toBeInViewport({ ratio: 1 });
  await expect.poll(() => sidebar.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
});

test('approval errors stay inside the dialog and focus returns to its opener',async({page})=>{
 await mock(page,{...snapshot,projects:[{...snapshot.projects[0],contract:{...snapshot.projects[0].contract,status:'needs-approval',digest:'digest'}}]});
 await page.route('**/decisions/prepare',r=>r.fulfill({json:{token:'fixture-review',requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/clamp', base: 'a'.repeat(40), runner: 'docker', contract_digest: 'digest' },detail:'Review exact inputs',expiresAt:'2099-01-01T00:00:00Z',artifacts:[{path:'contract.json',content:'fixture'}]}}));
 await page.goto('/projects/p1');const opener=page.getByRole('button',{name:'Review Contract',exact:true});await opener.click();const dialog=page.getByRole('dialog');await dialog.getByText('Verification Inputs (1 file)',{exact:true}).click();await dialog.getByText('contract.json',{exact:true}).click();await expect(dialog.getByText('fixture',{exact:true})).toBeVisible();await dialog.getByRole('button',{name:'Approve Contract',exact:true}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');await page.screenshot({path:'output/ui-fix/after-approval-error.png'});await page.keyboard.press('Escape');await expect(opener).toBeFocused();
});

test('a delayed contract review stays scoped to the project that opened it', async ({ page }) => {
  const first = { ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract, status: 'needs-approval', digest: 'digest' } };
  const second = { ...first, id: 'p2', name: 'Second project', path: '/tmp/second' };
  await mock(page, { ...snapshot, projects: [first, second] });
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/decisions/prepare', async route => {
    await pending;
    await route.fulfill({ json: {
      token: 'fixture-review', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: first.path, base: first.baseRevision, runner: 'docker', contract_digest: 'digest' },
      detail: 'Review exact inputs', expiresAt: '2099-01-01T00:00:00Z',
      artifacts: [{ path: 'contract.json', content: 'First project contract' }],
    } });
  });
  await page.goto('/projects/p1');
  await page.getByRole('button', { name: 'Review Contract', exact: true }).click();
  await page.getByRole('link', { name: 'Second project', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Second project', exact: true })).toBeVisible();
  release();
  await page.getByRole('navigation', {name:'Project Views'}).getByRole('link', {name:'Contract', exact:true}).click();
  await expect(page.getByRole('button', { name: 'Review Contract', exact: true })).toBeEnabled();
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('a long approval error leaves its details and dismiss action reachable', async ({ page }) => {
  await mock(page, { ...snapshot, projects: [{ ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract, status: 'needs-approval', digest: 'digest' } }] });
  await page.route('**/decisions/prepare', route => route.fulfill({ json: {
    token: 'fixture-review', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/clamp', base: 'a'.repeat(40), runner: 'docker', contract_digest: 'digest' },
    detail: 'Review exact inputs', expiresAt: '2099-01-01T00:00:00Z',
    artifacts: [{ path: 'contract.json', content: 'fixture' }],
  } }));
  const message = 'Could not write the approval record at /tmp/' + 'workspace-directory/'.repeat(47);
  await page.route('**/decisions/commit', route => route.fulfill({ status: 500, json: { error: message } }));
  await page.goto('/projects/p1');
  await page.getByRole('button', { name: 'Review Contract', exact: true }).click();
  await page.setViewportSize({ width: 360, height: 540 });
  await page.addStyleTag({ content: 'html { font-size: 125%; }' });
  const dialog = page.getByRole('dialog', { name: 'Review Contract' });
  await dialog.getByRole('button', { name: 'Approve Contract' }).click();
  const alert = dialog.getByRole('alert');
  await expect(alert).toHaveText(message);
  const cancel = dialog.getByRole('button', { name: 'Cancel' });
  await expect(cancel).toBeInViewport({ ratio: 1 });
  await alert.focus();
  await expect(alert).toBeFocused();
  await page.keyboard.press('End');
  await expect.poll(() => alert.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
  await cancel.click();
  await expect(dialog).toBeHidden();
});

test('approval keeps the host warning and incomplete-input refusal visible before opening files', async ({ page }) => {
  await mock(page, { ...snapshot, projects: [{ ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract, status: 'needs-approval', digest: 'digest', runner: 'host' } }] });
  await page.route('**/decisions/prepare', route => route.fulfill({ json: {
    token: 'fixture-review', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/clamp', base: 'a'.repeat(40), runner: 'host', contract_digest: 'digest' },
    detail: 'Review exact inputs', expiresAt: '2099-01-01T00:00:00Z',
    artifacts: [{ path: 'contract.json', content: 'partial file', truncated: true }],
  } }));
  await page.goto('/projects/p1');
  await page.getByRole('button', { name: 'Review Contract', exact: true }).click();
  await page.getByRole('dialog', { name: 'Review on This Host?' }).getByRole('button', { name: 'Continue on This Host' }).click();
  const dialog = page.getByRole('dialog', { name: 'Review Contract' });
  await expect(dialog.getByText(/Host.*local account’s permissions/)).toBeVisible();
  await expect(dialog.getByRole('alert')).toHaveText('Complete verification inputs are required to approve this contract.');
  await expect(dialog.getByRole('button', { name: 'Approve Contract' })).toBeDisabled();
  await expect(dialog.getByText('contract.json', { exact: true })).toBeHidden();
});

test('a long input scrolls inside the approval review without moving its actions', async ({ page }) => {
  await page.setViewportSize({ width: 1200, height: 620 });
  await mock(page, { ...snapshot, projects: [{ ...snapshot.projects[0], contract: { ...snapshot.projects[0].contract, status: 'needs-approval', digest: 'digest' } }] });
  const file = { path: '.mentat/' + 'long-file-name'.repeat(10) + '.py', content: 'verify()\n'.repeat(200) };
  await page.route('**/decisions/prepare', route => route.fulfill({ json: {
    token: 'fixture-review', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/clamp', base: 'a'.repeat(40), runner: 'docker', contract_digest: 'digest' },
    detail: 'Review exact inputs', expiresAt: '2099-01-01T00:00:00Z', artifacts: [
      file,
      { path: '.mentat/contract.json', content: '{}' },
      { path: 'Execution summary (derived)', content: JSON.stringify({ lean_runs_on_host: false, claims_and_checks: [{ id: 'c1', statement: 'Clamp respects bounds', assumptions: [] }] }) },
    ],
  } }));
  await page.goto('/projects/p1');
  await page.getByRole('button', { name: 'Review Contract', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Review Contract' });
  await page.setViewportSize({ width: 360, height: 540 });
  await page.addStyleTag({ content: 'html { font-size: 125%; }' });
  const approve = dialog.getByRole('button', { name: 'Approve Contract' });
  await expect(dialog.locator('.approval-context')).toHaveCSS('font-size', '21.25px');
  await expect(approve).toBeInViewport({ ratio: 1 });
  await dialog.getByText('Verification Inputs (2 files)', { exact: true }).click();
  await dialog.getByText(file.path, { exact: true }).click();
  await expect(approve).toBeInViewport({ ratio: 1 });
  const expanded = await approve.boundingBox();
  const body = dialog.locator('.approval-body');
  await body.evaluate(element => element.scrollTop = element.scrollHeight);
  await expect.poll(() => body.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
  await expect(approve).toBeInViewport({ ratio: 1 });
  expect(await approve.boundingBox()).toEqual(expanded);
  expect(await body.evaluate(element => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(1);
});
test('recovery confirmation resets on every opening',async({page})=>{
 const task={...snapshot.tasks[0],status:'interrupted',worktreePath:'/tmp/preserved'};await mock(page,{...snapshot,tasks:[task]});await page.route('**/api/v1/tasks/t1?*',r=>r.fulfill({json:{...detail,task}}));
 await page.goto('/tasks/t1');await page.getByRole('button',{name:'Recover Task'}).click();await page.getByRole('checkbox').check();await page.keyboard.press('Escape');await page.getByRole('button',{name:'Recover Task'}).click();await expect(page.getByRole('checkbox')).not.toBeChecked();await expect(page.getByRole('button',{name:'Confirm Inspected Recovery'})).toBeDisabled();
});

test('host verification and acceptance failures remain readable inside their reviews',async({page})=>{
 const task={...snapshot.tasks[0],assurance:{...snapshot.tasks[0].assurance,status:'pass',freshness:'current',revision:snapshot.tasks[0].candidateRevision,eligible:true,runId:'d'.repeat(32)}};
 await mock(page,{...snapshot,tasks:[task],projects:[{...snapshot.projects[0],contract:{...snapshot.projects[0].contract,runner:'host',digest:'digest'}}]});await page.route('**/api/v1/tasks/t1?*',r=>r.fulfill({json:{...detail,task}}));
 await page.route('**/decisions/prepare',r=>r.fulfill({json:{token:'fixture-review',requestId:'request-1',kind:'acceptance',choice:'accept',subjectDigest:'acceptance-digest',subject:{runId:task.assurance.runId,manifest:'4'.repeat(64),revision:task.candidateRevision,scope:{repo:'/tmp/clamp',base:task.baseRevision,runner:'host',contract_digest:'digest'},approval:{repo:'/tmp/clamp',base:task.baseRevision,runner:'host',contract_digest:'digest',approved_at:'2099-01-01T00:00:00Z'}},expiresAt:'2099-01-01T00:00:00Z'}}));
 await page.goto('/tasks/t1');await page.getByRole('tab',{name:'Evidence',exact:true}).click();await page.getByRole('button',{name:'Verify Candidate'}).click();let dialog=page.getByRole('dialog');await expect(dialog.getByText(task.candidateRevision,{exact:true})).toBeVisible();await dialog.getByRole('button',{name:'Run Host Verification'}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');await page.keyboard.press('Escape');
 await page.getByRole('button',{name:'Review Acceptance'}).click();await page.getByRole('dialog',{name:'Review on This Host?'}).getByRole('button',{name:'Continue on This Host'}).click();dialog=page.getByRole('dialog');await dialog.getByRole('button',{name:'Accept Candidate'}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');
});
test('workspace cleanup keeps failure feedback and preserved path in the confirmation',async({page})=>{
 const task={...snapshot.tasks[0],archived:true,worktreePath:'/tmp/preserved-worktree'};await mock(page,{...snapshot,tasks:[task]});await page.route('**/api/v1/tasks/t1?*',r=>r.fulfill({json:{...detail,task}}));await page.goto('/tasks/t1');await page.getByText('Details',{exact:true}).click();await page.getByRole('button',{name:'Clean Workspace'}).click();const dialog=page.getByRole('dialog');await expect(dialog.getByText(task.worktreePath,{exact:true})).toBeVisible();await dialog.getByRole('button',{name:'Remove Clean Workspace'}).click();await expect(dialog.getByRole('alert')).toHaveText('Simulated request failure');
});

 test('workspace loading and retry recover without losing navigation',async({page})=>{
 await mock(page);let fail=true;let release!:()=>void;const gate=new Promise<void>(r=>release=r);
 await page.route('**/api/v1/state*',async route=>{await gate;await route.fulfill(fail?{status:503,json:{error:'Workspace temporarily unavailable'}}:{json:snapshot});});
 await page.goto('/');await expect(page.getByRole('heading',{name:'Opening Your Workspace'})).toBeVisible();release();await page.getByRole('button',{name:'Try Again'}).waitFor();fail=false;await page.getByRole('button',{name:'Try Again'}).click();await expect(page.getByRole('heading',{name:'Flight Board'})).toBeVisible();
 });
