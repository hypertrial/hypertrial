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
  { id: 'c1', parent: null, text: 'Queue entries are ordered by arrival.', kind: 'observation', sources: [{ path: 'src/queue.py', lines: [1, 2], basis: 'observation' }], examples: [{ kind: 'accepted', start: 'Queue holds A, then B', action: 'Dequeue', result: 'A is returned' }, { kind: 'forbidden', start: 'Queue holds A, then B', action: 'Dequeue', result: 'B is returned' }], dependsOn: [], assumptions: [] },
  { id: 'c2', parent: 'c1', text: 'Each entry is returned once.', kind: 'inference', sources: [], examples: [{ kind: 'accepted', start: 'Queue holds A', action: 'Dequeue twice', result: 'A is returned once, then the queue is empty' }, { kind: 'forbidden', start: 'Queue holds A', action: 'Dequeue twice', result: 'A is returned twice' }], dependsOn: [], assumptions: ['a1'] },
];
export const assumptions = [
  { id: 'a1', version: 1, text: 'One consumer', justification: 'The only reader is the worker loop.', scope: 'The in-process queue.', invalidatedWhen: 'A second reader starts.', dependsOn: [] },
];

export function casView(overrides: Record<string, unknown> = {}) {
  return {
    digest: digest('1'), version: 1, approved: false, stale: false,
    qualification: { status: 'qualified', notes: '' },
    claims, assumptions, coverage: { 'src/queue.py': { status: 'mapped', claimIds: ['c1'] }, 'docs/guide.md': { status: 'unresolved', claimIds: [] } },
    held: [], merges: {},
    ...overrides,
  };
}

export function detail(overrides: Record<string, unknown> = {}) {
  return {
    id: auditId, repo: project.path, revision: head, status: 'drafting_cas', holdReason: null, holdAction: 'none', report: null, prior: null,
    model: 'claude-haiku-5-5', created: '2026-12-11T12:00:00+00:00', spentDollars: 0,
    head: { audit: digest('4'), cas: null, fas: null, report: null, approvedCas: null },
    budget: { ...defaultBudget },
    meter: { spentDollars: 0, elapsedSeconds: 0, rounds: { cas: 0, fas: 0, reentry: 0, ivl: 0 }, resumeFrom: null, running: null, inventory: null },
    events: [{ at: '2026-12-11T12:00:00Z', kind: 'created', record: digest('4'), note: '' }],
    ...overrides,
  } as Record<string, any>;
}

type Json = Record<string, any>;

// The repository's top two levels, as Hypertrial lists them for the scope picker.
const tree = {
  commit: head,
  entries: [
    { path: 'README.md', kind: 'file' },
    { path: 'docs', kind: 'dir' },
    { path: 'docs/guide.md', kind: 'file' },
    { path: 'src', kind: 'dir' },
    { path: 'src/queue.py', kind: 'file' },
  ],
};

