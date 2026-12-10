import { useEffect, useId, useState, type ReactNode } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import type { AuditStatus, AutonomyBlockedReason, AutonomyList, AutonomyRecordItem, AutonomyRecordsPage, AutonomyResource, AutonomyRunSnapshot, AutonomyRunSummary, AutonomySessionStatus, AutonomySessionStatusResult, SystemStatus } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { JobTable, newAuditId, RunMeter, RunSettings, stopLabels, type RunSettingsValue } from './AuditRun';
import { RunLog } from './RunLog';
import { ErrorNotice, short } from './ui';
import './autonomy.css';

// Autonomy({projectId, readOnly}): starts, follows, stops and resumes the project's autonomy sessions, and reads their records.
// The stage comes from the newest run and the session's status; each stage names its next action. Query keys: ['autonomy', projectId]
// (the list), ['autonomy-run', runId], ['autonomy-session', sessionId, runStatus], ['autonomy-records', …] and ['autonomy-log-bytes', runId]
// (the last set by App.tsx). Mentat reads the repository; the browser sends only the project ID.

type Stage = 'start' | 'queued' | 'running' | 'stopping' | 'paused' | 'blocked' | 'completed' | 'invalidated' | 'failed' | 'interrupted';

const sessionLimits = [{ seconds: 1800, label: '30 Minutes' }, { seconds: 3600, label: '60 Minutes' }, { seconds: 7200, label: '120 Minutes' }];
const sessionLabels: Record<AutonomySessionStatus, string> = { queued: 'Queued', running: 'Running', paused: 'Paused', completed: 'Completed', blocked: 'Blocked', failed: 'Failed', stopped: 'Stopped', invalidated: 'Invalidated' };
const blockedLabels: Record<AutonomyBlockedReason, string> = { failed_jobs: 'Failed Jobs', deferred_decisions: 'Deferred Decisions', gap_findings: 'Gap Findings', unresolved_claims: 'Unresolved Claims' };
const mergePolicyLabels: Record<'github-protected' | 'controller-private', string> = { 'github-protected': 'GitHub Protected', 'controller-private': 'Controller Private' };
const resources: { value: AutonomyResource; label: string }[] = [
  { value: 'claims', label: 'Claims' }, { value: 'requirements', label: 'Requirements' }, { value: 'findings', label: 'Findings' },
  { value: 'evidence', label: 'Evidence' }, { value: 'jobs', label: 'Jobs' }, { value: 'inventory', label: 'Inventory' },
];
const recordFields = [['status', 'Status'], ['freshness', 'Freshness'], ['role', 'Role'], ['loop', 'Loop'], ['severity', 'Severity'], ['method', 'Method'], ['reason', 'Reason']] as const;

const active = (status?: AuditStatus) => status === 'queued' || status === 'running' || status === 'cancel_requested';

// The session status decides the stage once no run is active. A run that ended before its session was created has no session.
function stageOf(run?: AutonomyRunSummary, session?: AutonomySessionStatusResult): Stage {
  if (run && active(run.status)) return run.status === 'queued' ? 'queued' : run.status === 'running' ? 'running' : 'stopping';
  if (run?.status === 'failed') return 'failed';
  if (run?.status === 'interrupted') return 'interrupted';
  switch (session?.status) {
    case undefined: return 'start';
    case 'paused': case 'stopped': return 'paused';
    case 'blocked': return 'blocked';
    case 'completed': return 'completed';
    case 'invalidated': return 'invalidated';
    case 'failed': return 'failed';
    default: return 'interrupted';
  }
}

