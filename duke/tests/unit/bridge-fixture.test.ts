import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  againBlockedErrorSchema, apiKeyClearResultSchema, apiKeySetResultSchema, apiKeyStatusSchema, auditLogParamsSchema, auditStartParamsSchema, auditUpdatedNotificationSchema,
  bridgeErrorSchema, campaignCapConflictErrorSchema, campaignGetParamsSchema, decisionEntrySchema, decisionPrepareSchema, queueBusyErrorSchema, queueStatusSchema,
  queueUpdatedNotificationSchema, s1DecisionPrepareParamsSchema, scopeSaveParamsSchema, setApiKeyParamsSchema, validateBridgeResult, workspaceCreateParamsSchema,
  workspaceCreateResultSchema, workspaceRecordSchema,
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
  it('validates audit events and results', () => {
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
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartCodexRequest.params, extra: 1 }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartCodexRequest.params, seconds: true }).success).toBe(false);
  });
});

describe('H2 bridge fixture', () => {
  it('validates audit start requests on each backend', () => {
    expect(() => auditStartParamsSchema.parse(examples.auditStartCodexRequest.params)).not.toThrow();
    expect(() => auditStartParamsSchema.parse(examples.auditStartResponsesRequest.params)).not.toThrow();
  });
  it('refuses a cost cap on codex, a missing backend and a cap out of range', () => {
    const { auditId, workspaceId } = examples.auditStartCodexRequest.params;
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartCodexRequest.params, costCap: 2 }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ auditId, workspaceId }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartResponsesRequest.params, costCap: 0.1 }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ ...examples.auditStartResponsesRequest.params, costCap: 51 }).success).toBe(false);
  });
  it('validates audit snapshots with their backend, cap, usage and queue position', () => {
    for (const name of ['auditQueuedPosition', 'auditRunningResponses', 'auditCompletedCostCap']) {
      expect(() => validateBridgeResult('audit.get', examples[name]), name).not.toThrow();
    }
    const interrupted = { ...examples.auditRunningResponses, status: 'interrupted', finishedAt: '2026-12-07T09:45:00+00:00', error: 'Mentat stopped before the audit finished; start a new audit' };
    expect(() => validateBridgeResult('audit.get', interrupted)).not.toThrow();
  });
  it('accepts the queue event in the audit journal', () => {
    const events = { events: [{ seq: 1, at: '2026-12-07T09:31:00Z', type: 'phase', name: 'waiting_for_runner' }, { seq: 2, at: '2026-12-07T09:31:01Z', type: 'queue', position: 2 }], next: 2, done: false };
    expect(() => validateBridgeResult('audit.events', events)).not.toThrow();
  });
  it('validates the audit log request and pages', () => {
    expect(() => auditLogParamsSchema.parse(examples.auditLogRequest.params)).not.toThrow();
    expect(() => validateBridgeResult('audit.log', examples.auditLogPage)).not.toThrow();
    expect(() => validateBridgeResult('audit.log', examples.auditLogTail)).not.toThrow();
    expect(auditLogParamsSchema.safeParse({ ...examples.auditLogRequest.params, limit: 65537 }).success).toBe(false);
  });
  it('validates the queue list and its update notification', () => {
    expect(() => validateBridgeResult('queue.list', examples.queueList)).not.toThrow();
    expect(() => queueUpdatedNotificationSchema.parse(examples.queueUpdatedNotification)).not.toThrow();
  });
  it('validates the audit update notification', () => {
    expect(() => auditUpdatedNotificationSchema.parse(examples.auditUpdatedNotification)).not.toThrow();
  });
  it('validates the API key request and results', () => {
    expect(() => setApiKeyParamsSchema.parse(examples.apiKeySetRequest.params)).not.toThrow();
    expect(() => apiKeySetResultSchema.parse(examples.apiKeySet)).not.toThrow();
    expect(() => apiKeyClearResultSchema.parse(examples.apiKeyCleared)).not.toThrow();
    expect(() => bridgeErrorSchema.parse(examples.apiKeyInvalidError.error)).not.toThrow();
    expect(setApiKeyParamsSchema.safeParse({ key: 'not-a-key' }).success).toBe(false);
  });
  it('validates the API key and queue fields of system.status', () => {
    expect(() => apiKeyStatusSchema.parse(examples.systemStatusWithApiKey.apiKey)).not.toThrow();
    expect(() => queueStatusSchema.parse(examples.systemStatusWithApiKey.queue)).not.toThrow();
  });
  it('validates a queued verification and the queue busy error', () => {
    expect(() => validateBridgeResult('operation.get', examples.verificationQueued)).not.toThrow();
    expect(() => queueBusyErrorSchema.parse(examples.queueBusyConflict.error)).not.toThrow();
    expect(queueBusyErrorSchema.safeParse({ ...examples.queueBusyConflict.error, operationId: 'runner-job' }).success).toBe(false);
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
    const audit = structuredClone(examples.auditRunningResponses);
    audit.jobs = [{ jobId: 'j1', kind: 'generate_spec', role: 'implementer', loop: 'scl', item: 'cas.inventory', status: 'queued', attempt: 0 }];
    expect(() => validateBridgeResult('audit.get', audit)).not.toThrow();
  });
});

