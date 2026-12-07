import { afterEach, describe, expect, it, vi } from 'vitest';
import { EventEmitter } from 'node:events';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CockpitService } from '../../packages/server/src/service';
import { MentatError, MentatNotSent, type MentatBridge } from '../../packages/server/src/bridge';

const dirs: string[] = [], services: CockpitService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });
const digest = 'd'.repeat(64), runId = 'c'.repeat(32), manifest = 'e'.repeat(64);
const hello = { protocol: 2, instanceId: 'instance', mentat: { version: '0.2.0', packageDigest: 'a'.repeat(64) } };
type Kind = 'contract.approval' | 'acceptance' | 'review';

// A stand-in bridge that keeps a journal, so a lost commit reply can still have written its entry.
class Bridge extends EventEmitter {
  calls: string[] = []; journal: any[] = []; prepared = new Map<string, any>(); lost = false; refuse = false; notSent = false; wrongEntry = false; hold?: Promise<void>;
  // Mentat's single-use tokens: a token is issued for one request and spent by the first commit.
  tokens = new Map<string, { requestId: string; used: boolean }>(); runner = 'docker'; failCode?: string; failPrepare?: string;
  async call(method: string, params: any = {}) {
    this.calls.push(method);
    if (method === 'initialize') return hello;
    if (method === 'project.inspect') return { status: 'approved', runner: this.runner, digest, claims: [] };
    if (method === 'decision.prepare') {
      if (this.failPrepare) throw new MentatError(this.failPrepare, 'conflict');
      const scope = { repo: params.repo, base: params.base, runner: params.runner, contract_digest: digest };
      const subject = params.kind === 'contract.approval' ? scope : { runId: params.runId, manifest, revision: params.revision, scope, approval: { ...scope, approved_at: '2026-11-26T00:00:00Z' } };
      const choice = params.kind === 'contract.approval' ? 'approve' : params.kind === 'acceptance' ? 'accept' : params.action;
      this.prepared.set(params.requestId, { kind: params.kind, subject, subjectDigest: 'f'.repeat(64), choice, ...(params.kind === 'review' ? { reason: params.reason } : {}) });
      const token = `token-${params.requestId}-0123`; this.tokens.set(token, { requestId: params.requestId, used: false });
      return { token, kind: params.kind, subject, subjectDigest: 'f'.repeat(64), choice, detail: 'Review this exact scope.', expiresAt: '2099-01-01T00:00:00Z',
        ...(params.kind === 'contract.approval' ? { artifacts: [{ path: 'contract.json', content: '{}' }] } : {}) };
    }
    if (method === 'decision.commit') {
      if (this.notSent) throw new MentatNotSent('Mentat bridge is disconnected.');
      if (this.hold) await this.hold;
      // A committed request returns its existing entry, as Mentat does; a used or unknown token is stale.
      const prior = this.journal.find(item => item.requestId === params.requestId);
      if (prior) return { entry: prior };
      if (this.failCode) throw new MentatError('Mentat failed', this.failCode);
      const issued = this.tokens.get(params.token);
      if (!issued || issued.used || issued.requestId !== params.requestId) throw new MentatError('Decision token was already used or expired', 'stale');
      issued.used = true;
      if (this.refuse) throw new MentatError('Reviewed subject changed', 'stale');
      const pending = this.prepared.get(params.requestId);
      const entry = { seq: this.journal.length + 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2026-11-26T00:00:00Z', ...pending, ...(this.wrongEntry ? { subjectDigest: 'a'.repeat(64) } : {}), requestId: params.requestId, actor: 'cockpit_local_operator' };
      this.journal.push(entry);
      if (this.lost) throw new Error('reply lost');
      return { entry };
    }
    if (method === 'decision.get') {
      const entry = this.journal.find(item => item.requestId === params.requestId);
      if (!entry) throw new MentatError('Decision request not found', 'not_found');
      return { entry };
    }
    if (method === 'runs.get') {
      const scope = { repo: this.repo, base: this.base, runner: this.runner, contract_digest: digest };
      const review = this.journal.filter(item => item.kind === 'review').at(-1);
      return { assurance: { status: 'pass', eligible: false, accepted: this.journal.some(item => item.kind === 'acceptance'), acceptance: this.journal.find(item => item.kind === 'acceptance'), freshness: 'current', claims: [], runId, revision: this.revision, base: this.base, contractDigest: digest,
        review: { status: review?.choice === 'defer' ? 'defer' : 'pending', ...(review ? { entry: review } : {}) } },
        record: { kind: 'project-verification', status: 'pass', run_id: runId, revision: this.revision, repo: scope.repo, base: this.base, runner: 'docker', contract_digest: digest, approval: { ...scope, approved_at: '2026-11-26T00:00:00Z' } } };
    }
    throw new Error(`Unexpected bridge call ${method}`);
  }
  base = ''; revision = ''; repo = '';
  close() {}
}

function repo() {
  const path = realpathSync(mkdtempSync(join(tmpdir(), 'cockpit-decision-repo-'))); dirs.push(path);
  const git = (...args: string[]) => execFileSync('git', ['-C', path, ...args], { env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' }, encoding: 'utf8' }).trim();
  git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com'); writeFileSync(join(path, 'file'), 'committed\n'); git('add', 'file'); git('commit', '-qm', 'initial');
  return path;
}

async function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'cockpit-decision-'))); dirs.push(dir);
  const bridge = new Bridge();
  const create = () => { const s = new CockpitService({ dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(s); return s; };
  const s = create();
  const project = await s.addProject(repo());
  const revision = project.baseRevision; bridge.base = revision; bridge.revision = revision; bridge.repo = project.path;
  s.put('task', 't', { id: 't', projectId: project.id, title: 'Task', goal: 'Goal', model: 'model', effort: 'high', status: 'review', createdAt: '2026-11-26T00:00:00Z', updatedAt: '2026-11-26T00:00:00Z',
    baseRevision: revision, candidateRevision: revision,
    assurance: { status: 'pass', eligible: true, accepted: false, freshness: 'current', claims: [], runId, revision, base: revision, contractDigest: digest, review: { status: 'pending' } } });
  return { s, bridge, create, project };
}
const inputFor = (kind: Kind, projectId: string): any => kind === 'contract.approval' ? { kind, projectId }
  : kind === 'acceptance' ? { kind, taskId: 't' } : { kind, taskId: 't', action: 'defer', reason: 'later' };
const entryFor = (kind: Kind) => kind === 'contract.approval' ? 'approve' : kind === 'acceptance' ? 'accept' : 'defer';

describe('decision service', () => {
  it.each(['contract.approval', 'acceptance', 'review'] as Kind[])('persists an unknown %s commit, blocks replay, and reconciles after restart', async kind => {
    const { s, bridge, create, project } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(inputFor(kind, project.id));
    expect(prepared).toMatchObject({ kind, choice: entryFor(kind), requestId: expect.any(String) });
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'unknown' });
    s.close(); services.splice(services.indexOf(s), 1);
    bridge.lost = false;
    const restarted = create();
    await expect(restarted.prepareDecision(inputFor(kind, project.id))).rejects.toThrow(/unknown outcome/);
    await expect(restarted.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/unknown/);
    const { entry } = await restarted.reconcileDecision(prepared.requestId);
    expect(entry).toMatchObject({ requestId: prepared.requestId, kind, choice: entryFor(kind) });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
    expect(restarted.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'confirmed' });
    expect((await restarted.reconcileDecision(prepared.requestId)).entry).toEqual(entry);
  });

  it('refuses a new contract approval prepare or commit while an earlier approval is unknown', async () => {
    const { s, bridge, project } = await setup();
    const first = await s.prepareDecision(inputFor('contract.approval', project.id));
    const second = await s.prepareDecision(inputFor('contract.approval', project.id));
    bridge.lost = true;
    await expect(s.commitDecision(first.requestId, first.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    await expect(s.prepareDecision(inputFor('contract.approval', project.id))).rejects.toThrow(/Check Decision/);
    await expect(s.commitDecision(second.requestId, second.token)).rejects.toThrow(/Check Decision/);
    expect(s.get<any>('decision', second.requestId)).toMatchObject({ outcome: 'prepared' });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
    await s.reconcileDecision(first.requestId);
    await expect(s.prepareDecision(inputFor('contract.approval', project.id))).resolves.toMatchObject({ kind: 'contract.approval' });
  });

  it('names an unknown approval on the project snapshot until it is reconciled', async () => {
    const { s, bridge, project } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(inputFor('contract.approval', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    expect((await s.snapshot()).projects[0].unknownDecision).toEqual({ requestId: prepared.requestId });
    bridge.lost = false;
    await s.reconcileDecision(prepared.requestId);
    expect((await s.snapshot()).projects[0].unknownDecision).toBeUndefined();
  });

  it('keeps prepared decisions across a bridge disconnect until they expire', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    bridge.emit('disconnected', 'Mentat bridge disconnected before replying.');
    await expect(s.commitDecision(prepared.requestId, prepared.token)).resolves.toMatchObject({ entry: { choice: 'defer' } });
  });

  it('expires a prepared decision and never sends it', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('acceptance', project.id));
    s.put('decision', prepared.requestId, { ...s.get<any>('decision', prepared.requestId), expiresAt: '2000-01-01T00:00:00Z' });
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/expired/);
    expect(bridge.calls).not.toContain('decision.commit');
  });

  it('returns the confirmed entry for a repeated commit without another Mentat write', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    const { entry } = await s.commitDecision(prepared.requestId, prepared.token);
    await expect(s.commitDecision(prepared.requestId, prepared.token)).resolves.toEqual({ entry });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it('sends one commit to Mentat for a double submit and refuses the second', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    const results = await Promise.allSettled([s.commitDecision(prepared.requestId, prepared.token), s.commitDecision(prepared.requestId, prepared.token)]);
    expect(results.map(result => result.status)).toEqual(['fulfilled', 'rejected']);
    expect((results[1] as PromiseRejectedResult).reason.message).toMatch(/already being committed/);
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it('lets only one of two concurrent approvals reach Mentat', async () => {
    const { s, bridge, project } = await setup();
    const first = await s.prepareDecision(inputFor('contract.approval', project.id));
    const second = await s.prepareDecision(inputFor('contract.approval', project.id));
    const results = await Promise.allSettled([s.commitDecision(first.requestId, first.token), s.commitDecision(second.requestId, second.token)]);
    expect(results.map(result => result.status)).toEqual(['fulfilled', 'rejected']);
    expect((results[1] as PromiseRejectedResult).reason.message).toMatch(/already being committed/);
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it('refuses a token that Mentat already spent, and closes the attempt as refused', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    bridge.tokens.get(prepared.token)!.used = true; // spent by another process; Cockpit never saw the write
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toMatchObject({ code: 'stale' });
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'refused' });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it.each([['invalid_request', 'refused'], ['internal', 'unknown'], ['conflict', 'refused']])('settles a %s commit failure as %s', async (code, outcome) => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    bridge.failCode = code;
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toMatchObject({ code });
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome });
  });

  it('refuses a commit whose token does not match the prepared request, without touching the outcome', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await expect(s.commitDecision(prepared.requestId, 'not-the-token-0123456789')).rejects.toThrow(/token does not match/);
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'prepared' });
    expect(JSON.stringify(s.get<any>('decision', prepared.requestId))).not.toContain(prepared.token);
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(0);
  });

  it('blocks a task decision of another kind while one task decision is unknown', async () => {
    const { s, bridge, project } = await setup();
    const review = await s.prepareDecision(inputFor('review', project.id));
    const acceptance = await s.prepareDecision(inputFor('acceptance', project.id));
    bridge.lost = true;
    await expect(s.commitDecision(review.requestId, review.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    await expect(s.commitDecision(acceptance.requestId, acceptance.token)).rejects.toThrow(/unknown outcome/);
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it('refuses an acceptance for a candidate that is already accepted', async () => {
    const { s, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('acceptance', project.id));
    await s.commitDecision(prepared.requestId, prepared.token);
    await expect(s.prepareDecision(inputFor('acceptance', project.id))).rejects.toThrow(/already accepted/);
  });

  it('turns a Mentat refusal at prepare into a 409 with its message, such as an approval that is already approved', async () => {
    const { s, bridge, project } = await setup(); bridge.failPrepare = 'Subject is already approved';
    await expect(s.prepareDecision(inputFor('contract.approval', project.id))).rejects.toMatchObject({ status: 409, message: 'Subject is already approved' });
  });

  it('sends hostConsent only for a host runner, and only with consent to the reviewed revision', async () => {
    const { s, bridge, project, } = await setup();
    const spy = vi.spyOn(bridge, 'call');
    const prepareParams = () => spy.mock.calls.filter(([method]) => method === 'decision.prepare').map(([, params]) => params as any);
    await s.prepareDecision(inputFor('acceptance', project.id));
    expect(prepareParams().at(-1)).toMatchObject({ hostConsent: false });
    await expect(s.prepareDecision({ kind: 'acceptance', taskId: 't', hostConsent: true, revision: project.baseRevision })).rejects.toThrow(/only to a host runner/);
    bridge.runner = 'host';
    await expect(s.prepareDecision({ kind: 'contract.approval', projectId: project.id })).rejects.toThrow(/consent to this exact revision/);
    await expect(s.prepareDecision({ kind: 'contract.approval', projectId: project.id, hostConsent: true, revision: 'f'.repeat(40) })).rejects.toThrow(/consent to this exact revision/);
    expect(prepareParams()).toHaveLength(1);
    await s.prepareDecision({ kind: 'contract.approval', projectId: project.id, hostConsent: true, revision: project.baseRevision });
    expect(prepareParams().at(-1)).toMatchObject({ kind: 'contract.approval', hostConsent: true });
    await expect(s.prepareDecision({ kind: 'acceptance', taskId: 't' })).rejects.toThrow(/consent to this exact revision/);
    await s.prepareDecision({ kind: 'acceptance', taskId: 't', hostConsent: true, revision: project.baseRevision });
    expect(prepareParams().at(-1)).toMatchObject({ kind: 'acceptance', hostConsent: true });
  });

  it('rejects a stale task scope before committing', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    const task = s.get<any>('task', 't'); task.candidateRevision = 'f'.repeat(40); s.put('task', 't', task);
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/changed/);
    expect(bridge.calls).not.toContain('decision.commit');
  });

  it('records a definite Mentat refusal as refused, so the task is not blocked', async () => {
    const { s, bridge, project } = await setup(); bridge.refuse = true;
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toMatchObject({ code: 'stale' });
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'refused' });
    bridge.refuse = false;
    await expect(s.prepareDecision(inputFor('review', project.id))).resolves.toMatchObject({ choice: 'defer' });
  });

  it('closes a journal entry for a different decision as refused, and shows that entry', async () => {
    const { s, bridge, project } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    bridge.journal[0] = { ...bridge.journal[0], subjectDigest: 'a'.repeat(64) };
    await expect(s.reconcileDecision(prepared.requestId)).rejects.toThrow(/journaled a different decision.*"subjectDigest":"a{64}"/);
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'refused' });
  });

  it('settles a commit that returns a different journal entry as refused, so the target is not blocked', async () => {
    const { s, bridge, project } = await setup(); bridge.wrongEntry = true;
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/journaled a different decision/);
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'refused' });
    bridge.wrongEntry = false;
    await expect(s.prepareDecision(inputFor('review', project.id))).resolves.toMatchObject({ choice: 'defer' });
  });

  it('answers a confirmed re-commit from its record, without Mentat or git, even while another approval is in flight', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('contract.approval', project.id));
    const { entry } = await s.commitDecision(prepared.requestId, prepared.token);
    (s as any).committing.set('other-request', project.id);
    const calls = bridge.calls.length;
    try { await expect(s.commitDecision(prepared.requestId, prepared.token)).resolves.toEqual({ entry }); }
    finally { (s as any).committing.delete('other-request'); }
    expect(bridge.calls.slice(calls)).toEqual([]);
  });

  it('refuses an expired approval from its record, without a Mentat or git call', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('contract.approval', project.id));
    s.put('decision', prepared.requestId, { ...s.get<any>('decision', prepared.requestId), expiresAt: '2000-01-01T00:00:00Z' });
    const calls = bridge.calls.length;
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/expired/);
    expect(bridge.calls.slice(calls)).toEqual([]);
  });

  it('returns a commit that Mentat never received to prepared, so the same token can be retried', async () => {
    const { s, bridge, project } = await setup(); bridge.notSent = true;
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('disconnected');
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'prepared' });
    bridge.notSent = false;
    await expect(s.commitDecision(prepared.requestId, prepared.token)).resolves.toMatchObject({ entry: { choice: 'defer' } });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(2);
  });

  it('refuses a second acceptance once the first is confirmed, with one Mentat commit', async () => {
    const { s, bridge, project } = await setup();
    const first = await s.prepareDecision(inputFor('acceptance', project.id));
    const second = await s.prepareDecision(inputFor('acceptance', project.id));
    await s.commitDecision(first.requestId, first.token);
    await expect(s.commitDecision(second.requestId, second.token)).rejects.toMatchObject({ status: 409 });
    expect(s.get<any>('decision', second.requestId)).toMatchObject({ outcome: 'refused' });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it('reports a commit in flight as neither unknown nor a receipt on the snapshot', async () => {
    const { s, bridge, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('contract.approval', project.id));
    let release!: () => void;
    bridge.hold = new Promise<void>(resolve => { release = resolve; });
    const commit = s.commitDecision(prepared.requestId, prepared.token);
    await vi.waitFor(() => expect(bridge.calls).toContain('decision.commit'));
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'unknown' });
    expect((await s.snapshot()).projects[0].unknownDecision).toBeUndefined();
    release();
    await expect(commit).resolves.toMatchObject({ entry: { requestId: prepared.requestId } });
    expect((await s.snapshot()).projects[0].unknownDecision).toBeUndefined();
  });

  it('refuses acceptance while the review is deferred', async () => {
    const { s, project } = await setup();
    const task = s.get<any>('task', 't'); s.put('task', 't', { ...task, assurance: { ...task.assurance, review: { status: 'defer' } } });
    await expect(s.prepareDecision(inputFor('acceptance', project.id))).rejects.toThrow(/deferred or rejected review/);
  });

  it('keeps a verification in progress when a reconciled decision refreshes its evaluation', async () => {
    const { s, bridge, project } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(inputFor('acceptance', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    const task = s.get<any>('task', 't'); s.put('task', 't', { ...task, status: 'verifying', assurance: { ...task.assurance, eligible: true } });
    await s.reconcileDecision(prepared.requestId);
    expect(s.get<any>('task', 't')).toMatchObject({ status: 'verifying', assurance: { eligible: true } });
  });

  it('evidence exposes the journaled acceptance entry and no separate acceptanceSource', async () => {
    const { s, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('acceptance', project.id));
    const { entry } = await s.commitDecision(prepared.requestId, prepared.token);
    const evidence = await s.evidence('t');
    expect(evidence.assurance).toMatchObject({ acceptance: entry });
    expect(evidence.assurance).not.toHaveProperty('acceptanceSource');
  });

  it('closes an unknown decision that the journal never recorded, without replaying it', async () => {
    const { s, bridge, project } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(inputFor('acceptance', project.id));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    bridge.journal.length = 0;
    await expect(s.reconcileDecision(prepared.requestId)).rejects.toThrow(/not recorded/);
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'refused' });
    expect(bridge.calls.filter(call => call === 'decision.commit')).toHaveLength(1);
  });

  it('does not apply assurance from a mismatched producer record', async () => {
    const { s, bridge, project } = await setup();
    const original = bridge.call.bind(bridge);
    bridge.call = async (method, params) => { const result = await original(method, params); if (method === 'runs.get') result.record.repo = '/other'; return result; };
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await s.commitDecision(prepared.requestId, prepared.token);
    expect(s.get<any>('task', 't').assurance.review.status).toBe('pending');
    expect(s.get<any>('decision', prepared.requestId).outcome).toBe('confirmed');
  });

  it('applies the reviewed evaluation after a confirmed review decision', async () => {
    const { s, project } = await setup();
    const prepared = await s.prepareDecision(inputFor('review', project.id));
    await s.commitDecision(prepared.requestId, prepared.token);
    expect(s.get<any>('task', 't').assurance.review).toMatchObject({ status: 'defer', entry: { choice: 'defer', requestId: prepared.requestId } });
  });

  it('only resumes from a deferred review', async () => {
    const { s, project } = await setup();
    await expect(s.prepareDecision({ kind: 'review', taskId: 't', action: 'resume' })).rejects.toThrow(/unavailable/);
  });
});
