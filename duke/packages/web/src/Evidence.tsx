import { useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import type { NativeEvidence, ReportEvidence } from '@hypertrial/contracts';
import { getEvidence, replayEvidence } from './api';
import { comparedPairs, proofLabels, relationSides, replayDiffSteps, replaySteps, type ReplayStep } from './report-model';
import { checkerText, differenceText, evidenceFields, findingsOfRun, nativeOutcomeLabel, operationLabel, replaySummary } from './report-workspace-model';
import { ErrorNotice } from './ui';

export const evidenceQuery = (auditId: string, digest: string, run: string) => ({
  queryKey: ['evidence', auditId, digest, run],
  queryFn: () => getEvidence(auditId, digest, run),
  staleTime: Infinity,
  retry: false,
});

// Where a run's links lead in the report. A result opens by its obligation reference, a finding by its digest.
export interface ReportLinks {
  open: (id: string) => void;
  // Whether the report holds a result for an obligation reference. A reference it does not hold reads as plain text.
  reachable: (ref: string) => boolean;
  // The report's findings, so a run lists the findings that rest on it.
  findings: { digest: string; id: string; runs: string[] }[];
}

// An obligation reference, opened as its result when the report holds one.
export function Reference({ id, links }: { id: string; links?: ReportLinks }) {
  if (!links?.reachable(id)) return <code>{id}</code>;
  return (
    <button className="text-button" onClick={() => links.open(id)}>
      <code>{id}</code>
    </button>
  );
}

export function References({ refs, links }: { refs: string[]; links?: ReportLinks }) {
  return (
    <>
      {refs.map((ref, i) => (
        <span key={`${i}:${ref}`}>
          {i > 0 && ', '}
          <Reference id={ref} links={links} />
        </span>
      ))}
    </>
  );
}

interface EvidenceProps {
  auditId: string;
  digest: string;
  runs: string[];
  // Runs, and the native run, that disagree with the result. Each opens like a run and is marked as a conflict.
  conflicts?: string[];
  // The obligation's statement, shown beside a proof's checked statement so a weaker theorem is visible.
  statement?: string;
  highlightFor?: string;
  links?: ReportLinks;
}
export function EvidenceView({ auditId, digest, runs, conflicts = [], statement, highlightFor, links }: EvidenceProps) {
  const replayed = [...new Set(runs)];
  const conflicting = [...new Set(conflicts)].filter((run) => !replayed.includes(run));
  if (!replayed.length && !conflicting.length) return <p>No evidence runs are recorded.</p>;
  return (
    <>
      {replayed.map((run, i) => (
        <EvidenceRun
          key={`${digest}:${run}`}
          auditId={auditId}
          digest={digest}
          run={run}
          statement={statement}
          highlightFor={i === 0 ? highlightFor : undefined}
          links={links}
        />
      ))}
      {conflicting.map((run) => (
        <EvidenceRun key={`conflict:${digest}:${run}`} auditId={auditId} digest={digest} run={run} statement={statement} conflicting links={links} />
      ))}
    </>
  );
}

function EvidenceRun({
  auditId,
  digest,
  run,
  statement,
  conflicting = false,
  highlightFor,
  links,
}: Omit<EvidenceProps, 'runs' | 'conflicts'> & { run: string; conflicting?: boolean }) {
  const [open, setOpen] = useState(false);
  const query = useQuery({ ...evidenceQuery(auditId, digest, run), enabled: open || !!highlightFor });
  const evidence = query.data;
  const steps = evidence && 'run' in evidence && evidence.check.kind === 'trace' ? replaySteps(evidence.check, evidence.run) : [];
  const mismatch = highlightFor && steps.find((step) => step.matched === false && step.obligations.includes(highlightFor));
  const outcome = evidence && ('native' in evidence ? nativeOutcomeLabel(evidence.native.outcome) : evidence.run.outcome);
  return (
    <div className="rw-evidence">
      {mismatch && (
        <div className="rw-mismatch">
          <strong>First mismatch · {mismatch.step}</strong>
          <Outcomes step={mismatch} />
        </div>
      )}
      <div className="section-actions">
        <button
          className="button secondary"
          aria-expanded={open}
          aria-label={`${open ? 'Hide' : 'Show'} Evidence for Run ${run.slice(0, 10)}`}
          onClick={() => setOpen(!open)}
        >
          {open ? 'Hide Evidence' : 'Show Evidence'}
        </button>
        <code title={run}>Run {run.slice(0, 10)}</code>
        {conflicting && <span className="rw-conflict">Conflicts With This Result</span>}
        {outcome && <span>{outcome}</span>}
      </div>
      {query.isFetching && <p role="status">Loading evidence…</p>}
      {query.error && (
        <>
          <ErrorNotice error={query.error} />
          <button className="text-button" onClick={() => void query.refetch()}>
            Retry Evidence
          </button>
        </>
      )}
      {open && evidence && 'native' in evidence && <NativeDetails native={evidence.native} />}
      {open && evidence && 'run' in evidence && (
        <EvidenceDetails
          auditId={auditId}
          digest={digest}
          evidence={evidence}
          steps={steps}
          runDigest={run}
          statement={statement}
          replayable={!conflicting}
          links={links}
        />
      )}
    </div>
  );
}

// A relation's premise, its two executions as trace steps, and each pair it compared with the values the two sides observed.
function RelationDetails({ check, run, links }: { check: Extract<ReportEvidence['check'], { kind: 'relation' }>; run: ReportEvidence['run']; links?: ReportLinks }) {
  const [left, right] = relationSides(check, run);
  const paired = new Set((run.pairs ?? []).flatMap((pair) => [pair.left, pair.right]));
  return (
    <>
      <h4>Relation</h4>
      <strong>Premise</strong>
      <p>{check.body.premise}</p>
      <ul>
        {check.body.premise_sources.map((source, i) => (
          <li key={i}>
            <code>{`${source.path}${source.lines ? `:${source.lines.join('–')}` : ''}`}</code>
          </li>
        ))}
      </ul>
      <p>
        Entry point <code>{check.body.entry_point}</code>
      </p>
      <strong>Left Execution</strong>
      <Execution steps={left} paired={paired} links={links} />
      <strong>Right Execution</strong>
      <Execution steps={right} paired={paired} links={links} />
      <strong>Compared Pairs</strong>
      <ul>
        {comparedPairs(run).map((pair) => (
          <li key={`${pair.left}:${pair.right}`} data-same={String(pair.same)}>
            <code>{pair.left}</code> observed {pair.leftValue} · <code>{pair.right}</code> observed {pair.rightValue} ·{' '}
            {!pair.compared ? 'Not compared' : pair.same ? 'Same' : <span className="rw-differs">Differs</span>}
          </li>
        ))}
      </ul>
    </>
  );
}

function Execution({ steps, paired, links }: { steps: ReplayStep[]; paired: Set<string>; links?: ReportLinks }) {
  return (
    <ol className="rw-trace">
      {steps.map((step) => (
        <li key={step.step}>
          <code>{step.step}</code>
          <Outcomes step={step} expected={!paired.has(step.observation)} />
          <small>
            {step.observation} · <References refs={step.obligations} links={links} />
          </small>
        </li>
      ))}
    </ol>
  );
}

// Replayed is set only beside a replay; null is a step the replay did not reach. A relation's paired calls show no expected outcome,
// since those are guesses that do not decide it; every other step sets the starting condition and must match.
function Outcomes({ step, replayed, expected = true }: { step: ReplayStep; replayed?: string | null; expected?: boolean }) {
  return (
    <div className="rw-outcomes">
      {expected && (
        <div>
          <span>Expected</span>
          <code>{step.expected}</code>
        </div>
      )}
      <div>
        <span>{replayed === undefined ? 'Observed' : 'Recorded'}</span>
        <code>{step.observed ?? 'Not reached'}</code>
      </div>
      {replayed !== undefined && (
        <div>
          <span>Replayed</span>
          <code>{replayed ?? 'Not reached'}</code>
        </div>
      )}
    </div>
  );
}

const proofText = (proof: { status: keyof typeof proofLabels } | null | undefined) =>
  proof ? proofLabels[proof.status] : 'Proof result unavailable';

// The target's own tests are not a trace or proof: no check, no replay, only the outcome, the command and its output.
function NativeDetails({ native }: { native: NativeEvidence['native'] }) {
  return (
    <section className="rw-record">
      <h4>Target's Own Tests</h4>
      <p>{nativeOutcomeLabel(native.outcome)}</p>
      <p>
        <code>{native.command.join(' ')}</code>
      </p>
      <details>
        <summary>Recorded Output</summary>
        <pre>{native.output || 'No output recorded.'}</pre>
      </details>
    </section>
  );
}

function EvidenceDetails({
  auditId,
  digest,
  evidence,
  steps,
  runDigest,
  statement,
  replayable,
  links,
}: {
  auditId: string;
  digest: string;
  evidence: ReportEvidence;
  steps: ReplayStep[];
  runDigest: string;
  statement?: string;
  replayable: boolean;
  links?: ReportLinks;
}) {
  const { check, run, replays } = evidence;
  const fields = evidenceFields(evidence);
  const queryClient = useQueryClient();
  // A replay re-runs the recorded check on the pinned revision and is stored under this run, so the list reloads to show it.
  const replay = useMutation({
    mutationFn: () => replayEvidence(auditId, digest, runDigest),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: evidenceQuery(auditId, digest, runDigest).queryKey }),
  });
  // The newest stored replay that ran is the one the recorded run is compared with.
  const ran = replays.filter((item) => item.replayed);
  const latest = ran[ran.length - 1];
  const compared = check.kind === 'trace' && latest?.replayed ? replayDiffSteps(check, run, latest.replayed, latest.differences) : undefined;
  const findings = links ? findingsOfRun(runDigest, links.findings) : [];
  return (
    <section className="rw-record">
      {replayable && (
        <div className="section-actions">
          <button
            className="button secondary"
            aria-label={`Replay Run ${runDigest.slice(0, 10)}`}
            disabled={replay.isPending}
            onClick={() => replay.mutate()}
          >
            Replay
          </button>
          <span aria-live="polite">
            {replay.isPending
              ? 'Replaying…'
              : replay.data && replaySummary({ unavailable: replay.data.missing, differences: replay.data.differences })}
          </span>
        </div>
      )}
      <ErrorNotice error={replay.error} />
      {replays.length > 0 && (
        <>
          <h4>Replays</h4>
          <ol className="rw-replays">
            {replays.map((item) => {
              const first = item.differences.find((difference) => difference.field === null);
              const outcome = item.differences.find((difference) => difference.field === 'outcome');
              return (
                <li key={item.digest} data-unavailable={String(item.unavailable !== null)}>
                  <code title={item.digest}>Replay {item.digest.slice(0, 10)}</code> · <strong>{replaySummary(item)}</strong>
                  {first && <p>{differenceText(first)}</p>}
                  {outcome && <p>{differenceText(outcome)}</p>}
                  {item.differences
                    .filter((difference) => difference.field !== null && difference.field !== 'outcome')
                    .map((difference, i) => (
                      <p key={i}>Environment · {differenceText(difference)}</p>
                    ))}
                </li>
              );
            })}
          </ol>
        </>
      )}
      <p>
        Obligations · <References refs={check.obligations} links={links} />
      </p>
      {findings.length > 0 && (
        <p>
          Findings ·{' '}
          {findings.map((item, i) => (
            <span key={item.digest}>
              {i > 0 && ', '}
              <button className="text-button" onClick={() => links?.open(item.digest)}>
                {item.id}
              </button>
            </span>
          ))}
        </p>
      )}
      {check.kind === 'trace' ? (
        <>
          <h4>Recorded Trace</h4>
          <p>
            Entry point <code>{check.body.entry_point}</code>
          </p>
          <p>
            Initial State: <code>{JSON.stringify(check.body.initial_state)}</code>
          </p>
          <ol className="rw-trace">
            {steps.map((step, index) => {
              const diff = compared?.[index];
              return (
                <li key={step.step} data-match={String(step.matched)}>
                  <div className="section-head">
                    <code>
                      {step.step} · {operationLabel(fields.steps[index])}
                    </code>
                    <span>
                      <strong>{step.matched === false ? 'Mismatch' : step.matched ? 'Matched' : 'Unreached'}</strong>
                      {diff?.differs && <span className="rw-differs">Differs</span>}
                    </span>
                  </div>
                  <Outcomes step={step} replayed={diff?.replayed} />
                  <small>
                    {step.observation} · <References refs={step.obligations} links={links} />
                  </small>
                </li>
              );
            })}
          </ol>
        </>
      ) : check.kind === 'relation' ? (
        <RelationDetails check={check} run={run} links={links} />
      ) : (
        <>
          <h4>{check.kind === 'lean' ? 'Lean Proof' : 'Z3 Proof'}</h4>
          {statement && (
            <>
              <strong>Obligation</strong>
              <p>{statement}</p>
            </>
          )}
          {latest?.replayed ? (
            <>
              <p>Recorded · {proofText(run.proof)}</p>
              <p>Replayed · {proofText(latest.replayed.proof)}</p>
            </>
          ) : (
            <p>{proofText(run.proof)}</p>
          )}
          <p>{run.proof?.detail}</p>
          {fields.counterexample && (
            <>
              <strong>Counterexample</strong>
              <pre>{fields.counterexample}</pre>
            </>
          )}
          <strong>Checked Statement</strong>
          <pre>{check.body.stated_property}</pre>
          {check.kind === 'lean' && check.body.theorem && (
            <p>
              Theorem <code>{check.body.theorem}</code>
            </p>
          )}
          <strong>Assumptions</strong>
          {check.body.assumptions.length ? (
            <ul>
              {check.body.assumptions.map((assumption, i) => (
                <li key={i}>{assumption}</li>
              ))}
            </ul>
          ) : (
            <p>None stated</p>
          )}
          <strong>Model Links</strong>
          {check.body.model_of.length ? (
            <ul>
              {check.body.model_of.map((link, i) => (
                <li key={i}>
                  <code>
                    {link.target}.{link.operation}
                  </code>{' '}
                  · <code>{`${link.path}${link.lines ? `:${link.lines.join('–')}` : ''}`}</code> · {link.transitions}
                </li>
              ))}
            </ul>
          ) : (
            <p>No model link</p>
          )}
          <strong>Checker</strong>
          <p>{checkerText(run.tool.checker)}</p>
          <details>
            <summary>Proof Body</summary>
            <pre>{JSON.stringify(check.body, null, 2)}</pre>
          </details>
        </>
      )}
      {fields.unattempted.length > 0 && <p>Unattempted steps · {fields.unattempted.join(', ')}</p>}
      {run.limits?.map((limit, i) => (
        <p key={i}>{limit}</p>
      ))}
      <details>
        <summary>Run and Check Records</summary>
        <code>{runDigest}</code>
        <pre>{JSON.stringify(evidence, null, 2)}</pre>
      </details>
    </section>
  );
}