// Records of one published-style report: a finding that contradicts an obligation, a trace run that failed at its second step,
// and a gap. Digests are 64 hex characters; each named role has its own fixed digest so the specs can refer to them.
export const reportDigest = digest('5');
export function reportRecords({ bug = true }: { bug?: boolean } = {}): Map<string, Json> {
  const records = new Map<string, Json>();
  const obligations = [digest('7'), digest('8')];
  records.set(digest('6'), { version: 1, cas: digest('1'), obligations, merges: {}, versions: {}, qualification: { status: 'qualified', notes: '' }, depends: [digest('1'), ...obligations] });
  records.set(obligations[0], { id: 'o1', version: 1, statement: 'Dequeue returns the oldest entry.', claim_ids: ['c1'], assumptions: [], cornerstone: true, evidence: 'behavioral', qualification: { status: 'qualified', notes: '' }, depends: [] });
  records.set(obligations[1], { id: 'o2', version: 1, statement: 'The model keeps arrival order.', claim_ids: ['c2'], assumptions: [], cornerstone: false, evidence: 'proof', qualification: { status: 'qualified', notes: '' }, depends: [] });
  records.set(digest('c'), {
    id: 'k1', kind: 'trace', obligations: ['o1@1'], controls: { known_good: [], known_bad: [] }, coverage: 'src/queue.py', qualification: { status: 'qualified', notes: '' }, depends: [obligations[0]],
    body: { entry_point: 'Queue', initial_state: {}, steps: [
      { op: 'construct', id: 's1', target: 'Queue', args: [], expect: { observation: 'e1', obligations: [], outcome: { kind: 'returns', value: null } } },
      { op: 'call', id: 's2', receiver: 's1', method: 'dequeue', args: [], expect: { observation: 'e2', obligations: ['o1@1'], outcome: { kind: 'returns', value: 'a' } } },
      { op: 'call', id: 's3', receiver: 's1', method: 'dequeue', args: [], expect: { observation: 'e3', obligations: ['o1@1'], outcome: { kind: 'returns', value: 'c' } } },
    ] },
  });
  records.set(digest('d'), {
    check: digest('c'), revision: head, image: 'python:3.12', tool: { package_version: '0.1.3', package_digest: digest('9') }, entry_point: 'Queue', outcome: 'failed',
    observations: [
      { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
      { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'b' }, matched: false },
    ],
    unattempted: ['s3'], limits: [], proof: null, depends: [digest('c')],
  });
  // A passing run of the same check: the established result without a bug replays it.
  records.set(digest('g'), {
    check: digest('c'), revision: head, image: 'python:3.12', tool: { package_version: '0.1.3', package_digest: digest('9') }, entry_point: 'Queue', outcome: 'passed',
    observations: [
      { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
      { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'a' }, matched: true },
      { step: 's3', observation: 'e3', observed: { kind: 'returns', value: 'c' }, matched: true },
    ],
    unattempted: [], limits: [], proof: null, depends: [digest('c')],
  });
  // The smallest reproduction of the bug: the same mismatch from the first two steps, with the rest of the trace removed.
  records.set(digest('3'), {
    id: 'k1-reduced', kind: 'trace', obligations: ['o1@1'], controls: { known_good: [], known_bad: [] }, coverage: 'src/queue.py', qualification: { status: 'qualified', notes: `reduced from ${digest('c')}` }, depends: [obligations[0]],
    body: { entry_point: 'Queue', initial_state: {}, steps: [
      { op: 'construct', id: 's1', target: 'Queue', args: [], expect: { observation: 'e1', obligations: [], outcome: { kind: 'returns', value: null } } },
      { op: 'call', id: 's2', receiver: 's1', method: 'dequeue', args: [], expect: { observation: 'e2', obligations: ['o1@1'], outcome: { kind: 'returns', value: 'a' } } },
    ] },
  });
  records.set(digest('2'), {
    check: digest('3'), revision: head, image: 'python:3.12', tool: { package_version: '0.1.3', package_digest: digest('9') }, entry_point: 'Queue', outcome: 'failed',
    observations: [
      { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
      { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'b' }, matched: false },
    ],
    unattempted: [], limits: [], proof: null, depends: [digest('3')],
  });
  records.set(digest('e'), { id: 'f1', obligation: 'o1@1', verdict: 'contradicts', state: bug ? 'corroborated' : 'candidate', statement: 'The second entry comes back as the last one.', proposer: 'Generator', runs: bug ? [digest('d'), digest('2')] : [digest('d')], reproduction: digest('d'), reduced: bug ? digest('2') : null, cited: [], critiques: [], depends: bug ? [digest('d'), digest('2')] : [digest('d')] });
  // A candidate the blind first review did not agree with, so it is rejected; the report keeps it with its reasons.
  records.set(digest('0'), {
    id: 'f2', obligation: 'o1@1', verdict: 'contradicts', state: 'rejected', statement: 'The second entry may come back last.', proposer: 'findings.propose', runs: [digest('d')], reproduction: digest('d'), reduced: null, cited: [],
    critiques: [
      { agent: 'findings.assess.1', verdict: 'rejected', notes: 'assessed open: the runs do not settle it', blind: true, assessed: 'open' },
      { agent: 'findings.corroborate.2', verdict: 'reproduced', notes: 'the fresh run shows the same mismatch', blind: false, assessed: null },
    ],
    depends: [digest('d')],
  });
  records.set(digest('f'), { ref: 'o2@1', label: 'unattempted', reason: 'No trace reaches this model yet.', depends: [] });
  // A cornerstone gap: the cornerstone obligation o1 has no trace that observes its last entry.
  records.set(digest('p'), { ref: 'o1@1', label: 'inconclusive', reason: 'No trace observes the last entry.', depends: [] });
  // The target's own tests, which passed: a native run that disagrees with a supported bug is shown as a conflict.
  records.set(digest('n'), { command: ['uv', 'run', 'pytest', 'tests/unit'], revision: head, image: 'python:3.12', outcome: 'passed', returncode: 0, output: '3 passed in 0.12s', depends: [digest('4')] });
  records.set(reportDigest, {
    audit: auditId, revision: head, scope: { paths: [], note: '' }, cas: digest('1'), fas: digest('6'), native: bug ? digest('n') : null, summary: bug ? 'One supported bug was found: the second entry comes back last.' : 'No supported bugs were found: each result holds within its coverage.',
    results: [
      { obligation: 'o1@1', cornerstone: true, result: bug ? 'bug' : 'established', evidence: 'behavioral', formal_coverage: 'none', concrete_coverage: 'src/queue.py', limits: [], applicability: 'implementation', fresh: true, replay: [bug ? digest('d') : digest('g')], conflicts: bug ? [digest('g'), digest('n')] : [], guidance: bug ? [digest('h')] : [], cost: { dollars: 0.12, model_calls: 5, checker_runs: 3, seconds: 41 } },
      { obligation: 'o2@1', cornerstone: false, result: 'model_result_with_gap', evidence: 'proof', formal_coverage: 'src/model.py', concrete_coverage: 'none', limits: ['Model only.'], applicability: 'model', fresh: false, replay: [], conflicts: [], guidance: [], cost: { dollars: 0.04, model_calls: 2, checker_runs: 0, seconds: 9 } },
    ],
    findings: bug ? [digest('e')] : [], rejected: [digest('0')], gaps: [digest('p'), digest('f')],
    suspected: [{ question: 'The README says a full queue raises an error, while enqueue returns None.', claims: ['c2'], sources: [{ path: 'README.md', lines: [12, 14] }, { path: 'src/queue.py', lines: null }], reasons: ['No check could show it.'] }],
    unattributed: { dollars: 0.03, model_calls: 1, checker_runs: 1, seconds: 12 }, state: 'draft', frozen_digest: null,
    // The proposed fix for the supported bug: a proposal, shown as one, that rests on its finding, requirement and witness run.
    guidance: bug ? [{ digest: digest('h'), finding: digest('e'), obligation: digest('b'), witness: digest('d'), proposal: 'Raise QueueFull when the queue is full instead of returning None.' }] : [],
    depends: [],
  });
  return records;
}

