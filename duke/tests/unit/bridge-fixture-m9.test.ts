import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  autonomyFeedbackParamsSchema, autonomyInitParamsSchema, autonomyResumeParamsSchema, autonomyRunParamsSchema, autonomyUpdatedNotificationSchema, bridgeErrorSchema, validateBridgeResult,
} from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const M9_METHODS = ['autonomy.init', 'autonomy.run', 'autonomy.resume', 'autonomy.get', 'autonomy.events', 'autonomy.log', 'autonomy.cancel', 'autonomy.list', 'autonomy.status', 'autonomy.records', 'autonomy.feedback'];
const SESSION_ID = '3f8a1c0e5b7d4a92b6e0d4c8f1a3b572';
const RUN_ID = '9c2e4b7a1d3f4e8a9b0c5d6e7f8a9b01';

describe('M9 bridge fixture', () => {
  it('lists the M9 methods', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(M9_METHODS));
  });
  it('validates the init result and the not-initialized refusal', () => {
    expect(() => validateBridgeResult('autonomy.init', examples.autonomyInitialized)).not.toThrow();
    expect(() => bridgeErrorSchema.parse(examples.autonomyNotInitializedError.error)).not.toThrow();
  });
  it('validates run and resume requests', () => {
    expect(() => autonomyRunParamsSchema.parse(examples.autonomyRunRequest.params)).not.toThrow();
    expect(() => autonomyResumeParamsSchema.parse(examples.autonomyResumeRequest.params)).not.toThrow();
  });
  it('validates queued, running, canceled and completed run snapshots', () => {
    expect(() => validateBridgeResult('autonomy.run', examples.autonomyQueued)).not.toThrow();
    for (const name of ['autonomyRunning', 'autonomyCanceledPaused', 'autonomyCompletedBlocked', 'autonomyFailedRunner']) {
      expect(() => validateBridgeResult('autonomy.get', examples[name]), name).not.toThrow();
    }
  });
  it('validates the run list, the session status and the records page', () => {
    expect(() => validateBridgeResult('autonomy.list', examples.autonomyList)).not.toThrow();
    expect(() => validateBridgeResult('autonomy.status', examples.autonomyStatus)).not.toThrow();
    expect(() => validateBridgeResult('autonomy.records', examples.autonomyRecordsPage)).not.toThrow();
  });
  it('validates an inventory page, whose items are surfaces with a mapping status and no id', () => {
    const page = { resource: 'inventory', offset: 0, total: 1, next: null, revision: 57, items: [{ path: 'src/app.py', status: 'unmapped', reason: 'Initial inventory; mapping has not been assessed.' }] };
    expect(() => validateBridgeResult('autonomy.records', page)).not.toThrow();
    expect(() => validateBridgeResult('autonomy.records', { ...page, items: [{ ...page.items[0], status: 'current' }] })).toThrow();
    expect(() => validateBridgeResult('autonomy.records', { ...examples.autonomyRecordsPage, items: [{ path: 'src/app.py', status: 'unmapped', reason: 'x' }] })).toThrow();
  });
  it('validates the records conflict, the feedback result and the updated notification', () => {
    expect(() => bridgeErrorSchema.parse(examples.autonomyRecordsChanged.error)).not.toThrow();
    expect(() => validateBridgeResult('autonomy.feedback', examples.autonomyFeedbackRecorded)).not.toThrow();
    expect(() => autonomyUpdatedNotificationSchema.parse(examples.autonomyUpdatedNotification)).not.toThrow();
  });
});

