import { useState } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';
import type { NativeEvidence, ReportEvidence } from '@hypertrial/contracts';
import { getEvidence, replayEvidence } from './api';
import { comparedPairs, proofLabels, relationSides, replayDiffSteps, replaySteps, replaySummary, type ReplayStep } from './report-model';
import { checkerText, evidenceFields, nativeOutcomeLabel, operationLabel } from './report-workspace-model';
import { ErrorNotice } from './ui';

export const evidenceQuery = (auditId: string, digest: string, run: string) => ({
  queryKey: ['evidence', auditId, digest, run],
  queryFn: () => getEvidence(auditId, digest, run),
  staleTime: Infinity,
  retry: false,
});

interface EvidenceProps {
  auditId: string;
  digest: string;
  runs: string[];
  // Runs, and the native run, that disagree with the result. Each opens like a run and is marked as a conflict.
  conflicts?: string[];
  // The obligation's statement, shown beside a proof's checked statement so a weaker theorem is visible.
  statement?: string;
  highlightFor?: string;
}
export function EvidenceView({ auditId, digest, runs, conflicts = [], statement, highlightFor }: EvidenceProps) {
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
        />
      ))}
      {conflicting.map((run) => (
        <EvidenceRun key={`conflict:${digest}:${run}`} auditId={auditId} digest={digest} run={run} statement={statement} conflicting />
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
        <button className="button secondary" aria-expanded={open} onClick={() => setOpen(!open)}>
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
        />
      )}
    </div>
  );
}

// A relation's premise, its two executions as trace steps, and each pair it compared with the values the two sides observed.
function RelationDetails({ check, run }: { check: Extract<ReportEvidence['check'], { kind: 'relation' }>; run: ReportEvidence['run'] }) {
  const [left, right] = relationSides(check, run);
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
      <Execution steps={left} />
      <strong>Right Execution</strong>
      <Execution steps={right} />
      <strong>Compared Pairs</strong>
      <ul>
        {comparedPairs(run).map((pair) => (
          <li key={`${pair.left}:${pair.right}`} data-same={String(pair.same)}>
            <code>{pair.left}</code> observed {pair.leftValue} · <code>{pair.right}</code> observed {pair.rightValue} ·{' '}
            {pair.same ? 'Same' : <span className="rw-differs">Differs</span>}
          </li>
        ))}
      </ul>
    </>
  );
}

function Execution({ steps }: { steps: ReplayStep[] }) {
  return (
    <ol className="rw-trace">
      {steps.map((step) => (
        <li key={step.step}>
          <code>{step.step}</code>
          <Outcomes step={step} expected={false} />
          <small>
            {step.observation} · {step.obligations.join(', ')}
          </small>
        </li>
      ))}
    </ol>
  );
}

// Replayed is set only beside a replay; null is a step the replay did not reach. A relation's executions show no expected outcome,
// since a relation's expectations are guesses that do not decide it.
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
}: {
  auditId: string;
  digest: string;
  evidence: ReportEvidence;
  steps: ReplayStep[];
  runDigest: string;
  statement?: string;
  replayable: boolean;
}) {
  const { check, run } = evidence;
  const fields = evidenceFields(evidence);
  // A replay re-runs the recorded check on the pinned revision. Its result is shown here and not stored.
  const replay = useMutation({ mutationFn: () => replayEvidence(auditId, digest, runDigest) });
  const result = replay.data;
  const compared = check.kind === 'trace' && result?.replayed ? replayDiffSteps(check, run, result.replayed, result.differences) : undefined;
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
          <span aria-live="polite">{replay.isPending && 'Replaying…'}</span>
        </div>
      )}
      <ErrorNotice error={replay.error} />
      {result?.replayed && <p role="status">{replaySummary(result.differences.length)}</p>}
      {result && !result.replayed && (
        <p className="notice" role="status">
          {result.missing ?? 'The replay produced no run.'}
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
                    {step.observation} · {step.obligations.join(', ')}
                  </small>
                </li>
              );
            })}
          </ol>
        </>
      ) : check.kind === 'relation' ? (
        <RelationDetails check={check} run={run} />
      ) : (
        <>
          <h4>{check.kind === 'lean' ? 'Lean Proof' : 'Z3 Proof'}</h4>
          {statement && (
            <>
              <strong>Obligation</strong>
              <p>{statement}</p>
            </>
          )}
          {result?.replayed ? (
            <>
              <p>Recorded · {proofText(run.proof)}</p>
              <p>Replayed · {proofText(result.replayed.proof)}</p>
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
