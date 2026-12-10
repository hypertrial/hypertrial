import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowUp, Check, Square, ShieldCheck } from 'lucide-react';
import { Link, useSearchParams } from 'react-router-dom';
import { canReviewAcceptance, evidenceFreshness } from '@hypertrial/contracts';
import type { ApprovalRequest, ContractCheckKind, ContractClaim, DecisionAttempt, DecisionChoice, DecisionEvaluation, DecisionScope, PreparedDecision, Project, RuleDecisionSubject, ScopeApprovalSubject, Task, TaskDetail, TaskEvidence, TaskLogPage } from '@hypertrial/contracts';
import { getTask, getTaskChanges, getTaskLog, post } from './api';
import ContractClaims, { ClaimIdentifiers } from './ContractClaims';
import { EvidenceExport } from './Cohort';
import EvidenceInspector from './EvidenceInspector';
import { RunEvidence } from './ProjectEvidence';
import { ProofCampaignPicker } from './ProofsView';
import { taskPhase, canVerifyCandidate } from './taskPresentation';
import { date, Dialog, Empty, ErrorNotice, short, Status } from './ui';

// Work the agent is doing, named the same way for every working status.
const working: Partial<Record<Task['status'], string>> = {
 queued: 'This task is queued.', starting: 'The agent is starting.', running: 'The agent is working on this change.',
 capturing: 'Duke is capturing the change.', verifying: 'Checks are running on this change.',
};
const claimResults: Record<string, string> = { pass: 'Pass', fail: 'Violation', violation: 'Violation', incomplete: 'Could not finish' };
// A claim without its own status takes the worst result of its checks.
const plainResult = (status?: string, checks: {status: string}[] = []) => {
 const worst = status ?? ['violation', 'fail', 'incomplete', 'pass'].find(value => checks.some(check => check.status === value));
 return worst === undefined ? 'Not reported' : Object.hasOwn(claimResults, worst) ? claimResults[worst] : worst;
};

