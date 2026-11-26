import { useEffect, useId, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowUp, Check, ChevronLeft, Download, Expand, GitCompare, PanelRightClose, Square, ShieldCheck } from 'lucide-react';
import { Link, useSearchParams } from 'react-router-dom';
import type { ApprovalRequest, ContractCheckKind, ContractClaim, DecisionReview, Project, Task, TaskDetail, TaskLogPage } from '@hypertrial/contracts';
import { getTask, getTaskChanges, getTaskLog, post, request } from './api';
import ContractClaims from './ContractClaims';
import EvidenceInspector from './EvidenceInspector';
import { taskPhase, canReviewAcceptance, canVerifyCandidate, evidenceFreshness } from './taskPresentation';
import { date, Dialog, Empty, ErrorNotice, short, Status } from './ui';

const tabs = ['controls', 'changes', 'evidence', 'log'] as const;
type Tab = typeof tabs[number];

export default function TaskView({ task, project, boardHref, expanded, onToggleExpanded, panel, readOnly = false, observationCurrent = true, fixture }: { task: Task; project?: Project; boardHref: string; expanded: boolean; onToggleExpanded: () => void; panel?: Tab; readOnly?: boolean; observationCurrent?: boolean; fixture?: TaskDetail }) {
 const reviewOpener = useRef<HTMLElement|null>(null);
 const current = useRef({task, project, readOnly}); current.current = {task, project, readOnly};
 const panelId = useId();
 const [params, setParams] = useSearchParams();
 const selectedRun = params.get('run') ?? task.assurance.runId ?? '';
 const historicalSelection = !!selectedRun && selectedRun !== task.assurance.runId;
 const selectRun = (run:string) => { const updated = new URLSearchParams(params); updated.set('run', run); setParams(updated, {replace:true}); };
 const requestedTab = params.get('tab');
 const tab: Tab = panel ?? tabs.find(t => t === requestedTab) ?? 'controls';
 const selectTab = (next: Tab) => { const updated = new URLSearchParams(params); if (next === 'controls') updated.delete('tab'); else updated.set('tab', next); setParams(updated, {replace:true}); };
 const client = useQueryClient();
 const messageRevision = useRef(0); const sendingMessage = useRef(false);
 const [message, setMessage] = useState(''); const [composer, setComposer] = useState(false); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const [review, setReview] = useState<DecisionReview>(); const [compare, setCompare] = useState(''); const [comparison, setComparison] = useState<{before: string; after?: string; result: {before:{runId:string;status:string};after:{runId:string;status:string};claims:{id:string;checks:{id:string;kind:string;before:string;after:string}[]}[]}}>(); const [hostReview, setHostReview] = useState<string>(); const [recoveryReview,setRecoveryReview]=useState(false); const [confirmedStopped,setConfirmedStopped]=useState(false); const [cleanupReview,setCleanupReview]=useState(false); const [interruptedOperation,setInterruptedOperation]=useState<string>();
 const [reviewAction, setReviewAction] = useState<'reject' | 'defer' | 'resume'>(); const [reviewReason, setReviewReason] = useState('');
 const [interruptUnknown,setInterruptUnknown]=useState<string>();
 const [requestAnswers,setRequestAnswers]=useState<Record<string,Record<string,string>>>({});
 const runner = project?.contract.runner;
 useEffect(() => { if (hostReview && (hostReview !== task.candidateRevision || runner !== 'host')) { setHostReview(undefined); setError(new Error('The candidate or runner changed. Review the current revision again.')); } }, [task.candidateRevision, runner, hostReview]);
 const query = useQuery({ queryKey: ['task', task.id, 'summary'], queryFn: () => getTask(task.id), retry: false, enabled: !fixture && tab !== 'changes' });
 const changes = useQuery({queryKey:['task-changes',task.id,task.candidateRevision], queryFn:()=>getTaskChanges(task.id,task.candidateRevision), retry:false, enabled:!fixture && tab === 'changes', staleTime:task.candidateRevision ? Infinity : 0});
 const [pinnedLog,setPinnedLog] = useState<TaskLogPage>(); const [olderPages,setOlderPages] = useState<TaskLogPage[]>([]); const [loadingOlder,setLoadingOlder] = useState(false); const [olderError,setOlderError] = useState<unknown>();
 const log = useQuery({queryKey:['task-log',task.id], queryFn:()=>getTaskLog(task.id), retry:false, enabled:!fixture && tab === 'log' && !pinnedLog});
 const resumeLog = () => { setPinnedLog(undefined); setOlderPages([]); setOlderError(undefined); };
 const loadOlder = async () => { const before = olderPages.length ? olderPages[olderPages.length - 1].nextBefore : (pinnedLog ?? log.data)?.nextBefore; if (!before || loadingOlder) return; if (!pinnedLog && log.data) setPinnedLog(log.data); setLoadingOlder(true); setOlderError(undefined); try { const page = await getTaskLog(task.id,before); setOlderPages(pages=>[...pages,page]); } catch (error) { setOlderError(error); } finally { setLoadingOlder(false); } };
 const messages = fixture?.messages ?? [...olderPages.slice().reverse().flatMap(page=>page.messages),...((pinnedLog ?? log.data)?.messages ?? [])];
 const nextBefore = olderPages.length ? olderPages[olderPages.length - 1].nextBefore : (pinnedLog ?? log.data)?.nextBefore;
 const act = async (path: string, body?: unknown) => { if (current.current.readOnly) return; setBusy(true); setError(undefined); try { const result = await post(path, body); await client.invalidateQueries({predicate: query => !(query.queryKey[0] === 'task-changes' && query.queryKey[2])}); return result; } catch (e) { setError(e); } finally { setBusy(false); } };
 const send = async (e: React.FormEvent) => { e.preventDefault(); if (busy || sendingMessage.current || !message.trim() || !canMessage) return; sendingMessage.current = true; const text = message; const revision = messageRevision.current; setMessage(''); try { const result = await act(`/tasks/${task.id}/message`, { text }); if (messageRevision.current === revision) { if (result === undefined) setMessage(text); else setComposer(false); } } finally { sendingMessage.current = false; } };
 const prepare = async (event:React.MouseEvent<HTMLButtonElement>) => { reviewOpener.current=event.currentTarget; const result = await act(`/tasks/${task.id}/accept/prepare`) as DecisionReview | undefined; if (result) setReview(result); };
 const prepareReviewAction = async () => {
  if (!reviewAction) return;
  const result = await act(`/tasks/${task.id}/review-decision/prepare`, {action:reviewAction, reason:reviewReason}) as any;
  if (result?.token) { setReviewAction(undefined); setReview({token:result.token, kind:'reviewDecision', runId:result.evaluation.runId, action:result.action, reason:result.reason, scope:{repo:result.scope.repo, base:result.scope.base, revision:result.evaluation.revision, digest:result.scope.contract_digest, runner:result.scope.runner}, detail:'Review this exact evaluation.', expiresAt:result.expiresAt}); }
 };
 const exportRun = async () => { const result = await act(`/tasks/${task.id}/export`) as {downloadUrl: string} | undefined; if (result?.downloadUrl) window.location.assign(result.downloadUrl); };
 const compareRun = async () => {
  setError(undefined);
  const before = compare;
  const after = task.assurance.runId;
  if (!after) return;
  const scope = new URLSearchParams({run: before, against: after});
  try { setComparison({before, after, result: await request(`/tasks/${task.id}/compare?${scope}`)}); }
  catch (e) { setError(e); }
 };
 const data = fixture ?? query.data;
 const assurance = task.assurance;
 const recordedFreshness = evidenceFreshness(task);
 const freshness = !observationCurrent && recordedFreshness === 'current' ? 'unknown' : recordedFreshness;
 const verdict = assurance.status === 'pass' && freshness !== 'current' ? <span>Pass</span> : <Status value={assurance.status}/>;
 const detailCurrent = !!data && data.task.candidateRevision === task.candidateRevision && data.task.baseRevision === task.baseRevision;
 const requestsCurrent = !!data && data.task.turnId === task.turnId && data.task.status === task.status;
 const pending = data?.requests.filter(r => r.status === 'pending') || [];
 const canInterrupt = ['queued','running','starting','waiting','verifying'].includes(task.status);
 const interruptKey = data?.controlTarget?.identity ?? (task.status === 'verifying' ? 'verification' : task.turnId ?? task.updatedAt);
 const target = data?.controlTarget;
 const currentInterrupt = target ? data?.controlReceipts?.find(receipt =>
  receipt.target.identity === target.identity) : undefined;
 const readyToInterrupt = !panel || !!target && target.status === task.status && target.turnId === task.turnId && target.threadId === task.threadId;
 const interruptSent = canInterrupt && (interruptedOperation === interruptKey || !!currentInterrupt);
 const sendInterrupt = async () => {
  const body = target && readyToInterrupt ? {
   requestId: crypto.randomUUID(),
   expectedIdentity: target.identity, expectedStatus: target.status, expectedThreadId: target.threadId,
   expectedTurnId: target.turnId, expectedOperationId: target.operationId,
  } : undefined;
  const result = await act(`/tasks/${task.id}/interrupt`, body);
  if (result !== undefined && task.status !== 'queued') {
   if (!target) setInterruptedOperation(interruptKey);
  } else if (result === undefined && target) {
   setInterruptUnknown(interruptKey);
   void query.refetch();
  }
 };
 useEffect(() => {
  if (!canInterrupt || task.status === 'queued' || (interruptedOperation && interruptedOperation !== interruptKey)) setInterruptedOperation(undefined);
 }, [canInterrupt, interruptedOperation, interruptKey, task.status]);
 const canVerify = canVerifyCandidate(task, project);
 const needsApproval = project?.baseRevision === task.baseRevision && project.contract.status === 'needs-approval';
 const canMessage = task.model !== 'Mentat' && !task.workspaceRemoved && ['running','waiting','review','accepted','failed'].includes(task.status);
 const liveScopeMatches = (r: DecisionReview) => {
  const {task: live, project: p, readOnly: disconnected} = current.current;
  const digest = live.assurance.contractDigest ?? (p?.baseRevision === live.baseRevision ? p?.contract.digest : undefined);
  return !disconnected && !!p && (r.kind === 'reviewDecision' ? live.status === 'review' && live.assurance.freshness === 'current' && live.assurance.runId === r.runId && !live.assurance.accepted : canReviewAcceptance(live)) && r.scope.repo === p.path && r.scope.base === live.baseRevision && r.scope.revision === live.candidateRevision && r.scope.digest === digest && r.scope.runner === p.contract.runner;
 };
 return <div className={panel ? "task-page embedded-task" : "task-page"}>{!panel && <header className="task-header"><div><Link className="back-link" to={boardHref} state={{board:true}}><ChevronLeft size={15}/> Back to Board</Link><div className="title-row"><h1 id="task-inspector-title" tabIndex={-1}>{task.title}</h1></div><div className="subtle">{project?.name || 'Project unavailable'}</div></div><button className="button ghost inspector-expand" onClick={onToggleExpanded}>{expanded ? <PanelRightClose size={16}/> : <Expand size={16}/>} {expanded ? 'Restore Board' : 'Expand Inspector'}</button></header>}
 <ErrorNotice error={error || query.error}/>{!panel && <div className="detail-top"><div className="tabs" role="tablist" aria-label="Task inspector">{tabs.map((t,index) => <button id={`${panelId}-${t}`} role="tab" aria-controls={`${panelId}-panel`} tabIndex={tab === t ? 0 : -1} onKeyDown={e => { const next=e.key==='ArrowRight'?(index+1)%tabs.length:e.key==='ArrowLeft'?(index+tabs.length-1)%tabs.length:e.key==='Home'?0:e.key==='End'?tabs.length-1:undefined; if(next!==undefined){e.preventDefault();selectTab(tabs[next]);document.getElementById(`${panelId}-${tabs[next]}`)?.focus();} }} aria-selected={tab === t} className={tab === t ? 'active' : ''} onClick={() => selectTab(t)} key={t}>{t[0].toUpperCase()+t.slice(1)}</button>)}</div></div>}
 <div key={tab} className="detail-scroll" id={`${panelId}-panel`} role={panel ? undefined : "tabpanel"} aria-labelledby={panel ? undefined : `${panelId}-${tab}`} tabIndex={panel ? undefined : 0}>
 {tab === 'controls' && <div className="inspector-controls">
 {query.isLoading ? <p>Loading requests…</p> : query.error ? <button className="button secondary" onClick={() => query.refetch()}>Retry Loading Task Details</button> : task.status === 'waiting' && !requestsCurrent ? <p>Refreshing requests…</p> : requestsCurrent && pending.length > 0 && <section className="inspector-requests"><h2 className="inspector-request-title">Requests</h2>{pending.map(r => <Request key={r.id} item={r} busy={busy || readOnly}
  answers={requestAnswers[r.id] ?? {}}
  onAnswer={(questionId, answer) => setRequestAnswers(previous => ({
   ...previous, [r.id]: {...previous[r.id], [questionId]: answer},
  }))}
  decide={async (decision, answers) => {
   const result = await act(`/tasks/${task.id}/requests/${r.id}`, {decision, ...(answers ? {answers} : {})});
   if (result !== undefined) setRequestAnswers(previous => {
    const remaining = {...previous};
    delete remaining[r.id];
    return remaining;
   });
  }}/>)}</section>}
 {task.error && <p className="notice">{task.error}</p>}
 {task.status === 'interrupted' && <div className="inspector-actions"><button className="button secondary" disabled={readOnly} onClick={() => {setConfirmedStopped(false);setRecoveryReview(true);}}>Recover Task</button></div>}
 <dl className="inspector-facts"><div><dt>Phase</dt><dd>{readOnly && panel ? 'Unknown' : taskPhase(task)}</dd></div><div><dt>Candidate</dt><dd>{task.candidateRevision ? <code>{short(task.candidateRevision)}</code> : 'Not captured'}</dd></div><div><dt>Verification</dt><dd>{verdict}{['pass','fail','incomplete'].includes(assurance.status) && <small>{freshness}</small>}</dd></div><div><dt>Decision</dt><dd>{assurance.accepted ? (freshness === 'current' ? 'Accepted' : 'Accepted historically') : freshness === 'unknown' ? 'Eligibility Unknown' : assurance.eligible && freshness === 'current' ? 'Eligible' : 'Not eligible'}</dd></div></dl>
 <div className="inspector-actions">{canInterrupt && <button className="button secondary" disabled={readOnly || busy || interruptSent || !readyToInterrupt || interruptUnknown === interruptKey} onClick={sendInterrupt}><Square size={13}/>{currentInterrupt ? currentInterrupt.outcome === 'confirmed' ? 'Interrupt Confirmed' : currentInterrupt.outcome === 'unknown' ? 'Interrupt Unconfirmed' : 'Interrupt Requested' : interruptUnknown === interruptKey ? 'Interrupt Unconfirmed' : interruptSent ? 'Interrupt Request Sent' : task.status === 'verifying' ? 'Cancel Verification' : task.status === 'queued' ? 'Cancel Queued Task' : 'Interrupt'}</button>}{needsApproval && !fixture && <Link className="button secondary" to={`/projects/${project.id}`}>Review Contract</Link>}{canVerify && <button className="button secondary" disabled={readOnly || busy} onClick={() => runner === 'host' ? setHostReview(task.candidateRevision) : act(`/tasks/${task.id}/verify`)}><ShieldCheck size={15}/> Verify Candidate</button>}{canReviewAcceptance(task) && <button className="button primary" disabled={readOnly || busy || !project} onClick={prepare}><Check size={15}/> Review Acceptance</button>}{canMessage && <button className="button primary" disabled={readOnly} onClick={() => setComposer(true)}>{['running','waiting'].includes(task.status) ? 'Send Direction' : 'Start Follow-Up'}</button>}</div>
 {composer && <form className="composer inspector-composer" onSubmit={send}><label htmlFor="message">Direction for the task</label><textarea id="message" value={message} onChange={e => {messageRevision.current++; setMessage(e.target.value);}} placeholder="Add context or give direction…" rows={3}/><div className="composer-footer"><button type="button" className="button ghost" onClick={() => setComposer(false)}>Close</button><button className="send" aria-label="Send Message" disabled={readOnly || busy || !message.trim() || !canMessage}><ArrowUp size={17}/></button></div></form>}
 <details className="inspector-details"><summary>Details</summary><p>{task.goal}</p><dl className="review-scope"><div><dt>Task ID</dt><dd>{task.id}</dd></div><div><dt>Project ID</dt><dd>{task.projectId}</dd></div><div><dt>Repository</dt><dd>{project?.path || 'Unavailable'}</dd></div><div><dt>Worktree</dt><dd>{task.worktreePath || 'Not created'}</dd></div><div><dt>Branch</dt><dd>{task.branch || 'Not created'}</dd></div><div><dt>Base Revision</dt><dd>{task.baseRevision}</dd></div><div><dt>Candidate Revision</dt><dd>{task.candidateRevision || 'Not captured'}</dd></div><div><dt>Thread ID</dt><dd>{task.threadId || 'Not available'}</dd></div><div><dt>Turn ID</dt><dd>{task.turnId || 'Not available'}</dd></div>{task.tokens !== undefined && <div><dt>Tokens</dt><dd>{task.tokens}</dd></div>}<div><dt>Model</dt><dd>{task.model || 'Unavailable'}</dd></div><div><dt>Effort</dt><dd>{task.effort || 'Unavailable'}</dd></div><div><dt>Created</dt><dd>{date(task.createdAt)}</dd></div></dl><div className="section-actions">{['review','accepted','failed','canceled'].includes(task.status) && <button className="button ghost" disabled={readOnly || busy} onClick={() => act(`/tasks/${task.id}/archive`)}>{task.archived ? 'Unarchive' : 'Archive'}</button>}{task.archived && task.worktreePath && <button className="button ghost" disabled={readOnly || busy} onClick={() => setCleanupReview(true)}>Clean Workspace</button>}</div></details></div>}
 {tab === 'changes' && <><div className="detail-intro"><h2>Candidate Changes</h2><div className="revision"><span>Base <code>{short(task.baseRevision)}</code></span><span>Candidate <code>{short(task.candidateRevision)}</code></span></div></div>{changes.error ? <button className="button secondary" onClick={() => changes.refetch()}>Retry Loading Changes</button> : !fixture && changes.isPending ? <p>Refreshing changes…</p> : (fixture?.diff ?? changes.data?.diff) ? <pre className="diff">{(fixture?.diff ?? changes.data?.diff ?? '').split('\n').map((line, i) => <span className={line.startsWith('+') && !line.startsWith('+++') ? 'added' : line.startsWith('-') && !line.startsWith('---') ? 'removed' : line.startsWith('@@') ? 'hunk' : ''} key={i}>{line || ' '}{'\n'}</span>)}</pre> : <Empty title="No Captured Changes Yet">Changes appear here after a candidate is captured.</Empty>}</>}
 {tab === 'evidence' && <>{!historicalSelection && <><h3 className="section-title">Current Candidate</h3><p>These controls and eligibility apply to the current candidate.</p>{assurance.reviewDecision && <div className="notice"><strong>Review Decision: {assurance.reviewDecision.status === 'pending' ? 'Pending' : assurance.reviewDecision.status === 'defer' ? 'Deferred' : 'Rejected'}</strong>{assurance.reviewDecision.receipt && <p>{assurance.reviewDecision.receipt.reason}</p>}<div className="section-actions">{(assurance.reviewDecision.status === 'pending' ? ['reject','defer'] as const : assurance.reviewDecision.status === 'defer' ? ['resume'] as const : []).map(action => <button key={action} className="button secondary" disabled={readOnly || busy || freshness !== 'current' || task.status !== 'review' || assurance.accepted || !!data?.reviewDecisionAttempts?.some(item => item.runId === assurance.runId && item.outcome === 'unknown')} onClick={event => {reviewOpener.current=event.currentTarget;setReviewReason('');setReviewAction(action);}}>{action === 'reject' ? 'Reject' : action === 'defer' ? 'Defer' : 'Resume Review'}</button>)}</div></div>}{data?.reviewDecisionAttempts?.filter(item => item.outcome === 'confirmed').map(item => <div className="notice" key={item.requestId}>Recorded {item.action === 'defer' ? 'Defer' : item.action === 'reject' ? 'Reject' : 'Resume Review'} · Run <code>{item.runId}</code>{item.reason && <p>{item.reason}</p>}</div>)}{data?.reviewDecisionAttempts?.filter(item => item.outcome === 'unknown').map(item => <div className="notice" key={item.requestId}>Decision outcome unknown for run <code>{item.runId}</code>. <button className="button secondary" disabled={readOnly || busy} onClick={() => act(`/tasks/${task.id}/review-decision/${item.requestId}/reconcile`)}>Check Decision Receipt</button></div>)}<div className="assurance-summary"><div><span className="field-label">Verdict</span>{verdict}</div><div><span className="field-label">Freshness</span><strong>{freshness}</strong></div><div><span className="field-label">Source Qualification</span><strong>{assurance.qualification || 'Not reported'}</strong></div><div><span className="field-label">Eligible</span><strong>{freshness === 'unknown' ? 'Unknown' : assurance.eligible && freshness === 'current' ? 'Yes' : 'No'}</strong></div><div><span className="field-label">Accepted</span><strong>{assurance.accepted ? (freshness === 'current' ? 'Yes' : 'Historically') : 'No'}</strong></div><div><span className="field-label">Revision</span><code>{short(assurance.revision)}</code></div></div>{assurance.detail && <p className="notice">{assurance.detail}</p>}{assurance.method && <p className="notice"><strong>Method:</strong> {assurance.method}</p>}{assurance.omissions?.map(o => <p className="notice" key={o}>{o}</p>)}<div className="section-actions"><button className="button secondary" disabled={readOnly || busy || !canVerify} onClick={() => runner === 'host' ? setHostReview(task.candidateRevision) : act(`/tasks/${task.id}/verify`)}><ShieldCheck size={15}/> Verify Candidate</button><button className="button primary" disabled={readOnly || busy || !project || !canReviewAcceptance(task)} onClick={prepare}><Check size={15}/> Review Acceptance</button><button className="button secondary" onClick={exportRun} disabled={readOnly || busy || !assurance.runId}><Download size={15}/> Export</button></div><h3 className="section-title">Claims and Conditions</h3>{assurance.claims.length ? assurance.claims.map((c, claimIndex) => <div className="claim" key={c.id}><div className="claim-title"><strong><span className="contract-number">Claim {claimIndex + 1}</span>{' '}{c.statement}</strong>{c.status && <Status value={c.status}/>}</div>{c.assumptions.map((a, conditionIndex) => <p key={conditionIndex}><span className="contract-number">Condition {claimIndex + 1}.{conditionIndex + 1}</span> {a}</p>)}{c.formal && <pre>{c.formal}</pre>}{c.checks?.map(ch => <p key={ch.id}><strong>{ch.kind} · {ch.status}</strong> {ch.detail}</p>)}</div>) : <p className="muted-block">No claims available for this run.</p>}<div className="compare"><label htmlFor="compare">Compare with a run</label><div><input id="compare" value={compare} onChange={e => setCompare(e.target.value)} placeholder="Run ID"/><button className="button secondary" disabled={!!fixture || !compare || !assurance.runId} onClick={compareRun}><GitCompare size={15}/> Compare</button></div>{comparison && comparison.after === assurance.runId && <><p>Run <code>{comparison.before}</code> → <code>{comparison.after}</code></p><p>Before · {comparison.result.before.status} → After · {comparison.result.after.status}</p>{comparison.result.claims.map(claim=><div key={claim.id}><strong>{claim.id}</strong>{claim.checks.map(check=><p key={check.id}>{check.kind} · {check.id} · {check.before} → {check.after}</p>)}</div>)}</>}</div></>}{!fixture && data?.scopedEvidence && <EvidenceInspector selected={selectedRun} onSelect={selectRun} task={task} history={data?.runHistory ?? []} changes={panel && project ? `/projects/${encodeURIComponent(project.id)}?view=changes&task=${encodeURIComponent(task.id)}` : `/tasks/${encodeURIComponent(task.id)}?tab=changes`}/>}
 {historicalSelection && !data?.scopedEvidence && (!query.isPending || !!fixture) && <><p className="notice">Detailed historical evidence is unavailable with this Mentat connection.</p><button className="button secondary" onClick={() => selectRun(task.assurance.runId ?? '')}>Return to Current Candidate</button></>}</>}
 {tab === 'log' && <><div className="detail-intro"><h2>Log</h2>{pinnedLog ? <button className="button secondary" disabled={loadingOlder} onClick={resumeLog}>Resume Live Log</button> : log.isLoading ? <p>Loading log…</p> : log.error && <button className="button secondary" onClick={() => log.refetch()}>Retry Loading Log</button>}</div><div className="activity-row"><span className="timeline-dot"/><div><strong>Task {task.status}</strong><p>Updated {date(task.updatedAt)}</p>{task.error && <p>{task.error}</p>}</div></div>{data?.requests.map(r => <div className="activity-row" key={r.id}><span className="timeline-dot"/><div><strong>{r.title}</strong><p>{r.kind} · {r.status}</p></div></div>)}{nextBefore && <button className="button secondary" disabled={loadingOlder} onClick={loadOlder}>Load Older Messages</button>}<ErrorNotice error={olderError}/>{messages.length === 0 && (fixture || log.data) ? <Empty title="Ready for the Work">The conversation will appear here when the task starts.</Empty> : messages.map(m => <article className={'message message-' + m.role} key={m.id}><div className="message-meta"><span className="avatar">{m.role === 'assistant' ? '✳' : m.role === 'user' ? 'Y' : '•'}</span><strong>{m.role === 'assistant' ? 'Agent' : m.role === 'user' ? 'You' : m.toolName || m.role}</strong><time>{date(m.createdAt)}</time></div><div className="message-body">{m.text}</div></article>)}</>}
 </div>
 {cleanupReview && <Dialog title="Remove the Settled Workspace?" close={() => setCleanupReview(false)}><p className="dialog-copy">Remove this task’s clean worktree. Candidate commits and evidence stay preserved. Changed, ignored or untracked files block removal. Further coding will require a new task.</p><code>{task.worktreePath}</code><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setCleanupReview(false)}>Cancel</button><button className="button primary" disabled={readOnly || busy} onClick={async () => { const result=await act(`/tasks/${task.id}/cleanup`); if(result!==undefined) setCleanupReview(false); }}>Remove Clean Workspace</button></div></Dialog>}
 {recoveryReview && <Dialog title="Recover Interrupted Work" close={() => setRecoveryReview(false)}><p className="dialog-copy">Cockpit cannot prove that a process stopped after a service interruption. Inspect the preserved worktree and native runtime before continuing. No previous action or approval will be replayed.</p><p><code>{task.worktreePath || 'No task worktree was created.'}</code></p><label className="check-label"><input type="checkbox" checked={confirmedStopped} onChange={e => setConfirmedStopped(e.target.checked)}/> I inspected the previous operation and confirm it is no longer running.</label><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setRecoveryReview(false)}>Cancel</button><button className="button primary" disabled={readOnly || busy || !confirmedStopped} onClick={async () => { const result = await act(`/tasks/${task.id}/recover`, {confirmedStopped:true}); if(result !== undefined) setRecoveryReview(false); }}>Confirm Inspected Recovery</button></div></Dialog>}
 {hostReview && <Dialog title="Run Checks on This Host?" close={() => setHostReview(undefined)}><p className="dialog-copy">Verification can execute candidate code with your local account’s permissions. This consent applies to candidate <code>{hostReview}</code> only.</p><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setHostReview(undefined)}>Cancel</button><button className="button primary" disabled={readOnly || busy} onClick={async () => { if (current.current.task.candidateRevision !== hostReview || current.current.project?.contract.runner !== 'host' || !['review','accepted'].includes(current.current.task.status)) { setError(new Error('The candidate or runner changed. Review the current revision again.')); return; } const result = await act(`/tasks/${task.id}/verify`, {hostConsent:true, revision:hostReview}); if (result !== undefined) setHostReview(undefined); }}>Run Host Verification</button></div></Dialog>}
 {reviewAction && <Dialog title={reviewAction === 'reject' ? 'Reject Evaluation' : reviewAction === 'defer' ? 'Defer Evaluation' : 'Resume Review'} close={() => setReviewAction(undefined)}><p>Run <code>{assurance.runId}</code></p><p>Candidate <code>{task.candidateRevision}</code></p><p>Contract <code>{assurance.contractDigest}</code></p>{reviewAction !== 'resume' && <label>Reason<textarea maxLength={2000} value={reviewReason} onChange={event => setReviewReason(event.target.value)}/></label>}<ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setReviewAction(undefined)}>Cancel</button><button className="button primary" disabled={readOnly || busy || (reviewAction !== 'resume' && !reviewReason.trim())} onClick={prepareReviewAction}>Review Decision</button></div></Dialog>}
 {review && <DecisionDialog review={review} error={error} returnFocus={reviewOpener.current} close={() => setReview(undefined)} confirm={async () => { if (!liveScopeMatches(review)) { setError(new Error('The task or verification scope changed. Review the current candidate again.')); return; } const result = await act(review.kind === 'reviewDecision' ? `/tasks/${task.id}/review-decision` : `/tasks/${task.id}/accept`, {token: review.token}); if (result !== undefined) setReview(undefined); else if (review.kind === 'reviewDecision') { setReview(undefined); void query.refetch(); } }}/>}</div>;
}
function Request({item, busy, answers, onAnswer, decide}: {
 item: ApprovalRequest; busy: boolean; answers: Record<string,string>;
 onAnswer: (questionId:string, answer:string) => void;
 decide: (decision:'approved'|'declined', answers?:Record<string,string>) => void;
}) {
 const questions = item.questions?.length ? item.questions : [{id:item.id,question:'Answer',options:item.options}];
 const complete = questions.every(q => answers[q.id]?.trim());
 return <div className="request"><div className="request-heading"><Status value={item.kind}/></div><h3>{item.title}</h3><p>{item.detail}</p>
 {item.kind === 'question' && questions.map(q => <label key={q.id}>{q.question}{q.options?.length ? <select value={answers[q.id] || ''} onChange={e => onAnswer(q.id, e.target.value)}><option value="">Choose an answer</option>{q.options.map(o => <option key={o.id} value={o.id}>{o.label}</option>)}</select> : <input value={answers[q.id] || ''} onChange={e => onAnswer(q.id, e.target.value)}/>}</label>)}
 {item.canApprove === false && <p className="notice">This request would widen the task sandbox. Cockpit v0.1 can decline it, but does not grant unrestricted access.</p>}
 <div className="section-actions"><button className="button secondary" disabled={busy} onClick={() => decide('declined')}>Decline</button><button className="button primary" disabled={busy || item.canApprove === false || (item.kind === 'question' && !complete)} onClick={() => decide('approved',item.kind === 'question' ? answers : undefined)}>{item.kind === 'question' ? 'Send Answer' : 'Approve'}</button></div></div>;
}

