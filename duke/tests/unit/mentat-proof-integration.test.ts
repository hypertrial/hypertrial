import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DukeService } from '../../packages/server/src/service';
import { inTreeMentat } from '../../packages/server/src/bridge';
import type { CodexClient } from '../../packages/server/src/codex';
import type { Task } from '@hypertrial/contracts';
import { enterTempHome } from './mentat-home';

// Gate A only: Duke starts no model session. The fake codex on PATH answers the runtime probes.
class NoModelCodex {
  static async inspect(): Promise<never> { throw new Error('This test makes no model calls.'); }
  constructor() { throw new Error('This test makes no model calls.'); }
}

const fakeCodexDir = fileURLToPath(new URL('../fixtures/fake-codex', import.meta.url));
const ALPINE = 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412';

// The approved source: two lean-comparator targets, each a theorem with a proof hole the submission fills.
const APPROVED = `import Init
namespace Proof
def relay (n : Nat) : Nat := n
theorem first (n : Nat) : relay n = relay n := by sorry
theorem second (n : Nat) : n = n := by sorry
end Proof
`;
const VALID = APPROVED.replace('theorem first (n : Nat) : relay n = relay n := by sorry', 'theorem first (n : Nat) : relay n = relay n := by rfl');
const VALID_SECOND = APPROVED.replace('theorem second (n : Nat) : n = n := by sorry', 'theorem second (n : Nat) : n = n := by rfl');
const target = (name: string) => ({ id: name, claim: 'claim', engine: 'lean-comparator', source: 'proof.lean', theorem: `Proof.${name}`, allowed_imports: ['Init'], permitted_axioms: [] });
const CONTRACT = {
  version: 1,
  claims: [{ id: 'claim', statement: 'The first theorem holds.', assumptions: [] }],
  formal: [target('first'), target('second')],
  behavior: [{ id: 'behavior', claim: 'claim', argv: ['/bin/sh', '{checks}/check.sh'] }],
  docker_image: ALPINE,
};

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-C', cwd, '-c', 'user.name=Duke Test', '-c', 'user.email=duke-test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' }).trim();

function makeRepo(root: string) {
  mkdirSync(join(root, '.mentat'), { recursive: true });
  writeFileSync(join(root, '.mentat', 'contract.json'), JSON.stringify(CONTRACT, null, 2) + '\n');
  writeFileSync(join(root, '.mentat', 'proof.lean'), APPROVED);
  writeFileSync(join(root, '.mentat', 'check.sh'), 'exit 0\n');
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'Base: lean-comparator contract');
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

