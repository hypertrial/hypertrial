import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EventEmitter } from 'node:events';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService, ServiceError } from '../../packages/server/src/service';
import { MentatError, MentatNotSent, type MentatBridge } from '../../packages/server/src/bridge';

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });
const sha = (char: string) => char.repeat(64), rev = 'c4b1a149c943824d55f42f6edd3ccabbb7e8e9a0';
const workspaceId = '5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70', auditId = '9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b';
const imageId = `sha256:${sha('c')}`;
const manifest = { version: 1, notes_path: 'openspec/specs/exchange/spec.md', components: [{ id: 'engine', paths: ['src/engine.rs'] }], obligations: [] };
const workspaceRecord = { version: 1, workspaceId, sourceRepo: '/project', sourceHead: rev, copy: `/copies/${workspaceId}`, branch: 'mentat-coverage', template: 'rust', createdAt: '2026-12-07T09:00:00+00:00', configCommit: rev, pinCommit: rev, imageId, dockerfileSha256: sha('5') };
const campaignId = sha('8');
const snapshot = (params: any = {}) => ({ auditId, workspaceId, status: 'queued', createdAt: '2026-12-07T09:30:00+00:00', seconds: params.seconds ?? 1800, backend: params.backend ?? 'codex', costCap: params.costCap ?? null, phase: 'waiting_for_runner', jobs: [], usage: null, approval: { requestId: 'scope-approval-1', entryDigest: sha('6'), subjectDigest: sha('7') }, campaignId, run: params.againOf ? 2 : 1, againOf: params.againOf ?? null });
const scopeSubject = (workspace: string) => ({ workspaceId: workspace, copy: `/copies/${workspace}`, revision: rev, scopeDigest: sha('1'), fasDigest: sha('2'), workspaceDigest: sha('3'), imageId });
const ruleSubject = (params: any) => ({ auditId: params.auditId, obligationId: params.obligationId, compositionDigest: sha('4') });
const answerSubject = (params: any) => ({ auditId: params.auditId, questionId: params.questionId, reportDigest: sha('5') });
const scopeInput = (workspace = workspaceId) => ({ kind: 'scope.approval', workspaceId: workspace });
const ruleInput = (obligationId = 'XCHG-002') => ({ kind: 'rule.decision', auditId, obligationId, action: 'suggest', reason: 'Add a case where a cancel races a fill.' });
const questionId = 'Q-0123456789';
const answerInput = (question = questionId) => ({ kind: 'intent.answers', auditId, questionId: question, reason: 'Orders settle at the maker price.' });

