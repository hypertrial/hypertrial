import type { Page, Route } from '@playwright/test';
import { project, runningSystem, snapshot } from './ui';

// A stateful double of the audit routes. It applies each request the way the server would, so a spec can drive a
// whole audit: start a run, move it to a state, edit, approve. `finish` and the other helpers stand in for the engine.
export const head = 'b'.repeat(40);
export const auditId = 'audit-e2e-1';
const digest = (char: string) => char.repeat(64);
const defaultBudget = { dollars: 10, wallClockSeconds: 3600, sclRounds: 6, ivlRounds: 6 };
const refs = {
  head,
  branches: [{ name: 'main', commit: head }],
  tags: [{ name: 'v0.9.0', commit: 'c'.repeat(40) }],
  recent: [{ commit: head, subject: 'Add audit records', date: '2026-12-11T21:30:00+00:00' }],
};

export const claims = [
  { id: 'c1', parent: null, text: 'Queue entries are ordered by arrival.', kind: 'observation', sources: [{ path: 'src/queue.py', lines: [1, 2] }], acceptance: [], dependsOn: [], assumptions: [] },
  { id: 'c2', parent: 'c1', text: 'Each entry is returned once.', kind: 'inference', sources: [], acceptance: ['Dequeue returns the oldest entry'], dependsOn: [], assumptions: ['One consumer'] },
];

export function casView(overrides: Record<string, unknown> = {}) {
  return {
    digest: digest('1'), version: 1, approved: false, stale: false,
    qualification: { status: 'qualified', notes: '' },
    claims, coverage: { 'src/queue.py': { status: 'mapped', claimIds: ['c1'] }, 'docs/guide.md': { status: 'unresolved', claimIds: [] } },
    held: [], merges: {},
    ...overrides,
  };
}

export function detail(overrides: Record<string, unknown> = {}) {
  return {
    id: auditId, repo: project.path, revision: head, status: 'drafting_cas', holdReason: null,
    model: 'claude-haiku-5-5', created: '2026-12-11T12:00:00+00:00', spentDollars: 0,
    head: { audit: digest('4'), cas: null, fas: null, report: null, approvedCas: null },
    budget: { ...defaultBudget },
    meter: { spentDollars: 0, elapsedSeconds: 0, rounds: { scl: 0, ivl: 0 }, resumeFrom: null, running: null, inventory: null },
    events: [{ at: '2026-12-11T12:00:00Z', kind: 'created', record: digest('4'), note: '' }],
    ...overrides,
  } as Record<string, any>;
}

type Json = Record<string, any>;

export class FakeAudits {
  readonly audits = new Map<string, Json>();
  readonly casViews = new Map<string, Json>();
  readonly requests: { method: string; path: string; body?: Json }[] = [];
  needs: unknown[] = [];
  private created = 0;
  constructor(private readonly page: Page) {}

  // Serves every /api/v1 route the audit screens use. Requests are recorded for the spec to assert on.
  async install() {
    await this.page.route('**/api/v1/**', route => this.handle(route));
  }

  // Seeds an audit that already exists, with its specification when it has one.
  seed(audit: Json, cas?: Json) {
    this.audits.set(audit.id, audit);
    if (cas) this.casViews.set(audit.id, cas);
  }

  // What the engine does when a state is reached: the run stops, the status changes.
  finish(status: string, extra: Json = {}) {
    const audit = this.audits.get(auditId)!;
    Object.assign(audit, { status, ...extra });
    audit.meter.running = null;
  }

