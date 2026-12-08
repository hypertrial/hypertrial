import { useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, NavLink, useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { Activity, ArrowRight, Bell, Bot, ClipboardCheck, FileCheck, FlaskConical, FolderGit2, GitCompare, Grid3x3, History, ListChecks, ListTree, Play, Table2 } from 'lucide-react';
import type { AuditList, CampaignGetResult, DecisionAttempt, DecisionScope, IntentAnswersSubject, PreparedDecision, Project, ProjectRequirements as RequirementData, RuleDecisionSubject, ScopeSnapshot, Snapshot, Task, TaskDetail, TaskEvidence, WorkspaceRecord } from '@hypertrial/contracts';
import { getTask, request } from './api';
import ClaimsSpec from './ClaimsSpec';
import ContractClaims from './ContractClaims';
import ContractChanges from './ContractChanges';
import OpenSpecDraft from './OpenSpecDraft';
import ProofsView, { proofTargets } from './ProofsView';
import TaskView, { DecisionDialog } from './TaskView';
import { ProjectRequirements, RunEvidence } from './ProjectEvidence';
import { RunView } from './AuditRun';
import { Cohort, EvidenceExport } from './Cohort';
import { Autonomy } from './Autonomy';
import { ResultsView, type QuestionAnswerRequest, type RuleDecisionRequest } from './AuditResults';
import { ScopeView, WorkspaceView } from './WorkspaceScope';
import { canReviewAcceptance, canVerifyCandidate, evidenceFreshness, taskPhase } from './taskPresentation';
import { date, Dialog, Empty, ErrorNotice, short } from './ui';

const views = [
 ['workspace', 'Workspace', FolderGit2],
 ['scope', 'Scope', ListTree],
 ['run', 'Run', Play],
 ['results', 'Results', Table2],
 ['cohort', 'Cohort', Grid3x3],
 ['autonomy', 'Autonomy', Bot],
 ['operations', 'Operations', Activity],
 ['contract', 'Contract', ClipboardCheck],
 ['assurance', 'Assurance', FileCheck],
 ['proofs', 'Proofs', FlaskConical],
 ['requirements', 'Requirements', ListChecks],
 ['changes', 'Changes', GitCompare],
 ['attention', 'Attention', Bell],
 ['history', 'History', History],
] as const;
type View = typeof views[number][0];
const exchangeViews: View[] = ['workspace', 'scope', 'run', 'results', 'cohort'];
type ProjectWorkspace = { workspace: WorkspaceRecord | null; creating: { operationId: string } | null };
type ScopeState = ScopeSnapshot & { unknownDecision?: { requestId: string } };
const contractLabel = { 'needs-approval': 'Needs approval', approved: 'Contract approved', error: 'Contract Error', unconfigured: 'Unconfigured' } as const;
const assuranceLabel = { unconfigured: 'Unconfigured', pending: 'Pending', running: 'Running', pass: 'Pass', fail: 'Violation', incomplete: 'Incomplete' } as const;
const attentionRank = { high: 0, medium: 1, low: 2 };

function executionReadout(task: Task) {
 if (task.model === 'Mentat') return 'Verification Only';
 if (['verifying', 'accepted', 'review'].includes(task.status) && task.candidateRevision) return 'Candidate Captured';
 return taskPhase(task);
}

export function projectHref(id: string, view: View, taskId?: string, fixture = false) {
 const path = (fixture ? '/design-preview/' : '/projects/') + encodeURIComponent(id);
 const search = new URLSearchParams({ view });
 if (taskId) search.set('task', taskId);
 return path + '?' + search.toString();
}

export default function ProjectPanel({data, act, busy, error, connected, newTask, fixture}: {
 data: Snapshot;
 act: <T>(path: string, body?: unknown) => Promise<T | undefined>;
 busy: boolean;
 error: unknown;
 connected: boolean;
 newTask: () => void;
 fixture?: {detail?: TaskDetail; requirements: RequirementData; evidence?: TaskEvidence};
}) {
 const { id } = useParams();
 const project = data.projects.find(item => item.id === id);
 const [params] = useSearchParams();
 const view = views.find(([key]) => key === params.get('view'))?.[0] ?? 'contract';
 const scroller = useRef<HTMLDivElement>(null);
 const savedScroll = useRef(new Map<string, number>());
 const taskParam = params.get('task');
 const tasks = data.tasks.filter(item => item.projectId === project?.id).sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.id.localeCompare(b.id));
 const task = taskParam ? tasks.find(item => item.id === taskParam) : tasks.find(item => !item.archived) ?? tasks[0];
 const taskId = task?.id;
 const scrollKey = view + ':' + (taskId ?? '');
 useEffect(() => {
  if (!project || fixture) return;
  try { localStorage.setItem('duke.lastProject', project.id); } catch { /* The workspace is usable without storage. */ }
 }, [project?.id, !!fixture]);
 useEffect(() => {
  if (scroller.current) scroller.current.scrollTop = savedScroll.current.get(scrollKey) ?? 0;
 }, [scrollKey]);
 if (!project) return <Empty title="Project Not Found"><Link to="/" state={{board:true}}>Return to the Board</Link></Empty>;
 const stale = !!data.observation && !connected;
 const readOnly = !!fixture || stale;
 const attention = data.attention.filter(item => item.projectId === project.id).sort((a, b) =>
  attentionRank[a.severity] - attentionRank[b.severity] || b.createdAt.localeCompare(a.createdAt) || a.id.localeCompare(b.id));
 const taskHref = (destination: View, selection = taskId) => projectHref(project.id, destination, selection, !!fixture);
 const attentionHref = (item: Snapshot['attention'][number]) => taskHref(
  item.kind === 'unconfigured' ? 'contract' : ['permission', 'interrupted'].includes(item.kind) ? 'operations' : 'assurance',
  item.taskId);
 const highest = attention[0];
 const phase = stale ? 'Unknown' : task ? executionReadout(task) : 'Idle';
 const verdict = task ? assuranceLabel[task.assurance.status] : 'No Candidate';
 const recordedAge = task?.assurance.runId ? evidenceFreshness(task) : undefined;
 const evidenceAge = stale && recordedAge === 'current' ? 'unknown' : recordedAge;
 const next = highest ? {
  title: highest.kind === 'unconfigured' ? 'Review Contract' : highest.kind === 'permission' ? 'Review Request' : highest.kind === 'interrupted' ? 'Inspect Task' : 'Inspect Evidence',
  href: attentionHref(highest),
 } : project.contract.status === 'needs-approval' ? { title: 'Review Contract', href: taskHref('contract') }
   : task && canReviewAcceptance(task) ? { title: 'Review Acceptance', href: taskHref('assurance') }
   : task && canVerifyCandidate(task, project) && evidenceFreshness(task) !== 'current' ? { title: 'Verify Candidate', href: taskHref('assurance') }
   : undefined;
 const reviewScope = !!task && (view === 'assurance' || view === 'changes');
 const viewTitle = views.find(([key]) => key === view)![1];
 const hasProofTargets = proofTargets(project).length > 0;
 const selectedBase = view === 'contract' || view === 'requirements' ? project.baseRevision : task?.baseRevision ?? project.baseRevision;
 const selectedDigest = view === 'contract' || view === 'requirements' || !task
  ? project.contract.digest : task.assurance.contractDigest ?? (selectedBase === project.baseRevision ? project.contract.digest : undefined);
 const requestedRun = view === 'assurance' ? params.get('run') : null;
 const scopeFacts = task ? [
  { label: 'Project / Repository', value: project.path ? `${project.name} · ${project.path}` : `${project.name} · Repository unavailable`, compact: project.name, code: false },
  { label: 'Task', value: task.id, compact: short(task.id), code: true },
  { label: 'Base', value: task.baseRevision || 'Not Reported', compact: task.baseRevision ? short(task.baseRevision) : 'Not Reported', code: true },
  { label: 'Candidate', value: task.candidateRevision || 'Not Captured', compact: task.candidateRevision ? short(task.candidateRevision) : 'Not Captured', code: true },
  { label: 'Task Evaluation', value: task.assurance.runId || 'Not Run', compact: task.assurance.runId ? short(task.assurance.runId) : 'Not Run', code: true },
  ...(requestedRun && requestedRun !== task.assurance.runId ? [{ label: 'Requested Evaluation', value: requestedRun, compact: short(requestedRun), code: true }] : []),
 ] : [];

 return <div className="project-console" ref={scroller} onScroll={event => savedScroll.current.set(scrollKey, event.currentTarget.scrollTop)}>
  <header className="console-header">
   <div className="console-topline">
    {!fixture && <><Link className="back-link" to="/" state={{board: true}}>‹ Back to Board</Link>
    <Link className="button secondary" to={'/?' + new URLSearchParams({project: project.id})}>View Project Tasks</Link></>}
   </div>
   <h1>{project.name}</h1>
   <dl className="console-identity">
    {!reviewScope && <><div><dt>Base</dt><dd><code title={selectedBase}>{short(selectedBase)}</code></dd></div>
    <div className="console-candidate"><dt>Candidate</dt><dd><code title={task?.candidateRevision}>{task?.candidateRevision ? short(task.candidateRevision) : 'Not Captured'}</code></dd></div></>}
    <div><dt>Contract</dt><dd>{selectedDigest ? <code title={selectedDigest}>{short(selectedDigest)}</code> : 'Not Reported'}</dd></div>
    <div className="console-provenance"><dt>Source</dt><dd>{data.mode === 'fixture' ? 'Synthetic Preview' : 'Local Workspace'}</dd></div>
    <div className="console-provenance"><dt>Observed</dt><dd>{data.observation ? <time dateTime={data.observation.observedAt}>{date(data.observation.observedAt)}</time> : 'Not Reported'}</dd></div>
   </dl>
  </header>
  <div className="console-sticky">
   {reviewScope && task && <div className="console-review-scope" aria-label="Current task scope">
    <strong>Current Task Scope{stale ? ' · Last Observed' : ''}</strong>
    <dl className="console-identity">
     {scopeFacts.map(fact => <div key={fact.label}><dt>{fact.label}</dt><dd title={fact.value}>{fact.code ? <code>{fact.compact}</code> : fact.compact}</dd></div>)}
    </dl>
    <details className="console-exact-task-scope">
     <summary>Exact Task Scope</summary>
     <dl>{scopeFacts.map(fact => <div key={fact.label}><dt>{fact.label}</dt><dd>{fact.code ? <code>{fact.value}</code> : fact.value}</dd></div>)}</dl>
    </details>
   </div>}
   <div className="console-action">
    <div className="console-signals">
     <div><span>Execution</span><strong>{phase}</strong>{stale && task && <small>Last Known · {executionReadout(task)}</small>}</div>
     <div><span>Assurance</span><strong data-tone={task?.assurance.status === 'fail' ? 'bad' : undefined}>{verdict}</strong>{evidenceAge && evidenceAge !== 'current' && <small>{evidenceAge === 'historical' ? 'Historical Evidence' : 'Current Scope Unconfirmed'}</small>}</div>
     <div><span>Approval</span><strong>{selectedBase === project.baseRevision ? contractLabel[project.contract.status] : 'See Task Scope'}</strong></div>
     {view !== 'contract' && <div><span>Decision</span><strong>{task?.assurance.accepted ? (evidenceAge === 'current' ? 'Accepted' : 'Accepted Historically') : stale ? 'Eligibility Unknown' : task && canReviewAcceptance(task) ? 'Eligible' : 'Pending'}</strong></div>}
    </div>
    {stale ? <span className="console-offline" role="status">Live Updates Unavailable</span>
     : view !== 'contract' && next && next.href !== taskHref(view) ? <Link className="button primary console-next" to={next.href}>{next.title}<ArrowRight size={16} aria-hidden="true"/></Link>
     : !fixture && !task && view !== 'contract' ? <button className="button primary console-next" onClick={newTask}>New Task</button> : null}
   </div>
   <nav className="console-nav" aria-label="Project Views">
    {views.filter(([key]) => key !== 'proofs' || hasProofTargets).map(([key, label, Icon]) => <NavLink key={key} to={taskHref(key)} className={() => view === key ? 'active' : ''} aria-current={view === key ? 'page' : false}>
     <Icon size={16} aria-hidden="true"/> {label}{key === 'attention' && attention.length > 0 && <span className="console-count">{attention.length}</span>}
    </NavLink>)}
   </nav>
  </div>
  <section className="console-content" aria-labelledby="console-view-title">
   <div className="console-view-header">
    <h2 id="console-view-title">{viewTitle}</h2>
    {view !== 'contract' && view !== 'requirements' && view !== 'autonomy' && view !== 'proofs' && !exchangeViews.includes(view) && tasks.length > 0 && <label className="console-task-picker">Task
     <TaskPicker projectId={project.id} tasks={tasks} view={view} taskId={taskId} fixture={!!fixture}/>
    </label>}
   </div>
   <ErrorNotice error={error}/>
   {view === 'contract' && <ProjectContract project={project} tasks={tasks} selectedTask={taskId} busy={busy} error={error} act={act} readOnly={readOnly} fixture={!!fixture}/>}
   {exchangeViews.includes(view) && <ExchangeViews view={view} project={project} href={taskHref} busy={busy} error={error} act={act} readOnly={readOnly}/>}
   {view === 'autonomy' && <Autonomy projectId={project.id} readOnly={readOnly}/>}
   {view === 'proofs' && <ProofsView project={project} readOnly={readOnly}/>}
   {view === 'operations' && (task ? <>
    <TaskView key={task.id} task={task} project={project} boardHref={taskHref('operations')} expanded onToggleExpanded={() => {}} panel="controls" readOnly={readOnly} observationCurrent={!stale} fixture={fixture?.detail}/>
    <LogDisclosure key={task.id} task={task} project={project} boardHref={taskHref('operations')} expanded onToggleExpanded={() => {}} panel="log" readOnly observationCurrent={!stale} fixture={fixture?.detail}/>
   </> : <Empty title={taskParam ? 'Task Not Found' : 'No Work Yet'}>{taskParam ? 'Select a task in this project.' : 'Start a task to delegate work from the current base.'}</Empty>)}
   {view === 'assurance' && (task ? <>
    {(!params.get('run') || params.get('run') === task.assurance.runId) && <RunEvidence key={task.id + ':' + task.assurance.runId} task={task} fixture={fixture?.evidence} current={!stale}/>}
    <TaskView key={task.id} task={task} project={project} boardHref={taskHref('operations')} expanded onToggleExpanded={() => {}} panel="evidence" readOnly={readOnly} observationCurrent={!stale} fixture={fixture?.detail}/>
   </> : <Empty title="No Candidate Yet">Assurance appears after work is captured and verified.</Empty>)}
   {view === 'requirements' && <><section aria-labelledby="recorded-requirements-title"><h3 id="recorded-requirements-title">Recorded Requirements</h3><ProjectRequirements key={project.baseRevision} project={project} task={task} fixture={fixture?.requirements}/></section></>}
   {view === 'changes' && (task ? <TaskView key={task.id} task={task} project={project} boardHref={taskHref('operations')} expanded onToggleExpanded={() => {}} panel="changes" readOnly={readOnly} observationCurrent={!stale} fixture={fixture?.detail}/> : <Empty title="No Comparison Target">Select a captured task to compare it to its base.</Empty>)}
   {view === 'attention' && (attention.length ? <ul className="console-list">{attention.map(item => <li key={item.id}>
    <Link to={attentionHref(item)}><strong>{item.title}</strong><ArrowRight size={16} aria-hidden="true"/></Link>
    <p>{item.detail}</p>
    <small>{item.severity} · <time dateTime={item.createdAt}>{date(item.createdAt)}</time></small>
   </li>)}</ul> : <Empty title="No Open Findings">New findings and pending requests appear here.</Empty>)}
   {view === 'history' && (task ? <ProjectHistory key={task.id} task={task} fixture={fixture?.detail}/> : <Empty title="No Task History">Select a task to inspect its recorded events.</Empty>)}
  </section>
 </div>;
}

