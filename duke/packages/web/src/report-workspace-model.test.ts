import { describe, expect, it } from 'vitest';
import type { ReportEvidence } from '@hypertrial/contracts';
import {
  changedInputs,
  checkerText,
  differenceText,
  evidenceFields,
  findingsOfRun,
  methodLabel,
  nativeOutcomeLabel,
  obligationsOfClaim,
  observedOnly,
  operationLabel,
  outcomeCounts,
  pairObligations,
  partitionObligations,
  replaySummary,
  type Obligation,
  type Result,
  type StoredReplay,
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
  formal_coverage: 'none',
  concrete_coverage: '',
  limits: [],
  applicability: 'implementation',
  fresh,
  replay: [],
  conflicts: [],
  guidance: [],
  cost: { dollars: 0, model_calls: 0, checker_runs: 0, seconds: 0 },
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
        obligations: ['o1@1'],
        body: {
          entry_point: 'mod.C',
          initial_state: { x: 1 },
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
      run: { check: 'hash', tool: { checker: null }, outcome: 'stopped', observations: [], unattempted: ['s'], proof: null },
      replays: [],
    } satisfies ReportEvidence;
    const fields = evidenceFields(evidence);
    expect(fields.steps[0]).toMatchObject({ op: 'call', receiver: 'c', method: 'f', args: [1] });
    expect(fields.unattempted).toEqual(['s']);
  });
  it('retains the proof body and counterexample', () => {
    const evidence = {
      check: {
        id: 'check',
        kind: 'z3',
        obligations: ['o1@1'],
        body: {
          source: '(assert false)',
          stated_property: 'x > 0',
          assumptions: ['x is an integer'],
          model_of: [{ path: 'x.py', lines: [3, 9], target: 'Counter', operation: 'add', transitions: 'adds one' }],
        },
      },
      run: {
        check: 'hash',
        tool: { checker: { engine: 'z3', version: '4.13.4' } },
        outcome: 'failed',
        observations: [],
        unattempted: [],
        proof: { status: 'refuted', detail: 'Refuted', counterexample: 'x = 0' },
      },
      replays: [],
    } satisfies ReportEvidence;
    expect(evidenceFields(evidence)).toMatchObject({
      body: { stated_property: 'x > 0', model_of: [{ path: 'x.py', operation: 'add' }] },
      counterexample: 'x = 0',
    });
  });
});
describe('evidence labels', () => {
  it('says what a native run and a proof checker recorded, in words', () => {
    expect(nativeOutcomeLabel('passed')).toBe('Passed');
    expect(nativeOutcomeLabel('failed')).toBe('Failed');
    expect(nativeOutcomeLabel('error')).toBe('Could Not Run');
    expect(checkerText({ engine: 'z3', version: '4.13.4', image_id: 'sha256:a' })).toBe('z3 4.13.4');
    expect(checkerText({ engine: 'lean-comparator' })).toBe('lean-comparator');
    expect(checkerText(null)).toBe('Not recorded');
  });
});

