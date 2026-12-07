import { describe, expect, it } from 'vitest';
import { decisionPrepareSchema, validateBridgeResult } from '../../packages/contracts/src/index.js';

const scope = { repo: '/repo', base: 'a'.repeat(40), runner: 'docker', contract_digest: 'b'.repeat(64) };
const evaluation = { runId: 'c'.repeat(32), manifest: 'd'.repeat(64), revision: 'e'.repeat(40), scope, approval: { ...scope, approved_at: '2026-11-26T00:00:00Z' } };
const digest = 'f'.repeat(64);
const entry = { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2026-11-26T00:00:00Z', kind: 'review', subject: evaluation, subjectDigest: digest, choice: 'defer', reason: 'Review later', requestId: 'request-1', actor: 'cockpit_local_operator' };
const review = { token: 'x'.repeat(32), kind: 'review', subject: evaluation, subjectDigest: digest, choice: 'defer', detail: 'Defer this evaluation', expiresAt: '2026-11-26T00:05:00Z' };
const hello = { protocol: 2, instanceId: 'instance', mentat: { version: '0.2.0', packageDigest: 'a'.repeat(64) } };

describe('decision bridge contract', () => {
  it('accepts v2 decision reviews, journal entries and the initialize result', () => {
    expect(validateBridgeResult('decision.prepare', review)).toEqual(review);
    expect(validateBridgeResult('decision.prepare', { ...review, kind: 'contract.approval', subject: scope, choice: 'approve', artifacts: [{ path: 'contract.json', content: '{}' }] })).toMatchObject({ kind: 'contract.approval' });
    expect(validateBridgeResult('decision.commit', { entry })).toEqual({ entry });
    expect(validateBridgeResult('decision.get', { entry })).toEqual({ entry });
    expect(validateBridgeResult('initialize', hello)).toMatchObject({ protocol: 2, mentat: { version: '0.2.0' } });
    expect(validateBridgeResult('runs.get', { assurance: { status: 'pass', eligible: false, accepted: false, freshness: 'current', claims: [], review: { status: 'defer', entry } }, record: {} }).assurance.review.status).toBe('defer');
  });
  it('rejects malformed or inconsistent producer responses', () => {
    expect(() => validateBridgeResult('decision.prepare', { ...review, kind: 'acceptance', choice: 'defer' })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...review, kind: 'contract.approval', choice: 'approve' })).toThrow();
    expect(() => validateBridgeResult('decision.commit', { entry: { ...entry, reason: ' ' } })).toThrow();
    expect(() => validateBridgeResult('decision.get', { entry: { ...entry, prev: 'short' } })).toThrow();
    expect(() => validateBridgeResult('decision.get', { entry: { ...entry, digest: 'short' } })).toThrow();
    const { digest: _digest, ...withoutDigest } = entry;
    expect(() => validateBridgeResult('decision.get', { entry: withoutDigest })).toThrow();
    expect(() => validateBridgeResult('decision.get', { entry: { ...entry, subject: { ...evaluation, approval: { ...evaluation.approval, repo: '/other' } } } })).toThrow();
    expect(() => validateBridgeResult('runs.get', { assurance: { status: 'pass', eligible: false, accepted: false, freshness: 'current', claims: [], review: { status: 'pending', entry } }, record: {} })).toThrow();
    expect(() => validateBridgeResult('initialize', { ...hello, protocol: 1 })).toThrow();
  });
  it('validates decision requests at the route boundary', () => {
    expect(decisionPrepareSchema.safeParse({ kind: 'contract.approval', projectId: 'p' }).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ kind: 'acceptance', taskId: 't' }).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ kind: 'acceptance', taskId: 't', extra: 1 }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ kind: 'review', taskId: 't', action: 'reject', reason: ' ' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ kind: 'review', taskId: 't', action: 'resume' }).success).toBe(true);
  });
});
