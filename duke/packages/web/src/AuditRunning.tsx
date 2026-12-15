import { useQuery } from '@tanstack/react-query';
import type { AuditDetail } from '@hypertrial/contracts';
import { useAuditActions } from './audit-actions';
import { currentSentence, eventSentence, formatTime, isRunningStatus, money } from './audit-model';
import { ErrorNotice } from './ui';
import { getProgress } from './api';
import { useWorkspace } from './workspace';
import './workflow-review.css';

// The view while a run is live, or while Duke prepares it. Progress arrives by refetching the audit.
// Stop is offered once Hypertrial runs the audit; a preparation has no run to stop yet.
export default function AuditRunning({ audit }: { audit: AuditDetail }) {
  const { review } = useWorkspace();
  const progress = useQuery({ queryKey: ['progress', audit.id], queryFn: () => getProgress(audit.id), enabled: review, refetchInterval: review ? 5000 : false });
  const { cancel } = useAuditActions(audit.id);
  const { meter, budget } = audit;
  const stoppable = !audit.preparing && isRunningStatus(audit.status);
  const events = audit.events.flatMap(event => { const text = eventSentence(event); return text ? [{ at: event.at, text }] : []; });
  const duration = (seconds: number) => seconds < 60 ? Math.floor(seconds) + 's' : Math.floor(seconds / 60) + 'm ' + Math.floor(seconds % 60) + 's';
  const minutes = (seconds: number) => Math.round(seconds / 60);
  return <section className={`audit-section run-panel ${review ? "workflow-review workflow-running" : ""}`} aria-label="Progress">
    <p className="run-now" role="status">{currentSentence(audit)}</p>
    {review && <><p className="workflow-eyebrow">Live Progress</p><div className="workflow-progress-counts">{([['Claims', progress.data?.claims], ['Obligations', progress.data?.obligations], ['Checks', progress.data?.checks], ['Settled', progress.data?.settled]] as const).map(([label, count]) => <div key={label}><strong>{count ?? '—'}</strong><span>{label}</span></div>)}</div>{progress.isError && <p className="page-description" role="status">Progress counts are unavailable. Activity and usage remain visible below.</p>}</>}
    <div className="meters">
      <Meter label="Spend" value={meter.spentDollars} max={budget.dollars} text={`${money(meter.spentDollars)} of ${money(budget.dollars)}`}/>
      <Meter label="Time" value={meter.elapsedSeconds} max={budget.wallClockSeconds} text={review ? `${duration(meter.elapsedSeconds)} of ${duration(budget.wallClockSeconds)}` : `${minutes(meter.elapsedSeconds)} of ${minutes(budget.wallClockSeconds)} minutes`}/>
    </div>
    <small className="rounds">Claim rounds {meter.rounds.cas} of {budget.sclRounds} · Obligation rounds {meter.rounds.fas} of {budget.sclRounds} · Verification rounds {meter.rounds.ivl} of {budget.ivlRounds}{meter.rounds.reentry > 0 && <> · Re-entry rounds {meter.rounds.reentry} of {budget.sclRounds}</>}</small>
    {stoppable && <div className="section-actions"><button className="button secondary" disabled={cancel.isPending} onClick={() => cancel.mutate()}>Stop Audit</button></div>}
    <ErrorNotice error={cancel.error}/>
    <details className="activity" open={review ? true : undefined}>
      <summary>Activity Log</summary>
      {events.length === 0 && <p className="page-description">Nothing has happened yet.</p>}
      {events.length > 0 && <ol className="run-log">
        {events.map((event, index) => <li key={`${event.at}-${index}`}><time dateTime={event.at}>{formatTime(event.at)}</time><span>{event.text}</span></li>)}
      </ol>}
    </details>
  </section>;
}

// A bar with its value in words. The bar is a progress bar for assistive technology, with its label and value.
// A budget of zero has no scale, so the bar's top is one; the text says what was spent.
function Meter({ label, value, max, text }: { label: string; value: number; max: number; text: string }) {
  const top = max > 0 ? max : 1;
  const now = Math.min(Math.max(value, 0), top);
  return <div className="meter">
    <div className="meter-head"><span>{label}</span><span>{text}</span></div>
    <div className="meter-track" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={top} aria-valuenow={now} aria-valuetext={text}>
      <span className="meter-fill" style={{ width: `${(now / top) * 100}%` }}/>
    </div>
  </div>;
}
