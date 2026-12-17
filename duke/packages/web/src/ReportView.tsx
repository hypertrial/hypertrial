import { useId, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { AuditDetail } from '@hypertrial/contracts';
import { getRecord, RequestError } from './api';
import { statusSentence } from './audit-model';
import DecisionDialog from './DecisionDialog';
import ReportFile from './ReportFile';
import { buildReportView, gapLabels, proofLabels, readReplay, type BugLine, type FasRecord, type FindingRecord, type GapRecord, type ObligationRecord, type ReportRecord, type ResultLine, type RunRecord } from './report-model';
import SuspectedDefects from './SuspectedDefects';
import { ErrorNotice } from './ui';

// A record the audit does not hold reads as undefined, which is missing material. Any other failure is an error and propagates.
async function readRecord<T>(auditId: string, digest: string): Promise<T | undefined> {
  return getRecord<T>(auditId, digest).catch(error => {
    if (error instanceof RequestError && error.status === 404) return undefined;
    throw error;
  });
}

// The report and the records it names, read by digest from the audit's head. Obligations are keyed by their ID@version reference.
async function loadReport(auditId: string, digest: string) {
  const report = await getRecord<ReportRecord>(auditId, digest);
  const fas = await getRecord<FasRecord>(auditId, report.fas);
  const [obligations, findings, gaps] = await Promise.all([
    Promise.all(fas.obligations.map(item => getRecord<ObligationRecord>(auditId, item))),
    Promise.all(report.findings.map(item => getRecord<FindingRecord>(auditId, item))),
    Promise.all(report.gaps.map(async item => ({ digest: item, ...await getRecord<GapRecord>(auditId, item) }))),
  ]);
  const byRef = Object.fromEntries(obligations.map(item => [`${item.id}@${item.version}`, item.statement]));
  return buildReportView(report, { obligations: byRef, findings, gaps });
}

// The runs a finding or result rests on, each with its check: the steps the check expects and what the run observed for them. Loaded only on Replay.
const loadReplay = (auditId: string, runs: string[]) => readReplay(runs, <T,>(digest: string) => readRecord<T>(auditId, digest));

const outcomeLabels: Record<RunRecord['outcome'], string> = { passed: 'Passed', failed: 'Failed', error: 'Error', stopped: 'Stopped' };

// The report: a draft to review, or the published one, read-only. Completing review is the one action, in two steps.
export default function ReportView({ audit, published }: { audit: AuditDetail; published: boolean }) {
  const digest = audit.report?.digest;
  const report = useQuery({ queryKey: ['report', audit.id, digest], queryFn: () => loadReport(audit.id, digest!), enabled: !!digest });
  const [completing, setCompleting] = useState(false);
  const [notice, setNotice] = useState<string>();
  if (!digest) return <section className="audit-section" aria-labelledby="report-title"><h2 id="report-title">Report</h2><p className="page-description">The report is not ready to show.</p></section>;
  const view = report.data;
  return <section className="audit-section" aria-labelledby="report-title">
    <h2 id="report-title">Report</h2>
    <p className="audit-status">{statusSentence(audit)}</p>
    {view && <p className="page-description">{view.summary}</p>}
    {published && <dl className="review-scope">
      <div><dt>Report Fingerprint</dt><dd className="fingerprint"><code>{digest}</code></dd></div>
      {audit.report?.htmlPath && <div><dt>Exported HTML</dt><dd><code>{audit.report.htmlPath}</code></dd></div>}
    </dl>}
    {published && audit.report?.htmlPath && <div className="section-actions"><ReportFile auditId={audit.id} htmlPath={audit.report.htmlPath}/></div>}
    {notice && <div className="notice" role="status"><p>{notice}</p></div>}
    <ErrorNotice error={report.error}/>
    {view && view.bugs.length === 0 && <p className="page-description">No supported bugs were found.</p>}
    {view && <>
      <h3>Supported Bugs</h3>
      {view.bugs.length === 0 && <p className="claim-meta">None.</p>}
      {view.bugs.map(bug => <BugItem key={bug.id} auditId={audit.id} bug={bug}/>)}
      <h3>Established Results</h3>
      <ResultList auditId={audit.id} rows={view.established}/>
      <h3>Model Results with Gaps</h3>
      <ResultList auditId={audit.id} rows={view.modelGaps}/>
      <SuspectedDefects items={view.suspected}/>
      <h3>Gaps</h3>
      {/* shortcut: the classic view lists gaps in report order with no cornerstone or affected claims, which the review workspace ranks from report-view; upgrade when classic reads report-view or is retired. */}
      {view.gaps.length === 0 && <p className="claim-meta">None.</p>}
      <ul className="report-list">{view.gaps.map(gap => <li key={gap.digest}>
        <p><span className="gap-label">{gapLabels[gap.label]}</span> <code>{gap.ref}</code></p>
        <p>{gap.reason}</p>
        {gap.outOfDate && <span className="out-of-date">Out of date</span>}
      </li>)}</ul>
    </>}
    {!published && <div className="approve-bar">
      <p className="claim-meta">Completing review records exactly this report.</p>
      <button className="button primary" disabled={!view} onClick={() => setCompleting(true)}>Mark Review Complete</button>
    </div>}
    {completing && <DecisionDialog kind="review.complete" audit={audit} digest={digest} close={() => setCompleting(false)} refused={setNotice}/>}
  </section>;
}

function ResultList({ auditId, rows }: { auditId: string; rows: ResultLine[] }) {
  if (rows.length === 0) return <p className="claim-meta">None.</p>;
  return <ul className="report-list">{rows.map(row => <li key={row.obligation}>
    <p>{row.statement} <code>{row.obligation}</code></p>
    {row.limits.length > 0 && <small className="claim-meta">Limits: {row.limits.join('; ')}</small>}
    {!row.fresh && <span className="out-of-date">Out of date</span>}
    <ReplayControl auditId={auditId} name={row.obligation} runs={row.replay}/>
  </li>)}</ul>;
}

function BugItem({ auditId, bug }: { auditId: string; bug: BugLine }) {
  return <article className="report-item">
    <p><strong>{bug.obligation}</strong></p>
    <p>{bug.finding}</p>
    {bug.disputed.length > 0 && <div className="notice"><p><strong>Requirement Disputed.</strong> Its sources disagree about a requirement this bug rests on, and no one has settled it. It is still a bug.</p><ul>{bug.disputed.map(question => <li key={question}>{question}</li>)}</ul></div>}
    <ReplayControl auditId={auditId} name={bug.obligation} runs={bug.runs}/>
  </article>;
}

// Replay opens the runs a finding or result rests on. A finding or result with no runs has missing material: a gap, in words.
function ReplayControl({ auditId, name, runs }: { auditId: string; name: string; runs: string[] }) {
  const [open, setOpen] = useState(false);
  const panel = useId();
  if (runs.length === 0) return <p className="claim-meta"><span className="gap-label">Gap</span> No replay runs are recorded.</p>;
  return <>
    <button className="button secondary" aria-expanded={open} aria-controls={open ? panel : undefined} onClick={() => setOpen(!open)}>Replay</button>
    {open && <div id={panel}><Replay auditId={auditId} name={name} runs={runs}/></div>}
  </>;
}

function Replay({ auditId, name, runs }: { auditId: string; name: string; runs: string[] }) {
  const replay = useQuery({ queryKey: ['replay', auditId, runs.join(',')], queryFn: () => loadReplay(auditId, runs) });
  if (replay.error) return <ErrorNotice error={replay.error}/>;
  if (!replay.data) return <p className="claim-meta" role="status">Loading the replay…</p>;
  return <div className="replay">{replay.data.map((view, index) => <div key={index}>
    {view.kind === 'gap' && <p className="claim-meta"><span className="gap-label">Gap</span> {view.reason}</p>}
    {view.kind === 'proof' && <>
      <p className="claim-meta">Run {index + 1}: {outcomeLabels[view.outcome]}</p>
      <p className="claim-meta">This run is a proof. Its status is {proofLabels[view.status]}.</p>
    </>}
    {view.kind === 'steps' && <>
      <p className="claim-meta">Run {index + 1}: {outcomeLabels[view.outcome]}</p>
      {view.steps.length === 0 && <p className="claim-meta">This run has no trace steps to replay.</p>}
      {view.steps.length > 0 && <table className="replay-table" aria-label={`${name}, run ${index + 1}`}>
        <thead><tr><th>Step</th><th>Observation</th><th>Obligations</th><th>Expected</th><th>Observed</th></tr></thead>
        <tbody>{view.steps.map(step => <tr key={step.step} className={step.matched === false ? 'mismatch' : undefined}>
          <td data-label="Step"><code>{step.step}</code></td>
          <td data-label="Observation"><code>{step.observation}</code></td>
          <td data-label="Obligations"><code>{step.obligations.join(', ')}</code></td>
          <td data-label="Expected">{step.expected}</td>
          <td data-label="Observed">{step.observed ?? 'Not reached'}{step.matched === false && <span className="mismatch-mark"> · Does not match</span>}</td>
        </tr>)}</tbody>
      </table>}
    </>}
    {view.kind === 'pairs' && <>
      <p className="claim-meta">Run {index + 1}: {outcomeLabels[view.outcome]}</p>
      {view.pairs.length === 0 && <p className="claim-meta">This run compares no pairs.</p>}
      {view.pairs.length > 0 && <table className="replay-table" aria-label={`${name}, run ${index + 1}`}>
        <thead><tr><th>Left</th><th>Left Value</th><th>Right</th><th>Right Value</th><th>Result</th></tr></thead>
        <tbody>{view.pairs.map(pair => <tr key={`${pair.left}:${pair.right}`} className={pair.same ? undefined : 'mismatch'}>
          <td data-label="Left"><code>{pair.left}</code></td>
          <td data-label="Left Value">{pair.leftValue}</td>
          <td data-label="Right"><code>{pair.right}</code></td>
          <td data-label="Right Value">{pair.rightValue}</td>
          <td data-label="Result">{pair.same ? 'Same' : 'Differs'}</td>
        </tr>)}</tbody>
      </table>}
    </>}
  </div>)}</div>;
}
