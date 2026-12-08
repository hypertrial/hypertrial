import { useEffect, useId, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditBackend, AuditJob, AuditList, AuditPhase, AuditResult, AuditRule, AuditRuleDecision, AuditSnapshot, AuditStatus, AuditStop, SystemStatus } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { Dialog, Empty, ErrorNotice, Status } from './ui';
import { RunLog } from './RunLog';
import './audit-run.css';

// RunView({workspaceId, approved, onViewResults?}): starts and follows audits. `approved` is the Gate A scope status;
// `onViewResults` switches the parent to the Results view (the "View Results" button is shown only when it is given).
// ResultsView({workspaceId, onDecideRule}): lists the newest completed audit's rules. `onDecideRule` receives the Gate B
// choice (approve, suggest with reason, or unresolved) and should open the DecisionDialog review step.
// Query keys for invalidation after a decision: ['audits', workspaceId], ['audit', auditId], ['audit-result', auditId].

// Duke adds unknownDecision to each rule (S1 amendment); the shared contract does not carry it yet.
export type ResultRule = AuditRule & { unknownDecision?: { requestId: string } };
export type AuditResultView = Omit<AuditResult, 'rules'> & { rules: ResultRule[] };
export type RuleAction = 'approve' | 'suggest' | 'unresolved';
export interface RuleDecisionRequest { auditId: string; obligationId: string; action: RuleAction; reason?: string }

const limits = [{ seconds: 1800, label: '30 Minutes' }, { seconds: 3600, label: '60 Minutes' }];
const backends: { value: AuditBackend; label: string }[] = [{ value: 'codex', label: 'Codex (ChatGPT Plan)' }, { value: 'responses', label: 'OpenAI API Key' }];
const costCaps = [1, 2, 5, 10];
// Only the limits have a note; interrupted and failed audits are explained by their status.
const stopLabels: Partial<Record<AuditStop, string>> = { 'time limit': 'Stopped at the Time Limit', 'plan limit': 'Stopped at the ChatGPT Plan Limit', 'cost cap': 'Stopped at the Cost Cap' };
const phaseLabels: Record<AuditPhase, string> = { waiting_for_runner: 'Waiting for Runner', preflight: 'Preflight', snapshot: 'Snapshot', session: 'Agent Session', report: 'Report', finished: 'Finishing' };
const decisionLabels: Record<AuditRuleDecision['status'], string> = { none: 'Not Decided', approve: 'Approved', suggest: 'Suggested a Change', unresolved: 'Left Unresolved' };
const choices: { action: RuleAction; label: string }[] = [{ action: 'approve', label: 'Approve' }, { action: 'suggest', label: 'Suggest a Change' }, { action: 'unresolved', label: 'Leave Unresolved' }];

const polling = (status?: AuditStatus) => status === 'queued' || status === 'running' || status === 'cancel_requested';
const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;
const dollars = (value: number | null) => value === null ? 'Not reported' : `$${value.toFixed(2)}`;
const newAuditId = () => crypto.randomUUID().replaceAll('-', '');

// Mentat writes one key per gap kind (audit_scope.py); unknown kinds fall back to their JSON.
export function gapLabel(gap: Record<string, unknown>): string {
  if (Array.isArray(gap.unmapped_paths)) return `Unmapped: ${gap.unmapped_paths.join(', ')}`;
  if ('unestablished_requirement' in gap) return 'Requirement Not Established';
  if (Array.isArray(gap.unestablished_dependencies)) return `Dependencies Not Established: ${gap.unestablished_dependencies.join(', ')}`;
  if (typeof gap.reason === 'string') return gap.reason;
  return JSON.stringify(gap);
}

export function RunView({ workspaceId, approved, onViewResults }: { workspaceId: string; approved: boolean; onViewResults?: () => void }) {
  const client = useQueryClient();
  const audits = useQuery({ queryKey: ['audits', workspaceId], queryFn: () => request<AuditList>(`/workspaces/${encodeURIComponent(workspaceId)}/audits`) });
  // An audit started in this view is followed at once; otherwise the newest audit in the workspace is shown.
  const [started, setStarted] = useState<string>();
  const auditId = started ?? audits.data?.audits[0]?.auditId;
  const audit = useQuery({
    queryKey: ['audit', auditId],
    queryFn: () => request<AuditSnapshot>(`/audits/${encodeURIComponent(auditId!)}`),
    enabled: !!auditId,
    // Bridge events push progress (App.tsx); this is the 15 s safety refetch while the audit is active (D10).
    refetchInterval: query => polling(query.state.data?.status) ? 15_000 : false,
  });
  // The log size arrives with each audit event (App.tsx sets it); RunLog pulls the new bytes when it changes.
  const logBytes = useQuery<number>({ queryKey: ['audit-log-bytes', auditId], queryFn: () => 0, enabled: false }).data;
  const status = audit.data?.status;
  // Results read the audit list, so it is refreshed when the audit leaves the active states.
  useEffect(() => { if (status && !polling(status)) void client.invalidateQueries({ queryKey: ['audits', workspaceId] }); }, [client, status, workspaceId]);
  if (audits.isPending || (auditId && audit.isPending)) return <p className="page-description" role="status">Loading audit…</p>;
  const current = audit.data;
  // A running audit keeps its Cancel Audit control even after the scope stops being approved.
  const showState = approved || (!!current && polling(current.status));
  return <div className="audit-run">
    {!approved && <p className="page-description">Approve the scope before auditing.</p>}
    <ErrorNotice error={audits.error ?? audit.error}/>
    {showState && <RunStatus workspaceId={workspaceId} approved={approved} audit={current} logBytes={logBytes} onStarted={setStarted} onViewResults={onViewResults}/>}
  </div>;
}

