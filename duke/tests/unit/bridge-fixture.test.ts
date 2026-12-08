import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  auditStartParamsSchema, bridgeErrorSchema, decisionEntrySchema, s1DecisionPrepareParamsSchema,
  scopeSaveParamsSchema, validateBridgeResult, workspaceCreateParamsSchema, workspaceCreateResultSchema, workspaceRecordSchema,
} from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const S1_METHODS = ['workspace.create', 'workspace.get', 'workspace.list', 'scope.get', 'scope.save', 'audit.start', 'audit.get', 'audit.events', 'audit.cancel', 'audit.result', 'audit.list'];

describe('S1 bridge fixture', () => {
  it('lists the S1 methods', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(S1_METHODS));
  });
  it('validates request params with their schemas', () => {
    expect(() => workspaceCreateParamsSchema.parse(examples.workspaceCreateRequest.params)).not.toThrow();
    expect(() => scopeSaveParamsSchema.parse(examples.scopeSaveRequest.params)).not.toThrow();
    expect(() => s1DecisionPrepareParamsSchema.parse(examples.scopeApprovalRequest.params)).not.toThrow();
    expect(() => auditStartParamsSchema.parse(examples.auditStartRequest.params)).not.toThrow();
    expect(() => s1DecisionPrepareParamsSchema.parse(examples.ruleDecisionRequest.params)).not.toThrow();
  });
  it('validates operation results and the workspace record', () => {
    const { params } = examples.workspaceCreateCompleted;
    expect(() => validateBridgeResult('operation.get', params)).not.toThrow();
    expect(() => workspaceCreateResultSchema.parse(params.result)).not.toThrow();
    expect(() => workspaceRecordSchema.parse(examples.workspaceRecord)).not.toThrow();
  });
  it('validates scope results', () => {
    expect(() => validateBridgeResult('scope.save', examples.scopeSaved)).not.toThrow();
    expect(() => validateBridgeResult('scope.save', examples.scopeInvalid)).not.toThrow();
    expect(() => validateBridgeResult('scope.get', examples.scopeGet)).not.toThrow();
  });
  it('validates the scope approval review, whose entry is in the journal', () => {
    expect(() => validateBridgeResult('decision.prepare', examples.scopeApprovalReview)).not.toThrow();
  });
  it('validates audit snapshots, events and results', () => {
    for (const name of ['auditQueued', 'auditRunning', 'auditCompleted', 'auditInterrupted']) {
      expect(() => validateBridgeResult('audit.get', examples[name]), name).not.toThrow();
    }
    expect(() => validateBridgeResult('audit.events', examples.auditEvents)).not.toThrow();
    expect(() => validateBridgeResult('audit.result', examples.auditResult)).not.toThrow();
  });
  it('validates the bridge error for an active audit', () => {
    expect(() => bridgeErrorSchema.parse(examples.auditActiveConflict.error)).not.toThrow();
  });
  it('accepts every S1 journal entry', () => {
    expect(() => decisionEntrySchema.parse(examples.scopeApprovalEntry)).not.toThrow();
    expect(() => decisionEntrySchema.parse(examples.ruleDecisionEntry)).not.toThrow();
    expect(() => decisionEntrySchema.parse(examples.auditResult.rules[0].decision.entry)).not.toThrow();
  });
  it('rejects unknown params keys', () => {
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartRequest.params, extra: 1 }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartRequest.params, seconds: true }).success).toBe(false);
  });
});

describe('S1 scope.get shapes Mentat returns', () => {
  // Found in the live acceptance run: an unsaved scope reports why approval is unavailable.
  it('accepts an unavailable approval with its detail', () => {
    const empty = { status: 'empty', approval: { status: 'unavailable', detail: 'Save the scope before approving it' }, dryRun: { status: 'none' }, changes: { draft: null, approved: null }, running: {} };
    expect(validateBridgeResult('scope.get', empty)).toEqual(empty);
  });
});

describe('S1 audit job shapes Mentat returns', () => {
  // Found in the live acceptance run: a job's loop is the loop's name, and a queued job has not had an attempt yet.
  it('accepts a named loop and attempt 0', () => {
    const audit = structuredClone(examples.auditRunning);
    audit.jobs = [{ jobId: 'j1', kind: 'generate_spec', role: 'implementer', loop: 'scl', item: 'cas.inventory', status: 'queued', attempt: 0 }];
    expect(() => validateBridgeResult('audit.get', audit)).not.toThrow();
  });
});
