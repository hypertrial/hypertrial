import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EventEmitter } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { DukeService } from '../../packages/server/src/service';
import * as gitModule from '../../packages/server/src/git';
import { readContractPresentation } from '../../packages/server/src/contractPresentation';
import { createApp } from '../../packages/server/src/index';
import type { CodexClient } from '../../packages/server/src/codex';
import type { ClaudeClient } from '../../packages/server/src/claude';
import { MentatError, type MentatBridge } from '../../packages/server/src/bridge';
import { createTaskSchema } from '../../packages/contracts/src/index.js';
import type { ContractSummary } from '@hypertrial/contracts';

const dirs: string[] = [], services: { close(): void }[] = [];
const temp = () => { const p = realpathSync(mkdtempSync(join(tmpdir(), 'duke-regression-'))); dirs.push(p); return p; };
afterEach(() => { for (const service of services.splice(0)) service.close(); for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); FakeCodex.instances = []; FakeCodex.fail = false; FakeClaude.instances = []; });
const readiness = { models: [{ id: 'codex', name: 'Codex', efforts: ['high'], defaultEffort: 'high' }], authenticated: true, sandboxSupported: true, version: 'test', detail: 'ready' };
class FakeCodex {
  static instances: FakeCodex[] = []; static fail = false;
  static async inspect() { return readiness; }
  constructor(public options: { cwd: string; onCompleted: (result: { status: 'completed' | 'failed'; error?: string }) => void }) { FakeCodex.instances.push(this); }
  async start() { if (FakeCodex.fail) throw new Error('native launch failed'); return { threadId: 'thread', turnId: 'turn' }; }
  close() {} async send() {} async interrupt() {} async respond() {}
}
const digestOf = (base: string) => base.repeat(2).slice(0, 64);
const acceptanceSubject = (params: any) => ({ runId: params.runId, manifest: '4'.repeat(64), revision: params.revision, scope: { repo: params.repo, base: params.base, contract_digest: 'd'.repeat(64) }, approval: { repo: params.repo, base: params.base, contract_digest: 'd'.repeat(64), approved_at: '2026-11-26T00:00:00Z' } });
class FakeBridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; staleRunRevision?: string; completedOperation?: string;
  async call(method: string, params: any) {
    this.calls.push({ method, params });
    if (method === 'project.inspect') return { status: 'approved', claims: [] };
    if (method === 'verification.start') return { operationId: params.operationId };
    if (method === 'operation.get') return { operationId: params.operationId, status: this.completedOperation === params.operationId ? 'completed' : 'running' };
    if (method === 'decision.prepare' && params.kind === 'acceptance' && this.staleRunRevision && this.staleRunRevision !== params.revision) throw new Error('Evidence revision does not match candidate');
    if (method === 'decision.prepare' && params.kind === 'acceptance') return { token: 'decision-token-123456', kind: 'acceptance', subject: acceptanceSubject(params), subjectDigest: 'e'.repeat(64), choice: 'accept', detail: 'review', expiresAt: '2099-01-01T00:00:00Z' };
    if (method === 'decision.commit') return { entry: { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2026-11-26T00:00:00Z', kind: 'acceptance', subject: acceptanceSubject({ repo: '/repo', base: 'a'.repeat(40), runId: 'run', revision: 'a'.repeat(40) }), subjectDigest: 'e'.repeat(64), choice: 'accept', requestId: params.requestId, actor: 'duke_local_operator' } };
    if (method === 'initialize') return { protocol: 2, instanceId: 'fake', mentat: { version: 'test', packageDigest: 'a'.repeat(64), codex: '0.174.0' } };
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}
function repo() {
  const path = temp(); const git = (...args: string[]) => execFileSync('git', ['-C', path, ...args], { env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' }, encoding: 'utf8' }).trim();
  git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com'); writeFileSync(join(path, 'file'), 'committed\n'); git('add', 'file'); git('commit', '-qm', 'initial'); return { path, git };
}
const claudeReadiness = { models: [{ id: 'claude-haiku-5-5', name: 'Claude Haiku 5.5', efforts: ['xhigh'], defaultEffort: 'xhigh' }], authenticated: true, sandboxSupported: true, version: 'claude-agent-sdk test', detail: 'ready' };
class FakeClaude {
  static instances: FakeClaude[] = [];
  static async inspect() { return claudeReadiness; }
  constructor(public options: any) { FakeClaude.instances.push(this); }
  async start() { return { threadId: 'claude-thread' }; }
  close() {} async send() {} async interrupt() {} async respond() {}
}
// A probe that never settles: Claude must read as checking, not block the snapshot.
class StalledClaude extends FakeClaude {
  static inspect(): Promise<typeof claudeReadiness> { return new Promise(() => undefined); }
}
function service() { const bridge = new FakeBridge(); const s = new DukeService({ dataDir: temp(), mentatBin: '/missing', codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient, bridge: bridge as unknown as MentatBridge }); services.push(s); return { s, bridge }; }

describe('service regression contracts', () => {
  it('adds presentation from the pinned contract to the snapshot without changing authoritative claims or scope', async () => {
    const r = repo();
    const path = join(r.path, '.mentat', 'contract.json');
    mkdirSync(join(r.path, '.mentat'));
    const claim = { id: 'check', statement: 'The committed outcome holds.', assumptions: ['Input is valid.'] };
    const mismatched = { id: 'different', statement: 'The recorded statement differs.', assumptions: [] };
    const authority: ContractSummary = { status: 'needs-approval', digest: 'mentat-digest', claims: [claim, mismatched] };
    const committed = {
      claims: [{ ...claim, title: 'Committed title' }, { ...mismatched, statement: 'Other wording.', title: 'Mismatched title' }],
      behavior: [{ id: 'observed', claim: claim.id }],
      formal: [{ id: 'model', claim: claim.id, engine: 'z3' }, { id: 'orphan', claim: 'other', engine: 'lean' }],
    };
    writeFileSync(path, JSON.stringify(committed));
    const mappingPath = join(r.path, '.mentat', 'project-contract-links.json');
    writeFileSync(mappingPath, JSON.stringify({ schema_version: 1, path: '.mentat/contract.json', claims: [{ ...claim, requirement_ids: [], expected_outcome: 'Authored outcome.' }, { ...mismatched, assumptions: ['stale'], expected_outcome: 'Stale outcome.', requirement_ids: [] }] }));
    r.git('add', '.mentat');
    r.git('commit', '-qm', 'committed contract');
    const { s, bridge } = service();
    const call = bridge.call.bind(bridge);
    bridge.call = (method, params) => method === 'project.inspect' ? Promise.resolve(authority) : call(method, params);
    const project = await s.addProject(r.path);
    writeFileSync(path, JSON.stringify({ ...committed, claims: [{ ...claim, title: 'Uncommitted edit' }] }));
    writeFileSync(mappingPath, 'uncommitted');

    const localRead = vi.spyOn(gitModule, 'readLocalGitBlob').mockRejectedValueOnce(new Error('The local object was temporarily unavailable'));
    try {
      expect((await s.snapshot()).projects[0].contract).toEqual(authority);
    } finally {
      localRead.mockRestore();
    }

    const [displayed] = (await s.snapshot()).projects;
    expect(displayed.baseRevision).toBe(project.baseRevision);
    expect(displayed.contract).toEqual({
      ...authority,
      claims: [{ ...claim, title: 'Committed title', expectedOutcome: 'Authored outcome.', plannedChecks: ['behavior', 'z3'], plannedSignals: [{id:'observed',kind:'behavior'}, {id:'model',kind:'z3'}] }, mismatched],
    });
    expect(s.get<typeof project>('project', project.id)?.contract).toEqual(authority);
  });

  it('ignores stale and malformed outcome metadata without losing planned checks', async () => {
    const r = repo(); mkdirSync(join(r.path, '.mentat'));
    const claim = { id: 'c', statement: 'Exact statement.', assumptions: ['First', 'Second'] };
    writeFileSync(join(r.path, '.mentat/contract.json'), JSON.stringify({ claims: [claim], behavior: [{ id: 'check', claim: 'c' }] }));
    const mapping = join(r.path, '.mentat/project-contract-links.json');
    for (const item of [
      { ...claim, assumptions: ['Second', 'First'], expected_outcome: 'Stale' },
      { ...claim, expected_outcome: 'Invalid\ntext' },
      { ...claim, expected_outcome: 'x'.repeat(161) },
      { ...claim, expected_outcome: 'Invalid mapping', requirement_ids: 'bad' },
      [{ ...claim, requirement_ids: [], expected_outcome: 'First' }, { ...claim, requirement_ids: [], expected_outcome: 'Second' }],
    ]) {
      writeFileSync(mapping, JSON.stringify({ schema_version: 1, path: '.mentat/contract.json', claims: Array.isArray(item) ? item : [{ requirement_ids: [], ...item }] }));
      r.git('add', '.mentat'); r.git('commit', '-qm', 'metadata');
      const presentation = await readContractPresentation(r.path, r.git('rev-parse', 'HEAD'));
      expect(presentation?.get('c')).toMatchObject({ statement: claim.statement, plannedSignals: [{ id: 'check', kind: 'behavior' }] });
      expect(presentation?.get('c')?.expectedOutcome).toBeUndefined();
    }
  });

  it('loads a newer committed contract automatically and keeps old tasks and decisions scoped', async () => {
    const r = repo();
    const contractPath = join(r.path, '.mentat', 'contract.json');
    mkdirSync(join(r.path, '.mentat'));
    const claim = { id: 'claim', statement: 'The registered behavior holds.', assumptions: [] };
    function commitContract(title: string) {
      writeFileSync(contractPath, JSON.stringify({ claims: [{ ...claim, title }] }));
      writeFileSync(join(r.path, '.mentat/project-contract-links.json'), JSON.stringify({ schema_version: 1, path: '.mentat/contract.json', claims: [{ ...claim, requirement_ids: [], expected_outcome: `Outcome for ${title}` }] }));
      r.git('add', '.mentat');
      r.git('commit', '-qm', title);
      return r.git('rev-parse', 'HEAD');
    }
    const originalBase = commitContract('Original Claim');
    r.git('tag', r.git('branch', '--show-current'));
    const { s, bridge } = service();
    const call = bridge.call.bind(bridge);
    bridge.call = async (method, params) => {
      if (method === 'project.inspect') return {
        status: params.base === originalBase ? 'approved' : 'needs-approval',
        digest: digestOf(params.base), claims: [claim],
      };
      if (method === 'decision.prepare') return {
        token: 'scope-token-for-test', kind: 'contract.approval',
        subject: { repo: params.repo, base: params.base, contract_digest: digestOf(params.base) },
        subjectDigest: '5'.repeat(64), choice: 'approve', detail: 'Approve', expiresAt: '2099-01-01T00:00:00Z', artifacts: [{ path: 'contract.json', content: '{}' }],
      };
      return call(method, params);
    };
    const project = await s.addProject(r.path);
    const task = await s.baseline(project.id);
    const pending = await s.prepareDecision({ kind: 'contract.approval', projectId: project.id });
    expect(pending.presentation).toMatchObject([{ ...claim, expectedOutcome: 'Outcome for Original Claim' }]);
    expect(pending.artifacts).toEqual([{ path: 'contract.json', content: '{}' }]);

    const newBase = commitContract('Updated Claim');
    writeFileSync(contractPath, JSON.stringify({ claims: [{ ...claim, title: 'Uncommitted Claim' }] }));
    await s.snapshot();
    await vi.waitFor(() => expect(s.get<any>('project', project.id)?.baseRevision).toBe(newBase));
    const [displayed] = (await s.snapshot()).projects;
    expect(displayed).toMatchObject({
      id: project.id, baseRevision: newBase,
      contract: { status: 'needs-approval', digest: digestOf(newBase), claims: [{ title: 'Updated Claim' }] },
    });
    expect(s.get('task', task.id)).toMatchObject({ baseRevision: originalBase });
    await expect(s.commitDecision(pending.requestId, pending.token)).rejects.toThrow(/scope changed/);

    const oldTask = { ...task, status: 'review' };
    s.put('task', task.id, oldTask);
    const previousStarts = bridge.calls.filter(({method}) => method === 'verification.start').length;
    await s.verify(task.id);
    const starts = bridge.calls.filter(({method}) => method === 'verification.start');
    expect(starts).toHaveLength(previousStarts + 1);
    expect(starts.at(-1)?.params.base).toBe(originalBase);
    expect(s.get('project', project.id)).toMatchObject({ baseRevision: newBase, contract: { digest: digestOf(newBase) } });
    const newTask = await s.createTask({backend:'codex', projectId: project.id, title: 'New task', goal: 'Check updated scope' });
    expect(newTask.baseRevision).toBe(newBase);
    await vi.waitFor(() => expect(s.get('task', newTask.id)).toMatchObject({ status: 'running' }));
    r.git('reset', '--hard', originalBase);
    commitContract('Rewritten Branch');
    expect((await s.prepareDecision({ kind: 'contract.approval', projectId: project.id })).subject).toMatchObject({ base: newBase });
  });

  it('captures a committed candidate in a separate worktree, preserves dirty source, and automatically requests verification', async () => {
    const r = repo(); writeFileSync(join(r.path, 'file'), 'local dirty\n'); writeFileSync(join(r.path, 'untracked'), 'keep\n'); const before = r.git('status', '--porcelain'); const originalHead = r.git('rev-parse', 'HEAD');
    const { s, bridge } = service(); const p = await s.addProject(r.path); const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Repair', goal: 'Fix' });
    await vi.waitFor(() => expect(s.get<any>('task', t.id)?.status).toBe('running'));
    const client = FakeCodex.instances[0]; writeFileSync(join(client.options.cwd, 'file'), 'candidate\n'); client.options.onCompleted({ status: 'completed' });
    await vi.waitFor(() => expect(bridge.calls.some(c => c.method === 'verification.start')).toBe(true), { timeout: 10000 });
    const current = s.get<any>('task', t.id); expect(current.candidateRevision).toMatch(/^[a-f0-9]{40,64}$/); expect(current.candidateRevision).not.toBe(originalHead);
    expect(r.git('rev-parse', `refs/duke/tasks/${t.id}/${current.candidateRevision}`)).toBe(current.candidateRevision);
    expect(r.git('show', `${current.candidateRevision}:file`)).toBe('candidate'); expect(r.git('rev-parse', 'HEAD')).toBe(originalHead); expect(r.git('status', '--porcelain')).toBe(before); expect(readFileSync(join(r.path, 'file'), 'utf8')).toBe('local dirty\n'); expect(readFileSync(join(r.path, 'untracked'), 'utf8')).toBe('keep\n');
    const call = bridge.calls.find(c => c.method === 'verification.start')!; expect(call.params.revision).toBe(current.candidateRevision); expect(call.params.base).toBe(originalHead);
  });
  it('captures and verifies committed first and follow-up turns without touching the source checkout', async () => {
    const r = repo(); writeFileSync(join(r.path, 'file'), 'source dirty\n'); writeFileSync(join(r.path, 'untracked'), 'preserve\n');
    const base = r.git('rev-parse', 'HEAD'), status = r.git('status', '--porcelain');
    const { s, bridge } = service(), p = await s.addProject(r.path);
    const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Committed work', goal: 'Implement' });
    await vi.waitFor(() => expect(s.get<any>('task', t.id).status).toBe('running'));
    const first = FakeCodex.instances[0], workspace = first.options.cwd;
    const commit = (contents: string) => { writeFileSync(join(workspace, 'file'), contents); r.git('-C', workspace, 'add', 'file'); r.git('-C', workspace, 'commit', '-qm', 'Codex commit'); return r.git('-C', workspace, 'rev-parse', 'HEAD'); };
    const firstHead = commit('first committed\n'); first.options.onCompleted({ status: 'completed' });
    await vi.waitFor(() => expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(1), { timeout: 10000 });
    const firstCandidate = s.get<any>('task', t.id).candidateRevision;
    expect(firstCandidate).not.toBe(firstHead); expect(r.git('rev-parse', `${firstCandidate}^`)).toBe(firstHead);
    expect(r.git('rev-parse', `refs/duke/tasks/${t.id}/${firstCandidate}`)).toBe(firstCandidate);
    expect(bridge.calls.filter(c => c.method === 'verification.start')[0].params).toMatchObject({ base, revision: firstCandidate });
    s.put('task', t.id, { ...s.get<any>('task', t.id), status: 'review' });
    await s.message(t.id, 'Follow up');
    await vi.waitFor(() => expect(FakeCodex.instances).toHaveLength(2));
    await vi.waitFor(() => expect(s.get<any>('task', t.id).status).toBe('running'));
    const secondHead = commit('follow-up committed\n'); FakeCodex.instances[1].options.onCompleted({ status: 'completed' });
    await vi.waitFor(() => expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(2), { timeout: 10000 });
    const candidate = s.get<any>('task', t.id).candidateRevision;
    expect(candidate).not.toBe(secondHead); expect(r.git('rev-parse', `${candidate}^`)).toBe(secondHead);
    expect(r.git('merge-base', '--is-ancestor', firstCandidate, candidate)).toBe('');
    expect(r.git('show', `${candidate}:file`)).toBe('follow-up committed');
    expect(bridge.calls.filter(c => c.method === 'verification.start')[1].params).toMatchObject({ base, revision: candidate });
    expect(r.git('rev-parse', 'HEAD')).toBe(base); expect(r.git('status', '--porcelain')).toBe(status);
    expect(readFileSync(join(r.path, 'file'), 'utf8')).toBe('source dirty\n'); expect(readFileSync(join(r.path, 'untracked'), 'utf8')).toBe('preserve\n');
  });
  it('validates worktree attributes independently of unstaged source checkout edits', async () => {
    const r = repo(), { s } = service(), id = 'independent-attributes';
    const attributes = join(r.path, '.gitattributes');
    writeFileSync(attributes, 'file text\n'); r.git('add', '.gitattributes'); r.git('commit', '-qm', 'Track attributes');
    const base = r.git('rev-parse', 'HEAD');
    const workspace = (await gitModule.createWorktree(r.path, base, s.dataDir, id)).path;
    rmSync(attributes);
    writeFileSync(join(workspace, 'file'), 'candidate\n');
    const checkpoint = (await gitModule.captureCandidate(r.path, workspace, id, base, base))!;
    expect(r.git('show', `${checkpoint}:file`)).toBe('candidate');
    expect(await gitModule.recoverCheckpoint(r.path, base, s.dataDir, id, undefined, { head: base })).toBe(checkpoint);
    expect(r.git('status', '--porcelain')).toBe('D .gitattributes');
  });
  it('does not manufacture a no-op checkpoint and rejects rewritten task history', async () => {
    const r = repo(), { s } = service(), base = r.git('rev-parse', 'HEAD'), id = 'capture-boundary';
    const workspace = (await gitModule.createWorktree(r.path, base, s.dataDir, id)).path;
    expect(await gitModule.captureCandidate(r.path, workspace, id, base, base)).toBeUndefined();
    writeFileSync(join(workspace, 'file'), 'candidate\n');
    const checkpoint = (await gitModule.captureCandidate(r.path, workspace, id, base, base))!;
    r.git('-C', workspace, 'reset', '--hard', base);
    writeFileSync(join(workspace, 'file'), 'rewritten\n'); r.git('-C', workspace, 'add', 'file'); r.git('-C', workspace, 'commit', '-qm', 'rewritten');
    const rewritten = r.git('-C', workspace, 'rev-parse', 'HEAD');
    await expect(gitModule.captureCandidate(r.path, workspace, id, checkpoint, rewritten)).rejects.toThrow();
    expect(r.git('-C', workspace, 'rev-parse', 'HEAD')).toBe(rewritten);
  });
  it('does not start native work or write a closed database when shutdown races worktree creation', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path); let release!: () => void, prepared!: () => void;
    const gate = new Promise<void>(resolve => { release = resolve; }), ready = new Promise<void>(resolve => { prepared = resolve; });
    const original = gitModule.createWorktree; let finished!: () => void; const done = new Promise<void>(resolve => { finished = resolve; });
    const worktree = vi.spyOn(gitModule, 'createWorktree').mockImplementation(async (...args) => { const result = await original(...args); prepared(); await gate; finished(); return result; });
    const start = vi.spyOn(FakeCodex.prototype, 'start');
    try {
      const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Race', goal: 'Work' }); await ready;
      expect(s.get<any>('task', t.id).status).toBe('starting'); s.close(); services.splice(services.indexOf(s), 1); release(); await done;
      await new Promise(resolve => setImmediate(resolve)); expect(start).not.toHaveBeenCalled();
      const resumed = new DukeService({ claude: fakeClaude, dataDir: s.dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(resumed);
      expect(resumed.get<any>('task', t.id)).toMatchObject({ status: 'interrupted', assurance: { freshness: 'unknown' } });
    } finally { release(); worktree.mockRestore(); start.mockRestore(); }
  });
  it('reads Claude as checking while its probe runs, without holding up the snapshot or Codex', async () => {
    const bridge = new FakeBridge();
    const s = new DukeService({ dataDir: temp(), mentatBin: '/missing', codex: FakeCodex as unknown as typeof CodexClient, claude: StalledClaude as unknown as typeof ClaudeClient, bridge: bridge as unknown as MentatBridge });
    services.push(s);
    const snapshot = await s.snapshot();
    expect(snapshot.readiness.find(check => check.id === 'codex')).toMatchObject({ status: 'ready' });
    expect(snapshot.readiness.find(check => check.id === 'claude')).toMatchObject({ status: 'unknown', detail: 'Checking Claude readiness.' });
    expect(snapshot.readiness.find(check => check.id === 'claude-sandbox')).toMatchObject({ status: 'unknown' });
    const r = repo(), p = await s.addProject(r.path);
    await expect(s.createTask({ projectId: p.id, title: 'Claude', goal: 'Work' })).rejects.toThrow('Checking Claude readiness.');
  });
  it('leaves Claude unavailable after its automatic attempts, and runs one more check when Setup asks', async () => {
    const manual: boolean[] = [];
    class ExhaustedClaude extends FakeClaude {
      static async inspect(explicit = false) {
        manual.push(explicit);
        return explicit ? claudeReadiness : { ...claudeReadiness, sandboxSupported: false, detail: 'Claude readiness check could not run; use Check Again in Setup' };
      }
    }
    const s = new DukeService({ dataDir: temp(), mentatBin: '/missing', codex: FakeCodex as unknown as typeof CodexClient, claude: ExhaustedClaude as unknown as typeof ClaudeClient, bridge: new FakeBridge() as unknown as MentatBridge });
    services.push(s);
    await s.snapshot();
    await expect.poll(async () => (await s.snapshot()).readiness.find(check => check.id === 'claude-sandbox')?.detail).toBe('Claude readiness check could not run; use Check Again in Setup');
    expect(s.recheckClaude()).toEqual({ started: true });
    await expect.poll(async () => (await s.snapshot()).readiness.find(check => check.id === 'claude-sandbox')?.status).toBe('ready');
    expect(manual).toEqual([false, true]);
  });
  it('refuses unknown fields when a task is created', () => {
    expect(createTaskSchema.safeParse({ projectId: 'p', title: 'T', goal: 'G' }).success).toBe(true);
    expect(createTaskSchema.safeParse({ projectId: 'p', title: 'T', goal: 'G', surprise: true }).success).toBe(false);
  });
  it('defaults a new task to Claude, keeps Codex selectable, and reads records without a backend as Codex', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path);
    const claude = await s.createTask({ projectId: p.id, title: 'Claude', goal: 'Work' });
    expect(claude).toMatchObject({ backend: 'claude', model: 'claude-haiku-5-5', effort: 'xhigh' });
    await vi.waitFor(() => expect(FakeClaude.instances).toHaveLength(1));
    expect(FakeClaude.instances[0].options).toMatchObject({ model: 'claude-haiku-5-5', effort: 'xhigh', dataDir: s.dataDir });
    expect(FakeCodex.instances).toHaveLength(0);
    const codex = await s.createTask({ projectId: p.id, title: 'Codex', goal: 'Work', backend: 'codex' });
    expect(codex).toMatchObject({ backend: 'codex', model: 'codex', effort: 'high' });
    await vi.waitFor(() => expect(FakeCodex.instances).toHaveLength(1));
    expect(FakeClaude.instances).toHaveLength(1);
    s.put('task', 'legacy', { id: 'legacy', projectId: p.id, title: 'Legacy', goal: 'Work', model: 'codex', effort: 'high', status: 'review', baseRevision: p.baseRevision, assurance: { status: 'pending', freshness: 'unknown', eligible: false, accepted: false, claims: [] } });
    expect((s as any).task('legacy').backend).toBe('codex');
  });
  it('ignores native startup and callbacks arriving after service shutdown', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path); let release!: (identity: {threadId: string; turnId: string}) => void, entered!: () => void;
    const ready = new Promise<void>(resolve => { entered = resolve; });
    const start = vi.spyOn(FakeCodex.prototype, 'start').mockImplementation(() => { entered(); return new Promise(resolve => { release = resolve; }); });
    try {
      const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Race', goal: 'Work' }); await ready; const client = FakeCodex.instances[0];
      s.close(); services.splice(services.indexOf(s), 1);
      const callbacks = client.options as any; callbacks.onMessage({ role: 'assistant', text: 'late' }); callbacks.onRequest({ id: 'late', kind: 'command', title: 'late', detail: 'late' }); callbacks.onCompleted({ status: 'completed' });
      release({ threadId: 'late-thread', turnId: 'late-turn' }); await new Promise(resolve => setImmediate(resolve));
      const resumed = new DukeService({ claude: fakeClaude, dataDir: s.dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(resumed);
      expect(resumed.get<any>('task', t.id)).toMatchObject({ status: 'interrupted' }); expect(resumed.get<any>('task', t.id).threadId).toBeUndefined();
      expect((await resumed.detail(t.id)).messages.some(m => m.text === 'late')).toBe(false);
    } finally { start.mockRestore(); }
  });
  it('retains native thread identity when completion races candidate capture and resumes that thread', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path); const originalCall = bridge.call.bind(bridge);
    vi.spyOn(bridge, 'call').mockImplementation((method, params) => method === 'project.inspect' ? Promise.resolve({ status: 'unconfigured', claims: [] }) : originalCall(method, params));
    let release!: () => void, entered!: () => void; const ready = new Promise<void>(resolve => { entered = resolve; }), gate = new Promise<void>(resolve => { release = resolve; });
    const originalCapture = gitModule.captureCandidate; const capture = vi.spyOn(gitModule, 'captureCandidate');
    capture.mockImplementation(async (...args) => { entered(); await gate; return originalCapture(...args); });
    const start = vi.spyOn(FakeCodex.prototype, 'start').mockImplementation(async function(this: FakeCodex) { writeFileSync(join(this.options.cwd, 'file'), 'completed candidate\n'); this.options.onCompleted({ status: 'completed' }); return { threadId: 'native-thread', turnId: 'native-turn' }; });
    try {
      const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Race', goal: 'Work' }); await ready;
      await vi.waitFor(() => expect(s.get<any>('task', t.id).threadId).toBe('native-thread')); release();
      await vi.waitFor(() => expect(s.get<any>('task', t.id).status).toBe('review'), { timeout: 10000 });
      expect(s.get<any>('task', t.id).candidateRevision).toMatch(/^[a-f0-9]{40,64}$/); expect(s.get<any>('task', t.id).threadId).toBe('native-thread');
      start.mockImplementation(async () => ({ threadId: 'native-thread', turnId: 'next-turn' })); await s.message(t.id, 'Follow up');
      await vi.waitFor(() => expect(FakeCodex.instances.length).toBe(2)); expect((FakeCodex.instances[1].options as any).threadId).toBe('native-thread');
    } finally { release(); capture.mockRestore(); start.mockRestore(); }
  });
  it('persists early identity when completion and cleanup precede the start response', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path); const originalCall = bridge.call.bind(bridge);
    vi.spyOn(bridge, 'call').mockImplementation((method, params) => method === 'project.inspect' ? Promise.resolve({ status: 'unconfigured', claims: [] }) : originalCall(method, params));
    let rejectStart!: (error: Error) => void, closed = false;
    const close = vi.spyOn(FakeCodex.prototype, 'close').mockImplementation(() => { if (!closed) { closed = true; rejectStart(new Error('Start response canceled by close')); } });
    const start = vi.spyOn(FakeCodex.prototype, 'start').mockImplementation(function(this: FakeCodex) {
      const pending = new Promise<{ threadId: string; turnId: string }>((_resolve, reject) => { rejectStart = reject; }); void pending.catch(() => {});
      (this.options as any).onIdentity({ threadId: 'early-thread' }); writeFileSync(join(this.options.cwd, 'file'), 'early candidate\n'); this.options.onCompleted({ status: 'completed' }); return pending;
    });
    try {
      const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Race', goal: 'Work' });
      await vi.waitFor(() => expect(closed).toBe(true), { timeout: 10000 });
      expect(s.get<any>('task', t.id)).toMatchObject({ status: 'review', threadId: 'early-thread' });
      expect(s.get<any>('task', t.id).candidateRevision).toMatch(/^[a-f0-9]{40,64}$/);
      start.mockImplementation(async () => ({ threadId: 'early-thread', turnId: 'next-turn' })); await s.message(t.id, 'Follow up');
      await vi.waitFor(() => expect(FakeCodex.instances.length).toBe(2)); expect((FakeCodex.instances[1].options as any).threadId).toBe('early-thread');
    } finally { start.mockRestore(); close.mockRestore(); }
  });
  for (const nativeStatus of ['interrupted', 'failed'] as const) it(`preserves a ${nativeStatus} native completion when the pending start response rejects`, async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path);
    const start = vi.spyOn(FakeCodex.prototype, 'start').mockImplementation(async function(this: FakeCodex) { this.options.onCompleted({ status: nativeStatus as any, error: `Native turn ${nativeStatus}` }); throw new Error('Late start response failed'); });
    try {
      const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Race', goal: 'Work' });
      await vi.waitFor(() => expect(start).toHaveBeenCalled(), { timeout: 10000 }); await new Promise(resolve => setImmediate(resolve));
      expect(s.get<any>('task', t.id)).toMatchObject({ status: nativeStatus, error: `Native turn ${nativeStatus}` });
    } finally { start.mockRestore(); }
  });
  it('rejects unavailable model and effort without creating a task; native start failures become failed tasks', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path);
    await expect(s.createTask({backend:'codex', projectId: p.id, title: 'x', goal: 'x', model: 'missing' })).rejects.toThrow(/model/i);
    await expect(s.createTask({backend:'codex', projectId: p.id, title: 'x', goal: 'x', model: 'codex', effort: 'low' })).rejects.toThrow(/effort/i);
    expect(s.all('task')).toHaveLength(0); FakeCodex.fail = true;
    const t = await s.createTask({backend:'codex', projectId: p.id, title: 'x', goal: 'x' }); await vi.waitFor(() => expect(s.get<any>('task', t.id)?.status).toBe('failed'));
    expect(s.get<any>('task', t.id).error).toContain('native launch failed');
  });
  it('keeps a fifth coding task queued while four verification tasks occupy capacity', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path);
    for (let i = 0; i < 4; i++) s.put('task', `v${i}`, { id: `v${i}`, projectId: p.id, status: 'verifying', assurance: { status: 'running', freshness: 'current', eligible: false, accepted: false, claims: [] } });
    const t = await s.createTask({backend:'codex', projectId: p.id, title: 'queued', goal: 'wait' });
    expect(s.get<any>('task', t.id).status).toBe('queued'); expect(FakeCodex.instances).toHaveLength(0);
  });
  it('does not start a fifth baseline verification while four are running', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path);
    for (let i = 0; i < 5; i++) await s.baseline(p.id);
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(4);
  });
  it('verifies an idle reviewed candidate only', async () => {
    const r = repo(), { s, bridge } = service(); const p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    const task = { id: 'reviewed', projectId: p.id, baseRevision: rev, candidateRevision: rev, status: 'review', assurance: { status: 'pending', revision: rev, freshness: 'current', eligible: false, accepted: false, claims: [] } }; s.put('task', task.id, task);
    s.put('task', task.id, { ...task, status: 'running' }); await expect(s.verify(task.id)).rejects.toThrow(/idle/i);
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
    s.put('task', task.id, task); await s.verify(task.id);
    expect(bridge.calls.find(c => c.method === 'verification.start')?.params).toEqual({ repo: r.path, base: rev, revision: rev, operationId: expect.stringMatching(/^[a-f0-9-]{36}$/) });
  });
  it('starts a queued verification when a running verification completes', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path);
    for (let i = 0; i < 5; i++) await s.baseline(p.id);
    const starts = bridge.calls.filter(c => c.method === 'verification.start'); expect(starts).toHaveLength(4);
    const queued = s.all<any>('task').find(t => t.status === 'queued'); expect(queued).toBeDefined();
    bridge.completedOperation = starts[0].params.operationId;
    await vi.waitFor(() => expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(5), { timeout: 5000 });
    expect(s.get<any>('task', queued.id).status).toBe('verifying'); expect(FakeCodex.instances).toHaveLength(0);
  });
  it('passes candidate and historical run to Mentat and refuses acceptance when its scope check rejects', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    bridge.staleRunRevision = 'a'.repeat(40);
    s.put('task', 't', { id: 't', projectId: p.id, baseRevision: rev, candidateRevision: rev, status: 'review', assurance: { status: 'pass', runId: 'old-run', revision: rev, freshness: 'current', eligible: true, accepted: false, contractDigest: 'd'.repeat(64), claims: [] } });
    await expect(s.prepareDecision({ kind: 'acceptance', taskId: 't' })).rejects.toThrow(/revision does not match/);
    expect(bridge.calls.find(c => c.method === 'decision.prepare')?.params).toMatchObject({ kind: 'acceptance', runId: 'old-run', revision: rev });
    expect(bridge.calls.some(c => c.method === 'decision.commit')).toBe(false);
  });
  it('does not commit a reviewed acceptance after the candidate changes', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    const t = { id: 't', projectId: p.id, baseRevision: rev, candidateRevision: rev, status: 'review', assurance: { status: 'pass', runId: 'a'.repeat(32), revision: rev, freshness: 'current', eligible: true, accepted: false, contractDigest: 'd'.repeat(64), claims: [] } }; s.put('task', t.id, t);
    const review = await s.prepareDecision({ kind: 'acceptance', taskId: t.id }); s.put('task', t.id, { ...t, candidateRevision: 'b'.repeat(40) });
    await expect(s.commitDecision(review.requestId, review.token)).rejects.toThrow(/scope changed/i);
    expect(bridge.calls.some(c => c.method === 'decision.commit')).toBe(false);
  });
});