describe('M9 bridge strictness', () => {
  it('refuses unknown run params, a camel-case or malformed runId, and a time out of range', () => {
    const { params } = examples.autonomyRunRequest;
    expect(autonomyRunParamsSchema.safeParse({ ...params, extra: 1 }).success).toBe(false);
    expect(autonomyRunParamsSchema.safeParse({ ...params, runId: params.runId.toUpperCase() }).success).toBe(false);
    expect(autonomyRunParamsSchema.safeParse({ ...params, seconds: 7201 }).success).toBe(false);
  });
  it('refuses a cost cap on codex and a resume without its session', () => {
    expect(autonomyRunParamsSchema.safeParse({ ...examples.autonomyRunRequest.params, costCap: 2 }).success).toBe(false);
    const withoutSession = { ...examples.autonomyResumeRequest.params };
    delete withoutSession.sessionId;
    expect(autonomyResumeParamsSchema.safeParse(withoutSession).success).toBe(false);
    expect(autonomyResumeParamsSchema.safeParse({ ...examples.autonomyResumeRequest.params, sessionId: SESSION_ID.slice(1) }).success).toBe(false);
  });
  it('refuses a spec surface that is absolute or escapes the repository', () => {
    const { params } = examples.autonomyRunRequest;
    expect(autonomyRunParamsSchema.safeParse({ ...params, specSurface: '/etc/spec.md' }).success).toBe(false);
    expect(autonomyRunParamsSchema.safeParse({ ...params, specSurface: '../spec.md' }).success).toBe(false);
    expect(autonomyRunParamsSchema.safeParse({ ...params, specSurface: 'docs/spec.md' }).success).toBe(true);
  });
  it('refuses an unknown merge policy on init', () => {
    const repo = examples.autonomyInitialized.repo;
    expect(autonomyInitParamsSchema.safeParse({ repo, mergePolicy: 'github' }).success).toBe(false);
    expect(autonomyInitParamsSchema.safeParse({ repo, mergePolicy: 'controller-private', trustConfiguredChecks: true }).success).toBe(true);
  });
  it('refuses feedback that is blank, too long or has a bad request ID', () => {
    const params = { repo: examples.autonomyInitialized.repo, sessionId: SESSION_ID, requestId: 'feedback-1', message: 'Check the tests.' };
    expect(autonomyFeedbackParamsSchema.safeParse(params).success).toBe(true);
    expect(autonomyFeedbackParamsSchema.safeParse({ ...params, message: '   ' }).success).toBe(false);
    expect(autonomyFeedbackParamsSchema.safeParse({ ...params, message: 'x'.repeat(8193) }).success).toBe(false);
    expect(autonomyFeedbackParamsSchema.safeParse({ ...params, requestId: 'has space' }).success).toBe(false);
  });
  it('refuses a run snapshot with a queue position or log tail that its status does not allow', () => {
    expect(() => validateBridgeResult('autonomy.get', { ...examples.autonomyRunning, queuePosition: 1 })).toThrow();
    expect(() => validateBridgeResult('autonomy.get', { ...examples.autonomyRunning, logTail: 'tail' })).toThrow();
    expect(() => validateBridgeResult('autonomy.get', { ...examples.autonomyRunning, phase: 'report' })).toThrow();
  });
  it('refuses an exit with an unknown session status, and a record resource outside the seven', () => {
    expect(() => validateBridgeResult('autonomy.get', { ...examples.autonomyCanceledPaused, exit: { ...examples.autonomyCanceledPaused.exit, sessionStatus: 'running' } })).toThrow();
    expect(() => validateBridgeResult('autonomy.records', { ...examples.autonomyRecordsPage, resource: 'journal' })).toThrow();
  });
  it('keeps the projection key unavailable_fields and drops other record fields', () => {
    const page = { ...examples.autonomyRecordsPage, items: [{ id: RUN_ID, unavailable_fields: ['summary'], unavailableFields: ['summary'] }] };
    const parsed = validateBridgeResult('autonomy.records', page);
    expect(parsed.items[0]).toEqual({ id: RUN_ID, unavailable_fields: ['summary'] });
    expect(() => validateBridgeResult('autonomy.records', { ...page, items: [{ id: RUN_ID, unavailable_fields: 'summary' }] })).toThrow();
  });
  it('refuses an updated notification with a malformed session ID', () => {
    const { params } = examples.autonomyUpdatedNotification;
    expect(autonomyUpdatedNotificationSchema.safeParse({ ...examples.autonomyUpdatedNotification, params: { ...params, sessionId: 'not-a-session' } }).success).toBe(false);
  });
});