describe('H3 bridge fixture', () => {
  it('lists campaign.get', () => {
    expect(fixture.methods).toContain('campaign.get');
  });
  it('validates Run Again requests and the queued Run Again snapshot', () => {
    const { params } = examples.auditAgainRequest;
    expect(auditStartParamsSchema.safeParse(params).success).toBe(true);
    expect(auditStartParamsSchema.safeParse({ ...params, seconds: 1800 }).success).toBe(true);
    expect(auditStartParamsSchema.safeParse({ ...params, backend: 'codex' }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ ...params, costCap: 1 }).success).toBe(false);
    expect(auditStartParamsSchema.safeParse({ auditId: params.auditId, workspaceId: params.workspaceId }).success).toBe(false);
    expect(() => validateBridgeResult('audit.start', examples.auditAgainQueued)).not.toThrow();
  });
  it('validates the Run Again refusals', () => {
    expect(() => campaignCapConflictErrorSchema.parse(examples.auditAgainCapConflict.error)).not.toThrow();
    expect(() => campaignCapConflictErrorSchema.parse({ code: 'conflict', message: examples.campaignStopped.again.detail })).not.toThrow();
    expect(() => againBlockedErrorSchema.parse({ code: 'conflict', message: examples.campaignAgainBlocked.again.detail })).not.toThrow();
    expect(againBlockedErrorSchema.safeParse({ code: 'conflict', message: 'Run Again starts from the latest completed run (run 2).' }).success).toBe(false);
  });
  it('validates campaign.get requests and results', () => {
    expect(() => campaignGetParamsSchema.parse(examples.campaignGetRequest.params)).not.toThrow();
    expect(campaignGetParamsSchema.safeParse({ campaignId: 'short' }).success).toBe(false);
    for (const name of ['campaignEmpty', 'campaignOpen', 'campaignStopped', 'campaignAgainBlocked']) {
      expect(() => validateBridgeResult('campaign.get', examples[name]), name).not.toThrow();
    }
    expect(() => validateBridgeResult('campaign.get', { ...examples.campaignStopped, stop: { reason: 'run_cap', detail: 'Every rule passes.' } })).toThrow();
    expect(() => validateBridgeResult('campaign.get', { ...examples.campaignOpen, runs: [{ ...examples.campaignOpen.runs[0], passed: true }] })).toThrow();
  });
  it('validates the audit list', () => {
    expect(() => validateBridgeResult('audit.list', examples.auditList)).not.toThrow();
  });
  it('validates intent answers at the route boundary and as a review and entry', () => {
    const { requestId: _requestId, ...route } = examples.intentAnswerRequest.params;
    expect(decisionPrepareSchema.safeParse(route).success).toBe(true);
    expect(() => s1DecisionPrepareParamsSchema.parse(examples.intentAnswerRequest.params)).not.toThrow();
    expect(() => validateBridgeResult('decision.prepare', examples.intentAnswerReview)).not.toThrow();
    expect(() => decisionEntrySchema.parse(examples.intentAnswerEntry)).not.toThrow();
  });
  it('validates the audit result with its campaign and questions', () => {
    expect(() => validateBridgeResult('audit.result', examples.auditResultWithQuestions)).not.toThrow();
    expect(() => validateBridgeResult('audit.result', { ...examples.auditResult, campaignId: examples.auditResultWithQuestions.campaignId })).toThrow();
  });
});