function TaskPicker({ projectId, tasks, view, taskId, fixture }: { projectId: string; tasks: Task[]; view: View; taskId?: string; fixture: boolean }) {
 const navigate = useNavigate();
 return <select value={taskId ?? ''} onChange={event => navigate(projectHref(projectId, view, event.target.value, fixture))}>
  {!taskId && <option disabled value="">Select a Task</option>}
  {tasks.map(item => <option key={item.id} value={item.id}>{item.title}</option>)}
 </select>;
}

function ProjectContract({project, tasks, selectedTask, busy, error, act, readOnly, fixture}: {
 project: Project;
 tasks: Task[];
 selectedTask?: string;
 busy: boolean;
 error: unknown;
 act: <T>(path: string, body?: unknown) => Promise<T | undefined>;
 readOnly: boolean;
 fixture: boolean;
}) {
 const [review, setReview] = useState<PreparedDecision>();
 const opener = useRef<HTMLElement | null>(null);
 const navigate = useNavigate();
 const contract = project.contract;
 const scope = '/projects/' + encodeURIComponent(project.id);
 const dockerScope = !fixture && ['approved', 'needs-approval'].includes(contract.status);
 const readiness = useQuery({
  queryKey: ['project-readiness', project.id, project.baseRevision, contract.digest],
  queryFn: () => request<unknown>(scope + '/readiness'),
  enabled: dockerScope && !!contract.digest && !readOnly,
  retry: false,
  staleTime: Infinity,
  refetchOnWindowFocus: false,
  refetchOnReconnect: false,
 });
 const result = readiness.data;
 const valid = !!result && typeof result === 'object' && 'status' in result && ['ready', 'blocked', 'unknown'].includes(String(result.status))
  && 'base' in result && result.base === project.baseRevision && 'digest' in result && result.digest === contract.digest
  && 'detail' in result && typeof result.detail === 'string';
 const current = valid ? result as {status: 'ready' | 'blocked' | 'unknown'; detail: string} : undefined;
 const ready = dockerScope && !readOnly && !readiness.isFetching && !readiness.isError && current?.status === 'ready';
 const readinessStatus = readOnly || readiness.isError ? 'unknown' : readiness.isFetching ? 'checking' : current?.status ?? 'unknown';
 const readinessDetail = readOnly ? 'Live readiness is unavailable while offline.'
  : !contract.digest ? 'The contract digest is unavailable. Inspect the contract again.'
  : readiness.isError ? 'Readiness is unavailable. Check again when Mentat is available.'
  : readiness.isFetching ? 'Checking the current contract scope…'
  : current?.detail ?? 'Readiness did not match the current contract scope. Check again.';
 const inFlight = tasks.find(item => item.baselineScope?.base === project.baseRevision && item.baselineScope?.digest === contract.digest
  && ['queued', 'starting', 'verifying'].includes(item.status));
 const liveScope = useRef({project, readOnly}); liveScope.current = {project, readOnly};
 const reviewCurrent = () => {
  const {project: live, readOnly: offline} = liveScope.current;
  if (!review || offline) return false;
  const subject = review.subject as DecisionScope;
  return live.path === subject.repo && live.baseRevision === subject.base && live.contract.digest === subject.contract_digest;
 };
 const unknown = project.unknownDecision;
 // The request leaves the dialog once Mentat is unsure whether it was recorded; Check Decision then reads the journal.
 useEffect(() => { if (review && unknown?.requestId === review.requestId) setReview(undefined); }, [review, unknown?.requestId]);
 const prepareApproval = async () => {
  const result = await act<PreparedDecision>('/decisions/prepare', {kind: 'contract.approval', projectId: project.id});
  if (result) setReview(result);
 };
 const reviewAction = contract.status === 'needs-approval' && <button className="button primary" disabled={busy || readOnly || !!unknown} onClick={async event => {
    opener.current = event.currentTarget;
    await prepareApproval();
   }}>Review Contract</button>;
 const baselineAction = inFlight && dockerScope ? <Link className="button primary" to={projectHref(project.id, 'assurance', inFlight.id)}>View Baseline Verification</Link>
  : (dockerScope || project.demo || !selectedTask && contract.status === 'approved') && <button
   className={'button ' + (dockerScope && contract.status === 'approved' ? 'primary' : 'secondary')}
   disabled={busy || readOnly || contract.status !== 'approved' || (dockerScope && !ready)} onClick={async () => {
    const result = await act<{id: string}>(scope + '/baseline', dockerScope ? {base: project.baseRevision, digest: contract.digest} : undefined);
    if (result) navigate(projectHref(project.id, 'assurance', result.id));
   }}>Verify Baseline</button>;
 return <>
  {dockerScope ? <section className="console-baseline" aria-labelledby="baseline-title">
   <div className="console-baseline-heading">
    <div className="console-baseline-title">
     <h3 id="baseline-title">Baseline Verification</h3>
     <span>Docker</span>
    </div>
    <span className="console-baseline-approval">{contract.status === 'approved' ? 'Contract Approved' : 'Approval Required'}</span>
    <p>Run Mentat checks on the committed base without starting a coding task.</p>
   </div>
   <div className="console-baseline-readiness" role="status">
    <strong data-status={readinessStatus}>Mentat Readiness: {{ unknown: 'Unknown', checking: 'Checking', blocked: 'Blocked', ready: 'Ready' }[readinessStatus]}</strong>
    <p>{readinessDetail}</p>
   </div>
   <div className="console-contract-actions">
    {reviewAction}
    {baselineAction}
    <button className="button secondary" disabled={readOnly || !contract.digest} aria-disabled={readiness.isFetching || undefined} onClick={() => {
     if (!readiness.isFetching) void readiness.refetch();
    }}>Check Again</button>
   </div>
  </section> : <div className="console-contract-actions">
   <span>Docker</span>
   {reviewAction}
   {baselineAction}
  </div>}
  {contract.detail && <p className="notice">{contract.detail}</p>}
  {contract.status === 'unconfigured' ? <section className="contract-unconfigured" aria-labelledby="no-contract-title">
   <h3 id="no-contract-title">No Contract Yet</h3>
   <p>Draft claims from committed OpenSpec specs, or add <code>.mentat/contract.json</code> and commit.</p>
   <OpenSpecDraft project={project} primary readOnly={readOnly}/>
  </section> : <details className="console-disclosure">
   <summary>OpenSpec Draft</summary>
   <OpenSpecDraft project={project} primary={false} readOnly={readOnly}/>
  </details>}
  {unknown && <div className="notice"><strong>Approval Unconfirmed</strong><p>Duke sent this approval, but Mentat did not confirm whether it was recorded. Check Decision asks Mentat&rsquo;s journal. It does not approve again; a new review is available once the outcome is known.</p><button className="button secondary" disabled={busy || readOnly} onClick={() => void act('/decisions/reconcile', {requestId: unknown.requestId})}>Check Decision</button></div>}
  {contract.status === 'needs-approval' && !fixture && <ContractChanges project={project}/>}
  <ContractClaims claims={contract.claims} links={{
   evidence: projectHref(project.id, 'assurance', selectedTask, fixture),
   scope: '#project-exact-scope',
  }}/>
  {!fixture && contract.status !== 'unconfigured' && <ClaimsSpec project={project} readOnly={readOnly}/>}
  <details className="console-disclosure" id="project-exact-scope">
   <summary>Exact Scope</summary>
   <dl className="review-scope">
    <div><dt>Repository</dt><dd>{project.path}</dd></div>
    <div><dt>Branch</dt><dd>{project.branch || 'Unavailable'}</dd></div>
    <div><dt>Base Revision</dt><dd>{project.baseRevision}</dd></div>
    {contract.digest && <div><dt>Contract Digest</dt><dd>{contract.digest}</dd></div>}
    {contract.approvedSource && <div><dt>Approved By</dt><dd>{contract.approvedSource}</dd></div>}
   </dl>
  </details>
  {review && <DecisionDialog review={review} error={error} returnFocus={opener.current} close={() => setReview(undefined)}
   unavailable={reviewCurrent() ? undefined : 'This review no longer matches the current scope. Close it and review again.'}
   confirm={async () => {
    if (!reviewCurrent()) return;
    const result = await act('/decisions/commit', {requestId: review.requestId, token: review.token});
    if (result !== undefined) setReview(undefined);
   }}/>}
 </>;
}

