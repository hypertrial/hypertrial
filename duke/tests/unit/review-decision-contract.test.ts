import { describe, expect, it } from 'vitest';
import { validateBridgeResult, reviewDecisionInputSchema } from '../../packages/contracts/src/index.js';

const scope = { repo: '/repo', base: 'a'.repeat(40), runner: 'docker', contract_digest: 'b'.repeat(64) };
const evaluation = { runId: 'c'.repeat(32), manifest: 'd'.repeat(64), revision: 'e'.repeat(40), scope, approval: { ...scope, approved_at: '2026-11-26T00:00:00Z' } };
const receipt = { requestId: 'request-1', action: 'defer', reason: 'Review later', actor: 'cockpit_local_operator', evaluation, committedAt: '2026-11-26T00:00:00Z' };

describe('review decision bridge contract', () => {
  it('accepts prepared decisions and recovered receipts before generic prepare handling', () => {
    const prepared = { token: 'x'.repeat(32), kind: 'reviewDecision', scope, evaluation, action: 'defer', reason: 'Review later', requestId: 'request-1', expiresAt: '2026-11-26T00:05:00Z' };
    expect(validateBridgeResult('reviewDecision.prepare', prepared)).toEqual(prepared);
    expect(validateBridgeResult('reviewDecision.prepare', { receipt })).toEqual({ receipt });
    expect(validateBridgeResult('reviewDecision.get', { receipt })).toEqual({ receipt });
  });
  it('rejects malformed or inconsistent producer responses', () => {
    expect(() => validateBridgeResult('reviewDecision.commit', { receipt: { ...receipt, reason: ' ' } })).toThrow();
    expect(() => validateBridgeResult('reviewDecision.get', { receipt: { ...receipt, evaluation: { ...evaluation, approval: { ...evaluation.approval, repo: '/other' } } } })).toThrow();
    expect(() => validateBridgeResult('reviewDecision.prepare', { token: 'x'.repeat(32), kind: 'reviewDecision', scope: { ...scope, base: 'f'.repeat(40) }, evaluation, action: 'defer', reason: 'later', requestId: 'id', expiresAt: '2026-11-26T00:05:00Z' })).toThrow();
    expect(reviewDecisionInputSchema.safeParse({ action: 'reject', reason: ' ' }).success).toBe(false);
    expect(reviewDecisionInputSchema.safeParse({ action: 'resume' }).success).toBe(true);
  });
});
