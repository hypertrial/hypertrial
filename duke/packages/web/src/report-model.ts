// Report records as Hypertrial writes them: snake_case, the field names of the records module. The mapping here is the one
// place that reads them; the screens take the view it returns.
import type { SuspectedDefect } from '@hypertrial/contracts';

export type Outcome = { kind: 'returns'; value: unknown } | { kind: 'raises'; exception: string };

export interface ResultRecord {
  obligation: string;
  cornerstone: boolean;
  result: 'established' | 'bug' | 'model_result_with_gap' | 'gap';
  evidence: string;
  formal_coverage: string;
  concrete_coverage: string;
  limits: string[];
  disputed?: { question: string }[]; // a bug's open questions on its requirement; missing reads as none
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
  rejected: string[];
  gaps: string[];
  suspected?: SuspectedDefect[]; // a report made before the list existed has none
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
export interface CritiqueRecord {
  agent: string;
  verdict: 'reproduced' | 'witness_confirmed' | 'confirmed' | 'rejected';
  notes: string;
  blind: boolean;
  assessed: 'supports' | 'contradicts' | 'open' | null;
}
export interface GapRecord { ref: string; label: 'inconclusive' | 'unsupported' | 'unattempted'; reason: string }
type CheckStep = { op: 'construct' | 'call' | 'loop'; id: string; expect: { observation: string; obligations: string[]; outcome: Outcome } };
export interface CheckRecord {
  id: string;
  kind: 'trace' | 'relation' | 'z3' | 'lean';
  body: {
    steps?: CheckStep[];
    // A relation's two executions, its premise, and the pairs of call observations that must hold the same value.
    left?: CheckStep[];
    right?: CheckStep[];
    premise?: string;
    equal?: { left: string; right: string }[];
  };
}
export type ProofStatus = 'validated' | 'refuted' | 'unknown' | 'rejected' | 'incomplete';
export interface RunRecord {
  check: string;
  outcome: 'passed' | 'failed' | 'error' | 'stopped';
  // A loop's observation also holds what it was held to and where in the loop it was.
  observations: { step: string; observation: string; observed: Outcome; matched: boolean; sha256?: string | null; expected?: Outcome; iteration?: number | null; inner?: string | null }[];
  unattempted: string[];
  pairs?: { left: string; right: string }[];
  proof: { status: ProofStatus; detail: string } | null;
}

export interface ResultLine { obligation: string; statement: string; fresh: boolean; limits: string[]; replay: string[] }
export interface BugLine { id: string; obligation: string; finding: string; runs: string[]; disputed: string[] }  // disputed: the open questions on the requirement it rests on
export interface GapLine { digest: string; ref: string; label: GapRecord['label']; reason: string; outOfDate: boolean }
export interface ReportView {
  summary: string;
  bugs: BugLine[];
  established: ResultLine[];
  modelGaps: ResultLine[];
  suspected: SuspectedDefect[];
  gaps: GapLine[];
}
export interface ReplayStep { step: string; observation: string; obligations: string[]; expected: string; observed: string | null; matched: boolean | null }
export interface ComparedPair { left: string; right: string; leftValue: string; rightValue: string; compared: boolean; same: boolean }
// What a replay shows for one run: its steps, a relation's compared pairs, a proof's status, or a gap when the run or its check cannot be read.
export type ReplayView =
  | { kind: 'steps'; outcome: RunRecord['outcome']; steps: ReplayStep[] }
  | { kind: 'pairs'; outcome: RunRecord['outcome']; pairs: ComparedPair[] }
  | { kind: 'proof'; outcome: RunRecord['outcome']; status: ProofStatus }
  | { kind: 'gap'; reason: string };

export const gapLabels: Record<GapRecord['label'], string> = { inconclusive: 'Inconclusive', unsupported: 'Unsupported', unattempted: 'Unattempted' };
export const proofLabels: Record<ProofStatus, string> = { validated: 'Validated', refuted: 'Refuted', unknown: 'Unknown', rejected: 'Rejected', incomplete: 'Incomplete' };

// Who gave a critique, in words: a blind review names the verdict the reviewer reached on its own.
export function reviewLabel(critique: CritiqueRecord): string {
  if (critique.blind) return `Blind review, assessed ${critique.assessed}`;
  return critique.agent === 'engine' ? 'Engine check' : 'Review of the proposal';
}

export function describeOutcome(outcome: Outcome): string {
  return outcome.kind === 'returns' ? `Returns ${JSON.stringify(outcome.value)}` : `Raises ${outcome.exception}`;
}

// The sections of a report. A bug is a corroborated finding that contradicts its obligation, whose result is a bug and is not stale. The
// statements come from the obligations and findings the report names, and a result or gap whose record is missing keeps its reference as its text.
export function buildReportView(report: ReportRecord, data: { obligations: Record<string, string>; findings: FindingRecord[]; gaps: (GapRecord & { digest: string })[] }): ReportView {
  const statement = (ref: string) => data.obligations[ref] ?? ref;
  const stale = new Set(report.results.filter(row => !row.fresh).map(row => row.obligation));
  const bugs = new Map(report.results.filter(row => row.result === 'bug').map(row => [row.obligation, row.disputed?.map(item => item.question) ?? []]));
  const line = (row: ResultRecord): ResultLine => ({ obligation: row.obligation, statement: statement(row.obligation), fresh: row.fresh, limits: row.limits, replay: row.replay });
  return {
    summary: report.summary,
    bugs: data.findings
      .filter(finding => finding.verdict === 'contradicts' && finding.state === 'corroborated' && bugs.has(finding.obligation) && !stale.has(finding.obligation))
      .map(finding => ({ id: finding.id, obligation: statement(finding.obligation), finding: finding.statement, runs: finding.runs, disputed: bugs.get(finding.obligation) ?? [] })),
    established: report.results.filter(row => row.result === 'established').map(line),
    modelGaps: report.results.filter(row => row.result === 'model_result_with_gap').map(line),
    suspected: report.suspected ?? [],
    gaps: data.gaps.map(gap => ({ digest: gap.digest, ref: gap.ref, label: gap.label, reason: gap.reason, outOfDate: stale.has(gap.ref) })),
  };
}

function observedBy(run: RunRecord) {
  return new Map(run.observations.map(item => [item.step, item]));
}

function stepRows(steps: CheckStep[], observed: ReturnType<typeof observedBy>): ReplayStep[] {
  return steps.map(step => {
    const seen = observed.get(step.id);
    const where = seen?.inner != null ? `Iteration ${seen.iteration}, step ${seen.inner}: ` : '';
    const expected = step.op === 'loop' ? (seen?.expected ? where + describeOutcome(seen.expected) : 'Every call as expected') : describeOutcome(step.expect.outcome);
    return {
      step: step.id, observation: step.expect.observation, obligations: step.expect.obligations,
      expected, observed: seen ? where + describeOutcome(seen.observed) : null, matched: seen ? seen.matched : null,
    };
  });
}

// Each step of the check, paired with what the run observed for it. A step the run never reached has no observation.
export function replaySteps(check: CheckRecord, run: RunRecord): ReplayStep[] {
  return stepRows(check.body.steps ?? [], observedBy(run));
}

// A relation's two executions, each step paired with what the run observed for it.
export function relationSides(check: CheckRecord, run: RunRecord): [ReplayStep[], ReplayStep[]] {
  const observed = observedBy(run);
  return [stepRows(check.body.left ?? [], observed), stepRows(check.body.right ?? [], observed)];
}

// The pairs a relation compared, with the value each side observed, and whether the two values are the same. A pair compares no
// value when a side is not reached, raised, has no digest, or both sides are null; the recorded run's uncompared rule.
export function comparedPairs(run: RunRecord): ComparedPair[] {
  const observed = new Map(run.observations.map(item => [item.observation, item]));
  type Observation = RunRecord['observations'][number];
  const compares = (item: Observation) => item.observed.kind === 'returns' && item.sha256 != null;
  const isNull = (item: Observation) => item.observed.kind === 'returns' && item.observed.value === null;
  return (run.pairs ?? []).map(pair => {
    const left = observed.get(pair.left);
    const right = observed.get(pair.right);
    const compared = !!left && !!right && compares(left) && compares(right) && !(isNull(left) && isNull(right));
    return {
      left: pair.left, right: pair.right,
      leftValue: left ? describeOutcome(left.observed) : 'Not reached',
      rightValue: right ? describeOutcome(right.observed) : 'Not reached',
      compared,
      same: compared && JSON.stringify([left?.observed, left?.sha256]) === JSON.stringify([right?.observed, right?.sha256]),
    };
  });
}

// The replay beside the recorded run: each step with the replayed observation, and whether the replay names the step in a difference.
export type ReplayDiff = ReplayStep & { replayed: string | null; differs: boolean };
export function replayDiffSteps(check: CheckRecord, recorded: RunRecord, replayed: RunRecord, differences: { step: string | null }[]): ReplayDiff[] {
  const replayedSteps = new Map(replaySteps(check, replayed).map(step => [step.step, step.observed]));
  const differing = new Set(differences.map(difference => difference.step));
  return replaySteps(check, recorded).map(step => ({ ...step, replayed: replayedSteps.get(step.step) ?? null, differs: differing.has(step.step) }));
}

// A proof run has no steps, so it is shown by its status; a relation run is shown by its pairs. A run or check that is missing is a gap, in words.
export function replayView(run: RunRecord | undefined, check: CheckRecord | undefined): ReplayView {
  if (!run) return { kind: 'gap', reason: 'The run could not be read.' };
  if (run.proof) return { kind: 'proof', outcome: run.outcome, status: run.proof.status };
  if (!check) return { kind: 'gap', reason: 'The check this run replays could not be read.' };
  if (check.kind === 'relation') return { kind: 'pairs', outcome: run.outcome, pairs: comparedPairs(run) };
  return { kind: 'steps', outcome: run.outcome, steps: replaySteps(check, run) };
}

// Each run with what it replays. A record the audit does not hold (read gives undefined) is a gap for that run alone; any other failure
// rejects, so the replay shows an error rather than a gap.
export async function readReplay(runs: string[], read: <T>(digest: string) => Promise<T | undefined>): Promise<ReplayView[]> {
  return Promise.all(runs.map(async digest => {
    const run = await read<RunRecord>(digest);
    const check = run && !run.proof ? await read<CheckRecord>(run.check) : undefined;
    return replayView(run, check);
  }));
}