// Needs the Docker runner (Colima) and builds the Lean image unless it is current. Opt in with DUKE_DOCKER_TESTS=1; hosted CI and verify-fast never set it.
// Runs the in-tree Mentat build unless MENTAT_BIN overrides it; the bridge checks either one against the in-tree identity.
const bin = process.env.MENTAT_BIN || inTreeMentat;
describe.skipIf(process.env.DUKE_DOCKER_TESTS !== '1' || !existsSync(bin))('Mentat M11 proof integration (DUKE_DOCKER_TESTS=1)', () => {
  it('builds the Lean image, prepares a campaign, checks a submission and verifies with the campaign', async () => {
    // The bridge child inherits HOME, so the Mentat queue must not land in the real home.
    leaveHome = enterTempHome();
    dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-m11-')));
    process.env.PATH = `${fakeCodexDir}${delimiter}${savedPath ?? ''}`;

    const source = realpathSync(mkdtempSync(join(tmpdir(), 'duke-m11-repo-')));
    scratch.push(source);
    makeRepo(source);
    const base = git(source, 'rev-parse', 'HEAD');

    const s = new DukeService({ dataDir: dir, mentatBin: bin, codex: NoModelCodex as unknown as typeof CodexClient });
    service = s;
    const project = await s.addProject(source);
    expect(project.baseRevision).toBe(base);
    const approval = await s.prepareDecision({ kind: 'contract.approval', projectId: project.id });
    await s.commitDecision(approval.requestId, approval.token);

    // Setup does not poll the Lean image, so the change event on the build's completion is what refreshes it.
    const events: string[] = [];
    const receipt = (s as unknown as { receipt(id: string): Promise<{ status: string }> }).receipt.bind(s);
    vi.spyOn(s as unknown as { receipt(id: string): Promise<unknown> }, 'receipt').mockImplementation(async (id: string) => {
      const value = await receipt(id);
      events.push(`receipt:${value.status}`);
      return value;
    });
    s.subscribe(() => events.push('change'));
    // Waits until the operation leaves running, so a failed or incomplete operation is reported at once, with its status.
    const settled = async (operationId: string) => {
      await vi.waitFor(async () => expect((await s.operation(operationId)).status).not.toBe('running'), { timeout: 1800000, interval: 1000 });
      return s.operation(operationId);
    };

    // 1. The Lean image: system.status reports its ID once the build completes, and Duke announces the completion.
    const image = await s.buildLeanImage();
    await vi.waitFor(() => expect(events).toContain('receipt:completed'), { timeout: 1800000, interval: 1000 });
    const completed = events.indexOf('receipt:completed');
    await vi.waitFor(() => expect(events.slice(completed + 1)).toContain('change'), { timeout: 10000, interval: 100 });
    const status = await s.system();
    expect(status.lean).toMatchObject({ version: '4.35.0', next: 'none', imageId: expect.stringMatching(/^sha256:[0-9a-f]{64}$/) });
    expect(await s.operation(image.operationId)).toMatchObject({ kind: 'proof.image.build', status: 'completed' });

    // 2. Prepare: the approved targets become a campaign and a task folder.
    // Verify is fail-closed: every declared lean-comparator target needs a checked campaign.
    const prepare = await s.prepareProof(project.id, { revision: base, targets: ['first', 'second'] });
    expect(await settled(prepare.operationId)).toMatchObject({ status: 'completed' });
    const prepared = (await s.operation(prepare.operationId)).result as { campaign_id: string; targets: string[]; task_directory: string };
    expect(prepared).toMatchObject({ targets: ['first', 'second'] });
    const campaignId = prepared.campaign_id;
    expect(await s.listProofs(project.id)).toMatchObject({ campaigns: [expect.objectContaining({ campaignId, status: 'open' })] });

    // 3. Check: a valid submission for each target is accepted, and the campaign records the attempt.
    const submission = join(dir, 'submission');
    mkdirSync(join(submission, 'first'), { recursive: true });
    writeFileSync(join(submission, 'first', 'Solution.lean'), VALID);
    mkdirSync(join(submission, 'second'), { recursive: true });
    writeFileSync(join(submission, 'second', 'Solution.lean'), VALID_SECOND);
    const check = await s.checkProof(campaignId, { submission });
    expect(await settled(check.operationId)).toMatchObject({ status: 'completed' });
    expect((await s.operation(check.operationId)).result).toMatchObject({ status: 'pass', targets: [expect.objectContaining({ id: 'first', status: 'accepted' }), expect.objectContaining({ id: 'second', status: 'accepted' })] });
    expect(await s.getProof(campaignId)).toMatchObject({ campaignId, checker: { current: true, imageId: status.lean.imageId } });

    // 4. Verify with the campaign: a baseline task on the base commit runs the approved checks and reads the campaign's proof.
    const baseline = await s.baseline(project.id);
    await vi.waitFor(() => expect(s.get<Task>('task', baseline.id)?.status).toBe('review'), { timeout: 600000, interval: 1000 });
    const verified = await s.verify(baseline.id, false, [campaignId]);
    expect(verified.id).toBe(baseline.id);
    await vi.waitFor(() => expect(s.get<Task>('task', baseline.id)?.assurance).toMatchObject({ status: 'pass', freshness: 'current' }), { timeout: 900000, interval: 1000 });
    expect(s.get<Task>('task', baseline.id)!.assurance.runId).toBeTruthy();
  }, 2700000);
});
