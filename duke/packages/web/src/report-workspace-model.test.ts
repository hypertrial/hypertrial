import { describe, expect, it } from 'vitest';
import type { ReportEvidence } from '@hypertrial/contracts';
import {
  changedInputs,
  evidenceFields,
  outcomeCounts,
  pairObligations,
  partitionObligations,
  type Obligation,
  type Result,
} from './report-workspace-model';

const obligation = (
  id: string,
  statement = 'A',
  assumptions: string[] = [],
  evidence: Obligation['evidence'] = 'behavioral'
): Obligation => ({ id, version: 1, digest: id, statement, assumptions, evidence, claim_ids: [], cornerstone: false });
const result = (id: string, fresh: boolean, kind: Result['result'] = 'established'): Result => ({
  obligation: `${id}@1`,
  cornerstone: false,
  result: kind,
  evidence: 'behavioral',
  coverage: '',
  limits: '',
  applicability: 'implementation',
  fresh,
  replay: [],
});
describe('report comparison pairing', () => {
  it('pairs only unique matches of content, assumptions and evidence', () => {
    const a = obligation('a', 'A', ['x', 'y']);
    const b = obligation('b', 'A', ['y', 'x']);
    expect(pairObligations([a], [b])).toEqual([[a, b]]);
    expect(pairObligations([a], [obligation('b', 'A', ['x'])])).toEqual([]);
    expect(pairObligations([a], [obligation('b', 'A', ['x', 'y'], 'proof')])).toEqual([]);
    expect(pairObligations([a], [b, obligation('c', 'A', ['x', 'y'])])).toEqual([]);
    expect(pairObligations([a, obligation('c', 'A', ['x', 'y'])], [b])).toEqual([]);
  });
  it('keeps stale and missing results out of current matching', () => {
    const items = [obligation('a'), obligation('b'), obligation('c')];
    const parts = partitionObligations(items, [result('a', true), result('b', false)]);
    expect(parts.current).toEqual([items[0]]);
    expect(parts.historical).toEqual([items[1]]);
    expect(parts.unavailable).toEqual([items[2]]);
    expect(pairObligations(parts.current, [obligation('d')])).toEqual([[items[0], obligation('d')]]);
  });
  it('separates gap outcomes, gap records and historical results', () => {
    expect(outcomeCounts([result('a', true, 'gap'), result('b', false, 'bug'), result('c', true, 'bug')], 3)).toEqual({
      bugs: 1,
      established: 0,
      model: 0,
      gapOutcomes: 1,
      historical: 1,
      gapRecords: 3,
    });
  });
});
describe('evidence fields', () => {
  it('retains trace inputs and unreached steps', () => {
    const evidence = {
      check: {
        id: 'check',
        kind: 'trace',
        body: {
          entry_point: 'mod.C',
          initial_state: { x: 1 },
          preconditions: ['ready'],
          steps: [
            {
              id: 's',
              op: 'call',
              receiver: 'c',
              method: 'f',
              args: [1],
              expect: { observation: 'e', obligations: ['a@1'], outcome: { kind: 'returns', value: true } },
            },
          ],
        },
      },
      run: { check: 'hash', outcome: 'stopped', observations: [], unattempted: ['s'], proof: null },
    } satisfies ReportEvidence;
    const fields = evidenceFields(evidence);
    expect(fields.steps[0]).toMatchObject({ op: 'call', receiver: 'c', method: 'f', args: [1] });
    expect(fields.unattempted).toEqual(['s']);
  });
  it('retains the proof body and counterexample', () => {
    const evidence = {
      check: { id: 'check', kind: 'z3', body: { source: '(assert false)', stated_property: 'x > 0', model_of: ['x.py'] } },
      run: {
        check: 'hash',
        outcome: 'failed',
        observations: [],
        unattempted: [],
        proof: { status: 'refuted', detail: 'Refuted', counterexample: 'x = 0' },
      },
    } satisfies ReportEvidence;
    expect(evidenceFields(evidence)).toMatchObject({
      body: { stated_property: 'x > 0', model_of: ['x.py'] },
      counterexample: 'x = 0',
    });
  });
});

it('compares recorded inputs even when the outcome and coverage match', () => {
  const trace = (capacity: number, initial: Record<string, unknown> = {}) =>
    ({
      check: {
        id: 'check',
        kind: 'trace',
        body: {
          entry_point: 'Queue',
          initial_state: initial,
          preconditions: [],
          steps: [
            {
              id: 's1',
              op: 'construct',
              target: 'Queue',
              args: [capacity],
              expect: { observation: 'e1', obligations: ['o1@1'], outcome: { kind: 'returns', value: null } },
            },
          ],
        },
      },
      run: { check: 'hash', outcome: 'passed', observations: [], unattempted: [], proof: null },
    }) satisfies ReportEvidence;
  expect(changedInputs([trace(1)], [trace(2)])).toEqual(['operations or arguments']);
  expect(changedInputs([trace(1)], [trace(1, { size: 2 })])).toEqual(['initial state']);
  expect(changedInputs([trace(1, { a: 1, b: 2 })], [trace(1, { b: 2, a: 1 })])).toEqual([]);
  const controlled = trace(1);
  expect(
    changedInputs([trace(1)], [{ ...controlled, check: { ...controlled.check, controls: { known_good: ['one'] } } }])
  ).toEqual(['qualification controls']);
  const remapped = trace(1);
  remapped.check.body.steps[0].expect.obligations = ['o2@1'];
  expect(changedInputs([trace(1)], [remapped])).toEqual(['obligation mapping']);
  expect(changedInputs([], [trace(1)])).toBeNull();
});
