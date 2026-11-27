import { expect, test } from '@playwright/test';
import { base, mock, oldRevision, snapshot } from '../fixtures/ui';

const draft = {
 projectId: 'p1', base, enabled: true, status: 'partial', sessionId: 'session', snapshotId: 'snapshot', canClarify: true,
 requirements: [{id:'r1', area:'Safety', statement:'Keep the exact wording.', provenance:'Observed in source'}, {id:'r2', area:'Scope', statement:'Another requirement.'}],
 claims: [{id:'c1', statement:'Shared safety claim', requirementIds:['r1','r2']}],
 surfaces: [{path:'src/missing.ts', status:'unavailable', reason:'Not inspected'}], findings: [], history: [{base:oldRevision}],
};

test('trial draft keeps recorded requirements visible, supports search, map, and scoped clarification', async ({page}) => {
 await mock(page, {...snapshot, localSpecGraph:true});
 await page.route('**/api/v1/projects/p1/requirements?*', route => route.fulfill({json:{projectId:'p1',base,status:'available',requirements:[{id:'recorded',area:'Scope',statement:'Recorded wording.',origin:'recorded',status:'active',specPath:'spec.md',citations:[],claims:[]}],unmatchedClaims:[]}}));
 await page.route('**/api/v1/projects/p1/spec-graph?*', route => route.fulfill({json:draft}));
 await page.route('**/api/v1/projects/p1/spec-graph/feedback', route => {
  const body = route.request().postDataJSON();
  expect(body).toMatchObject({base,sessionId:'session',snapshotId:'snapshot',requirementId:'r1',message:'Please clarify.'});
  return route.fulfill({json:{requestId:body.requestId,status:'queued'}});
 });
 await page.goto('/projects/p1?view=requirements');
 await expect(page.getByText('Recorded wording.')).toBeVisible();
 await expect(page.getByText('partial', {exact:true})).toBeVisible();
 await page.getByText('Analysis Surfaces and Gaps').click();
 await expect(page.getByText('Not inspected')).toBeVisible();
 await page.getByLabel('Search draft requirements').fill('exact wording');
 await expect(page.getByText('Another requirement.')).toHaveCount(0);
 await page.getByRole('button', {name:'Show Map'}).click();
 await page.getByRole('button', {name:'Keep the exact wording.'}).click();
 await page.getByLabel('Clarification', {exact:true}).fill('Please clarify.');
 await page.getByRole('button', {name:'Submit Clarification'}).click();
 await expect(page.getByRole('status').filter({hasText:'Clarification queued'})).toBeVisible();
});

test('ordinary profile does not request trial analysis', async ({page}) => {
 await mock(page);
 let requested = false;
 await page.route('**/api/v1/projects/p1/spec-graph?*', route => { requested = true; return route.abort(); });
 await page.goto('/projects/p1?view=requirements');
 await expect(page.getByRole('heading', {name:'Recorded Requirements'})).toBeVisible();
 await expect(page.getByRole('heading', {name:'Generated Requirements Draft'})).toHaveCount(0);
 expect(requested).toBe(false);
});

test('analysis is explicitly enabled and historical scope cannot submit clarification', async ({page}) => {
 await mock(page, {...snapshot, localSpecGraph:true});
 let enabled = false;
 await page.route('**/api/v1/projects/p1/spec-graph?*', route => {
  const requestedBase = new URL(route.request().url()).searchParams.get('base');
  return route.fulfill({json: requestedBase === oldRevision ? {...draft, base:oldRevision, status:'historical'} : enabled ? draft : {...draft, enabled:false, status:'disabled', requirements:[], claims:[]}});
 });
 await page.route('**/api/v1/projects/p1/spec-graph/enable', route => {
  expect(route.request().postDataJSON()).toEqual({base});
  enabled = true;
  return route.fulfill({json:draft});
 });
 await page.goto('/projects/p1?view=requirements');
 await page.getByRole('button', {name:'Enable Analysis'}).click();
 await expect(page.getByText('Keep the exact wording.')).toBeVisible();
 await page.getByLabel('Analysis scope').selectOption(oldRevision);
 await expect(page.getByText('This is a historical snapshot.', {exact:false})).toBeVisible();
 await page.getByRole('button', {name:'Select Requirement'}).first().click();
 await expect(page.getByText('Clarification is unavailable for this scope.')).toBeVisible();
 await expect(page.getByRole('button', {name:'Submit Clarification'})).toHaveCount(0);
 await page.getByRole('button', {name:'Return to Current Base'}).click();
 await expect(page.getByText('partial', {exact:true})).toBeVisible();
});
