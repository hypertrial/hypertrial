import { useEffect, useId, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditBackend, AuditList, AuditPhase, CohortCase, CohortList, CohortResult, EvidenceVerifyResult, SystemStatus } from '@hypertrial/contracts';
import { post, request, RequestError } from './api';
import { limits, newAuditId } from './AuditRun';
import { RunLog } from './RunLog';
import { date, Empty, ErrorNotice, short } from './ui';
import './cohort.css';

// Cohort({workspaceId, approved, readOnly}): imports a cohort folder, starts it and follows its cases. The newest cohort is shown,
// or the import form when there is none or Import Another Cohort is chosen. Query keys: ['cohorts', workspaceId], ['cohort', cohortId].
// EvidenceExport({campaignId} | {cohortId} | {taskId}) exports the evidence bundle, then shows its verify result.

type ExportResult = { downloadUrl: string; verify: EvidenceVerifyResult };
type ExportSubject = { campaignId: string } | { cohortId: string } | { taskId: string };

const backends: { value: AuditBackend; label: string }[] = [{ value: 'claude', label: 'Claude (Haiku 5.5)' }, { value: 'codex', label: 'Codex (ChatGPT Plan)' }, { value: 'responses', label: 'OpenAI API Key' }];
const costCaps = [1, 2, 5, 10];
const phaseLabels: Record<AuditPhase, string> = { waiting_for_runner: 'Waiting for Runner', preflight: 'Preflight', snapshot: 'Snapshot', session: 'Agent Session', report: 'Report', finished: 'Finishing' };
const caseLabels: Record<CohortCase['status'], string> = { not_started: 'Not Started', queued: 'Queued', running: 'Running', cancel_requested: 'Canceling', completed: 'Completed', failed: 'Failed', canceled: 'Canceled', interrupted: 'Interrupted', skipped: 'Skipped' };
const ruleLabels = { pass: 'Pass', violation: 'Violation', incomplete: 'Incomplete' } as const;
const statusLabels = { imported: 'Imported', running: 'Running', stopped: 'Stopped', finished: 'Finished' } as const;
const checkLabels: Record<EvidenceVerifyResult['checks'][number]['name'], string> ={ files: 'Files', journal: 'Journal', approved_scope: 'Approved Scope', gate_b: 'Gate B', inputs: 'Inputs', deviations: 'Deviations', run: 'Run', approved_contract: 'Approved Contract', decisions: 'Decisions' };

function caseLabel(item: CohortCase) {
  if (item.status === 'queued') return item.queuePosition ? `Queued · Position ${item.queuePosition}` : 'Queued';
  if (item.status === 'running' && item.phase) return `Running · ${phaseLabels[item.phase]}`;
  return caseLabels[item.status];
}

