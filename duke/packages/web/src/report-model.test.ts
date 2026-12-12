import { describe, expect, it } from 'vitest';
import { buildReportView, replaySteps, type CheckRecord, type FindingRecord, type GapRecord, type ReportRecord, type RunRecord } from './report-model';

const report: ReportRecord = {
  audit: 'audit-1', revision: 'a'.repeat(40), cas: '1'.repeat(64), fas: '2'.repeat(64), summary: '', state: 'draft', frozen_digest: null, findings: [], gaps: [],
  results: [
    { obligation: 'o1@1', cornerstone: true, result: 'established', evidence: 'behavioral', coverage: 'src/queue.py', limits: '', applicability: 'implementation', fresh: true, replay: [] },
    { obligation: 'o2@1', cornerstone: false, result: 'model_result_with_gap', evidence: 'proof', coverage: 'src/model.py', limits: 'model only', applicability: 'model', fresh: false, replay: [] },
    { obligation: 'o3@1', cornerstone: false, result: 'gap', evidence: 'behavioral', coverage: 'docs', limits: '', applicability: 'implementation', fresh: false, replay: [] },
  ],
};
const obligations = { 'o1@1': 'Dequeue returns the oldest entry.', 'o2@1': 'The model keeps arrival order.', 'o3@1': 'Docs describe the queue.' };
const bug: FindingRecord = { id: 'f1', obligation: 'o1@1', verdict: 'contradicts', state: 'corroborated', statement: 'The oldest entry is skipped.', runs: ['r'.repeat(64)] } as FindingRecord;

describe('buildReportView', () => {
  it('lists a corroborated contradiction as a supported bug, and nothing else', () => {
    const view = buildReportView(report, { obligations, findings: [bug, { ...bug, id: 'f2', state: 'candidate' }], gaps: [] });
    expect(view.bugs).toEqual([{ id: 'f1', obligation: 'Dequeue returns the oldest entry.', finding: 'The oldest entry is skipped.', runs: ['r'.repeat(64)] }]);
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
    expect(view.established).toEqual([{ obligation: 'o1@1', statement: 'Dequeue returns the oldest entry.', fresh: true, limits: '' }]);
    expect(view.modelGaps).toEqual([{ obligation: 'o2@1', statement: 'The model keeps arrival order.', fresh: false, limits: 'model only' }]);
  });
  it('labels each gap and marks it out of date when its result is not fresh', () => {
    const gaps: GapRecord[] = [{ ref: 'o3@1', label: 'unattempted', reason: 'Not reached in this audit.' }, { ref: 'c9', label: 'inconclusive', reason: 'Unclear.' }];
    expect(buildReportView(report, { obligations, findings: [], gaps }).gaps).toEqual([
      { ref: 'o3@1', label: 'unattempted', reason: 'Not reached in this audit.', outOfDate: true },
      { ref: 'c9', label: 'inconclusive', reason: 'Unclear.', outOfDate: false },
    ]);
  });
  it('keeps a reference as its text when its obligation record is not in the data', () => {
    expect(buildReportView(report, { obligations: {}, findings: [], gaps: [] }).established[0].statement).toBe('o1@1');
  });
});

describe('replaySteps', () => {
  const check: CheckRecord = {
    id: 'k1', kind: 'trace',
    body: { steps: [
      { op: 'construct', id: 's1', expect: { observation: 'e1', outcome: { kind: 'returns', value: null } } },
      { op: 'call', id: 's2', expect: { observation: 'e2', outcome: { kind: 'returns', value: 'a' } } },
      { op: 'call', id: 's3', expect: { observation: 'e3', outcome: { kind: 'returns', value: 'c' } } },
    ] },
  };
  it('pairs each expected outcome with what the run observed, and marks the step that does not match', () => {
    const run: RunRecord = {
      check: 'k', outcome: 'failed', unattempted: ['s3'],
      observations: [
        { step: 's1', observation: 'e1', observed: { kind: 'returns', value: null }, matched: true },
        { step: 's2', observation: 'e2', observed: { kind: 'raises', exception: 'IndexError' }, matched: false },
      ],
    };
    expect(replaySteps(check, run)).toEqual([
      { step: 's1', expected: 'Returns null', observed: 'Returns null', matched: true },
      { step: 's2', expected: 'Returns "a"', observed: 'Raises IndexError', matched: false },
      { step: 's3', expected: 'Returns "c"', observed: null, matched: null },
    ]);
  });
});
