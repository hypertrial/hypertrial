import { describe, expect, it } from 'vitest';
import { decisionEntrySchema, decisionPrepareSchema, s1DecisionPrepareParamsSchema, validateBridgeResult } from '../../packages/contracts/src/index.js';

const scope = { repo: '/repo', base: 'a'.repeat(40), contract_digest: 'b'.repeat(64) };
const evaluation = { runId: 'c'.repeat(32), manifest: 'd'.repeat(64), revision: 'e'.repeat(40), scope, approval: { ...scope, approved_at: '2026-11-26T00:00:00Z' } };
const digest = 'f'.repeat(64);
const entry = { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2026-11-26T00:00:00Z', kind: 'review', subject: evaluation, subjectDigest: digest, choice: 'defer', reason: 'Review later', requestId: 'request-1', actor: 'duke_local_operator' };
const review = { token: 'x'.repeat(32), kind: 'review', subject: evaluation, subjectDigest: digest, choice: 'defer', detail: 'Defer this evaluation', expiresAt: '2026-11-26T00:05:00Z' };
const hello = { protocol: 2, instanceId: 'instance', mentat: { version: '0.2.0', packageDigest: 'a'.repeat(64), codex: '0.174.0' } };

const workspaceId = '5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70';
const auditId = '9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b';
const scopeSubject = { workspaceId, copy: `/copies/${workspaceId}`, revision: 'c'.repeat(40), scopeDigest: '1'.repeat(64), fasDigest: '2'.repeat(64), workspaceDigest: '3'.repeat(64), imageId: `sha256:${'4'.repeat(64)}` };
const ruleSubject = { auditId, obligationId: 'XCHG-002', compositionDigest: '5'.repeat(64) };
const scopeReview = { token: 'y'.repeat(32), kind: 'scope.approval', subject: scopeSubject, subjectDigest: digest, choice: 'approve', detail: 'Approve the audit scope for this copy', artifacts: [], files: [], expiresAt: '2026-11-26T00:05:00Z' };
const ruleReview = { token: 'z'.repeat(32), kind: 'rule.decision', subject: ruleSubject, subjectDigest: digest, choice: 'suggest', detail: 'Record the decision for this rule of the completed audit', artifacts: [], files: [], expiresAt: '2026-11-26T00:05:00Z' };
const base = { seq: 1, prev: '0'.repeat(64), digest: '1'.repeat(64), at: '2026-11-26T00:00:00Z', subjectDigest: digest, requestId: 'request-2', actor: 'duke_local_operator' };
const scopeEntry = { ...base, kind: 'scope.approval', subject: scopeSubject, choice: 'approve' };
const ruleEntry = { ...base, kind: 'rule.decision', subject: ruleSubject, choice: 'suggest', reason: 'Add a case where a cancel races a fill.' };
const passes = (value: unknown) => decisionEntrySchema.safeParse(value).success;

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

describe('S1 decision kinds', () => {
  it('accepts scope.approval at the route boundary and rejects unknown keys', () => {
    expect(decisionPrepareSchema.safeParse({ kind: 'scope.approval', workspaceId }).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ kind: 'scope.approval', workspaceId, extra: 1 }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ kind: 'scope.approval', workspaceId: 'not-a-uuid' }).success).toBe(false);
    // Duke generates the requestId; the browser never sends one.
    expect(decisionPrepareSchema.safeParse({ kind: 'scope.approval', workspaceId, requestId: 'scope-approval-1' }).success).toBe(false);
  });
  it('accepts rule.decision at the route boundary and enforces its reason rule', () => {
    const rule = { kind: 'rule.decision', auditId, obligationId: 'XCHG-002' };
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'approve' }).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'unresolved', reason: '' }).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'suggest', reason: 'Add a case.' }).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'suggest' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'suggest', reason: '   ' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'suggest', reason: 'x'.repeat(2001) }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'defer' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'approve', auditId: 'XYZ' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'approve', obligationId: '' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...rule, action: 'approve', requestId: 'rule-decision-1' }).success).toBe(false);
  });
  it('accepts the bridge decision.prepare params for the S1 kinds, which carry a requestId', () => {
    expect(s1DecisionPrepareParamsSchema.safeParse({ kind: 'scope.approval', workspaceId, requestId: 'scope-approval-1' }).success).toBe(true);
    expect(s1DecisionPrepareParamsSchema.safeParse({ kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action: 'suggest', reason: 'Add a case.', requestId: 'rule-decision-1' }).success).toBe(true);
    expect(s1DecisionPrepareParamsSchema.safeParse({ kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action: 'suggest', requestId: 'rule-decision-1' }).success).toBe(false);
    expect(s1DecisionPrepareParamsSchema.safeParse({ kind: 'rule.decision', auditId, obligationId: 'XCHG-002', action: 'approve' }).success).toBe(false);
  });
  it('validates scope.approval and rule.decision reviews against their subjects', () => {
    expect(validateBridgeResult('decision.prepare', scopeReview)).toMatchObject({ kind: 'scope.approval', choice: 'approve' });
    expect(validateBridgeResult('decision.prepare', ruleReview)).toMatchObject({ kind: 'rule.decision', choice: 'suggest' });
    expect(() => validateBridgeResult('decision.prepare', { ...scopeReview, choice: 'suggest' })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...ruleReview, choice: 'accept' })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...ruleReview, kind: 'review', choice: 'defer' })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...scopeReview, subject: ruleSubject })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...scopeReview, subject: { ...scopeSubject, extra: 1 } })).toThrow();
  });
  it('checks scope.approval and rule.decision entries', () => {
    expect(passes(scopeEntry)).toBe(true);
    expect(passes({ ...scopeEntry, reason: '' })).toBe(false);
    expect(passes({ ...scopeEntry, choice: 'suggest' })).toBe(false);
    expect(passes({ ...scopeEntry, subject: ruleSubject })).toBe(false);
    expect(passes(ruleEntry)).toBe(true);
    const { reason: _reason, ...withoutReason } = ruleEntry;
    expect(passes(withoutReason)).toBe(false);
    expect(passes({ ...ruleEntry, reason: '   ' })).toBe(false);
    expect(passes({ ...ruleEntry, choice: 'approve', reason: '' })).toBe(true);
    expect(passes({ ...ruleEntry, choice: 'unresolved', reason: '' })).toBe(true);
    expect(passes({ ...ruleEntry, subject: scopeSubject })).toBe(false);
    expect(passes({ ...ruleEntry, kind: 'scope.approval', choice: 'approve' })).toBe(false);
  });
  it('requires audit.result decision status to match its entry', () => {
    const result = { auditId, compositionDigest: '5'.repeat(64), scopeDigest: '1'.repeat(64), sourceRevision: 'c'.repeat(40), checkpoint: 'c'.repeat(40), exitCode: 0, rules: [{ obligationId: 'XCHG-002', requirementId: '82abed55-c424-4fd7-a0d2-3962cdb773df', statement: 'Each order is accepted.', source: 'docs/contract.md', components: ['engine'], status: 'pass', gaps: [], checks: [{ command: ['sh', 'x.sh'], status: 'pass', exitCode: 0, failedLine: null }], decision: { status: 'none' } }] };
    expect(() => validateBridgeResult('audit.result', result)).not.toThrow();
    const suggested = { ...result, rules: [{ ...result.rules[0], decision: { status: 'suggest', entry: ruleEntry } }] };
    expect(() => validateBridgeResult('audit.result', suggested)).not.toThrow();
    expect(() => validateBridgeResult('audit.result', { ...result, rules: [{ ...result.rules[0], decision: { status: 'approve', entry: ruleEntry } }] })).toThrow();
    expect(() => validateBridgeResult('audit.result', { ...result, rules: [{ ...result.rules[0], decision: { status: 'none', entry: ruleEntry } }] })).toThrow();
  });
});