describe('recovery, archive and evidence lifecycle', () => {
  it('restart quarantines in-flight work and requires explicit stopped confirmation without replay', async () => {
    const r = repo(), { s, bridge } = service(), project = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    s.put('task', 'recover', { id: 'recover', projectId: project.id, title: 'work', status: 'verifying', baseRevision: rev, candidateRevision: rev, assurance: { status: 'running', freshness: 'current', eligible: true, accepted: false, claims: [] } });
    const dataDir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const replacementBridge = new FakeBridge(); const restored = new DukeService({ dataDir, mentatBin: '/missing', bridge: replacementBridge as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient }); services.push(restored);
    expect(restored.get<any>('task', 'recover')).toMatchObject({ status: 'interrupted', assurance: { freshness: 'unknown' } });
    expect(restored.get('quarantine', 'recover')).toBe(true);
    await expect(restored.recover('recover', false)).rejects.toThrow(/confirm/i);
    expect(() => restored.archive('recover')).toThrow(/settled/i);
    expect(await restored.recover('recover', true)).toMatchObject({ status: 'review', assurance: { freshness: 'unknown', eligible: false } });
    expect(restored.get('quarantine', 'recover')).toBe(false);
    expect(replacementBridge.calls.filter(c => c.method === 'verification.start' || c.method.endsWith('.commit'))).toHaveLength(0);
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
  });
  it('allows cleanup only after archive and refuses dirty, untracked and ignored worktree files', async () => {
    const r = repo(); writeFileSync(join(r.path, '.gitignore'), 'ignored.txt\n'); r.git('add', '.gitignore'); r.git('commit', '-qm', 'ignore');
    const { s } = service(), project = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    const path = join(s.dataDir, 'workspaces', 'cleanup'); mkdirSync(join(s.dataDir, 'workspaces'), { recursive: true }); r.git('worktree', 'add', '-b', 'test-cleanup', path, rev);
    s.put('task', 'cleanup', { id: 'cleanup', projectId: project.id, title: 'work', model: 'codex', status: 'review', worktreePath: path, baseRevision: rev, candidateRevision: rev, assurance: { status: 'pending', freshness: 'current', eligible: false, accepted: false, claims: [] } });
    await expect(s.cleanup('cleanup')).rejects.toThrow(/archive/i); expect(s.archive('cleanup').archived).toBe(true);
    for (const name of ['file', 'untracked.txt', 'ignored.txt']) {
      writeFileSync(join(path, name), 'preserve me\n'); await expect(s.cleanup('cleanup')).rejects.toThrow(/changed, untracked or ignored/i); expect(existsSync(join(path, name))).toBe(true);
      if (name === 'file') execFileSync('git', ['-C', path, 'checkout', '--', 'file']); else rmSync(join(path, name));
    }
    const cleaned = await s.cleanup('cleanup'); expect(cleaned.workspaceRemoved).toBe(true); expect(existsSync(path)).toBe(false);
    expect(r.git('rev-parse', 'HEAD')).toBe(rev); await expect(s.message('cleanup', 'continue')).rejects.toThrow(/removed/i);
  });
  it('marks existing evidence unknown and ineligible on bridge disconnect', async () => {
    const r = repo(), { s, bridge } = service(), project = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    s.put('task', 'evidence', { id: 'evidence', projectId: project.id, status: 'review', baseRevision: rev, candidateRevision: rev, assurance: { status: 'pass', runId: 'run1', revision: rev, freshness: 'current', eligible: true, accepted: false, claims: [] } });
    bridge.emit('disconnected'); expect(s.get<any>('task', 'evidence').assurance).toMatchObject({ status: 'pass', runId: 'run1', freshness: 'unknown', eligible: false });
  });
});