function readExecutionSummary(content: string) {
  try {
    const summary = JSON.parse(content);
    if (typeof summary?.lean_runs_on_host !== 'boolean' || !Array.isArray(summary.claims_and_checks)) return;
    const claims: ContractClaim[] = (summary.claims_and_checks as unknown[]).flatMap(value => {
      if (!value || typeof value !== 'object') return [];
      const claim = value as Record<string, unknown>;
      if (typeof claim.id !== 'string' || typeof claim.statement !== 'string' || !Array.isArray(claim.assumptions) || !claim.assumptions.every(assumption => typeof assumption === 'string')) return [];
      const plannedChecks = new Set<ContractCheckKind>();
      if (Array.isArray(claim.behavior) && claim.behavior.some(check => typeof check?.id === 'string')) plannedChecks.add('behavior');
      if (Array.isArray(claim.formal)) for (const check of claim.formal) {
        if (check?.engine === 'z3' || check?.engine === 'lean' || check?.engine === 'lean-comparator') plannedChecks.add(check.engine);
      }
      return [{ id: claim.id, statement: claim.statement, title: typeof claim.title === 'string' ? claim.title : undefined,
        assumptions: Array.isArray(claim.assumptions) ? claim.assumptions.filter((assumption): assumption is string => typeof assumption === 'string') : [],
        plannedChecks: [...plannedChecks], plannedSignals: [...(Array.isArray(claim.behavior) ? claim.behavior.flatMap(check => typeof check?.id === 'string' ? [{ id: check.id, kind: 'behavior' as const }] : []) : []), ...(Array.isArray(claim.formal) ? claim.formal.flatMap(check => typeof check?.id === 'string' && (check.engine === 'z3' || check.engine === 'lean' || check.engine === 'lean-comparator') ? [{ id: check.id, kind: check.engine as ContractCheckKind }] : []) : [])] }];
    });
    if (claims.length !== summary.claims_and_checks.length) return;
    return { claims, leanRunsOnHost: summary.lean_runs_on_host as boolean };
  } catch {
    return undefined;
  }
}

