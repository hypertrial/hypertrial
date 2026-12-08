import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DukeService } from '../../packages/server/src/service';
import { inTreeMentat, type MentatError } from '../../packages/server/src/bridge';
import type { CodexClient } from '../../packages/server/src/codex';
import type { CohortResult, OperationReceipt, ScopeManifest } from '@hypertrial/contracts';

// No model call may start: the responses backend is refused before any run, and Codex is never reached.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

// Read once, before any test changes HOME. The runner's Colima profile and Docker context live under it.
const realHome = homedir();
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

const COHORT = '7e1a0c3b5d9f4e2a8b6c1d0e9f8a7b6c';
// Slots are in ascending hex order, which is the order cohort.import reports them. Each body is one line of app.py.
const CASES = [
  { slot: 'c1a0e5d4', id: 'clamp-c01', body: 'max(value, 0.0)', summary: 'use a float zero' },
  { slot: 'd2b1f6e5', id: 'clamp-c02', body: 'max(0, value)', summary: 'swap the arguments' },
  { slot: 'e3c2a7f6', id: 'clamp-c03', body: 'value if value > 0 else 0', summary: 'branch on the sign' },
];
const CASE_IDS = CASES.map(item => item.id);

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

// The cohort folder: control/ is a clone of the source, and each hex slot is a clone with a one-line patch whose
// commit message names the evaluator case. The case IDs live only in commit history, never in a file.
function makeCohortFolder(source: string, folder: string) {
  mkdirSync(folder);
  execFileSync('git', ['clone', '-q', source, join(folder, 'control')]);
  for (const item of CASES) {
    const clone = join(folder, item.slot);
    execFileSync('git', ['clone', '-q', source, clone]);
    writeFileSync(join(clone, 'src', 'app.py'), `def clamp(value):\n    return ${item.body}\n`);
    git(clone, 'add', '-A');
    git(clone, 'commit', '-qm', `${item.id}: ${item.summary}`);
  }
}

// A temporary HOME keeps Mentat's per-user state out of the real ~/Library. The runner's Colima profile is linked in
// from the real home, because the bridge child's env is fixed to HOME. Under this HOME the Keychain lookup finds no
// OpenAI key, which is the precondition for the refused responses start.
// Colima builds its socket path from HOME, and a Docker context keeps the absolute path it was created with. A linked
// .docker would therefore fail Mentat's drift check under a temp HOME. The contexts are copied with that path rewritten
// to this HOME's link to the same runner socket; every other .docker entry stays a link to the real one.
function linkRunnerState(root: string) {
  if (existsSync(join(realHome, '.colima'))) symlinkSync(join(realHome, '.colima'), join(root, '.colima'));
  mkdirSync(join(root, '.docker'));
  for (const name of readdirSync(join(realHome, '.docker'))) {
    if (name !== 'contexts') symlinkSync(join(realHome, '.docker', name), join(root, '.docker', name));
  }
  copyContexts(join(realHome, '.docker', 'contexts'), join(root, '.docker', 'contexts'), root);
}
function copyContexts(from: string, to: string, root: string) {
  mkdirSync(to);
  for (const entry of readdirSync(from, { withFileTypes: true })) {
    const source = join(from, entry.name), target = join(to, entry.name);
    if (entry.isDirectory()) copyContexts(source, target, root);
    else if (entry.name === 'meta.json') writeFileSync(target, readFileSync(source, 'utf8').replaceAll(`unix://${realHome}/.colima/`, `unix://${root}/.colima/`));
    else copyFileSync(source, target);
  }
}
// Links are removed before the temp tree is deleted, so cleanup can never reach the real state through them.
function unlinkRunnerState(root: string) {
  const dockerDir = join(root, '.docker');
  const dockerEntries = existsSync(dockerDir) ? readdirSync(dockerDir).map(name => join(dockerDir, name)) : [];
  for (const path of [join(root, '.colima'), ...dockerEntries]) {
    try { if (lstatSync(path).isSymbolicLink()) unlinkSync(path); } catch { /* absent */ }
  }
}

