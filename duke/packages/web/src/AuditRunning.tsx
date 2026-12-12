import type { AuditDetail } from '@hypertrial/contracts';
import { useAuditActions } from './audit-actions';
import { eventSentence, formatTime, money, statusSentence } from './audit-model';
import { ErrorNotice } from './ui';

// The view while a run is live, or while a run that stopped is waiting for Resume Audit. Progress arrives by refetching the audit.
export default function AuditRunning({ audit, projectId }: { audit: AuditDetail; projectId: string }) {
  const { run, cancel } = useAuditActions(audit.id, projectId);
  const live = audit.meter.running !== null;
  const { meter, budget } = audit;
  const events = audit.events.flatMap(event => { const text = eventSentence(event); return text ? [{ at: event.at, text }] : []; });
  return <section className="audit-section" aria-labelledby="progress-title">
    <h2 id="progress-title">Progress</h2>
    <p className="audit-status">{live ? statusSentence(audit) : 'The run is not active. Resume it to continue.'}</p>
    <dl className="review-scope">
      <div><dt>Spend</dt><dd>{money(meter.spentDollars)} of {money(budget.dollars)}</dd></div>
      <div><dt>Elapsed</dt><dd>{Math.round(meter.elapsedSeconds)} of {budget.wallClockSeconds} seconds</dd></div>
      <div><dt>Specification Rounds</dt><dd>{meter.rounds.scl} of {budget.sclRounds}</dd></div>
      <div><dt>Verification Rounds</dt><dd>{meter.rounds.ivl} of {budget.ivlRounds}</dd></div>
    </dl>
    <div className="section-actions">
      {live
        ? <button className="button secondary" disabled={cancel.isPending} onClick={() => cancel.mutate()}>Cancel Audit</button>
        : <button className="button primary" disabled={run.isPending} onClick={() => run.mutate()}>Resume Audit</button>}
    </div>
    <ErrorNotice error={run.error ?? cancel.error}/>
    <h2 className="activity-title">Activity</h2>
    {events.length === 0 && <p className="page-description">Nothing has happened yet.</p>}
    {events.length > 0 && <ol className="run-log">
      {events.map((event, index) => <li key={`${event.at}-${index}`}><time dateTime={event.at}>{formatTime(event.at)}</time><span>{event.text}</span></li>)}
    </ol>}
  </section>;
}
