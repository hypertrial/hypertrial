import { afterEach, describe, expect, it, vi } from 'vitest';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService } from '../../packages/server/src/service';
import type { CodexClient } from '../../packages/server/src/codex';
import type { DecisionEvaluation } from '@hypertrial/contracts';
import { enterTempHome, fakeMentat } from './mentat-home';

class StubCodex {
  static instances: StubCodex[] = [];
  static async inspect() { return { models: [{ id: 'codex', name: 'Codex', efforts: ['high'], defaultEffort: 'high' }], authenticated: true, sandboxSupported: true, version: 'test', detail: 'ready' }; }
  constructor(public options: { cwd: string; onCompleted(result: { status: 'completed' }): void }) { StubCodex.instances.push(this); }
  async start() { return { threadId: 'thread', turnId: 'turn' }; }
  close() {} async send() {} async interrupt() {} async respond() {}
}
let service: DukeService | undefined, dir: string | undefined, leaveHome: (() => void) | undefined;
afterEach(() => { service?.close(); service = undefined; if (dir) rmSync(dir, { recursive: true, force: true }); dir = undefined; leaveHome?.(); leaveHome = undefined; StubCodex.instances = []; });

// Needs the Docker runner (colima-mentat-runner). Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// Runs the in-tree Mentat through the fake Keychain and Notion (mentat-home.ts), so MENTAT_BIN is not honored here.
const bin = fakeMentat;
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1')('Mentat clamp integration (DUKE_DOCKER_TESTS=1)', () => {
  it('rejects the buggy baseline and accepts only fresh evidence for the repaired revision', async () => {
    // The bridge child inherits HOME, so the Mentat queue must not land in the real home.
    leaveHome = enterTempHome();
    dir = mkdtempSync(join(tmpdir(), 'duke-real-mentat-'));
    service = new DukeService({ dataDir: dir, mentatBin: bin, codex: StubCodex as unknown as typeof CodexClient, claude: { inspect: async () => ({ models: [], authenticated: false, sandboxSupported: false, version: 'test', detail: 'Claude is not used by this test.' }) } as any });
    const s = service;
    const project = await s.demo();
    const approval = await s.prepareDecision({ kind: 'contract.approval', projectId: project.id });
    expect(approval.subject).toMatchObject({ base: project.baseRevision });
    expect(approval.artifacts?.some(a => a.path.endsWith('contract.json'))).toBe(true);
    await s.commitDecision(approval.requestId, approval.token);

    const baseline = await s.baseline(project.id);
    expect(baseline.assurance.runId).toBeUndefined();
    await vi.waitFor(() => expect(s.get<any>('task', baseline.id).status).toBe('review'), { timeout: 60000, interval: 200 });
    const failed = s.get<any>('task', baseline.id).assurance;
    expect(failed.status, failed.detail).toBe('fail');
    expect(failed).toMatchObject({ revision: project.baseRevision, freshness: 'current', eligible: false });
    expect(failed.runId).toBeTruthy();

    const task = await s.createTask({ backend: 'codex', projectId: project.id, title: 'Fix clamp', goal: 'Clamp negative integers to zero.' });
    await vi.waitFor(() => expect(s.get<any>('task', task.id).status).toBe('running'), { timeout: 10000 });
    const client = StubCodex.instances.at(-1)!;
    const clamp = join(client.options.cwd, 'clamp');
    writeFileSync(clamp, readFileSync(clamp, 'utf8').replace('printf "%s\\n" -1', 'printf "%s\\n" 0'));
    client.options.onCompleted({ status: 'completed' });
    // A captured candidate is verified automatically on the Docker runner.
    await vi.waitFor(() => expect(s.get<any>('task', task.id)).toMatchObject({ status: 'review', assurance: { runId: expect.any(String) } }), { timeout: 60000, interval: 200 });
    const candidate = s.get<any>('task', task.id);
    expect(candidate.candidateRevision).not.toBe(project.baseRevision);
    const current = s.get<any>('task', task.id);
    expect(current.assurance.status, current.assurance.detail).toBe('pass');
    expect(current.assurance).toMatchObject({ revision: candidate.candidateRevision, freshness: 'current', eligible: true, accepted: false });
    expect(current.assurance.runId).not.toBe(failed.runId);
    expect(current.assurance.claims.flatMap((claim: any) => claim.checks?.map((check: any) => check.id) ?? [])).toEqual(expect.arrayContaining(['clamp-model', 'clamp-cli']));
    const exported = await s.exportTaskEvidence(task.id); expect(existsSync(join(exported.path, 'manifest.json'))).toBe(true); expect(exported.verify).toMatchObject({ status: 'pass', kind: 'run' });

    s.put('task', task.id, { ...current, candidateRevision: project.baseRevision });
    await expect(s.prepareDecision({ kind: 'acceptance', taskId: task.id })).rejects.toThrow();
    s.put('task', task.id, current);
    const deferred = await s.prepareDecision({ kind: 'review', taskId: task.id, action: 'defer', reason: 'Needs a second look' });
    expect(deferred.subject).toMatchObject({ runId: current.assurance.runId, revision: candidate.candidateRevision });
    await s.commitDecision(deferred.requestId, deferred.token);
    expect(s.get<any>('task', task.id).assurance.review).toMatchObject({ status: 'defer', entry: { kind: 'review', choice: 'defer', reason: 'Needs a second look' } });
    const resumed = await s.prepareDecision({ kind: 'review', taskId: task.id, action: 'resume' });
    await s.commitDecision(resumed.requestId, resumed.token);
    expect(s.get<any>('task', task.id).assurance.review).toMatchObject({ status: 'pending' });
    const acceptance = await s.prepareDecision({ kind: 'acceptance', taskId: task.id });
    expect((acceptance.subject as DecisionEvaluation).revision).toBe(candidate.candidateRevision);
    await s.commitDecision(acceptance.requestId, acceptance.token);
    expect(s.get<any>('task', task.id)).toMatchObject({ status: 'accepted', assurance: { accepted: true, revision: candidate.candidateRevision } });
  }, 150000);
});