// The report's gaps as the report view returns them: ranked, cornerstone first, each with the claims it affects.
export function reportGaps(records: Map<string, Json>): Json[] {
  return [
    { ...records.get(digest('p')), digest: digest('p'), cornerstone: true, affected_claims: ['c1'] },
    { ...records.get(digest('f')), digest: digest('f'), cornerstone: false, affected_claims: ['c2'] },
  ];
}

// The replays stored under run d, newest last: one that ran and differs only in its image, and one the runner could not run.
export function storedReplays(): Json[] {
  const recorded = reportRecords().get(digest('d'))!;
  return [
    { digest: digest('r'), run: digest('d'), replayed: { ...recorded, image: 'python:3.13' }, unavailable: null, differences: [{ step: null, observation: null, field: 'image', recorded: 'python:3.12', replayed: 'python:3.13' }], depends: [digest('d')] },
    { digest: digest('q'), run: digest('d'), replayed: null, unavailable: 'The runner VM is not running', differences: [], depends: [digest('d')] },
  ];
}

export class FakeAudits {
  readonly audits = new Map<string, Json>();
  readonly casViews = new Map<string, Json>();
  readonly records = new Map<string, Json>();
  // The replays stored under each run, newest last, as the evidence of a run lists them.
  readonly replays: Json[] = storedReplays();
  readonly chats = new Map<string, Json[]>();
  readonly requests: { method: string; path: string; body?: Json }[] = [];
  needs: unknown[] = [];
  // An audit's number in its project is fixed the first time it is listed, oldest first, as the server numbers them; it survives a delete.
  private readonly numbers = new Map<string, number>();
  private numbered = 0;
  private created = 0;
  private issued = 0;
  // While set, a run stays in its preparation until releasePreparation(), so the page can show the step Duke is taking.
  holdPreparation = false;
  // The answer to the next replay of a run. The replay is stored under its run, as the engine stores it; a spec sets the answer it needs.
  replay: Json | null = null;
  // A decision token is single use and names the digest it was prepared for.
  private readonly tokens = new Map<string, { auditId: string; kind: string; digest: string; used: boolean }>();
  constructor(private readonly page: Page) {
    // The claim c1 as a record, so a chat link to it can find the claim in the specification.
    this.records.set(digest('a'), { id: 'c1', text: 'Queue entries are ordered by arrival.' });
    this.records.set(digest('1'), { claims: [digest('a'), digest('b')] });
  }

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

