import { expect, type Page } from '@playwright/test';
import { approvedScope, dryRunRecord, emptyScope, ex, mockAudit, needsApproval, type AuditMock } from './audit';
import { needsEmpty } from './ui';

// Mocked Scope view for scope-hardening.spec.ts. mockAudit answers the GETs, and this layer answers the scope POSTs (draft,
// dry run and save) and moves the scope on as Mentat would. A start completes unless the test passes its receipt in `start`.
type Json = Record<string, any>;
type Start = 'draft' | 'dryRun';

export const draftId: string = ex.scopeDraftCompleted.params.operationId;
export const dryRunId: string = ex.scopeDryRunCompleted.params.operationId;
export const validDraft: Json = ex.scopeGetH1.draft;
export const invalidDraft: Json = { ...validDraft, status: 'invalid', errors: [ex.scopeDraftInvalidCompleted.params.result.errors[0]] };
export const draftChanges: Json[] = ex.scopeGetH1.changes.draft;
export const requirement: Json = validDraft.form.requirements[0];
export const approvedChanges: Json[] = [
  { path: 'obligations/XCHG-002/statement', before: 'Each order is filled once.', after: "Each order's accepted quantity equals its filled, cancelled and remaining quantity." },
  { path: 'plan/0', before: null, after: ['sh', 'scripts/run-suite.sh', 'x001', '--locked'] },
  { path: 'summary', before: 'Order book', after: 'Exchange order book: matching, fills and accounting' },
];

const unsaved: Json = { status: 'none' };
// The saved scope before any review: one owner requirement beside the obligation, and no Dry Run yet.
export const savedScope = (fields: Json = {}): Json => ({ ...needsApproval(unsaved), requirements: [requirement], ...fields });
// An empty scope that already holds a draft, as the view shows it before the first save.
export const draftedScope = (fields: Json = {}): Json => ({ ...emptyScope(), draft: validDraft, changes: { draft: draftChanges, approved: null }, ...fields });
export const approvedWithChanges = (changes: Json[]): Json => ({ ...approvedScope(), changes: { draft: null, approved: changes } });

// refuse holds the 409 message Mentat gives for a draft or dry run that it will not start.
export async function mockScope(page: Page, scope: Json, options: { theme?: 'light' | 'dark'; receipts?: Record<string, Json>; start?: Partial<Record<Start, Json>>; refuse?: Partial<Record<Start, string>> } = {}): Promise<AuditMock> {
  // mockAudit spreads its patch over the defaults, so an option the test leaves out must not be passed as undefined.
  const mock = await mockAudit(page, { scope, ...(options.theme && { theme: options.theme }), ...(options.receipts && { receipts: options.receipts }) });
  // Registered after mockAudit, so this layer sees each scope POST first and falls back for everything else.
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/scope(\/draft|\/dry-run)?$/, async route => {
    const request = route.request();
    if (request.method() !== 'POST') return route.fallback();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    mock.bodies.push({ method: 'POST', path, body });
    if (path.endsWith('/scope')) {
      mock.scope = { ...needsApproval(unsaved), draft: mock.scope.draft, changes: { draft: mock.scope.changes?.draft ?? null, approved: null }, requirements: body.requirements };
      return route.fulfill({ json: ex.scopeSaved });
    }
    const kind: Start = path.endsWith('/draft') ? 'draft' : 'dryRun';
    if (options.refuse?.[kind]) return route.fulfill({ status: 409, json: { error: options.refuse[kind] } });
    const id = kind === 'draft' ? draftId : dryRunId;
    const receipt = options.start?.[kind] ?? { operationId: id, kind: kind === 'draft' ? 'scope.draft' : 'scope.dryRun', status: 'completed' };
    mock.receipts[id] = receipt;
    const outcome: Json = receipt.status !== 'completed' ? {}
      : kind === 'draft' ? { draft: validDraft, changes: { draft: draftChanges, approved: mock.scope.changes?.approved ?? null } }
      : { dryRun: { status: 'done', record: dryRunRecord } };
    mock.scope = { ...mock.scope, ...outcome, running: receipt.status === 'running' ? { [kind]: id } : {} };
    return route.fulfill({ status: 202, json: { operationId: id } });
  });
  return mock;
}

// Overflow and overlap for the Scope view: the page must not scroll sideways, and no two visible controls may overlap.
export async function layoutProblems(page: Page): Promise<{ overflow: number; overlaps: string[] }> {
  return page.evaluate(() => {
    const root = document.documentElement;
    // checkVisibility skips controls inside a closed <details>, which Chromium still lays out (clipped), so they have boxes.
    const controls = [...document.querySelectorAll<HTMLElement>('.scope-view button, .scope-view input, .scope-view select, .scope-view textarea, .scope-view summary')]
      .filter(element => element.checkVisibility())
      .map(element => ({ name: `${element.tagName.toLowerCase()} "${(element.textContent || element.getAttribute('aria-label') || '').trim().slice(0, 40)}"`, box: element.getBoundingClientRect() }))
      .filter(({ box }) => box.width > 0 && box.height > 0);
    const overlaps: string[] = [];
    for (let i = 0; i < controls.length; i++) for (let j = i + 1; j < controls.length; j++) {
      const a = controls[i].box, b = controls[j].box;
      const width = Math.min(a.right, b.right) - Math.max(a.left, b.left);
      const height = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
      if (width > 1 && height > 1) overlaps.push(`${controls[i].name} overlaps ${controls[j].name}`);
    }
    return { overflow: root.scrollWidth - root.clientWidth, overlaps };
  });
}

export async function expectLayoutClean(page: Page) {
  const { overflow, overlaps } = await layoutProblems(page);
  expect(overflow, 'horizontal overflow').toBeLessThanOrEqual(0);
  expect(overlaps, 'overlapping controls').toEqual([]);
}