export function Cohort({ workspaceId, approved, readOnly }: { workspaceId: string; approved: boolean; readOnly: boolean }) {
  const client = useQueryClient();
  const [chosen, setChosen] = useState<string>();
  const [importing, setImporting] = useState(false);
  const list = useQuery({ queryKey: ['cohorts', workspaceId], queryFn: () => request<CohortList>(`/workspaces/${encodeURIComponent(workspaceId)}/cohorts`), enabled: approved });
  const audits = useQuery({ queryKey: ['audits', workspaceId], queryFn: () => request<AuditList>(`/workspaces/${encodeURIComponent(workspaceId)}/audits`), enabled: approved });
  // App.tsx refetches the audit list on each audit event. Cohort audits are not in that list, so the cohort queries refetch with it.
  useEffect(() => {
    if (!audits.dataUpdatedAt) return;
    void client.invalidateQueries({ queryKey: ['cohorts', workspaceId] });
    void client.invalidateQueries({ queryKey: ['cohort'] });
  }, [client, workspaceId, audits.dataUpdatedAt]);
  const cohortId = chosen ?? list.data?.cohorts[0]?.cohortId;
  const cohort = useQuery({
    queryKey: ['cohort', cohortId],
    queryFn: () => request<CohortResult>(`/cohorts/${encodeURIComponent(cohortId!)}`),
    enabled: approved && !!cohortId,
    retry: false,
    refetchInterval: query => query.state.data?.status === 'running' ? 2_000 : false,
  });
  const open = (id: string) => { setChosen(id); setImporting(false); };
  if (!approved) return <Empty title="No Approved Scope">Approve the scope at Gate A before importing a cohort.</Empty>;
  if (list.isPending) return <p className="page-description" role="status">Loading cohorts…</p>;
  if (!cohortId || importing) return <div className="cohort">
    <ErrorNotice error={list.error}/>
    <CohortImport workspaceId={workspaceId} cohorts={list.data?.cohorts ?? []} readOnly={readOnly} onImported={open} onOpen={open}/>
  </div>;
  const view = cohort.data;
  if (!view) return cohort.isError ? <div className="cohort">
    <ErrorNotice error={cohort.error}/>
    <div className="cohort-actions">
      <button className="button secondary" onClick={() => void cohort.refetch()}>Retry Loading Cohort</button>
      <button className="button secondary" onClick={() => setImporting(true)}>Import Another Cohort</button>
    </div>
  </div> : <p className="page-description" role="status">Loading cohort…</p>;
  return <div className="cohort">
    <ErrorNotice error={cohort.error}/>
    <div className="cohort-head">
      <p>Folder <code>{view.folder}</code></p>
      <button className="button secondary" disabled={readOnly} onClick={() => setImporting(true)}>Import Another Cohort</button>
    </div>
    {view.status === 'imported' ? <CohortStart key={view.cohortId} cohort={view} readOnly={readOnly}/> : <>
      {view.stop ? <StopNotice stop={view.stop}/> : <h3>{view.status === 'running' ? 'Cohort Running' : 'Cohort Finished'}</h3>}
      {view.status === 'running' && <p role="status" className="cohort-note">Select View Log to follow a case. Cancel stops that case.</p>}
      <CohortCases key={view.cohortId} cohort={view} readOnly={readOnly}/>
      {view.status === 'finished' && <EvidenceExport cohortId={view.cohortId}/>}
    </>}
  </div>;
}

// The form ID is kept after a 5xx, so a retry replays the same cohort; a 4xx refusal gets a new one.
function CohortImport({ workspaceId, cohorts, readOnly, onImported, onOpen }: { workspaceId: string; cohorts: CohortList['cohorts']; readOnly: boolean; onImported: (cohortId: string) => void; onOpen: (cohortId: string) => void }) {
  const client = useQueryClient();
  const folderId = useId();
  const helpId = useId();
  const earlierId = useId();
  const [folder, setFolder] = useState('');
  const [cohortId, setCohortId] = useState(newAuditId);
  const importCohort = useMutation({
    mutationFn: () => post<CohortResult>('/cohorts', { cohortId, workspaceId, folder: folder.trim() }),
    onSuccess: result => {
      client.setQueryData(['cohort', result.cohortId], result);
      void client.invalidateQueries({ queryKey: ['cohorts', workspaceId] });
      onImported(result.cohortId);
    },
    onError: error => { if (error instanceof RequestError && error.status < 500) setCohortId(newAuditId()); },
  });
  return <div className="cohort-import">
    <ErrorNotice error={importCohort.error}/>
    <label htmlFor={folderId}>Cohort Folder</label>
    <input id={folderId} aria-describedby={helpId} value={folder} disabled={importCohort.isPending} onChange={event => setFolder(event.target.value)}/>
    <p id={helpId} className="cohort-note">A folder with control/ and one folder per blind case, named in hexadecimal. Duke reads it; nothing in it changes.</p>
    <div className="cohort-actions">
      <button className="button primary" disabled={readOnly || importCohort.isPending || !folder.trim()} onClick={() => importCohort.mutate()}>Import Cohort</button>
    </div>
    {cohorts.length > 0 && <>
      <label htmlFor={earlierId}>Earlier Cohorts</label>
      <select id={earlierId} value="" disabled={importCohort.isPending} onChange={event => onOpen(event.target.value)}>
        <option value="" disabled>Select a Cohort</option>
        {cohorts.map(item => <option key={item.cohortId} value={item.cohortId}>{`${short(item.cohortId)} · ${statusLabels[item.status]} · ${date(item.createdAt)}`}</option>)}
      </select>
    </>}
  </div>;
}