// A stand-in bridge that keeps a journal, so a lost commit reply can still have written its entry.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; journal: any[] = []; prepared = new Map<string, any>(); tokens = new Map<string, { requestId: string; used: boolean }>();
  lost = false; notSent = false; failQueue = false; artifacts: any[] = [{ path: '.mentat/fas.json', content: '{}' }]; notFound?: string; receipt: any;
  async call(method: string, params: any = {}) {
    this.calls.push({ method, params });
    if (method === 'project.inspect') return { status: 'approved', digest: sha('d'), claims: [] };
    if (method === this.notFound) throw new MentatError(`${method} target was not found`, 'not_found');
    if (method === 'decision.prepare') {
      if (params.kind === 'intent.answers' && params.questionId !== questionId) throw new MentatError('Question is not in this run\'s report.', 'invalid_request');
      const subject = params.kind === 'scope.approval' ? scopeSubject(params.workspaceId) : params.kind === 'intent.answers' ? answerSubject(params) : ruleSubject(params);
      const choice = params.kind === 'scope.approval' ? 'approve' : params.kind === 'intent.answers' ? 'answer' : params.action;
      this.prepared.set(params.requestId, { kind: params.kind, subject, subjectDigest: sha('f'), choice, ...(params.kind === 'rule.decision' || params.kind === 'intent.answers' ? { reason: params.reason ?? '' } : {}) });
      const token = `token-${params.requestId}-0123`; this.tokens.set(token, { requestId: params.requestId, used: false });
      return { token, kind: params.kind, subject, subjectDigest: sha('f'), choice, detail: 'Review this exact subject.', expiresAt: '2099-01-01T00:00:00Z', ...(params.kind === 'scope.approval' ? { artifacts: this.artifacts } : {}) };
    }
    if (method === 'decision.commit') {
      if (this.notSent) throw new MentatNotSent('Mentat bridge is disconnected.');
      const prior = this.journal.find(item => item.requestId === params.requestId);
      if (prior) return { entry: prior };
      const issued = this.tokens.get(params.token);
      if (!issued || issued.used || issued.requestId !== params.requestId) throw new MentatError('Decision token was already used or expired', 'stale');
      issued.used = true;
      const entry = { seq: this.journal.length + 1, prev: sha('0'), digest: sha('1'), at: '2026-12-07T09:20:00+00:00', ...this.prepared.get(params.requestId), requestId: params.requestId, actor: 'duke_local_operator' };
      this.journal.push(entry);
      if (this.lost) throw new Error('reply lost');
      return { entry };
    }
    if (method === 'decision.get') {
      const entry = this.journal.find(item => item.requestId === params.requestId);
      if (!entry) throw new MentatError('Decision request not found', 'not_found');
      return { entry };
    }
    if (method === 'workspace.create') return { operationId: params.operationId };
    if (method === 'workspace.list') return { workspaces: [workspaceRecord], creating: [] };
    if (method === 'operation.get') return this.receipt;
    if (method === 'scope.get') return { status: 'empty', approval: { status: 'needs-approval' }, dryRun: { status: 'none' }, changes: { draft: null, approved: null }, running: {} };
    if (method === 'scope.save') return { status: 'saved', scopeDigest: sha('1'), revision: rev, committed: true, fas: { records: 6, areas: 6 }, subjectDigest: sha('2') };
    if (method === 'queue.list') { if (this.failQueue) throw new MentatNotSent('Mentat bridge is disconnected.'); return { entries: [] }; }
    if (method === 'audit.log') return { text: '', next: 0, size: 0, done: false };
    if (method === 'settings.setApiKey') return { set: true, last4: params.key.slice(-4) };
    if (method === 'settings.clearApiKey') return { set: false, last4: null };
    if (method === 'audit.start') return snapshot(params);
    if (method === 'campaign.get') return { campaignId: params.campaignId, workspaceId, cap: 3, runs: [], stop: null, again: { allowed: false, from: null } };
    if (method === 'audit.get' || method === 'audit.cancel') return snapshot();
    if (method === 'audit.list') { const { phase: _p, jobs: _j, usage: _u, ...summary } = snapshot(); return { audits: [summary] }; }
    if (method === 'audit.result') return { auditId, compositionDigest: sha('4'), scopeDigest: sha('1'), sourceRevision: rev, checkpoint: rev, exitCode: 0, rules: [{ obligationId: 'XCHG-002', requirementId: '82abed55-c424-4fd7-a0d2-3962cdb773df', statement: 'Each order balances.', source: 'docs/contract.md', components: ['engine'], status: 'violation', gaps: [], checks: [], decision: { status: 'none' } }], campaignId, run: 1, reportDigest: sha('5'), questions: [{ questionId, question: 'Does a partial fill settle at the maker price?', source: 'uncertain_requirement', requirementId: '82abed55-c424-4fd7-a0d2-3962cdb773df', answer: { status: 'none' } }] };
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function repo() {
  const path = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-repo-'))); dirs.push(path);
  const git = (...args: string[]) => execFileSync('git', ['-C', path, ...args], { env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' }, encoding: 'utf8' }).trim();
  git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com'); writeFileSync(join(path, 'file'), 'committed\n'); git('add', 'file'); git('commit', '-qm', 'initial');
  return path;
}

async function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-'))); dirs.push(dir);
  const bridge = new Bridge();
  const create = () => { const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(s); return s; };
  const s = create();
  const project = await s.addProject(repo());
  bridge.calls.length = 0;
  return { s, bridge, create, project };
}

describe('S1 decisions: scope.approval and rule.decision', () => {
  it.each([['scope.approval', () => scopeInput()], ['rule.decision', () => ruleInput()]] as const)('persists an unknown %s commit, blocks replay, and reconciles after restart', async (kind, input) => {
    const { s, bridge, create } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(input() as any);
    expect(prepared).toMatchObject({ kind, requestId: expect.any(String) });
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'unknown' });
    s.close(); services.splice(services.indexOf(s), 1);
    bridge.lost = false;
    const restarted = create();
    await expect(restarted.prepareDecision(input() as any)).rejects.toThrow(/unknown outcome/);
    await expect(restarted.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/unknown/);
    const { entry } = await restarted.reconcileDecision(prepared.requestId);
    expect(entry).toMatchObject({ requestId: prepared.requestId, kind, choice: prepared.choice });
    expect(bridge.calls.filter(call => call.method === 'decision.commit')).toHaveLength(1);
    expect(restarted.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'confirmed' });
    expect((await restarted.reconcileDecision(prepared.requestId)).entry).toEqual(entry);
  });

  it('commits both kinds without refreshing project or task evidence', async () => {
    const { s, bridge } = await setup();
    const scope = await s.prepareDecision(scopeInput() as any);
    await expect(s.commitDecision(scope.requestId, scope.token)).resolves.toMatchObject({ entry: { kind: 'scope.approval', choice: 'approve' } });
    const rule = await s.prepareDecision(ruleInput() as any);
    await expect(s.commitDecision(rule.requestId, rule.token)).resolves.toMatchObject({ entry: { kind: 'rule.decision', choice: 'suggest', reason: 'Add a case where a cancel races a fill.' } });
    expect(bridge.calls.map(call => call.method).filter(method => !['decision.prepare', 'decision.commit'].includes(method))).toEqual([]);
  });

  it('blocks a new prepare for the same target while an earlier outcome is unknown', async () => {
    const { s, bridge } = await setup();
    const scope = await s.prepareDecision(scopeInput() as any);
    bridge.lost = true;
    await expect(s.commitDecision(scope.requestId, scope.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    await expect(s.prepareDecision(scopeInput() as any)).rejects.toThrow(/unknown outcome/);
    await expect(s.prepareDecision(scopeInput('0a0b0c0d-0000-4000-8000-000000000001') as any)).resolves.toMatchObject({ kind: 'scope.approval' });

    const rule = await s.prepareDecision(ruleInput() as any);
    bridge.lost = true;
    await expect(s.commitDecision(rule.requestId, rule.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    await expect(s.prepareDecision(ruleInput() as any)).rejects.toThrow(/unknown outcome/);
    await expect(s.prepareDecision(ruleInput('XCHG-003') as any)).resolves.toMatchObject({ kind: 'rule.decision' });
  });

  it('names an unknown decision on the scope and on the audit rule until it is reconciled', async () => {
    const { s, bridge } = await setup();
    const scope = await s.prepareDecision(scopeInput() as any);
    const rule = await s.prepareDecision(ruleInput() as any);
    bridge.lost = true;
    await expect(s.commitDecision(scope.requestId, scope.token)).rejects.toThrow('reply lost');
    await expect(s.commitDecision(rule.requestId, rule.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    expect(await s.getWorkspaceScope(workspaceId)).toMatchObject({ unknownDecision: { requestId: scope.requestId } });
    expect((await s.getAuditResult(auditId)).rules[0]).toMatchObject({ unknownDecision: { requestId: rule.requestId } });
    await s.reconcileDecision(scope.requestId); await s.reconcileDecision(rule.requestId);
    expect(await s.getWorkspaceScope(workspaceId)).not.toHaveProperty('unknownDecision');
    expect((await s.getAuditResult(auditId)).rules[0]).not.toHaveProperty('unknownDecision');
  });

  it('refuses a scope approval whose artifacts are missing or truncated', async () => {
    const { s, bridge } = await setup();
    bridge.artifacts = [];
    await expect(s.prepareDecision(scopeInput() as any)).rejects.toThrow(/complete committed verification inputs before scope approval/);
    bridge.artifacts = [{ path: '.mentat/fas.json', content: '{', truncated: true }];
    await expect(s.prepareDecision(scopeInput() as any)).rejects.toThrow(/complete committed verification inputs/);
    expect(s.all('decision')).toEqual([]);
  });

  it('forwards the exact decision.prepare params for each kind', async () => {
    const { s, bridge } = await setup();
    await s.prepareDecision(scopeInput() as any);
    await s.prepareDecision(ruleInput() as any);
    const prepares = bridge.calls.filter(call => call.method === 'decision.prepare').map(call => call.params);
    expect(prepares).toEqual([
      { kind: 'scope.approval', workspaceId, requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) },
      { kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action: 'suggest', reason: 'Add a case where a cancel races a fill.', requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) },
    ]);
  });

  it('propagates a not_found from prepare so it can map to 404', async () => {
    const { s, bridge } = await setup();
    bridge.notFound = 'decision.prepare';
    await expect(s.prepareDecision(ruleInput() as any)).rejects.toMatchObject({ code: 'not_found' });
    await expect(s.prepareDecision(ruleInput() as any)).rejects.not.toBeInstanceOf(ServiceError);
  });
});

describe('S1 bridge methods', () => {
  it('forwards exact params for workspace, scope and audit calls', async () => {
    const { s, bridge, project } = await setup();
    await s.createWorkspace(project.id, 'rust');
    await s.listWorkspaces(project.id);
    await s.saveScope(workspaceId, { summary: 'Exchange order book', plan: [['sh', 'scripts/run-suite.sh']], manifest: manifest as any, requirements: [] });
    await s.startAudit({ auditId, workspaceId, backend: 'codex', seconds: 600 });
    await s.startAudit({ auditId, workspaceId, backend: 'responses', costCap: 2 });
    await s.startAudit({ auditId, workspaceId, backend: 'claude', costCap: 2 });
    await s.getAudit(auditId); await s.cancelAudit(auditId); await s.getAuditResult(auditId); await s.listAudits(workspaceId);
    await s.auditLog(auditId, 1210); await s.auditLog(auditId); await s.listQueue();
    const params = (method: string) => bridge.calls.filter(call => call.method === method).map(call => call.params);
    expect(params('workspace.create')).toEqual([{ operationId: expect.stringMatching(/^[0-9a-f-]{36}$/), repo: project.path, template: 'rust' }]);
    expect(params('workspace.list')).toEqual([{ repo: project.path }]);
    expect(params('scope.save')).toEqual([{ workspaceId, summary: 'Exchange order book', plan: [['sh', 'scripts/run-suite.sh']], manifest, requirements: [] }]);
    expect(params('audit.start')).toEqual([{ auditId, workspaceId, backend: 'codex', seconds: 600 }, { auditId, workspaceId, backend: 'responses', costCap: 2 }, { auditId, workspaceId, backend: 'claude', costCap: 2 }]);
    expect(Object.keys(params('audit.start')[0])).toEqual(['auditId', 'workspaceId', 'backend', 'seconds']);
    expect(params('audit.get')).toEqual([{ auditId }]);
    expect(params('audit.cancel')).toEqual([{ auditId }]);
    expect(params('audit.result')).toEqual([{ auditId }]);
    expect(params('audit.list')).toEqual([{ workspaceId }]);
    expect(params('audit.log')).toEqual([{ auditId, after: 1210 }, { auditId }]);
    expect(params('queue.list')).toEqual([{}]);
  });

  it('answers the workspace listing with the newest record and no creation in progress', async () => {
    const { s, project } = await setup();
    await expect(s.listWorkspaces(project.id)).resolves.toEqual({ workspace: workspaceRecord, creating: null });
  });

  it('allows workspace.create in operation() and rejects other kinds as not found', async () => {
    const { s, bridge } = await setup();
    const operationId = '2d6b1c3e-4f5a-4b7c-8d9e-0f1a2b3c4d5e';
    bridge.receipt = { operationId, kind: 'workspace.create', status: 'running' };
    await expect(s.operation(operationId)).resolves.toMatchObject({ kind: 'workspace.create', status: 'running' });
    bridge.receipt = { operationId, kind: 'verification.start', status: 'running' };
    await expect(s.operation(operationId)).rejects.toMatchObject({ status: 404 });
  });

  it('reports a workspace.create receipt that fails its result schema as incomplete', async () => {
    const { s, bridge } = await setup();
    const operationId = '2d6b1c3e-4f5a-4b7c-8d9e-0f1a2b3c4d5e';
    bridge.receipt = { operationId, kind: 'workspace.create', status: 'completed', result: { workspaceId } };
    await expect(s.operation(operationId)).resolves.toMatchObject({ status: 'incomplete', kind: 'workspace.create' });
  });

  it('propagates not_found from audit reads so it can map to 404', async () => {
    const { s, bridge } = await setup();
    bridge.notFound = 'audit.get';
    await expect(s.getAudit(auditId)).rejects.toMatchObject({ code: 'not_found' });
    await expect(s.getAudit(auditId)).rejects.toBeInstanceOf(MentatError);
  });
});

describe('H2 run hardening', () => {
  const service = (bridge: Bridge) => { const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-'))); dirs.push(dir); const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(s); return s; };
  const queueCalls = (bridge: Bridge) => bridge.calls.filter(call => call.method === 'queue.list').length;

  it('reads the queue at construction, then again after a disconnect with backoff capped at 30 s', async () => {
    vi.useFakeTimers();
    try {
      const bridge = new Bridge(); bridge.failQueue = true;
      service(bridge);
      await vi.advanceTimersByTimeAsync(0);
      expect(queueCalls(bridge)).toBe(1);
      await vi.advanceTimersByTimeAsync(1999); expect(queueCalls(bridge)).toBe(1);
      await vi.advanceTimersByTimeAsync(1); expect(queueCalls(bridge)).toBe(2);
      await vi.advanceTimersByTimeAsync(4000); expect(queueCalls(bridge)).toBe(3);
      for (let i = 0; i < 6; i++) await vi.advanceTimersByTimeAsync(30000);
      const before = queueCalls(bridge);
      bridge.failQueue = false;
      await vi.advanceTimersByTimeAsync(30000);
      expect(queueCalls(bridge)).toBe(before + 1);
      bridge.emit('disconnected', 'Mentat bridge disconnected.');
      await vi.advanceTimersByTimeAsync(999); expect(queueCalls(bridge)).toBe(before + 1);
      await vi.advanceTimersByTimeAsync(1); expect(queueCalls(bridge)).toBe(before + 2);
    } finally { vi.useRealTimers(); }
  });

  it('sends audit and queue notifications to run subscribers and drops malformed ones', async () => {
    const bridge = new Bridge(); const s = service(bridge);
    const seen: [string, unknown][] = [];
    const stop = s.subscribeRun((name, params) => seen.push([name, params]));
    const update = { auditId, workspaceId, status: 'running', progressBytes: 12, logBytes: 34 };
    bridge.emit('audit.updated', update);
    bridge.emit('audit.updated', { auditId, status: 'running' });
    bridge.emit('queue.updated', { entries: [] });
    bridge.emit('queue.updated', { entries: [{ position: 1, kind: 'audit', running: true, local: true }] });
    stop();
    bridge.emit('queue.updated', { entries: [] });
    expect(seen).toEqual([['audit', update], ['queue', { entries: [] }]]);
  });

  it('forwards the API key to Mentat and keeps it out of Duke storage', async () => {
    const bridge = new Bridge(); const s = service(bridge);
    const key = 'sk-fixture-not-a-real-key-0001';
    await expect(s.setApiKey(key)).resolves.toEqual({ set: true, last4: '0001' });
    await expect(s.clearApiKey()).resolves.toEqual({ set: false, last4: null });
    expect(bridge.calls.filter(call => call.method === 'settings.setApiKey')).toEqual([{ method: 'settings.setApiKey', params: { key } }]);
    expect(JSON.stringify(s.db.prepare('SELECT value FROM records').all())).not.toContain(key.slice(3));
  });
});

describe('H3 results: intent answers, Run Again and campaigns', () => {
  it('answers a question through the durable path and reconciles a lost commit reply', async () => {
    const { s, bridge } = await setup(); bridge.lost = true;
    const prepared = await s.prepareDecision(answerInput() as any);
    expect(prepared).toMatchObject({ kind: 'intent.answers', choice: 'answer', reason: 'Orders settle at the maker price.', requestId: expect.any(String) });
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow('reply lost');
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'unknown' });
    await expect(s.prepareDecision(answerInput() as any)).rejects.toThrow(/unknown outcome/);
    bridge.lost = false;
    const { entry } = await s.reconcileDecision(prepared.requestId);
    expect(entry).toMatchObject({ kind: 'intent.answers', choice: 'answer', reason: 'Orders settle at the maker price.', requestId: prepared.requestId });
    expect(bridge.calls.filter(call => call.method === 'decision.commit')).toHaveLength(1);
    expect(bridge.calls.map(call => call.method).filter(method => method === 'audit.get' || method === 'audit.result')).toEqual([]);
  });

  it('forwards the exact intent.answers prepare params and refuses an unknown question as a 409', async () => {
    const { s, bridge } = await setup();
    await s.prepareDecision(answerInput() as any);
    expect(bridge.calls.filter(call => call.method === 'decision.prepare').map(call => call.params)).toEqual([
      { kind: 'intent.answers', auditId, questionId, reason: 'Orders settle at the maker price.', requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) },
    ]);
    await expect(s.prepareDecision(answerInput('Q-ffffffffff') as any)).rejects.toMatchObject({ status: 409, message: "Question is not in this run's report." });
  });

  it('carries the questions of an audit result with the answer state and an unknown answer', async () => {
    const { s, bridge } = await setup();
    const result = await s.getAuditResult(auditId);
    expect(result).toMatchObject({ campaignId: sha('8'), run: 1, reportDigest: sha('5'), questions: [{ questionId, source: 'uncertain_requirement', answer: { status: 'none' } }] });
    expect(result.questions[0]).not.toHaveProperty('unknownDecision');
    const answer = await s.prepareDecision(answerInput() as any);
    bridge.lost = true;
    await expect(s.commitDecision(answer.requestId, answer.token)).rejects.toThrow('reply lost');
    bridge.lost = false;
    expect((await s.getAuditResult(auditId)).questions[0]).toMatchObject({ questionId, unknownDecision: { requestId: answer.requestId } });
    await s.reconcileDecision(answer.requestId);
    expect((await s.getAuditResult(auditId)).questions[0]).not.toHaveProperty('unknownDecision');
  });

  it('runs again in the parent run workspace with the browser-named audit and againOf', async () => {
    const { s, bridge } = await setup();
    const next = '0a1b2c3d4e5f60718293a4b5c6d7e8f9';
    const started = await s.runAgain(auditId, { auditId: next, seconds: 900 });
    expect(started).toMatchObject({ run: 2, againOf: auditId });
    expect(bridge.calls.map(call => call.method)).toEqual(['audit.get', 'audit.start']);
    expect(bridge.calls[1].params).toEqual({ auditId: next, workspaceId, againOf: auditId, seconds: 900 });
  });

  it('reads a campaign through campaign.get with its ID only', async () => {
    const { s, bridge } = await setup();
    await expect(s.getCampaign(campaignId)).resolves.toMatchObject({ campaignId, cap: 3, stop: null });
    expect(bridge.calls).toEqual([{ method: 'campaign.get', params: { campaignId } }]);
  });
});
