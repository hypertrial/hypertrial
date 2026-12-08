import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  bridgeErrorSchema, decisionEntrySchema, scopeDiffParamsSchema, scopeDraftParamsSchema, scopeDraftResultSchema,
  scopeDryRunParamsSchema, scopeDryRunResultSchema, scopeSaveParamsSchema, validateBridgeResult,
} from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const H1_METHODS = ['scope.draft', 'scope.dryRun', 'scope.diff'];

describe('H1 bridge fixture', () => {
  it('lists the H1 methods', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(H1_METHODS));
  });
  it('validates the H1 request params', () => {
    expect(() => scopeSaveParamsSchema.parse(examples.scopeSaveRequest.params)).not.toThrow();
    expect(() => scopeDraftParamsSchema.parse(examples.scopeDraftRequest.params)).not.toThrow();
    expect(() => scopeDryRunParamsSchema.parse(examples.scopeDryRunRequest.params)).not.toThrow();
    expect(() => scopeDiffParamsSchema.parse(examples.scopeDiffRequest.params)).not.toThrow();
  });
  it('validates the scope.draft and scope.dryRun receipts', () => {
    expect(validateBridgeResult('scope.draft', { operationId: 'draft-1' })).toEqual({ operationId: 'draft-1' });
    expect(validateBridgeResult('scope.dryRun', { operationId: 'dryrun-1' })).toEqual({ operationId: 'dryrun-1' });
  });
  it('validates the operation results of scope.draft and scope.dryRun', () => {
    for (const name of ['scopeDraftCompleted', 'scopeDraftInvalidCompleted', 'scopeDraftFailed', 'scopeDryRunCompleted', 'scopeDryRunNotReady']) {
      expect(() => validateBridgeResult('operation.get', examples[name].params), name).not.toThrow();
    }
    expect(() => scopeDraftResultSchema.parse(examples.scopeDraftCompleted.params.result)).not.toThrow();
    expect(() => scopeDraftResultSchema.parse(examples.scopeDraftInvalidCompleted.params.result)).not.toThrow();
    expect(() => scopeDryRunResultSchema.parse(examples.scopeDryRunCompleted.params.result)).not.toThrow();
  });
  it('validates the scope.diff result', () => {
    expect(() => validateBridgeResult('scope.diff', examples.scopeDiffResult.result)).not.toThrow();
  });
  it('validates the H1 scope.get result, with its draft, dry run and changes', () => {
    expect(() => validateBridgeResult('scope.get', examples.scopeGetH1)).not.toThrow();
  });
  it('requires approved exactly when the approved changes exist', () => {
    const get = examples.scopeGetH1;
    const { approved: _approved, ...withoutApproved } = get;
    expect(() => validateBridgeResult('scope.get', withoutApproved)).toThrow();
    expect(() => validateBridgeResult('scope.get', { ...get, changes: { ...get.changes, approved: null } })).toThrow();
    expect(() => validateBridgeResult('scope.get', { ...withoutApproved, changes: { ...get.changes, approved: null } })).not.toThrow();
  });
  it('validates the scope approval review, which carries dry-run.json', () => {
    expect(() => validateBridgeResult('decision.prepare', examples.scopeApprovalReviewH1)).not.toThrow();
    expect(examples.scopeApprovalReviewH1.artifacts.map((a: { path: string }) => a.path)).toContain('dry-run.json');
  });
  it('validates the H1 bridge errors', () => {
    for (const name of ['scopeDraftConflict', 'scopeDryRunInvalid', 'scopeDryRunApprovedConflict', 'scopeDiffInvalid', 'scopeApprovalNoDryRun', 'scopeApprovalStale']) {
      expect(() => bridgeErrorSchema.parse(examples[name].error), name).not.toThrow();
    }
  });
  it('accepts the journal entries in the H1 scope.get result', () => {
    expect(() => decisionEntrySchema.parse(examples.scopeGetH1.approval.entry)).not.toThrow();
  });
});

describe('H1 scope form shapes', () => {
  const save = () => structuredClone(examples.scopeSaveRequest.params);
  const requirement = { area: 'functional', statement: 'Each order is matched in price-time order.', origin: 'intended' };

  it('rejects the S1 three-key form without requirements', () => {
    const { requirements: _omitted, ...threeKeys } = save();
    expect(scopeSaveParamsSchema.safeParse(threeKeys).success).toBe(false);
  });
  it('accepts a requirement with source and without id', () => {
    const params = { ...save(), requirements: [{ ...requirement, source: 'docs/contract.md' }] };
    expect(scopeSaveParamsSchema.safeParse(params).success).toBe(true);
  });
  it('rejects a requirement with an unknown area, an unknown origin or an unknown key', () => {
    expect(scopeSaveParamsSchema.safeParse({ ...save(), requirements: [{ ...requirement, area: 'security' }] }).success).toBe(false);
    expect(scopeSaveParamsSchema.safeParse({ ...save(), requirements: [{ ...requirement, origin: 'guessed' }] }).success).toBe(false);
    expect(scopeSaveParamsSchema.safeParse({ ...save(), requirements: [{ ...requirement, priority: 1 }] }).success).toBe(false);
  });
  it('rejects a blank requirement statement and more than 64 requirements', () => {
    expect(scopeSaveParamsSchema.safeParse({ ...save(), requirements: [{ ...requirement, statement: '   ' }] }).success).toBe(false);
    expect(scopeSaveParamsSchema.safeParse({ ...save(), requirements: Array(65).fill(requirement) }).success).toBe(false);
  });
  it('rejects a draft whose status does not match its errors', () => {
    const draft = { ...examples.scopeDraftInvalidCompleted.params.result, status: 'valid' };
    expect(scopeDraftResultSchema.safeParse(draft).success).toBe(false);
  });
  it('rejects a diff against an unknown side', () => {
    expect(scopeDiffParamsSchema.safeParse({ ...examples.scopeDiffRequest.params, against: 'saved' }).success).toBe(false);
  });
});
