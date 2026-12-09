import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  leanImageBuildResultSchema, proofCheckResultSchema, proofPrepareParamsSchema, proofPrepareResultSchema, validateBridgeResult, verificationStartParamsSchema,
} from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const M11_METHODS = ['proof.image.build', 'proof.prepare', 'proof.check', 'proof.get', 'proof.list'];
const SYSTEM_STATUS = {
  mentat: { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64), codex: '0.174.0' },
  claude: { installed: true, signedIn: true, model: 'claude-haiku-5-5', detail: 'Signed in with your Anthropic account.' },
  codex: { required: '0.174.0', found: '0.174.0', login: 'chatgpt', ready: true, detail: 'Codex is ready.', next: 'none' },
  runner: { state: 'running', mounts: 'mounted', versions: {}, detail: 'Runner is running.', next: 'none' },
  apiKey: { set: false, last4: null },
  notionToken: { set: false, last4: null },
  queue: { length: 0 },
};
const PROOF_ID = (index: number) => index.toString(16).padStart(32, '0');

describe('M11 bridge fixture', () => {
  it('lists the M11 methods', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(M11_METHODS));
  });
  it('validates the Lean image build and the Lean fields of system.status', () => {
    expect(() => leanImageBuildResultSchema.parse(examples.leanImageBuilt)).not.toThrow();
    expect(validateBridgeResult('system.status', { ...SYSTEM_STATUS, ...examples.systemStatusLean }).lean).toEqual(examples.systemStatusLean.lean);
  });
  it('validates the prepare and verify requests', () => {
    expect(() => proofPrepareParamsSchema.parse(examples.proofPrepareRequest.params)).not.toThrow();
    expect(() => verificationStartParamsSchema.parse(examples.verificationStartWithProofs.params)).not.toThrow();
  });
  it('validates the prepared campaign and both check results', () => {
    expect(() => proofPrepareResultSchema.parse(examples.proofPrepared)).not.toThrow();
    expect(() => proofCheckResultSchema.parse(examples.proofCheckAccepted)).not.toThrow();
    expect(() => proofCheckResultSchema.parse(examples.proofCheckRejected)).not.toThrow();
  });
  it('validates the campaign and the campaign list', () => {
    expect(() => validateBridgeResult('proof.get', examples.proofGet)).not.toThrow();
    expect(() => validateBridgeResult('proof.list', examples.proofList)).not.toThrow();
  });
});

describe('M11 bridge strictness', () => {
  it('refuses a Lean status for another version, another next action, or an extra field', () => {
    const lean = examples.systemStatusLean.lean;
    expect(() => validateBridgeResult('system.status', { ...SYSTEM_STATUS, lean: { ...lean, version: '4.31.0' } })).toThrow();
    expect(() => validateBridgeResult('system.status', { ...SYSTEM_STATUS, lean: { ...lean, next: 'build_image' } })).toThrow();
    expect(() => validateBridgeResult('system.status', { ...SYSTEM_STATUS, lean: { ...lean, extra: 1 } })).toThrow();
    expect(() => validateBridgeResult('system.status', SYSTEM_STATUS)).toThrow();
  });
  it('refuses a Lean image build whose digests are not sha256', () => {
    expect(() => leanImageBuildResultSchema.parse({ ...examples.leanImageBuilt, archiveSha256: 'c8f0' })).toThrow();
  });
  it('refuses prepare params with duplicate targets, a relative out, or an unknown field', () => {
    const params = examples.proofPrepareRequest.params;
    expect(proofPrepareParamsSchema.safeParse({ ...params, targets: ['offers.fee-proof', 'offers.fee-proof'] }).success).toBe(false);
    expect(proofPrepareParamsSchema.safeParse({ ...params, out: 'proof-tasks/1' }).success).toBe(false);
    expect(proofPrepareParamsSchema.safeParse({ ...params, extra: 1 }).success).toBe(false);
  });
  it('refuses a check whose status does not match its targets, or whose Lean fields are not the unavailable marker', () => {
    expect(() => proofCheckResultSchema.parse({ ...examples.proofCheckAccepted, status: 'violation' })).toThrow();
    expect(() => proofCheckResultSchema.parse({ ...examples.proofCheckRejected, status: 'pass' })).toThrow();
    expect(() => proofCheckResultSchema.parse({ ...examples.proofCheckAccepted, usage: { seconds: 41.8 } })).toThrow();
  });
  it('refuses a campaign whose usage budget is not the fixed limits', () => {
    expect(() => validateBridgeResult('proof.get', { ...examples.proofGet, usage: { ...examples.proofGet.usage, limitSeconds: 3600 } })).toThrow();
  });
  it('refuses a list entry with an unknown status', () => {
    const [first] = examples.proofList.campaigns;
    expect(() => validateBridgeResult('proof.list', { campaigns: [{ ...first, status: 'closed' }] })).toThrow();
  });
  it('accepts one to eight distinct proof campaigns on verification.start and refuses the rest', () => {
    const params = examples.verificationStartWithProofs.params;
    const campaigns = (count: number) => Array.from({ length: count }, (_, index) => PROOF_ID(index));
    expect(verificationStartParamsSchema.safeParse({ ...params, proofCampaigns: campaigns(1) }).success).toBe(true);
    expect(verificationStartParamsSchema.safeParse({ ...params, proofCampaigns: campaigns(8) }).success).toBe(true);
    expect(verificationStartParamsSchema.safeParse({ ...params, proofCampaigns: campaigns(9) }).success).toBe(false);
    expect(verificationStartParamsSchema.safeParse({ ...params, proofCampaigns: [] }).success).toBe(false);
    expect(verificationStartParamsSchema.safeParse({ ...params, proofCampaigns: [PROOF_ID(1), PROOF_ID(1)] }).success).toBe(false);
    expect(verificationStartParamsSchema.safeParse({ ...params, proofCampaigns: ['not-a-campaign'] }).success).toBe(false);
  });
});
