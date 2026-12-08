import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DukeService } from '../../packages/server/src/service';
import { inTreeMentat } from '../../packages/server/src/bridge';
import type { CodexClient } from '../../packages/server/src/codex';
import type { Project, Task } from '@hypertrial/contracts';
import { enterTempHome } from './mentat-home';

// Gate A only: Duke starts no model session. The fake codex on PATH answers the runtime probes.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

const fakeCodexDir = fileURLToPath(new URL('../fixtures/fake-codex', import.meta.url));

// The demo clamp contract (packages/server/src/demo.ts), with the claim statement as the only difference between A and B.
const CLAIM = 'clamp';
const STATEMENT_A = 'Map integer inputs to 0 through 2 and preserve values already in range.';
const STATEMENT_B = 'Map every integer input into 0 through 2 and keep values already in range.';
const contract = (statement: string) => ({
  version: 1,
  claims: [{ id: CLAIM, statement, assumptions: ['Inputs are integers from -3 through 3.'] }],
  formal: [{ id: 'clamp-model', claim: CLAIM, engine: 'z3', source: 'clamp.smt2', expected: 'unsat', counterexample: 'counterexample.smt2' }],
  behavior: [{ id: 'clamp-cli', claim: CLAIM, argv: ['/bin/sh', '{checks}/check.sh'], artifacts: ['counterexample.txt'] }],
  docker_image: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412',
});
const SMT = '(declare-const x Int)\n(assert (and (<= (- 3) x) (<= x 3)))\n(define-fun clamp ((n Int)) Int (ite (< n 0) 0 (ite (> n 2) 2 n)))\n';
const COUNTEREXAMPLE = '(assert (or (and (< x 0) (distinct (clamp x) 0)) (and (<= 0 x) (<= x 2) (distinct (clamp x) x)) (and (> x 2) (distinct (clamp x) 2))))\n';
const CHECK = 'set -eu\nfor input in -3 -2 -1 0 1 2 3; do\n case "$input" in -*) expected=0 ;; 3) expected=2 ;; *) expected=$input ;; esac\n actual=$(./clamp "$input") || exit 2\n if [ "$actual" != "$expected" ]; then\n printf "clamp %s returned %s, expected %s\\n" "$input" "$actual" "$expected" | tee "$MENTAT_ARTIFACTS_DIR/counterexample.txt"\n exit 1\n fi\ndone\n';
// The repaired implementation, so the baseline verification on A passes.
const CLAMP = '#!/bin/sh\nset -eu\nif [ "$1" -lt 0 ]; then\n printf "%s\\n" 0\nelif [ "$1" -gt 2 ]; then\n printf "%s\\n" 2\nelse\n printf "%s\\n" "$1"\nfi\n';
// Valid OpenSpec: one capability spec with one requirement and one scenario, which the importer reads as one claim.
const OPENSPEC = '# Clamp\n\n### Requirement: Clamp range\n\nThe clamp command SHALL map integer inputs into 0 through 2.\n\n#### Scenario: Negative input\n\n- **WHEN** the input is -1\n- **THEN** the output is 0\n';

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-C', cwd, '-c', 'user.name=Duke Test', '-c', 'user.email=duke-test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' }).trim();

function makeRepo(root: string) {
  mkdirSync(join(root, '.mentat'), { recursive: true }); mkdirSync(join(root, 'openspec', 'specs', 'x'), { recursive: true });
  writeFileSync(join(root, '.mentat', 'contract.json'), JSON.stringify(contract(STATEMENT_A), null, 2) + '\n');
  writeFileSync(join(root, '.mentat', 'clamp.smt2'), SMT);
  writeFileSync(join(root, '.mentat', 'counterexample.smt2'), COUNTEREXAMPLE);
  writeFileSync(join(root, '.mentat', 'check.sh'), CHECK);
  writeFileSync(join(root, 'clamp'), CLAMP, { mode: 0o755 });
  writeFileSync(join(root, 'openspec', 'specs', 'x', 'spec.md'), OPENSPEC);
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'Base A: clamp contract');
}

let service: DukeService | undefined, dir: string | undefined, leaveHome: (() => void) | undefined;
const scratch: string[] = [];
const savedPath = process.env.PATH;
afterEach(() => {
  service?.close(); service = undefined;
  leaveHome?.(); leaveHome = undefined;
  for (const path of [...scratch.splice(0), dir]) if (path) rmSync(path, { recursive: true, force: true });
  dir = undefined;
  if (savedPath === undefined) delete process.env.PATH; else process.env.PATH = savedPath;
});