describe('runtime ownership and canonical data paths', () => {
  it('rejects a second owner before reconciliation and releases ownership on close', () => {
    const dataDir = temp(), first = new DukeService({ dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient }); services.push(first);
    const task = { id: 'active', status: 'running', assurance: { freshness: 'current', eligible: true, accepted: false, claims: [] } }; first.put('task', task.id, task);
    const owner = first.get('runtime', 'owner');
    expect(() => new DukeService({ claude: fakeClaude, dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge })).toThrow(/already using/i);
    expect(first.get('runtime', 'owner')).toEqual(owner); expect(first.get('task', task.id)).toEqual(task); expect(first.get('quarantine', task.id)).toBeUndefined();
    first.close(); services.splice(services.indexOf(first), 1);
    const second = new DukeService({ claude: fakeClaude, dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(second);
    expect(second.get<any>('task', task.id)).toMatchObject({ status: 'interrupted', assurance: { freshness: 'unknown' } }); expect(second.get('quarantine', task.id)).toBe(true);
  });
  it('takes over an owner whose process has exited', () => {
    const dataDir = temp(), first = new DukeService({ claude: fakeClaude, dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(first);
    const exited = spawnSync(process.execPath, ['-e', 'process.exit(0)']); expect(exited.status).toBe(0); expect(exited.pid).toBeGreaterThan(0);
    first.put('runtime', 'owner', { pid: exited.pid, nonce: 'dead-owner' }); first.close(); services.splice(services.indexOf(first), 1);
    const second = new DukeService({ claude: fakeClaude, dataDir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(second);
    expect(second.get<any>('runtime', 'owner')).toMatchObject({ pid: process.pid }); expect(second.get<any>('runtime', 'owner').nonce).not.toBe('dead-owner');
  });
  it('canonicalizes an aliased data directory so a settled clean worktree can be removed', async () => {
    const parent = temp(), actual = join(parent, 'actual'), alias = join(parent, 'alias'); mkdirSync(actual); symlinkSync(actual, alias);
    const bridge = new FakeBridge(), s = new DukeService({ claude: fakeClaude, dataDir: join(alias, 'data'), mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(s);
    expect(s.dataDir).toBe(realpathSync(join(alias, 'data')));
    const r = repo(), project = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD'), workspace = join(s.dataDir, 'workspaces', 'aliased'); mkdirSync(join(s.dataDir, 'workspaces'));
    r.git('worktree', 'add', '-b', 'alias-cleanup', workspace, rev);
    s.put('task', 'aliased', { id: 'aliased', projectId: project.id, status: 'review', archived: true, worktreePath: workspace, baseRevision: rev, candidateRevision: rev, assurance: { status: 'pending', freshness: 'unknown', eligible: false, accepted: false, claims: [] } });
    expect((await s.cleanup('aliased')).workspaceRemoved).toBe(true); expect(existsSync(workspace)).toBe(false); expect(r.git('rev-parse', 'HEAD')).toBe(rev);
  });
});

describe('verification intent and capture recovery', () => {
  for (const disposition of ['restart', 'cancel'] as const) it(`discards queued verification on ${disposition}`, async () => {
    const r = repo(), { s, bridge } = service();
    const p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD'); s.updateSettings({ concurrency: 1 });
    const assurance = { status: 'pass', revision: rev, freshness: 'current', eligible: true, accepted: false, claims: [] };
    s.put('task', 'occupied', { id: 'occupied', projectId: p.id, status: 'running', assurance });
    s.put('task', 'queued-verify', { id: 'queued-verify', projectId: p.id, title: 'Work', goal: 'Work', model: 'codex', effort: 'high', status: 'review', baseRevision: rev, candidateRevision: rev, assurance });
    await s.verify('queued-verify');
    expect(s.get<any>('task', 'queued-verify').status).toBe('queued');
    expect(s.get('verifyIntent', 'queued-verify')).toEqual({ queueId: expect.stringMatching(/^[a-f0-9-]{36}$/), priorStatus: 'review' });
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
    if (disposition === 'cancel') {
      await s.interrupt('queued-verify');
      expect(s.get('task', 'queued-verify')).toMatchObject({ status: 'review', candidateRevision: rev, assurance });
      expect(s.get('verifyIntent', 'queued-verify')).toBeUndefined();
      return;
    }
    // Finish the unrelated occupant without draining the queue before the simulated restart.
    s.put('task', 'occupied', { ...s.get<any>('task', 'occupied'), status: 'review' });
    const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const nextBridge = new FakeBridge();
    const resumed = new DukeService({ dataDir: dir, mentatBin: '/missing', bridge: nextBridge as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient }); services.push(resumed);
    expect(resumed.get<any>('task', 'queued-verify').status).toBe('interrupted');
    await resumed.recover('queued-verify', true);
    expect(resumed.get('verifyIntent', 'queued-verify')).toBeUndefined();
    await resumed.message('queued-verify', 'Fresh coding direction');
    await vi.waitFor(() => expect(resumed.get<any>('task', 'queued-verify').status).toBe('running'), { timeout: 10000 });
    expect(FakeCodex.instances).toHaveLength(1);
    expect(nextBridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
  });

  it('persists the pre-capture HEAD before starting checkpoint capture', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path);
    let entered!: () => void, release!: () => void;
    const ready = new Promise<void>(resolve => { entered = resolve; }), gate = new Promise<void>(resolve => { release = resolve; });
    const capture = vi.spyOn(gitModule, 'captureCandidate').mockImplementation(async () => { entered(); await gate; return undefined; });
    try {
      const t = await s.createTask({backend:'codex', projectId: p.id, title: 'Work', goal: 'Work' });
      await vi.waitFor(() => expect(s.get<any>('task', t.id).status).toBe('running'), { timeout: 10000 });
      const workspace = FakeCodex.instances[0].options.cwd;
      const head = execFileSync('git', ['-C', workspace, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
      FakeCodex.instances[0].options.onCompleted({ status: 'completed' }); await ready;
      expect(s.get<any>('task', t.id).status).toBe('capturing');
      expect(s.get('captureIntent', t.id)).toEqual({ head });
    } finally { release(); await vi.waitFor(() => expect(capture).toHaveResolved()); capture.mockRestore(); }
  });

  for (const kind of ['legacy pinned checkpoint', 'legacy unpinned checkpoint', 'unproven head'] as const) it(`handles ${kind} conservatively during recovery`, async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD'), id = 'legacy';
    const workspace = (await gitModule.createWorktree(r.path, rev, s.dataDir, id)).path;
    writeFileSync(join(workspace, 'file'), 'new contents\n');
    let head: string;
    if (kind !== 'unproven head') { head = (await gitModule.captureCandidate(r.path, workspace, id, rev, rev))!; if (kind === 'legacy unpinned checkpoint') r.git('update-ref', '-d', `refs/duke/tasks/${id}/${head}`); }
    else { r.git('-C', workspace, 'add', 'file'); r.git('-C', workspace, 'commit', '-qm', 'Unrelated user commit'); head = r.git('-C', workspace, 'rev-parse', 'HEAD'); s.put('captureIntent', id, { head: rev }); }
    s.put('task', id, { id, projectId: p.id, title: 'Work', model: 'codex', status: 'capturing', baseRevision: rev, worktreePath: workspace, candidateRevision: rev, assurance: { status: 'pass', revision: rev, runId: 'old-run', freshness: 'current', eligible: true, accepted: true, claims: [] } });
    const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const bridge = new FakeBridge(), resumed = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(resumed);
    if (kind === 'legacy pinned checkpoint') {
      const recovered = await resumed.recover(id, true);
      expect(recovered).toMatchObject({ status: 'review', candidateRevision: head, assurance: { eligible: false, accepted: false } });
      expect(recovered.assurance.runId).toBeUndefined();
    } else {
      await expect(resumed.recover(id, true)).rejects.toThrow(/inspect/i);
      const current = resumed.get<any>('task', id);
      expect(current).toMatchObject({ status: 'interrupted', candidateRevision: rev });
      expect(resumed.get('quarantine', id)).toBe(true);
      expect(r.git('-C', workspace, 'rev-parse', 'HEAD')).toBe(head);
      expect(spawnSync('git', ['-C', r.path, 'show-ref', '--verify', '--quiet', `refs/duke/tasks/${id}/${head}`]).status).not.toBe(0);
    }
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
  });

  it('keeps an advanced pre-capture HEAD interrupted when no checkpoint was committed', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path);
    const base = r.git('rev-parse', 'HEAD'), id = 'uncheckpointed';
    const workspace = (await gitModule.createWorktree(r.path, base, s.dataDir, id)).path;
    writeFileSync(join(workspace, 'file'), 'first candidate\n');
    const checkpoint = (await gitModule.captureCandidate(r.path, workspace, id, base, base))!;
    writeFileSync(join(workspace, 'file'), 'committed follow-up\n');
    r.git('-C', workspace, 'add', 'file'); r.git('-C', workspace, 'commit', '-qm', 'Follow-up work');
    const head = r.git('-C', workspace, 'rev-parse', 'HEAD');
    s.put('task', id, { id, projectId: p.id, model: 'codex', status: 'interrupted', baseRevision: base, worktreePath: workspace, candidateRevision: checkpoint, assurance: { status: 'pass', revision: checkpoint, freshness: 'historical', eligible: false, accepted: false, claims: [] } });
    s.put('quarantine', id, true); s.put('captureIntent', id, { head });
    await expect(s.recover(id, true)).rejects.toMatchObject({ status: 409 });
    expect(s.get('task', id)).toMatchObject({ status: 'interrupted', candidateRevision: checkpoint });
    expect(s.get('captureIntent', id)).toEqual({ head });
    expect(s.get('quarantine', id)).toBe(true);
    expect(r.git('-C', workspace, 'rev-parse', 'HEAD')).toBe(head);
    expect(bridge.calls.some(call => call.method === 'verification.start')).toBe(false);
  });

  it('refuses capture recovery if the registered workspace is on the wrong branch', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD'), id = 'identity';
    const workspace = (await gitModule.createWorktree(r.path, rev, s.dataDir, id)).path;
    writeFileSync(join(workspace, 'file'), 'checkpoint contents\n');
    const head = (await gitModule.captureCandidate(r.path, workspace, id, rev, rev))!;
    r.git('-C', workspace, 'checkout', '-qb', 'wrong-branch');
    s.put('captureIntent', id, { head: rev });
    s.put('task', id, { id, projectId: p.id, model: 'codex', status: 'capturing', baseRevision: rev, worktreePath: workspace, candidateRevision: rev, assurance: { status: 'pending', freshness: 'unknown', eligible: false, accepted: false, claims: [] } });
    const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const bridge = new FakeBridge(), resumed = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(resumed);
    await expect(resumed.recover(id, true)).rejects.toThrow(/inspect|identity/i);
    expect(resumed.get<any>('task', id)).toMatchObject({ status: 'interrupted', candidateRevision: rev });
    expect(resumed.get('quarantine', id)).toBe(true); expect(r.git('-C', workspace, 'rev-parse', 'HEAD')).toBe(head);
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
  });

  it('keeps recovery quarantined when shutdown races asynchronous checkpoint inspection', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD'), id = 'race-recover';
    s.put('task', id, { id, projectId: p.id, model: 'codex', status: 'interrupted', baseRevision: rev, candidateRevision: rev, assurance: { status: 'pending', freshness: 'unknown', eligible: false, accepted: false, claims: [] } });
    s.put('quarantine', id, true); s.put('captureIntent', id, { head: rev });
    let entered!: () => void, release!: () => void;
    const ready = new Promise<void>(resolve => { entered = resolve; }), gate = new Promise<void>(resolve => { release = resolve; });
    const inspect = vi.spyOn(gitModule, 'recoverCheckpoint').mockImplementation(async () => { entered(); await gate; return rev; });
    try {
      const recovering = s.recover(id, true); await ready;
      await expect(s.recover(id, true)).rejects.toThrow(/confirm/i);
      const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1); release();
      await expect(recovering).rejects.toThrow(/stopping/i);
      const resumed = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(resumed);
      expect(resumed.get<any>('task', id)).toMatchObject({ status: 'interrupted', candidateRevision: rev });
      expect(resumed.get('quarantine', id)).toBe(true); expect(resumed.get('captureIntent', id)).toEqual({ head: rev });
    } finally { release(); inspect.mockRestore(); }
  });

  it('preserves capture intent while a workspace is missing and recovers its checkpoint after restoration', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD'), id = 'missing-capture';
    const workspace = (await gitModule.createWorktree(r.path, rev, s.dataDir, id)).path;
    writeFileSync(join(workspace, 'file'), 'checkpoint contents\n');
    const checkpoint = (await gitModule.captureCandidate(r.path, workspace, id, rev, rev))!;
    const ref = `refs/duke/tasks/${id}/${checkpoint}`; r.git('update-ref', '-d', ref);
    s.put('task', id, { id, projectId: p.id, title: 'Work', model: 'codex', status: 'capturing', baseRevision: rev, worktreePath: workspace, candidateRevision: rev, assurance: { status: 'pass', revision: rev, runId: 'old-run', freshness: 'current', eligible: true, accepted: true, claims: [] } });
    s.put('captureIntent', id, { head: rev });
    const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const bridge = new FakeBridge(), resumed = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge }); services.push(resumed);
    const aside = `${workspace}-temporarily-missing`; renameSync(workspace, aside);
    try {
      await expect(resumed.recover(id, true)).rejects.toThrow(/missing.*restore.*inspect/i);
      expect(resumed.get<any>('task', id)).toMatchObject({ status: 'interrupted', candidateRevision: rev });
      expect(resumed.get('captureIntent', id)).toEqual({ head: rev }); expect(resumed.get('quarantine', id)).toBe(true);
      expect(spawnSync('git', ['-C', r.path, 'show-ref', '--verify', '--quiet', ref]).status).not.toBe(0);
    } finally { renameSync(aside, workspace); }
    const recovered = await resumed.recover(id, true);
    expect(recovered).toMatchObject({ status: 'review', candidateRevision: checkpoint, assurance: { eligible: false, accepted: false } });
    expect(recovered.assurance.runId).toBeUndefined(); expect(r.git('rev-parse', ref)).toBe(checkpoint);
    expect(resumed.get('captureIntent', id)).toBeUndefined(); expect(resumed.get('quarantine', id)).toBe(false);
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
  });

  for (const pinState of ['before pin', 'after pin'] as const) it(`recovers a committed checkpoint after a crash ${pinState} without touching dirty files or replaying checks`, async () => {
    const r = repo(); writeFileSync(join(r.path, 'file'), 'original dirty\n');
    const originalStatus = r.git('status', '--porcelain'), rev = r.git('rev-parse', 'HEAD');
    const { s } = service(), p = await s.addProject(r.path), id = 'capture';
    const workspace = (await gitModule.createWorktree(r.path, rev, s.dataDir, id)).path;
    writeFileSync(join(workspace, 'file'), 'checkpoint contents\n');
    const checkpoint = (await gitModule.captureCandidate(r.path, workspace, id, rev, rev))!;
    if (pinState === 'before pin') r.git('update-ref', '-d', `refs/duke/tasks/${id}/${checkpoint}`);
    writeFileSync(join(workspace, 'partial'), 'unfinished work\n');
    s.put('task', id, { id, projectId: p.id, title: 'Work', model: 'codex', effort: 'high', status: 'capturing', baseRevision: rev, worktreePath: workspace, candidateRevision: rev, assurance: { status: 'pass', revision: rev, runId: 'old-run', freshness: 'current', eligible: true, accepted: true, claims: [] } });
    s.put('captureIntent', id, { head: rev });
    const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const bridge = new FakeBridge(), resumed = new DukeService({ dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient }); services.push(resumed);
    const recovered = await resumed.recover(id, true);
    expect(recovered).toMatchObject({ status: 'review', candidateRevision: checkpoint, assurance: { eligible: false, accepted: false } });
    expect(recovered.assurance.runId).toBeUndefined(); expect(recovered.assurance.revision).not.toBe(rev);
    expect(r.git('rev-parse', `refs/duke/tasks/${id}/${checkpoint}`)).toBe(checkpoint);
    expect(r.git('-C', workspace, 'rev-parse', 'HEAD')).toBe(checkpoint);
    expect(readFileSync(join(workspace, 'partial'), 'utf8')).toBe('unfinished work\n');
    expect(r.git('rev-parse', 'HEAD')).toBe(rev); expect(r.git('status', '--porcelain')).toBe(originalStatus);
    expect(readFileSync(join(r.path, 'file'), 'utf8')).toBe('original dirty\n');
    expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
  });
});