export function Autonomy({ projectId, readOnly }: { projectId: string; readOnly: boolean }) {
  const client = useQueryClient();
  const base = `/projects/${encodeURIComponent(projectId)}/autonomy`;
  const list = useQuery({ queryKey: ['autonomy', projectId], queryFn: () => request<AutonomyList>(base) });
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const keyError = system.data?.apiKey.error;
  const keySet = !!system.data?.apiKey.set && !keyError;
  const claudeSignedIn = !!system.data?.claude.signedIn;
  const [settings, setSettings] = useState<RunSettingsValue>({ seconds: 3600, backend: 'claude', costCap: 2 });
  // The browser names each run (H2 D15), so a retry after a lost response replays it. A definite refusal (4xx) gets a new ID.
  const [runId, setRunId] = useState(newAuditId);
  // A run started here is followed at once; otherwise the newest run of the repository is shown.
  const [started, setStarted] = useState<string>();
  const current = started ?? list.data?.runs[0]?.runId;
  const summary = list.data?.runs.find(run => run.runId === current);
  const detail = useQuery({
    queryKey: ['autonomy-run', current],
    queryFn: () => request<AutonomyRunSnapshot>(`/autonomy/runs/${encodeURIComponent(current!)}`),
    enabled: !!current,
    // Bridge events push progress (App.tsx); this is the 15 s safety refetch while the run is active.
    refetchInterval: query => active(query.state.data?.status) ? 15_000 : false,
  });
  const snapshot = detail.data;
  const run = snapshot ?? summary;
  const live = active(run?.status);
  // A run that ended without a session (canceled while queued, or refused) hands over the newest session when it is paused or blocked.
  const newest = list.data?.sessions[0];
  const handoff = !!run && !live && (newest?.status === 'paused' || newest?.status === 'blocked');
  const sessionId = run?.sessionId ?? (!run || handoff ? newest?.sessionId : undefined);
  // The status is read again when the run changes state, so a finished run shows its outcome at once.
  const session = useQuery({
    queryKey: ['autonomy-session', sessionId, run?.status],
    queryFn: () => request<AutonomySessionStatusResult>(`${base}/sessions/${encodeURIComponent(sessionId!)}`),
    enabled: !!sessionId,
    refetchInterval: live ? 15_000 : false,
  });
  const logBytes = useQuery<number>({ queryKey: ['autonomy-log-bytes', current], queryFn: () => 0, enabled: false }).data;
  const launch = useMutation({
    mutationFn: (resumeId?: string) => post<AutonomyRunSnapshot>(`${base}/runs`, { runId, backend: settings.backend, seconds: settings.seconds, ...(settings.backend === 'claude' || settings.backend === 'responses' ? { costCap: settings.costCap } : {}), ...(resumeId ? { sessionId: resumeId } : {}) }),
    onSuccess: result => {
      client.setQueryData(['autonomy-run', result.runId], result);
      setStarted(result.runId);
      setRunId(newAuditId());
      void client.invalidateQueries({ queryKey: ['autonomy', projectId] });
    },
    onError: error => { if (error instanceof RequestError && error.status < 500) setRunId(newAuditId()); },
  });
  const cancel = useMutation({
    mutationFn: (id: string) => post<AutonomyRunSnapshot>(`/autonomy/runs/${encodeURIComponent(id)}/cancel`),
    onSuccess: result => {
      client.setQueryData(['autonomy-run', result.runId], result);
      void client.invalidateQueries({ queryKey: ['autonomy', projectId] });
    },
  });

  if (list.isPending) return <p className="page-description" role="status">Loading autonomy…</p>;
  if (!list.data) return <>
    <ErrorNotice error={list.error}/>
    <button className="button secondary" onClick={() => void list.refetch()}>Retry Loading Autonomy</button>
  </>;
  if (!list.data.initialized) return <Initialize projectId={projectId} readOnly={readOnly}/>;
  if (!list.data.configCommitted) return <div className="audit-progress">
    <h3>Commit the Autonomy Configuration</h3>
    <p>Mentat wrote .mentat/workspace.json. Review and commit it in the repository, then start a session.</p>
    <div className="autonomy-actions"><button className="button secondary" disabled={list.isFetching} onClick={() => void list.refetch()}>Check Again</button></div>
  </div>;
  // A session's stage waits for its status; an active run needs none.
  if (sessionId && !session.data && !live) return session.isError
    ? <>
      <ErrorNotice error={session.error}/>
      <button className="button secondary" onClick={() => void session.refetch()}>Retry Loading Session</button>
    </>
    : <p className="page-description" role="status">Loading the session…</p>;

  const sessionData = session.data;
  const stage = stageOf(run, sessionData);
  const unavailable = (settings.backend === 'claude' && !claudeSignedIn) || (settings.backend === 'responses' && !keySet);
  const launchDisabled = readOnly || unavailable || launch.isPending;
  const settingsFields = <RunSettings value={settings} onChange={setSettings} limits={sessionLimits} keySet={keySet} keyError={keyError} claudeSignedIn={claudeSignedIn} disabled={launch.isPending}/>;
  const feedback = sessionId && <Feedback projectId={projectId} sessionId={sessionId} disabled={readOnly}/>;
  const resumeNamed = !!sessionId && /\bresume\b/i.test(run?.error ?? '');
  // A run canceled before its runner started has no start time, or still waits for the runner.
  const neverStarted = !run?.startedAt || snapshot?.phase === 'waiting_for_runner';
  let content: ReactNode;
  switch (stage) {
    case 'start': content = <div className="audit-start-form">
      <h3>Start an Autonomy Session</h3>
      <p>Agents work on branches in this repository and publish pull requests under the pinned merge policy.</p>
      <div className="audit-start">
        {settingsFields}
        <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start Session</button>
      </div>
    </div>; break;
    case 'queued': content = <div className="audit-progress">
      <p role="status">{snapshot?.queuePosition ? `Queued: Position ${snapshot.queuePosition}. Waiting for the runner.` : 'Queued: Waiting for the runner.'}</p>
      <div className="section-actions"><button className="button secondary" disabled={readOnly || cancel.isPending} onClick={() => cancel.mutate(current!)}>Cancel Run</button></div>
    </div>; break;
    case 'running': content = <div className="audit-progress">
      <p role="status">Stopping pauses the session; you can resume it.</p>
      {snapshot && <RunMeter audit={snapshot}/>}
      {snapshot && <JobTable jobs={snapshot.jobs} label="Session Jobs"/>}
      <div className="section-actions"><button className="button secondary" disabled={readOnly || cancel.isPending} onClick={() => cancel.mutate(current!)}>Stop Session</button></div>
      {feedback}
    </div>; break;
    case 'stopping': content = <div className="audit-progress">
      <p role="status">{neverStarted ? 'Canceling the Queued Run…' : 'Stopping agents and containers…'}</p>
      {snapshot && <RunMeter audit={snapshot}/>}
      {snapshot && <JobTable jobs={snapshot.jobs} label="Session Jobs"/>}
    </div>; break;
    case 'paused': content = <div className="audit-progress">
      <h3>Session Paused</h3>
      {run?.stop && stopLabels[run.stop] && <p role="status">{stopLabels[run.stop]}</p>}
      <p>Resume continues the queued work on the same source and policy.</p>
      <div className="audit-start-form">
        <div className="audit-start">
          {settingsFields}
          <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(sessionId)}>Resume Session</button>
          <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start New Session</button>
        </div>
      </div>
      {feedback}
    </div>; break;
    case 'blocked': content = <div className="audit-progress">
      <h3>Session Blocked</h3>
      <ul className="audit-list">{sessionData?.blockedBy.map(reason => <li key={reason}>{blockedLabels[reason]}</li>)}</ul>
      <p>Send feedback, then resume, or start a new session.</p>
      {feedback}
      <div className="autonomy-actions">
        <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(sessionId)}>Resume Session</button>
        <button className="button secondary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start New Session</button>
      </div>
    </div>; break;
    case 'completed': content = <div className="audit-progress">
      <h3>Session Completed</h3>
      {sessionData?.publications.map((publication, index) => publication.url
        ? <p key={index}>Pull Request Opened: <a href={publication.url}>{publication.url}</a></p>
        : <p key={index}>Publication Unconfirmed: Check the Pull Request on GitHub</p>)}
      {sessionData?.merges.filter(merge => merge.status === 'succeeded').map((_, index) => <p key={index}>Merged</p>)}
      <div className="autonomy-actions"><button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start New Session</button></div>
    </div>; break;
    case 'invalidated': content = <div className="audit-progress">
      <h3>Session Invalidated: The Source or Policy Changed</h3>
      <p>Start a new session.</p>
      <div className="autonomy-actions"><button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start New Session</button></div>
    </div>; break;
    case 'failed': content = <div className="audit-progress">
      <h3>Run Failed</h3>
      <ErrorNotice error={run?.error ?? 'The run stopped unexpectedly.'}/>
      <div className="autonomy-actions">
        {resumeNamed
          ? <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(sessionId)}>Resume Session</button>
          : <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start New Session</button>}
      </div>
    </div>; break;
    case 'interrupted': content = <div className="audit-progress">
      <h3>Mentat Stopped Unexpectedly</h3>
      <p>Resume the Session.</p>
      <div className="autonomy-actions">
        {sessionId
          ? <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(sessionId)}>Resume Session</button>
          : <button className="button primary" disabled={launchDisabled} onClick={() => launch.mutate(undefined)}>Start New Session</button>}
      </div>
    </div>; break;
  }
  // The log shows for any run that has started. It is paged from the run's own log route.
  const showLog = !!current && stage !== 'start' && stage !== 'queued';
  return <div className="autonomy" data-testid="autonomy-view" data-stage={stage}>
    <ErrorNotice error={launch.error ?? cancel.error}/>
    {(list.data.policy || list.data.policyError) && <dl className="autonomy-summary" aria-label="Autonomy Policy"><div><dt>Merge Policy</dt><dd>{list.data.policy ? mergePolicyLabels[list.data.policy.mergePolicy] : list.data.policyError}</dd></div></dl>}
    {content}
    {showLog && <RunLog path={`/autonomy/runs/${encodeURIComponent(current!)}/log`} active={live} logBytes={logBytes}/>}
    {sessionData && <SessionRecords key={sessionData.sessionId} projectId={projectId} session={sessionData}/>}
  </div>;
}