// One task page: the status sentence and its action, then the agent request, the change, its checks, talking to the agent, and details.
// Machine detail loads only when its disclosure opens.
export default function TaskView({ task, project, readOnly = false, observationCurrent = true, fixture, evidence }: { task: Task; project?: Project; readOnly?: boolean; observationCurrent?: boolean; fixture?: TaskDetail; evidence?: TaskEvidence }) {
 const reviewOpener = useRef<HTMLElement|null>(null);
 const current = useRef({task, project, readOnly}); current.current = {task, project, readOnly};
 const [params, setParams] = useSearchParams();
 const selectedRun = params.get('run') ?? task.assurance.runId ?? '';
 const historicalSelection = !!selectedRun && selectedRun !== task.assurance.runId;
 const selectRun = (run:string) => { const updated = new URLSearchParams(params); updated.set('run', run); setParams(updated, {replace:true}); };
 const client = useQueryClient();
 const messageRevision = useRef(0); const sendingMessage = useRef(false);
 const [message, setMessage] = useState(''); const [composer, setComposer] = useState(false); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const [review, setReview] = useState<PreparedDecision>(); const [recoveryReview,setRecoveryReview]=useState(false); const [confirmedStopped,setConfirmedStopped]=useState(false); const [cleanupReview,setCleanupReview]=useState(false); const [interruptedOperation,setInterruptedOperation]=useState<string>();
 const [reviewAction, setReviewAction] = useState<'reject' | 'defer' | 'resume'>(); const [reviewReason, setReviewReason] = useState('');
 const [interruptUnknown,setInterruptUnknown]=useState<string>();
 const [requestAnswers,setRequestAnswers]=useState<Record<string,Record<string,string>>>({});
 const [proofCampaigns,setProofCampaigns]=useState<string[]>([]);
 const [changesOpen,setChangesOpen]=useState(false); const [checksOpen,setChecksOpen]=useState(() => window.location.hash.startsWith('#claim-') /* a claim link must show its claim */); const [logOpen,setLogOpen]=useState(false); const [historyOpen,setHistoryOpen]=useState(false);
 useEffect(() => setProofCampaigns([]), [task.candidateRevision]);
 const query = useQuery({ queryKey: ['task', task.id, 'summary'], queryFn: () => getTask(task.id), retry: false, enabled: !fixture });
 const changes = useQuery({queryKey:['task-changes',task.id,task.candidateRevision], queryFn:()=>getTaskChanges(task.id,task.candidateRevision), retry:false, enabled:!fixture && changesOpen, staleTime:task.candidateRevision ? Infinity : 0});
 const [pinnedLog,setPinnedLog] = useState<TaskLogPage>(); const [olderPages,setOlderPages] = useState<TaskLogPage[]>([]); const [loadingOlder,setLoadingOlder] = useState(false); const [olderError,setOlderError] = useState<unknown>();
 const log = useQuery({queryKey:['task-log',task.id], queryFn:()=>getTaskLog(task.id), retry:false, enabled:!fixture && logOpen && !pinnedLog});
 const resumeLog = () => { setPinnedLog(undefined); setOlderPages([]); setOlderError(undefined); };
 const loadOlder = async () => { const before = olderPages.length ? olderPages[olderPages.length - 1].nextBefore : (pinnedLog ?? log.data)?.nextBefore; if (!before || loadingOlder) return; if (!pinnedLog && log.data) setPinnedLog(log.data); setLoadingOlder(true); setOlderError(undefined); try { const page = await getTaskLog(task.id,before); setOlderPages(pages=>[...pages,page]); } catch (error) { setOlderError(error); } finally { setLoadingOlder(false); } };
 const messages = fixture?.messages ?? [...olderPages.slice().reverse().flatMap(page=>page.messages),...((pinnedLog ?? log.data)?.messages ?? [])];
 const nextBefore = olderPages.length ? olderPages[olderPages.length - 1].nextBefore : (pinnedLog ?? log.data)?.nextBefore;
 const act = async (path: string, body?: unknown) => { if (current.current.readOnly) return; setBusy(true); setError(undefined); try { return await post(path, body); } catch (e) { setError(e); } finally { setBusy(false); void client.invalidateQueries({predicate: query => !(query.queryKey[0] === 'task-changes' && query.queryKey[2])}); } };
 const send = async (e: React.FormEvent) => { e.preventDefault(); if (busy || sendingMessage.current || !message.trim() || !canMessage) return; sendingMessage.current = true; const text = message; const revision = messageRevision.current; setMessage(''); try { const result = await act(`/tasks/${task.id}/message`, { text }); if (messageRevision.current === revision) { if (result === undefined) setMessage(text); else setComposer(false); } } finally { sendingMessage.current = false; } };
 const prepareAcceptance = async () => { const result = await act('/decisions/prepare', {kind: 'acceptance', taskId: task.id}) as PreparedDecision | undefined; if (result) setReview(result); };
 const prepare = async (event:React.MouseEvent<HTMLButtonElement>) => { reviewOpener.current=event.currentTarget; await prepareAcceptance(); };
 const prepareReviewAction = async () => {
  if (!reviewAction) return;
  const result = await act('/decisions/prepare', {kind: 'review', taskId: task.id, action: reviewAction, reason: reviewReason}) as PreparedDecision | undefined;
  if (result) { setReviewAction(undefined); setReview(result); }
 };
 const openReview = (action: 'reject' | 'defer' | 'resume', event: React.MouseEvent<HTMLButtonElement>) => { reviewOpener.current=event.currentTarget; setReviewReason(''); setReviewAction(action); };
 const data = fixture ?? query.data;
 const assurance = task.assurance;
 const recordedFreshness = evidenceFreshness(task);
 const freshness = !observationCurrent && recordedFreshness === 'current' ? 'unknown' : recordedFreshness;
 const verdict = assurance.status === 'pass' && freshness !== 'current' ? <span>Pass</span> : <Status value={assurance.status}/>;
 const requestsCurrent = !!data && data.task.turnId === task.turnId && data.task.status === task.status;
 const pending = data?.requests.filter(r => r.status === 'pending') || [];
 const unknownDecisions = data?.decisionAttempts?.filter(item => item.outcome === 'unknown') ?? [];
 const canInterrupt = ['queued','running','starting','waiting','verifying'].includes(task.status);
 const interruptKey = data?.controlTarget?.identity ?? (task.status === 'verifying' ? 'verification' : task.turnId ?? task.updatedAt);
 const target = data?.controlTarget;
 const currentInterrupt = target ? data?.controlReceipts?.find(receipt =>
  receipt.target.identity === target.identity) : undefined;
 const readyToInterrupt = !!target && target.status === task.status && target.turnId === task.turnId && target.threadId === task.threadId;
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
 const verifyCandidate = () => act(`/tasks/${task.id}/verify`, proofCampaigns.length ? {proofCampaigns} : undefined);
 const needsApproval = project?.baseRevision === task.baseRevision && project.contract.status === 'needs-approval';
 const canMessage = task.model !== 'Mentat' && !task.workspaceRemoved && ['running','waiting','review','accepted','failed'].includes(task.status);
 // Any settled request (confirmed, refused or unknown) leaves the dialog. Unknown ones are then shown as receipts to check.
 useEffect(() => { if (review && data?.decisionAttempts?.some(item => item.requestId === review.requestId)) setReview(undefined); }, [review, data]);
 const liveScopeMatches = (r: PreparedDecision) => {
  const {task: live, project: p, readOnly: disconnected} = current.current;
  const evaluation = r.subject as DecisionEvaluation;
  const digest = live.assurance.contractDigest ?? (p?.baseRevision === live.baseRevision ? p?.contract.digest : undefined);
  return !disconnected && !!p && (r.kind === 'review' ? live.status === 'review' && live.assurance.freshness === 'current' && live.assurance.runId === evaluation.runId && !live.assurance.accepted : canReviewAcceptance(live) && live.assurance.runId === evaluation.runId) && evaluation.scope.repo === p.path && evaluation.scope.base === live.baseRevision && evaluation.revision === live.candidateRevision && evaluation.scope.contract_digest === digest;
 };
 const reviewDisabled = readOnly || busy || freshness !== 'current' || task.status !== 'review' || assurance.accepted || unknownDecisions.length > 0;
 const verifyControl = canVerify && <button className="button secondary" disabled={readOnly || busy} onClick={verifyCandidate}><ShieldCheck size={15}/> Verify Candidate</button>;
 const freshnessText = !assurance.runId ? 'Checks have not run on this change.' : freshness === 'current' ? 'These checks ran on this change.'
  : freshness === 'historical' ? 'These checks ran on an earlier change and are out of date.' : 'Duke cannot confirm that these checks match this change.';
 // Same conditions and order as the needs items in server needs.ts, so this sentence never contradicts them for this task.
 const checksFailed = recordedFreshness !== 'historical' && (assurance.status === 'fail' || assurance.status === 'incomplete'
  || assurance.claims.some(claim => claim.checks?.some(check => check.status === 'violation' || check.status === 'incomplete')));
 const workingText = working[task.status];
 const headline: {text: string; action?: ReactNode} = pending.length > 0 || task.status === 'waiting' ? {text: 'The agent is waiting for your answer.'}
  : unknownDecisions.length > 0 ? {text: 'A decision needs checking. Duke sent it, but Mentat has not confirmed whether it was recorded.'}
  : task.status === 'interrupted' ? {text: 'The task was interrupted before it finished.', action: <button className="button primary" disabled={readOnly} onClick={() => {setConfirmedStopped(false);setRecoveryReview(true);}}>Recover Task</button>}
  : task.status === 'failed' ? {text: 'The task failed before it finished.', action: canMessage && <button className="button primary" disabled={readOnly} onClick={() => setComposer(true)}>Start Follow-Up</button>}
  : task.status === 'canceled' ? {text: 'The task was canceled.'}
  : checksFailed ? {text: 'Checks failed on this change.', action: <button className="button primary" onClick={() => document.getElementById('task-checks')?.scrollIntoView({block: 'start'})}>Show Checks</button>}
  : canReviewAcceptance(task) ? {text: 'This change is ready for your decision.', action: <button className="button primary" disabled={readOnly || busy || !project} onClick={prepare}><Check size={15}/> Review Acceptance</button>}
  : workingText ? {text: workingText}
  : !task.candidateRevision ? {text: 'No change has been captured yet.'}
  : task.status === 'accepted' && assurance.accepted && freshness === 'current' ? {text: 'You accepted this change.'}
  : freshness !== 'current' ? {text: freshnessText, action: verifyControl}
  : assurance.review?.status === 'defer' ? {text: 'This review is deferred.', action: <button className="button primary" disabled={readOnly || busy || task.status !== 'review' || assurance.accepted} onClick={event => openReview('resume', event)}>Resume Review</button>}
  : assurance.review?.status === 'reject' ? {text: 'This change was rejected in review.'}
  : assurance.status === 'pending' || assurance.status === 'running' ? {text: 'Checks are running on this change.'}
  : {text: 'This change is not ready for acceptance yet.'};
 const pendingRequests = (requestsCurrent && pending.length > 0) && <section className="project-section" aria-labelledby="task-request-title">
  <h2 id="task-request-title">Agent Request</h2>
  {task.status === 'waiting' && <p className="page-description">Waiting since <time dateTime={task.updatedAt}>{date(task.updatedAt)}</time>.</p>}
  {pending.map(r => <Request key={r.id} item={r} busy={busy || readOnly}
   facts={<><div><dt>Thread ID</dt><dd>{task.threadId || 'Not available'}</dd></div><div><dt>Turn ID</dt><dd>{task.turnId || 'Not available'}</dd></div></>}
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
   }}/>)}
 </section>;
 // The plain results of each rule on this change. The decision dialog shows the same list.
 const claimList = assurance.claims.length ? <ul className="console-list">{assurance.claims.map(claim => <li key={claim.id}>
  <strong>{claim.statement}</strong> <small>{plainResult(claim.status, claim.checks)}</small>
  {claim.checks?.map(check => <p key={check.id}>{check.detail}</p>)}
 </li>)}</ul> : <p className="muted-block">No claims available for this run.</p>;
 const checkResults = <>
  <p>{freshnessText}</p>
  {claimList}
  {assurance.detail && <p className="notice">{assurance.detail}</p>}
  {assurance.omissions?.map(o => <p className="notice" key={o}>{o}</p>)}
 </>;
 const reviewSummary = <>
  <h3>What You Asked For</h3>
  <p>{task.goal}</p>
  <h3>Checks</h3>
  {checkResults}
 </>;
 const reviewDecisionNotice = assurance.review && <div className="notice"><strong>Review Decision: {assurance.review.status === 'pending' ? 'Pending' : assurance.review.status === 'defer' ? 'Deferred' : 'Rejected'}</strong>{assurance.review.entry && <p>{assurance.review.entry.reason}</p>}</div>;
 return <div className="task-page">
 <ErrorNotice error={error || query.error}/>
 <p className="project-status" role="status">{headline.text}{headline.action}</p>
 {unknownDecisions.map(item => <div className="notice" key={item.requestId}>Decision outcome unknown. Check Decision Receipt asks Mentat whether it was recorded; it does not decide again. <button className="button secondary" disabled={readOnly || busy} onClick={() => act('/decisions/reconcile', {requestId: item.requestId})}>Check Decision Receipt</button></div>)}
 {query.isLoading ? <p>Loading requests…</p> : query.error ? <button className="button secondary" onClick={() => query.refetch()}>Retry Loading Task Details</button> : task.status === 'waiting' && !requestsCurrent ? <p>Refreshing requests…</p> : pendingRequests}
 {task.error && <p className="notice">{task.error}</p>}
 <section className="project-section" aria-labelledby="task-goal-title">
  <h2 id="task-goal-title">What You Asked For</h2>
  <p>{task.goal}</p>
 </section>
 <section className="project-section" aria-labelledby="task-change-title">
  <h2 id="task-change-title">The Change</h2>
  <p>{task.candidateRevision ? 'Duke has captured the candidate change.' : 'No change has been captured yet.'}</p>
  <details className="console-disclosure" onToggle={event => setChangesOpen(event.currentTarget.open)}><summary>Show Changes</summary>
   {changesOpen && (changes.error ? <button className="button secondary" onClick={() => changes.refetch()}>Retry Loading Changes</button> : !fixture && changes.isPending ? <p>Refreshing changes…</p> : (fixture?.diff ?? changes.data?.diff) ? <pre className="diff">{(fixture?.diff ?? changes.data?.diff ?? '').split('\n').map((line, i) => <span className={line.startsWith('+') && !line.startsWith('+++') ? 'added' : line.startsWith('-') && !line.startsWith('---') ? 'removed' : line.startsWith('@@') ? 'hunk' : ''} key={i}>{line || ' '}{'\n'}</span>)}</pre> : <Empty title="No Captured Changes Yet">Changes appear here after a candidate is captured.</Empty>)}
  </details>
  <details className="console-disclosure"><summary>Details</summary>
   <dl className="review-scope"><div><dt>Base Revision</dt><dd>{task.baseRevision}</dd></div><div><dt>Candidate Revision</dt><dd>{task.candidateRevision || 'Not captured'}</dd></div></dl>
  </details>
 </section>
 <section className="project-section" id="task-checks" aria-labelledby="task-checks-title">
  <h2 id="task-checks-title">Checks</h2>
  {historicalSelection ? <p className="notice">You are inspecting a recorded run, not the current change. Open Details to choose a run or return to the current change.</p> : <>
   {checkResults}
   {reviewDecisionNotice}
   {data?.decisionAttempts?.filter(item => item.kind === 'review' && item.outcome === 'confirmed').map(item => <div className="notice" key={item.requestId}>Recorded {item.choice === 'defer' ? 'Decide Later' : item.choice === 'reject' ? 'Reject' : 'Resume Review'} · Run <code>{runOf(item)}</code>{item.reason && <p>{item.reason}</p>}</div>)}
   {canVerify && project && task.candidateRevision && !fixture && <ProofCampaignPicker project={project} revision={task.candidateRevision} selected={proofCampaigns} onChange={setProofCampaigns} disabled={readOnly || busy}/>}
   <div className="section-actions">
    {canReviewAcceptance(task) && <button className="button primary" disabled={readOnly || busy || !project || unknownDecisions.length > 0} onClick={prepare}><Check size={15}/> Accept</button>}
    {assurance.review?.status === 'pending' && <>
     <button className="button secondary" disabled={reviewDisabled} onClick={event => openReview('reject', event)}>Reject</button>
     <button className="button secondary" disabled={reviewDisabled} onClick={event => openReview('defer', event)}>Decide Later</button>
    </>}
    {assurance.review?.status === 'defer' && <button className="button secondary" disabled={reviewDisabled} onClick={event => openReview('resume', event)}>Resume Review</button>}
    {verifyControl}
    {needsApproval && !fixture && <Link className="button secondary" to={`/projects/${encodeURIComponent(project.id)}?view=rules`}>Review Project Rules</Link>}
   </div>
   </>}
  <details className="console-disclosure" open={checksOpen} onToggle={event => setChecksOpen(event.currentTarget.open)}><summary>Details</summary>
   {checksOpen && <>
   {!historicalSelection && <>
    <div className="assurance-summary"><div><span className="field-label">Verdict</span>{verdict}</div><div><span className="field-label">Freshness</span><strong>{freshness}</strong></div><div><span className="field-label">Source Qualification</span><strong>{assurance.qualification || 'Not reported'}</strong></div><div><span className="field-label">Eligible</span><strong>{freshness === 'unknown' ? 'Unknown' : assurance.eligible && freshness === 'current' ? 'Yes' : 'No'}</strong></div><div><span className="field-label">Accepted</span><strong>{assurance.accepted ? (freshness === 'current' ? 'Yes' : 'Historically') : 'No'}</strong></div><div><span className="field-label">Revision</span><code>{short(assurance.revision)}</code></div></div>
    {assurance.method && <p className="notice"><strong>Method:</strong> {assurance.method}</p>}
    <EvidenceExport taskId={task.id} disabled={readOnly || !assurance.runId}/>
    <RunEvidence key={task.id + ':' + assurance.runId} task={task} fixture={evidence} current={observationCurrent}/>
    <h3 className="section-title">Claims and Conditions</h3>{assurance.claims.length ? assurance.claims.map((c, claimIndex) => <div className="claim" key={c.id}><div className="claim-title"><strong><span className="contract-number">Claim {claimIndex + 1}</span>{' '}{c.statement}</strong>{c.status && <Status value={c.status}/>}</div>{c.assumptions.map((a, conditionIndex) => <p key={conditionIndex}><span className="contract-number">Condition {claimIndex + 1}.{conditionIndex + 1}</span> {a}</p>)}{c.formal && <pre>{c.formal}</pre>}{c.checks?.map(ch => <p key={ch.id}><strong>{ch.kind} · {ch.status}</strong> {ch.detail}</p>)}</div>) : <p className="muted-block">No claims available for this run.</p>}
   </>}
   {!fixture && <EvidenceInspector selected={selectedRun} onSelect={selectRun} task={task} history={data?.runHistory ?? []}/>}
   </>}
  </details>
 </section>
 {(canInterrupt || canMessage) && <section className="project-section" aria-labelledby="task-talk-title">
  <h2 id="task-talk-title">Talk to the Agent</h2>
  <div className="section-actions">{canInterrupt && <button className="button secondary" disabled={readOnly || busy || interruptSent || !readyToInterrupt || interruptUnknown === interruptKey} onClick={sendInterrupt}><Square size={13}/>{currentInterrupt ? currentInterrupt.outcome === 'confirmed' ? 'Interrupt Confirmed' : currentInterrupt.outcome === 'unknown' ? 'Interrupt Unconfirmed' : 'Interrupt Requested' : interruptUnknown === interruptKey ? 'Interrupt Unconfirmed' : interruptSent ? 'Interrupt Request Sent' : task.status === 'verifying' ? 'Cancel Verification' : task.status === 'queued' ? 'Cancel Queued Task' : 'Interrupt'}</button>}{canMessage && <button className="button secondary" disabled={readOnly} onClick={() => setComposer(true)}>{['running','waiting'].includes(task.status) ? 'Send Direction' : 'Start Follow-Up'}</button>}</div>
  {composer && <form className="composer inspector-composer" onSubmit={send}><label htmlFor="message">Direction for the task</label><textarea id="message" value={message} onChange={e => {messageRevision.current++; setMessage(e.target.value);}} placeholder="Add context or give direction…" rows={3}/><div className="composer-footer"><button type="button" className="button ghost" onClick={() => setComposer(false)}>Close</button><button className="send" aria-label="Send Message" disabled={readOnly || busy || !message.trim() || !canMessage}><ArrowUp size={17}/></button></div></form>}
 </section>}
 <details className="console-disclosure"><summary>Details</summary>
  <dl className="review-scope">
   <div><dt>Phase</dt><dd>{readOnly ? 'Unknown' : taskPhase(task)}</dd></div>
   <div><dt>Verification</dt><dd>{verdict}{['pass','fail','incomplete'].includes(assurance.status) && <small>{freshness}</small>}</dd></div>
   <div><dt>Decision</dt><dd>{assurance.accepted ? (freshness === 'current' ? 'Accepted' : 'Accepted historically') : freshness === 'unknown' ? 'Eligibility Unknown' : assurance.eligible && freshness === 'current' ? 'Eligible' : 'Not eligible'}</dd></div>
   <div><dt>Task ID</dt><dd>{task.id}</dd></div>
   <div><dt>Project ID</dt><dd>{task.projectId}</dd></div>
   <div><dt>Repository</dt><dd>{project?.path || 'Unavailable'}</dd></div>
   <div><dt>Worktree</dt><dd>{task.worktreePath || 'Not created'}</dd></div>
   <div><dt>Branch</dt><dd>{task.branch || 'Not created'}</dd></div>
   <div><dt>Thread ID</dt><dd>{task.threadId || 'Not available'}</dd></div>
   <div><dt>Turn ID</dt><dd>{task.turnId || 'Not available'}</dd></div>
   {task.tokens !== undefined && <div><dt>Tokens</dt><dd>{task.tokens}</dd></div>}
   {task.backend && <div><dt>Backend</dt><dd>{task.backend === 'claude' ? 'Claude' : 'Codex'}</dd></div>}
   <div><dt>Model</dt><dd>{task.model || 'Unavailable'}</dd></div>
   <div><dt>Effort</dt><dd>{task.effort || 'Unavailable'}</dd></div>
   <div><dt>Created</dt><dd>{date(task.createdAt)}</dd></div>
  </dl>
  <div className="section-actions">{['review','accepted','failed','canceled'].includes(task.status) && <button className="button ghost" disabled={readOnly || busy} onClick={() => act(`/tasks/${task.id}/archive`)}>{task.archived ? 'Unarchive' : 'Archive'}</button>}{task.archived && task.worktreePath && <button className="button ghost" disabled={readOnly || busy} onClick={() => setCleanupReview(true)}>Clean Workspace</button>}</div>
  <details className="console-disclosure" onToggle={event => setLogOpen(event.currentTarget.open)}><summary>Execution Log</summary>
   {logOpen && <>
    <div className="section-actions">{pinnedLog ? <button className="button secondary" disabled={loadingOlder} onClick={resumeLog}>Resume Live Log</button> : log.isLoading ? <p>Loading log…</p> : log.error && <button className="button secondary" onClick={() => log.refetch()}>Retry Loading Log</button>}</div>
    <div className="activity-row"><span className="timeline-dot"/><div><strong>Task {task.status}</strong><p>Updated {date(task.updatedAt)}</p>{task.error && <p>{task.error}</p>}</div></div>{data?.requests.map(r => <div className="activity-row" key={r.id}><span className="timeline-dot"/><div><strong>{r.title}</strong><p>{r.kind} · {r.status}</p></div></div>)}{nextBefore && <button className="button secondary" disabled={loadingOlder} onClick={loadOlder}>Load Older Messages</button>}<ErrorNotice error={olderError}/>{messages.length === 0 && (fixture || log.data) ? <Empty title="Ready for the Work">The conversation will appear here when the task starts.</Empty> : messages.map(m => <article className={'message message-' + m.role} key={m.id}><div className="message-meta"><span className="avatar">{m.role === 'assistant' ? '✳' : m.role === 'user' ? 'Y' : '•'}</span><strong>{m.role === 'assistant' ? 'Agent' : m.role === 'user' ? 'You' : m.toolName || m.role}</strong><time>{date(m.createdAt)}</time></div><div className="message-body">{m.text}</div></article>)}
   </>}
  </details>
  <details className="console-disclosure" onToggle={event => setHistoryOpen(event.currentTarget.open)}><summary>History</summary>{historyOpen && <ProjectHistory task={task} fixture={fixture}/>}</details>
 </details>
 {cleanupReview && <Dialog title="Remove the Settled Workspace?" close={() => setCleanupReview(false)}><p className="dialog-copy">Remove this task’s clean worktree. Candidate commits and evidence stay preserved. Changed, ignored or untracked files block removal. Further coding will require a new task.</p><code>{task.worktreePath}</code><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setCleanupReview(false)}>Cancel</button><button className="button primary" disabled={readOnly || busy} onClick={async () => { const result=await act(`/tasks/${task.id}/cleanup`); if(result!==undefined) setCleanupReview(false); }}>Remove Clean Workspace</button></div></Dialog>}
 {recoveryReview && <Dialog title="Recover Interrupted Work" close={() => setRecoveryReview(false)}><p className="dialog-copy">Duke cannot prove that a process stopped after a service interruption. Inspect the preserved worktree and native runtime before continuing. No previous action or approval will be replayed.</p><p><code>{task.worktreePath || 'No task worktree was created.'}</code></p><label className="check-label"><input type="checkbox" checked={confirmedStopped} onChange={e => setConfirmedStopped(e.target.checked)}/> I inspected the previous operation and confirm it is no longer running.</label><ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setRecoveryReview(false)}>Cancel</button><button className="button primary" disabled={readOnly || busy || !confirmedStopped} onClick={async () => { const result = await act(`/tasks/${task.id}/recover`, {confirmedStopped:true}); if(result !== undefined) setRecoveryReview(false); }}>Confirm Inspected Recovery</button></div></Dialog>}
 {reviewAction && <Dialog title={reviewAction === 'reject' ? 'Reject Evaluation' : reviewAction === 'defer' ? 'Decide Later' : 'Resume Review'} close={() => setReviewAction(undefined)}><details className="approval-disclosure"><summary>Details</summary><p>Run <code>{assurance.runId}</code></p><p>Candidate <code>{task.candidateRevision}</code></p><p>Rules <code>{assurance.contractDigest}</code></p></details>{reviewAction !== 'resume' && <label>Reason<textarea maxLength={2000} value={reviewReason} onChange={event => setReviewReason(event.target.value)}/></label>}<ErrorNotice error={error}/><div className="dialog-actions"><button className="button secondary" onClick={() => setReviewAction(undefined)}>Cancel</button><button className="button primary" disabled={readOnly || busy || (reviewAction !== 'resume' && !reviewReason.trim())} onClick={() => prepareReviewAction()}>Review Decision</button></div></Dialog>}
 {review && <DecisionDialog review={review} error={error} returnFocus={reviewOpener.current} close={() => setReview(undefined)} summary={reviewSummary} unavailable={liveScopeMatches(review) ? undefined : 'The task or verification scope changed. Review the current candidate again.'} confirm={async () => { const result = await act('/decisions/commit', {requestId: review.requestId, token: review.token}); if (result !== undefined) setReview(undefined); }}/>}
 </div>;
}

