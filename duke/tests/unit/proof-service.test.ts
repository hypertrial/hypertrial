import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EventEmitter } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { proofGetParamsSchema, proofListParamsSchema, proofPrepareParamsSchema, verificationStartParamsSchema } from '../../packages/contracts/src/index';
import { DukeService } from '../../packages/server/src/service';
import { type MentatBridge } from '../../packages/server/src/bridge';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const repo = '/Users/example/application', projectId = 'project-1';
const base = examples.proofPrepareRequest.params.base, revision = examples.proofPrepareRequest.params.revision;
const campaignId = examples.proofPrepared.campaign_id, otherCampaignId = '0e6f2a9b4c1d4e7f8a3b5c6d7e8f9a0b';
const digest = 'b'.repeat(64);
const imageOp = '11111111-1111-4111-8111-111111111111', prepareOp = '22222222-2222-4222-8222-222222222222', checkOp = '33333333-3333-4333-8333-333333333333';

const dirs: string[] = [], services: DukeService[] = [];
afterEach(() => { services.splice(0).forEach(s => s.close()); dirs.splice(0).forEach(d => rmSync(d, { recursive: true, force: true })); });

// A stand-in bridge that answers the M11 methods from the committed fixture. Operation receipts are set per test.
class Bridge extends EventEmitter {
  calls: { method: string; params: any }[] = []; receipts = new Map<string, any>();
  async call(method: string, params: any = {}) {
    if (method === 'queue.list') return { entries: [] };
    this.calls.push({ method, params });
    if (method === 'initialize') return { protocol: 2, instanceId: 'test', mentat: { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64), codex: '0.174.0' } };
    if (method === 'project.inspect') return { status: 'approved', digest, claims: [] };
    if (method === 'proof.image.build' || method === 'proof.prepare' || method === 'proof.check' || method === 'verification.start') return { operationId: params.operationId };
    if (method === 'proof.get') return examples.proofGet;
    if (method === 'proof.list') return examples.proofList;
    if (method === 'operation.get') { const receipt = this.receipts.get(params.operationId); if (!receipt) throw new Error(`Unexpected operation ${params.operationId}`); return receipt; }
    if (method === 'verification.cancel') { const receipt = this.receipts.get(params.operationId); receipt.status = 'cancel_requested'; return { ...receipt }; }
    throw new Error(`Unexpected bridge call ${method}`);
  }
  close() {}
}

function setup() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'duke-proof-'))); dirs.push(dir);
  const bridge = new Bridge();
  const s = new DukeService({ claude: fakeClaude, dataDir: dir, mentatBin: '/missing', bridge: bridge as unknown as MentatBridge });
  services.push(s);
  s.put('project', projectId, { id: projectId, name: 'application', path: repo, branch: 'main', baseRevision: base, createdAt: '2026-12-08T09:00:00+00:00', contract: { status: 'approved', digest, claims: [] } });
  return { s, bridge, dir };
}

const receipt = (operationId: string, kind: string, status: string, result?: unknown) => ({ operationId, kind, status, ...(result === undefined ? {} : { result }) });