function RunStatus({ workspaceId, approved, audit, logBytes, onStarted, onViewResults }: { workspaceId: string; approved: boolean; audit?: AuditSnapshot; logBytes?: number; onStarted: (auditId: string) => void; onViewResults?: () => void }) {
  const client = useQueryClient();
  const cancel = useMutation({
    mutationFn: (auditId: string) => post<AuditSnapshot>(`/audits/${encodeURIComponent(auditId)}/cancel`),
    onSuccess: snapshot => client.setQueryData(['audit', snapshot.auditId], snapshot),
  });
  const start = <StartAudit workspaceId={workspaceId} disabled={!approved} onStarted={onStarted}/>;
  if (!audit) return start;
  const cancelButton = <button className="button secondary" disabled={cancel.isPending} onClick={() => cancel.mutate(audit.auditId)}>Cancel Audit</button>;
  const error = <ErrorNotice error={cancel.error}/>;
  // Terminal states keep the log readable; the stop note says why a limit ended the audit.
  const log = <RunLog auditId={audit.auditId} active={polling(audit.status)} logBytes={logBytes}/>;
  const stop = audit.exit?.stop ? stopLabels[audit.exit.stop] : undefined;
  const stopNote = stop && <p role="status">{stop}</p>;
  switch (audit.status) {
    case 'queued': return <div className="audit-progress">
      {error}
      <p role="status">{audit.queuePosition ? `Queued: Position ${audit.queuePosition}. Waiting for the runner.` : 'Queued: Waiting for the runner.'}</p>
      <div className="section-actions">{cancelButton}</div>
    </div>;
    case 'running': return <div className="audit-progress">
      {error}
      <AuditMeter audit={audit}/>
      <JobTable jobs={audit.jobs}/>
      {log}
      <div className="section-actions">{cancelButton}</div>
    </div>;
    case 'cancel_requested': return <div className="audit-progress">
      {error}
      <p role="status">Stopping agents and containers…</p>
      <AuditMeter audit={audit}/>
      <JobTable jobs={audit.jobs}/>
      {log}
    </div>;
    case 'completed': return <div className="audit-progress">
      <h2>Audit Finished</h2>
      {stopNote}
      <div className="section-actions">{onViewResults && <button className="button primary" onClick={onViewResults}>View Results</button>}</div>
      {log}
      {start}
    </div>;
    case 'failed': return <div className="audit-progress">
      <h2>Audit Failed</h2>
      <ErrorNotice error={audit.error ?? 'The audit failed.'}/>
      {stopNote}
      {log}
      {start}
    </div>;
    case 'interrupted': return <div className="audit-progress">
      <p role="status">Mentat stopped unexpectedly. Start a new audit.</p>
      {stopNote}
      {log}
      {start}
    </div>;
    case 'canceled': return <div className="audit-progress">
      <p role="status">Canceled. Start a new audit when ready.</p>
      {stopNote}
      {log}
      {start}
    </div>;
  }
}

// The meter shows Spent in dollars for the API key backend, where tokens are not reported (D17).
function AuditMeter({ audit }: { audit: AuditSnapshot }) {
  const usage = audit.usage;
  const over = !!usage && usage.elapsedSeconds > audit.seconds;
  return <dl className="review-scope audit-meter">
    <div><dt>Phase</dt><dd>{audit.phase ? phaseLabels[audit.phase] : 'Starting'}</dd></div>
    <div><dt>Elapsed</dt><dd>{usage ? `${clock(usage.elapsedSeconds)} of ${clock(audit.seconds)}` : `Not reported yet of ${clock(audit.seconds)}`}{over && ' · Over Limit'}</dd></div>
    {audit.backend === 'responses'
      ? <div><dt>Spent</dt><dd>{usage ? `${dollars(usage.spent)} of ${dollars(usage.cap)}` : 'Not reported yet'}</dd></div>
      : <div><dt>Tokens</dt><dd>{usage?.tokens?.toLocaleString() ?? 'Not reported yet'}</dd></div>}
  </dl>;
}

