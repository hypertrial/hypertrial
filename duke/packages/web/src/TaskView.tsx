import { useEffect, useId, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowUp, Check, ChevronLeft, Download, Expand, GitCompare, PanelRightClose, Square, ShieldCheck } from 'lucide-react';
import { Link } from 'react-router-dom';
import type { ApprovalRequest, DecisionReview, Task } from '@hypertrial/contracts';
import { getTask, post, request } from './api';
import { date, Dialog, Empty, ErrorNotice, short, Status } from './ui';

export default function TaskView({ task, runner = 'docker' }: { task: Task; runner?: 'docker'|'host' }) {
 const reviewOpener=useRef<HTMLElement|null>(null);
 const panelId = useId();
 const tabs = ['Changes','Assurance','Activity'] as const;
 const client = useQueryClient(); const [tab, setTab] = useState<'Changes'|'Assurance'|'Activity'>('Changes'); const [message, setMessage] = useState(''); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false); const [expanded, setExpanded] = useState(false); const [split, setSplit] = useState(() => { try { const value=Number(localStorage.getItem('cockpit-panel-split')); return value>=30 && value<=70 ? value : 48; } catch { return 48; } }); const [review, setReview] = useState<DecisionReview>(); const [compare, setCompare] = useState(''); const [comparison, setComparison] = useState<unknown>(); const [hostReview, setHostReview] = useState<string>(); const [recoveryReview,setRecoveryReview]=useState(false); const [confirmedStopped,setConfirmedStopped]=useState(false); const [cleanupReview,setCleanupReview]=useState(false);
 useEffect(() => { try { localStorage.setItem('cockpit-panel-split',String(split)); } catch { /* The layout works when browser storage is unavailable. */ } },[split]);
 useEffect(() => { if (hostReview && (hostReview !== task.candidateRevision || runner !== 'host')) { setHostReview(undefined); setError(new Error('The candidate or runner changed. Review the current revision again.')); } }, [task.candidateRevision, runner, hostReview]);
 const query = useQuery({ queryKey: ['task', task.id], queryFn: () => getTask(task.id) });
 const act = async (path: string, body?: unknown) => { setBusy(true); setError(undefined); try { const result = await post(path, body); await client.invalidateQueries(); return result; } catch (e) { setError(e); } finally { setBusy(false); } };
 const send = async (e: React.FormEvent) => { e.preventDefault(); if (!message.trim()) return; const text = message; setMessage(''); const result = await act(`/tasks/${task.id}/message`, { text }); if (result === undefined) setMessage(text); };
 const prepare = async (event:React.MouseEvent<HTMLButtonElement>) => { reviewOpener.current=event.currentTarget; const result = await act(`/tasks/${task.id}/accept/prepare`) as DecisionReview | undefined; if (result) setReview(result); };
 const exportRun = async () => { const result = await act(`/tasks/${task.id}/export`) as {downloadUrl: string} | undefined; if (result?.downloadUrl) window.location.assign(result.downloadUrl); };
 const compareRun = async () => { setError(undefined); try { setComparison(await request(`/tasks/${task.id}/compare?run=${encodeURIComponent(compare)}`)); } catch (e) { setError(e); } };
 const data = query.data; const assurance = data?.task.assurance || task.assurance;
 return <div className="task-page"><header className="task-header"><div><Link className="back-link" to="/"><ChevronLeft size={15}/> All work</Link><div className="title-row"><h1>{task.title}</h1><Status value={task.status}/></div><div className="subtle">{task.model || 'Model unavailable'} <span className="separator">/</span> {task.effort || 'Effort unavailable'} <span className="separator">/</span> Started {date(task.createdAt)}</div></div><div className="header-actions">{['review','accepted','failed','canceled'].includes(task.status) && <button className="button ghost" disabled={busy} onClick={() => act(`/tasks/${task.id}/archive`)}>{task.archived ? 'Unarchive' : 'Archive'}</button>}{task.archived && task.worktreePath && <button className="button ghost" disabled={busy} onClick={() => setCleanupReview(true)}>Clean workspace</button>}{task.status === 'interrupted' && <button className="button secondary" onClick={() => {setConfirmedStopped(false);setRecoveryReview(true);}}>Recover task</button>}<button className="button secondary" onClick={exportRun} disabled={busy || !assurance.runId} title={assurance.runId ? 'Export saved verification evidence' : 'No saved verification evidence yet'}><Download size={15}/> Export</button></div></header>
 <ErrorNotice error={error || query.error}/>{query.isLoading ? <div className="loading">Loading task…</div> : data && <div className={'task-split ' + (expanded ? 'detail-expanded' : '')} style={expanded ? undefined : {gridTemplateColumns: `minmax(340px, ${split}fr) 6px minmax(400px, ${100-split}fr)`}}>
 <section className="conversation"><div className="panel-heading"><div><h2>Conversation</h2><p>Work and direction for this task</p></div>{['queued','running','starting','waiting','verifying'].includes(task.status) && <button className="button ghost" disabled={busy} onClick={() => act(`/tasks/${task.id}/interrupt`)}><Square size={13}/>{task.status === 'verifying' ? 'Cancel verification' : task.status === 'queued' ? 'Cancel queued task' : 'Interrupt'}</button>}</div>
 <div className="conversation-scroll">{data.messages.length === 0 ? <Empty title="Ready for the work">The conversation will appear here when the task starts.</Empty> : data.messages.map(m => <article className={'message message-' + m.role} key={m.id}><div className="message-meta"><span className="avatar">{m.role === 'assistant' ? '✳' : m.role === 'user' ? 'Y' : '•'}</span><strong>{m.role === 'assistant' ? 'Agent' : m.role === 'user' ? 'You' : m.toolName || m.role}</strong><time>{date(m.createdAt)}</time></div><div className="message-body">{m.text}</div></article>)}
 {data.requests.filter(r => r.status === 'pending').map(r => <Request key={r.id} item={r} busy={busy} decide={(decision, answers) => act(`/tasks/${task.id}/requests/${r.id}`, {decision, ...(answers ? {answers} : {})})}/> )}</div>
 <form className="composer" onSubmit={send}><label htmlFor="message">Send a message or steer the task</label><textarea id="message" disabled={task.model === 'Mentat' || task.workspaceRemoved} value={message} onChange={e => setMessage(e.target.value)} placeholder="Add context or give direction…" rows={3}/><div className="composer-footer"><span>{task.model === 'Mentat' ? 'Verification-only task. Start a coding task from its project.' : 'Send guidance now or start a follow-up turn.'}</span><button className="send" aria-label="Send message" disabled={busy || !message.trim() || task.model === 'Mentat' || task.workspaceRemoved}><ArrowUp size={17}/></button></div></form></section>
 <div className="split-handle" role="separator" aria-label="Resize conversation and detail panels" aria-orientation="vertical" aria-valuemin={30} aria-valuemax={70} aria-valuenow={split} tabIndex={0} onKeyDown={e => { if (['ArrowLeft','ArrowRight','Home','End'].includes(e.key)) { e.preventDefault(); setSplit(v => e.key==='Home'?30:e.key==='End'?70:Math.max(30,Math.min(70,v+(e.key==='ArrowLeft'?-2:2)))); } }} onPointerDown={e => { const parent = e.currentTarget.parentElement; if (!parent) return; e.currentTarget.setPointerCapture(e.pointerId); }} onPointerMove={e => { if (!e.currentTarget.hasPointerCapture(e.pointerId)) return; const rect = e.currentTarget.parentElement!.getBoundingClientRect(); setSplit(Math.max(30, Math.min(70, Math.round((e.clientX - rect.left) / rect.width * 100)))); }}/>
 <section className="detail-panel"><div className="detail-top"><div className="tabs" role="tablist">{tabs.map((t,index) => <button id={`${panelId}-${t}`} role="tab" aria-controls={panelId} tabIndex={tab === t ? 0 : -1} onKeyDown={e => { const next=e.key==='ArrowRight'?(index+1)%tabs.length:e.key==='ArrowLeft'?(index+tabs.length-1)%tabs.length:e.key==='Home'?0:e.key==='End'?tabs.length-1:undefined; if(next!==undefined){e.preventDefault();setTab(tabs[next]);document.getElementById(`${panelId}-${tabs[next]}`)?.focus();} }} aria-selected={tab === t} className={tab === t ? 'active' : ''} onClick={() => setTab(t)} key={t}>{t}</button>)}</div><button className="icon-button" title={expanded ? 'Restore split view' : 'Expand reading view'} onClick={() => setExpanded(!expanded)}>{expanded ? <PanelRightClose size={16}/> : <Expand size={16}/>}</button></div>
 <div className="detail-scroll" id={panelId} role="tabpanel" aria-labelledby={`${panelId}-${tab}`} tabIndex={0}>{tab === 'Changes' && <><div className="detail-intro"><h2>Candidate changes</h2><p>Review the captured difference from the task’s base revision.</p><div className="revision"><span>Base <code>{short(task.baseRevision)}</code></span><span>Candidate <code>{short(task.candidateRevision)}</code></span></div></div>{data.diff ? <pre className="diff">{data.diff.split('\n').map((line, i) => <span className={line.startsWith('+') && !line.startsWith('+++') ? 'added' : line.startsWith('-') && !line.startsWith('---') ? 'removed' : line.startsWith('@@') ? 'hunk' : ''} key={i}>{line || ' '}{'\n'}</span>)}</pre> : <Empty title="No captured changes yet">Changes appear here after a candidate is captured.</Empty>}</>}
 {tab === 'Assurance' && <><div className="detail-intro"><h2>Assurance</h2><p>Evidence is specific to a contract and candidate revision.</p></div><div className="assurance-summary"><div><span className="field-label">Verification</span><Status value={assurance.status}/></div><div><span className="field-label">Freshness</span><strong>{assurance.freshness}</strong></div><div><span className="field-label">Source qualification</span><strong>{assurance.qualification || 'Not reported'}</strong></div><div><span className="field-label">Eligible</span><strong>{assurance.eligible ? 'Yes' : 'No'}</strong></div><div><span className="field-label">Accepted</span><strong>{assurance.accepted ? 'Yes' : 'No'}</strong></div><div><span className="field-label">Revision</span><code>{short(assurance.revision)}</code></div></div>{assurance.detail && <p className="notice">{assurance.detail}</p>}{assurance.method && <p className="notice"><strong>Method:</strong> {assurance.method}</p>}{assurance.omissions?.map(o => <p className="notice" key={o}>{o}</p>)}<div className="section-actions"><button className="button secondary" disabled={busy || !task.candidateRevision || !['review','accepted'].includes(task.status)} onClick={() => runner === 'host' ? setHostReview(task.candidateRevision) : act(`/tasks/${task.id}/verify`)}><ShieldCheck size={15}/> Verify candidate</button><button className="button primary" disabled={busy || !assurance.eligible || assurance.accepted || !['review','accepted'].includes(task.status)} onClick={prepare}><Check size={15}/> Review acceptance</button></div><h3 className="section-title">Claims and assumptions</h3>{assurance.claims.length ? assurance.claims.map(c => <div className="claim" key={c.id}><div className="claim-title"><strong>{c.statement}</strong>{c.status && <Status value={c.status}/>}</div>{c.assumptions.map(a => <p key={a}><span>Assumption</span> {a}</p>)}{c.formal && <pre>{c.formal}</pre>}{c.checks?.map(ch => <p key={ch.id}><strong>{ch.kind} · {ch.status}</strong> {ch.detail}</p>)}</div>) : <p className="muted-block">No claims available for this run.</p>}<div className="compare"><label htmlFor="compare">Compare with a run</label><div><input id="compare" value={compare} onChange={e => setCompare(e.target.value)} placeholder="Run ID"/><button className="button secondary" disabled={!compare} onClick={compareRun}><GitCompare size={15}/> Compare</button></div>{comparison !== undefined && <pre>{JSON.stringify(comparison, null, 2)}</pre>}</div></>}
 {tab === 'Activity' && <><div className="detail-intro"><h2>Activity</h2><p>Task state and requests</p></div><div className="activity-row"><span className="timeline-dot"/><div><strong>Task {task.status}</strong><p>Updated {date(task.updatedAt)}</p>{task.error && <p>{task.error}</p>}</div></div>{data.requests.map(r => <div className="activity-row" key={r.id}><span className="timeline-dot"/><div><strong>{r.title}</strong><p>{r.kind} · {r.status}</p></div></div>)}</>}</div></section></div>}
 {cleanupReview && <Dialog title="Remove the settled workspace?" close={() => setCleanupReview(false)}><p className="dialog-copy">Remove this task’s clean worktree. Candidate commits and evidence stay preserved. Changed, ignored or untracked files block removal. Further coding will require a new task.</p><code>{task.worktreePath}</code><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setCleanupReview(false)}>Cancel</button><button className="button primary" disabled={busy} onClick={async () => { const result=await act(`/tasks/${task.id}/cleanup`); if(result!==undefined) setCleanupReview(false); }}>Remove clean workspace</button></div></Dialog>}
 {recoveryReview && <Dialog title="Recover interrupted work" close={() => setRecoveryReview(false)}><p className="dialog-copy">Cockpit cannot prove that a process stopped after a service interruption. Inspect the preserved worktree and native runtime before continuing. No previous action or approval will be replayed.</p><p><code>{task.worktreePath || 'No task worktree was created.'}</code></p><label className="check-label"><input type="checkbox" checked={confirmedStopped} onChange={e => setConfirmedStopped(e.target.checked)}/> I inspected the previous operation and confirm it is no longer running.</label><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setRecoveryReview(false)}>Cancel</button><button className="button primary" disabled={busy || !confirmedStopped} onClick={async () => { const result = await act(`/tasks/${task.id}/recover`, {confirmedStopped:true}); if(result !== undefined) setRecoveryReview(false); }}>Confirm inspected recovery</button></div></Dialog>}
 {hostReview && <Dialog title="Run checks on this host?" close={() => setHostReview(undefined)}><p className="dialog-copy">Verification can execute candidate code with your local account’s permissions. This consent applies to candidate <code>{hostReview}</code> only.</p><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setHostReview(undefined)}>Cancel</button><button className="button primary" disabled={busy} onClick={async () => { const result = await act(`/tasks/${task.id}/verify`, {hostConsent:true, revision:hostReview}); if (result !== undefined) setHostReview(undefined); }}>Run host verification</button></div></Dialog>}
 {review && <DecisionDialog review={review} error={error} returnFocus={reviewOpener.current} close={() => setReview(undefined)} confirm={async () => { const result = await act(`/tasks/${task.id}/accept`, {token: review.token}); if (result !== undefined) setReview(undefined); }}/>}</div>;
}
function Request({item, busy, decide}: {item: ApprovalRequest; busy: boolean; decide: (decision: 'approved'|'declined', answers?: Record<string,string>) => void}) {
 const [answers, setAnswers] = useState<Record<string,string>>({});
 const questions = item.questions?.length ? item.questions : [{id:item.id,question:'Answer',options:item.options}];
 const complete = questions.every(q => answers[q.id]?.trim());
 return <div className="request"><div className="request-heading">Action needed <Status value={item.kind}/></div><h3>{item.title}</h3><p>{item.detail}</p>
 {item.kind === 'question' && questions.map(q => <label key={q.id}>{q.question}{q.options?.length ? <select value={answers[q.id] || ''} onChange={e => setAnswers({...answers,[q.id]:e.target.value})}><option value="">Choose an answer</option>{q.options.map(o => <option key={o.id} value={o.id}>{o.label}</option>)}</select> : <input value={answers[q.id] || ''} onChange={e => setAnswers({...answers,[q.id]:e.target.value})}/>}</label>)}
 {item.canApprove === false && <p className="notice">This request would widen the task sandbox. Cockpit v0.1 can decline it, but does not grant unrestricted access.</p>}
 <div className="section-actions"><button className="button secondary" disabled={busy} onClick={() => decide('declined')}>Decline</button><button className="button primary" disabled={busy || item.canApprove === false || (item.kind === 'question' && !complete)} onClick={() => decide('approved',item.kind === 'question' ? answers : undefined)}>{item.kind === 'question' ? 'Send answer' : 'Approve'}</button></div></div>;
}

