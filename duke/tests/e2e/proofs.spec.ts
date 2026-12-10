import { expect, test, type Locator, type Page } from '@playwright/test';
import { tabTo } from '../fixtures/audit';
import { expectReadable, titleCaseProblems } from '../fixtures/contract-review';
import { behaviorClaims, campaign, campaignId, capacityTarget, feeTarget, fakeEvents, finishCheck, finishLeanBuild, finishPrepare, imageId, invalidCampaignId, mockProofs, notify, operations, projectId, projectWith, revision, settle, staleImageId, submission, targets, taskDirectory, type Verdict, verdicts } from '../fixtures/proofs';

// Browser contract doubles for the Proofs view, the Lean Image section of Setup and the proof campaigns of verify.
// Stateful: each test changes the mock as Mentat would, then checks what the page shows and what Duke sent.

const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true });
const proofs = (page: Page) => page.locator('.proofs');
const running = (page: Page) => proofs(page).getByRole('status').filter({ hasText: 'Running in the Docker runner…' });
const feeRow = (page: Page) => page.locator('tr', { has: page.locator('th', { hasText: feeTarget }) });
const capacityRow = (page: Page) => page.locator('tr', { has: page.locator('th', { hasText: capacityTarget }) });
const campaignPath = `/proofs/${campaignId}/check`;
const cancelPath = `/operations/${operations.check}/cancel`;

async function openProofs(page: Page) {
  await page.goto(`/projects/${projectId}?view=proofs`);
}

async function openCampaign(page: Page) {
  await openProofs(page);
  await button(page, 'Open Campaign').click();
  await expect(page.getByLabel('Submission Folder')).toBeVisible();
}

// Lean image

test('a missing Lean image is built from Setup, and its image ID then appears', async ({ page }) => {
  await fakeEvents(page);
  const mock = await mockProofs(page, { lean: { version: '4.35.0', imageId: null, next: 'build_lean_image' } });
  await page.goto('/settings');
  const lean = page.getByRole('region', { name: 'Lean Image', exact: true });
  await expect(lean.getByText('Downloads the official Lean 4.35.0 release into the runner VM. Nothing is installed on this Mac.')).toBeVisible();
  await expect(lean.getByText('Not built', { exact: true })).toBeVisible();
  await button(lean, 'Build Lean Image').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/proof/image' }]);
  await expect(lean.getByRole('status')).toHaveText('Building the Lean image…');
  await expect(button(lean, 'Build Lean Image')).toBeDisabled();
  finishLeanBuild(mock);
  await notify(page);
  await expect(lean.getByText(imageId, { exact: true })).toBeVisible();
  await expect(button(lean, 'Build Lean Image')).toHaveCount(0);
  await expect(lean.getByRole('status')).toHaveCount(0);
});

test('a Lean image that is not built is named on the Proofs view, and Setup is one link away', async ({ page }) => {
  await mockProofs(page, { lean: { version: '4.35.0', imageId: null, next: 'build_lean_image' }, campaigns: [], details: {} });
  await openProofs(page);
  await expect(proofs(page).locator('.notice', { hasText: 'Lean Image Not Built' })).toBeVisible();
  await expect(button(page, 'Prepare Campaign')).toBeDisabled();
  await expect(proofs(page).getByText('Build the Lean image in Settings before preparing proofs.', { exact: true })).toBeVisible();
  await proofs(page).getByRole('link', { name: 'Settings', exact: true }).click();
  await expect(page).toHaveURL(/\/settings$/);
  await expect(page.getByRole('region', { name: 'Lean Image', exact: true }).getByRole('button', { name: 'Build Lean Image', exact: true })).toBeVisible();
});

test('a campaign prepared on an earlier Lean image says so, and checks nothing until a new campaign is prepared', async ({ page }) => {
  await mockProofs(page, {
    lean: { version: '4.35.0', imageId: staleImageId, next: 'none' },
    details: { [campaignId]: campaign(targets, 'rejected', { checker: { version: '4.35.0', imageId, current: false } }) },
  });
  await openCampaign(page);
  await expect(proofs(page).locator('.notice', { hasText: 'The Lean Image Changed' })).toContainText('Prepare a new campaign.');
  await expect(page.getByLabel('Submission Folder')).toBeDisabled();
  await expect(button(page, 'Check Submission')).toBeDisabled();
  await expect(proofs(page).getByText('Prepare a new campaign to check a submission.', { exact: true })).toBeVisible();
});

// Prepare

test('preparing a campaign posts the chosen targets, then opens the new campaign', async ({ page }) => {
  const mock = await mockProofs(page, { campaigns: [], details: {} });
  await openProofs(page);
  await expect(proofs(page).getByText('No campaigns yet. Prepare one below.')).toBeVisible();
  await page.getByLabel('Candidate Revision').fill(revision);
  await button(page, 'Prepare Campaign').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: `/projects/${projectId}/proofs`, body: { revision, targets } }]);
  await expect(running(page)).toContainText('Queue position 1.');
  finishPrepare(mock);
  await expect(page.getByLabel('Task Folder')).toHaveValue(taskDirectory);
  await expect(button(page, 'Open Campaign')).toHaveAttribute('aria-pressed', 'true');
  await expect(running(page)).toHaveCount(0);
});