// Needs the Docker runner (Colima) for the baseline verification. Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// Runs the in-tree Mentat build unless MENTAT_BIN overrides it; the bridge checks either one against the in-tree identity.
const bin = process.env.MENTAT_BIN || inTreeMentat;
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1' || !existsSync(bin))('Mentat M10 integration (DUKE_DOCKER_TESTS=1)', () => {
  it('reviews a contract change against the approved base, exports a passing baseline, and reports a flipped byte as a violation', async () => {
    // The bridge child inherits HOME, so the Mentat queue must not land in the real home.
    leaveHome = enterTempHome();
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-m10-')));
    process.env.PATH = `${fakeCodexDir}${delimiter}${savedPath ?? ''}`;

    const source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-m10-repo-')));
    scratch.push(source);
    makeRepo(source);
    const baseA = git(source, 'rev-parse', 'HEAD');

    const s = new DukeService({ dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient });
    service = s;
    const project = await s.addProject(source);
    expect(project.baseRevision).toBe(baseA);

    // 2. Approve A. The approval is the approved base that B is later compared against.
    const approval = await s.prepareDecision({ kind: 'contract.approval', projectId: project.id });
    expect(approval.subject).toMatchObject({ base: baseA });
    await s.commitDecision(approval.requestId, approval.token);

    // 3. The baseline runs on A, before B exists. Duke never moves a project's base backwards, so A has to come first.
    const baseline = await s.baseline(project.id);
    await vi.waitFor(() => expect(s.get<Task>('task', baseline.id)?.status).toBe('review'), { timeout: 600000, interval: 1000 });
    const verdict = s.get<Task>('task', baseline.id)!.assurance;
    expect(verdict, verdict.detail).toMatchObject({ status: 'pass', revision: baseA, freshness: 'current' });
    const runId = verdict.runId!;
    expect(runId).toBeTruthy();

    const exported = await s.exportTaskEvidence(baseline.id);
    expect(exported.verify, exported.verify.detail).toMatchObject({ status: 'pass', kind: 'run', id: runId });
    expect(exported.verify.checks.filter((check: { status: string }) => check.status !== 'pass')).toEqual([]);

    // The Duke route serves the export as a tar (index.ts publishExport). Pack it the same way, then extract it into an empty directory.
    const workdir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-m10-tar-')));
    scratch.push(workdir);
    const tarPath = join(workdir, 'bundle.tar'), extracted = join(workdir, 'extracted');
    mkdirSync(extracted);
    execFileSync('/usr/bin/tar', ['-cf', tarPath, '-C', exported.path, '.']);
    execFileSync('/usr/bin/tar', ['-xf', tarPath, '-C', extracted]);

    // The CLI checks the bundle alone, with no STATE. Exit 0 is a pass.
    const verifyBundle = (path: string) => spawnSync(bin, ['evidence', 'verify', path, '--json'], { encoding: 'utf8' });
    const clean = verifyBundle(extracted);
    expect(clean.status, clean.stdout + clean.stderr).toBe(0);
    expect(JSON.parse(clean.stdout)).toMatchObject({ status: 'pass' });

    // A passing run bundle holds no artifacts beyond its run manifest, so that copy is the run artifact to flip.
    // Flip the low bit of its first byte; the files check compares digests before it reads the content.
    const manifest = JSON.parse(readFileSync(join(extracted, 'manifest.json'), 'utf8')) as { files: { path: string }[] };
    const artifact = `runs/${runId}/manifest.json`;
    expect(manifest.files.map(file => file.path)).toContain(artifact);
    const target = join(extracted, artifact);
    const bytes = readFileSync(target);
    bytes[0] ^= 0x01;
    writeFileSync(target, bytes);

    const tampered = verifyBundle(extracted);
    expect(tampered.status, tampered.stdout).toBe(1);
    const report = JSON.parse(tampered.stdout) as { status: string; checks: { name: string; status: string }[] };
    expect(report).toMatchObject({ status: 'violation' });
    expect(report.checks.find(check => check.name === 'files')?.status).not.toBe('pass');

    // 4. Base B changes one claim. Duke moves a project to its branch tip when it refreshes the project, and readiness is the read that refreshes it.
    writeFileSync(join(source, '.mentat', 'contract.json'), JSON.stringify(contract(STATEMENT_B), null, 2) + '\n');
    git(source, 'add', '-A');
    git(source, 'commit', '-qm', 'Base B: change the clamp claim');
    const baseB = git(source, 'rev-parse', 'HEAD');
    await s.projectReadiness(project.id);
    expect(s.get<Project>('project', project.id)?.baseRevision).toBe(baseB);

    const changes = await s.contractChanges(project.id);
    expect(changes).toMatchObject({ base: baseB, delta: { against: baseA } });
    expect(Object.keys(changes.delta!.claims)).toEqual([CLAIM]);
    expect(changes.delta!.claims[CLAIM]).toEqual({
      before: expect.objectContaining({ statement: STATEMENT_A }),
      after: expect.objectContaining({ statement: STATEMENT_B }),
    });
    const draft = await s.openspecDraft(project.id);
    expect(draft).toMatchObject({ status: 'pass' });
    expect(draft.claims.length).toBeGreaterThan(0);
  }, 900000);
});
