import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { DukeService } from '../../packages/server/src/service';
import type { CodexClient } from '../../packages/server/src/codex';
import type { AuditSnapshot, OperationReceipt, ScopeManifest } from '@hypertrial/contracts';
import { enterTempHome, fakeMentat } from './mentat-home';

// Gate A only: any attempt to start a model session fails the test.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

let service: DukeService | undefined, dir: string | undefined, source: string | undefined, leaveHome: (() => void) | undefined;
let codexDir: string | undefined;
const audits: string[] = [];
const savedPath = process.env.PATH;
afterEach(async () => {
  // Cancel anything a failed test left running, so no audit child outlives the test.
  for (const id of audits.splice(0)) await service?.cancelAudit(id).catch(() => undefined);
  service?.close(); service = undefined;
  for (const path of [dir, source, codexDir]) if (path) rmSync(path, { recursive: true, force: true });
  dir = undefined; source = undefined; codexDir = undefined;
  leaveHome?.(); leaveHome = undefined;
  if (savedPath === undefined) delete process.env.PATH; else process.env.PATH = savedPath;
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

// The campaign test needs its rules to stay out of `pass`: a passing rule ends a campaign with "Every rule passes.",
// before the run cap. So its one check exits 1. Gate A only asks that a dry run was recorded, not that it passed.
const FAILING_PLAN = [['python3', '-c', 'raise SystemExit(1)']];
const FAILING_MANIFEST: ScopeManifest = { ...MANIFEST, obligations: MANIFEST.obligations.map(obligation => ({ ...obligation, checks: FAILING_PLAN })) };

// The python template copies pyproject.toml and uv.lock and runs `uv sync --locked`, so the lock must match.
const PYPROJECT = '[project]\nname = "clamp-demo"\nversion = "0.1.0"\nrequires-python = ">=3.10"\ndependencies = []\n';
const UV_LOCK = 'version = 1\nrevision = 3\nrequires-python = ">=3.10"\n\n[[package]]\nname = "clamp-demo"\nversion = "0.1.0"\nsource = { virtual = "." }\n';

// Audit IDs are 32 lowercase hex. RUN_4 is refused at the cap, so it never exists.
const RUN_1 = '9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b';
const RUN_2 = '0123456789abcdef0123456789abcdef';
const RUN_3 = 'fedcba9876543210fedcba9876543210';
const RUN_4 = '2a7e5d9c1f4b4e8a9c3d6b0f7e1a5c28';
const UNKNOWN = '0'.repeat(32);

// A stand-in Codex that completes each run at once with an empty valid answer. It answers the same probes as the
// Codex CLI, and nothing reaches a model. The same answers as tests/test_h3_integration.py.
const FAKE_CODEX = `const fs = require('node:fs');
const argv = process.argv.slice(2);
const FEATURES = ['shell_tool', 'unified_exec', 'apps', 'browser_use', 'computer_use', 'multi_agent', 'code_mode', 'code_mode_host'];
const EMPTY = { schema_version: 1, decision: 'accept', summary: 'Nothing to add.', requirements: [], claims: [], findings: [], verification_requests: [], defects: [], changes: [] };
const is = (...args) => args.length === argv.length && args.every((arg, i) => arg === argv[i]);
if (is('--version')) console.log('codex-cli 0.174.0');
else if (is('login', 'status')) console.log('Logged in using ChatGPT');
else if (is('exec', '--help')) console.log('--ignore-user-config --disable');
else if (is('features', 'list')) for (const name of FEATURES) console.log(name + '  stable  false');
else {
  fs.writeFileSync(argv[argv.indexOf('--output-last-message') + 1], JSON.stringify(EMPTY));
  const usage = { input_tokens: 100, cached_input_tokens: 0, cache_write_input_tokens: 0, output_tokens: 5, reasoning_output_tokens: 0 };
  for (const event of [{ type: 'thread.started', thread_id: 'fake-thread' }, { type: 'turn.started' }, { type: 'turn.completed', usage }]) console.log(JSON.stringify(event));
}
`;

// Writes the stand-in Codex into a new temp directory, as an executable named codex, and returns that directory.
function writeFakeCodex(): string {
  const bin = realpathSync(mkdtempSync(join(tmpdir(), 'duke-campaign-codex-')));
  const script = join(bin, 'codex.cjs');
  writeFileSync(script, FAKE_CODEX);
  writeFileSync(join(bin, 'codex'), `#!/bin/sh\nexec "${process.execPath}" "${script}" "$@"\n`, { mode: 0o755 });
  return bin;
}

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

// An audit's snapshot once it reaches a terminal status. Each run is bounded by its own time limit.
async function finished(s: DukeService, aid: string): Promise<AuditSnapshot> {
  let snapshot: AuditSnapshot | undefined;
  await vi.waitFor(async () => {
    snapshot = await s.getAudit(aid);
    expect(['completed', 'failed', 'canceled', 'interrupted']).toContain(snapshot.status);
  }, { timeout: 1200000, interval: 2000 });
  return snapshot!;
}

// Leaves every rule of a completed run undecided, which counts as decided for Run Again. The rules are the approved
// obligations.
async function decideEveryRule(s: DukeService, aid: string) {
  for (const { id } of MANIFEST.obligations) {
    const prepared = await s.prepareDecision({ kind: 'rule.decision', auditId: aid, obligationId: id, action: 'unresolved' });
    expect(await s.commitDecision(prepared.requestId, prepared.token)).toMatchObject({ entry: { kind: 'rule.decision', choice: 'unresolved' } });
  }
}

// Needs the Docker runner (Colima). Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// The first run builds the python template image, which can take several minutes.
const bin = fakeMentat;
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1')('Mentat audit integration (DUKE_DOCKER_TESTS=1)', () => {
  it('creates a python audit copy, saves its scope, approves it at Gate A and lists the entry', async () => {
    // The bridge child inherits HOME, so the Mentat queue must not land in the real home.
    leaveHome = enterTempHome();
    source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-src-')));
    makePythonRepo(source);
    const sourceHead = git(source, 'rev-parse', 'HEAD');
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-audit-')));
    service = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient });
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

  it('runs a campaign through Run Again to its run cap, and refuses a fourth run through the real bridge', async () => {
    leaveHome = enterTempHome();
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-campaign-')));
    codexDir = writeFakeCodex();
    process.env.PATH = `${codexDir}${delimiter}${savedPath ?? ''}`;
    source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-campaign-src-')));
    makePythonRepo(source);
    service = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient });
    const s = service;

    // Workspace, scope and Gate A, through the service.
    const project = await s.addProject(source);
    const started = await s.createWorkspace(project.id, 'python');
    const { workspaceId } = (await settled(() => s.operation(started.operationId))).result as { workspaceId: string };
    const saved = await s.saveScope(workspaceId, { summary: SUMMARY, plan: FAILING_PLAN, manifest: FAILING_MANIFEST, requirements: [] });
    expect(saved).toMatchObject({ status: 'saved', committed: true });
    const dry = await s.scopeDryRun(workspaceId);
    await settled(() => s.operation(dry.operationId));
    const prepared = await s.prepareDecision({ kind: 'scope.approval', workspaceId });
    const approved = await s.commitDecision(prepared.requestId, prepared.token);
    // The campaign is the approval's subject digest, so campaign.get finds it with no runs yet.
    const campaignId = approved.entry.subjectDigest;
    expect(campaignId).toBe(saved.subjectDigest);
    expect(await s.getCampaign(campaignId)).toMatchObject({ campaignId, workspaceId, cap: 3, runs: [], stop: null, again: { allowed: false, from: null } });

    // A Run Again from an audit that does not exist is refused by Mentat before anything is written.
    await expect(s.startAudit({ auditId: RUN_1, workspaceId, againOf: UNKNOWN })).rejects.toMatchObject({ code: 'not_found', message: 'Audit not found' });
    await expect(s.getAudit(RUN_1)).rejects.toMatchObject({ code: 'not_found' });

    // Run 1 is the campaign's first audit. Its check fails, so the run completes with its rule not passing.
    audits.push(RUN_1);
    const first = await s.startAudit({ auditId: RUN_1, workspaceId, backend: 'codex', seconds: 900 });
    expect(first).toMatchObject({ auditId: RUN_1, workspaceId, campaignId, run: 1, againOf: null });
    expect(await finished(s, RUN_1)).toMatchObject({ status: 'completed', exitCode: 0, campaignId, run: 1, againOf: null });
    // A run without a reviewed FAS has a null checkpoint, and its result still parses.
    expect(await s.getAuditResult(RUN_1)).toMatchObject({ auditId: RUN_1, checkpoint: null, run: 1 });

    // Run Again waits for the Owner's decision on every rule of run 1.
    await expect(s.runAgain(RUN_1, { auditId: RUN_2 })).rejects.toMatchObject({ code: 'conflict', message: 'Decide every rule of run 1 before running again.' });
    await decideEveryRule(s, RUN_1);
    expect(await s.getCampaign(campaignId)).toMatchObject({ stop: null, again: { allowed: true, from: RUN_1 } });

    // Run 2 is Run Again from run 1. It inherits the time limit, and its receipt names the campaign and its parent.
    audits.push(RUN_2);
    const second = await s.runAgain(RUN_1, { auditId: RUN_2 });
    expect(second).toMatchObject({ auditId: RUN_2, workspaceId, campaignId, run: 2, againOf: RUN_1, seconds: 900 });
    expect(await finished(s, RUN_2)).toMatchObject({ status: 'completed', exitCode: 0, campaignId, run: 2, againOf: RUN_1, seconds: 900 });
    await decideEveryRule(s, RUN_2);

    // Run 3 is the last run the cap allows.
    audits.push(RUN_3);
    expect(await s.runAgain(RUN_2, { auditId: RUN_3 })).toMatchObject({ campaignId, run: 3, againOf: RUN_2 });
    expect(await finished(s, RUN_3)).toMatchObject({ status: 'completed', exitCode: 0, campaignId, run: 3, againOf: RUN_2 });
    await decideEveryRule(s, RUN_3);

    // With three completed runs, Run Again from run 3 is refused with the cap message, and writes no audit.
    await expect(s.runAgain(RUN_3, { auditId: RUN_4 })).rejects.toMatchObject({ code: 'conflict', message: 'Campaign finished: Three runs reached.' });
    await expect(s.getAudit(RUN_4)).rejects.toMatchObject({ code: 'not_found' });

    // campaign.get reports the three runs in order, none passing, and the run cap as the stop.
    const campaign = await s.getCampaign(campaignId);
    expect(campaign.runs.map(run => [run.auditId, run.run, run.againOf, run.status, run.passed])).toEqual([
      [RUN_1, 1, null, 'completed', false],
      [RUN_2, 2, RUN_1, 'completed', false],
      [RUN_3, 3, RUN_2, 'completed', false],
    ]);
    expect(campaign).toMatchObject({
      stop: { reason: 'run_cap', detail: 'Three runs reached.' },
      again: { allowed: false, from: RUN_3, detail: 'Campaign finished: Three runs reached.' },
    });
  }, 2400000);
});
