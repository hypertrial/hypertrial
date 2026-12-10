import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService } from '../../packages/server/src/service';
import { MentatError, type MentatBridge } from '../../packages/server/src/bridge';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const repo = '/Users/example/application', projectId = 'project-1';
const runId = examples.autonomyRunRequest.params.runId, sessionId = examples.autonomyStatus.sessionId;
const resumeRunId = examples.autonomyResumeRequest.params.runId;

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });

// A stand-in bridge that answers the M9 methods from the committed fixture.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; refuse?: { method: string; error: MentatError };
  async call(method: string, params: any = {}) {
    if (method === 'queue.list') return { entries: [] };
    this.calls.push({ method, params });
    if (this.refuse?.method === method) throw this.refuse.error;
    if (method === 'autonomy.init') return examples.autonomyInitialized;
    if (method === 'autonomy.list') return examples.autonomyList;
    if (method === 'autonomy.run') return examples.autonomyQueued;
    if (method === 'autonomy.resume') return examples.autonomyRunning;
    if (method === 'autonomy.get' || method === 'autonomy.cancel') return examples.autonomyCanceledPaused;
    if (method === 'autonomy.log') return { text: '', next: 0, size: 0, done: true };
    if (method === 'autonomy.status') return examples.autonomyStatus;
    if (method === 'autonomy.records') return examples.autonomyRecordsPage;
    if (method === 'autonomy.feedback') return examples.autonomyFeedbackRecorded;
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-autonomy-'))); dirs.push(dir);
  const bridge = new Bridge();
  const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge });
  services.push(s);
  s.put('project', projectId, { id: projectId, name: 'application', path: repo, branch: 'main', baseRevision: examples.autonomyStatus.base, createdAt: '2026-12-08T09:00:00+00:00', contract: { status: 'unconfigured', claims: [] } });
  return { s, bridge };
}

describe('M9 autonomy service', () => {
  it('forwards the exact init, list and status params, with the project path as repo', async () => {
    const { s, bridge } = setup();
    await expect(s.listAutonomy(projectId)).resolves.toEqual(examples.autonomyList);
    await expect(s.initAutonomy(projectId, { mergePolicy: 'controller-private', trustConfiguredChecks: true })).resolves.toEqual(examples.autonomyInitialized);
    await expect(s.initAutonomy(projectId, {})).resolves.toEqual(examples.autonomyInitialized);
    await expect(s.getAutonomySession(projectId, sessionId)).resolves.toEqual(examples.autonomyStatus);
    expect(bridge.calls).toEqual([
      { method: 'autonomy.list', params: { repo } },
      { method: 'autonomy.init', params: { repo, mergePolicy: 'controller-private', trustConfiguredChecks: true } },
      { method: 'autonomy.init', params: { repo } },
      { method: 'autonomy.status', params: { repo, sessionId } },
    ]);
  });

  it('runs a new session, or resumes one when a sessionId is named, with the same identity on a retry', async () => {
    const { s, bridge } = setup();
    await expect(s.startAutonomy(projectId, { runId, backend: 'codex', seconds: 1800 })).resolves.toEqual(examples.autonomyQueued);
    await expect(s.startAutonomy(projectId, { runId: resumeRunId, backend: 'responses', costCap: 2, sessionId })).resolves.toEqual(examples.autonomyRunning);
    await expect(s.startAutonomy(projectId, { runId, backend: 'codex', seconds: 1800 })).resolves.toEqual(examples.autonomyQueued);
    expect(bridge.calls).toEqual([
      { method: 'autonomy.run', params: { repo, runId, backend: 'codex', seconds: 1800 } },
      { method: 'autonomy.resume', params: { repo, runId: resumeRunId, backend: 'responses', costCap: 2, sessionId } },
      { method: 'autonomy.run', params: { repo, runId, backend: 'codex', seconds: 1800 } },
    ]);
  });

  it('forwards run reads, log paging, cancel, records and feedback with their params', async () => {
    const { s, bridge } = setup();
    await expect(s.getAutonomy(runId)).resolves.toEqual(examples.autonomyCanceledPaused);
    await expect(s.autonomyLog(runId, 10)).resolves.toEqual({ text: '', next: 0, size: 0, done: true });
    await expect(s.cancelAutonomy(runId)).resolves.toEqual(examples.autonomyCanceledPaused);
    // The schema drops item fields Duke does not show, such as requirement_ids.
    await expect(s.autonomyRecords(projectId, sessionId, { resource: 'findings', offset: 25, revision: 57 })).resolves.toMatchObject({ resource: 'findings', total: 2, revision: 57 });
    await expect(s.autonomyFeedback(projectId, sessionId, { requestId: 'feedback-1', message: 'Check XCHG-005.' })).resolves.toEqual({ status: 'recorded', seq: 58 });
    expect(bridge.calls).toEqual([
      { method: 'autonomy.get', params: { runId } },
      { method: 'autonomy.log', params: { runId, after: 10 } },
      { method: 'autonomy.cancel', params: { runId } },
      { method: 'autonomy.records', params: { repo, sessionId, resource: 'findings', offset: 25, revision: 57 } },
      { method: 'autonomy.feedback', params: { repo, sessionId, requestId: 'feedback-1', message: 'Check XCHG-005.' } },
    ]);
  });

  it('passes a records conflict through as a conflict', async () => {
    const { s, bridge } = setup();
    bridge.refuse = { method: 'autonomy.records', error: new MentatError('The session changed; reload from the first page', 'conflict') };
    await expect(s.autonomyRecords(projectId, sessionId, { resource: 'claims', offset: 0, revision: 56 })).rejects.toMatchObject({ code: 'conflict', message: 'The session changed; reload from the first page' });
  });

  it('refuses an unknown project before Mentat is called', async () => {
    const { s, bridge } = setup();
    await expect(s.listAutonomy('missing')).rejects.toMatchObject({ status: 404, message: 'Repository not found.' });
    expect(bridge.calls).toEqual([]);
  });

  it('publishes autonomy.updated to its project, without the repository, and drops other repositories and malformed notices', () => {
    const { s, bridge } = setup();
    const seen: unknown[] = [];
    s.subscribeRun((name, params) => seen.push([name, params]));
    const update = { runId, repo, sessionId, status: 'running', progressBytes: 2048, logBytes: 1404 };
    bridge.emit('autonomy.updated', update);
    bridge.emit('autonomy.updated', { ...update, repo: '/Users/example/other', status: 'queued' });
    bridge.emit('autonomy.updated', { ...update, status: 'unknown' });
    bridge.emit('autonomy.updated', { ...update, sessionId: null, status: 'queued', progressBytes: 0, logBytes: 0 });
    expect(seen).toEqual([
      ['autonomy', { runId, projectId, sessionId, status: 'running', progressBytes: 2048, logBytes: 1404 }],
      ['autonomy', { runId, projectId, sessionId: null, status: 'queued', progressBytes: 0, logBytes: 0 }],
    ]);
  });
});
