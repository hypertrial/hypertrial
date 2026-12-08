import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DukeService } from '../../packages/server/src/service';
import { inTreeMentat } from '../../packages/server/src/bridge';
import type { CodexClient } from '../../packages/server/src/codex';
import type { AuditUpdated, OperationReceipt, QueueList, ScopeManifest } from '@hypertrial/contracts';
import { enterTempHome } from './mentat-home';

// Gate A only: no model session may start. The fake codex on PATH answers the probes and then sleeps in `exec`.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

const fakeCodexDir = fileURLToPath(new URL('../fixtures/fake-codex', import.meta.url));

const RULE = 'Negative inputs clamp to zero.';
const REQUIREMENT_ID = '5c1e0b7a-3d2f-4a6e-9b8c-1f2e3d4c5b6a';
const PLAN = [['python3', '-m', 'py_compile', 'src/app.py']];
const SUMMARY = 'Clamp coverage audit';
const NOTES = 'openspec/specs/clamp/spec.md';
const MANIFEST: ScopeManifest = {
  version: 1,
  notes_path: NOTES,
  components: [{ id: 'app', paths: ['src/app.py'] }, { id: 'contract', paths: ['docs/contract.md'] }],
  obligations: [{ id: 'CLAMP-001', requirement_id: REQUIREMENT_ID, statement: RULE, source: 'docs/contract.md', components: ['app'], depends_on: [], assumptions: [], checks: PLAN }],
};
// The python template copies pyproject.toml and uv.lock and runs `uv sync --locked`, so the lock must match.
const PYPROJECT = '[project]\nname = "clamp-demo"\nversion = "0.1.0"\nrequires-python = ">=3.10"\ndependencies = []\n';
const UV_LOCK = 'version = 1\nrevision = 3\nrequires-python = ">=3.10"\n\n[[package]]\nname = "clamp-demo"\nversion = "0.1.0"\nsource = { virtual = "." }\n';
const A = '3f8a1c2e4b5d4a6f8e7c9b0a1d2e3f40', B = '9d2c5e7f1a3b4c6d8e0f2a4b6c8d0e1f';

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-C', cwd, '-c', 'user.name=Duke Test', '-c', 'user.email=duke-test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' }).trim();

function makePythonRepo(root: string) {
  mkdirSync(join(root, 'src')); mkdirSync(join(root, 'docs'));
  writeFileSync(join(root, 'pyproject.toml'), PYPROJECT);
  writeFileSync(join(root, 'uv.lock'), UV_LOCK);
  writeFileSync(join(root, 'src', 'app.py'), 'def clamp(value):\n    return max(value, 0)\n');
  writeFileSync(join(root, 'docs', 'contract.md'), `# Clamp contract\n\n- ${RULE}\n`);
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'tiny python repo');
}

let service: DukeService | undefined, dir: string | undefined, leaveHome: (() => void) | undefined;
const sources: string[] = [], audits: string[] = [];
const savedPath = process.env.PATH;
afterEach(async () => {
  // Cancel anything a failed test left running, so no fake codex or container outlives the test.
  for (const id of audits.splice(0)) await service?.cancelAudit(id).catch(() => undefined);
  service?.close(); service = undefined;
  for (const path of [...sources.splice(0), dir]) if (path) rmSync(path, { recursive: true, force: true });
  dir = undefined;
  leaveHome?.(); leaveHome = undefined;
  if (savedPath === undefined) delete process.env.PATH; else process.env.PATH = savedPath;
});

// Each workflow step runs to completion before the next starts, as Duke's own runner operations do.
async function settled(read: () => Promise<OperationReceipt>): Promise<OperationReceipt> {
  let receipt: OperationReceipt | undefined;
  await vi.waitFor(async () => {
    receipt = await read();
    expect(['running', 'cancel_requested']).not.toContain(receipt.status);
  }, { timeout: 780000, interval: 2000 });
  expect(receipt, receipt?.error).toMatchObject({ status: 'completed' });
  return receipt!;
}

