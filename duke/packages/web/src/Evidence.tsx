import { useState } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';
import type { ReportEvidence } from '@hypertrial/contracts';
import { getEvidence, replayEvidence } from './api';
import { proofLabels, replayDiffSteps, replaySteps, replaySummary, type ReplayStep } from './report-model';
import { evidenceFields, operationLabel } from './report-workspace-model';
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
  highlightFor?: string;
}
export function EvidenceView({ auditId, digest, runs, highlightFor }: EvidenceProps) {
  if (!runs.length) return <p>No evidence runs are recorded.</p>;
  return (
    <>
      {[...new Set(runs)].map((run, i) => (
        <EvidenceRun
          key={`${digest}:${run}`}
          auditId={auditId}
          digest={digest}
          run={run}
          highlightFor={i === 0 ? highlightFor : undefined}
        />
      ))}
    </>
  );
}

function EvidenceRun({ auditId, digest, run, highlightFor }: Omit<EvidenceProps, 'runs'> & { run: string }) {
  const [open, setOpen] = useState(false);
  const query = useQuery({ ...evidenceQuery(auditId, digest, run), enabled: open || !!highlightFor });
  const evidence = query.data;
  const steps = evidence?.check.kind === 'trace' ? replaySteps(evidence.check, evidence.run) : [];
  const mismatch = highlightFor && steps.find((step) => step.matched === false && step.obligations.includes(highlightFor));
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
        {evidence && <span>{evidence.run.outcome}</span>}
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
      {open && evidence && <EvidenceDetails auditId={auditId} digest={digest} evidence={evidence} steps={steps} runDigest={run} />}
    </div>
  );
}

// Replayed is set only beside a replay; null is a step the replay did not reach.
function Outcomes({ step, replayed }: { step: ReplayStep; replayed?: string | null }) {
  return (
    <div className="rw-outcomes">
      <div>
        <span>Expected</span>
        <code>{step.expected}</code>
      </div>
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

function EvidenceDetails({
  auditId,
  digest,
  evidence,
  steps,
  runDigest,
}: {
  auditId: string;
  digest: string;
  evidence: ReportEvidence;
  steps: ReplayStep[];
  runDigest: string;
}) {
  const { check, run } = evidence;
  const fields = evidenceFields(evidence);
  // A replay re-runs the recorded check on the pinned revision. Its result is shown here and not stored.
  const replay = useMutation({ mutationFn: () => replayEvidence(auditId, digest, runDigest) });
  const result = replay.data;
  const compared = check.kind === 'trace' && result?.replayed ? replayDiffSteps(check, run, result.replayed, result.differences) : undefined;
  return (
    <section className="rw-record">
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
          <p>Preconditions · {check.body.preconditions.join(', ') || 'None recorded'}</p>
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
      ) : (
        <>
          <h4>{check.kind === 'lean' ? 'Lean Proof' : 'Z3 Proof'}</h4>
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
