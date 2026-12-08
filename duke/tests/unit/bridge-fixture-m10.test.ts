import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { evidenceCompareParamsSchema, validateBridgeResult } from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const M10_METHODS = ['spec.check', 'spec.importOpenspec', 'evidence.export', 'evidence.verify', 'evidence.compare', 'evidence.inspect'];
const DELETED_METHODS = ['specification.get', 'evidence.compareScoped'];
const RUN_ID = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';

describe('M10 bridge fixture', () => {
  it('lists the M10 methods and drops the deleted ones', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(M10_METHODS));
    for (const method of DELETED_METHODS) expect(fixture.methods).not.toContain(method);
    expect(new Set(fixture.methods).size).toBe(fixture.methods.length);
  });
  it('validates the first and changed spec checks', () => {
    expect(() => validateBridgeResult('spec.check', examples.specCheckFirst)).not.toThrow();
    expect(() => validateBridgeResult('spec.check', examples.specCheckChanged)).not.toThrow();
  });
  it('validates the OpenSpec draft and the draft of a repository with no specs', () => {
    expect(() => validateBridgeResult('spec.importOpenspec', examples.openspecDraft)).not.toThrow();
    expect(() => validateBridgeResult('spec.importOpenspec', examples.openspecEmpty)).not.toThrow();
  });
  it('validates the run export and both verify results', () => {
    expect(() => validateBridgeResult('evidence.export', examples.evidenceExportRunResult)).not.toThrow();
    expect(() => validateBridgeResult('evidence.verify', examples.evidenceVerifyRunPass)).not.toThrow();
    expect(() => validateBridgeResult('evidence.verify', examples.evidenceVerifyRunViolation)).not.toThrow();
  });
  it('validates the compare request and the renamed compare result', () => {
    expect(() => evidenceCompareParamsSchema.parse(examples.evidenceCompareRequest)).not.toThrow();
    expect(() => validateBridgeResult('evidence.compare', examples.evidenceCompare)).not.toThrow();
  });
});

describe('M10 bridge strictness', () => {
  it('refuses a spec check with an extra field, and a delta with an empty git diff', () => {
    expect(() => validateBridgeResult('spec.check', { ...examples.specCheckFirst, extra: 1 })).toThrow();
    expect(() => validateBridgeResult('spec.check', { ...examples.specCheckChanged, delta: { ...examples.specCheckChanged.delta, git_diff: '' } })).toThrow();
  });
  it('refuses an OpenSpec draft whose status does not match its diagnostics', () => {
    const diagnostic = { path: 'openspec/specs/exchange/spec.md', line: 1, detail: 'no requirements found' };
    const complete = { ...examples.openspecEmpty, status: 'pass', diagnostics: [] };
    expect(() => validateBridgeResult('spec.importOpenspec', complete)).not.toThrow();
    expect(() => validateBridgeResult('spec.importOpenspec', { ...complete, status: 'incomplete' })).toThrow();
    expect(() => validateBridgeResult('spec.importOpenspec', { ...complete, status: 'incomplete', diagnostics: [diagnostic] })).not.toThrow();
    expect(() => validateBridgeResult('spec.importOpenspec', { ...complete, diagnostics: [diagnostic] })).toThrow();
  });
  it('refuses a run export of another kind, and a verify result whose checks do not belong to its kind', () => {
    expect(() => validateBridgeResult('evidence.export', { ...examples.evidenceExportRunResult, kind: 'campaign' })).toThrow();
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyRunPass, checks: examples.evidenceVerifyRunPass.checks.slice(1) })).toThrow();
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyRunPass, checks: examples.evidenceVerifyPass.checks })).toThrow();
    expect(() => validateBridgeResult('evidence.verify', { ...examples.evidenceVerifyRunViolation, status: 'pass' })).toThrow();
  });
  it('refuses compare params with a run that is not pinned, or an unknown field', () => {
    const params = examples.evidenceCompareRequest;
    expect(evidenceCompareParamsSchema.safeParse({ ...params, before: { runId: RUN_ID } }).success).toBe(false);
    expect(evidenceCompareParamsSchema.safeParse({ ...params, out: '/tmp/x' }).success).toBe(false);
  });
  it('refuses a compare claim whose statement is not text', () => {
    const claims = [{ ...examples.evidenceCompare.claims[0], statement: 1 }];
    expect(() => validateBridgeResult('evidence.compare', { ...examples.evidenceCompare, claims })).toThrow();
  });
});
