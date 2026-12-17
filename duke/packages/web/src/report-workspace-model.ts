import type { NativeEvidence, ReportEvidence, ReportPage } from '@hypertrial/contracts';
import { describeOutcome, type Outcome } from './report-model';

export type Obligation = ReportPage['obligations'][number];
export type Result = ReportPage['results'][number];
export type Guidance = ReportPage['guidance'][number];
export type { ReportPage } from '@hypertrial/contracts';
export const refOf = (o: Obligation) => `${o.id}@${o.version}`;
export const uniqueObligations = (items: Obligation[]) => [...new Map(items.map((item) => [refOf(item), item])).values()];
// A missing result is unavailable, not evidence that an obligation is current or historical.
export function partitionObligations(obligations: Obligation[], results: Result[]) {
  return {
    current: obligations.filter((o) => results.some((r) => r.obligation === refOf(o) && r.fresh)),
    historical: obligations.filter(
      (o) =>
        results.some((r) => r.obligation === refOf(o) && !r.fresh) &&
        !results.some((r) => r.obligation === refOf(o) && r.fresh)
    ),
    unavailable: obligations.filter((o) => !results.some((r) => r.obligation === refOf(o))),
  };
}
const signature = (o: Obligation) => JSON.stringify([o.statement, [...o.assumptions].sort(), o.evidence]);
export function pairObligations(left: Obligation[], right: Obligation[]) {
  function uniqueByContent(items: Obligation[]) {
    const byContent = new Map<string, Obligation | null>();
    for (const item of items) {
      const key = signature(item);
      byContent.set(key, byContent.has(key) ? null : item);
    }
    return byContent;
  }
  const pairs: [Obligation, Obligation][] = [];
  const targets = uniqueByContent(right);
  for (const [key, a] of uniqueByContent(left)) {
    const b = targets.get(key);
    if (a && b) pairs.push([a, b]);
  }
  return pairs;
}
export function outcomeCounts(results: Result[], gapRecords: number) {
  return {
    bugs: results.filter((r) => r.fresh && r.result === 'bug').length,
    established: results.filter((r) => r.fresh && r.result === 'established').length,
    model: results.filter((r) => r.fresh && r.result === 'model_result_with_gap').length,
    gapOutcomes: results.filter((r) => r.fresh && r.result === 'gap').length,
    historical: results.filter((r) => !r.fresh).length,
    gapRecords,
  };
}
// The target's own tests, in words. A run that could not complete is not a failed test run.
export const nativeOutcomeLabel = (outcome: NativeEvidence['native']['outcome']) =>
  ({ passed: 'Passed', failed: 'Failed', error: 'Could Not Run' })[outcome];
// The checker a proof run recorded, by its engine and version.
export function checkerText(checker: Record<string, unknown> | null | undefined) {
  if (typeof checker?.engine !== 'string') return 'Not recorded';
  return [checker.engine, checker.version].filter((part) => part != null).join(' ');
}
// Check bodies retain the stored fields; render them as data rather than executing them.
export function evidenceFields(evidence: ReportEvidence) {
  const body = evidence.check.body;
  const steps = evidence.check.kind === 'trace' ? evidence.check.body.steps : [];
  return { body, steps, counterexample: evidence.run.proof?.counterexample ?? null, unattempted: evidence.run.unattempted };
}

type TraceStep = Extract<ReportEvidence['check'], { kind: 'trace' }>['body']['steps'][number];
export function operationLabel(step: TraceStep): string {
  if (step.op === 'loop') return 'loop × ' + step.times + ': ' + step.steps.map(operationLabel).join('; ');
  const operation = step.op === 'construct' ? step.target : step.receiver + '.' + step.method;
  // A {"$ref": id} argument is the object that construct step built, shown by its step ID; a loop's {"$i": k} is i + k.
  const only = (arg: unknown, key: string) => !!arg && typeof arg === 'object' && !Array.isArray(arg) && Object.keys(arg).length === 1 && key in arg;
  const shown = (arg: unknown): string => {
    if (only(arg, '$ref')) return String((arg as { $ref: unknown }).$ref);
    if (only(arg, '$i')) {
      const k = Number((arg as { $i: unknown }).$i);
      return k === 0 ? 'i' : k > 0 ? 'i + ' + k : 'i - ' + -k;
    }
    return JSON.stringify(arg);
  };
  return operation + '(' + step.args.map(shown).join(', ') + ')' + (step.op === 'call' && (step.repeat ?? 1) > 1 ? ' × ' + step.repeat : '');
}

