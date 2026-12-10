import { test, expect, type Locator, type Page } from '@playwright/test';
import { base, revision, snapshot, project, task, detail , needsEmpty } from '../fixtures/ui';
import { claimsWith } from '../fixtures/claims';
import { claudeSignedIn, ex } from '../fixtures/audit';

// Stateful browser contract fixture; this does not represent a real verification run.
async function fixture(page: Page, theme: 'light' | 'dark') {
  const approvedProject = { ...structuredClone(project), contract: { ...project.contract, status: 'approved', digest: 'fixture-digest' } };
  const pendingProject = { ...approvedProject, contract: { ...approvedProject.contract, status: 'needs-approval' } };
  const candidate = { ...structuredClone(task), assurance: { ...structuredClone(task.assurance), status: 'pass', revision, freshness: 'current', eligible: true, accepted: false, runId: 'd'.repeat(32), claims: [{ id: 'c1', statement: 'Clamp respects bounds', assumptions: [], checks: [{ id: 'i', kind: 'implementation', status: 'pass', detail: 'Implementation respects upper bound' }] }] } };
  let currentProject: typeof pendingProject | undefined;
  let currentTask: typeof candidate | undefined;
  const calls: { path: string; body: unknown }[] = [];
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    if (path === '/events') return route.abort();
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path === '/state') return route.fulfill({ json: { ...structuredClone(snapshot), settings: { ...snapshot.settings, theme }, projects: currentProject ? [currentProject] : [], tasks: currentTask ? [currentTask] : [] } });
    if (path === '/projects/p1/readiness' && request.method() === 'GET' && currentProject) return route.fulfill({ json: { status: 'ready', base: currentProject.baseRevision, digest: currentProject.contract.digest, detail: 'Docker verification is ready.' } });
    if (path === '/tasks/t1' && request.method() === 'GET') return route.fulfill({ json: { ...structuredClone(detail), task: currentTask, requests: [] } });
    if (path === '/tasks/t1/changes' && request.method() === 'GET') return route.fulfill({ json: {diff:detail.diff, revision} });
    if (path === '/tasks/t1/evidence/inspect' && request.method() === 'GET') return route.fulfill({ status: 404, json: { error: 'Not part of this workflow.' } });
    if (path === '/tasks/t1/evidence' && request.method() === 'GET') return route.fulfill({ json: { taskId: 't1', runId: candidate.assurance.runId, revision, status: 'unavailable' } });
    if (path === '/queue' && request.method() === 'GET') return route.fulfill({ json: { entries: [] } });
    if (path === '/projects/p1/contract/changes' && request.method() === 'GET') return route.fulfill({ json: { base, contractDigest: 'fixture-digest', delta: null } });
    // The Project Rules page's Claims Spec reads the committed spec and the token status in the background.
    if (path === '/projects/p1/claims' && request.method() === 'GET') return route.fulfill({ json: claimsWith() });
    if (path === '/system' && request.method() === 'GET') return route.fulfill({ json: { apiKey: { set: true, last4: '0001' }, claude: claudeSignedIn, notionToken: ex.notionTokenCleared, queue: { length: 0 } } });
    const body = request.postDataJSON();
    calls.push({ path, body });
    if (path === '/projects') { currentProject = pendingProject; return route.fulfill({ json: currentProject }); }
    if (path === '/decisions/prepare' && body.kind === 'contract.approval') return route.fulfill({ json: { token: 'contract-review-token', requestId: 'request-1', kind: 'contract.approval', choice: 'approve', subjectDigest: 'approval-digest', subject: { repo: '/tmp/clamp', base, contract_digest: 'fixture-digest' }, detail: 'Inspect the committed contract', expiresAt: '2099-01-01T00:00:00Z', artifacts: [
      { path: 'contract.json', content: 'fixture committed contract' },
      { path: 'Execution summary (derived)', content: JSON.stringify({ claims_and_checks: [{ id: 'c1', statement: 'Clamp respects bounds', assumptions: ['Input is an integer.'] }] }) },
    ] } });
    if (path === '/decisions/commit' && body.token === 'contract-review-token') { currentProject = approvedProject; return route.fulfill({ json: { entry: { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2099-01-01T00:00:00+00:00', kind: 'contract.approval', subject: { repo: '/tmp/clamp', base, contract_digest: 'fixture-digest', approved_at: '2099-01-01T00:00:00+00:00' }, subjectDigest: 'approval-digest', choice: 'approve', requestId: 'request-1', actor: 'duke_local_operator' } } }); }
    if (path === '/tasks') { currentTask = candidate; return route.fulfill({ json: { id: 't1' } }); }
    if (path === '/decisions/prepare' && body.kind === 'acceptance') return route.fulfill({ json: { token: 'candidate-review-token', requestId: 'candidate-request', kind: 'acceptance', choice: 'accept', subjectDigest: 'acceptance-digest', subject: { runId: candidate.assurance.runId, manifest: '4'.repeat(64), revision, scope: { repo: '/tmp/clamp', base, contract_digest: 'fixture-digest' }, approval: { repo: '/tmp/clamp', base, contract_digest: 'fixture-digest', approved_at: '2099-01-01T00:00:00Z' } }, detail: 'Inspect this exact candidate', expiresAt: '2099-01-01T00:00:00Z', files: ['clamp'] } });
    if (path === '/decisions/commit' && body.token === 'candidate-review-token') { currentTask = { ...candidate, status: 'accepted', assurance: { ...candidate.assurance, accepted: true } }; return route.fulfill({ json: { entry: { seq: 2, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2099-01-01T00:00:00+00:00', kind: 'acceptance', subject: { runId: candidate.assurance.runId, manifest: '4'.repeat(64), revision, scope: { repo: '/tmp/clamp', base, contract_digest: 'fixture-digest' }, approval: { repo: '/tmp/clamp', base, contract_digest: 'fixture-digest', approved_at: '2099-01-01T00:00:00+00:00' } }, subjectDigest: 'acceptance-digest', choice: 'accept', requestId: 'candidate-request', actor: 'duke_local_operator' } } }); }
    return route.fulfill({ status: 400, json: { error: `Unexpected fixture request: ${path}` } });
  });
  return calls;
}

async function tabTo(page: Page, target: Locator) {
  await expect(target).toBeVisible();
  for (let i = 0; i < 80; i++) {
    if (await target.evaluate(element => element === document.activeElement)) return;
    await page.keyboard.press('Tab');
  }
  await expect(target).toBeFocused();
}

for (const theme of ['light', 'dark'] as const) {
  test(`complete core workflow using the keyboard at 1100px in ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width: 1100, height: 800 });
    const calls = await fixture(page, theme);
    await page.goto('/');
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(page.getByText('No Projects Yet')).toBeVisible();

    await page.keyboard.press('Meta+k');
    const search = page.getByRole('textbox', { name: 'Search projects, tasks, and actions' });
    await expect(search).toBeFocused();
    await page.keyboard.insertText('Add Repository');
    await page.keyboard.press('Enter');
    let dialog = page.getByRole('dialog', { name: 'Add a Repository' });
    const path = dialog.getByLabel('Repository path');
    await expect(path).toBeFocused();
    await expect(dialog.getByRole('button', { name: 'Add Repository' })).toBeDisabled();
    await page.keyboard.insertText('/tmp/clamp');
    await tabTo(page, dialog.getByRole('button', { name: 'Add Repository' }));
    await page.keyboard.press('Enter');
    await expect(page.getByRole('heading', { name: 'Clamp', exact: true })).toBeVisible();

    await tabTo(page, page.getByRole('link', { name: 'Open Project Rules', exact: true }));
    await page.keyboard.press('Enter');
    await tabTo(page, page.getByRole('button', { name: 'Approve Project Rules', exact: true }));
    await page.keyboard.press('Enter');
    dialog = page.getByRole('dialog', { name: 'Approve Project Rules' });
    const claim = dialog.locator('summary').filter({ hasText: 'Clamp respects bounds' });
    await tabTo(page, claim);
    await page.keyboard.press('Enter');
    await expect(dialog.getByText('Condition 1.1', { exact: true }).locator('..')).toBeVisible();
    // Digests and the scope are machine facts, so they wait in the closed Details.
    await expect(dialog.getByText('fixture-digest', { exact: true })).toBeHidden();
    await tabTo(page, dialog.getByText('Details', { exact: true }));
    await page.keyboard.press('Enter');
    await expect(dialog.getByText(base, { exact: true })).toBeVisible();
    await expect(dialog.getByText('fixture-digest', { exact: true })).toBeVisible();
    await tabTo(page, dialog.getByText('Verification Inputs (1 file)', { exact: true }));
    await page.keyboard.press('Enter');
    await tabTo(page, dialog.locator('summary').filter({ hasText: 'contract.json' }));
    await page.keyboard.press('Enter');
    await expect(dialog.getByText('fixture committed contract')).toBeVisible();
    await tabTo(page, dialog.getByRole('button', { name: 'Approve Project Rules', exact: true }));
    await page.keyboard.press('Enter');
    await expect(dialog).toBeHidden();
    await expect(page.getByRole('button', { name: 'Review Project Rules', exact: true })).toHaveCount(0);
    await tabTo(page, page.getByRole('link', { name: /‹ Clamp/ }));
    await page.keyboard.press('Enter');

    await tabTo(page, page.getByRole('button', { name: 'New Task', exact: true }).last());
    await page.keyboard.press('Enter');
    dialog = page.getByRole('dialog', { name: 'Start a New Task' });
    await expect(dialog.getByLabel('Title')).toBeFocused();
    await expect(dialog.getByRole('button', { name: 'Start Task' })).toBeDisabled();
    await page.keyboard.insertText('Repair clamp');
    await tabTo(page, dialog.getByLabel('What should the agent do?'));
    await page.keyboard.insertText('Repair the clamp');
    await tabTo(page, dialog.getByRole('button', { name: 'Start Task' }));
    await page.keyboard.press('Enter');
    await page.goto('/projects/p1?view=task&task=t1');
    await page.getByText('Show Changes', { exact: true }).click();
    await expect(page.getByText('+ new', { exact: true })).toBeVisible();
    await page.locator('#task-checks > details > summary').click();
    await expect(page.getByText('Implementation respects upper bound')).toBeVisible();
    await expect(page.locator('.assurance-summary').getByText('current', { exact: true })).toBeVisible();
    const review = page.getByRole('button', { name: 'Accept', exact: true });
    await expect(review).toBeEnabled();
    await tabTo(page, review);
    await page.keyboard.press('Enter');
    dialog = page.getByRole('dialog', { name: 'Review Candidate Acceptance' });
    await expect(dialog.getByText('fixture-digest', { exact: true })).toBeHidden();
    await tabTo(page, dialog.getByText('Details', { exact: true }));
    await page.keyboard.press('Enter');
    await expect(dialog.getByText(revision, { exact: true })).toBeVisible();
    await expect(dialog.getByText('fixture-digest', { exact: true })).toBeVisible();
    await expect(dialog.getByText('clamp', { exact: true })).toBeVisible();
    await tabTo(page, dialog.getByRole('button', { name: 'Accept Candidate' }));
    await page.keyboard.press('Enter');
    await expect(dialog).toBeHidden();
    await expect(page.locator('.project-status')).toHaveText('You accepted this change.');
    await expect(page.getByRole('button', { name: 'Accept', exact: true })).toHaveCount(0);
    await expect(page.locator('.assurance-summary > div').filter({ hasText: 'Accepted' })).toContainText('Yes');
    expect(calls).toEqual([
      { path: '/projects', body: { path: '/tmp/clamp' } },
      { path: '/decisions/prepare', body: { kind: 'contract.approval', projectId: 'p1' } },
      { path: '/decisions/commit', body: { requestId: 'request-1', token: 'contract-review-token' } },
      { path: '/tasks', body: { projectId: 'p1', title: 'Repair clamp', goal: 'Repair the clamp', backend: 'claude', model: 'claude-haiku-5-5', effort: 'xhigh' } },
      { path: '/decisions/prepare', body: { kind: 'acceptance', taskId: 't1' } },
      { path: '/decisions/commit', body: { requestId: 'candidate-request', token: 'candidate-review-token' } },
    ]);
  });
}