describe('intent.answers decision kind', () => {
  const questionId = 'Q-3f9a1c2b7d';
  const answerSubject = { auditId, questionId, reportDigest: '6'.repeat(64) };
  const answerReview = { token: 'w'.repeat(32), kind: 'intent.answers', subject: answerSubject, subjectDigest: digest, choice: 'answer', detail: 'Record the answer to this question of the completed audit', artifacts: [], files: [], expiresAt: '2026-11-26T00:05:00Z' };
  const answerEntry = { ...base, kind: 'intent.answers', subject: answerSubject, choice: 'answer', reason: 'Yes. A cancel that races a fill must leave the accepted quantity unchanged.' };
  const answer = { kind: 'intent.answers', auditId, questionId, reason: 'Yes.' };
  const { reason: _answerReason, ...answerWithoutReason } = answer;
  const { reason: _entryReason, ...entryWithoutReason } = answerEntry;

  it('accepts intent.answers at the route boundary and enforces its reason rule', () => {
    expect(decisionPrepareSchema.safeParse(answer).success).toBe(true);
    expect(decisionPrepareSchema.safeParse({ ...answer, reason: '' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...answer, reason: '   ' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse(answerWithoutReason).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...answer, reason: 'x'.repeat(2001) }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...answer, reason: 'a\0b' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...answer, questionId: 'Q-XYZ' }).success).toBe(false);
    expect(decisionPrepareSchema.safeParse({ ...answer, extra: 1 }).success).toBe(false);
    // Duke generates the requestId; the browser never sends one.
    expect(decisionPrepareSchema.safeParse({ ...answer, requestId: 'intent-answer-1' }).success).toBe(false);
  });
  it('accepts the bridge decision.prepare params for intent.answers, which carry a requestId', () => {
    expect(s1DecisionPrepareParamsSchema.safeParse({ ...answer, requestId: 'intent-answer-1' }).success).toBe(true);
    expect(s1DecisionPrepareParamsSchema.safeParse(answer).success).toBe(false);
    expect(s1DecisionPrepareParamsSchema.safeParse({ ...answer, reason: ' ', requestId: 'intent-answer-1' }).success).toBe(false);
  });
  it('validates intent.answers reviews against their subject', () => {
    expect(validateBridgeResult('decision.prepare', answerReview)).toMatchObject({ kind: 'intent.answers', choice: 'answer' });
    expect(() => validateBridgeResult('decision.prepare', { ...answerReview, choice: 'suggest' })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...answerReview, kind: 'rule.decision', choice: 'suggest' })).toThrow();
    expect(() => validateBridgeResult('decision.prepare', { ...answerReview, subject: { ...answerSubject, reportDigest: 'short' } })).toThrow();
  });
  it('checks intent.answers entries', () => {
    expect(passes(answerEntry)).toBe(true);
    expect(passes(entryWithoutReason)).toBe(false);
    expect(passes({ ...answerEntry, reason: '   ' })).toBe(false);
    expect(passes({ ...answerEntry, choice: 'suggest' })).toBe(false);
    expect(passes({ ...answerEntry, subject: ruleSubject })).toBe(false);
    expect(passes({ ...answerEntry, subject: { ...answerSubject, extra: 1 } })).toBe(false);
  });
  it('requires an audit answer to match its question and run', () => {
    const result = { auditId, compositionDigest: '5'.repeat(64), scopeDigest: '1'.repeat(64), sourceRevision: 'c'.repeat(40), checkpoint: 'c'.repeat(40), exitCode: 0, rules: [], campaignId: '7'.repeat(64), run: 1, reportDigest: '6'.repeat(64) };
    const question = { questionId, question: 'Is this intended?', source: 'uncertain_requirement', requirementId: '82abed55-c424-4fd7-a0d2-3962cdb773df', answer: { status: 'none' } };
    const answered = { status: 'answered', auditId, entry: answerEntry };
    const withQuestions = (questions: object[]) => ({ ...result, questions });
    expect(() => validateBridgeResult('audit.result', withQuestions([question]))).not.toThrow();
    expect(() => validateBridgeResult('audit.result', withQuestions([{ ...question, answer: answered }]))).not.toThrow();
    expect(() => validateBridgeResult('audit.result', withQuestions([{ ...question, questionId: 'Q-7c2e9d4a1b', answer: answered }]))).toThrow();
    expect(() => validateBridgeResult('audit.result', withQuestions([{ ...question, answer: { ...answered, auditId: 'f'.repeat(32) } }]))).toThrow();
    // The H3 fields arrive together.
    const { campaignId: _campaignId, ...withoutCampaign } = result;
    expect(() => validateBridgeResult('audit.result', { ...withoutCampaign, questions: [question] })).toThrow();
  });
});