describe('M11 proof service', () => {
  it('forwards the exact proof params, with the project repository and base', async () => {
    const { s, bridge, dir } = setup();
    await expect(s.buildLeanImage()).resolves.toEqual({ operationId: expect.any(String) });
    const image = bridge.calls.at(-1)!;
    expect(image).toEqual({ method: 'proof.image.build', params: { operationId: image.params.operationId } });
    expect(Object.keys(image.params)).toEqual(['operationId']);

    await s.prepareProof(projectId, { revision, targets: ['offers.capacity-proof', 'offers.fee-proof'] });
    const prepare = bridge.calls.at(-1)!;
    expect(prepare.method).toBe('proof.prepare');
    expect(prepare.params).toEqual({ operationId: expect.any(String), repo, base, revision, out: expect.any(String), targets: ['offers.capacity-proof', 'offers.fee-proof'] });
    // Duke picks the task folder: a fresh UUID under dataDir/proof-tasks, created before Mentat is asked to write into it.
    expect(dirname(prepare.params.out)).toBe(join(dir, 'proof-tasks'));
    expect(prepare.params.out).toMatch(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
    expect(existsSync(join(dir, 'proof-tasks'))).toBe(true);

    await s.prepareProof(projectId, { revision });
    expect(bridge.calls.at(-1)!.params.targets).toBeUndefined();

    await s.checkProof(campaignId, { submission: '/Users/example/submission' });
    expect(bridge.calls.at(-1)).toEqual({ method: 'proof.check', params: { operationId: expect.any(String), campaignId, submission: '/Users/example/submission' } });

    await expect(s.getProof(campaignId)).resolves.toEqual(examples.proofGet);
    expect(bridge.calls.at(-1)).toEqual({ method: 'proof.get', params: { campaignId } });

    await expect(s.listProofs(projectId)).resolves.toEqual(examples.proofList);
    expect(bridge.calls.at(-1)).toEqual({ method: 'proof.list', params: { repo, base, revision: undefined } });
    await s.listProofs(projectId, revision);
    expect(bridge.calls.at(-1)!.params).toEqual({ repo, base, revision });
  });

  it('parses each completed proof receipt by its kind and reports a receipt that fails its schema as incomplete', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(imageOp, receipt(imageOp, 'proof.image.build', 'completed', examples.leanImageBuilt));
    bridge.receipts.set(prepareOp, receipt(prepareOp, 'proof.prepare', 'completed', examples.proofPrepared));
    bridge.receipts.set(checkOp, receipt(checkOp, 'proof.check', 'completed', examples.proofCheckAccepted));
    await expect(s.operation(imageOp)).resolves.toMatchObject({ kind: 'proof.image.build', result: examples.leanImageBuilt });
    await expect(s.operation(prepareOp)).resolves.toMatchObject({ kind: 'proof.prepare', result: examples.proofPrepared });
    await expect(s.operation(checkOp)).resolves.toMatchObject({ kind: 'proof.check', result: examples.proofCheckAccepted });

    // A check whose status disagrees with its targets is refused by the contract, so it is shown as incomplete.
    const mismatched = { ...examples.proofCheckAccepted, status: 'violation' };
    bridge.receipts.set(checkOp, receipt(checkOp, 'proof.check', 'completed', mismatched));
    await expect(s.operation(checkOp)).resolves.toMatchObject({ status: 'incomplete', error: expect.stringContaining('invalid operation receipt') });
    bridge.receipts.set(imageOp, receipt(imageOp, 'proof.image.build', 'completed', { ...examples.leanImageBuilt, imageId: 'sha256:short' }));
    await expect(s.operation(imageOp)).resolves.toMatchObject({ status: 'incomplete' });
    // A running receipt is not parsed, so its result is not required yet.
    bridge.receipts.set(prepareOp, receipt(prepareOp, 'proof.prepare', 'running'));
    await expect(s.operation(prepareOp)).resolves.toMatchObject({ status: 'running' });
  });

  it('cancels a proof preparation or check through verification.cancel and refuses other operations', async () => {
    const { s, bridge } = setup();
    bridge.receipts.set(prepareOp, receipt(prepareOp, 'proof.prepare', 'running'));
    bridge.receipts.set(imageOp, receipt(imageOp, 'proof.image.build', 'running'));
    await expect(s.cancelProof(prepareOp)).resolves.toMatchObject({ operationId: prepareOp, status: 'cancel_requested' });
    expect(bridge.calls.filter(call => call.method === 'verification.cancel')).toEqual([{ method: 'verification.cancel', params: { operationId: prepareOp } }]);
    await expect(s.cancelProof(imageOp)).rejects.toMatchObject({ status: 404 });
    expect(bridge.calls.filter(call => call.method === 'verification.cancel')).toHaveLength(1);
  });

  it('forwards proofCampaigns to verification.start only when the run names them', async () => {
    const { s, bridge } = setup();
    s.put('task', 't', { id: 't', projectId, title: 'Check', goal: 'Check', model: 'Mentat', effort: '', status: 'review', createdAt: '2026-12-08T09:00:00+00:00', updatedAt: '2026-12-08T09:00:00+00:00', baseRevision: base, candidateRevision: revision, assurance: { status: 'unconfigured', eligible: false, accepted: false, freshness: 'unknown', claims: [] } });
    await s.verify('t', false, [campaignId]);
    expect(bridge.calls.find(call => call.method === 'verification.start')!.params).toEqual({ repo, base, revision, operationId: expect.any(String), proofCampaigns: [campaignId] });
    expect((s as any).task('t').status).toBe('verifying');
  });

  it('keeps proofCampaigns for a queued verification until a slot frees', async () => {
    const { s, bridge } = setup();
    s.put('settings', 'settings', { concurrency: 1 });
    s.put('task', 'busy', { id: 'busy', projectId, status: 'running' });
    s.put('task', 't', { id: 't', projectId, title: 'Check', goal: 'Check', model: 'Mentat', effort: '', status: 'review', createdAt: '2026-12-08T09:00:00+00:00', updatedAt: '2026-12-08T09:00:00+00:00', baseRevision: base, candidateRevision: revision, assurance: { status: 'unconfigured', eligible: false, accepted: false, freshness: 'unknown', claims: [] } });
    await s.verify('t', false, [campaignId, otherCampaignId]);
    expect((s as any).task('t').status).toBe('queued');
    expect((s as any).get('verifyIntent', 't')).toMatchObject({ priorStatus: 'review', proofCampaigns: [campaignId, otherCampaignId] });
    expect(bridge.calls.some(call => call.method === 'verification.start')).toBe(false);

    s.put('task', 'busy', { id: 'busy', projectId, status: 'review' });
    await (s as any).drain();
    await vi.waitFor(() => expect(bridge.calls.find(call => call.method === 'verification.start')?.params.proofCampaigns).toEqual([campaignId, otherCampaignId]));
  });

  it('refuses proof params that the contract does not accept', () => {
    expect(() => proofPrepareParamsSchema.parse({ operationId: imageOp, repo, base, revision, out: '/Users/example/out', extra: true })).toThrow();
    expect(() => proofPrepareParamsSchema.parse({ operationId: imageOp, repo, base, revision, out: '/Users/example/out', targets: ['a', 'a'] })).toThrow();
    expect(() => proofGetParamsSchema.parse({ campaignId: campaignId.toUpperCase() })).toThrow();
    expect(() => proofListParamsSchema.parse({ repo, campaignId })).toThrow();
    expect(() => verificationStartParamsSchema.parse({ ...examples.verificationStartWithProofs.params, proofCampaigns: Array.from({ length: 9 }, (_, i) => i.toString(16).padStart(32, '0')) })).toThrow();
    expect(() => verificationStartParamsSchema.parse({ ...examples.verificationStartWithProofs.params, proofCampaigns: [campaignId, campaignId] })).toThrow();
    expect(verificationStartParamsSchema.parse(examples.verificationStartWithProofs.params).proofCampaigns).toEqual([campaignId]);
  });
});