test('the prepare form names what is missing before a campaign can be prepared', async ({ page }) => {
  await mockProofs(page);
  await openProofs(page);
  await expect(button(page, 'Prepare Campaign')).toBeDisabled();
  await expect(proofs(page).getByText('Enter the candidate revision to prepare.', { exact: true })).toBeVisible();
  await page.getByLabel('Candidate Revision').fill(revision);
  await expect(button(page, 'Prepare Campaign')).toBeEnabled();
  // A target is one row: a normal-size checkbox beside its ID.
  const target = await page.getByRole('checkbox', { name: capacityTarget, exact: true }).boundingBox();
  const row = await proofs(page).locator('label.check-label', { hasText: capacityTarget }).boundingBox();
  expect(target!.width).toBeLessThan(32);
  expect(row!.height).toBeLessThan(40);
  await page.getByRole('checkbox', { name: capacityTarget, exact: true }).uncheck();
  await page.getByRole('checkbox', { name: feeTarget, exact: true }).uncheck();
  await expect(proofs(page).getByText('Choose at least one target.', { exact: true })).toBeVisible();
  await expect(button(page, 'Prepare Campaign')).toBeDisabled();
});

test('an unapproved contract blocks preparing a campaign and links to its review', async ({ page }) => {
  await mockProofs(page, { project: projectWith('needs-approval') });
  await openProofs(page);
  const notice = proofs(page).locator('.notice', { hasText: 'Project Rules Not Approved' });
  await expect(notice.getByRole('link', { name: 'Review Project Rules', exact: true })).toHaveAttribute('href', `/projects/${projectId}?view=rules`);
  await expect(proofs(page).getByText('Approve the project rules before preparing proofs.', { exact: true })).toBeVisible();
  await expect(button(page, 'Prepare Campaign')).toBeDisabled();
});

test('a project without a lean-comparator check has no Proofs view', async ({ page }) => {
  await mockProofs(page, { project: projectWith('approved', behaviorClaims) });
  await openProofs(page);
  await expect(page.getByRole('heading', { name: 'No Proof Targets', exact: true })).toBeVisible();
  await expect(page.getByText('Declare a lean-comparator check in the approved contract.', { exact: true })).toBeVisible();
  await page.goto(`/projects/`);
  await expect(page.getByRole('navigation', { name: 'More' }).getByRole('link', { name: 'Proofs', exact: true })).toHaveCount(0);
});

test('the Proofs view is opened from the project navigation', async ({ page }) => {
  await mockProofs(page);
  await page.goto(`/projects/${projectId}`);
  await page.getByRole('navigation', { name: 'More' }).getByRole('link', { name: 'Proofs', exact: true }).click();
  await expect(page).toHaveURL(/view=proofs/);
  await expect(page.getByRole('heading', { name: 'Campaigns', exact: true })).toBeVisible();
});

// Campaigns

test('an open campaign shows its task folder, checking time and verdicts, and an invalid one says to prepare again', async ({ page }) => {
  await mockProofs(page);
  await openProofs(page);
  const invalid = proofs(page).locator('tr', { hasText: invalidCampaignId.slice(0, 9) });
  await expect(invalid).toContainText('Invalid');
  await expect(invalid).toContainText('Proof campaign manifest failed integrity validation');
  await expect(invalid).toContainText('Prepare a new campaign.');
  await button(page, 'Open Campaign').click();
  await expect(page.getByLabel('Task Folder')).toHaveValue(taskDirectory);
  await expect(proofs(page).locator('dd code', { hasText: revision })).toBeVisible();
  await expect(page.getByText('1:20 of 30:00', { exact: true })).toBeVisible();
  await expect(capacityRow(page).locator('.proof-verdict')).toHaveText('Accepted');
  await expect(capacityRow(page)).toContainText('1 of 3');
  await expect(feeRow(page).locator('.proof-verdict')).toHaveText('Rejected');
  await expect(feeRow(page)).toContainText(verdicts.rejected.detail);
});

// Check submission: one case per verdict

const outcomes: { verdict: Verdict; notice: string }[] = [
  { verdict: 'accepted', notice: 'Check Accepted' },
  { verdict: 'rejected', notice: 'Check Rejected' },
  { verdict: 'incomplete', notice: 'Check Incomplete' },
];
for (const { verdict, notice } of outcomes) {
  test(`a submission checked as ${verdict} is reported as ${verdicts[verdict].label}, and its target records the verdict`, async ({ page }) => {
    const mock = await mockProofs(page);
    await openCampaign(page);
    await page.getByLabel('Submission Folder').fill(submission);
    await button(page, 'Check Submission').click();
    await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: campaignPath, body: { submission } }]);
    await expect(running(page)).toBeVisible();
    finishCheck(mock, verdict);
    await expect(page.getByText(notice, { exact: true })).toBeVisible();
    await expect(feeRow(page).locator('.proof-verdict')).toHaveAttribute('data-verdict', verdict);
    await expect(feeRow(page).locator('.proof-verdict')).toHaveText(verdicts[verdict].label);
    await expect(feeRow(page)).toContainText(verdicts[verdict].detail);
    await expect(feeRow(page)).toContainText('1 of 3');
    await expect(button(page, 'Check Submission')).toBeEnabled();
  });
}