it('compares recorded inputs even when the outcome and coverage match', () => {
  const trace = (capacity: number, initial: Record<string, unknown> = {}) =>
    ({
      check: {
        id: 'check',
        kind: 'trace',
        obligations: ['o1@1'],
        body: {
          entry_point: 'Queue',
          initial_state: initial,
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
      run: { check: 'hash', tool: { checker: null }, outcome: 'passed', observations: [], unattempted: [], proof: null },
      replays: [],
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

describe('methodLabel and observedOnly', () => {
  it('names the check kinds the runs used, in a fixed order, and says when none were recorded', () => {
    expect(methodLabel(['lean', 'trace', 'trace'])).toBe('Trace, Lean');
    expect(methodLabel(['relation'])).toBe('Relation');
    expect(methodLabel([])).toBe('None recorded');
  });
  it('observes only a result whose runs are all traces or relations', () => {
    expect(observedOnly(['trace', 'relation'])).toBe(true);
    expect(observedOnly(['trace', 'z3'])).toBe(false);
    expect(observedOnly([])).toBe(false);
  });
});

describe('link targets', () => {
  it('links a claim to the obligations that cite it, and a run to the findings that rest on it', () => {
    const cited = { ...obligation('o1'), claim_ids: ['c1'] };
    const other = { ...obligation('o2'), claim_ids: ['c2'] };
    expect(obligationsOfClaim('c1', [cited, other])).toEqual(['o1@1']);
    expect(obligationsOfClaim('c3', [cited, other])).toEqual([]);
    const findings = [
      { digest: 'f', runs: ['r1'] },
      { digest: 'g', runs: ['r2', 'r1'] },
    ];
    expect(findingsOfRun('r1', findings).map((item) => item.digest)).toEqual(['f', 'g']);
    expect(findingsOfRun('r3', findings)).toEqual([]);
  });
});

const replayOf = (overrides: Record<string, unknown>) =>
  ({ digest: 'r'.repeat(64), run: 'd'.repeat(64), replayed: null, unavailable: null, differences: [], depends: [], ...overrides }) as StoredReplay;
const imageRow = { step: null, observation: null, field: 'image', recorded: 'python:3.12', replayed: 'python:3.13' };
const outcomeRow = { step: null, observation: null, field: 'outcome', recorded: 'error', replayed: 'passed' };
const stepRow = {
  step: 's2',
  observation: 'e2',
  field: null,
  recorded: { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'b' }, matched: false },
  replayed: { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'a' }, matched: true },
};

describe('replaySummary and differenceText', () => {
  it('states the unavailable reason, a match, or the first observation difference, and leaves environment rows apart', () => {
    expect(replaySummary(replayOf({ unavailable: 'The runner VM is not running' }))).toBe('Unavailable · The runner VM is not running');
    expect(replaySummary(replayOf({}))).toBe('Matched the recorded run.');
    expect(replaySummary(replayOf({ differences: [imageRow] }))).toBe('Environment differs; observations match.');
    expect(replaySummary(replayOf({ differences: [outcomeRow] }))).toBe('Outcome differs; observations match.');
    expect(replaySummary(replayOf({ differences: [outcomeRow, imageRow] }))).toBe('Outcome differs; observations match.');
    expect(replaySummary(replayOf({ differences: [imageRow, stepRow] }))).toBe('First difference · step s2');
    expect(replaySummary(replayOf({ differences: [{ step: null, observation: null, field: null, recorded: 'validated', replayed: 'refuted' }] }))).toBe(
      'Differs in proof status.'
    );
  });
  it('words each difference with its recorded and replayed values', () => {
    expect(differenceText(imageRow as never)).toBe('image · recorded python:3.12 · replayed python:3.13');
    expect(differenceText(stepRow as never)).toBe('Step s2 · e2 · recorded Returns "b" · replayed Returns "a"');
    expect(differenceText({ ...stepRow, replayed: null } as never)).toBe('Step s2 · e2 · recorded Returns "b" · replayed Not reached');
    expect(differenceText(outcomeRow as never)).toBe('Run outcome · recorded error · replayed passed');
  });
});

it('says how many times a repeated setup call runs', () => {
  const expect_ = { observation: 'o', obligations: [], outcome: { kind: 'returns' as const, value: null } };
  const call = { id: 's', op: 'call' as const, receiver: 'q', method: 'enqueue', args: ['A'], expect: expect_ };
  expect(operationLabel({ ...call, repeat: 300 })).toBe('q.enqueue("A") × 300');
  expect(operationLabel({ ...call, repeat: 1 })).toBe('q.enqueue("A")');
  expect(operationLabel(call)).toBe('q.enqueue("A")');
  expect(operationLabel({ ...call, method: '__eq__', args: [{ $ref: 'other' }, { $ref: 'x', y: 1 }] })).toBe(
    'q.__eq__(other, {"$ref":"x","y":1})'
  );
  const enqueue = { ...call, args: [{ $i: 0 }] };
  const dequeue = { ...call, id: 'd', method: 'dequeue', args: [{ $i: -1 }, { $i: 2 }] };
  expect(operationLabel({ op: 'loop', id: 'l', times: 257, steps: [enqueue, dequeue], expect: expect_ })).toBe(
    'loop × 257: q.enqueue(i); q.dequeue(i - 1, i + 2)'
  );
});