// A python copy with its scope saved, dry-run and approved at Gate A. Returns the workspace ID.
async function approvedWorkspace(s: DukeService): Promise<string> {
  const source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-run-src-')));
  sources.push(source);
  makePythonRepo(source);
  const project = await s.addProject(source);
  const started = await s.createWorkspace(project.id, 'python');
  const { workspaceId } = (await settled(() => s.operation(started.operationId))).result as { workspaceId: string };
  const saved = await s.saveScope(workspaceId, { summary: SUMMARY, plan: PLAN, manifest: MANIFEST, requirements: [] });
  expect(saved).toMatchObject({ status: 'saved', committed: true });
  const dry = await s.scopeDryRun(workspaceId);
  await settled(() => s.operation(dry.operationId));
  const prepared = await s.prepareDecision({ kind: 'scope.approval', workspaceId });
  await s.commitDecision(prepared.requestId, prepared.token);
  expect(await s.getWorkspaceScope(workspaceId)).toMatchObject({ status: 'saved', approval: { status: 'approved' } });
  return workspaceId;
}

const statusOf = async (s: DukeService, id: string) => (await s.getAudit(id)).status;
const isSorted = (values: number[]) => values.every((value, i) => i === 0 || value >= values[i - 1]);

type Note = { from: 1 | 2; name: 'audit' | 'queue'; params: AuditUpdated | QueueList };
const notes: Note[] = [];
// Notifications from the first service and the restarted one share one list, in arrival order.
function watch(s: DukeService, from: 1 | 2) { s.subscribeRun((name, params) => { notes.push({ from, name, params }); }); }
const auditNotes = (id: string) => notes.flatMap(note => note.name === 'audit' && (note.params as AuditUpdated).auditId === id
  ? [{ from: note.from, ...(note.params as AuditUpdated) }] : []);
const headRunning = (list: QueueList, id: string) => list.entries.some(entry => entry.local && entry.ref === id && entry.running);
const queueHeadRunning = (id: string) => notes.some(note => note.name === 'queue' && headRunning(note.params as QueueList, id));
// Queue views as positions, running flags and audit refs; foreign entries show no ref.
const queueViews = () => notes.flatMap(note => note.name === 'queue'
  ? [(note.params as QueueList).entries.map(entry => ({ position: entry.position, running: entry.running, ref: entry.local ? entry.ref : undefined }))] : []);

// Mirrors the ordering in tests/audit_events.py (assert_ordered), over what the notifications carry. Each audit's status
// moves forward (queued, running, cancel_requested, then one terminal state) and its byte counts never shrink. No queue
// view puts the second audit ahead of the first, or shows two running heads.
const RANK: Record<string, number> = { queued: 0, running: 1, cancel_requested: 2, completed: 3, failed: 3, canceled: 3, interrupted: 3 };
function assertOrdered(first: string, second: string) {
  for (const id of [first, second]) {
    const seen = auditNotes(id);
    const statuses = seen.map(update => update.status);
    expect(statuses.every(status => status in RANK), statuses.join(' ')).toBe(true);
    expect(isSorted(statuses.map(status => RANK[status]))).toBe(true);
    // One terminal state: once it appears, only repeats of that same state follow, as the watcher ticks re-send it.
    const terminal = statuses.findIndex(status => RANK[status] === 3);
    expect(terminal).toBeGreaterThan(-1);
    expect(statuses.slice(terminal).every(status => status === statuses.at(-1))).toBe(true);
    expect(isSorted(seen.map(update => update.progressBytes))).toBe(true);
    expect(isSorted(seen.map(update => update.logBytes))).toBe(true);
  }
  for (const view of queueViews()) {
    const positionOf = (id: string) => view.find(entry => entry.ref === id)?.position;
    const [a, b] = [positionOf(first), positionOf(second)];
    if (a !== undefined && b !== undefined) expect(a).toBeLessThan(b);
    expect(view.filter(entry => entry.running).length).toBeLessThanOrEqual(1);
  }
}