  // Ends the preparation a run is held in, and the run starts.
  releasePreparation() {
    const audit = this.audits.get(auditId)!;
    delete audit.preparing;
    audit.meter.running = { pid: 4242, since: '2026-12-11T12:00:01+00:00' };
  }

  // Another edit lands after the reviewer opened a dialog: the head moves on, as the engine moves it on every edit.
  reviseSpecification() {
    this.revise(auditId, []);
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
    if (path === '/needs') return reply({ items: this.needs, dismissed: [] });
    if (path === '/audits' && method === 'GET') return reply({ audits: this.list() });
    if (path === `/projects/${project.id}/refs`) return reply(refs);
    if (path === `/projects/${project.id}/tree`) return reply(tree);
    if (path === `/projects/${project.id}/audits`) {
      if (method === 'GET') return reply({ audits: this.list() });
      this.created += 1;
      const id = this.created === 1 ? auditId : `audit-e2e-${this.created}`;
      const prior = body?.priorAuditId ? this.audits.get(body.priorAuditId) : undefined;
      const audit = detail({
        id, revision: body?.revision, model: body?.model, budget: body?.budget, repo: project.path,
        prior: prior ? { auditId: prior.id, revision: prior.revision, reportDigest: prior.report?.digest } : null,
      });
      this.audits.set(id, audit);
      return reply(audit, 201);
    }
    const match = /^\/audits\/([^/]+)(?:\/(.+))?$/.exec(path);
    if (match) {
      const [, id, action] = match;
      const audit = this.audits.get(id);
      if (!audit) return reply({ error: 'Unknown audit' }, 404);
      if (!action && method === 'GET') return reply(audit);
      if (!action && method === 'DELETE') {
        // The engine refuses to delete a published audit or one that is running.
        const live = audit.meter.running !== null || !!audit.preparing || ['drafting_cas', 'deriving_fas', 'verifying'].includes(audit.status);
        if (live || audit.status === 'published') return reply({ error: 'This audit is running or published, so it cannot be deleted.' }, 409);
        this.audits.delete(id);
        return route.fulfill({ status: 204 });
      }
      if (action === 'chat') {
        const turns = this.chats.get(id) ?? [];
        if (method === 'GET') return reply({ turns });
        if (audit.meter.running || audit.meter.spentDollars >= audit.budget.dollars) return reply({ error: 'Chat is refused while the audit runs' }, 409);
        const cas = this.casViews.get(id)!;
        const answer = body!.message.includes('propose')
          ? { reply: 'Map the guide to the queue claim.', links: [], proposedEdits: { baseDigest: cas.digest, edits: [{ op: 'set_coverage', path: 'docs/guide.md', status: 'mapped', claimIds: ['c1'] }] } }
          : { reply: 'Queue entries are ordered by arrival.', links: [{ digest: digest('a'), kind: 'claim', label: 'Claim c1' }, { digest: digest('e'), kind: 'finding', label: 'Finding f1' }] };
        const assistant = { role: 'assistant', text: answer.reply, links: answer.links, ...('proposedEdits' in answer ? { proposedEdits: answer.proposedEdits } : {}) };
        this.chats.set(id, [...turns, { role: 'human', text: body!.message, links: [] }, assistant]);
        return reply(answer);
      }
      if (action?.startsWith('records/') && method === 'GET') {
        const record = this.records.get(action.slice('records/'.length));
        return record ? reply(record) : reply({ error: 'Unknown record' }, 404);
      }
      if (action === 'run') {
        // One run at a time: a run that is being prepared or is running refuses another, as the server does.
        if (audit.preparing || audit.meter.running) return reply({ error: 'Another audit is already running. Wait for it to finish.' }, 409);
        audit.stoppedByUser = false;
        if (audit.status === 'held') { audit.status = audit.meter.resumeFrom ?? 'drafting_cas'; audit.holdReason = null; delete audit.holdAction; }
        if (audit.status === 'interrupted') audit.status = 'drafting_cas';
        const cas = this.casViews.get(id);
        // Checking a specification qualifies it and asks for approval, as the engine does when its check passes.
        if ((audit.status === 'awaiting_cas_approval' || audit.status === 'drafting_cas') && cas && cas.qualification.status !== 'qualified') {
          cas.qualification = { status: 'qualified', notes: '' };
          audit.status = 'awaiting_cas_approval';
        }
        if (this.holdPreparation) audit.preparing = 'Starting the runner';
        else audit.meter.running = { pid: 4242, since: '2026-12-11T12:00:01+00:00' };
        return reply({ operationId: `run-${id}` }, 202);
      }
      if (action === 'cancel') {
        Object.assign(audit, { status: 'held', holdReason: 'Cancelled by the user', holdAction: 'resume', stoppedByUser: true });
        audit.meter.resumeFrom = 'drafting_cas';
        audit.meter.running = null;
        return reply({ ...audit, cancelRequested: true });
      }
      if (action === 'budget') { audit.budget = body; return reply(audit); }
      if (action === 'replay') {
        if (!this.replay) return reply({ error: 'Replay is unavailable.' }, 409);
        const name = digest(String(this.replays.length + 1));
        this.replays.push({ digest: name, run: body!.run, replayed: this.replay.replayed, unavailable: this.replay.missing, differences: this.replay.differences, depends: [body!.run] });
        return reply({ ...this.replay, replay: name });
      }
      // The exported page and Finder's reveal of its file: both exist only for an audit with an export.
      if (action === 'report.html' || action === 'reveal') {
        if (!audit.report?.htmlPath) return reply({ error: 'This audit has no exported report.' }, 404);
        return action === 'reveal' ? route.fulfill({ status: 204 }) : route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Report</title>' });
      }
      if (action === 'cas' && method === 'GET') {
        const cas = this.casViews.get(id);
        return cas ? reply(cas) : reply({ error: 'No specification yet' }, 409);
      }
      if (action === 'cas/edits') return this.edit(id, body!, reply);
      if (action === 'decisions') {
        const head = this.headDigest(audit, body?.kind);
        if (head === undefined) return reply({ error: 'There is nothing to decide yet.' }, 409);
        if (body?.digest !== head) return reply({ error: 'This specification changed. Reload it and review it again.' }, 409);
        const token = `token-${++this.issued}`;
        this.tokens.set(token, { auditId: id, kind: body!.kind, digest: head, used: false });
        const scope = { paths: [], note: '' };
        if (body?.kind === 'review.complete') return reply({ token, expiresAt: '2026-12-11T12:05:00+00:00', summary: { digest: head, revision: audit.revision, scope, ...reportCounts(this.records.get(reportDigest)!, this.records) } });
        const cas = this.casViews.get(id)!;
        return reply({
          token, expiresAt: '2026-12-11T12:05:00+00:00',
          summary: { version: cas.version, digest: cas.digest, claims: cas.claims.length, heldItems: cas.held.filter((item: Json) => !item.resolution).length, materialHeldItems: cas.held.filter((item: Json) => !item.resolution && item.material).length, coverage: countCoverage(cas), leftOut: [], revision: audit.revision, scope },
        });
      }
    }
    if (path === '/decisions/commit') return this.commit(body!, reply);
    return reply({ error: 'Unexpected request' }, 400);
  }

