import { describe, expect, it } from 'vitest';
import { buildReportView, comparedPairs, readReplay, relationSides, replayDiffSteps, replaySteps, replayView, reviewLabel, type CheckRecord, type CritiqueRecord, type FindingRecord, type GapRecord, type ReportRecord, type RunRecord } from './report-model';

const report: ReportRecord = {
  audit: 'audit-1', revision: 'a'.repeat(40), cas: '1'.repeat(64), fas: '2'.repeat(64), summary: '', state: 'draft', frozen_digest: null, findings: [], rejected: [], gaps: [],
  results: [
    { obligation: 'o1@1', cornerstone: true, result: 'established', evidence: 'behavioral', formal_coverage: 'none', concrete_coverage: 'src/queue.py', limits: [], applicability: 'implementation', fresh: true, replay: [] },
    { obligation: 'o2@1', cornerstone: false, result: 'model_result_with_gap', evidence: 'proof', formal_coverage: 'src/model.py', concrete_coverage: 'none', limits: ['model only'], applicability: 'model', fresh: false, replay: [] },
    { obligation: 'o3@1', cornerstone: false, result: 'gap', evidence: 'behavioral', formal_coverage: 'none', concrete_coverage: 'docs', limits: [], applicability: 'implementation', fresh: false, replay: [] },
  ],
};
const obligations = { 'o1@1': 'Dequeue returns the oldest entry.', 'o2@1': 'The model keeps arrival order.', 'o3@1': 'Docs describe the queue.' };
const bug: FindingRecord = { id: 'f1', obligation: 'o1@1', verdict: 'contradicts', state: 'corroborated', statement: 'The oldest entry is skipped.', runs: ['r'.repeat(64)] } as FindingRecord;

describe('buildReportView', () => {
  it('lists a corroborated contradiction as a supported bug, and nothing else', () => {
    const buggy = { ...report, results: report.results.map(row => row.obligation === 'o1@1' ? { ...row, result: 'bug' as const } : row) };
    const view = buildReportView(buggy, { obligations, findings: [bug, { ...bug, id: 'f2', state: 'candidate' }], gaps: [] });
    expect(view.bugs).toEqual([{ id: 'f1', obligation: 'Dequeue returns the oldest entry.', finding: 'The oldest entry is skipped.', runs: ['r'.repeat(64)], disputed: [] }]);
  });
  it('carries the open questions on the requirement a bug rests on, and keeps it a bug', () => {
    const question = { question: 'The README says dequeue returns the newest entry.', claims: ['c1'], sources: [] };
    const buggy = { ...report, results: report.results.map(row => row.obligation === 'o1@1' ? { ...row, result: 'bug' as const, disputed: [question] } : row) };
    expect(buildReportView(buggy, { obligations, findings: [bug], gaps: [] }).bugs[0].disputed).toEqual([question.question]);
  });
  it('does not list a corroborated contradiction as a bug when its result is not a bug', () => {
    expect(buildReportView(report, { obligations, findings: [bug], gaps: [] }).bugs).toEqual([]);
  });
  it('shows no supported bugs when no finding is corroborated', () => {
    expect(buildReportView(report, { obligations, findings: [], gaps: [] }).bugs).toEqual([]);
  });
  it('does not list a corroborated contradiction whose result is stale as a supported bug', () => {
    const stale = { ...report, results: report.results.map(row => row.obligation === 'o1@1' ? { ...row, result: 'gap' as const, fresh: false } : row) };
    expect(buildReportView(stale, { obligations, findings: [bug], gaps: [] }).bugs).toEqual([]);
  });
  it('places established results and model results with gaps in their own sections, with their obligation statements', () => {
    const view = buildReportView(report, { obligations, findings: [], gaps: [] });
    expect(view.established).toEqual([{ obligation: 'o1@1', statement: 'Dequeue returns the oldest entry.', fresh: true, limits: [], replay: [] }]);
    expect(view.modelGaps).toEqual([{ obligation: 'o2@1', statement: 'The model keeps arrival order.', fresh: false, limits: ['model only'], replay: [] }]);
  });
  it('gives each result the run digests that replay it', () => {
    const replayed = { ...report, results: report.results.map(row => row.obligation === 'o1@1' ? { ...row, replay: ['a'.repeat(64)] } : row) };
    expect(buildReportView(replayed, { obligations, findings: [], gaps: [] }).established[0].replay).toEqual(['a'.repeat(64)]);
  });
  it('labels each gap and marks it out of date when its result is not fresh', () => {
    const gaps = [{ digest: 'd1', ref: 'o3@1', label: 'unattempted', reason: 'Not reached in this audit.' }, { digest: 'd2', ref: 'c9', label: 'inconclusive', reason: 'Unclear.' }] as (GapRecord & { digest: string })[];
    expect(buildReportView(report, { obligations, findings: [], gaps }).gaps).toEqual([
      { digest: 'd1', ref: 'o3@1', label: 'unattempted', reason: 'Not reached in this audit.', outOfDate: true },
      { digest: 'd2', ref: 'c9', label: 'inconclusive', reason: 'Unclear.', outOfDate: false },
    ]);
  });
  it('keeps two gaps on the same reference apart by their digests', () => {
    const gaps = [{ digest: 'd1', ref: 'c9', label: 'inconclusive', reason: 'First.' }, { digest: 'd2', ref: 'c9', label: 'inconclusive', reason: 'Second.' }] as (GapRecord & { digest: string })[];
    const view = buildReportView(report, { obligations, findings: [], gaps });
    expect(new Set(view.gaps.map(gap => gap.digest)).size).toBe(2);
  });
  it('keeps a reference as its text when its obligation record is not in the data', () => {
    expect(buildReportView(report, { obligations: {}, findings: [], gaps: [] }).established[0].statement).toBe('o1@1');
  });
});