// Workspace, Scope, Run and Results. Gate A (scope approval) and Gate B (rule decision) reviews open here.
function ExchangeViews({view, project, href, busy, error, act, readOnly}: {
 view: View;
 project: Project;
 href: (destination: View) => string;
 busy: boolean;
 error: unknown;
 act: <T>(path: string, body?: unknown) => Promise<T | undefined>;
 readOnly: boolean;
}) {
 const client = useQueryClient();
 const navigate = useNavigate();
 const [scopeReview, setScopeReview] = useState<PreparedDecision>();
 const [auditReview, setAuditReview] = useState<PreparedDecision>();
 const workspace = useQuery({ queryKey: ['project-workspace', project.id], queryFn: () => request<ProjectWorkspace>(`/projects/${encodeURIComponent(project.id)}/workspace`), retry: false });
 const workspaceId = workspace.data?.workspace?.workspaceId;
 const scope = useQuery({ queryKey: ['workspace-scope', workspaceId], queryFn: () => request<ScopeState>(`/workspaces/${encodeURIComponent(workspaceId!)}/scope`), enabled: !!workspaceId, retry: false });
 const scopeData = scope.data;
 const unknownScope = scopeData?.unknownDecision;
 // The campaign is keyed by the Gate A approval's subject digest.
 const campaignId = scopeData?.approval.subjectDigest;
 const campaign = useQuery({ queryKey: ['campaign', campaignId], queryFn: () => request<CampaignGetResult>(`/campaigns/${encodeURIComponent(campaignId!)}`), enabled: !!campaignId, retry: false });
 // App invalidates ['audits', wid] on each audit event. A run that starts or finishes changes the campaign, so its status list is watched here.
 const runStates = useQuery({ queryKey: ['audits', workspaceId], queryFn: () => request<AuditList>(`/workspaces/${encodeURIComponent(workspaceId!)}/audits`), enabled: !!campaignId, select: list => list.audits.map(item => item.status).join() });
 const lastRunStates = useRef<string | undefined>(undefined);
 useEffect(() => {
  if (runStates.data === undefined) return;
  if (lastRunStates.current !== undefined && lastRunStates.current !== runStates.data && campaignId) void client.invalidateQueries({queryKey: ['campaign', campaignId]});
  lastRunStates.current = runStates.data;
 }, [client, campaignId, runStates.data]);
 // The review leaves the dialog once Mentat is unsure whether it was recorded; Check Decision then reads the journal.
 useEffect(() => { if (scopeReview && unknownScope?.requestId === scopeReview.requestId) setScopeReview(undefined); }, [scopeReview, unknownScope?.requestId]);
 const reviewScope = async () => {
  if (!workspaceId) return;
  const result = await act<PreparedDecision>('/decisions/prepare', {kind: 'scope.approval', workspaceId});
  // An identical committed request returns its entry instead of a review.
  if (result && 'token' in result) setScopeReview(result);
 };
 // Gate B (rule.decision) and intent answers share one review step, so both prepare through here.
 const prepareAudit = async (body: object) => {
  const result = await act<PreparedDecision>('/decisions/prepare', body);
  if (result && 'token' in result) setAuditReview(result);
 };
 const decideRule = (decision: RuleDecisionRequest) => prepareAudit({kind: 'rule.decision', ...decision});
 const answerQuestion = (answer: QuestionAnswerRequest) => prepareAudit({kind: 'intent.answers', ...answer});
 const noAuditCopy = <Empty title="No Audit Copy Yet">Create an Audit Copy in <Link to={href('workspace')}>Workspace</Link>, then return here.</Empty>;
 const body = view === 'workspace' ? <WorkspaceView project={project}/>
  : view === 'scope' ? <>
   {unknownScope && <div className="notice"><strong>Approval Unconfirmed</strong><p>Duke sent this scope approval, but Mentat did not confirm whether it was recorded. Check Decision asks Mentat&rsquo;s journal. It does not approve again; a new review is available once the outcome is known.</p><button className="button secondary" disabled={busy || readOnly} onClick={() => void act('/decisions/reconcile', {requestId: unknownScope.requestId})}>Check Decision</button></div>}
   <ScopeView project={project} onReviewScope={reviewScope}/>
  </>
  : workspace.isError ? <>
   <ErrorNotice error={workspace.error}/>
   <button className="button secondary" onClick={() => void workspace.refetch()}>Retry Loading Workspace</button>
  </>
  : !workspace.data ? <p className="page-description" role="status">Checking the Audit Copy…</p>
  : !workspaceId ? noAuditCopy
  : scope.isError ? <>
   <ErrorNotice error={scope.error}/>
   <button className="button secondary" onClick={() => void scope.refetch()}>Retry Loading Scope</button>
  </>
  : scope.isPending ? <p className="page-description" role="status">Loading the scope…</p>
  : view === 'results' ? (!campaignId ? <Empty title="No Results Yet">Approve the scope before auditing.</Empty>
   : campaign.isError ? <>
    <ErrorNotice error={campaign.error}/>
    <button className="button secondary" onClick={() => void campaign.refetch()}>Retry Loading Results</button>
   </>
   : !campaign.data ? <p className="page-description" role="status">Loading results…</p>
   : <>
    <ResultsView workspaceId={workspaceId} campaign={campaign.data} onDecideRule={decideRule} onAnswerQuestion={answerQuestion} onRunAgain={() => navigate(href('run'))}/>
    <EvidenceExport campaignId={campaignId}/>
   </>)
  : view === 'cohort' ? <Cohort workspaceId={workspaceId} approved={scopeData?.approval.status === 'approved'} readOnly={readOnly}/>
  : <>
   {campaign.isError && <ErrorNotice error={campaign.error}/>}
   <RunView workspaceId={workspaceId} approved={scopeData?.approval.status === 'approved'} hasResults={!!campaign.data?.runs.some(run => run.status === 'completed')} onViewResults={() => navigate(href('results'))}/>
  </>;
 return <>
  {body}
  {scopeReview && <DecisionDialog review={scopeReview} error={error} close={() => setScopeReview(undefined)}
   unavailable={readOnly ? 'Duke is offline. Reconnect before approving the scope.' : scopeData?.approval.subjectDigest === scopeReview.subjectDigest ? undefined : 'The scope changed. Close this review and review the scope again.'}
   confirm={async () => {
    const result = await act('/decisions/commit', {requestId: scopeReview.requestId, token: scopeReview.token});
    void client.invalidateQueries({queryKey: ['workspace-scope', workspaceId]});
    void client.invalidateQueries({queryKey: ['project-workspace', project.id]});
    if (result !== undefined) setScopeReview(undefined);
   }}/>}
  {auditReview && <DecisionDialog review={auditReview} error={error} close={() => setAuditReview(undefined)}
   unavailable={readOnly ? 'Duke is offline. Reconnect before recording a decision.' : undefined}
   confirm={async () => {
    const {auditId} = auditReview.subject as RuleDecisionSubject | IntentAnswersSubject;
    const result = await act('/decisions/commit', {requestId: auditReview.requestId, token: auditReview.token});
    // The outcome may be unknown after a failed commit; Results shows Check Decision for that rule or question.
    void client.invalidateQueries({queryKey: ['audits', workspaceId]});
    void client.invalidateQueries({queryKey: ['audit', auditId]});
    void client.invalidateQueries({queryKey: ['audit-result', auditId]});
    void client.invalidateQueries({queryKey: ['campaign', campaignId]});
    // A failed commit keeps the review open with its error, as the other reviews do.
    if (result !== undefined) setAuditReview(undefined);
   }}/>}
 </>;
}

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
    <p>Run <code>{run.runId}</code> · <Link to={`/tasks/${encodeURIComponent(task.id)}?tab=evidence&run=${encodeURIComponent(run.runId)}`}>Inspect Evidence</Link></p><p>Candidate <code>{run.revision}</code></p>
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

function LogDisclosure(props: React.ComponentProps<typeof TaskView>) {
 const [open,setOpen] = useState(false);
 return <details className="console-disclosure" onToggle={event => setOpen(event.currentTarget.open)}><summary>Execution Log</summary>{open && <TaskView {...props}/>}</details>;
}