// Recorded history for one task: its events, runs, decisions, interrupts and system messages.
const assuranceLabel = { unconfigured: 'Unconfigured', pending: 'Pending', running: 'Running', pass: 'Pass', fail: 'Violation', incomplete: 'Incomplete' } as const;
function ProjectHistory({task, fixture}: {task: Task; fixture?: TaskDetail}) {
 const detail = useQuery({queryKey: ['task', task.id, 'history'], queryFn: () => getTask(task.id, 'history'), retry: false, enabled: !fixture});
 const data = fixture ?? detail.data;
 if (!fixture && detail.isPending) return <p role="status">Loading History…</p>;
 return <>
  <ErrorNotice error={detail.error}/>
  <ul className="console-list">
   <li><strong>{taskPhase(task)}</strong><p><time dateTime={task.updatedAt}>{date(task.updatedAt)}</time></p></li>
   {task.assurance.accepted && !data?.runHistory?.some(run => run.runId === task.assurance.runId) && <li><strong>Acceptance Recorded</strong><p><code>{task.assurance.revision ?? 'Revision unavailable'}</code></p>{task.assurance.acceptance && <small>{task.assurance.acceptance.actor}</small>}</li>}
   {data?.runHistory?.map(run => <li key={run.runId}>
    <strong>{run.accepted ? 'Acceptance Recorded' : `Verification · ${assuranceLabel[run.status]}`}</strong>
    <p>Run <code>{run.runId}</code> · <Link to={`/projects/${encodeURIComponent(task.projectId)}?view=task&task=${encodeURIComponent(task.id)}&run=${encodeURIComponent(run.runId)}`}>Inspect Evidence</Link></p><p>Candidate <code>{run.revision}</code></p>
    <small><time dateTime={run.observedAt}>{date(run.observedAt)}</time>{run.acceptance && ` · ${run.acceptance.actor}`}</small>
   </li>)}
   {data?.decisionAttempts?.filter(item => item.outcome !== 'confirmed' || item.kind !== 'acceptance').map(item => <li key={`decision:${item.requestId}`}>
    <strong>{decisionAttemptLabel(item)}</strong>
    {'runId' in item.subject && <p>Run <code>{item.subject.runId}</code> · Candidate <code>{item.subject.revision}</code></p>}
    {item.entry && <details className="console-disclosure">
     <summary>Decision Receipt</summary>
     {item.reason && <p>{item.reason}</p>}
     <p>{item.entry.actor} · <time dateTime={item.entry.at}>{date(item.entry.at)}</time></p>
    </details>}
   </li>)}
   {data?.controlReceipts?.map(item => <li key={item.requestId}>
    <strong>Interrupt {item.outcome === 'confirmed' ? 'Confirmed' : item.outcome === 'unknown' ? 'Unconfirmed' : 'Requested'}</strong>
    <p>{item.detail}</p>
    <small>{item.actor} · <time dateTime={item.requestedAt}>{date(item.requestedAt)}</time></small>
    <details className="console-disclosure"><summary>Original Target</summary><p>{item.target.status} · <code>{item.target.operationId ?? item.target.turnId ?? item.taskId}</code></p></details>
   </li>)}
   {data?.requests.filter(item => item.status !== 'pending').map(item => <li key={item.id}><strong>{item.title}</strong><p>{item.status}</p></li>)}
   {data?.messages.filter(item => item.role === 'system').slice().reverse().map(item => <li key={item.id}><strong>{item.text}</strong><p><time dateTime={item.createdAt}>{date(item.createdAt)}</time></p></li>)}
  </ul>
 </>;
}

