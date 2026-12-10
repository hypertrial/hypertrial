import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService, ServiceError } from '../../packages/server/src/service';
import { MentatError, type MentatBridge } from '../../packages/server/src/bridge';

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });
const sha = (char: string) => char.repeat(64), rev = 'c4b1a149c943824d55f42f6edd3ccabbb7e8e9a0';
const workspaceId = '5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70', operationId = '2d6b1c3e-4f5a-4b7c-8d9e-0f1a2b3c4d5e';
const manifest = { version: 1, notes_path: 'openspec/specs/exchange/spec.md', components: [{ id: 'engine', paths: ['src/engine.rs'] }], obligations: [] };
const form = { summary: 'Exchange order book', plan: [['sh', 'scripts/run-suite.sh']], manifest, requirements: [{ area: 'nonfunctional', statement: 'Orders settle within 5 ms.', origin: 'intended' }] };

// A stand-in bridge. A queued error is thrown once by the next call of its method.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; receipts = new Map<string, any>(); errors = new Map<string, Error>();
  async call(method: string, params: any = {}) {
    this.calls.push({ method, params });
    const queued = this.errors.get(method); if (queued) { this.errors.delete(method); throw queued; }
    if (['scope.draft', 'scope.dryRun'].includes(method)) return { operationId: params.operationId };
    if (method === 'operation.get') { const receipt = this.receipts.get(params.operationId); if (!receipt) throw new MentatError('Operation not found.', 'not_found'); return receipt; }
    if (method === 'scope.save') return { status: 'saved', scopeDigest: sha('1'), revision: rev, committed: true, fas: { records: 7, areas: 6 }, subjectDigest: sha('2') };
    if (method === 'decision.prepare') return { token: 'token-0123456789abcdef', kind: 'scope.approval', subject: { workspaceId: params.workspaceId, copy: `/copies/${params.workspaceId}`, revision: rev, scopeDigest: sha('1'), fasDigest: sha('2'), workspaceDigest: sha('3'), imageId: `sha256:${sha('c')}` }, subjectDigest: sha('f'), choice: 'approve', detail: 'Review this scope.', artifacts: [{ path: '.mentat/fas.json', content: '{}' }], expiresAt: '2099-01-01T00:00:00Z' };
    if (method === 'decision.commit') return { entry: { requestId: params.requestId, kind: 'scope.approval', choice: 'approve' } };
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-scope-'))); dirs.push(dir);
  const bridge = new Bridge();
  const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge });
  services.push(s);
  return { s, bridge };
}

