import { useEffect, useId, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditBackend, AuditJob, AuditList, AuditPhase, AuditSnapshot, AuditStatus, AuditStop, SystemStatus } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { ErrorNotice, Status } from './ui';
import { RunLog } from './RunLog';
import './audit-run.css';

// RunView({workspaceId, approved, hasResults, onViewResults?}): starts and follows audits. `approved` is the Gate A scope status.
// `hasResults` means the campaign has a completed run: Run then points to Results and Run Again instead of starting a plain audit.
// `onViewResults` switches the parent to the Results view (AuditResults.tsx); the "View Results" button is shown only when it is given.
// Query keys for invalidation after a start: ['audits', workspaceId], ['audit', auditId].

export const limits = [{ seconds: 1800, label: '30 Minutes' }, { seconds: 3600, label: '60 Minutes' }];
export const campaignCap = 3;
const backends: { value: AuditBackend; label: string }[] = [{ value: 'claude', label: 'Claude (Haiku 5.5)' }, { value: 'codex', label: 'Codex (ChatGPT Plan)' }, { value: 'responses', label: 'OpenAI API Key' }];
const costCaps = [1, 2, 5, 10];
// Only the limits have a note; interrupted and failed audits are explained by their status.
export const stopLabels: Partial<Record<AuditStop, string>> = { 'time limit': 'Stopped at the Time Limit', 'plan limit': 'Stopped at the ChatGPT Plan Limit', 'cost cap': 'Stopped at the Cost Cap' };
const phaseLabels: Record<AuditPhase, string> = { waiting_for_runner: 'Waiting for Runner', preflight: 'Preflight', snapshot: 'Snapshot', session: 'Agent Session', report: 'Report', finished: 'Finishing' };

const polling = (status?: AuditStatus) => status === 'queued' || status === 'running' || status === 'cancel_requested';
const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;
const dollars = (value: number | null) => value === null ? 'Not reported' : `$${value.toFixed(2)}`;
export const newAuditId = () => crypto.randomUUID().replaceAll('-', '');

export function RunView({ workspaceId, approved, hasResults, onViewResults }: { workspaceId: string; approved: boolean; hasResults: boolean; onViewResults?: () => void }) {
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
    {showState && <RunStatus workspaceId={workspaceId} approved={approved} hasResults={hasResults} audit={current} logBytes={logBytes} onStarted={setStarted} onViewResults={onViewResults}/>}
  </div>;
}

function RunStatus({ workspaceId, approved, hasResults, audit, logBytes, onStarted, onViewResults }: { workspaceId: string; approved: boolean; hasResults: boolean; audit?: AuditSnapshot; logBytes?: number; onStarted: (auditId: string) => void; onViewResults?: () => void }) {
  const client = useQueryClient();
  const cancel = useMutation({
    mutationFn: (auditId: string) => post<AuditSnapshot>(`/audits/${encodeURIComponent(auditId)}/cancel`),
    onSuccess: snapshot => client.setQueryData(['audit', snapshot.auditId], snapshot),
  });
  const start = <StartAudit workspaceId={workspaceId} disabled={!approved} onStarted={onStarted}/>;
  // Once the campaign has results, a plain start is refused: the next step is Results, where Run Again is.
  const next = <div className="audit-next">
    <p role="status">Next: Review Results, Then Run Again.</p>
    {onViewResults && <button className="button primary" onClick={onViewResults}>View Results</button>}
  </div>;
  const after = hasResults ? next : start;
  if (!audit) return start;
  const cancelButton = <button className="button secondary" disabled={cancel.isPending} onClick={() => cancel.mutate(audit.auditId)}>Cancel Audit</button>;
  const error = <ErrorNotice error={cancel.error}/>;
  // Terminal states keep the log readable; the stop note says why a limit ended the audit.
  const log = <RunLog path={`/audits/${encodeURIComponent(audit.auditId)}/log`} active={polling(audit.status)} logBytes={logBytes}/>;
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
      <RunMeter audit={audit}/>
      <JobTable jobs={audit.jobs}/>
      {log}
      <div className="section-actions">{cancelButton}</div>
    </div>;
    case 'cancel_requested': return <div className="audit-progress">
      {error}
      <p role="status">Stopping agents and containers…</p>
      <RunMeter audit={audit}/>
      <JobTable jobs={audit.jobs}/>
      {log}
    </div>;
    case 'completed': return <div className="audit-progress">
      <h2>Audit Finished</h2>
      {stopNote}
      {log}
      {after}
    </div>;
    case 'failed': return <div className="audit-progress">
      <h2>Audit Failed</h2>
      <ErrorNotice error={audit.error ?? 'The audit failed.'}/>
      {stopNote}
      {log}
      {after}
    </div>;
    case 'interrupted': return <div className="audit-progress">
      <p role="status">Mentat stopped unexpectedly. Start a new audit.</p>
      {stopNote}
      {log}
      {after}
    </div>;
    case 'canceled': return <div className="audit-progress">
      <p role="status">Canceled. Start a new audit when ready.</p>
      {stopNote}
      {log}
      {after}
    </div>;
  }
}