export function DecisionDialog({ review, error, close, confirm, returnFocus, unavailable }: {
  returnFocus?: HTMLElement | null; unavailable?: string; review: DecisionReview; error?: unknown; close: () => void; confirm: () => void | Promise<void>;
}) {
  const [pending, setPending] = useState(false);
  const approval = review.kind === 'approval';
  const artifacts = review.artifacts ?? [];
  const incomplete = artifacts.some(file => file.truncated) || (approval && artifacts.length === 0);
  // Mentat appends the derived summary after the committed files.
  const lastArtifact = artifacts.at(-1);
  const execution = approval && lastArtifact?.path === 'Execution summary (derived)' && !lastArtifact.truncated
    ? readExecutionSummary(lastArtifact.content) : undefined;
  if (execution && review.presentation) execution.claims = execution.claims.map(claim => {
    const input = review.presentation?.find(item => item.id === claim.id && item.statement === claim.statement && item.assumptions.length === claim.assumptions.length && item.assumptions.every((value, i) => value === claim.assumptions[i]));
    return input ? { ...claim, ...(input.expectedOutcome ? { expectedOutcome: input.expectedOutcome } : {}) } : claim;
  });
  const inputs = execution ? artifacts.slice(0, -1) : artifacts;
  const hostRunner = review.scope.runner === 'host';
  const repository = review.scope.repo.split('/').filter(Boolean).at(-1) ?? review.scope.repo;
  const scope = <dl className="review-scope">
    <div><dt>Repository</dt><dd>{review.scope.repo}</dd></div>
    <div><dt>Base Revision</dt><dd>{review.scope.base}</dd></div>
    {review.runId && <div><dt>Run ID</dt><dd>{review.runId}</dd></div>}
    {review.scope.revision && <div><dt>Revision</dt><dd>{review.scope.revision}</dd></div>}
    <div><dt>Contract Digest</dt><dd>{review.scope.digest}</dd></div>
    <div><dt>Runner</dt><dd>{review.scope.runner}</dd></div>
    <div><dt>Review Expires</dt><dd>{date(review.expiresAt)}</dd></div>
  </dl>;
  const inputFiles = inputs.map(file => <details key={file.path}>
    <summary><code>{file.path}</code></summary>
    <pre>{file.content}</pre>
    {file.truncated && <p>This input is truncated.</p>}
  </details>);
  const filesInScope = review.files?.length ? <>
    <h3>Files in Scope</h3>
    <ul>{review.files.map(file => <li key={file}><code>{file}</code></li>)}</ul>
  </> : null;
  const actions = <div className="dialog-actions">
    <button className="button secondary" onClick={close}>Cancel</button>
    <button className="button primary" disabled={pending || incomplete || !!unavailable} onClick={async () => {
      if (pending || unavailable || incomplete) return;
      setPending(true);
      try { await confirm(); } finally { setPending(false); }
    }}>
      {pending ? 'Submitting…' : approval ? 'Approve Contract' : review.kind === 'reviewDecision' ? review.action === 'reject' ? 'Reject' : review.action === 'defer' ? 'Defer' : 'Resume Review' : 'Accept Candidate'}
    </button>
  </div>;
  return <Dialog title={approval ? 'Review Contract' : review.kind === 'reviewDecision' ? 'Review Decision' : 'Review Candidate Acceptance'} close={close}
    returnFocus={returnFocus} className="approval-dialog">
    {approval ? <>
      <div className="approval-body">
        <p className="approval-context">Approve these checks for <strong>{repository}</strong>.</p>
        {execution?.claims.length ? <section className="approval-claims">
          <h3>What Mentat Will Check</h3>
          <ContractClaims claims={execution.claims}/>
        </section> : null}
        <section className="approval-runner">
          <h3>Where Verification Runs</h3>
          {hostRunner
            ? <p className="approval-warning">Host. Verification may execute code on this machine with your local account’s permissions.</p>
            : <p>Docker for behavior checks.{execution?.leanRunsOnHost && <> <strong className="approval-warning">Lean proofs run on this machine.</strong></>}</p>}
        </section>
        {incomplete && <p role="alert" className="error">Complete verification inputs are required to approve this contract.</p>}
        {(inputs.length > 0 || execution) && <details className="approval-disclosure review-artifacts">
          <summary>Verification Inputs ({inputs.length} {inputs.length === 1 ? 'file' : 'files'})</summary>
          {inputFiles}
          {execution && <details><summary>Execution Summary</summary><pre>{lastArtifact?.content}</pre></details>}
        </details>}
        <details className="approval-disclosure">
          <summary>Exact Scope</summary>
          <p className="dialog-copy">{review.detail}</p>
          {scope}
          {filesInScope}
        </details>
      </div>
      <div className="approval-footer">
        <ErrorNotice error={unavailable || error} tabIndex={0}/>
        <div className="approval-footer-row">
          <p>Expires <time dateTime={review.expiresAt}>{date(review.expiresAt)}</time></p>
          {actions}
        </div>
      </div>
    </> : <>
      <div className="approval-body">
       <p className="dialog-copy">{review.detail}</p>
       {scope}
       {review.reason && <p>Reason: {review.reason}</p>}
       {inputs.length > 0 && <section className="review-artifacts"><h3>Exact Committed Verification Inputs</h3>{inputFiles}</section>}
       {filesInScope}
      </div>
      <div className="approval-footer">
       <ErrorNotice error={unavailable || error}/>
       <div className="approval-footer-row">
        <p>Expires <time dateTime={review.expiresAt}>{date(review.expiresAt)}</time></p>
        {actions}
       </div>
      </div>
    </>}
  </Dialog>;
}