describe('H1 scope operations', () => {
  it('forwards exact params for draft, dry run and save', async () => {
    const { s, bridge } = setup();
    await s.scopeDraft(workspaceId);
    await s.scopeDryRun(workspaceId);
    await s.saveScope(workspaceId, form as any);
    expect(bridge.calls).toEqual([
      { method: 'scope.draft', params: { operationId: expect.stringMatching(/^[0-9a-f-]{36}$/), workspaceId } },
      { method: 'scope.dryRun', params: { operationId: expect.stringMatching(/^[0-9a-f-]{36}$/), workspaceId } },
      { method: 'scope.save', params: { workspaceId, ...form } },
    ]);
  });

  it('answers draft and dry run receipts with their parsed results', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(operationId, { operationId, kind: 'scope.draft', status: 'completed', result: { workspaceId, status: 'valid', errors: [], revision: rev, tokens: 1200 } });
    await expect(s.operation(operationId)).resolves.toMatchObject({ kind: 'scope.draft', status: 'completed', result: { status: 'valid', tokens: 1200 } });
    bridge.receipts.set(operationId, { operationId, kind: 'scope.dryRun', status: 'completed', result: { workspaceId, subjectDigest: sha('e'), passed: 5, failed: 1, incomplete: 0 } });
    await expect(s.operation(operationId)).resolves.toMatchObject({ kind: 'scope.dryRun', status: 'completed', result: { passed: 5, failed: 1 } });
  });

  it('reports a completed scope receipt that fails its result schema as incomplete', async () => {
    const { s, bridge } = setup();
    // A valid status must not carry errors.
    bridge.receipts.set(operationId, { operationId, kind: 'scope.draft', status: 'completed', result: { workspaceId, status: 'valid', errors: ['Name the statement'], revision: rev, tokens: 1 } });
    await expect(s.operation(operationId)).resolves.toMatchObject({ status: 'incomplete', kind: 'scope.draft' });
    bridge.receipts.set(operationId, { operationId, kind: 'scope.dryRun', status: 'completed', result: { workspaceId, passed: 2 } });
    await expect(s.operation(operationId)).resolves.toMatchObject({ status: 'incomplete', kind: 'scope.dryRun' });
  });

  it('passes a failed scope receipt through with its next action', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(operationId, { operationId, kind: 'scope.draft', status: 'failed', error: 'Codex is not signed in.', next: 'sign_in_codex' });
    await expect(s.operation(operationId)).resolves.toMatchObject({ kind: 'scope.draft', status: 'failed', error: 'Codex is not signed in.', next: 'sign_in_codex' });
  });

  it('still answers only runner, image, workspace and scope operations', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(operationId, { operationId, kind: 'verification.start', status: 'running' });
    await expect(s.operation(operationId)).rejects.toMatchObject({ status: 404 });
  });

  it('refuses a conflicting draft or dry run with Mentat\'s message, without following the operation it names', async () => {
    const { s, bridge } = setup();
    const runnerOperationId = '7a1e2f3d-4c5b-4a6f-8e9d-0c1b2a3f4e5d';
    bridge.errors.set('scope.draft', new MentatError('A runner start is in progress. Wait for it to finish.', 'conflict', runnerOperationId));
    await expect(s.scopeDraft(workspaceId)).rejects.toMatchObject({ code: 'conflict', message: 'A runner start is in progress. Wait for it to finish.', operationId: runnerOperationId });
    expect(bridge.calls.some(call => call.method === 'operation.get')).toBe(false);
    // A conflict without an operation ID is a refusal too, so it reaches the route as a 409.
    bridge.errors.set('scope.dryRun', new MentatError('An audit is running.', 'conflict'));
    await expect(s.scopeDryRun(workspaceId)).rejects.toMatchObject({ code: 'conflict', message: 'An audit is running.' });
    expect(bridge.calls.filter(call => call.method === 'scope.draft')).toHaveLength(1);
  });

  it('refuses scope approval without a dry run, with the next action in Mentat\'s message', async () => {
    const { s, bridge } = setup();
    bridge.errors.set('decision.prepare', new MentatError('Run the dry run before approving this scope', 'invalid_request'));
    const error = await s.prepareDecision({ kind: 'scope.approval', workspaceId } as any).catch(refused => refused);
    expect(error).toBeInstanceOf(ServiceError);
    expect(error).toMatchObject({ message: 'Run the dry run before approving this scope', status: 409 });
    expect(s.all('decision')).toEqual([]);
  });

  it('closes a commit refused as stale, so the reviewer prepares again', async () => {
    const { s, bridge } = setup();
    const prepared = await s.prepareDecision({ kind: 'scope.approval', workspaceId } as any);
    bridge.errors.set('decision.commit', new MentatError('The reviewed scope changed between prepare and commit; prepare again', 'stale'));
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toMatchObject({ code: 'stale', message: 'The reviewed scope changed between prepare and commit; prepare again' });
    expect(s.get<any>('decision', prepared.requestId)).toMatchObject({ outcome: 'refused' });
    await expect(s.commitDecision(prepared.requestId, prepared.token)).rejects.toThrow(/was refused/);
    await expect(s.prepareDecision({ kind: 'scope.approval', workspaceId } as any)).resolves.toMatchObject({ kind: 'scope.approval' });
  });
});