test('a running check can be canceled, and the campaign keeps its last result', async ({ page }) => {
  const mock = await mockProofs(page);
  await openCampaign(page);
  await page.getByLabel('Submission Folder').fill(submission);
  await button(page, 'Check Submission').click();
  await expect(running(page)).toBeVisible();
  await button(running(page), 'Cancel').click();
  await expect.poll(() => mock.bodies.at(-1)).toEqual({ method: 'POST', path: cancelPath });
  await expect(button(running(page), 'Cancel')).toBeDisabled();
  settle(mock, operations.check, { status: 'canceled' });
  await expect(proofs(page).getByRole('status').filter({ hasText: 'The operation was canceled. Select Check Submission to start again.' })).toBeVisible();
  await expect(running(page)).toHaveCount(0);
  await expect(proofs(page).locator('.notice strong', { hasText: 'Check' })).toHaveCount(0);
  await expect(feeRow(page).locator('.proof-verdict')).toHaveText('Rejected');
  await expect(button(page, 'Check Submission')).toBeEnabled();
});

// Verify with proof campaigns

test('Verify Candidate sends only the proof campaigns that are checked', async ({ page }) => {
  const mock = await mockProofs(page);
  await page.goto(`/projects/${projectId}?view=task&task=t1`);
  const picker = page.getByRole('group', { name: 'Proof Campaigns', exact: true });
  const checkbox = picker.getByRole('checkbox');
  await expect(checkbox).toHaveCount(1);
  await expect(checkbox).not.toBeChecked();
  await button(page, 'Verify Candidate').click();
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: '/tasks/t1/verify' }]);
  expect(mock.bodies[0].body).toBeUndefined();
  await checkbox.check();
  await button(page, 'Verify Candidate').click();
  await expect.poll(() => mock.bodies.length).toBe(2);
  expect(mock.bodies[1].body).toEqual({ proofCampaigns: [campaignId] });
});

// Keyboard

test('a campaign is prepared and a submission checked from the keyboard alone', async ({ page }) => {
  const mock = await mockProofs(page, { campaigns: [], details: {} });
  await openProofs(page);
  await tabTo(page, page.getByLabel('Candidate Revision'));
  await page.keyboard.type(revision);
  await tabTo(page, page.getByRole('checkbox', { name: feeTarget, exact: true }));
  await page.keyboard.press('Space');
  await tabTo(page, button(page, 'Prepare Campaign'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies).toEqual([{ method: 'POST', path: `/projects/${projectId}/proofs`, body: { revision, targets: [capacityTarget] } }]);
  finishPrepare(mock, [capacityTarget]);
  await tabTo(page, page.getByLabel('Submission Folder'));
  await page.keyboard.type(submission);
  await tabTo(page, button(page, 'Check Submission'));
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.bodies.at(-1)).toEqual({ method: 'POST', path: campaignPath, body: { submission } });
  finishCheck(mock, 'accepted', [capacityTarget]);
  await expect(page.getByText('Check Accepted', { exact: true })).toBeVisible();
  await expect(capacityRow(page).locator('.proof-verdict')).toHaveText('Accepted');
});

// Themes and widths

for (const theme of ['light', 'dark'] as const) {
  test(`the campaign stays readable in ${theme} at 1280, 1440 and 1920`, async ({ page }) => {
    await mockProofs(page, { theme });
    await openProofs(page);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await button(page, 'Open Campaign').click();
    for (const width of [1280, 1440, 1920]) {
      await expectReadable(page, width, [
        ['campaigns heading', page.locator('#proofs-campaigns-title')],
        ['campaign heading', page.locator('#proofs-campaign-title')],
        ['accepted verdict', page.locator('.proof-verdict[data-verdict="accepted"]')],
        ['open campaign', button(page, 'Open Campaign')],
      ]);
    }
  });
}

// Chicago title case over the Proofs view, with a campaign open.

test('every heading, button, label and notice of the Proofs view is in Chicago title case', async ({ page }) => {
  await mockProofs(page);
  await openCampaign(page);
  const texts = await proofs(page).locator('h3, button, legend, thead th, label, strong').evaluateAll(nodes => nodes.map(node => {
    const copy = node.cloneNode(true) as HTMLElement;
    copy.querySelectorAll('code, input, small').forEach(item => item.remove());
    return (copy.textContent ?? '').replace(/\s+/g, ' ').trim();
  }).filter(Boolean));
  expect(texts.length).toBeGreaterThan(5);
  const problems = texts.flatMap(text => titleCaseProblems(text).map(word => `${word} in "${text}"`));
  expect(problems).toEqual([]);
});