function Initialize({ projectId, readOnly }: { projectId: string; readOnly: boolean }) {
  const client = useQueryClient();
  const id = useId();
  const [mergePolicy, setMergePolicy] = useState<'github-protected' | 'controller-private'>('github-protected');
  const [trust, setTrust] = useState(false);
  const init = useMutation({
    mutationFn: () => post(`/projects/${encodeURIComponent(projectId)}/autonomy/init`, { mergePolicy, trustConfiguredChecks: trust }),
    onSuccess: () => void client.invalidateQueries({ queryKey: ['autonomy', projectId] }),
  });
  return <div className="audit-start-form">
    <h3>Autonomy Not Initialized</h3>
    <p>Mentat pins this repository’s checks, runner image, limits and merge policy. They cannot change later without a new Mentat state.</p>
    <ErrorNotice error={init.error}/>
    <form className="audit-start" onSubmit={event => { event.preventDefault(); init.mutate(); }}>
      <label htmlFor={id}>Merge Policy</label>
      <select id={id} value={mergePolicy} disabled={readOnly || init.isPending} onChange={event => setMergePolicy(event.target.value as typeof mergePolicy)}>
        <option value="github-protected">GitHub Protected</option>
        <option value="controller-private">Controller Private</option>
      </select>
      <label className="audit-radio"><input type="checkbox" checked={trust} disabled={readOnly || init.isPending} onChange={event => setTrust(event.target.checked)}/>Trust Configured Checks</label>
      <button className="button primary" disabled={readOnly || init.isPending}>Initialize Autonomy</button>
    </form>
  </div>;
}

