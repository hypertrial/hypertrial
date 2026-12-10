import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DukeService } from '../../packages/server/src/service';
import type { CodexClient } from '../../packages/server/src/codex';
import { enterTempHome, fakeMentat } from './mentat-home';

// Gate A only: Duke starts no model session. The autonomy child runs the real Coordinator, and the fake codex on PATH
// answers its probes, then sleeps in `exec`, so a session stays open until the test cancels it.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

const fakeCodexDir = fileURLToPath(new URL('../fixtures/fake-codex', import.meta.url));
const bin = fakeMentat;
// Run IDs are 32 lowercase hex characters, chosen by the caller.
const RUN_ID = '4f1c8a2e7b9d4e063a5c1f8d2b7e9a40';
const RESUME_ID = '8e2b6d1f3a5c4b7e9d0f2a6c8b1e4d73';
const REFUSED_ID = '0c5e9a3f7b1d4a8e6f2c0b9d5a7e1f34';
const RESOURCES = ['requirements', 'claims', 'jobs', 'findings', 'decisions', 'evidence', 'inventory'] as const;
const ACTIVE = ['queued', 'running', 'cancel_requested'];

let service: DukeService | undefined, dir: string | undefined, leaveHome: (() => void) | undefined;
const paths: string[] = [], runs: string[] = [];
const savedPath = process.env.PATH;
afterEach(async () => {
  // Cancel anything a failed test left running, so no fake codex or container outlives the test.
  for (const id of runs.splice(0)) await service?.cancelAutonomy(id).catch(() => undefined);
  service?.close(); service = undefined;
  for (const path of [...paths.splice(0), dir]) if (path) rmSync(path, { recursive: true, force: true });
  dir = undefined;
  leaveHome?.(); leaveHome = undefined;
  if (savedPath === undefined) delete process.env.PATH; else process.env.PATH = savedPath;
});

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-C', cwd, '-c', 'user.name=Duke Test', '-c', 'user.email=duke-test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' }).trim();
// The Mentat CLI on the bridge's state directory, so it sees what Duke's own bridge sees.
const cli = (state: string, ...args: string[]) => execFileSync(bin, ['--state', state, ...args], { encoding: 'utf8', timeout: 900000 });
const sha256 = (path: string) => existsSync(path) ? createHash('sha256').update(readFileSync(path)).digest('hex') : null;

// The python template copies pyproject.toml and uv.lock and runs `uv sync --locked`, so the lock must match.
const PYPROJECT = '[project]\nname = "clamp-demo"\nversion = "0.1.0"\nrequires-python = ">=3.10"\ndependencies = []\n';
const UV_LOCK = 'version = 1\nrevision = 3\nrequires-python = ">=3.10"\n\n[[package]]\nname = "clamp-demo"\nversion = "0.1.0"\nsource = { virtual = "." }\n';

// A Python repository whose origin is a local bare repository. Its base is origin/main, and nothing can reach GitHub.
function makeRepo(root: string, origin: string) {
  mkdirSync(join(root, 'src'));
  writeFileSync(join(root, 'pyproject.toml'), PYPROJECT);
  writeFileSync(join(root, 'uv.lock'), UV_LOCK);
  writeFileSync(join(root, 'src', 'app.py'), 'def clamp(value):\n    return max(value, 0)\n');
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'tiny python repo');
  git(root, 'remote', 'add', 'origin', origin);
  git(root, 'push', '-q', 'origin', 'main');
}

// Polls a run until ready holds. A terminal run cannot reach the state, so the wait ends at once and names its error.
async function until(s: DukeService, runId: string, ready: (run: any) => boolean, timeout = 300000): Promise<any> {
  let run: any;
  await vi.waitFor(async () => {
    run = await s.getAutonomy(runId);
    if (ACTIVE.includes(run.status)) expect(ready(run)).toBe(true);
  }, { timeout, interval: 500 });
  expect(ready(run), run.error ?? run.status).toBe(true);
  return run;
}

type Update = { generation: number; runId: string; projectId: string; sessionId: string | null; status: string };