// Canonicalize object keys, but never reorder trace steps or their arguments.
// Check IDs alone say nothing about equivalence between two snapshots.
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, v) =>
    v && typeof v === 'object' && !Array.isArray(v)
      ? Object.fromEntries(
          Object.keys(v)
            .sort()
            .map((key) => [key, v[key]])
        )
      : v
  );
}

export type CheckKind = ReportEvidence['check']['kind'];
const methodNames: Record<CheckKind, string> = { trace: 'Trace', relation: 'Relation', z3: 'Z3', lean: 'Lean' };
// The check kinds a result's runs used, from their own checks, in a fixed order.
export function methodLabel(kinds: CheckKind[]): string {
  const used = (Object.keys(methodNames) as CheckKind[]).filter((kind) => kinds.includes(kind));
  return used.length ? used.map((kind) => methodNames[kind]).join(', ') : 'None recorded';
}
// Traces and relations observe the executions they ran; only a proof speaks for every input.
export const observedOnly = (kinds: CheckKind[]) =>
  kinds.length > 0 && kinds.every((kind) => kind === 'trace' || kind === 'relation');

// Link targets. A claim leads to the obligations that cite it; a run leads to the findings that rest on it.
export const obligationsOfClaim = (claimId: string, obligations: Obligation[]) =>
  obligations.filter((item) => item.claim_ids.includes(claimId)).map(refOf);
export const findingsOfRun = <T extends { runs: string[] }>(run: string, findings: T[]) =>
  findings.filter((item) => item.runs.includes(run));

export type StoredReplay = ReportEvidence['replays'][number];
export type ReplayDifference = StoredReplay['differences'][number];
// A replay in one line: why it could not run, its first observation or proof difference, or that it matched. An outcome or
// environment difference leaves the observations matching, and is listed apart by differenceText.
export function replaySummary(replay: Pick<StoredReplay, 'unavailable' | 'differences'>): string {
  if (replay.unavailable) return `Unavailable · ${replay.unavailable}`;
  if (!replay.differences.length) return 'Matched the recorded run.';
  const first = replay.differences.find((difference) => difference.field === null);
  if (first) return first.step === null ? 'Differs in proof status.' : `First difference · step ${first.step}`;
  return replay.differences.some((difference) => difference.field === 'outcome')
    ? 'Outcome differs; observations match.'
    : 'Environment differs; observations match.';
}
const valueText = (value: unknown, missing: string) =>
  value === null || value === undefined
    ? missing
    : typeof value === 'string'
      ? value
      : typeof value === 'object' && 'observed' in value
        ? describeOutcome(value.observed as Outcome)
        : JSON.stringify(value);
// One difference, recorded beside replayed: the run's outcome, an environment field, a proof status, or a step's observation.
export function differenceText(difference: ReplayDifference): string {
  const { field, step, observation, recorded, replayed } = difference;
  if (field === 'outcome') return `Run outcome · recorded ${valueText(recorded, 'None')} · replayed ${valueText(replayed, 'None')}`;
  if (field !== null) return `${field} · recorded ${valueText(recorded, 'None')} · replayed ${valueText(replayed, 'None')}`;
  if (step === null) return `Proof status · recorded ${valueText(recorded, 'None')} · replayed ${valueText(replayed, 'None')}`;
  return `Step ${step} · ${observation} · recorded ${valueText(recorded, 'Not reached')} · replayed ${valueText(replayed, 'Not reached')}`;
}

export function changedInputs(left: ReportEvidence[], right: ReportEvidence[]): string[] | null {
  if (!left.length || !right.length) return null;
  const changed: string[] = [];
  if (left.length !== right.length) changed.push('number of runs');
  const fields: [string, (record: ReportEvidence) => unknown][] = [
    ['check type', (e) => e.check.kind],
    ['qualification controls', (e) => e.check.controls],
    [
      'obligation mapping',
      (e) => [
        e.check.obligations,
        e.check.kind === 'trace'
          ? e.check.body.steps.map((step) => [step.expect.observation, step.expect.obligations])
          : null,
      ],
    ],
    ['entry point', (e) => e.check.body.entry_point],
    ['initial state', (e) => e.check.body.initial_state],
    [
      'operations or arguments',
      (e) => (e.check.kind === 'trace' ? e.check.body.steps.map(({ expect, ...input }) => input) : null),
    ],
    [
      'expected observations',
      (e) => (e.check.kind === 'trace' ? e.check.body.steps.map((step) => step.expect.outcome) : null),
    ],
    ['check body', (e) => (e.check.kind === 'trace' ? null : e.check.body)],
    ['execution environment', (e) => [e.run.image, e.run.tool]],
  ];
  for (const [label, read] of fields) {
    if (canonical(left.map(read)) !== canonical(right.map(read))) changed.push(label);
  }
  return changed;
}