let service: DukeService | undefined, dir: string | undefined, home: string | undefined;
const scratch: string[] = [];
const savedEnv = { HOME: process.env.HOME, PATH: process.env.PATH };
afterEach(() => {
  service?.close(); service = undefined;
  if (home) unlinkRunnerState(home);
  for (const path of [...scratch.splice(0), dir, home]) if (path) rmSync(path, { recursive: true, force: true });
  dir = undefined; home = undefined;
  for (const key of ['HOME', 'PATH'] as const) { if (savedEnv[key] === undefined) delete process.env[key]; else process.env[key] = savedEnv[key]; }
});

// Each workflow step runs to completion before the next starts, as Duke's own runner operations do.
async function settled(read: () => Promise<OperationReceipt>, received: string[]): Promise<OperationReceipt> {
  let receipt: OperationReceipt | undefined;
  await vi.waitFor(async () => {
    receipt = await read();
    expect(['running', 'cancel_requested']).not.toContain(receipt.status);
  }, { timeout: 780000, interval: 2000 });
  expect(receipt, receipt?.error).toMatchObject({ status: 'completed' });
  received.push(JSON.stringify(receipt));
  return receipt!;
}

// Every file under root, as bytes. Used to scan the exported bundle the same way the database files are scanned.
function filesUnder(root: string): Buffer[] {
  return readdirSync(root, { withFileTypes: true }).flatMap(entry => {
    const path = join(root, entry.name);
    return entry.isDirectory() ? filesUnder(path) : [readFileSync(path)];
  });
}