// Needs the Docker runner (Colima). Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// Runs the in-tree Mentat build unless MENTAT_BIN overrides it; the bridge checks either one against the in-tree identity.
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1')('Mentat run integration (DUKE_DOCKER_TESTS=1)', () => {
  it('reattaches to a running audit after a restart, queues a second copy behind it, and orders the notifications', async () => {
    leaveHome = enterTempHome();
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-run-')));
    process.env.PATH = `${fakeCodexDir}${delimiter}${savedPath ?? ''}`;
    const options = { dataDir: dir, mentatBin: process.env.MENTAT_BIN || inTreeMentat, codex: NoModelCodex as unknown as typeof CodexClient };

    let s = new DukeService(options); service = s; watch(s, 1);
    const workspaceA = await approvedWorkspace(s);
    const workspaceB = await approvedWorkspace(s);

    audits.push(A);
    expect(await s.startAudit({ auditId: A, workspaceId: workspaceA, backend: 'codex', seconds: 600 })).toMatchObject({ auditId: A });
    await vi.waitFor(async () => expect(await statusOf(s, A)).toBe('running'), { timeout: 300000, interval: 500 });

    // A holds the runner, so the second copy waits behind it at position 2.
    audits.push(B);
    expect(await s.startAudit({ auditId: B, workspaceId: workspaceB, backend: 'codex', seconds: 600 }))
      .toMatchObject({ auditId: B, status: 'queued', queuePosition: 2 });
    expect((await s.listQueue()).entries).toMatchObject([{ position: 1, running: true, ref: A }, { position: 2, running: false, ref: B }]);

    // Stop the service mid-run. The audit child owns its session and owner lock, so it outlives the bridge.
    const before = await s.auditLog(A);
    s.close();
    s = new DukeService(options); service = s; watch(s, 2);
    // The restart spawns the bridge and checks its identity first, which took 73 s under load (26 s normally).
    await vi.waitFor(() => expect(auditNotes(A).some(update => update.from === 2 && update.status === 'running')).toBe(true), { timeout: 30000, interval: 100 });

    // The restarted service reads the same run, and its log continues from the offset the first service reached.
    expect(await s.getAudit(A)).toMatchObject({ status: 'running' });
    const after = await s.auditLog(A, before.next);
    expect(after.next).toBeGreaterThanOrEqual(before.next);

    await s.cancelAudit(A);
    await vi.waitFor(async () => expect(await statusOf(s, A)).toBe('canceled'), { timeout: 120000, interval: 500 });
    await vi.waitFor(async () => expect(await statusOf(s, B)).toBe('running'), { timeout: 120000, interval: 500 });
    expect((await s.listQueue()).entries).toMatchObject([{ position: 1, running: true, ref: B }]);
    // Notifications come on the watcher's tick, so B's running head is seen before it is canceled.
    await vi.waitFor(() => expect(queueHeadRunning(B)).toBe(true), { timeout: 10000, interval: 100 });

    await s.cancelAudit(B);
    await vi.waitFor(async () => expect(await statusOf(s, B)).toBe('canceled'), { timeout: 120000, interval: 500 });

    // No fake codex survives, and no labelled worker container remains.
    await vi.waitFor(() => {
      expect(() => execFileSync('pgrep', ['-f', 'fake-codex/codex'])).toThrow();
      expect(execFileSync('docker', ['--context', 'colima-mentat-runner', 'ps', '-aq', '--filter', 'label=org.hypertrial.mentat.worker'], { encoding: 'utf8' }).trim()).toBe('');
    }, { timeout: 60000, interval: 500 });

    // Notifications trail the reads by up to one tick, so wait until both terminal states have been pushed.
    await vi.waitFor(() => {
      expect(auditNotes(A).at(-1)?.status).toBe('canceled');
      expect(auditNotes(B).at(-1)?.status).toBe('canceled');
    }, { timeout: 10000, interval: 100 });

    assertOrdered(A, B);
    for (const id of [A, B]) expect(auditNotes(id).at(-1)?.status).toBe('canceled');
    expect(auditNotes(A).map(update => update.status)).not.toContain('interrupted');
    expect(auditNotes(B).map(update => update.status)).not.toContain('interrupted');
    // The first notification the restarted service sends for A is its reattached running state, not a fresh queue.
    expect(auditNotes(A).find(update => update.from === 2)).toMatchObject({ status: 'running' });

    // B is queued at position 2 behind A, and runs only after A has settled.
    const aSettled = notes.findIndex(note => note.name === 'audit' && (note.params as AuditUpdated).auditId === A && (note.params as AuditUpdated).status === 'canceled');
    const bRunning = notes.findIndex(note => note.name === 'audit' && (note.params as AuditUpdated).auditId === B && (note.params as AuditUpdated).status === 'running');
    expect(aSettled).toBeGreaterThan(-1);
    expect(bRunning).toBeGreaterThan(aSettled);
    expect(queueViews()).toContainEqual([{ position: 1, running: true, ref: A }, { position: 2, running: false, ref: B }]);
    expect(notes.findIndex(note => note.name === 'queue' && headRunning(note.params as QueueList, B))).toBeGreaterThan(aSettled);
  }, 1500000);
});
