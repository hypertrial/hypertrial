import { useEffect, useId, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditBackend, AuditJob, AuditList, AuditPage, AuditPhase, AuditSnapshot, AuditStatus, AuditStop, SystemStatus } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { ErrorNotice, Status } from './ui';
import { RunLog } from './RunLog';
import './audit-run.css';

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

// RunView({workspaceId, approved, hasResults, rules, href}): starts and follows audits. `approved` is the Gate A scope status and `rules` the approved rule count.
// `hasResults` means the campaign has a completed round: then Review Results leads and a plain start is not offered.
// `href` links to the Audit page steps. Query keys for invalidation after a start: ['audits', workspaceId], ['audit', auditId].
export function RunView({ workspaceId, approved, hasResults, rules, readOnly, href }: { workspaceId: string; approved: boolean; hasResults: boolean; rules: number; readOnly: boolean; href: (page: AuditPage) => string }) {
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
    {!approved && <p className="page-description" role="status">Approve Scope before running an audit. <Link to={href('rules')}>Open Rules</Link></p>}
    <ErrorNotice error={audits.error ?? audit.error}/>
    {showState && <RunStatus workspaceId={workspaceId} approved={approved} hasResults={hasResults} rules={rules} readOnly={readOnly} href={href} audit={current} logBytes={logBytes} onStarted={setStarted}/>}
  </div>;
}

// A round is the campaign's run number; an audit without one is named as the audit.
const roundOf = (audit: AuditSnapshot) => audit.run != null ? `Round ${audit.run} of ${campaignCap}` : 'This audit';
// A duration in words for the status sentence: "1 minute 35 seconds", "30 minutes".
const duration = (seconds: number) => {
  const minutes = Math.floor(seconds / 60), rest = Math.floor(seconds % 60);
  const words = (value: number, noun: string) => `${value} ${noun}${value === 1 ? '' : 's'}`;
  return [minutes ? words(minutes, 'minute') : '', rest || !minutes ? words(rest, 'second') : ''].filter(Boolean).join(' ');
};
// The meter in one sentence: elapsed time against the limit, then spend (or tokens for Codex) so far.
function progress(audit: AuditSnapshot): string {
  const usage = audit.usage;
  if (!usage) return 'Usage is not reported yet';
  const spend = audit.backend === 'codex' ? (usage.tokens === null ? 'tokens not reported' : `${usage.tokens.toLocaleString()} tokens`) : usage.spent === null ? 'spend not reported' : `${dollars(usage.spent)} spent`;
  return `${duration(usage.elapsedSeconds)} of ${duration(audit.seconds)} elapsed, ${spend} so far`;
}

function RunStatus({ workspaceId, approved, hasResults, rules, readOnly, href, audit, logBytes, onStarted }: { workspaceId: string; approved: boolean; hasResults: boolean; rules: number; readOnly: boolean; href: (page: AuditPage) => string; audit?: AuditSnapshot; logBytes?: number; onStarted: (auditId: string) => void }) {
  const client = useQueryClient();
  const cancel = useMutation({
    mutationFn: (auditId: string) => post<AuditSnapshot>(`/audits/${encodeURIComponent(auditId)}/cancel`),
    onSuccess: snapshot => client.setQueryData(['audit', snapshot.auditId], snapshot),
  });
  const start = <StartAudit workspaceId={workspaceId} disabled={!approved || readOnly} rules={rules} last={audit} onStarted={onStarted}/>;
  // Once the campaign has a completed round, a plain start is refused: the next step is Results, where Run Another Round is.
  const next = <>
    <p role="status">Next: Review Results, then Run Another Round.</p>
    <div className="section-actions"><Link className="button primary" to={href('results')}>Review Results</Link></div>
  </>;
  const after = hasResults ? next : start;
  if (!audit) return start;
  const round = roundOf(audit);
  const cancelButton = <button className="button secondary" disabled={readOnly || cancel.isPending} onClick={() => cancel.mutate(audit.auditId)}>Cancel Audit</button>;
  const error = <ErrorNotice error={cancel.error}/>;
  // Terminal states keep the log readable; the stop note says why a limit ended the audit.
  const log = <RunLog path={`/audits/${encodeURIComponent(audit.auditId)}/log`} active={polling(audit.status)} logBytes={logBytes}/>;
  const logDetails = <details className="console-disclosure"><summary>Details</summary>{log}</details>;
  const stop = audit.exit?.stop ? stopLabels[audit.exit.stop] : undefined;
  const stopNote = stop && <p role="status">{stop}</p>;
  switch (audit.status) {
    case 'queued': return <div className="audit-progress">
      {error}
      <p role="status">{`${round} is queued. ${audit.queuePosition ? `Position ${audit.queuePosition} in the queue. ` : ''}Waiting for the runner.`}</p>
      <div className="section-actions">{cancelButton}</div>
    </div>;
    case 'running': return <div className="audit-progress">
      {error}
      <p role="status">{`${round} is running. ${progress(audit)}.`}</p>
      <div className="section-actions">{cancelButton}</div>
      <details className="console-disclosure"><summary>Details</summary><RunMeter audit={audit}/><JobTable jobs={audit.jobs}/>{log}</details>
    </div>;
    case 'cancel_requested': return <div className="audit-progress">
      {error}
      <p role="status">Stopping agents and containers…</p>
      <details className="console-disclosure"><summary>Details</summary><RunMeter audit={audit}/><JobTable jobs={audit.jobs}/>{log}</details>
    </div>;
    case 'completed': return <div className="audit-progress">
      <h2>Audit Finished</h2>
      {stopNote}
      {after}
      {logDetails}
    </div>;
    case 'failed': return <div className="audit-progress">
      <h2>Audit Failed</h2>
      <ErrorNotice error={audit.error ?? 'The audit failed.'}/>
      {stopNote}
      {after}
      {logDetails}
    </div>;
    case 'interrupted': return <div className="audit-progress">
      <p role="status">Mentat stopped unexpectedly. Start a new audit.</p>
      {stopNote}
      {after}
      {logDetails}
    </div>;
    case 'canceled': return <div className="audit-progress">
      <p role="status">Canceled. Start a new audit when ready.</p>
      {stopNote}
      {after}
      {logDetails}
    </div>;
  }
}