describe('worktree recovery and bridge shutdown races', () => {
  it('recovers an existing registered task worktree after interruption before its path was recorded', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    const path = join(s.dataDir, 'workspaces', 'reused'); mkdirSync(join(s.dataDir, 'workspaces')); r.git('worktree', 'add', '-b', 'duke/reused', path, rev);
    writeFileSync(join(path, 'untracked'), 'preserve');
    s.put('task', 'reused', { id: 'reused', projectId: p.id, title: 'Resume', goal: 'Work', model: 'codex', effort: 'high', status: 'starting', baseRevision: rev, assurance: { status: 'pending', freshness: 'unknown', eligible: false, accepted: false, claims: [] } });
    const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
    const resumed = new DukeService({ dataDir: dir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient }); services.push(resumed);
    expect(resumed.get<any>('task', 'reused')).toMatchObject({ status: 'interrupted', worktreePath: path }); await resumed.recover('reused', true); await resumed.message('reused', 'Continue');
    await vi.waitFor(() => expect(resumed.get<any>('task', 'reused').status).toBe('running'), { timeout: 10000 });
    expect(FakeCodex.instances.at(-1)?.options.cwd).toBe(path); expect(readFileSync(join(path, 'untracked'), 'utf8')).toBe('preserve'); expect(r.git('worktree', 'list', '--porcelain').match(new RegExp(`worktree ${path}`, 'g'))).toHaveLength(1);
  });
  it('refuses an existing registered worktree on the wrong branch without starting native work', async () => {
    const r = repo(), { s } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    const path = join(s.dataDir, 'workspaces', 'wrong'); mkdirSync(join(s.dataDir, 'workspaces')); r.git('worktree', 'add', '-b', 'wrong-branch', path, rev);
    s.put('task', 'wrong', { id: 'wrong', projectId: p.id, title: 'Resume', goal: 'Work', model: 'codex', effort: 'high', status: 'interrupted', baseRevision: rev, worktreePath: path, assurance: { status: 'pending', freshness: 'unknown', eligible: false, accepted: false, claims: [] } });
    const start = vi.spyOn(FakeCodex.prototype, 'start');
    try {
      await expect(s.recover('wrong', true)).rejects.toThrow(/identity/i);
      expect(s.get<any>('task', 'wrong').status).toBe('interrupted'); expect(existsSync(path)).toBe(true); expect(FakeCodex.instances).toHaveLength(0); expect(start).not.toHaveBeenCalled();
    } finally { start.mockRestore(); }
    expect(r.git('worktree', 'list', '--porcelain')).toContain('refs/heads/wrong-branch');
  });
  for (const method of ['project.inspect', 'verification.start'] as const) for (const outcome of ['resolve', 'reject'] as const) {
    it(`safely closes while ${method} is pending and later ${outcome}s`, async () => {
      const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
      s.put('task', 'pending', { id: 'pending', projectId: p.id, title: 'Verify', model: 'codex', status: 'review', baseRevision: rev, candidateRevision: rev, assurance: { status: 'pending', freshness: 'current', eligible: false, accepted: false, claims: [] } });
      let settle!: (value: any) => void, entered!: () => void; const ready = new Promise<void>(resolve => { entered = resolve; }); const original = bridge.call.bind(bridge);
      vi.spyOn(bridge, 'call').mockImplementation((name, params) => name === method ? new Promise((resolve, reject) => { entered(); settle = outcome === 'resolve' ? resolve : reject; }) : original(name, params));
      const verifying = s.verify('pending'); await ready; const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1);
      settle(outcome === 'reject' ? new Error('late failure') : method === 'project.inspect' ? { status: 'approved', claims: [] } : { operationId: 'late' });
      await expect(verifying).resolves.toBeDefined();
      const resumed = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(resumed);
      expect(resumed.get<any>('task', 'pending').status).toBe('interrupted');
      if (method === 'project.inspect') expect(bridge.calls.filter(c => c.method === 'verification.start')).toHaveLength(0);
    });
  }
  it('safely ignores a pending operation result after shutdown', async () => {
    const r = repo(), { s, bridge } = service(), p = await s.addProject(r.path), rev = r.git('rev-parse', 'HEAD');
    s.put('task', 'poll', { id: 'poll', projectId: p.id, title: 'Verify', model: 'codex', status: 'review', baseRevision: rev, candidateRevision: rev, assurance: { status: 'pending', freshness: 'current', eligible: false, accepted: false, claims: [] } });
    let settle!: (value: any) => void, entered!: () => void; const ready = new Promise<void>(resolve => { entered = resolve; }); const original = bridge.call.bind(bridge);
    vi.spyOn(bridge, 'call').mockImplementation((name, params) => name === 'operation.get' ? new Promise(resolve => { entered(); settle = resolve; }) : original(name, params));
    await s.verify('poll'); await ready; const dir = s.dataDir; s.close(); services.splice(services.indexOf(s), 1); settle({ status: 'completed', runId: 'late' }); await new Promise(resolve => setImmediate(resolve));
    expect(bridge.calls.some(c => c.method === 'runs.get')).toBe(false);
    const resumed = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: new FakeBridge() as unknown as MentatBridge }); services.push(resumed); expect(resumed.get<any>('task', 'poll').status).toBe('interrupted');
  });
});

