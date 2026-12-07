import { afterEach, describe, expect, it, vi } from 'vitest';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CockpitService } from '../../packages/server/src/service';
import type { CodexClient } from '../../packages/server/src/codex';
import type { DecisionEvaluation } from '@hypertrial/contracts';

class StubCodex {
  static instances: StubCodex[] = [];
  static async inspect() { return { models: [{ id: 'codex', name: 'Codex', efforts: ['high'], defaultEffort: 'high' }], authenticated: true, sandboxSupported: true, version: 'test', detail: 'ready' }; }
  constructor(public options: { cwd: string; onCompleted(result: { status: 'completed' }): void }) { StubCodex.instances.push(this); }
  async start() { return { threadId: 'thread', turnId: 'turn' }; }
  close() {} async send() {} async interrupt() {} async respond() {}
}
let service: CockpitService | undefined, dir: string | undefined;
afterEach(() => { service?.close(); service = undefined; if (dir) rmSync(dir, { recursive: true, force: true }); dir = undefined; StubCodex.instances = []; });

// MENTAT_BIN must point to an installed bridge-enabled distribution, not a source checkout.
describe.skipIf(!process.env.MENTAT_BIN)('installed Mentat clamp integration', () => {
  it('rejects the buggy baseline and accepts only fresh evidence for the repaired revision', async () => {
    dir = mkdtempSync(join(tmpdir(), 'cockpit-real-mentat-'));
    service = new CockpitService({ dataDir: dir, mentatBin: process.env.MENTAT_BIN!, codex: StubCodex as unknown as typeof CodexClient });
    const s = service; s.updateSettings({ runner: 'host' });
    const project = await s.demo();
    const approval = await s.prepareDecision({ kind: 'contract.approval', projectId: project.id, hostConsent: true, revision: project.baseRevision });
    expect(approval.subject).toMatchObject({ base: project.baseRevision, runner: 'host' });
    expect(approval.artifacts?.some(a => a.path.endsWith('contract.json'))).toBe(true);
    await s.commitDecision(approval.requestId, approval.token);

    const baseline = await s.baseline(project.id);
    expect(baseline.assurance.runId).toBeUndefined();
    await expect(s.verify(baseline.id, true, project.baseRevision.slice(0, 12))).rejects.toThrow(/review/i);
    await s.verify(baseline.id, true, project.baseRevision);
    await vi.waitFor(() => expect(s.get<any>('task', baseline.id).status).toBe('review'), { timeout: 60000, interval: 200 });
    const failed = s.get<any>('task', baseline.id).assurance;
    expect(failed.status, failed.detail).toBe('fail');
    expect(failed).toMatchObject({ revision: project.baseRevision, freshness: 'current', eligible: false });
    expect(failed.runId).toBeTruthy();

    const task = await s.createTask({ projectId: project.id, title: 'Fix clamp', goal: 'Clamp negative integers to zero.' });
    await vi.waitFor(() => expect(s.get<any>('task', task.id).status).toBe('running'), { timeout: 10000 });
    const client = StubCodex.instances.at(-1)!;
    const clamp = join(client.options.cwd, 'clamp');
    writeFileSync(clamp, readFileSync(clamp, 'utf8').replace('printf "%s\\n" -1', 'printf "%s\\n" 0'));
    client.options.onCompleted({ status: 'completed' });
    await vi.waitFor(() => expect(s.get<any>('task', task.id)).toMatchObject({ status: 'review', assurance: { status: 'pending' } }), { timeout: 15000 });
    const candidate = s.get<any>('task', task.id);
    expect(candidate.candidateRevision).not.toBe(project.baseRevision);
    expect(candidate.assurance.runId).toBeUndefined();
    await expect(s.verify(task.id, true, project.baseRevision)).rejects.toThrow(/review/i);
    await s.verify(task.id, true, candidate.candidateRevision);
    await vi.waitFor(() => expect(s.get<any>('task', task.id).status).toBe('review'), { timeout: 60000, interval: 200 });
    const current = s.get<any>('task', task.id);
    expect(current.assurance.status, current.assurance.detail).toBe('pass');
    expect(current.assurance).toMatchObject({ revision: candidate.candidateRevision, freshness: 'current', eligible: true, accepted: false });
    expect(current.assurance.runId).not.toBe(failed.runId);
    expect(current.assurance.claims.flatMap((claim: any) => claim.checks?.map((check: any) => check.id) ?? [])).toEqual(expect.arrayContaining(['clamp-model', 'clamp-cli']));
    const exported = await s.export(task.id); expect(existsSync(join(exported.path, 'manifest.json'))).toBe(true);

    s.put('task', task.id, { ...current, candidateRevision: project.baseRevision });
    await expect(s.prepareDecision({ kind: 'acceptance', taskId: task.id })).rejects.toThrow();
    s.put('task', task.id, current);
    const deferred = await s.prepareDecision({ kind: 'review', taskId: task.id, action: 'defer', reason: 'Needs a second look', hostConsent: true, revision: candidate.candidateRevision });
    expect(deferred.subject).toMatchObject({ runId: current.assurance.runId, revision: candidate.candidateRevision });
    await s.commitDecision(deferred.requestId, deferred.token);
    expect(s.get<any>('task', task.id).assurance.review).toMatchObject({ status: 'defer', entry: { kind: 'review', choice: 'defer', reason: 'Needs a second look' } });
    const resumed = await s.prepareDecision({ kind: 'review', taskId: task.id, action: 'resume', hostConsent: true, revision: candidate.candidateRevision });
    await s.commitDecision(resumed.requestId, resumed.token);
    expect(s.get<any>('task', task.id).assurance.review).toMatchObject({ status: 'pending' });
    const acceptance = await s.prepareDecision({ kind: 'acceptance', taskId: task.id, hostConsent: true, revision: candidate.candidateRevision });
    expect((acceptance.subject as DecisionEvaluation).revision).toBe(candidate.candidateRevision);
    await s.commitDecision(acceptance.requestId, acceptance.token);
    expect(s.get<any>('task', task.id)).toMatchObject({ status: 'accepted', assurance: { accepted: true, revision: candidate.candidateRevision } });
  }, 150000);
});
