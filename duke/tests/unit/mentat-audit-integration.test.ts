import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DukeService } from '../../packages/server/src/service';
import { inTreeMentat } from '../../packages/server/src/bridge';
import type { CodexClient } from '../../packages/server/src/codex';
import type { OperationReceipt, ScopeManifest } from '@hypertrial/contracts';
import { enterTempHome } from './mentat-home';

// Gate A only: any attempt to start a model session fails the test.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

let service: DukeService | undefined, dir: string | undefined, source: string | undefined, leaveHome: (() => void) | undefined;
afterEach(() => {
  service?.close(); service = undefined;
  for (const path of [dir, source]) if (path) rmSync(path, { recursive: true, force: true });
  dir = undefined; source = undefined;
  leaveHome?.(); leaveHome = undefined;
});

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-C', cwd, '-c', 'user.name=Duke Test', '-c', 'user.email=duke-test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' }).trim();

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

// Needs the Docker runner (Colima). Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// The first run builds the python template image, which can take several minutes.
const bin = process.env.MENTAT_BIN || inTreeMentat;
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1')('Mentat audit integration (DUKE_DOCKER_TESTS=1)', () => {
  it('creates a python audit copy, saves its scope, approves it at Gate A and lists the entry', async () => {
    // The bridge child inherits HOME, so the Mentat queue must not land in the real home.
    leaveHome = enterTempHome();
    source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-src-')));
    makePythonRepo(source);
    const sourceHead = git(source, 'rev-parse', 'HEAD');
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-')));
    service = new DukeService({ dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient });
    const s = service;

    const project = await s.addProject(source);
    expect(project.path).toBe(source);

    const started = await s.createWorkspace(project.id, 'python');
    let receipt: OperationReceipt | undefined;
    await vi.waitFor(async () => {
      receipt = await s.operation(started.operationId);
      expect(['running', 'cancel_requested']).not.toContain(receipt.status);
    }, { timeout: 780000, interval: 2000 });
    expect(receipt, receipt?.error).toMatchObject({ kind: 'workspace.create', status: 'completed' });
    const created = receipt!.result as { workspaceId: string; sourceHead: string; head: string; imageId: string };
    expect(created).toMatchObject({ sourceHead, imageId: expect.stringMatching(/^sha256:/) });

    const listed = await s.listWorkspaces(project.id);
    expect(listed).toMatchObject({ creating: null, workspace: { workspaceId: created.workspaceId, sourceHead, template: 'python' } });

    // Each read below goes through a schema-validating service method, so a contract drift fails here rather than live.
    expect(await s.system()).toMatchObject({ codex: { login: expect.any(String) } });
    expect(await s.getWorkspaceScope(created.workspaceId)).toMatchObject({ status: 'empty' });
    expect(await s.listAudits(created.workspaceId)).toEqual({ audits: [] });

    const saved = await s.saveScope(created.workspaceId, { summary: SUMMARY, plan: PLAN, manifest: MANIFEST, requirements: [] });
    expect(saved, JSON.stringify(saved)).toMatchObject({ status: 'saved', committed: true, fas: { records: 6, areas: 6 } });
    expect(saved.revision).not.toBe(created.head);

    // Gate A refuses a scope without a dry run of its saved form, so the plan runs once here with the real runner.
    const dry = await s.scopeDryRun(created.workspaceId);
    let dryReceipt: OperationReceipt | undefined;
    await vi.waitFor(async () => {
      dryReceipt = await s.operation(dry.operationId);
      expect(['running', 'cancel_requested']).not.toContain(dryReceipt.status);
    }, { timeout: 780000, interval: 2000 });
    expect(dryReceipt, dryReceipt?.error).toMatchObject({ kind: 'scope.dryRun', status: 'completed', result: { workspaceId: created.workspaceId, passed: 1, failed: 0, incomplete: 0 } });

    const prepared = await s.prepareDecision({ kind: 'scope.approval', workspaceId: created.workspaceId });
    expect(prepared).toMatchObject({ kind: 'scope.approval', choice: 'approve' });
    // The Gate A subject digest is the one scope save reported.
    expect(prepared.subjectDigest).toBe(saved.subjectDigest);
    const committed = await s.commitDecision(prepared.requestId, prepared.token);
    expect(committed.entry).toMatchObject({ kind: 'scope.approval', choice: 'approve', requestId: prepared.requestId, subjectDigest: prepared.subjectDigest });

    expect(await s.getWorkspaceScope(created.workspaceId)).toMatchObject({ status: 'saved', approval: { status: 'approved' } });

    // decision.list is a bridge method with no Duke service wrapper, so the bridge is called directly.
    const journal = await s.bridge.call('decision.list', { kind: 'scope.approval' });
    expect(journal.entries).toEqual([committed.entry]);

    // Creating and approving a copy must leave the source repository untouched.
    expect(git(source, 'status', '--porcelain')).toBe('');
    expect(git(source, 'rev-parse', 'HEAD')).toBe(sourceHead);
  }, 900000);
});