// The StartAudit form (AuditRun.tsx): a backend, a time limit and a cost cap for the Claude and API key backends.
function CohortStart({ cohort, readOnly }: { cohort: CohortResult; readOnly: boolean }) {
  const client = useQueryClient();
  const id = useId();
  const costId = useId();
  const group = useId();
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const keySet = !!system.data?.apiKey.set;
  const claudeSignedIn = !!system.data?.claude.signedIn;
  const [seconds, setSeconds] = useState(limits[0].seconds);
  const [backend, setBackend] = useState<AuditBackend>('claude');
  const [costCap, setCostCap] = useState(2);
  const unavailable = (backend === 'claude' && !claudeSignedIn) || (backend === 'responses' && !keySet);
  const start = useMutation({
    mutationFn: () => post<CohortResult>(`/cohorts/${encodeURIComponent(cohort.cohortId)}/start`, { backend, seconds, ...(backend === 'claude' || backend === 'responses' ? { costCap } : {}) }),
    onSuccess: result => {
      client.setQueryData(['cohort', result.cohortId], result);
      void client.invalidateQueries({ queryKey: ['cohorts', cohort.workspaceId] });
    },
  });
  return <div className="audit-start-form cohort-start">
    <h3>Cohort Imported</h3>
    <p className="notice">Each case runs the approved scope with its source revision set to the case&rsquo;s commit. This is recorded as a deviation.</p>
    <p>{cohort.fas.origin === 'reviewed' ? <>File Mappings from the Reviewed Run <code>{short(cohort.fas.fromAudit ?? undefined)}</code></> : 'Approved Requirements (No Reviewed Mappings Yet)'}</p>
    <ErrorNotice error={start.error}/>
    <div className="audit-start">
      <fieldset className="audit-backend">
        <legend>Backend</legend>
        {backends.map(choice => <label key={choice.value} className="audit-radio">
          <input type="radio" name={group} value={choice.value} checked={backend === choice.value} disabled={start.isPending || (choice.value === 'claude' && !claudeSignedIn) || (choice.value === 'responses' && !keySet)} onChange={() => setBackend(choice.value)}/>
          {choice.label}
        </label>)}
      </fieldset>
      {!claudeSignedIn && <p className="audit-hint">The Claude backend needs a sign-in. <Link to="/settings">Sign In to Claude in Settings</Link></p>}
      {!keySet && <p className="audit-hint">The OpenAI API Key backend needs a saved key. <Link to="/settings">Set the Key in Settings</Link></p>}
      <label htmlFor={id}>Time Limit</label>
      <select id={id} value={seconds} disabled={start.isPending} onChange={event => setSeconds(Number(event.target.value))}>
        {limits.map(limit => <option key={limit.seconds} value={limit.seconds}>{limit.label}</option>)}
      </select>
      {(backend === 'claude' || backend === 'responses') && <>
        <label htmlFor={costId}>Cost Cap</label>
        <select id={costId} value={costCap} disabled={start.isPending} onChange={event => setCostCap(Number(event.target.value))}>
          {costCaps.map(cap => <option key={cap} value={cap}>${cap}</option>)}
        </select>
      </>}
      <button className="button primary" disabled={readOnly || unavailable || start.isPending} onClick={() => start.mutate()}>Start Cohort</button>
    </div>
    <p className="cohort-note">Control runs first. If any control rule does not pass, the remaining cases are skipped.</p>
  </div>;
}

function StopNotice({ stop }: { stop: NonNullable<CohortResult['stop']> }) {
  return <div className="notice" role="status">
    <h3>{stop.reason === 'control_failed' ? 'Cohort Stopped: The Control Did Not Pass' : 'Cohort Stopped: The Control Run Did Not Complete'}</h3>
    <p>{stop.detail}</p>
    {stop.reason === 'control_failed' && <ul>{stop.rules.filter(rule => rule.status !== 'pass').map(rule => <li key={rule.obligationId}><code>{rule.obligationId}</code>: {ruleLabels[rule.status]}</li>)}</ul>}
    <p>Fix the scope or the control, then import a new cohort.</p>
  </div>;
}