function decisionAttemptLabel(item: DecisionAttempt) {
 if (item.outcome === 'unknown') return 'Decision Unconfirmed';
 if (item.outcome === 'refused') return 'Decision Not Recorded';
 return item.choice === 'accept' ? 'Acceptance Decision' : item.choice === 'reject' ? 'Review Rejected' : item.choice === 'defer' ? 'Review Deferred' : 'Review Resumed';
}

function Request({item, busy, answers, onAnswer, decide, facts}: {
 item: ApprovalRequest; busy: boolean; answers: Record<string,string>;
 onAnswer: (questionId:string, answer:string) => void;
 decide: (decision:'approved'|'declined', answers?:Record<string,string>) => void;
 facts: ReactNode;
}) {
 const questions = item.questions?.length ? item.questions : [{id:item.id,question:'Answer',options:item.options}];
 const complete = questions.every(q => answers[q.id]?.trim());
 return <div className="request"><h3>{item.title}</h3><p>{item.detail}</p>
 {item.kind === 'question' && questions.map(q => <label key={q.id}>{q.question}{q.options?.length ? <select value={answers[q.id] || ''} onChange={e => onAnswer(q.id, e.target.value)}><option value="">Choose an answer</option>{q.options.map(o => <option key={o.id} value={o.id}>{o.label}</option>)}</select> : <input value={answers[q.id] || ''} onChange={e => onAnswer(q.id, e.target.value)}/>}</label>)}
 {item.canApprove === false && <p className="notice">This request would widen the task sandbox. Duke v0.1 can decline it, but does not grant unrestricted access.</p>}
 <details className="console-disclosure"><summary>Details</summary><dl className="review-scope">{facts}<div><dt>Request ID</dt><dd><code>{item.id}</code></dd></div><div><dt>Kind</dt><dd>{item.kind}</dd></div></dl></details>
 <div className="section-actions"><button className="button secondary" disabled={busy} onClick={() => decide('declined')}>Decline</button><button className="button primary" disabled={busy || item.canApprove === false || (item.kind === 'question' && !complete)} onClick={() => decide('approved',item.kind === 'question' ? answers : undefined)}>{item.kind === 'question' ? 'Send Answer' : 'Approve'}</button></div></div>;
}

