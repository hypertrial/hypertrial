import type { NativeEvidence, ReportEvidence, ReportPage } from '@hypertrial/contracts';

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
export function operationLabel(step: TraceStep) {
  const operation = step.op === 'construct' ? step.target : step.receiver + '.' + step.method;
  return operation + '(' + step.args.map((arg) => JSON.stringify(arg)).join(', ') + ')';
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