describe('local request boundary', () => {
  it('serves the v2 decision routes and refuses the retired ones', async () => {
    const bridge = new FakeBridge(); const app = createApp({ dataDir: temp(), mentatBin: '/missing', bridge: bridge as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient, origin: 'http://127.0.0.1:4310', host: '127.0.0.1:4310' }); services.push(app);
    const headers = { host: '127.0.0.1:4310', origin: 'http://127.0.0.1:4310', 'content-type': 'application/json' };
    const login = await app.app.request('/api/v1/launch', { method: 'POST', headers, body: JSON.stringify({ nonce: app.sessions.issueNonce() }) }); const cookie = login.headers.get('set-cookie')!.split(';')[0], { csrfToken } = await login.json() as { csrfToken: string };
    const post = (path: string, body: unknown) => app.app.request(path, { method: 'POST', headers: { ...headers, cookie, 'x-csrf-token': csrfToken }, body: JSON.stringify(body) });
    expect((await post('/api/v1/decisions/prepare', { kind: 'review', taskId: 't', action: 'reject', reason: ' ' })).status).toBe(400);
    expect((await post('/api/v1/decisions/prepare', { kind: 'acceptance', taskId: 'missing' })).status).toBe(404);
    expect((await post('/api/v1/decisions/commit', { requestId: 'request-1', token: 'short' })).status).toBe(400);
    expect((await post('/api/v1/decisions/reconcile', { requestId: 'request-1' })).status).toBe(404);
    for (const path of ['/api/v1/tasks/t/accept/prepare', '/api/v1/tasks/t/review-decision/prepare', '/api/v1/projects/p/approval/prepare']) expect((await post(path, {})).status).toBe(404);
  });
  it('requires exact origin and CSRF, and consumes sign-in nonces once', async () => {
    const bridge = new FakeBridge(); const app = createApp({ dataDir: temp(), mentatBin: '/missing', bridge: bridge as unknown as MentatBridge, codex: FakeCodex as unknown as typeof CodexClient, claude: FakeClaude as unknown as typeof ClaudeClient, origin: 'http://127.0.0.1:4310', host: '127.0.0.1:4310' }); services.push(app);
    const request = (path: string, init: RequestInit = {}) => app.app.request(path, { ...init, headers: { host: '127.0.0.1:4310', ...init.headers } });
    const nonce = app.sessions.issueNonce(); const bootstrap = () => request('/api/v1/launch', { method: 'POST', headers: { origin: 'http://127.0.0.1:4310', 'content-type': 'application/json' }, body: JSON.stringify({ nonce }) });
    expect((await request('/api/v1/state')).status).toBe(401); const login = await bootstrap(); expect(login.status).toBe(200); const cookie = login.headers.get('set-cookie')!.split(';')[0], { csrfToken } = await login.json() as { csrfToken: string }; expect((await bootstrap()).status).toBe(401);
    const mutate = (origin: string | undefined, csrf: string) => request('/api/v1/settings', { method: 'PATCH', headers: { cookie, ...(origin ? { origin } : {}), 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: '{}' });
    expect((await mutate('http://localhost:4310', csrfToken)).status).toBe(403); expect((await mutate(undefined, csrfToken)).status).toBe(403); expect((await mutate('http://127.0.0.1:4310', 'wrong')).status).toBe(403); expect((await mutate('http://127.0.0.1:4310', csrfToken)).status).toBe(200);
  });
});

describe('scoped task evidence', () => {
  it('pins observed runs and refuses foreign, replaced and unsupported records', async () => {
    const r = repo(), {s, bridge} = service(), project = await s.addProject(r.path), revision = r.git('rev-parse', 'HEAD');
    writeFileSync(join(r.path, 'file'), 'changed evidence revision\n'); r.git('add', 'file'); r.git('commit', '-qm', 'candidate'); const candidate = r.git('rev-parse', 'HEAD');
    const before = 'a'.repeat(32), after = 'b'.repeat(32), digest = 'c'.repeat(64), oldBase = 'd'.repeat(40);
    const history = {runId:before,revision,base:oldBase,contractDigest:digest,status:'pass',observedAt:'2026-01-01',accepted:false};
    s.put('taskRun', 'task:' + before, history);
    s.put('task', 'task', {id:'task',projectId:project.id,baseRevision:revision,candidateRevision:candidate,assurance:{runId:after,revision:candidate,base:revision,contractDigest:digest,status:'pass',freshness:'current',eligible:true,accepted:false,claims:[]}});
    let replaced = false;
    const calls: {method:string;params:any}[] = [];
    vi.spyOn(bridge, 'call').mockImplementation(async (method, params) => {
      calls.push({method,params});
      if (method === 'runs.get') return {record:{kind:'project-verification',repo:r.path,run_id:params.runId,revision:params.revision,base:params.runId === before ? oldBase : revision,contract_digest:replaced ? 'wrong' : digest,runner:'docker'}};
      if (method === 'evidence.inspect') return {run:{runId:params.runId,base:params.base,revision:params.revision,contractDigest:params.contractDigest}};
      if (method === 'evidence.compare') return {before:params.before,after:params.after};
      throw Error('unexpected');
    });
    await expect(s.inspectEvidence('task', before)).resolves.toMatchObject({run:{runId:before,base:oldBase}});
    await expect(s.compareEvidence('task', before, after)).resolves.toBeDefined();
    await expect(s.evidenceDiff('task', before, after)).resolves.toMatchObject({before:{revision},after:{revision:candidate},diff:expect.stringContaining('+changed evidence revision')});
    writeFileSync(join(r.path, 'file'), 'replacement bytes\n'); r.git('add', 'file'); r.git('commit', '-qm', 'replacement'); const replacement = r.git('rev-parse', 'HEAD'); r.git('replace', candidate, replacement);
    const exactDiff = await s.evidenceDiff('task', before, after); expect(exactDiff.diff).toContain('+changed evidence revision'); expect(exactDiff.diff).not.toContain('replacement bytes');
    await expect(s.evidenceDiff('task', 'e'.repeat(32), after)).rejects.toThrow(/recorded task run/);
    expect(calls.find(call=>call.method === 'evidence.compare')?.params).toMatchObject({repo:r.path,acrossContracts:true,before:{runId:before,base:oldBase},after:{runId:after,base:revision}});
    await expect(s.inspectEvidence('task', 'e'.repeat(32))).rejects.toThrow(/recorded task run/);
    replaced = true; await expect(s.inspectEvidence('task', before)).rejects.toThrow(/recorded scope/);
    await expect(s.evidenceDiff('task', before, after)).rejects.toThrow(/recorded scope/);
  });
  it('checks compare params against the contract before the bridge is asked', async () => {
    const r = repo(), {s, bridge} = service(), project = await s.addProject(r.path), revision = r.git('rev-parse', 'HEAD');
    const before = 'a'.repeat(32), after = 'b'.repeat(32), digest = 'c'.repeat(64);
    s.put('taskRun', 'task:' + before, {runId:before,revision,base:revision,contractDigest:'not-a-digest',status:'pass',observedAt:'2026-01-01',accepted:false});
    s.put('task', 'task', {id:'task',projectId:project.id,baseRevision:revision,candidateRevision:revision,assurance:{runId:after,revision,base:revision,contractDigest:digest,status:'pass',freshness:'current',eligible:true,accepted:false,claims:[]}});
    const methods: string[] = [];
    vi.spyOn(bridge, 'call').mockImplementation(async (method, params) => {
      methods.push(method);
      if (method === 'runs.get') return {record:{kind:'project-verification',repo:r.path,run_id:params.runId,revision,base:revision,contract_digest:params.runId === before ? 'not-a-digest' : digest,runner:'docker'}};
      throw Error('unexpected');
    });
    await expect(s.compareEvidence('task', before, after)).rejects.toThrow();
    expect(methods).not.toContain('evidence.compare');
  });
});

describe('bounded service views and background evidence', () => {
  it('serves task log views and refuses a diff after its candidate changes', async () => {
    const r = repo(), {s} = service(), p = await s.addProject(r.path);
    const task = await s.createTask({backend:'codex', projectId:p.id, title:'Log', goal:'A visible request'});
    expect((await s.detail(task.id, 'summary')).messages).toEqual([]);
    expect((await s.detail(task.id, 'history')).messages).toEqual([]);
    expect((await s.detail(task.id)).messages.map(m => m.text)).toContain('A visible request');
    expect(s.logPage(task.id).messages.map(m => m.text)).toContain('A visible request');
    const waiting = Promise.withResolvers<void>(), release = Promise.withResolvers<string>();
    const diff = vi.spyOn(gitModule, 'candidateDiff').mockImplementation(async () => { waiting.resolve(); return release.promise; });
    try {
      const pending = s.changes(task.id); await waiting.promise;
      const current = s.get<any>('task', task.id); current.candidateRevision = 'f'.repeat(40); s.put('task', task.id, current);
      release.resolve('stale'); await expect(pending).rejects.toThrow(/candidate changed/i);
    } finally { release.resolve(''); diff.mockRestore(); }
  });
  it('prioritizes the exact foreground task and defers archived and historical peers', async () => {
    const r = repo(), {s, bridge} = service(), p = await s.addProject(r.path), revision = r.git('rev-parse', 'HEAD');
    const digest = 'd'.repeat(64), calls: string[] = [];
    const makeTask = (id: string, extra: Record<string, unknown> = {}) => ({id, projectId:p.id, status:'review', baseRevision:revision, candidateRevision:revision,
      assurance:{status:'pass',runId:id,revision,base:revision,contractDigest:digest,freshness:'current',eligible:true,accepted:false,claims:[]}, ...extra});
    for (const id of ['first', 'target', ...Array.from({length:12}, (_, i) => `peer-${i}`)]) s.put('task',id,makeTask(id));
    s.put('task','archived',makeTask('archived',{archived:true}));
    const historical = makeTask('historical'); historical.assurance.freshness = 'historical'; s.put('task','historical',historical);
    const entered = Promise.withResolvers<void>(), release = Promise.withResolvers<void>();
    const original = bridge.call.bind(bridge);
    vi.spyOn(bridge,'call').mockImplementation(async (method, params) => {
      if (method === 'runs.get') {
        calls.push(params.runId);
        if (calls.length === 1) { entered.resolve(); await release.promise; }
        return {assurance:{status:'pass',runId:params.runId,revision,base:revision,contractDigest:digest,freshness:'current',eligible:true,accepted:false,claims:[]}};
      }
      return original(method,params);
    });
    await s.snapshot({projectId:p.id,taskId:'first'}); await entered.promise;
    expect(calls).toEqual(['first']);
    await s.snapshot({projectId:p.id,taskId:'target'});
    release.resolve();
    await vi.waitFor(() => expect(calls).toHaveLength(14));
    expect(calls[1]).toBe('target');
    expect(calls).not.toContain('archived'); expect(calls).not.toContain('historical');
    await s.snapshot({projectId:p.id,taskId:'historical'});
    await vi.waitFor(() => expect(calls).toContain('historical'));
    expect(calls).not.toContain('archived');
  });
  it('coalesces refreshes and ignores an old run after its candidate changes', async () => {
    const r = repo(), {s, bridge} = service(), p = await s.addProject(r.path), revision = r.git('rev-parse', 'HEAD');
    const digest = 'd'.repeat(64), runId = 'a'.repeat(32);
    const assurance = {status:'pass', runId, revision, base:revision, contractDigest:digest, freshness:'current', eligible:true, accepted:false, claims:[]};
    s.put('task','evidence',{id:'evidence',projectId:p.id,status:'review',baseRevision:revision,candidateRevision:revision,assurance});
    const entered = Promise.withResolvers<void>(), release = Promise.withResolvers<void>();
    const original = bridge.call.bind(bridge); let runCalls = 0;
    vi.spyOn(bridge,'call').mockImplementation(async (method, params) => {
      if (method === 'runs.get') { runCalls++; entered.resolve(); await release.promise; return {assurance}; }
      return original(method,params);
    });
    const snapshot = await s.snapshot({taskId:'evidence'}); await entered.promise;
    expect(snapshot.tasks.find(t => t.id === 'evidence')?.assurance).toMatchObject({freshness:'unknown',eligible:false});
    await s.snapshot({taskId:'evidence'});
    const changed = s.get<any>('task','evidence'); changed.candidateRevision = 'f'.repeat(40); s.put('task','evidence',changed);
    release.resolve();
    await vi.waitFor(() => expect(bridge.calls.filter(c => c.method === 'project.inspect').length).toBeGreaterThan(1));
    expect(runCalls).toBe(1);
    expect(s.get<any>('task','evidence')).toMatchObject({candidateRevision:'f'.repeat(40),assurance:{freshness:'unknown',eligible:false}});
  });
});

describe('verification operation evidence reuse', () => {
  for (const refresh of ['before poll', 'inline handshake', 'fallback read']) {
    it(`settles the old verification scope after the contract changes during ${refresh}`, async () => {
      const r = repo(), {s, bridge} = service(), revision = r.git('rev-parse', 'HEAD');
      const digest = 'd'.repeat(64), runId = 'a'.repeat(32);
      const assurance = {status:'pass',runId,revision,base:revision,contractDigest:digest,freshness:'current',eligible:true,accepted:false,claims:[]};
      let dispatched = false;
      const changeScope = () => { const current = s.all<any>('project')[0]; s.put('project', current.id, {...current, contract:{status:'needs-approval',claims:[]}}); };
      vi.spyOn(bridge, 'call').mockImplementation(async (method, params) => {
        if (method === 'initialize') {
          if (dispatched && refresh === 'inline handshake') changeScope();
          return {protocol:2,instanceId:'producer',mentat:{version:'test',packageDigest:'a'.repeat(64),codex:'0.174.0'}};
        }
        if (method === 'project.inspect') return {status:'approved',digest,claims:[]};
        if (method === 'verification.start') { dispatched = true; return {operationId:params.operationId}; }
        if (method === 'operation.get') return {operationId:params.operationId,status:'completed',runId,...(refresh === 'fallback read' ? {} : {assurance})};
        if (method === 'runs.get') {
          if (refresh === 'fallback read') changeScope();
          return {assurance,record:{kind:'project-verification',run_id:runId,repo:r.path,base:revision,revision,runner:'docker',contract_digest:digest}};
        }
        throw new Error(method);
      });
      const project = await s.addProject(r.path);
      s.put('task','verify',{id:'verify',projectId:project.id,status:'review',baseRevision:revision,candidateRevision:revision,assurance:{status:'pending',freshness:'unknown',eligible:false,accepted:false,claims:[]}});
      await s.verify('verify');
      if (refresh === 'before poll') changeScope();
      await vi.waitFor(() => expect(s.get('task','verify')).toMatchObject({status:'review',assurance:{runId,status:'pass',freshness:'historical',eligible:false}}), {timeout:1800});
      expect(s.get('quarantine','verify')).toBe(false);
    });
  }

  for (const matches of [true, false]) it(matches ? 'uses matching operation assurance' : 'fetches evidence when operation assurance scope differs', async () => {
    const r = repo(), {s, bridge} = service(), revision = r.git('rev-parse', 'HEAD');
    const digest = 'd'.repeat(64), runId = 'a'.repeat(32), calls: string[] = [];
    const result = {status:'pass',runId,revision,base:revision,contractDigest:digest,freshness:'current',eligible:true,accepted:false,claims:[]};
    vi.spyOn(bridge,'call').mockImplementation(async (method, params) => {
      calls.push(method);
      if (method === 'initialize') return {protocol:2,instanceId:'producer',mentat:{version:'test',packageDigest:'a'.repeat(64),codex:'0.174.0'}};
      if (method === 'project.inspect') return {status:'approved',digest,claims:[]};
      if (method === 'verification.start') return {operationId:params.operationId};
      if (method === 'operation.get') return {operationId:params.operationId,status:'completed',runId,assurance:{...result,base:matches ? revision : 'f'.repeat(40)}};
      if (method === 'runs.get') return {assurance:result};
      throw new Error(method);
    });
    const p = await s.addProject(r.path);
    s.put('task','verify',{id:'verify',projectId:p.id,status:'review',baseRevision:revision,candidateRevision:revision,assurance:{status:'pending',freshness:'unknown',eligible:false,accepted:false,claims:[]}});
    await s.verify('verify');
    const advanced = s.get<any>('project', p.id); advanced.baseRevision = 'e'.repeat(40); advanced.contract.digest = 'f'.repeat(64); s.put('project', p.id, advanced);
    await vi.waitFor(() => expect(s.get<any>('task','verify')).toMatchObject({status:'review',assurance:{runId,revision}}), {timeout:5000});
    expect(calls.filter(method => method === 'runs.get')).toHaveLength(matches ? 0 : 1);
  });
});