  // The engine checks a token before it applies it: it must exist and be unused (400), and its digest must still be the head (409).
  private commit(body: Json, reply: (value: unknown, status?: number) => Promise<void>) {
    const token = this.tokens.get(body.token);
    if (!token || token.used) return reply({ error: 'Duke could not accept that request. Check the entries and try again.' }, 400);
    const audit = this.audits.get(token.auditId)!;
    if (this.headDigest(audit, token.kind) !== token.digest) return reply({ error: 'This specification changed. Reload it and review it again.' }, 409);
    token.used = true;
    if (token.kind === 'review.complete') {
      audit.status = 'published';
      audit.report = { digest: token.digest, state: 'published', htmlPath: '/Volumes/Reports/audit-e2e-1.html' };
      return reply(audit);
    }
    const cas = this.casViews.get(audit.id)!;
    cas.approved = true;
    audit.head.approvedCas = cas.digest;
    audit.status = 'deriving_fas';
    return reply(audit);
  }

  private headDigest(audit: Json, kind: string | undefined): string | undefined {
    if (kind === 'review.complete') return audit.report?.digest;
    return this.casViews.get(audit.id)?.digest;
  }

  // The rows GET /audits and a project's audits return: exactly the list's fields, so the fake matches the server's strict schema.
  // A published row carries its result counts.
  private list() {
    const noResults = { bugs: 0, established: 0, modelResults: 0, gaps: 0 };
    const mine = [...this.audits.values()].filter(audit => audit.repo === project.path);
    for (const audit of [...mine].sort((a, b) => Date.parse(a.created) - Date.parse(b.created))) {
      if (!this.numbers.has(audit.id)) this.numbers.set(audit.id, ++this.numbered);
    }
    return mine
      .map(audit => ({
        id: audit.id, repo: audit.repo, revision: audit.revision, status: audit.status, holdReason: audit.holdReason, holdAction: audit.holdAction,
        model: audit.model, created: audit.created, spentDollars: audit.spentDollars, stoppedByUser: audit.stoppedByUser ?? false,
        ...(audit.status === 'published' ? { counts: audit.counts ?? noResults } : {}),
        ...(audit.report?.htmlPath ? { htmlPath: audit.report.htmlPath } : {}),
        ...(audit.preparing ? { preparing: audit.preparing } : {}),
        projectId: project.id, number: this.numbers.get(audit.id),
      }));
  }

