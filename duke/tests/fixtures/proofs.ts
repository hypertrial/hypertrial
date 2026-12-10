import type { Page } from '@playwright/test';
import { claudeSignedIn, ex, mockAudit, type AuditMock } from './audit';
import { detail, snapshot , needsEmpty } from './ui';

// Browser contract doubles for the M11 Lean image, proof campaigns and verify with campaigns, built from the wire examples in
// tests/fixtures/duke-bridge-v2.json. As in autonomy.ts and contract-review.ts, the mock only reshapes them into the HTTP
// responses Duke returns. It holds what Mentat would hold: the Lean image, the campaigns and their details, and the operations.
// A test moves them with settle, finishPrepare, finishCheck or finishLeanBuild. Everything else falls through to mockAudit.
type Json = Record<string, any>;
type Receipt = { status: string; result?: Json; error?: string; queuePosition?: number };

export const projectId = 'p1';
export const campaignId: string = ex.proofPrepared.campaign_id;
export const invalidCampaignId: string = ex.proofList.campaigns[1].campaignId;
export const base: string = ex.proofGet.base;
export const revision: string = ex.proofGet.revision;
export const taskDirectory: string = ex.proofGet.taskDirectory;
export const imageId: string = ex.leanImageBuilt.imageId;
export const staleImageId = `sha256:${'9'.repeat(64)}`;
export const submission = '/Users/example/submissions/offers';
export const [capacityTarget, feeTarget] = ['offers.capacity-proof', 'offers.fee-proof'];
export const targets = [capacityTarget, feeTarget];
export const operations = {
  lean: '5b0e7c21-9d4a-4f63-8a2e-1c7d3f9b6e40',
  prepare: 'a4c9e2f1-6b3d-4e8a-9c7f-1d2e3f4a5b6c',
  check: 'b5d0f3a2-7c4e-4f9b-8d80-2e3f4a5b6c7d',
};

const attempts: Record<string, string> = { [capacityTarget]: ex.proofGet.targets[0].latest.attempt, [feeTarget]: ex.proofGet.targets[1].latest.attempt };
const capacityDetail = ex.proofGet.targets[0].latest.detail;
// The fee target carries the verdict of a check. The capacity target is accepted in every check.
export const verdicts = {
  accepted: { label: 'Accepted', detail: 'The proof matches the approved statement and permitted axioms.' },
  rejected: { label: 'Rejected', detail: 'The proof uses an axiom the contract does not permit: Offers.trustedBound.' },
  incomplete: { label: 'Incomplete', detail: 'The check reached its 120-second limit before it finished.' },
} as const;
export type Verdict = keyof typeof verdicts;

export const proofClaims: Json[] = [
  { id: 'offers.capacity', statement: 'Offers stay within capacity', assumptions: [], plannedSignals: [{ id: capacityTarget, kind: 'lean-comparator' }] },
  { id: 'offers.fee', statement: 'Offer fees stay within the bound', assumptions: [], plannedSignals: [{ id: feeTarget, kind: 'lean-comparator' }] },
];
export const behaviorClaims: Json[] = [{ id: 'offers.capacity', statement: 'Offers stay within capacity', assumptions: [], plannedSignals: [{ id: 'offers.capacity-behavior', kind: 'behavior' }] }];

// The approved project, with the contract's claims. A claim's planned lean-comparator checks are the proof targets.
export function projectWith(status: 'approved' | 'needs-approval' = 'approved', claims: Json[] = proofClaims): Json {
  return { id: projectId, name: 'Offers', path: '/Users/example/application', branch: 'main', baseRevision: base, createdAt: '2026-01-01T00:00:00Z', contract: { status, digest: 'e'.repeat(64), claims } };
}

