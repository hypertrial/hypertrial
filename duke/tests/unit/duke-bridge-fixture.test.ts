import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { validateBridgeResult } from '../../packages/contracts/src/index.js';

// The bridge fixture at the repository root is shared with Hypertrial's tests, so every example must match Duke's schemas.
type Example = { id?: number; result?: unknown; error?: { code: unknown; message: unknown } } & Record<string, unknown>;
const fixture = JSON.parse(readFileSync(fileURLToPath(new URL('../../../tests/fixtures/duke-bridge-v3.json', import.meta.url)), 'utf8')) as { examples: Record<string, Example> };

// The method whose result each example is, for the results Duke reads. A JSON-RPC reply (id and result) is checked by its result.
const resultMethods: Record<string, string> = {
  startResponse: 'runner.start',
  runnerSnapshot: 'operation.get',
  runnerSnapshotCompleted: 'operation.get',
  runnerSnapshotFailed: 'operation.get',
  interrupted: 'operation.get',
  systemStatusWithOperations: 'system.status',
  systemStatusWithApiKey: 'system.status',
  systemStatusWithApiKeyError: 'system.status',
  systemStatusLean: 'system.status',
  leanImageBuilt: 'image.build',
  // A RunnerStatus, the shape system.status carries in runner and runner.stop returns.
  runnerStatusMissing: 'runner.stop',
  runnerStatusRunning: 'runner.stop',
  apiKeySet: 'settings.setApiKey',
  apiKeyCleared: 'settings.clearApiKey',
  repoRefs: 'repo.refs',
  auditCreated: 'audit.create',
  auditList: 'audit.list',
  auditGet: 'audit.get',
  auditRunStarted: 'audit.run',
  auditCancelled: 'audit.cancel',
  auditBudgetSet: 'audit.setBudget',
  inventory: 'inventory.get',
  recordRaw: 'record.get',
  casView: 'cas.get',
  casEdited: 'cas.edit',
  decisionPrepared: 'decision.prepare',
  decisionCommitted: 'decision.commit',
  decisionPreparedReview: 'decision.prepare',
  decisionCommittedReview: 'decision.commit',
  repoTree: 'repo.tree',
  chatSent: 'chat.send',
  chatHistory: 'chat.history',
  auditGetPublished: 'audit.get',
  auditGetReaudit: 'audit.get',
  casViewHeld: 'cas.get',
  auditProgress: 'audit.progress',
  sourceExcerpt: 'source.excerpt',
  casHistory: 'cas.history',
  reportView: 'report.view',
  reportEvidence: 'report.evidence',
};
const errorExamples = ['conflictError', 'apiKeyInvalidError', 'tooLargeError', 'noRunError'];
// Requests, and a proof-tool status Duke reads only as the lean field of system.status (tested below).
const notReadByDuke = ['apiKeySetRequest', 'leanStatusUnsupportedHost'];
const valueOf = (example: Example) => 'id' in example && 'result' in example ? example.result : example;

describe('shared Hypertrial bridge fixture', () => {
  for (const [name, method] of Object.entries(resultMethods)) {
    it(`validates ${name} as a ${method} result`, () => {
      // auditGetReaudit names only the audit's own fields; its head, budget, meter and events are those of auditGet.
      const value = name === 'auditGetReaudit' ? { ...fixture.examples.auditGet, ...valueOf(fixture.examples[name]) } : valueOf(fixture.examples[name]);
      expect(() => validateBridgeResult(method, value)).not.toThrow();
    });
  }
  it('validates the unsupported-host lean status as the lean field of system.status', () => {
    expect(() => validateBridgeResult('system.status', { ...valueOf(fixture.examples.systemStatusLean), lean: fixture.examples.leanStatusUnsupportedHost })).not.toThrow();
  });
  it('validates a report.replay result that replays the reportEvidence example', () => {
    const evidence = valueOf(fixture.examples.reportEvidence) as { run: unknown; check: unknown };
    const replay = { recorded: evidence.run, check: evidence.check, replayed: evidence.run, differences: [], missing: null, replay: 'a'.repeat(64) };
    expect(() => validateBridgeResult('report.replay', replay)).not.toThrow();
    expect(() => validateBridgeResult('report.replay', { ...replay, replayed: null, missing: 'The replay did not finish in 0.05 seconds' })).not.toThrow();
  });
  it('validates report.evidence as a run or a native run, and rejects a native run with no command', () => {
    const evidence = valueOf(fixture.examples.reportEvidence) as { run: unknown; check: unknown };
    expect(() => validateBridgeResult('report.evidence', evidence)).not.toThrow();
    const native = { command: ['uv', 'run', 'pytest'], revision: 'a'.repeat(40), image: 'python:3.12', outcome: 'failed', returncode: 1, output: '1 failed', depends: ['a'.repeat(64)] };
    expect(() => validateBridgeResult('report.evidence', { native })).not.toThrow();
    expect(() => validateBridgeResult('report.evidence', { native: { ...native, command: [] } })).toThrow();
  });
  it('validates a proof check with its model links and a proof run with its checker', () => {
    const link = { path: 'src/queue.py', lines: [1, 2], target: 'Queue', operation: 'enqueue', transitions: 'appends the entry' };
    const check = { id: 'z1', kind: 'z3', obligations: ['o1@1'], body: { source: '(check-sat)', stated_property: 'Entries keep arrival order.', assumptions: ['One producer'], model_of: [link] } };
    const run = { check: 'a'.repeat(64), outcome: 'passed', observations: [], unattempted: [], tool: { checker: { engine: 'z3', version: '4.13.4' } }, proof: { status: 'validated', detail: 'proved' } };
    expect(() => validateBridgeResult('report.evidence', { run, check, replays: [] })).not.toThrow();
    expect(() => validateBridgeResult('report.evidence', { run, check: { ...check, body: { ...check.body, model_of: [{ ...link, lines: [1] }] } }, replays: [] })).toThrow();
  });
  it('validates a report view whose supported bug carries its proposed fix, and refuses a fix without its witness run', () => {
    const page = valueOf(fixture.examples.reportView) as Record<string, any>;
    const fix = { digest: 'a'.repeat(64), finding: 'b'.repeat(64), obligation: 'c'.repeat(64), witness: 'd'.repeat(64), proposal: 'Raise QueueFull when the queue is full.' };
    const view = { ...page, guidance: [fix], results: page.results.map((row: Record<string, unknown>) => ({ ...row, guidance: [fix.digest] })) };
    expect(() => validateBridgeResult('report.view', view)).not.toThrow();
    expect(() => validateBridgeResult('report.view', { ...view, guidance: [{ ...fix, witness: undefined }] })).toThrow();
  });
  it('accepts the empty result of audit.delete', () => {
    expect(validateBridgeResult('audit.delete', null)).toBeNull();
  });
  it('gives every error example a code and a message', () => {
    for (const name of errorExamples) expect(fixture.examples[name].error).toMatchObject({ code: expect.any(String), message: expect.any(String) });
  });
  it('classifies every example, so a new one cannot go unvalidated', () => {
    const classified = [...Object.keys(resultMethods), ...errorExamples, ...notReadByDuke];
    expect(Object.keys(fixture.examples).filter(name => !classified.includes(name))).toEqual([]);
  });
});