const runOf = (attempt: DecisionAttempt) => (attempt.subject as DecisionEvaluation).runId;

function readExecutionSummary(content: string) {
  try {
    const summary = JSON.parse(content);
    if (!Array.isArray(summary?.claims_and_checks)) return;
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
    return { claims };
  } catch {
    return undefined;
  }
}

const ruleChoiceLabels: Partial<Record<DecisionChoice, string>> = { approve: 'Approve', suggest: 'Suggest a Change', unresolved: 'Leave Unresolved' };

type Json = Record<string, unknown>;
const isJson = (value: unknown): value is Json => !!value && typeof value === 'object' && !Array.isArray(value);
const values = (value: unknown): unknown[] | undefined => Array.isArray(value) ? value : undefined;
const strings = (value: unknown): string[] => (Array.isArray(value) ? value : []).filter((item): item is string => typeof item === 'string');
const sourceLines = /^lines (\d+-\d+), blob ([0-9a-f]+)$/;
const areaLabels: Record<string, string> = { product: 'Product', functional: 'Functional', nonfunctional: 'Nonfunctional', architecture: 'Architecture', 'data-api': 'Data API', acceptance: 'Acceptance' };

// Gate A tables come from the attached inputs, found by path. A missing, truncated or unparseable input gets a note and keeps its disclosure.
// First sight is the rule statements and the trial outcome in words; the tables, digests and inputs are in Details.
function ScopeReadout({ artifacts, digests }: { artifacts: NonNullable<PreparedDecision['artifacts']>; digests: ReactNode }) {
  const notes: string[] = [];
  const read = (path: string): Json | undefined => {
    const file = artifacts.find(item => item.path === path);
    try {
      const value: unknown = file && !file.truncated ? JSON.parse(file.content) : undefined;
      return isJson(value) ? value : undefined;
    } catch { return undefined; }
  };
  const readable = <T,>(value: T | undefined, label: string) => {
    if (value === undefined) notes.push(`The ${label} could not be read. Check the exact input below.`);
    return value;
  };
  const manifest = read('audit-scope.json'), fas = read('.mentat/fas.json'), workspace = read('.mentat/workspace.json');
  const dryRun = readable(read('dry-run.json'), 'dry run');
  const dryChecks = values(dryRun?.checks)?.filter(isJson);
  const predictions = new Map((values(dryRun?.obligations)?.filter(isJson) ?? []).map((item): [string, string[]] => [String(item.id ?? ''), (values(item.checks) ?? []).filter(isJson).map(check => String(check.predicted))]));
  const obligationItems = readable(values(manifest?.obligations)?.filter(isJson), 'obligations');
  const requirements = readable(values(fas?.requirements)?.filter(isJson), 'seeded requirements');
  const plan = readable(values(workspace?.worker_checks)?.map(strings), 'check plan');
  const obligations = obligationItems?.map(item => {
    const citation = values(requirements?.find(record => record.id === item.requirement_id)?.citations)?.[0];
    const verdicts = predictions.get(String(item.id ?? '')) ?? [];
    return {
      id: String(item.id ?? ''), statement: String(item.statement ?? ''), components: strings(item.components),
      source: isJson(citation) ? sourceLines.exec(String(citation.source ?? '')) : null,
      checks: values(item.checks)?.map(strings) ?? [], witness: isJson(item.witness) ? item.witness : undefined,
      predicted: verdicts.includes('violation') ? 'violation' : verdicts.includes('incomplete') ? 'incomplete' : verdicts.length ? 'pass' : undefined,
    };
  });
  const passedChecks = dryChecks?.filter(check => check.status === 'passed').length ?? 0;
  const couldNotRun = dryChecks?.filter(check => check.status === 'incomplete').length ?? 0;
  const failedChecks = (dryChecks?.length ?? 0) - passedChecks - couldNotRun;
  return <>
    {notes.map(note => <p className="notice" key={note}>{note}</p>)}
    {obligations && <section>
      <h3>Rules</h3>
      <ul className="audit-list">{obligations.map(item => <li key={item.id}>{item.statement}</li>)}</ul>
    </section>}
    {dryChecks && <p>{`Trial run: ${passedChecks} of ${dryChecks.length} checks pass${failedChecks ? `, ${failedChecks} fail` : ''}${couldNotRun ? `, ${couldNotRun} could not run` : ''}.`}</p>}
    <details className="approval-disclosure">
      <summary>Details</summary>
      {digests}
      {obligations && <section>
        <h3>Rule Details</h3>
        <div className="audit-scroll">
          <table className="audit-table" aria-label="Rules">
          <thead><tr><th scope="col">ID</th><th scope="col">Statement</th><th scope="col">Source Lines</th><th scope="col">Components</th><th scope="col">Checks</th><th scope="col">Check Shown to Fail</th><th scope="col">Dry Run</th></tr></thead>
          <tbody>{obligations.map(item => <tr key={item.id}>
            <td><code>{item.id}</code></td>
            <td>{item.statement}</td>
            <td>{item.source ? <>Lines {item.source[1]}<br/><code>{item.source[2]}</code></> : 'Not reported'}</td>
            <td>{item.components.join(', ') || 'None'}</td>
            <td>{item.checks.length ? <ul className="audit-list">{item.checks.map((argv, index) => <li key={index}><code>{argv.join(' ')}</code></li>)}</ul> : 'None'}</td>
            <td>{item.witness ? <><code>{strings(item.witness.command).join(' ')}</code><br/>Exit {String(item.witness.exit_code)}, line <code>{String(item.witness.stdout_line)}</code></> : 'None'}</td>
            <td>{item.predicted ? <><Status value={item.predicted}/><br/><small>Healthy: Pass</small></> : 'Not reported'}</td>
          </tr>)}</tbody>
        </table>
      </div>
    </section>}
    {plan && <section>
      <h3>Check Plan</h3>
      {plan.length ? <ul className="audit-list">{plan.map((argv, index) => <li key={index}><code>{argv.join(' ')}</code></li>)}</ul> : <p>No checks are planned.</p>}
    </section>}
    {dryRun && dryChecks && <section>
      <h3>Dry Run</h3>
      <p>{dryChecks.filter(check => check.status === 'passed').length} of {dryChecks.length} checks pass on <code>{short(String(dryRun.revision ?? ''))}</code>. Healthy code should pass every check.</p>
      <div className="audit-scroll">
        <table className="audit-table" aria-label="Dry Run Checks">
          <thead><tr><th scope="col">Check</th><th scope="col">Result</th><th scope="col">Exit</th><th scope="col">FAILED Line</th><th scope="col">Output</th></tr></thead>
          <tbody>{dryChecks.map((check, index) => {
            const output = String(check.stdoutTail ?? '');
            // Mentat stores the first FAILED line of the whole output as the reason; the tail may have cut it off.
            const reason = typeof check.reason === 'string' ? check.reason : undefined;
            const failed = reason?.startsWith('FAILED') ? reason : undefined;
            return <tr key={index}>
              <td><code>{strings(check.command).join(' ')}</code></td>
              <td><Status value={String(check.status)}/>{reason && !failed && <><br/><small>{reason}</small></>}</td>
              <td>{String(check.exitCode ?? 'None')}</td>
              <td>{failed ? <code>{failed}</code> : 'None'}</td>
              <td><details><summary>Output</summary><pre>{output}</pre></details></td>
            </tr>;
          })}</tbody>
        </table>
      </div>
    </section>}
    {requirements && <section>
      <h3>Requirements</h3>
      <div className="audit-scroll">
        <table className="audit-table" aria-label="Requirements">
          <thead><tr><th scope="col">ID</th><th scope="col">Area</th><th scope="col">Origin</th><th scope="col">Statement</th></tr></thead>
          <tbody>{requirements.map(item => <tr key={String(item.id)}>
            <td><code>{String(item.id ?? '')}</code></td>
            <td>{areaLabels[String(item.area)] ?? String(item.area)}</td>
            <td><Status value={item.origin === 'uncertain' ? 'unknown' : String(item.origin)}/></td>
            <td>{String(item.statement ?? '')}</td>
          </tr>)}</tbody>
        </table>
      </div>
    </section>}
    </details>
  </>;
}