  // Applies the edits to the specification, moves it to a new version, and asks for a check, as the engine does.
  private edit(id: string, body: Json, reply: (value: unknown, status?: number) => Promise<void>) {
    const cas = this.casViews.get(id)!;
    if (body.baseDigest !== cas.digest) return reply({ error: 'This specification changed. Reload it and review it again.' }, 409);
    this.revise(id, body.edits as Json[]);
    return reply(this.casViews.get(id));
  }

  // A specification change: the edits apply, the version moves on, and the run stops in drafting until it is checked again.
  private revise(id: string, edits: Json[]) {
    const cas = this.casViews.get(id)!;
    const audit = this.audits.get(id)!;
    for (const edit of edits) {
      if (edit.op === 'update_claim') cas.claims = cas.claims.map((claim: Json) => (claim.id === edit.claim.id ? edit.claim : claim));
      if (edit.op === 'add_claim') cas.claims = [...cas.claims, edit.claim];
      if (edit.op === 'remove_claim') cas.claims = cas.claims.filter((claim: Json) => claim.id !== edit.id);
      if (edit.op === 'set_coverage') cas.coverage = { ...cas.coverage, [edit.path]: { status: edit.status, claimIds: edit.claimIds } };
      if (edit.op === 'resolve_held') cas.held = cas.held.map((item: Json) => (item.index === edit.index ? { ...item, resolution: edit.resolution } : item));
    }
    cas.version += 1;
    cas.digest = digest(String(cas.version + 1));
    cas.qualification = { status: 'unqualified', notes: '' };
    audit.head.cas = cas.digest;
    audit.status = 'drafting_cas';
    audit.holdReason = null;
    delete audit.holdAction;
    audit.meter.running = null;
    audit.events = [...audit.events, { at: '2026-12-11T12:30:00Z', kind: 'cas.edit', record: cas.digest, note: `CAS version ${cas.version}` }];
  }
}

// The counts the completing-review dialog shows, read from the report's own records.
function reportCounts(report: Json, records: Map<string, Json>) {
  const results = report.results as Json[];
  return {
    supportedBugs: results.filter(row => row.result === 'bug').length,
    establishedResults: results.filter(row => row.result === 'established').length,
    modelResultsWithGaps: results.filter(row => row.result === 'model_result_with_gap').length,
    gaps: (report.gaps as string[]).filter(digest => records.has(digest)).length,
    stale: results.filter(row => !row.fresh).length,
  };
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