// The candidate under review, whose revision the open campaign was prepared for.
export function candidate(): Json {
  const runId = 'd'.repeat(32);
  return { id: 't1', projectId, title: 'Repair offers', goal: 'Repair the offer bounds', model: 'codex', effort: 'high', status: 'review', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', baseRevision: base, candidateRevision: revision, assurance: { status: 'pass', runId, revision, base, qualification: 'qualified', freshness: 'current', eligible: true, accepted: false, claims: [] } };
}

// proof.get for the campaign. Each target has a round and its latest verdict once a check has run; the rest are not checked.
// The capacity target is accepted in every check, so the fee target carries the verdict.
export function campaign(ids: string[] = targets, latest?: Verdict, extra: Json = {}): Json {
  const rows = ex.proofGet.targets.filter((target: Json) => ids.includes(target.id)).map((target: Json) => {
    const fee = target.id === feeTarget;
    const verdict = latest === undefined ? undefined : fee ? latest : 'accepted';
    return { ...target, selected: true, rounds: verdict ? 1 : 0, latest: verdict ? { attempt: attempts[target.id], status: verdict, detail: fee ? verdicts[latest].detail : capacityDetail, durationSeconds: fee ? 38.2 : 41.8 } : null };
  });
  return { ...structuredClone(ex.proofGet), targets: rows, usage: { ...ex.proofGet.usage, seconds: latest ? 80 : 0 }, ...extra };
}

// The campaign as proof.list lists it, and the proof.check result a submission returns.
export const openEntry = (ids: string[] = targets): Json => ({ campaignId, base, revision, targets: ids, status: 'open' });
export function checkResult(verdict: Verdict, ids: string[] = targets): Json {
  const rows = ids.map(id => {
    const fee = id === feeTarget;
    return { id, attempt: attempts[id], target: id, status: fee ? verdict : 'accepted', detail: fee ? verdicts[verdict].detail : capacityDetail, duration_seconds: fee ? 38.2 : 41.8, logs: {} };
  });
  const status = rows.some(row => row.status === 'incomplete') ? 'incomplete' : rows.some(row => row.status === 'rejected') ? 'violation' : 'pass';
  return { schema_version: 1, status, campaign_id: campaignId, targets: rows, duration_seconds: 80, obligations: ids, dependencies: [], completed_lemmas: 'unavailable', blockers: [], usage: 'unavailable' };
}

export interface ProofsMock {
  audit: AuditMock;
  theme: 'light' | 'dark';
  project: Json;
  task: Json;
  // system.lean and system.operations, as Mentat reports them.
  lean: Json;
  operations: Json;
  // proof.list campaigns, and proof.get by campaign ID.
  campaigns: Json[];
  details: Record<string, Json>;
  // Operation receipts by operation ID, as GET /operations/:id returns them.
  receipts: Record<string, Json>;
  // Every mutation this mock served, in order.
  bodies: { method: string; path: string; body?: Json }[];
}

// Mentat settles an operation. Duke's Proofs view polls its receipt, but the Setup view reads it only when an event arrives.
export function settle(mock: ProofsMock, operationId: string, receipt: Receipt) {
  mock.receipts[operationId] = { operationId, ...receipt };
}

// The prepared campaign is listed and opened, with no round checked yet.
export function finishPrepare(mock: ProofsMock, ids: string[] = targets) {
  mock.campaigns = [openEntry(ids), ...mock.campaigns.filter(item => item.campaignId !== campaignId)];
  mock.details[campaignId] = campaign(ids);
  settle(mock, operations.prepare, { status: 'completed', result: { ...ex.proofPrepared, targets: ids, task_directory: taskDirectory } });
}

export function finishCheck(mock: ProofsMock, verdict: Verdict, ids: string[] = targets) {
  mock.details[campaignId] = campaign(ids, verdict);
  settle(mock, operations.check, { status: 'completed', result: checkResult(verdict, ids) });
}

// The Lean build settles. Setup reads the receipt again only when the events stream reports a change, so a test calls notify.
export function finishLeanBuild(mock: ProofsMock) {
  mock.lean = { version: '4.35.0', imageId, next: 'none' };
  mock.operations = {};
  settle(mock, operations.lean, { status: 'completed', result: ex.leanImageBuilt });
}

// Replaces EventSource before the page loads, as setup.spec.ts does, so a test can deliver the generic change notice while the
// stream stays open. A held route that is answered and closed races the browser's open handler and drops the notice.
export async function fakeEvents(page: Page) {
  await page.addInitScript(() => {
    class FakeEvents {
      onopen: (() => void) | null = null; onmessage: (() => void) | null = null; onerror: (() => void) | null = null;
      constructor() { (window as any).__fixtureEvents = this; queueMicrotask(() => this.onopen?.()); }
      addEventListener() {}
      close() {}
    }
    (window as any).EventSource = FakeEvents;
  });
}
export const notify = (page: Page) => page.evaluate(() => (window as any).__fixtureEvents.onmessage());

// Live mock: the state, system, proof, operation and task routes are served here. Every other route falls through to mockAudit.
export async function mockProofs(page: Page, patch: Partial<Omit<ProofsMock, 'audit'>> = {}): Promise<ProofsMock> {
  const audit = await mockAudit(page);
  const mock: ProofsMock = {
    audit, theme: 'light', project: projectWith(), task: candidate(),
    lean: { version: '4.35.0', imageId, next: 'none' }, operations: {},
    campaigns: structuredClone(ex.proofList.campaigns), details: { [campaignId]: campaign(targets, 'rejected') }, receipts: {}, bodies: [],
    ...patch,
  };
  const project = `/projects/${projectId}`;
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const method = request.method();
    const url = new URL(request.url());
    const path = url.pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    const reply = (json: Json, status = 200) => route.fulfill({ status, json });
    const record = () => mock.bodies.push({ method, path, body });

    if (path === '/state') return reply({ ...snapshot, projects: [mock.project], tasks: [mock.task], attention: [], settings: { ...snapshot.settings, theme: mock.theme } });
    if (path === '/system') return reply({ apiKey: { set: false, last4: null }, claude: claudeSignedIn, notionToken: { set: false, last4: null }, queue: { length: 0 }, lean: mock.lean, operations: mock.operations });
    if (path === `${project}/readiness`) return reply({ status: 'ready', base, digest: mock.project.contract.digest, detail: 'Docker verification is ready.' });

    if (path === `${project}/proofs` && method === 'GET') {
      const filter = url.searchParams.get('revision');
      return reply({ campaigns: mock.campaigns.filter(item => filter === null || item.revision === filter) });
    }
    if (path === `${project}/proofs` && method === 'POST') {
      record();
      mock.receipts[operations.prepare] = { operationId: operations.prepare, kind: 'proof.prepare', status: 'running', queuePosition: 1 };
      return reply({ operationId: operations.prepare }, 202);
    }
    if (path === '/proof/image' && method === 'POST') {
      record();
      mock.receipts[operations.lean] = { operationId: operations.lean, kind: 'proof.image.build', status: 'running' };
      mock.operations = { leanImage: operations.lean };
      return reply({ operationId: operations.lean }, 202);
    }

    const proof = /^\/proofs\/([0-9a-f]{32})(\/check)?$/.exec(path);
    if (proof) {
      const [, id, action] = proof;
      if (action) {
        if (method !== 'POST') return reply({ error: 'Method not allowed' }, 405);
        record();
        mock.receipts[operations.check] = { operationId: operations.check, kind: 'proof.check', status: 'running' };
        return reply({ operationId: operations.check }, 202);
      }
      return mock.details[id] ? reply(mock.details[id]) : reply({ error: 'Proof campaign not found' }, 404);
    }

    const operation = /^\/operations\/([^/]+)(\/cancel)?$/.exec(path);
    if (operation) {
      const [, id, action] = operation;
      const current = mock.receipts[id];
      if (!current) return reply({ error: 'Unknown operation' }, 404);
      if (action) {
        if (method !== 'POST') return reply({ error: 'Method not allowed' }, 405);
        record();
        mock.receipts[id] = { ...current, status: 'cancel_requested' };
        return reply(mock.receipts[id]);
      }
      return reply(current);
    }

    if (path === '/tasks/t1' && method === 'GET') return reply({ ...detail, task: mock.task, requests: [] });
    if (path === '/tasks/t1/log' && method === 'GET') return reply({ messages: detail.messages, nextBefore: null });
    if (path === '/tasks/t1/changes' && method === 'GET') return reply({ diff: detail.diff, revision });
    if (path === '/tasks/t1/evidence' && method === 'GET') return reply({ taskId: 't1', runId: mock.task.assurance.runId, revision, status: 'unavailable' });
    if (path === '/tasks/t1/verify' && method === 'POST') {
      record();
      return reply(mock.task);
    }
    return route.fallback();
  });
  return mock;
}