function readExecutionSummary(content: string) {
  try {
    const summary = JSON.parse(content);
    if (typeof summary?.lean_runs_on_host !== 'boolean' || !Array.isArray(summary.claims_and_checks)) return;
    const claims = (summary.claims_and_checks as { id?: unknown; statement?: unknown; assumptions?: unknown }[])
      .flatMap(claim => typeof claim?.id === 'string' && typeof claim.statement === 'string'
        ? [{ id: claim.id, statement: claim.statement, assumptions: Array.isArray(claim.assumptions)
          ? claim.assumptions.filter((assumption): assumption is string => typeof assumption === 'string') : [] }]
        : []);
    return { claims, leanRunsOnHost: summary.lean_runs_on_host as boolean };
  } catch {
    return undefined;
  }
}

export function DecisionDialog({ review, error, close, confirm, returnFocus }: {
  returnFocus?: HTMLElement | null; review: DecisionReview; error?: unknown; close: () => void; confirm: () => void | Promise<void>;
}) {
  const [pending, setPending] = useState(false);
  const approval = review.kind === 'approval';
  const artifacts = review.artifacts ?? [];
  const incomplete = artifacts.some(file => file.truncated) || (approval && artifacts.length === 0);
  // Mentat appends the derived summary after the committed files.
  const lastArtifact = artifacts.at(-1);
  const execution = approval && lastArtifact?.path === 'Execution summary (derived)' && !lastArtifact.truncated
    ? readExecutionSummary(lastArtifact.content) : undefined;
  const inputs = execution ? artifacts.slice(0, -1) : artifacts;
  const hostRunner = review.scope.runner === 'host';
  const repository = review.scope.repo.split('/').filter(Boolean).at(-1) ?? review.scope.repo;
  const scope = <dl className="review-scope">
    <div><dt>Repository</dt><dd>{review.scope.repo}</dd></div>
    <div><dt>Base revision</dt><dd>{review.scope.base}</dd></div>
    {review.scope.revision && <div><dt>Revision</dt><dd>{review.scope.revision}</dd></div>}
    <div><dt>Contract digest</dt><dd>{review.scope.digest}</dd></div>
    <div><dt>Runner</dt><dd>{review.scope.runner}</dd></div>
    <div><dt>Review expires</dt><dd>{date(review.expiresAt)}</dd></div>
  </dl>;
  const inputFiles = inputs.map(file => <details key={file.path}>
    <summary><code>{file.path}</code></summary>
    <pre>{file.content}</pre>
    {file.truncated && <p>This input is truncated.</p>}
  </details>);
  const filesInScope = review.files?.length ? <>
    <h3>Files in scope</h3>
    <ul>{review.files.map(file => <li key={file}><code>{file}</code></li>)}</ul>
  </> : null;
  const actions = <div className="dialog-actions">
    <button className="button secondary" onClick={close}>Cancel</button>
    <button className="button primary" disabled={pending || incomplete} onClick={async () => {
      if (pending) return;
      setPending(true);
      try { await confirm(); } finally { setPending(false); }
    }}>
      {pending ? 'Submitting…' : approval ? 'Approve contract' : 'Accept candidate'}
    </button>
  </div>;
  return <Dialog title={approval ? 'Review contract' : 'Review candidate acceptance'} close={close}
    returnFocus={returnFocus} className={approval ? 'approval-dialog' : undefined}>
    {approval ? <>
      <div className="approval-body">
        <p className="approval-context">Approve these checks for <strong>{repository}</strong>.</p>
        {execution?.claims.length ? <section className="approval-claims">
          <h3>What Mentat will check</h3>
          <ul>{execution.claims.map(claim => <li key={claim.id}>
            <span>{claim.statement}</span>
            {claim.assumptions.map((assumption, index) => <p key={index}><strong>Assumption</strong> {assumption}</p>)}
          </li>)}</ul>
        </section> : null}
        <section className="approval-runner">
          <h3>Where verification runs</h3>
          {hostRunner
            ? <p className="approval-warning">Host. Verification may execute code on this machine with your local account’s permissions.</p>
            : <p>Docker for behavior checks.{execution?.leanRunsOnHost && <> <strong className="approval-warning">Lean proofs run on this machine.</strong></>}</p>}
        </section>
        {incomplete && <p role="alert" className="error">Complete verification inputs are required to approve this contract.</p>}
        {(inputs.length > 0 || execution) && <details className="approval-disclosure review-artifacts">
          <summary>Verification inputs ({inputs.length} {inputs.length === 1 ? 'file' : 'files'})</summary>
          {inputFiles}
          {execution && <details><summary>Execution summary</summary><pre>{lastArtifact?.content}</pre></details>}
        </details>}
        <details className="approval-disclosure">
          <summary>Exact scope</summary>
          <p className="dialog-copy">{review.detail}</p>
          {scope}
          {filesInScope}
        </details>
      </div>
      <div className="approval-footer">
        <ErrorNotice error={error} tabIndex={0}/>
        <div className="approval-footer-row">
          <p>Expires <time dateTime={review.expiresAt}>{date(review.expiresAt)}</time></p>
          {actions}
        </div>
      </div>
    </> : <>
      <p className="dialog-copy">{review.detail}</p>
      {scope}
      {inputs.length > 0 && <section className="review-artifacts"><h3>Exact committed verification inputs</h3>{inputFiles}</section>}
      {filesInScope}
      <ErrorNotice error={error}/>
      {actions}
    </>}
  </Dialog>;
}
