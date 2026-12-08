import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  bridgeErrorSchema, cohortIdParamsSchema, cohortImportParamsSchema, cohortListParamsSchema, cohortStartParamsSchema, evidenceExportParamsSchema, evidenceVerifyParamsSchema, validateBridgeResult,
} from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const M8_METHODS = ['cohort.import', 'cohort.start', 'cohort.get', 'cohort.list', 'evidence.verify'];
const CAMPAIGN_ID = 'e597b830f2b5acb1fefb9f31e7655c46e700833a26d856ba1e093657ceb88cbc';
const COHORT_ID = '7d3f0a9c4e2b41d8a6f15c0e9b7a2d34';
const RUN_ID = '9f2d4c6a0b1e4f7a8c3d5e9b0a1f2c4d';

describe('M8 bridge fixture', () => {
  it('lists the M8 methods', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(M8_METHODS));
  });
  it('validates cohort import and start requests', () => {
    expect(() => cohortImportParamsSchema.parse(examples.cohortImportRequest.params)).not.toThrow();
    expect(() => cohortStartParamsSchema.parse(examples.cohortStartRequest.params)).not.toThrow();
  });
  it('validates the imported cohort and the folder refusal', () => {
    expect(() => validateBridgeResult('cohort.import', examples.cohortImported)).not.toThrow();
    expect(() => bridgeErrorSchema.parse(examples.cohortImportFolderInvalid.error)).not.toThrow();
  });
  it('validates started, stopped and finished cohorts from cohort.start and cohort.get', () => {
    for (const name of ['cohortRunning', 'cohortStopped', 'cohortFinished']) {
      expect(() => validateBridgeResult('cohort.get', examples[name]), name).not.toThrow();
    }
    expect(() => validateBridgeResult('cohort.start', examples.cohortRunning)).not.toThrow();
  });
  it('validates the cohort list and its request', () => {
    expect(() => validateBridgeResult('cohort.list', examples.cohortList)).not.toThrow();
    expect(cohortListParamsSchema.safeParse({ workspaceId: examples.cohortImportRequest.params.workspaceId }).success).toBe(true);
  });
  it('validates the evidence export request shapes and results', () => {
    expect(() => evidenceExportParamsSchema.parse(examples.evidenceExportCampaignRequest.params)).not.toThrow();
    expect(() => validateBridgeResult('evidence.export', examples.evidenceExportCohortResult)).not.toThrow();
    expect(() => validateBridgeResult('evidence.export', examples.evidenceExportRunResult)).not.toThrow();
  });
  it('validates evidence verify results', () => {
    expect(() => validateBridgeResult('evidence.verify', examples.evidenceVerifyPass)).not.toThrow();
    expect(() => validateBridgeResult('evidence.verify', examples.evidenceVerifyViolation)).not.toThrow();
  });
  it('validates the audit checks with their exit code and failed line', () => {
    expect(() => validateBridgeResult('audit.result', examples.auditResult)).not.toThrow();
    expect(() => validateBridgeResult('audit.result', examples.auditResultWithQuestions)).not.toThrow();
    const witnessless = structuredClone(examples.auditResult);
    witnessless.rules[0].checks[0] = { ...witnessless.rules[0].checks[0], exitCode: null, failedLine: null };
    expect(() => validateBridgeResult('audit.result', witnessless)).not.toThrow();
  });
  it('validates a cohort audit, which has no campaign and no run', () => {
    expect(() => validateBridgeResult('audit.get', { ...examples.auditRunningResponses, campaignId: null, run: null })).not.toThrow();
  });
});