  private async handle(route: Route) {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace(/^\/api\/v1/, '');
    const method = request.method();
    const body = method !== 'GET' && request.postData() ? request.postDataJSON() as Json : undefined;
    this.requests.push({ method, path, body });
    const reply = (value: unknown, status = 200) => route.fulfill({ status, json: value });
    if (path.endsWith('/events')) return route.abort();
    if (path === '/session') return reply({ csrfToken: 'test-token' });
    if (path === '/state') return reply(snapshot);
    if (path === '/system') return reply(runningSystem);
    if (path === '/needs') return reply({ items: this.needs });
    if (path === `/projects/${project.id}/refs`) return reply(refs);
    if (path === `/projects/${project.id}/audits`) {
      if (method === 'GET') return reply({ audits: [...this.audits.values()].filter(audit => audit.repo === project.path) });
      this.created += 1;
      const id = this.created === 1 ? auditId : `audit-e2e-${this.created}`;
      const audit = detail({ id, revision: body?.revision, model: body?.model, budget: body?.budget, repo: project.path });
      this.audits.set(id, audit);
      return reply(audit, 201);
    }
    const match = /^\/audits\/([^/]+)(?:\/(.+))?$/.exec(path);
    if (match) {
      const [, id, action] = match;
      const audit = this.audits.get(id);
      if (!audit) return reply({ error: 'Unknown audit' }, 404);
      if (!action && method === 'GET') return reply(audit);
      if (action === 'run') {
        if (audit.status === 'held') { audit.status = audit.meter.resumeFrom ?? 'drafting_cas'; audit.holdReason = null; }
        if (audit.status === 'interrupted') audit.status = 'drafting_cas';
        const cas = this.casViews.get(id);
        if (audit.status === 'awaiting_cas_approval' && cas && cas.qualification.status !== 'qualified') cas.qualification = { status: 'qualified', notes: '' };
        audit.meter.running = { pid: 4242, since: '2026-12-11T12:00:01+00:00' };
        return reply({ operationId: `run-${id}` }, 202);
      }
      if (action === 'cancel') {
        Object.assign(audit, { status: 'held', holdReason: 'Cancelled by the user' });
        audit.meter.resumeFrom = 'drafting_cas';
        audit.meter.running = null;
        return reply({ ...audit, cancelRequested: true });
      }
      if (action === 'budget') { audit.budget = body; return reply(audit); }
      if (action === 'cas' && method === 'GET') {
        const cas = this.casViews.get(id);
        return cas ? reply(cas) : reply({ error: 'No specification yet' }, 409);
      }
      if (action === 'cas/edits') return this.edit(id, body!, reply);
      if (action === 'decisions') {
        const cas = this.casViews.get(id)!;
        if (body?.digest !== cas.digest) return reply({ error: 'This version is not the current specification.' }, 409);
        return reply({
          token: 'token-1', expiresAt: '2026-12-11T12:05:00+00:00',
          summary: { version: cas.version, digest: cas.digest, claims: cas.claims.length, heldItems: cas.held.length, coverage: countCoverage(cas) },
        });
      }
    }
    if (path === '/decisions/commit') {
      if (body?.token !== 'token-1') return reply({ error: 'The approval expired.' }, 400);
      const audit = [...this.audits.values()].find(item => item.status === 'awaiting_cas_approval')!;
      const cas = this.casViews.get(audit.id)!;
      cas.approved = true;
      audit.head.approvedCas = cas.digest;
      audit.status = 'deriving_fas';
      return reply(audit);
    }
    return reply({ error: 'Unexpected request' }, 400);
  }

  // Applies the edits to the specification, moves it to a new version, and asks for a check, as the engine does.
  private edit(id: string, body: Json, reply: (value: unknown, status?: number) => Promise<void>) {
    const cas = this.casViews.get(id)!;
    if (body.baseDigest !== cas.digest) return reply({ error: 'The specification changed. Reload it and edit again.' }, 409);
    for (const edit of body.edits as Json[]) {
      if (edit.op === 'update_claim') cas.claims = cas.claims.map((claim: Json) => (claim.id === edit.claim.id ? edit.claim : claim));
      if (edit.op === 'add_claim') cas.claims = [...cas.claims, edit.claim];
      if (edit.op === 'remove_claim') cas.claims = cas.claims.filter((claim: Json) => claim.id !== edit.id);
      if (edit.op === 'set_coverage') cas.coverage = { ...cas.coverage, [edit.path]: { status: edit.status, claimIds: edit.claimIds } };
      if (edit.op === 'resolve_held') cas.held = cas.held.map((item: Json, index: number) => (index === edit.index ? { ...item, resolution: edit.resolution } : item));
    }
    cas.version += 1;
    cas.digest = digest(String(cas.version + 1));
    cas.qualification = { status: 'unqualified', notes: '' };
    return reply(cas);
  }
}

function countCoverage(cas: Json) {
  const counts = { mapped: 0, unresolved: 0, outOfScope: 0 };
  for (const entry of Object.values(cas.coverage) as Json[]) {
    if (entry.status === 'mapped') counts.mapped += 1;
    else if (entry.status === 'unresolved') counts.unresolved += 1;
    else counts.outOfScope += 1;
  }
  return counts;
}