// The meter shows Spent in dollars for the cost-capped backends (Claude and the API key), where the cap is dollars (D17). The campaign row shows only for a campaign run.
export function RunMeter({ audit }: { audit: Pick<AuditSnapshot, 'phase' | 'seconds' | 'backend' | 'usage'> & { run?: number | null } }) {
  const usage = audit.usage;
  const over = !!usage && usage.elapsedSeconds > audit.seconds;
  return <dl className="review-scope audit-meter">
    <div><dt>Phase</dt><dd>{audit.phase ? phaseLabels[audit.phase] : 'Starting'}</dd></div>
    {audit.run != null && <div><dt>Round</dt><dd>{`Round ${audit.run} of ${campaignCap}`}</dd></div>}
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

// The start form: what will run and what it may spend, in sentences built from the current settings. The pickers sit in a disclosure that opens when the chosen backend cannot run.
function StartAudit({ workspaceId, disabled, rules, last, onStarted }: { workspaceId: string; disabled: boolean; rules: number; last?: AuditSnapshot; onStarted: (auditId: string) => void }) {
  const client = useQueryClient();
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const keyError = system.data?.apiKey.error;
  const keySet = !!system.data?.apiKey.set && !keyError;
  const claudeSignedIn = !!system.data?.claude.signedIn;
  const [settings, setSettings] = useState<RunSettingsValue>({ seconds: limits[0].seconds, backend: 'claude', costCap: 2 });
  // One ID per form instance (D15), so a retry after a lost response replays the same audit. A definite refusal (4xx) gets a new ID; a 5xx or lost response keeps it, so the retry cannot start a second audit.
  const [auditId, setAuditId] = useState(newAuditId);
  const unavailable = (settings.backend === 'claude' && !claudeSignedIn) || (settings.backend === 'responses' && !keySet);
  // Opens when the chosen backend cannot run, and stays as the person left it afterwards.
  const [limitsOpen, setLimitsOpen] = useState(false);
  const known = !!system.data;
  useEffect(() => { if (known && unavailable) setLimitsOpen(true); }, [known, unavailable]);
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
  const backend = backends.find(choice => choice.value === settings.backend)?.label;
  // When the chosen backend cannot run, the sentence says so instead of promising a spend it cannot make.
  const spend = known && unavailable ? (settings.backend === 'claude' ? 'Claude is not signed in. Choose another backend or sign in in Settings.' : 'The OpenAI API Key backend needs a saved key. Choose another backend or set the key in Settings.')
    : settings.backend === 'codex' ? `Up to ${settings.seconds / 60} minutes on ${backend}. The plan has no cost cap here; its own plan limit applies.`
    : `Up to ${settings.seconds / 60} minutes and up to $${settings.costCap} on ${backend}.`;
  return <div className="audit-start-form">
    <p>{`Mentat will check ${rules} ${rules === 1 ? 'rule' : 'rules'} on the Private Copy.`}</p>
    <p>{spend}</p>
    {last?.usage && <p className="audit-note">{`The last round took ${clock(last.usage.elapsedSeconds)}${last.backend !== 'codex' && last.usage.spent !== null ? ` and cost ${dollars(last.usage.spent)}` : ''}.`}</p>}
    <ErrorNotice error={start.error}/>
    <div className="section-actions">
      <button className="button primary" disabled={disabled || unavailable || start.isPending} onClick={() => start.mutate()}>Run Audit</button>
    </div>
    <details className="console-disclosure" open={limitsOpen} onToggle={event => setLimitsOpen(event.currentTarget.open)}>
      <summary>Change Limits and Backend</summary>
      <div className="audit-start">
        <RunSettings value={settings} onChange={setSettings} limits={limits} keySet={keySet} keyError={keyError} claudeSignedIn={claudeSignedIn} disabled={start.isPending}/>
      </div>
    </details>
  </div>;
}