describe('replaySteps', () => {
  const check: CheckRecord = {
    id: 'k1', kind: 'trace',
    body: { steps: [
      { op: 'construct', id: 's1', expect: { observation: 'e1', obligations: ['o1@1'], outcome: { kind: 'returns', value: null } } },
      { op: 'call', id: 's2', expect: { observation: 'e2', obligations: ['o1@1', 'o2@1'], outcome: { kind: 'returns', value: 'a' } } },
      { op: 'call', id: 's3', expect: { observation: 'e3', obligations: ['o1@1'], outcome: { kind: 'returns', value: 'c' } } },
    ] },
  };
  const run: RunRecord = {
    check: 'k', outcome: 'failed', unattempted: ['s3'], proof: null,
    observations: [
      { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
      { step: 's2', observation: 'e2', observed: { kind: 'raises', exception: 'IndexError' }, matched: false },
    ],
  };
  it('pairs each expected outcome with what the run observed, and marks the step that does not match', () => {
    expect(replaySteps(check, run)).toEqual([
      { step: 's1', observation: 'e1', obligations: ['o1@1'], expected: 'Returns null', observed: 'Returns null', matched: true },
      { step: 's2', observation: 'e2', obligations: ['o1@1', 'o2@1'], expected: 'Returns "a"', observed: 'Raises IndexError', matched: false },
      { step: 's3', observation: 'e3', obligations: ['o1@1'], expected: 'Returns "c"', observed: null, matched: null },
    ]);
  });
  it('shows where a loop stopped and what that call was held to', () => {
    const none = { kind: 'returns' as const, value: null };
    const loop: CheckRecord = { id: 'k3', kind: 'trace', body: { steps: [
      { op: 'loop', id: 'l', expect: { observation: 'lo', obligations: [], outcome: none } },
      { op: 'loop', id: 'm', expect: { observation: 'mo', obligations: [], outcome: none } },
    ] } };
    const stopped: RunRecord = {
      check: 'k3', outcome: 'failed', unattempted: ['m'], proof: null,
      observations: [{ step: 'l', observation: 'lo', expected: { kind: 'returns', value: 4 }, observed: { kind: 'returns', value: null }, matched: false, iteration: 4, inner: 'deq' }],
    };
    expect(replaySteps(loop, stopped)).toEqual([
      { step: 'l', observation: 'lo', obligations: [], expected: 'Iteration 4, step deq: Returns 4', observed: 'Iteration 4, step deq: Returns null', matched: false },
      { step: 'm', observation: 'mo', obligations: [], expected: 'Every call as expected', observed: null, matched: null },
    ]);
  });
  it('gives one trace different obligations for different steps', () => {
    expect(replaySteps(check, run).map(step => step.obligations)).toEqual([['o1@1'], ['o1@1', 'o2@1'], ['o1@1']]);
  });
});

describe('replayView', () => {
  const check: CheckRecord = { id: 'k1', kind: 'trace', body: { steps: [{ op: 'construct', id: 's1', expect: { observation: 'e1', obligations: ['o1@1'], outcome: { kind: 'returns', value: null } } }] } };
  const run: RunRecord = { check: 'k', outcome: 'passed', unattempted: [], proof: null, observations: [{ step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true }] };
  it('shows a trace run as its steps', () => {
    expect(replayView(run, check)).toEqual({ kind: 'steps', outcome: 'passed', steps: [{ step: 's1', observation: 'e1', obligations: ['o1@1'], expected: 'Returns null', observed: 'Returns null', matched: true }] });
  });
  it('shows a relation run by its compared pairs, since its executions are not replayed as steps', () => {
    const relation: CheckRecord = { id: 'k2', kind: 'relation', body: { left: [], right: [], premise: 'p', equal: [{ left: 'l1.o', right: 'r1.o' }] } };
    const pairs: RunRecord = {
      check: 'k2', outcome: 'failed', unattempted: [], proof: null, pairs: [{ left: 'l1.o', right: 'r1.o' }],
      observations: [
        { step: 'l1', observation: 'l1.o', observed: { kind: 'returns', value: 'a' }, matched: true, sha256: 'h1' },
        { step: 'r1', observation: 'r1.o', observed: { kind: 'returns', value: 'b' }, matched: true, sha256: 'h2' },
      ],
    };
    expect(replayView(pairs, relation)).toEqual({ kind: 'pairs', outcome: 'failed', pairs: [{ left: 'l1.o', right: 'r1.o', leftValue: 'Returns "a"', rightValue: 'Returns "b"', compared: true, same: false }] });
  });
  it('shows a proof run by its status, with no steps', () => {
    const proof: RunRecord = { ...run, check: 'z', observations: [], proof: { status: 'refuted', detail: 'A counterexample.' }, outcome: 'failed' };
    expect(replayView(proof, undefined)).toEqual({ kind: 'proof', outcome: 'failed', status: 'refuted' });
  });
  it('is a gap when the run cannot be read, and when the check of a trace run cannot be read', () => {
    expect(replayView(undefined, undefined)).toEqual({ kind: 'gap', reason: 'The run could not be read.' });
    expect(replayView(run, undefined)).toEqual({ kind: 'gap', reason: 'The check this run replays could not be read.' });
  });
});

describe('readReplay', () => {
  const check: CheckRecord = { id: 'k1', kind: 'trace', body: { steps: [{ op: 'construct', id: 's1', expect: { observation: 'e1', obligations: ['o1@1'], outcome: { kind: 'returns', value: null } } }] } };
  const run: RunRecord = { check: 'check', outcome: 'passed', unattempted: [], proof: null, observations: [] };
  const records: Record<string, unknown> = { run1: run, check, run2: { ...run, check: 'missing' }, run3: { ...run, check: 'check', proof: { status: 'validated', detail: '' }, outcome: 'passed' } };
  // A record the audit does not hold reads as undefined; a failure other than a missing record rejects.
  const read = async <T,>(digest: string): Promise<T | undefined> => {
    if (digest === 'unauthorized') throw new Error('Unauthorized');
    return records[digest] as T | undefined;
  };
  it('reads each run with its check, and keeps the other runs when one record is missing', async () => {
    const views = await readReplay(['run1', 'absent', 'run2', 'run3'], read);
    expect(views.map(view => view.kind)).toEqual(['steps', 'gap', 'gap', 'proof']);
    expect(views[1]).toEqual({ kind: 'gap', reason: 'The run could not be read.' });
    expect(views[2]).toEqual({ kind: 'gap', reason: 'The check this run replays could not be read.' });
  });
  it('rejects on a failure other than a missing record, so it is not shown as a gap', async () => {
    await expect(readReplay(['run1', 'unauthorized'], read)).rejects.toThrow('Unauthorized');
  });
});

describe('replayDiffSteps', () => {
  const check: CheckRecord = { id: 'k1', kind: 'trace', body: { steps: [
    { op: 'construct', id: 's1', expect: { observation: 'e1', obligations: ['o1@1'], outcome: { kind: 'returns', value: null } } },
    { op: 'call', id: 's2', expect: { observation: 'e2', obligations: ['o1@1'], outcome: { kind: 'returns', value: 'a' } } },
    { op: 'call', id: 's3', expect: { observation: 'e3', obligations: ['o1@1'], outcome: { kind: 'returns', value: 'c' } } },
  ] } };
  const recorded: RunRecord = { check: 'k1', outcome: 'failed', unattempted: ['s3'], proof: null, observations: [
    { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
    { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'b' }, matched: false },
  ] };
  it('pairs each step with its replayed observation, and marks only the steps the replay names as different', () => {
    const replayed: RunRecord = { ...recorded, observations: [
      { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
      { step: 's2', observation: 'e2', observed: { kind: 'returns', value: 'a' }, matched: true },
    ] };
    expect(replayDiffSteps(check, recorded, replayed, [{ step: 's2' }]).map(({ step, observed, replayed, differs }) => ({ step, observed, replayed, differs }))).toEqual([
      { step: 's1', observed: 'Returns null', replayed: 'Returns null', differs: false },
      { step: 's2', observed: 'Returns "b"', replayed: 'Returns "a"', differs: true },
      { step: 's3', observed: null, replayed: null, differs: false },
    ]);
  });
  it('shows a step the replay did not reach with no replayed observation, and marks it as different', () => {
    const replayed: RunRecord = { ...recorded, observations: [{ step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true }] };
    const [, second] = replayDiffSteps(check, recorded, replayed, [{ step: 's2' }]);
    expect(second).toMatchObject({ step: 's2', replayed: null, differs: true });
  });
});

describe('reviewLabel', () => {
  const critique = (fields: Partial<CritiqueRecord>): CritiqueRecord => ({ agent: 'findings.corroborate.2', verdict: 'reproduced', notes: '', blind: false, assessed: null, ...fields });
  it('names a blind review with the verdict the reviewer reached on its own', () => {
    expect(reviewLabel(critique({ agent: 'findings.assess.1', verdict: 'rejected', blind: true, assessed: 'open' }))).toBe('Blind review, assessed open');
  });
  it('names the engine check and the review that saw the proposal', () => {
    expect(reviewLabel(critique({ agent: 'engine', verdict: 'rejected' }))).toBe('Engine check');
    expect(reviewLabel(critique({}))).toBe('Review of the proposal');
  });
});

describe('relationSides and comparedPairs', () => {
  const step = (id: string) => ({ op: 'call' as const, id, expect: { observation: `${id}.o`, obligations: ['o1@1'], outcome: { kind: 'returns' as const, value: 'a' } } });
  const check: CheckRecord = { id: 'k1', kind: 'relation', body: { premise: 'a rejected entry changes nothing', left: [step('l1')], right: [step('r1')], equal: [{ left: 'l1.o', right: 'r1.o' }] } };
  const observation = (name: string, value: string, sha256: string) => ({ step: name.slice(0, -2), observation: name, observed: { kind: 'returns' as const, value }, matched: true, sha256 });
  const run = (right: string): RunRecord => ({
    check: 'k1', outcome: right === 'a' ? 'passed' : 'failed', unattempted: [], proof: null, pairs: [{ left: 'l1.o', right: 'r1.o' }],
    observations: [observation('l1.o', 'a', 'h1'), observation('r1.o', right, right === 'a' ? 'h1' : 'h2')],
  });

  it('shows each execution as its own steps, with what the run observed for them', () => {
    const [left, right] = relationSides(check, run('a'));
    expect(left.map(({ step, observed }) => ({ step, observed }))).toEqual([{ step: 'l1', observed: 'Returns "a"' }]);
    expect(right.map(({ step, observed }) => ({ step, observed }))).toEqual([{ step: 'r1', observed: 'Returns "a"' }]);
  });

  it('names each compared pair with the value each side observed, and whether they are the same', () => {
    expect(comparedPairs(run('a'))).toEqual([{ left: 'l1.o', right: 'r1.o', leftValue: 'Returns "a"', rightValue: 'Returns "a"', compared: true, same: true }]);
    expect(comparedPairs(run('b'))).toEqual([{ left: 'l1.o', right: 'r1.o', leftValue: 'Returns "a"', rightValue: 'Returns "b"', compared: true, same: false }]);
  });

  it('compares no value when a side raised, has no digest, or both sides are null', () => {
    const pair = (left: RunRecord['observations'][number], right: RunRecord['observations'][number]) =>
      comparedPairs({ ...run('a'), observations: [left, right] })[0];
    const raised = { step: 'l1', observation: 'l1.o', observed: { kind: 'raises' as const, exception: 'ValueError' }, matched: false, sha256: null };
    const undigested = { ...observation('l1.o', 'a', 'h1'), sha256: null };
    const nullValue = (name: string) => ({ ...observation(name, 'a', 'h1'), observed: { kind: 'returns' as const, value: null } });
    expect(pair(raised, observation('r1.o', 'a', 'h1'))).toMatchObject({ compared: false, same: false, leftValue: 'Raises ValueError' });
    expect(pair(undigested, observation('r1.o', 'a', 'h1'))).toMatchObject({ compared: false, same: false });
    expect(pair(observation('l1.o', 'a', 'h1'), { ...observation('r1.o', 'a', 'h1'), sha256: null })).toMatchObject({ compared: false, same: false });
    expect(pair(nullValue('l1.o'), nullValue('r1.o'))).toMatchObject({ compared: false, same: false });
    expect(pair(nullValue('l1.o'), observation('r1.o', 'a', 'h1'))).toMatchObject({ compared: true, same: false });
  });
});