// Needs the Docker runner (Colima). Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1')('Mentat autonomy integration (DUKE_DOCKER_TESTS=1)', () => {
  it('initializes a repository, starts a session, follows it through a restart, cancels and resumes it, and records feedback without touching the journal', async () => {
    leaveHome = enterTempHome();
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-autonomy-')));
    const state = join(dir, 'assurance'); // the bridge's state directory, as Duke passes it
    mkdirSync(state, { mode: 0o700 }); // the CLI refuses a state directory that is not operator-only
    const journal = join(state, 'decisions', 'journal.jsonl');
    process.env.PATH = `${fakeCodexDir}${delimiter}${savedPath ?? ''}`;
    const source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-autonomy-src-')));
    const origin = realpathSync(mkdtempSync(join(tmpdir(), 'duke-autonomy-origin-')));
    paths.push(source, origin);
    execFileSync('git', ['init', '-q', '--bare', origin]);
    makeRepo(source, origin);

    // The runner image as `mentat image build --pin` leaves it: the Dockerfile is committed, then the image is pinned
    // into the working-tree config, which the owner commits next.
    cli(state, 'image', 'init', '--template', 'python', '--repo', source);
    git(source, 'add', '-A');
    git(source, 'commit', '-qm', 'runner image');
    cli(state, 'image', 'build', '--pin', '--repo', source);
    const pinned = JSON.parse(readFileSync(join(source, '.mentat', 'workspace.json'), 'utf8'));

    const options = { claude: fakeClaude, dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient };
    let generation = 1;
    const updates: Update[] = [];
    const follow = (svc: DukeService) => svc.subscribeRun((name, params) => {
      if (name === 'autonomy') updates.push({ generation, ...(params as unknown as Omit<Update, 'generation'>) });
    });
    let s = new DukeService(options); service = s; follow(s);

    const project = await s.addProject(source);
    const init = await s.initAutonomy(project.id, {});
    expect(init).toMatchObject({
      repo: source, configCommitted: false,
      policy: { mergePolicy: 'github-protected', autoMerge: false, sessionSeconds: 7200, concurrency: 3, maxAttempts: 3, reviewRounds: 3, localChecks: [], workerChecks: [], sourceChecks: [], imageId: pinned.runner.image },
    });
    // A run needs the committed config at HEAD, and this refusal is made before anything is reserved.
    await expect(s.startAutonomy(project.id, { runId: REFUSED_ID, backend: 'codex' }))
      .rejects.toMatchObject({ code: 'invalid_request', message: 'Commit .mentat/workspace.json first' });
    await expect(s.getAutonomy(REFUSED_ID)).rejects.toMatchObject({ code: 'not_found' });

    git(source, 'add', '.mentat/workspace.json');
    git(source, 'commit', '-qm', 'autonomy configuration');
    const head = git(source, 'rev-parse', 'HEAD');
    const base = git(source, 'rev-parse', 'origin/main');
    expect(await s.initAutonomy(project.id, {})).toEqual({ ...init, configCommitted: true }); // the same pin replays
    expect(await s.listAutonomy(project.id)).toEqual({ initialized: true, configCommitted: true, policy: init.policy, policyError: null, runs: [], sessions: [] });

    const journalBefore = sha256(journal);
    const started = await s.startAutonomy(project.id, { runId: RUN_ID, backend: 'codex' });
    runs.push(RUN_ID);
    expect(started).toMatchObject({ runId: RUN_ID, repo: source, mode: 'run', sessionId: null, specSurface: null, backend: 'codex', seconds: 3600, costCap: null, head });
    expect(ACTIVE).toContain(started.status);
    await vi.waitFor(() => expect(updates).toContainEqual(expect.objectContaining({ generation: 1, runId: RUN_ID, projectId: project.id, status: 'running' })),
      { timeout: 120000, interval: 200 });

    const session = await until(s, RUN_ID, run => run.phase === 'session' && run.sessionId !== null);
    const sessionId: string = session.sessionId;
    expect(session).toMatchObject({ status: 'running', mode: 'run', head });
    await vi.waitFor(() => expect(updates).toContainEqual(expect.objectContaining({ generation: 1, runId: RUN_ID, sessionId })),
      { timeout: 30000, interval: 200 });
    expect(await s.getAutonomySession(project.id, sessionId)).toMatchObject({ sessionId, status: 'running', head, base });

    // The restarted service reattaches: its first tick re-sends the running run, and the run keeps its session.
    s.close();
    generation = 2;
    s = new DukeService(options); service = s; follow(s);
    await vi.waitFor(() => expect(updates).toContainEqual(expect.objectContaining({ generation: 2, runId: RUN_ID, projectId: project.id, sessionId, status: 'running' })),
      { timeout: 30000, interval: 100 });
    expect(await s.getAutonomy(RUN_ID)).toMatchObject({ status: 'running', sessionId, phase: 'session' });

    expect(['cancel_requested', 'canceled']).toContain((await s.cancelAutonomy(RUN_ID)).status);
    const canceled = await until(s, RUN_ID, run => run.status === 'canceled', 120000);
    expect(canceled).toMatchObject({ status: 'canceled', exitCode: 130, stop: 'interrupted', sessionStatus: 'paused', phase: 'finished', sessionId });
    expect(await s.getAutonomySession(project.id, sessionId)).toMatchObject({ status: 'paused' });

    // The child's progress is the same as the run's exit: the phases in order, then the exit with its status.
    const events = (await s.bridge.call('autonomy.events', { runId: RUN_ID, limit: 1000 })).events;
    expect(events.filter((event: any) => event.type === 'phase').map((event: any) => event.name))
      .toEqual(['waiting_for_runner', 'preflight', 'session', 'finished']);
    expect(events.at(-1)).toMatchObject({ type: 'exit', code: 130, status: 'canceled', stop: 'interrupted', sessionStatus: 'paused' });
    const log = await s.autonomyLog(RUN_ID);
    expect(log).toMatchObject({ done: true });
    expect(log.size).toBeGreaterThan(0);
    expect((await s.autonomyLog(RUN_ID, 0)).text).toBe(log.text);

    // The ledger is still while the session is paused, so each records page is checked against the status counts.
    const status = await s.getAutonomySession(project.id, sessionId);
    for (const resource of RESOURCES) {
      expect(await s.autonomyRecords(project.id, sessionId, { resource, offset: 0 }), resource)
        .toMatchObject({ resource, offset: 0, total: status.counts[resource], revision: status.revision });
    }
    await expect(s.autonomyRecords(project.id, sessionId, { resource: 'jobs', offset: 0, revision: status.revision + 1 }))
      .rejects.toMatchObject({ code: 'conflict', message: 'The session changed; reload from the first page' });

    const feedback = await s.autonomyFeedback(project.id, sessionId, { requestId: 'duke-feedback-1', message: 'Check the clamp boundary first.' });
    expect(feedback).toEqual({ status: 'recorded', seq: expect.any(Number) });
    expect(await s.autonomyFeedback(project.id, sessionId, { requestId: 'duke-feedback-1', message: 'Check the clamp boundary first.' })).toEqual(feedback);
    await expect(s.autonomyFeedback(project.id, sessionId, { requestId: 'duke-feedback-1', message: 'A different message.' }))
      .rejects.toMatchObject({ code: 'conflict' });
    expect(await s.getAutonomySession(project.id, sessionId)).toMatchObject({ pendingFeedback: 1 });
    expect(sha256(journal)).toBe(journalBefore);

    const resumed = await s.startAutonomy(project.id, { runId: RESUME_ID, backend: 'codex', sessionId });
    runs.push(RESUME_ID);
    expect(resumed).toMatchObject({ runId: RESUME_ID, mode: 'resume', sessionId, seconds: 3600, backend: 'codex', costCap: null, head });
    await until(s, RESUME_ID, run => run.phase === 'session');
    await vi.waitFor(() => expect(updates).toContainEqual(expect.objectContaining({ generation: 2, runId: RESUME_ID, sessionId, status: 'running' })),
      { timeout: 30000, interval: 100 });
    expect(await s.listAutonomy(project.id)).toMatchObject({ runs: [{ runId: RESUME_ID }, { runId: RUN_ID }], sessions: [{ sessionId }] });

    await s.cancelAutonomy(RESUME_ID);
    expect(await until(s, RESUME_ID, run => run.status === 'canceled', 120000))
      .toMatchObject({ status: 'canceled', exitCode: 130, sessionStatus: 'paused', sessionId });
    expect(await s.getAutonomySession(project.id, sessionId)).toMatchObject({ status: 'paused' });

    // No fake codex survives, and no labelled worker container remains.
    await vi.waitFor(() => {
      expect(() => execFileSync('pgrep', ['-f', 'fake-codex/codex'])).toThrow();
      expect(execFileSync('docker', ['--context', 'colima-mentat-runner', 'ps', '-aq', '--filter', 'label=org.hypertrial.mentat.worker'], { encoding: 'utf8' }).trim()).toBe('');
    }, { timeout: 60000, interval: 500 });

    // Nothing was published: the local origin holds only main, the source HEAD is unchanged, and the journal is untouched.
    expect(git(origin, 'for-each-ref', '--format=%(refname)')).toBe('refs/heads/main');
    expect(git(source, 'rev-parse', 'HEAD')).toBe(head);
    expect(sha256(journal)).toBe(journalBefore);
  }, 1500000);
});
