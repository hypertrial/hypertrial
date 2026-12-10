import { useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom';
import type { AuditList, AuditPage, AuditStep, CampaignGetResult, DecisionScope, NeedsList, PreparedDecision, Project, ProjectRequirements as RequirementData, RuleDecisionSubject, ScopeSnapshot, Snapshot, Task, TaskDetail, TaskEvidence, WorkspaceRecord } from '@hypertrial/contracts';
import { request } from './api';
import ClaimsSpec from './ClaimsSpec';
import ContractClaims, { ClaimIdentifiers } from './ContractClaims';
import ContractChanges, { RuleChangeList, ruleChanges, useContractChanges } from './ContractChanges';
import OpenSpecDraft from './OpenSpecDraft';
import ProofsView, { proofTargets } from './ProofsView';
import TaskView, { DecisionDialog } from './TaskView';
import { ProjectRequirements } from './ProjectEvidence';
import { RunView } from './AuditRun';
import { Cohort, EvidenceExport } from './Cohort';
import { Autonomy } from './Autonomy';
import { ResultsView, type RuleDecisionRequest } from './AuditResults';
import { ScopeView, WorkspaceView } from './WorkspaceScope';
import { AuditStepper, auditPage, requestedAuditPage } from './AuditStepper';
import { taskPhase } from './taskPresentation';
import { date, Empty, ErrorNotice } from './ui';

const views = [
 ['audit', 'Audit'],
 ['cohort', 'Blind Test'],
 ['autonomy', 'Autonomy'],
 ['rules', 'Project Rules'],
 ['task', 'Task'],
 ['proofs', 'Proofs'],
] as const;
export type View = typeof views[number][0];
const exchangeViews: View[] = ['audit', 'cohort'];
type ProjectWorkspace = { workspace: WorkspaceRecord | null; creating: { operationId: string } | null };
type ScopeState = ScopeSnapshot & { unknownDecision?: { requestId: string } };
const rulesLabel: Record<Project['contract']['status'], string> = { approved: 'Rules approved', 'needs-approval': 'Rules changed and need your approval', unconfigured: 'No rules yet', error: 'Rules could not be read' };

export function projectHref(id: string, view?: View, taskId?: string, fixture = false, page?: AuditPage) {
 const path = (fixture ? '/design-preview/' : '/projects/') + encodeURIComponent(id);
 const search = new URLSearchParams();
 if (view) search.set('view', view);
 if (taskId) search.set('task', taskId);
 if (page) search.set('step', page);
 const query = search.toString();
 return query ? path + '?' + query : path;
}

export default function ProjectPanel({data, needs, needsFailed, retryNeeds, act, busy, error, connected, newTask, fixture}: {
 data: Snapshot;
 needs?: NeedsList; // undefined while the needs query is loading
 needsFailed?: boolean; // the needs query is in error, so nothing is claimed about this project
 retryNeeds: () => void;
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
 // Without a view, or with one that no longer exists, the URL shows the project page.
 const view = views.find(([key]) => key === params.get('view'))?.[0];
 const scroller = useRef<HTMLDivElement>(null);
 const savedScroll = useRef(new Map<string, number>());
 const taskParam = params.get('task');
 const tasks = data.tasks.filter(item => item.projectId === project?.id).sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.id.localeCompare(b.id));
 const task = taskParam ? tasks.find(item => item.id === taskParam) : tasks.find(item => !item.archived) ?? tasks[0];
 const taskId = task?.id;
 const scrollKey = (view ?? '') + ':' + (taskId ?? '');
 useEffect(() => {
  if (scroller.current) scroller.current.scrollTop = savedScroll.current.get(scrollKey) ?? 0;
 }, [scrollKey]);
 if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Needs You</Link></Empty>;
 const stale = !!data.observation && !connected;
 const readOnly = !!fixture || stale;
 const pageHref = (destination?: View, selection?: string, page?: AuditPage) => projectHref(project.id, destination, selection, !!fixture, page);
 const stepHref = (page: AuditPage) => pageHref('audit', undefined, page);
 const hasProofTargets = proofTargets(project).length > 0;
 const viewTitle = view === 'task' ? task?.title ?? 'Task' : views.find(([key]) => key === view)?.[1];
 const needing = needs?.items.find(item => item.projectId === project.id);
 const unavailable = !!needs?.unavailable.includes(project.id);
 const step: AuditStep | undefined = needs?.audit[project.id];
 // The Audit page opens the step named in the URL, else the step the needs list says is current.
 const page = requestedAuditPage(params.get('step')) ?? auditPage(step);
 const active = tasks.filter(item => !item.archived);
 const archived = tasks.filter(item => item.archived);
 const taskRow = (item: Task) => <li className="console-task" key={item.id}><Link to={pageHref('task', item.id)}>{item.title}</Link><small>{taskPhase(item)}</small></li>;

 return <div className="project-console" ref={scroller} onScroll={event => savedScroll.current.set(scrollKey, event.currentTarget.scrollTop)}>
  <header className="console-header">
   <div className="console-topline">
    {view ? <Link className="back-link" to={pageHref()}>‹ {project.name}</Link> : !fixture && <Link className="back-link" to="/">‹ Needs You</Link>}
    {stale && <span className="console-offline" role="status">Live Updates Unavailable</span>}
   </div>
   {!view && <>
    <h1>{project.name}</h1>
    {needsFailed && <p className="project-status" role="status">Couldn’t load what needs you. <button className="button ghost" onClick={retryNeeds}>Retry</button></p>}
    {needing ? <p className="project-status">{needing.title}<Link className="button primary" to={pageHref(needing.view as View | undefined, needing.taskId, needing.step)} aria-label={`${needing.action}: ${needing.title}`}>{needing.action}</Link></p>
     : needs && !needsFailed && <p className="project-status">{unavailable ? 'Some of this project’s state could not be read.' : step ? 'Nothing needs you here.' : 'Checking…'}</p>}
    <details className="console-disclosure">
     <summary>Details</summary>
     <dl className="review-scope">
      <div><dt>Repository</dt><dd>{project.path}</dd></div>
      <div><dt>Branch</dt><dd>{project.branch || 'Unavailable'}</dd></div>
      <div><dt>Base Revision</dt><dd>{project.baseRevision}</dd></div>
      {project.contract.digest && <div><dt>Rules Digest</dt><dd>{project.contract.digest}</dd></div>}
      <div><dt>Source</dt><dd>{data.mode === 'fixture' ? 'Synthetic Preview' : 'Local Workspace'}</dd></div>
      <div><dt>Observed</dt><dd>{data.observation ? <time dateTime={data.observation.observedAt}>{date(data.observation.observedAt)}</time> : 'Not Reported'}</dd></div>
     </dl>
    </details>
   </>}
  </header>
  {!view ? <div className="console-content">
   <section className="project-section" aria-labelledby="audit-title">
    <h2 id="audit-title">Audit</h2>
    {step ? <AuditStepper step={step} href={stepHref}/>
     : needs || needsFailed ? <p className="page-description">Audit status is unavailable. <Link to={stepHref('copy')}>Open Private Copy</Link></p>
     : <p className="page-description" role="status">Checking…</p>}
   </section>
   <section className="project-section" aria-labelledby="tasks-title">
    <div className="console-view-header">
     <h2 id="tasks-title">Tasks</h2>
     <button className="button primary" disabled={readOnly} onClick={newTask}>New Task</button>
    </div>
    {active.length ? <ul className="console-list">{active.map(taskRow)}</ul> : <p className="page-description">{archived.length ? 'No active tasks.' : 'No tasks yet.'}</p>}
    {archived.length > 0 && <details className="console-disclosure"><summary>Archived</summary><ul className="console-list">{archived.map(taskRow)}</ul></details>}
   </section>
   <section className="project-section" aria-labelledby="rules-title">
    <h2 id="rules-title">Project Rules</h2>
    <p>{rulesLabel[project.contract.status]}. <Link to={pageHref('rules')}>Open Project Rules</Link></p>
   </section>
   <nav className="console-more" aria-label="More">
    <Link to={pageHref('autonomy')}>Autonomy</Link>
    <Link to={pageHref('cohort')}>Blind Test</Link>
    {hasProofTargets && <Link to={pageHref('proofs')}>Proofs</Link>}
   </nav>
  </div> : <section className="console-content" aria-labelledby="console-view-title">
   <div className="console-view-header">
    <h1 id="console-view-title">{viewTitle}</h1>
   </div>
   <ErrorNotice error={error}/>
   {view === 'rules' && <ProjectRules project={project} tasks={tasks} task={task} busy={busy} error={error} act={act} readOnly={readOnly} fixture={!!fixture} requirements={fixture?.requirements}/>}
   {view === 'audit' && <AuditStepper step={step} page={page} href={stepHref}/>}
   {exchangeViews.includes(view) && <ExchangeViews view={view} page={page} project={project} href={stepHref} busy={busy} error={error} act={act} readOnly={readOnly}/>}
   {view === 'autonomy' && <Autonomy projectId={project.id} readOnly={readOnly}/>}
   {view === 'proofs' && <ProofsView project={project} readOnly={readOnly}/>}
   {view === 'task' && (task ? <TaskView key={task.id} task={task} project={project} readOnly={readOnly} observationCurrent={!stale} fixture={fixture?.detail} evidence={fixture?.evidence}/> : <Empty title={taskParam ? 'Task Not Found' : 'No Work Yet'}>{taskParam ? 'Select a task in this project.' : 'Start a task to delegate work from the current base.'}</Empty>)}
  </section>}
 </div>;
}

function ProjectRules({project, tasks, task, busy, error, act, readOnly, fixture, requirements}: {
 project: Project;
 tasks: Task[];
 task?: Task;
 busy: boolean;
 error: unknown;
 act: <T>(path: string, body?: unknown) => Promise<T | undefined>;
 readOnly: boolean;
 fixture: boolean;
 requirements?: RequirementData;
}) {
 const [review, setReview] = useState<PreparedDecision>();
 const [detailsOpen, setDetailsOpen] = useState(false);
 const opener = useRef<HTMLElement | null>(null);
 const navigate = useNavigate();
 const contract = project.contract;
 const taskId = task?.id;
 const scope = '/projects/' + encodeURIComponent(project.id);
 const dockerScope = !fixture && ['approved', 'needs-approval'].includes(contract.status);
 const readiness = useQuery({
  queryKey: ['project-readiness', project.id, project.baseRevision, contract.digest],
  queryFn: () => request<unknown>(scope + '/readiness'),
  enabled: dockerScope && !!contract.digest && !readOnly && detailsOpen,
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
  : !contract.digest ? 'The rules digest is unavailable. Inspect the project rules again.'
  : readiness.isError ? 'Readiness is unavailable. Check again when Mentat is available.'
  : readiness.isFetching ? 'Checking the current project rules…'
  : current?.detail ?? 'Readiness did not match the current project rules. Check again.';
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
 // What changed since the last approval, when there was one. Without a comparison the status says only that approval is needed.
 const changes = useContractChanges(project, contract.status === 'needs-approval' && !fixture);
 const delta = changes.data?.delta;
 const changeCount = delta ? ruleChanges(delta).length : 0;
 const status = {
  approved: 'These rules are approved.',
  'needs-approval': delta === null ? 'These rules have not been approved yet.'
   : changeCount ? `${changeCount === 1 ? '1 rule' : `${changeCount} rules`} changed since you last approved.`
   : delta ? 'These rules changed since you last approved.' : 'These rules need your approval.',
  unconfigured: 'There are no project rules yet.',
  error: 'The project rules could not be read.',
 }[contract.status];
 const approveAction = contract.status === 'needs-approval' && !unknown && <button className="button primary" disabled={busy || readOnly} onClick={async event => {
    opener.current = event.currentTarget;
    await prepareApproval();
   }}>Approve Project Rules</button>;
 const baselineAction = inFlight && dockerScope ? <Link className="button primary" to={projectHref(project.id, 'task', inFlight.id)}>View Baseline Verification</Link>
  : (dockerScope || project.demo || !taskId && contract.status === 'approved') && <button
   className={'button ' + (dockerScope && contract.status === 'approved' ? 'primary' : 'secondary')}
   disabled={busy || readOnly || contract.status !== 'approved' || (dockerScope && !ready)} onClick={async () => {
    const result = await act<{id: string}>(scope + '/baseline', dockerScope ? {base: project.baseRevision, digest: contract.digest} : undefined);
    if (result) navigate(projectHref(project.id, 'task', result.id));
   }}>Verify Baseline</button>;
 return <>
  <div className="console-contract-actions">
   <p role="status">{status}</p>
   {approveAction}
  </div>
  {contract.detail && <p className="notice">{contract.detail}</p>}
  {unknown && <div className="notice"><strong>Approval Unconfirmed</strong><p>Duke sent this approval, but Mentat did not confirm whether it was recorded. Check Decision asks Mentat&rsquo;s journal. It does not approve again; a new review is available once the outcome is known.</p><button className="button secondary" disabled={busy || readOnly} onClick={() => void act('/decisions/reconcile', {requestId: unknown.requestId})}>Check Decision</button></div>}
  {contract.status === 'unconfigured' && <section className="contract-unconfigured">
   <p>Draft claims from committed OpenSpec specs, or add <code>.mentat/contract.json</code> and commit.</p>
   <OpenSpecDraft project={project} primary readOnly={readOnly}/>
  </section>}
  {contract.status === 'needs-approval' && !fixture && <ContractChanges project={project}/>}
  <section aria-labelledby="rules-title">
   <h2 id="rules-title">Rules</h2>
   <ContractClaims claims={contract.claims} links={{evidence: projectHref(project.id, 'task', taskId, fixture)}}/>
  </section>
  <details className="console-disclosure">
   <summary>Draft Rules from OpenSpec</summary>
   <p>Requirements are edited in the Audit rules step, next to the trial run that checks them.</p>
   <p><Link to={projectHref(project.id, 'audit', undefined, fixture, 'rules')}>Open Audit Rules</Link></p>
   {contract.status !== 'unconfigured' && <OpenSpecDraft project={project} primary={false} readOnly={readOnly}/>}
  </details>
  <details className="console-disclosure" onToggle={event => setDetailsOpen(event.currentTarget.open)}>
   <summary>Details</summary>
   <dl className="review-scope">
    <div><dt>Repository</dt><dd>{project.path}</dd></div>
    <div><dt>Branch</dt><dd>{project.branch || 'Unavailable'}</dd></div>
    <div><dt>Base Revision</dt><dd>{project.baseRevision}</dd></div>
    {contract.digest && <div><dt>Rules Digest</dt><dd>{contract.digest}</dd></div>}
    {contract.approvedSource && <div><dt>Approved By</dt><dd>{contract.approvedSource}</dd></div>}
   </dl>
   {dockerScope ? <section className="console-baseline" aria-labelledby="baseline-title">
    <div className="console-baseline-heading">
     <div className="console-baseline-title">
      <h2 id="baseline-title">Baseline Verification</h2>
      <span>Docker</span>
     </div>
     <span className="console-baseline-approval">{contract.status === 'approved' ? 'Rules Approved' : 'Approval Required'}</span>
     <p>Run Mentat checks on the committed base without starting a coding task.</p>
    </div>
    <div className="console-baseline-readiness" role="status">
     <strong data-status={readinessStatus}>Mentat Readiness: {{ unknown: 'Unknown', checking: 'Checking', blocked: 'Blocked', ready: 'Ready' }[readinessStatus]}</strong>
     <p>{readinessDetail}</p>
    </div>
    <div className="console-contract-actions">
     {baselineAction}
     <button className="button secondary" disabled={readOnly || !contract.digest} aria-disabled={readiness.isFetching || undefined} onClick={() => {
      if (!readiness.isFetching) void readiness.refetch();
     }}>Check Again</button>
    </div>
   </section> : <div className="console-contract-actions">
    <span>Docker</span>
    {baselineAction}
   </div>}
   {contract.claims.length > 0 && <section aria-labelledby="rule-ids-title">
    <h2 id="rule-ids-title">Rule Identifiers</h2>
    <ClaimIdentifiers claims={contract.claims}/>
   </section>}
   {detailsOpen && !fixture && contract.status !== 'unconfigured' && <ClaimsSpec project={project} readOnly={readOnly}/>}
   {detailsOpen && <section aria-labelledby="recorded-requirements-title">
    <h2 id="recorded-requirements-title">Recorded Requirements</h2>
    <ProjectRequirements key={project.baseRevision} project={project} task={task} fixture={requirements}/>
   </section>}
  </details>
  {review && <DecisionDialog review={review} error={error} returnFocus={opener.current} close={() => setReview(undefined)}
   summary={<>
    <p>{project.name} has {contract.claims.length === 1 ? '1 rule' : `${contract.claims.length} rules`}.</p>
    {delta === null ? <p>This is the first approval for this repository.</p> : delta && <RuleChangeList delta={delta}/>}
    {contract.detail && <p className="notice">{contract.detail}</p>}
   </>}
   unavailable={reviewCurrent() ? undefined : 'This review no longer matches the current scope. Close it and approve again.'}
   confirm={async () => {
    if (!reviewCurrent()) return;
    const result = await act('/decisions/commit', {requestId: review.requestId, token: review.token});
    if (result !== undefined) setReview(undefined);
   }}/>}
 </>;
}

// Audit (Private Copy, Rules, Run, Results) and Blind Test. Gate A (scope approval) and Gate B (rule decision) reviews open here.
function ExchangeViews({view, page, project, href, busy, error, act, readOnly}: {
 view: View;
 page: AuditPage;
 project: Project;
 href: (page: AuditPage) => string;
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
 // Gate B (rule.decision) prepares here and opens its review step. Intent answers are recorded in Results without one.
 const decideRule = async (decision: RuleDecisionRequest) => {
  const result = await act<PreparedDecision>('/decisions/prepare', {kind: 'rule.decision', ...decision});
  if (result && 'token' in result) setAuditReview(result);
 };
 const noAuditCopy = <Empty title="No Private Copy Yet">Create one on <Link to={href('copy')}>Private Copy</Link> first, then return here.</Empty>;
 const body = view === 'audit' && page === 'copy' ? <WorkspaceView project={project} readOnly={readOnly}/>
  : view === 'audit' && page === 'rules' ? <>
   {unknownScope && <div className="notice"><strong>Approval Unconfirmed</strong><p>Duke sent this scope approval, but Mentat did not confirm whether it was recorded. Check Decision asks Mentat&rsquo;s journal. It does not approve again; a new review is available once the outcome is known.</p><button className="button secondary" disabled={busy || readOnly} onClick={() => void act('/decisions/reconcile', {requestId: unknownScope.requestId})}>Check Decision</button></div>}
   <ScopeView project={project} readOnly={readOnly} onReviewScope={reviewScope}/>
  </>
  : workspace.isError ? <>
   <ErrorNotice error={workspace.error}/>
   <button className="button secondary" onClick={() => void workspace.refetch()}>Retry Loading Private Copy</button>
  </>
  : !workspace.data ? <p className="page-description" role="status">Checking the Private Copy…</p>
  : !workspaceId ? noAuditCopy
  : scope.isError ? <>
   <ErrorNotice error={scope.error}/>
   <button className="button secondary" onClick={() => void scope.refetch()}>Retry Loading Rules</button>
  </>
  : scope.isPending ? <p className="page-description" role="status">Loading the rules…</p>
  : view === 'cohort' ? <Cohort workspaceId={workspaceId} approved={scopeData?.approval.status === 'approved'} readOnly={readOnly}/>
  : page === 'results' ? (!campaignId ? <Empty title="No Results Yet">Approve Scope before auditing.</Empty>
   : campaign.isError ? <>
    <ErrorNotice error={campaign.error}/>
    <button className="button secondary" onClick={() => void campaign.refetch()}>Retry Loading Results</button>
   </>
   : !campaign.data ? <p className="page-description" role="status">Loading results…</p>
   : <>
    <ResultsView workspaceId={workspaceId} campaign={campaign.data} readOnly={readOnly} busy={busy} onDecideRule={decideRule} onRunAgain={() => navigate(href('run'))}/>
    <EvidenceExport campaignId={campaignId} disabled={readOnly}/>
   </>)
  : <>
   {campaign.isError && <ErrorNotice error={campaign.error}/>}
   <RunView workspaceId={workspaceId} approved={scopeData?.approval.status === 'approved'} hasResults={!!campaign.data?.runs.some(run => run.status === 'completed')} rules={scopeData?.manifest?.obligations.length ?? 0} readOnly={readOnly} href={href}/>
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
    const {auditId} = auditReview.subject as RuleDecisionSubject;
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