function JobTable({ jobs }: { jobs: AuditJob[] }) {
  if (!jobs.length) return <p className="page-description">No jobs reported yet.</p>;
  return <div className="audit-scroll" role="region" aria-label="Audit Jobs" tabIndex={0}>
    <table className="audit-table">
      <thead><tr><th scope="col">Job</th><th scope="col">Kind</th><th scope="col">Role</th><th scope="col">Status</th><th scope="col">Attempt</th></tr></thead>
      <tbody>{jobs.map(job => <tr key={job.jobId}><td>{job.item}</td><td>{job.kind}</td><td>{job.role}</td><td><Status value={job.status}/></td><td>{job.attempt}</td></tr>)}</tbody>
    </table>
  </div>;
}

function StartAudit({ workspaceId, disabled, onStarted }: { workspaceId: string; disabled: boolean; onStarted: (auditId: string) => void }) {
  const client = useQueryClient();
  const id = useId();
  const costId = useId();
  const group = useId();
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const keyError = system.data?.apiKey.error;
  const keySet = !!system.data?.apiKey.set && !keyError;
  const [seconds, setSeconds] = useState(limits[0].seconds);
  const [backend, setBackend] = useState<AuditBackend>('codex');
  const [costCap, setCostCap] = useState(2);
  // One ID per form instance (D15), so a retry after a lost response replays the same audit. A definite refusal (4xx) gets a new ID; a 5xx or lost response keeps it, so the retry cannot start a second audit.
  const [auditId, setAuditId] = useState(newAuditId);
  const unavailable = backend === 'responses' && !keySet;
  const start = useMutation({
    mutationFn: () => post<AuditSnapshot>('/audits', { auditId, workspaceId, backend, seconds, ...(backend === 'responses' ? { costCap } : {}) }),
    onSuccess: snapshot => {
      client.setQueryData(['audit', snapshot.auditId], snapshot);
      void client.invalidateQueries({ queryKey: ['audits', workspaceId] });
      setAuditId(newAuditId());
      onStarted(snapshot.auditId);
    },
    onError: error => { if (error instanceof RequestError && error.status < 500) setAuditId(newAuditId()); },
  });
  return <div className="audit-start-form">
    <ErrorNotice error={start.error}/>
    <div className="audit-start">
      <fieldset className="audit-backend">
        <legend>Backend</legend>
        {backends.map(choice => <label key={choice.value} className="audit-radio">
          <input type="radio" name={group} value={choice.value} checked={backend === choice.value} disabled={start.isPending || (choice.value === 'responses' && !keySet)} onChange={() => setBackend(choice.value)}/>
          {choice.label}
        </label>)}
      </fieldset>
      {!keySet && <p className="audit-hint">{keyError ? 'The OpenAI API Key backend cannot read its key. Unlock your login keychain, then select Check Again.' : 'The OpenAI API Key backend needs a saved key.'} <Link to="/setup">Set the Key in Setup</Link></p>}
      <label htmlFor={id}>Time Limit</label>
      <select id={id} value={seconds} disabled={start.isPending} onChange={event => setSeconds(Number(event.target.value))}>
        {limits.map(limit => <option key={limit.seconds} value={limit.seconds}>{limit.label}</option>)}
      </select>
      {backend === 'responses' && <>
        <label htmlFor={costId}>Cost Cap</label>
        <select id={costId} value={costCap} disabled={start.isPending} onChange={event => setCostCap(Number(event.target.value))}>
          {costCaps.map(cap => <option key={cap} value={cap}>${cap}</option>)}
        </select>
      </>}
      <button className="button primary" disabled={disabled || unavailable || start.isPending} onClick={() => start.mutate()}>Start Audit</button>
    </div>
  </div>;
}

