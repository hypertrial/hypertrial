// Report records as Hypertrial writes them: snake_case, the field names of the records module. The mapping here is the one
// place that reads them; the screens take the view it returns.
export type Outcome = { kind: 'returns'; value: unknown } | { kind: 'raises'; exception: string };

export interface ResultRecord {
  obligation: string;
  cornerstone: boolean;
  result: 'established' | 'bug' | 'model_result_with_gap' | 'gap';
  evidence: string;
  coverage: string;
  limits: string;
  applicability: string;
  fresh: boolean;
  replay: string[];
}

export interface ReportRecord {
  audit: string;
  revision: string;
  cas: string;
  fas: string;
  summary: string;
  results: ResultRecord[];
  findings: string[];
  gaps: string[];
  state: 'draft' | 'published';
  frozen_digest: string | null;
}

export interface FasRecord { obligations: string[] }
export interface ObligationRecord { id: string; version: number; statement: string }
export interface FindingRecord {
  id: string;
  obligation: string;
  verdict: 'supports' | 'contradicts' | 'open';
  state: 'candidate' | 'corroborated' | 'rejected';
  statement: string;
  runs: string[];
}
export interface GapRecord { ref: string; label: 'inconclusive' | 'unsupported' | 'unattempted'; reason: string }
export interface CheckRecord {
  id: string;
  kind: 'trace' | 'z3' | 'lean';
  body: { steps?: { op: 'construct' | 'call'; id: string; expect: { observation: string; outcome: Outcome } }[] };
}
export interface RunRecord {
  check: string;
  outcome: 'passed' | 'failed' | 'error' | 'stopped';
  observations: { step: string; observation: string; observed: Outcome; matched: boolean }[];
  unattempted: string[];
}

export interface ResultLine { obligation: string; statement: string; fresh: boolean; limits: string }
export interface BugLine { id: string; obligation: string; finding: string; runs: string[] }
export interface GapLine { ref: string; label: GapRecord['label']; reason: string; outOfDate: boolean }
export interface ReportView {
  summary: string;
  bugs: BugLine[];
  established: ResultLine[];
  modelGaps: ResultLine[];
  gaps: GapLine[];
}
export interface ReplayStep { step: string; expected: string; observed: string | null; matched: boolean | null }

export const gapLabels: Record<GapRecord['label'], string> = { inconclusive: 'Inconclusive', unsupported: 'Unsupported', unattempted: 'Unattempted' };

export function describeOutcome(outcome: Outcome): string {
  return outcome.kind === 'returns' ? `Returns ${JSON.stringify(outcome.value)}` : `Raises ${outcome.exception}`;
}

// The sections of a report. A bug is a corroborated finding that contradicts its obligation and whose result is not stale. The
// statements come from the obligations and findings the report names, and a result or gap whose record is missing keeps its reference as its text.
export function buildReportView(report: ReportRecord, data: { obligations: Record<string, string>; findings: FindingRecord[]; gaps: GapRecord[] }): ReportView {
  const statement = (ref: string) => data.obligations[ref] ?? ref;
  const stale = new Set(report.results.filter(row => !row.fresh).map(row => row.obligation));
  const line = (row: ResultRecord): ResultLine => ({ obligation: row.obligation, statement: statement(row.obligation), fresh: row.fresh, limits: row.limits });
  return {
    summary: report.summary,
    bugs: data.findings
      .filter(finding => finding.verdict === 'contradicts' && finding.state === 'corroborated' && !stale.has(finding.obligation))
      .map(finding => ({ id: finding.id, obligation: statement(finding.obligation), finding: finding.statement, runs: finding.runs })),
    established: report.results.filter(row => row.result === 'established').map(line),
    modelGaps: report.results.filter(row => row.result === 'model_result_with_gap').map(line),
    gaps: data.gaps.map(gap => ({ ref: gap.ref, label: gap.label, reason: gap.reason, outOfDate: stale.has(gap.ref) })),
  };
}

// Each step of the check, paired with what the run observed for it. A step the run never reached has no observation.
export function replaySteps(check: CheckRecord, run: RunRecord): ReplayStep[] {
  const observed = new Map(run.observations.map(item => [item.step, item]));
  return (check.body.steps ?? []).map(step => {
    const seen = observed.get(step.id);
    return { step: step.id, expected: describeOutcome(step.expect.outcome), observed: seen ? describeOutcome(seen.observed) : null, matched: seen ? seen.matched : null };
  });
}