describe('M8 bridge strictness', () => {
  it('refuses a malformed cohortId on every cohort method', () => {
    const upper = COHORT_ID.toUpperCase();
    expect(cohortImportParamsSchema.safeParse({ ...examples.cohortImportRequest.params, cohortId: upper }).success).toBe(false);
    expect(cohortStartParamsSchema.safeParse({ ...examples.cohortStartRequest.params, cohortId: COHORT_ID.slice(1) }).success).toBe(false);
    expect(cohortIdParamsSchema.safeParse({ cohortId: `${COHORT_ID}0` }).success).toBe(false);
  });
  it('refuses unknown import params and a folder that is not absolute', () => {
    expect(cohortImportParamsSchema.safeParse({ ...examples.cohortImportRequest.params, extra: 1 }).success).toBe(false);
    expect(cohortImportParamsSchema.safeParse({ ...examples.cohortImportRequest.params, folder: 'cohorts/exchange' }).success).toBe(false);
  });
  it('refuses a cost cap on codex, a missing backend and a time or cap out of range', () => {
    const { cohortId } = examples.cohortStartRequest.params;
    expect(cohortStartParamsSchema.safeParse({ cohortId, backend: 'codex', costCap: 2 }).success).toBe(false);
    expect(cohortStartParamsSchema.safeParse({ cohortId }).success).toBe(false);
    expect(cohortStartParamsSchema.safeParse({ cohortId, backend: 'responses', seconds: 59 }).success).toBe(false);
    expect(cohortStartParamsSchema.safeParse({ cohortId, backend: 'responses', costCap: 0.1 }).success).toBe(false);
    expect(cohortStartParamsSchema.safeParse({ cohortId, backend: 'codex', seconds: 3600 }).success).toBe(true);
  });
  it('refuses a cohort result that does not match its status, start, stop or cases', () => {
    const imported = structuredClone(examples.cohortImported);
    expect(() => validateBridgeResult('cohort.get', { ...imported, extra: 1 })).toThrow();
    expect(() => validateBridgeResult('cohort.get', { ...imported, status: 'finished' })).toThrow();
    expect(() => validateBridgeResult('cohort.get', { ...examples.cohortFinished, status: 'stopped' })).toThrow();
    expect(() => validateBridgeResult('cohort.get', { ...examples.cohortStopped, stop: { ...examples.cohortStopped.stop, detail: 'Stopped.' } })).toThrow();
    const notStarted = structuredClone(imported);
    notStarted.cases[1].auditId = 'f2827f9fa01bbcba072461d0cf11889f';
    expect(() => validateBridgeResult('cohort.get', notStarted)).toThrow();
    const running = structuredClone(examples.cohortRunning);
    running.cases[1].rules = [{ obligationId: 'XCHG-002', status: 'pass' }];
    expect(() => validateBridgeResult('cohort.get', running)).toThrow();
    const badSlot = structuredClone(examples.cohortRunning);
    badSlot.cases[1].slot = 'Control';
    expect(() => validateBridgeResult('cohort.get', badSlot)).toThrow();
  });
  it('refuses evidence export params with more than one source, a relative out or a foreign field', () => {
    const { out } = examples.evidenceExportCampaignRequest.params;
    expect(evidenceExportParamsSchema.safeParse({ campaignId: CAMPAIGN_ID, cohortId: COHORT_ID, out }).success).toBe(false);
    expect(evidenceExportParamsSchema.safeParse({ runId: RUN_ID, campaignId: CAMPAIGN_ID, out }).success).toBe(false);
    expect(evidenceExportParamsSchema.safeParse({ campaignId: CAMPAIGN_ID, repo: '/Users/example/repo', out }).success).toBe(false);
    expect(evidenceExportParamsSchema.safeParse({ cohortId: COHORT_ID, out: 'exports/cohort' }).success).toBe(false);
    expect(evidenceExportParamsSchema.safeParse({ runId: RUN_ID, out, repo: '/Users/example/repo' }).success).toBe(false);
    expect(evidenceExportParamsSchema.safeParse({ runId: RUN_ID, out }).success).toBe(true);
  });
  it('refuses an evidence export result whose kind does not match its id', () => {
    expect(() => validateBridgeResult('evidence.export', { ...examples.evidenceExportCohortResult, kind: 'campaign' })).toThrow();
  });
  it('refuses a relative evidence verify path and unknown fields', () => {
    expect(evidenceVerifyParamsSchema.safeParse({ path: 'exports/cohort' }).success).toBe(false);
    expect(evidenceVerifyParamsSchema.safeParse({ path: examples.evidenceExportCohortResult.path, strict: true }).success).toBe(false);
    expect(evidenceVerifyParamsSchema.safeParse({ path: examples.evidenceExportCohortResult.path }).success).toBe(true);
  });
  it('refuses a verify result whose status does not match its checks', () => {
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyPass, status: 'violation' })).toThrow();
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyViolation, status: 'pass' })).toThrow();
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyPass, kind: 'campaign' })).toThrow();
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyPass, checks: examples.evidenceVerifyPass.checks.slice(1) })).toThrow();
  });
  it('refuses an audit check without its exit code or failed line', () => {
    const noExitCode = structuredClone(examples.auditResult);
    delete noExitCode.rules[0].checks[0].exitCode;
    expect(() => validateBridgeResult('audit.result', noExitCode)).toThrow();
    const noFailedLine = structuredClone(examples.auditResult);
    delete noFailedLine.rules[0].checks[0].failedLine;
    expect(() => validateBridgeResult('audit.result', noFailedLine)).toThrow();
  });
});
