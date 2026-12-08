import { expect, type Locator, type Page, type Route } from '@playwright/test';
import { contrast, ex, mockAudit, type AuditMock } from './audit';
import { detail, revision, snapshot } from './ui';

// Browser contract doubles for the M10 contract review and evidence export routes, built from the wire examples in
// tests/fixtures/duke-bridge-v2.json. As in autonomy.ts, the mock only reshapes them into the HTTP responses Duke returns.
// The audit mock serves everything else. A test moves the mock with Object.assign, or queues replies that wait on a gate.
type Json = Record<string, any>;
export type Reply = { status?: number; json: Json; wait?: Promise<void> };

export const projectId = 'p1';
export const base: string = ex.specCheckChanged.base;
export const againstBase: string = ex.specCheckChanged.delta.against;
export const changedDigest: string = ex.specCheckChanged.contract_digest;
export const firstDigest: string = ex.specCheckFirst.contract_digest;
export const runId: string = ex.inspectResponse.run.runId;
export const downloadUrl = '/api/v1/downloads/5e1c0d2a9b7f4e3a8c6d1b0f2e9a7c35';
export const drafted: Json = ex.openspecDraft.claims[0].claim;

// The claim rows of the last approved contract and of the committed contract, from the spec.check examples.
const claim = { id: 'claim', title: 'Example', statement: 'Changed example', assumptions: ['input is valid'], plannedChecks: ['behavior'] };

// The changes of the example, with each category populated except Settings Changed, which stays empty.
export const changedDelta: Json = {
  ...ex.specCheckChanged.delta,
  claims: {
    claim: { before: { id: 'claim', title: 'Example', statement: 'Example', assumptions: ['input is valid'] }, after: { id: 'claim', title: 'Example', statement: 'Changed example', assumptions: ['input is valid'] } },
    'added-claim': { before: null, after: { id: 'added-claim', title: 'Added', statement: 'Added claim statement', assumptions: [] } },
    'retired-claim': { before: { id: 'retired-claim', title: 'Retired', statement: 'Retired claim statement', assumptions: [] }, after: null },
  },
  formal: { formal: { before: { id: 'formal', claim: 'claim', engine: 'z3', expected: 'unsat' }, after: { id: 'formal', claim: 'claim', engine: 'z3', expected: 'sat' } } },
  behavior: {},
  order: {},
  settings: {},
  base_files: {},
};

// spec.check results as GET /projects/:id/contract/changes returns them: the digest is the committed contract's.
export const firstApproval: Json = { base, contractDigest: firstDigest, delta: null };
export const changed: Json = { base, contractDigest: changedDigest, delta: changedDelta };

export const openspecIncomplete: Json = {
  schema_version: 1, status: 'incomplete', revision: base, claims: [],
  diagnostics: [{ path: 'openspec/specs/exchange/spec.md', line: 7, detail: 'Requirement has no scenario' }],
};

// The project as Mentat reports it. Readiness and the changes are read only when a contract is approved or awaits approval.
export function projectWith(status: 'unconfigured' | 'needs-approval' | 'approved', digest = changedDigest): Json {
  const contract: Json = status === 'unconfigured' ? { status, claims: [] }
    : { status, digest, claims: [claim], ...(status === 'approved' ? { approvedSource: 'reviewer' } : {}) };
  return { id: projectId, name: 'Exchange', path: '/repo/exchange', branch: 'main', baseRevision: base, createdAt: '2026-01-01T00:00:00Z', contract };
}

// The task whose candidate has a recorded run, so the assurance view offers the export.
export const reviewTask: Json = {
  id: 't1', projectId, title: 'Repair Clamp', goal: 'Repair the clamp', model: 'codex', effort: 'high', status: 'review',
  createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', baseRevision: base, candidateRevision: revision,
  assurance: { status: 'pass', runId, revision, base, contractDigest: changedDigest, qualification: 'qualified', freshness: 'current', eligible: true, accepted: false, claims: [] },
};

export interface ContractReviewMock {
  audit: AuditMock;
  theme: 'light' | 'dark';
  project: Json;
  tasks: Json[];
  // Answers to GET contract/changes and GET openspec, in order, before the defaults below.
  changeReplies: Reply[];
  openspecReplies: Reply[];
  changes: Json;
  openspec: Json;
  // Answers to POST /tasks/:id/export, in order, before the default export.
  exportReplies: Reply[];
  verify: Json;
  // Every mutation this mock served, in order.
  bodies: { method: string; path: string; body?: Json }[];
  // The reads of contract changes and OpenSpec drafts, in order.
  reads: string[];
}