// Needs the Docker runner (Colima). Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// Runs the in-tree Mentat build unless MENTAT_BIN overrides it; the bridge checks either one against the in-tree identity.
const bin = process.env.MENTAT_BIN || inTreeMentat;
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1' || !existsSync(bin))('Mentat cohort integration (DUKE_DOCKER_TESTS=1)', () => {
  it('imports a cohort, lists and gets it, refuses a responses start without a key, exports and verifies it, and leaks no case ID', async () => {
    // Short on purpose: Colima's Docker socket lives under HOME, and a macOS Unix socket path is limited to 104 bytes.
    home = realpathSync(mkdtempSync(join('/tmp', 'duke-cohort-home-')));
    linkRunnerState(home);
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-cohort-')));
    process.env.HOME = home;
    process.env.PATH = `${fakeCodexDir}${delimiter}${savedEnv.PATH ?? ''}`;

    // Every value Duke returns, and every reply it gets from Mentat or a refusal, is recorded for the leak test.
    const received: string[] = [];
    const recorded = <T>(value: T): T => { received.push(JSON.stringify(value)); return value; };

    const source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-cohort-src-')));
    scratch.push(source);
    makePythonRepo(source);
    const sourceHead = git(source, 'rev-parse', 'HEAD');

    const s = new DukeService({ dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient });
    service = s;
    const call = s.bridge.call.bind(s.bridge);
    s.bridge.call = async (method, params) => {
      try { return recorded(await call(method, params)); } catch (error) { received.push((error as Error).message); throw error; }
    };

    // 1. A python workspace with its scope saved, dry-run and approved at Gate A.
    const project = recorded(await s.addProject(source));
    const started = await s.createWorkspace(project.id, 'python');
    const { workspaceId } = (await settled(() => s.operation(started.operationId), received)).result as { workspaceId: string };
    const saved = recorded(await s.saveScope(workspaceId, { summary: SUMMARY, plan: PLAN, manifest: MANIFEST, requirements: [] }));
    expect(saved).toMatchObject({ status: 'saved', committed: true });
    const dry = await s.scopeDryRun(workspaceId);
    await settled(() => s.operation(dry.operationId), received);
    const prepared = await s.prepareDecision({ kind: 'scope.approval', workspaceId });
    await s.commitDecision(prepared.requestId, prepared.token);
    expect(await s.getWorkspaceScope(workspaceId)).toMatchObject({ status: 'saved', approval: { status: 'approved' } });

    // 2. The cohort folder, built from the source repository. Creating it must not touch the source.
    const cohortRoot = realpathSync(mkdtempSync(join(tmpdir(), 'duke-cohort-folder-')));
    scratch.push(cohortRoot);
    const folder = join(cohortRoot, 'cohort');
    makeCohortFolder(source, folder);
    expect(git(source, 'status', '--porcelain')).toBe('');
    expect(git(source, 'rev-parse', 'HEAD')).toBe(sourceHead);
    // Each case ID is in the cohort's history, so the leak test below cannot pass by looking at nothing.
    for (const item of CASES) expect(git(join(folder, item.slot), 'log', '-1', '--format=%s')).toContain(item.id);

    // 3. cohort.import, cohort.list and cohort.get.
    const imported: CohortResult = recorded(await s.importCohort({ cohortId: COHORT, workspaceId, folder }));
    expect(imported).toMatchObject({
      cohortId: COHORT, workspaceId, folder, status: 'imported', start: null, stop: null,
      deviations: [{ kind: 'source_revision_replaced' }],
    });
    expect(imported.cases.map(item => item.slot)).toEqual(['control', ...CASES.map(item => item.slot)]);
    expect(imported.cases.every(item => item.status === 'not_started' && item.auditId === null && item.rules.length === 0)).toBe(true);
    // Each recorded revision is the commit the folder holds, and the control is the source HEAD.
    for (const item of imported.cases) expect(item.revision).toBe(git(join(folder, item.slot), 'rev-parse', 'HEAD'));
    expect(imported.cases[0].revision).toBe(sourceHead);
    expect(new Set(imported.cases.map(item => item.revision)).size).toBe(imported.cases.length);

    expect(recorded(await s.listCohorts(workspaceId))).toEqual({ cohorts: [{ cohortId: COHORT, createdAt: imported.createdAt, status: 'imported', cases: imported.cases.length }] });
    expect(await s.getCohort(COHORT)).toEqual(imported);

    // 4. cohort.start with the responses backend and no key: refused, and the cohort stays imported.
    const refusal = await s.startCohort(COHORT, { backend: 'responses' }).then(() => undefined, (error: MentatError) => error);
    expect(refusal, 'a responses start with no key must be refused').toBeDefined();
    expect(refusal).toMatchObject({ code: 'invalid_request', message: 'Set the OpenAI API key in Setup' });
    received.push(refusal!.message);
    expect(await s.getCohort(COHORT)).toEqual(imported);

    // 5. evidence.export and evidence.verify for the cohort, through the service.
    const exported = recorded(await s.exportEvidence({ cohortId: COHORT }));
    expect(exported.path.startsWith(join(dir, 'exports') + '/')).toBe(true);
    expect(exported.verify).toMatchObject({ status: 'pass', kind: 'cohort', id: COHORT, counts: { audits: 0 } });
    expect(exported.verify.checks.map((check: { name: string }) => check.name)).toEqual(['files', 'journal', 'approved_scope', 'gate_b', 'inputs', 'deviations']);
    expect(exported.verify.checks.filter((check: { status: string }) => check.status !== 'pass')).toEqual([]);

    // 6. Leak test. Duke's database and its WAL are read as bytes while the service still holds them open.
    const sqlitePath = join(dir, 'duke.sqlite'), walPath = `${sqlitePath}-wal`;
    expect(existsSync(walPath), 'the WAL file must exist while the database is open').toBe(true);
    const sqlite = readFileSync(sqlitePath), wal = readFileSync(walPath);
    // A positive control: the scan sees real Duke records, so a clean result is not an empty read.
    expect(Buffer.concat([sqlite, wal]).includes(Buffer.from(project.path))).toBe(true);
    // The exported bundle is served to the browser, so it is scanned too.
    const bundle = Buffer.concat(filesUnder(exported.path));

    const leaks = (bytes: Buffer) => CASE_IDS.filter(id => bytes.includes(id));
    expect({
      sqlite: leaks(sqlite), wal: leaks(wal), bundle: leaks(bundle), responses: leaks(Buffer.from(received.join('\n'))),
    }).toEqual({ sqlite: [], wal: [], bundle: [], responses: [] });
  }, 900000);
});
