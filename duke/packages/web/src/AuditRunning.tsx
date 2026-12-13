import type { AuditDetail } from '@hypertrial/contracts';
import { useAuditActions } from './audit-actions';
import { currentSentence, eventSentence, formatTime, isRunningStatus, money } from './audit-model';
import { ErrorNotice } from './ui';

// The view while a run is live, or while Duke prepares it. Progress arrives by refetching the audit.
// Stop is offered once Hypertrial runs the audit; a preparation has no run to stop yet.
export default function AuditRunning({ audit }: { audit: AuditDetail }) {
  const { cancel } = useAuditActions(audit.id);
  const { meter, budget } = audit;
  const stoppable = !audit.preparing && isRunningStatus(audit.status);
  const events = audit.events.flatMap(event => { const text = eventSentence(event); return text ? [{ at: event.at, text }] : []; });
  const minutes = (seconds: number) => Math.round(seconds / 60);
  return <section className="audit-section run-panel" aria-label="Progress">
    <p className="run-now" role="status">{currentSentence(audit)}</p>
    <div className="meters">
      <Meter label="Spend" value={meter.spentDollars} max={budget.dollars} text={`${money(meter.spentDollars)} of ${money(budget.dollars)}`}/>
      <Meter label="Time" value={minutes(meter.elapsedSeconds)} max={minutes(budget.wallClockSeconds)} text={`${minutes(meter.elapsedSeconds)} of ${minutes(budget.wallClockSeconds)} minutes`}/>
    </div>
    <small className="rounds">Specification rounds {meter.rounds.scl} of {budget.sclRounds} · Verification rounds {meter.rounds.ivl} of {budget.ivlRounds}</small>
    {stoppable && <div className="section-actions"><button className="button secondary" disabled={cancel.isPending} onClick={() => cancel.mutate()}>Stop Audit</button></div>}
    <ErrorNotice error={cancel.error}/>
    <details className="activity">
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