// Shared decision dialog for the contract, scope.approval, rule.decision and task review kinds.
// `review` is the prepared decision; `confirm` commits it and owns the request; `unavailable` blocks
// confirmation with a message; `error` shows the last failure; `close` and `returnFocus` handle dismissal.
// `summary` is the plain first-sight readout for the task kinds (acceptance, review) and rules approval; IDs and digests go in Details.
export function DecisionDialog({ review, error, close, confirm, returnFocus, unavailable, summary }: {
  returnFocus?: HTMLElement | null; unavailable?: string; review: PreparedDecision; error?: unknown; close: () => void; confirm: () => void | Promise<void>; summary?: ReactNode;
}) {
  const [pending, setPending] = useState(false);
  // A timer cannot wait past ~24 days, so the expiry is checked against the clock each second.
  const expiresAt = Date.parse(review.expiresAt);
  const [expired, setExpired] = useState(() => expiresAt <= Date.now());
  useEffect(() => { const check = () => setExpired(expiresAt <= Date.now()); const timer = setInterval(check, 1000); return () => clearInterval(timer); }, [expiresAt]);
  const blocked = unavailable ?? (expired ? 'This review has expired. Close it and review again.' : undefined);
  const approval = review.kind === 'contract.approval';
  const scopeApproval = review.kind === 'scope.approval';
  const ruleDecision = review.kind === 'rule.decision';
  const artifacts = review.artifacts ?? [];
  const incomplete = artifacts.some(file => file.truncated) || ((approval || scopeApproval) && artifacts.length === 0);
  // Mentat appends the derived summary after the committed files.
  const lastArtifact = artifacts.at(-1);
  const execution = approval && lastArtifact?.path === 'Execution summary (derived)' && !lastArtifact.truncated
    ? readExecutionSummary(lastArtifact.content) : undefined;
  if (execution && review.presentation) execution.claims = execution.claims.map(claim => {
    const input = review.presentation?.find(item => item.id === claim.id && item.statement === claim.statement && item.assumptions.length === claim.assumptions.length && item.assumptions.every((value, i) => value === claim.assumptions[i]));
    return input ? { ...claim, ...(input.expectedOutcome ? { expectedOutcome: input.expectedOutcome } : {}) } : claim;
  });
  const inputs = execution ? artifacts.slice(0, -1) : artifacts;
  // Contract subjects are a scope or an evaluation wrapping one. The other kinds have their own subject shapes.
  const contractReview = review.kind === 'contract.approval' || review.kind === 'acceptance' || review.kind === 'review';
  const evaluation = contractReview && 'runId' in review.subject ? review.subject : undefined;
  const contract = contractReview ? (evaluation?.scope ?? review.subject as DecisionScope) : undefined;
  const repository = contract ? contract.repo.split('/').filter(Boolean).at(-1) ?? contract.repo : '';
  const scopeSubject = scopeApproval ? review.subject as ScopeApprovalSubject : undefined;
  const ruleSubject = review.subject as RuleDecisionSubject;
  const scope = contract ? <dl className="review-scope">
    <div><dt>Repository</dt><dd>{contract.repo}</dd></div>
    <div><dt>Base Revision</dt><dd>{contract.base}</dd></div>
    {evaluation && <div><dt>Run ID</dt><dd>{evaluation.runId}</dd></div>}
    {evaluation && <div><dt>Revision</dt><dd>{evaluation.revision}</dd></div>}
    <div><dt>Rules Digest</dt><dd>{contract.contract_digest}</dd></div>
    <div><dt>Review Expires</dt><dd>{date(review.expiresAt)}</dd></div>
  </dl> : scopeSubject ? <dl className="review-scope">
    <div><dt>Copy</dt><dd>{scopeSubject.copy}</dd></div>
    <div><dt>Revision</dt><dd>{scopeSubject.revision}</dd></div>
    <div><dt>Scope Digest</dt><dd>{scopeSubject.scopeDigest}</dd></div>
    <div><dt>FAS Digest</dt><dd>{scopeSubject.fasDigest}</dd></div>
    <div><dt>Workspace Digest</dt><dd>{scopeSubject.workspaceDigest}</dd></div>
    <div><dt>Image ID</dt><dd>{scopeSubject.imageId}</dd></div>
  </dl> : <dl className="review-scope">
    <div><dt>Audit ID</dt><dd>{ruleSubject.auditId}</dd></div>
    <div><dt>Rule</dt><dd>{ruleSubject.obligationId}</dd></div>
    <div><dt>Composition Digest</dt><dd>{ruleSubject.compositionDigest}</dd></div>
    <div><dt>Choice</dt><dd>{ruleChoiceLabels[review.choice] ?? review.choice}</dd></div>
    {review.reason?.trim() && <div><dt>Feedback</dt><dd>{review.reason}</dd></div>}
  </dl>;
  const inputFiles = inputs.map(file => <details key={file.path}>
    <summary><code>{file.path}</code></summary>
    <pre>{file.content}</pre>
    {file.truncated && <p>This input is truncated.</p>}
  </details>);
  const inputsSection = inputs.length > 0 ? <section className="review-artifacts"><h3>{scopeApproval ? 'Exact Scope Inputs' : 'Exact Committed Verification Inputs'}</h3>{inputFiles}</section> : null;
  const filesInScope = review.files?.length ? <>
    <h3>Files in Scope</h3>
    <ul>{review.files.map(file => <li key={file}><code>{file}</code></li>)}</ul>
  </> : null;
  const actions = <div className="dialog-actions">
    <button className="button secondary" disabled={pending} onClick={close}>Cancel</button>
    <button className="button primary" disabled={pending || incomplete || !!blocked} onClick={async () => {
      if (pending || blocked || incomplete) return;
      setPending(true);
      try { await confirm(); } finally { setPending(false); }
    }}>
      {pending ? 'Submitting…' : approval ? 'Approve Project Rules' : scopeApproval ? 'Approve Scope' : ruleDecision ? 'Record Decision' : review.kind === 'review' ? review.choice === 'reject' ? 'Reject' : review.choice === 'defer' ? 'Defer' : 'Resume Review' : 'Accept Candidate'}
    </button>
  </div>;
  return <Dialog title={approval ? 'Approve Project Rules' : scopeApproval ? 'Approve Scope' : review.kind === 'review' || ruleDecision ? 'Review Decision' : 'Review Candidate Acceptance'} close={close}
    returnFocus={returnFocus} className="approval-dialog" locked={pending}>
    {approval ? <>
      <div className="approval-body">
        <p className="approval-context">Approve the project rules for <strong>{repository}</strong>.</p>
        {summary}
        {execution?.claims.length ? <section className="approval-claims">
          <h3>Rules</h3>
          <ContractClaims claims={execution.claims}/>
        </section> : null}
        <section className="approval-runner">
          <h3>Where Verification Runs</h3>
          <p>Docker for behavior checks.</p>
        </section>
        {incomplete && <p role="alert" className="error">Complete verification inputs are required to approve these project rules.</p>}
        <details className="approval-disclosure">
          <summary>Details</summary>
          <p className="dialog-copy">{review.detail}</p>
          {scope}
          {filesInScope}
          {(inputs.length > 0 || execution) && <details className="approval-disclosure review-artifacts">
            <summary>Verification Inputs ({inputs.length} {inputs.length === 1 ? 'file' : 'files'})</summary>
            {inputFiles}
            {execution && <details><summary>Execution Summary</summary><pre>{lastArtifact?.content}</pre></details>}
          </details>}
          {execution?.claims.length ? <>
            <h3>Rule Identifiers</h3>
            <ClaimIdentifiers claims={execution.claims}/>
          </> : null}
        </details>
      </div>
      <div className="approval-footer">
        <ErrorNotice error={blocked || error} tabIndex={0}/>
        <div className="approval-footer-row">
          <p>Expires <time dateTime={review.expiresAt}>{date(review.expiresAt)}</time></p>
          {actions}
        </div>
      </div>
    </> : <>
      <div className="approval-body">
       <p className="dialog-copy">{review.detail}</p>
       {summary}
       {scopeSubject && <p>{`These rules apply to the Private Copy at ${scopeSubject.copy}, revision ${short(scopeSubject.revision)}.`}</p>}
       {scopeApproval && incomplete && <p role="alert" className="error">Complete scope inputs are required to approve this scope.</p>}
       {!ruleDecision && review.reason && <p>Reason: {review.reason}</p>}
       {scopeApproval ? <ScopeReadout artifacts={artifacts} digests={<>{scope}{inputsSection}</>}/>
        : contractReview ? <details className="approval-disclosure"><summary>Details</summary>{scope}{inputsSection}</details>
        : <>{scope}{inputsSection}</>}
       {filesInScope}
      </div>
      <div className="approval-footer">
       <ErrorNotice error={blocked || error}/>
       <div className="approval-footer-row">
        <p>Expires <time dateTime={review.expiresAt}>{date(review.expiresAt)}</time></p>
        {actions}
       </div>
      </div>
    </>}
  </Dialog>;
}