function Feedback({ projectId, sessionId, disabled }: { projectId: string; sessionId: string; disabled: boolean }) {
  const id = useId();
  const [message, setMessage] = useState('');
  const [requestId, setRequestId] = useState(newAuditId);
  const send = useMutation({
    mutationFn: () => post(`/projects/${encodeURIComponent(projectId)}/autonomy/sessions/${encodeURIComponent(sessionId)}/feedback`, { requestId, message }),
    onSuccess: () => { setMessage(''); setRequestId(newAuditId()); },
    onError: error => { if (error instanceof RequestError && error.status < 500) setRequestId(newAuditId()); },
  });
  return <form className="autonomy-feedback" onSubmit={event => { event.preventDefault(); send.mutate(); }}>
    <label htmlFor={id}>Feedback</label>
    <textarea id={id} className="audit-feedback" rows={3} value={message} disabled={disabled || send.isPending} onChange={event => setMessage(event.target.value)}/>
    <ErrorNotice error={send.error}/>
    {send.isSuccess && <p role="status" className="autonomy-note">Feedback recorded.</p>}
    <div className="section-actions"><button className="button secondary" disabled={disabled || send.isPending || !message.trim()}>Send Feedback</button></div>
  </form>;
}

// The records of the session, 25 a page. A page after the first is pinned to the ledger revision it was read at, so a changed ledger
// returns 409; the view then goes back to the first page and says so.
function SessionRecords({ projectId, session }: { projectId: string; session: AutonomySessionStatusResult }) {
  const titleId = useId();
  const [resource, setResource] = useState<AutonomyResource>('claims');
  const [offsets, setOffsets] = useState([0]);
  const [pinned, setPinned] = useState<number>();
  const [changed, setChanged] = useState(false);
  const offset = offsets[offsets.length - 1];
  const page = useQuery({
    queryKey: ['autonomy-records', session.sessionId, session.revision, resource, offset, pinned],
    queryFn: () => request<AutonomyRecordsPage>(`/projects/${encodeURIComponent(projectId)}/autonomy/sessions/${encodeURIComponent(session.sessionId)}/records?resource=${resource}&offset=${offset}${pinned === undefined ? '' : `&revision=${pinned}`}`),
    retry: false,
  });
  const expired = page.error instanceof RequestError && page.error.status === 409;
  useEffect(() => { if (expired) { setOffsets([0]); setPinned(undefined); setChanged(true); } }, [expired]);
  const choose = (next: AutonomyResource) => { setResource(next); setOffsets([0]); setPinned(undefined); setChanged(false); };
  const label = resources.find(item => item.value === resource)!.label;
  const data = page.data;
  return <section className="autonomy-records" data-testid="autonomy-records" aria-labelledby={titleId}>
    <h3 id={titleId}>Records</h3>
    <dl className="autonomy-summary" aria-label="Session Summary">
      <div><dt>Session</dt><dd><code>{session.sessionId}</code></dd></div>
      <div><dt>Revision</dt><dd><code>{session.revision}</code></dd></div>
      <div><dt>Base</dt><dd><code>{short(session.base)}</code></dd></div>
      <div><dt>Status</dt><dd>{sessionLabels[session.status]}</dd></div>
      <div><dt>Freshness</dt><dd>{session.freshness.status === 'current' ? 'Current' : 'Unknown'}</dd></div>
    </dl>
    <div className="autonomy-tabs" role="group" aria-label="Session Records">
      {resources.map(item => <button key={item.value} className={resource === item.value ? 'active' : ''} aria-pressed={resource === item.value} onClick={() => choose(item.value)}>{item.label} <span>{session.counts[item.value]}</span></button>)}
    </div>
    {changed && <p className="autonomy-note" role="status">The Session Changed. Showing the First Page.</p>}
    {page.isPending && !expired && <p className="autonomy-message" role="status">Loading {label}…</p>}
    {page.isError && !expired && <p className="autonomy-warning" role="alert">Couldn’t load these readings. <button className="text-button" disabled={page.isFetching} onClick={() => void page.refetch()}>Retry Readings</button></p>}
    {data && <>
      <div className="autonomy-list">{data.items.map(item => <RecordRow key={'path' in item ? item.path : item.id} item={item}/>)}</div>
      {data.items.length === 0 && <p className="autonomy-message">No {label} Yet.</p>}
      <div className="autonomy-paging">
        <span>{data.total ? `${data.offset + 1}–${data.offset + data.items.length} of ${data.total}` : '0 Results'}</span>
        <button className="button secondary" disabled={offsets.length === 1} onClick={() => { if (offsets.length === 2) setPinned(undefined); setChanged(false); setOffsets(previous => previous.slice(0, -1)); }}>Previous</button>
        <button className="button secondary" disabled={data.next === null} onClick={() => { setPinned(pinned ?? data.revision); setChanged(false); setOffsets(previous => [...previous, data.next!]); }}>Next</button>
      </div>
    </>}
  </section>;
}

// An inventory item is a surface with its mapping status; a record is a ledger entry with the fields the projection kept.
function RecordRow({ item }: { item: AutonomyRecordItem }) {
  if ('path' in item) return <article className="autonomy-row">
    <strong>{item.path}</strong>
    <dl><div><dt>Status</dt><dd>{item.status}</dd></div><div><dt>Reason</dt><dd>{item.reason}</dd></div></dl>
  </article>;
  return <article className="autonomy-row">
    <strong>{item.id}</strong>
    {(item.statement ?? item.summary) && <p>{item.statement ?? item.summary}</p>}
    <dl>{recordFields.map(([key, name]) => item[key] !== undefined && <div key={key}><dt>{name}</dt><dd>{item[key]}</dd></div>)}</dl>
    {item.unavailable_fields && item.unavailable_fields.length > 0 && <p className="autonomy-message">Unavailable: {item.unavailable_fields.join(', ')}</p>}
  </article>;
}