// The meter shows Spent in dollars for the cost-capped backends (Claude and the API key), where the cap is dollars (D17). The campaign row shows only for a campaign run.
export function RunMeter({ audit }: { audit: Pick<AuditSnapshot, 'phase' | 'seconds' | 'backend' | 'usage'> & { run?: number | null } }) {
  const usage = audit.usage;
  const over = !!usage && usage.elapsedSeconds > audit.seconds;
  return <dl className="review-scope audit-meter">
    <div><dt>Phase</dt><dd>{audit.phase ? phaseLabels[audit.phase] : 'Starting'}</dd></div>
    {audit.run != null && <div><dt>Campaign</dt><dd>{`Run ${audit.run} of ${campaignCap}`}</dd></div>}
    <div><dt>Elapsed</dt><dd>{usage ? `${clock(usage.elapsedSeconds)} of ${clock(audit.seconds)}` : `Not reported yet of ${clock(audit.seconds)}`}{over && ' · Over Limit'}</dd></div>
    {audit.backend !== 'codex'
      ? <div><dt>Spent</dt><dd>{usage ? `${dollars(usage.spent)} of ${dollars(usage.cap)}` : 'Not reported yet'}</dd></div>
      : <div><dt>Tokens</dt><dd>{usage?.tokens?.toLocaleString() ?? 'Not reported yet'}</dd></div>}
  </dl>;
}

export function JobTable({ jobs, label = 'Audit Jobs' }: { jobs: AuditJob[]; label?: string }) {
  if (!jobs.length) return <p className="page-description">No jobs reported yet.</p>;
  return <div className="audit-scroll" role="region" aria-label={label} tabIndex={0}>
    <table className="audit-table">
      <thead><tr><th scope="col">Job</th><th scope="col">Kind</th><th scope="col">Role</th><th scope="col">Status</th><th scope="col">Attempt</th></tr></thead>
      <tbody>{jobs.map(job => <tr key={job.jobId}><td>{job.item}</td><td>{job.kind}</td><td>{job.role}</td><td><Status value={job.status}/></td><td>{job.attempt}</td></tr>)}</tbody>
    </table>
  </div>;
}

export type RunSettingsValue = { seconds: number; backend: AuditBackend; costCap: number };

// RunSettings({value, onChange, limits, keySet, keyError?, claudeSignedIn, disabled}): the backend, time limit and cost cap fields of a run.
// The cost cap shows for the Claude and API key backends. The caller wraps it in its own form row.
export function RunSettings({ value, onChange, limits, keySet, keyError, claudeSignedIn, disabled }: { value: RunSettingsValue; onChange: (next: RunSettingsValue) => void; limits: { seconds: number; label: string }[]; keySet: boolean; keyError?: string; claudeSignedIn: boolean; disabled: boolean }) {
  const id = useId();
  const costId = useId();
  const group = useId();
  return <>
    <fieldset className="audit-backend">
      <legend>Backend</legend>
      {backends.map(choice => <label key={choice.value} className="audit-radio">
        <input type="radio" name={group} value={choice.value} checked={value.backend === choice.value} disabled={disabled || (choice.value === 'claude' && !claudeSignedIn) || (choice.value === 'responses' && !keySet)} onChange={() => onChange({ ...value, backend: choice.value })}/>
        {choice.label}
      </label>)}
    </fieldset>
    {!claudeSignedIn && <p className="audit-hint">The Claude backend needs a sign-in. <Link to="/settings">Sign In to Claude in Settings</Link></p>}
    {!keySet && <p className="audit-hint">{keyError ? 'The OpenAI API Key backend cannot read its key. Unlock your login keychain, then select Check Again.' : 'The OpenAI API Key backend needs a saved key.'} <Link to="/settings">Set the Key in Settings</Link></p>}
    <label htmlFor={id}>Time Limit</label>
    <select id={id} value={value.seconds} disabled={disabled} onChange={event => onChange({ ...value, seconds: Number(event.target.value) })}>
      {limits.map(limit => <option key={limit.seconds} value={limit.seconds}>{limit.label}</option>)}
    </select>
    {(value.backend === 'claude' || value.backend === 'responses') && <>
      <label htmlFor={costId}>Cost Cap</label>
      <select id={costId} value={value.costCap} disabled={disabled} onChange={event => onChange({ ...value, costCap: Number(event.target.value) })}>
        {costCaps.map(cap => <option key={cap} value={cap}>${cap}</option>)}
      </select>
    </>}
  </>;
}

function StartAudit({ workspaceId, disabled, onStarted }: { workspaceId: string; disabled: boolean; onStarted: (auditId: string) => void }) {
  const client = useQueryClient();
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const keyError = system.data?.apiKey.error;
  const keySet = !!system.data?.apiKey.set && !keyError;
  const claudeSignedIn = !!system.data?.claude.signedIn;
  const [settings, setSettings] = useState<RunSettingsValue>({ seconds: limits[0].seconds, backend: 'claude', costCap: 2 });
  // One ID per form instance (D15), so a retry after a lost response replays the same audit. A definite refusal (4xx) gets a new ID; a 5xx or lost response keeps it, so the retry cannot start a second audit.
  const [auditId, setAuditId] = useState(newAuditId);
  const unavailable = (settings.backend === 'claude' && !claudeSignedIn) || (settings.backend === 'responses' && !keySet);
  const start = useMutation({
    mutationFn: () => post<AuditSnapshot>('/audits', { auditId, workspaceId, backend: settings.backend, seconds: settings.seconds, ...(settings.backend === 'claude' || settings.backend === 'responses' ? { costCap: settings.costCap } : {}) }),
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
      <RunSettings value={settings} onChange={setSettings} limits={limits} keySet={keySet} keyError={keyError} claudeSignedIn={claudeSignedIn} disabled={start.isPending}/>
      <button className="button primary" disabled={disabled || unavailable || start.isPending} onClick={() => start.mutate()}>Start Audit</button>
    </div>
  </div>;
}
