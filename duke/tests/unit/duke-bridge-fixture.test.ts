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
    const replay = { recorded: evidence.run, check: evidence.check, replayed: evidence.run, differences: [], missing: null };
    expect(() => validateBridgeResult('report.replay', replay)).not.toThrow();
    expect(() => validateBridgeResult('report.replay', { ...replay, replayed: null, missing: 'The replay did not finish in 0.05 seconds' })).not.toThrow();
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