function CohortCases({ cohort, readOnly }: { cohort: CohortResult; readOnly: boolean }) {
  const client = useQueryClient();
  const [logAudit, setLogAudit] = useState<string>();
  // The log size arrives with each audit event (App.tsx sets it), as in RunView.
  const logBytes = useQuery<number>({ queryKey: ['audit-log-bytes', logAudit], queryFn: () => 0, enabled: false }).data;
  const cancel = useMutation({
    mutationFn: (auditId: string) => post(`/audits/${encodeURIComponent(auditId)}/cancel`),
    onSuccess: () => void client.invalidateQueries({ queryKey: ['cohort', cohort.cohortId] }),
  });
  return <>
    <ErrorNotice error={cancel.error}/>
    <div className="audit-scroll" role="region" aria-label="Cohort Cases" tabIndex={0}>
      <table className="audit-table">
        <thead><tr><th scope="col">Case</th><th scope="col">Status</th>{cohort.obligations.map(id => <th scope="col" key={id}><code>{id}</code></th>)}<th scope="col">Actions</th></tr></thead>
        <tbody>{cohort.cases.map(item => {
          const who = item.slot === 'control' ? 'Control' : item.slot;
          const audit = item.auditId;
          return <tr key={item.slot}>
            <th scope="row">{item.slot === 'control' ? 'Control' : <code>{item.slot}</code>}</th>
            <td>{caseLabel(item)}</td>
            {cohort.obligations.map(id => {
              const rule = item.rules.find(entry => entry.obligationId === id);
              return <td key={id}>{rule ? ruleLabels[rule.status] : '—'}</td>;
            })}
            <td><div className="cohort-actions">
              {audit && <button className="button secondary" aria-label={`View Log for ${who}`} onClick={() => setLogAudit(audit)}>View Log</button>}
              {audit && (item.status === 'queued' || item.status === 'running') && <button className="button secondary" aria-label={`Cancel ${who}`} disabled={readOnly || cancel.isPending} onClick={() => cancel.mutate(audit)}>Cancel</button>}
            </div></td>
          </tr>;
        })}</tbody>
      </table>
    </div>
    {logAudit && <RunLog path={`/audits/${encodeURIComponent(logAudit)}/log`} active={cohort.status === 'running'} logBytes={logBytes}/>}
  </>;
}

// EvidenceExport({campaignId} | {cohortId} | {taskId}): exports the bundle, then offers the download and its verify result.
export function EvidenceExport(props: ExportSubject & { disabled?: boolean }) {
  const [ready, setReady] = useState<ExportResult>();
  const exporting = useMutation({
    mutationFn: () => 'taskId' in props
      ? post<ExportResult>(`/tasks/${encodeURIComponent(props.taskId)}/export`)
      : post<ExportResult>('/exports', 'campaignId' in props ? { campaignId: props.campaignId } : { cohortId: props.cohortId }),
    onSuccess: setReady,
  });
  const run = ready?.verify.kind === 'run';
  return <div className="cohort-export">
    <ErrorNotice error={exporting.error}/>
    <div className="cohort-actions">
      <button className="button secondary" disabled={props.disabled || exporting.isPending} onClick={() => exporting.mutate()}>Export Evidence</button>
    </div>
    {ready && <div className="cohort-ready" role="status">
      <h3>Export Ready</h3>
      <div className="cohort-actions">
        <a className="button primary" href={ready.downloadUrl} download>Download Evidence</a>
      </div>
      {ready.verify.status === 'pass'
        ? <p>Verified: {run ? `Run, ${ready.verify.counts.entries} Decisions` : `${ready.verify.counts.audits} Runs, ${ready.verify.counts.entries} Decisions`}</p>
        : <div className="notice"><strong>Verification Failed</strong><ul>{ready.verify.checks.filter(check => check.status === 'violation').map(check => <li key={check.name}><strong>{checkLabels[check.name]}</strong>: {check.detail}</li>)}</ul><p>{run ? 'Inspect the run, then export again.' : 'Export again; if it fails again, the evidence was changed after the run.'}</p></div>}
    </div>}
  </div>;
}