// Live mock: the state, readiness, changes, OpenSpec draft, task and export routes are served here. Every other route falls
// through to mockAudit, which serves the session, events, system and queue.
export async function mockContractReview(page: Page, patch: Partial<Omit<ContractReviewMock, 'audit'>> = {}): Promise<ContractReviewMock> {
  const audit = await mockAudit(page);
  const mock: ContractReviewMock = {
    audit, theme: 'light', project: projectWith('needs-approval'), tasks: [reviewTask], changeReplies: [], openspecReplies: [],
    changes: changed, openspec: ex.openspecDraft, exportReplies: [], verify: ex.evidenceVerifyRunPass, bodies: [], reads: [],
    ...patch,
  };
  const answer = async (route: Route, next: Reply | undefined, fallback: Json) => {
    const reply = next ?? { json: fallback };
    if (reply.wait) await reply.wait;
    return route.fulfill({ status: reply.status ?? 200, json: reply.json });
  };
  const project = `/projects/${projectId}`;
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const method = request.method();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (path === '/state') return route.fulfill({ json: { ...snapshot, settings: { ...snapshot.settings, theme: mock.theme }, projects: [mock.project], tasks: mock.tasks, attention: [], readiness: [] } });
    if (path === `${project}/readiness` && method === 'GET') return route.fulfill({ json: { status: 'ready', base: mock.project.baseRevision, digest: mock.project.contract.digest, detail: 'Docker verification is ready.' } });
    if (path === `${project}/contract/changes` && method === 'GET') {
      mock.reads.push('changes');
      return answer(route, mock.changeReplies.shift(), mock.changes);
    }
    if (path === `${project}/openspec` && method === 'GET') {
      mock.reads.push('openspec');
      return answer(route, mock.openspecReplies.shift(), mock.openspec);
    }
    if (path === '/tasks/t1' && method === 'GET') return route.fulfill({ json: { ...detail, task: mock.tasks[0], requests: [] } });
    if (path === '/tasks/t1/evidence' && method === 'GET') return route.fulfill({ json: { taskId: 't1', runId, revision, status: 'unavailable' } });
    if (path === '/tasks/t1/evidence/inspect' && method === 'GET') return route.fulfill({ json: ex.inspectResponse });
    if (path === '/tasks/t1/export' && method === 'POST') {
      mock.bodies.push({ method, path, body });
      return answer(route, mock.exportReplies.shift(), { downloadUrl, verify: mock.verify });
    }
    return route.fallback();
  });
  return mock;
}

// Chicago title case over the rendered headings, buttons and disclosure summaries, outside the claim rows: those show
// the committed statements, which are sentences. A hexadecimal word is an identifier, so it is not judged.
const lowercaseWords = new Set(['a', 'an', 'and', 'as', 'at', 'but', 'by', 'for', 'from', 'in', 'nor', 'of', 'on', 'or', 'the', 'to', 'up', 'via', 'with']);
export function titleCaseProblems(text: string): string[] {
  const words = text.split(/\s+/);
  return words.flatMap((word, index) => {
    const bare = word.replace(/^[^A-Za-z]+|[^A-Za-z]+$/g, '');
    if (!bare || /^[0-9a-f]{6,}$/.test(bare)) return [];
    const edge = index === 0 || index === words.length - 1 || /:$/.test(words[index - 1]);
    const lower = bare.toLowerCase();
    if (!edge && lowercaseWords.has(lower)) return bare === lower ? [] : [bare];
    return bare[0] === bare[0].toUpperCase() ? [] : [bare];
  });
}

// The visible headings, buttons and disclosure summaries of the console content, with their text.
export async function visibleControls(page: Page): Promise<string[]> {
  return page.locator('.console-content h3, .console-content button, .console-content summary, .console-content label')
    .evaluateAll(nodes => nodes.filter(node => !node.closest('.contract-signals')).map(node => (node.textContent ?? '').replace(/\s+/g, ' ').trim()).filter(Boolean));
}

// The summary of the disclosure whose text starts with the label.
export const summaryOf = (page: Page, label: string): Locator => page.locator('summary', { hasText: label });

// Checks that the page is laid out inside the viewport at this width, and that each locator is readable at 4.5:1.
export async function expectReadable(page: Page, width: number, locators: [string, Locator][]) {
  await page.setViewportSize({ width, height: 900 });
  for (const [name, locator] of locators) {
    await expect(locator, `${name} at ${width}px`).toBeVisible();
    const result = await contrast(locator);
    expect(result.ratio, `${name} at ${width}px: ${JSON.stringify(result)}`).toBeGreaterThanOrEqual(4.5);
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
}