export function ResultsView({ workspaceId, onDecideRule }: { workspaceId: string; onDecideRule: (request: RuleDecisionRequest) => void }) {
  const client = useQueryClient();
  const audits = useQuery({ queryKey: ['audits', workspaceId], queryFn: () => request<AuditList>(`/workspaces/${encodeURIComponent(workspaceId)}/audits`) });
  // The newest completed audit is the one with results; a later audit that has not finished does not replace it.
  const completed = audits.data?.audits.find(item => item.status === 'completed');
  const result = useQuery({
    queryKey: ['audit-result', completed?.auditId],
    queryFn: () => request<AuditResultView>(`/audits/${encodeURIComponent(completed!.auditId)}/result`),
    enabled: !!completed,
  });
  const reconcile = useMutation({
    mutationFn: (requestId: string) => post('/decisions/reconcile', { requestId }),
    onSettled: () => client.invalidateQueries({ queryKey: ['audit-result', completed?.auditId] }),
  });
  const [deciding, setDeciding] = useState<ResultRule>();
  if (audits.isPending) return <p className="page-description" role="status">Loading results…</p>;
  if (audits.isError) return <ErrorNotice error={audits.error}/>;
  if (!completed) return <Empty title="No Results Yet">Start an audit in Run to see its results.</Empty>;
  if (result.isPending) return <p className="page-description" role="status">Loading results…</p>;
  if (result.isError || !result.data) return <ErrorNotice error={result.error ?? 'The results could not be loaded.'}/>;
  const data = result.data;
  return <div className="audit-results">
    <ErrorNotice error={reconcile.error}/>
    <div className="audit-scroll" role="region" aria-label="Audit Results" tabIndex={0}>
      <table className="audit-table">
        <thead><tr><th scope="col">Rule</th><th scope="col">Statement</th><th scope="col">Verdict</th><th scope="col">Gaps</th><th scope="col">Checks</th><th scope="col">Decision</th><th scope="col">Action</th></tr></thead>
        <tbody>{data.rules.map(rule => <RuleRow key={rule.obligationId} rule={rule} reconciling={reconcile.isPending} onDecide={() => setDeciding(rule)} onCheck={requestId => reconcile.mutate(requestId)}/>)}</tbody>
      </table>
    </div>
    <dl className="review-scope">
      <div><dt>Composition Digest</dt><dd>{data.compositionDigest}</dd></div>
      <div><dt>Scope Digest</dt><dd>{data.scopeDigest}</dd></div>
    </dl>
    {deciding && <RuleChoice auditId={data.auditId} rule={deciding} close={() => setDeciding(undefined)} onDecideRule={onDecideRule}/>}
  </div>;
}

function RuleRow({ rule, reconciling, onDecide, onCheck }: { rule: ResultRule; reconciling: boolean; onDecide: () => void; onCheck: (requestId: string) => void }) {
  const unknown = rule.unknownDecision;
  return <tr>
    <td><code>{rule.obligationId}</code></td>
    <td>{rule.statement}</td>
    <td><Status value={rule.status}/></td>
    <td>{rule.gaps.length ? <ul className="audit-list">{rule.gaps.map((gap, index) => <li key={index}>{gapLabel(gap)}</li>)}</ul> : 'None'}</td>
    <td>{rule.checks.length ? <ul className="audit-list">{rule.checks.map((check, index) => <li key={index}><code>{check.command.join(' ')}</code> <Status value={check.status}/></li>)}</ul> : 'None'}</td>
    <td>{unknown ? <span className="status status-unconfirmed"><span className="status-dot"/>Decision Unconfirmed</span> : decisionLabels[rule.decision.status]}</td>
    <td>{unknown
      ? <button className="button secondary" disabled={reconciling} onClick={() => onCheck(unknown.requestId)}>Check Decision</button>
      : rule.decision.status === 'none' || rule.decision.status === 'unresolved'
        ? <button className="button secondary" onClick={onDecide}>{rule.decision.status === 'none' ? 'Decide Rule' : 'Change Decision'}</button>
        : 'Recorded'}
    </td>
  </tr>;
}

// Gate B, choose step. The review step (DecisionDialog) is opened by the parent through onDecideRule.
function RuleChoice({ auditId, rule, close, onDecideRule }: { auditId: string; rule: ResultRule; close: () => void; onDecideRule: (request: RuleDecisionRequest) => void }) {
  const group = useId();
  const feedbackId = useId();
  const [action, setAction] = useState<RuleAction>();
  const [feedback, setFeedback] = useState('');
  const reason = feedback.trim();
  const ready = !!action && (action !== 'suggest' || reason.length > 0);
  return <Dialog title="Decide Rule" close={close}>
    <p className="dialog-copy"><code>{rule.obligationId}</code> {rule.statement}</p>
    <fieldset className="audit-choice">
      <legend>Decision</legend>
      {choices.map((choice, index) => <label key={choice.action} className="audit-radio">
        <input type="radio" name={group} value={choice.action} checked={action === choice.action} onChange={() => setAction(choice.action)} data-autofocus={index === 0 ? true : undefined}/>
        {choice.label}
      </label>)}
    </fieldset>
    {action === 'suggest' && <>
      <label htmlFor={feedbackId}>Feedback</label>
      <textarea id={feedbackId} className="audit-feedback" required maxLength={2000} rows={5} value={feedback} onChange={event => setFeedback(event.target.value)}/>
    </>}
    <div className="dialog-actions">
      <button className="button secondary" onClick={close}>Cancel</button>
      <button className="button primary" disabled={!ready} onClick={() => {
        if (!action) return;
        onDecideRule({ auditId, obligationId: rule.obligationId, action, ...(action === 'suggest' ? { reason } : {}) });
        close();
      }}>Review Decision</button>
    </div>
  </Dialog>;
}
