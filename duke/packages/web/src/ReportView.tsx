import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { AuditDetail } from '@hypertrial/contracts';
import { getRecord } from './api';
import { statusSentence } from './audit-model';
import DecisionDialog from './DecisionDialog';
import { buildReportView, gapLabels, replaySteps, type BugLine, type CheckRecord, type FasRecord, type FindingRecord, type GapRecord, type ObligationRecord, type ReportRecord, type ResultLine, type RunRecord } from './report-model';
import { ErrorNotice } from './ui';

// The report and the records it names, read by digest from the audit's head. Obligations are keyed by their ID@version reference.
async function loadReport(auditId: string, digest: string) {
  const report = await getRecord<ReportRecord>(auditId, digest);
  const fas = await getRecord<FasRecord>(auditId, report.fas);
  const [obligations, findings, gaps] = await Promise.all([
    Promise.all(fas.obligations.map(item => getRecord<ObligationRecord>(auditId, item))),
    Promise.all(report.findings.map(item => getRecord<FindingRecord>(auditId, item))),
    Promise.all(report.gaps.map(item => getRecord<GapRecord>(auditId, item))),
  ]);
  const byRef = Object.fromEntries(obligations.map(item => [`${item.id}@${item.version}`, item.statement]));
  return buildReportView(report, { obligations: byRef, findings, gaps });
}

// The runs a bug rests on, each with its check: the steps the check expects and what the run observed for them. Loaded only on Replay.
async function loadReplay(auditId: string, runs: string[]) {
  return Promise.all(runs.map(async digest => {
    const run = await getRecord<RunRecord>(auditId, digest);
    const check = await getRecord<CheckRecord>(auditId, run.check);
    return { run, steps: replaySteps(check, run) };
  }));
}

const outcomeLabels: Record<RunRecord['outcome'], string> = { passed: 'Passed', failed: 'Failed', error: 'Error', stopped: 'Stopped' };

// The report: a draft to review, or the published one, read-only. Completing review is the one action, in two steps.
export default function ReportView({ audit, projectId, published }: { audit: AuditDetail; projectId: string; published: boolean }) {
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
    {notice && <div className="notice" role="status"><p>{notice}</p></div>}
    <ErrorNotice error={report.error}/>
    {view && view.bugs.length === 0 && <p className="page-description">No supported bugs were found.</p>}
    {view && <>
      <h3>Supported Bugs</h3>
      {view.bugs.length === 0 && <p className="claim-meta">None.</p>}
      {view.bugs.map(bug => <BugItem key={bug.id} auditId={audit.id} bug={bug}/>)}
      <h3>Established Results</h3>
      <ResultList rows={view.established}/>
      <h3>Model Results with Gaps</h3>
      <ResultList rows={view.modelGaps}/>
      <h3>Gaps</h3>
      {view.gaps.length === 0 && <p className="claim-meta">None.</p>}
      <ul className="report-list">{view.gaps.map(gap => <li key={gap.ref}>
        <p><span className="gap-label">{gapLabels[gap.label]}</span> <code>{gap.ref}</code></p>
        <p>{gap.reason}</p>
        {gap.outOfDate && <span className="out-of-date">Out of date</span>}
      </li>)}</ul>
    </>}
    {!published && <div className="approve-bar">
      <p className="claim-meta">Completing review records exactly this report.</p>
      <button className="button primary" disabled={!view} onClick={() => setCompleting(true)}>Mark Review Complete</button>
    </div>}
    {completing && <DecisionDialog kind="review.complete" audit={audit} projectId={projectId} digest={digest} close={() => setCompleting(false)} refused={setNotice}/>}
  </section>;
}

function ResultList({ rows }: { rows: ResultLine[] }) {
  if (rows.length === 0) return <p className="claim-meta">None.</p>;
  return <ul className="report-list">{rows.map(row => <li key={row.obligation}>
    <p>{row.statement}</p>
    {row.limits && <small className="claim-meta">Limits: {row.limits}</small>}
    {!row.fresh && <span className="out-of-date">Out of date</span>}
  </li>)}</ul>;
}

function BugItem({ auditId, bug }: { auditId: string; bug: BugLine }) {
  const [open, setOpen] = useState(false);
  return <article className="report-item">
    <p><strong>{bug.obligation}</strong></p>
    <p>{bug.finding}</p>
    <button className="button secondary" aria-expanded={open} onClick={() => setOpen(!open)}>Replay</button>
    {open && <Replay auditId={auditId} runs={bug.runs}/>}
  </article>;
}

function Replay({ auditId, runs }: { auditId: string; runs: string[] }) {
  const replay = useQuery({ queryKey: ['replay', auditId, runs.join(',')], queryFn: () => loadReplay(auditId, runs) });
  if (replay.error) return <ErrorNotice error={replay.error}/>;
  if (!replay.data) return <p className="claim-meta" role="status">Loading the replay…</p>;
  return <div className="replay">{replay.data.map(({ run, steps }, index) => <div key={index}>
    <p className="claim-meta">Run {index + 1}: {outcomeLabels[run.outcome]}</p>
    {steps.length === 0 && <p className="claim-meta">This run has no trace steps to replay.</p>}
    {steps.length > 0 && <table className="replay-table">
      <thead><tr><th>Step</th><th>Expected</th><th>Observed</th></tr></thead>
      <tbody>{steps.map(step => <tr key={step.step} className={step.matched === false ? 'mismatch' : undefined}>
        <td><code>{step.step}</code></td>
        <td>{step.expected}</td>
        <td>{step.observed ?? 'Not reached'}{step.matched === false && <span className="mismatch-mark"> · Does not match</span>}</td>
      </tr>)}</tbody>
    </table>}
  </div>)}</div>;
}
