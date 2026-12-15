import { useState, useEffect, useRef, lazy, Suspense, type CSSProperties, type FormEvent } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';
import { Link, useNavigate, useParams } from 'react-router-dom';
import type { AuditBudget, AuditDetail, AuditListItem, CasView, Snapshot } from '@hypertrial/contracts';
import { getAudit, getCas, listAudits, RequestError, runAudit, setAuditBudget } from './api';
import { useAuditActions } from './audit-actions';
import { auditStatusText, auditTone, canDeleteAudit, formatDate, isEditedSpecification, isRunningStatus, money, parseBudget, runningAuditOf, statusSentence, type BudgetForm } from './audit-model';
import AuditChat from './AuditChat';
import AuditRunning from './AuditRunning';
import CasReview from './CasReview';
import DeleteAuditDialog from './DeleteAudit';
import ReportView from './ReportView';
import RunningAuditNote, { runningNoteId } from './RunningAuditNote';
import Stepper from './Stepper';
import { projectHref } from './ProjectPanel';
import { closeActionMenu, Dialog, Empty, ErrorNotice, Status } from './ui';

import { Copy, MessageSquare, MoreHorizontal, X } from 'lucide-react';
import { Resizer, useWorkspace, WorkspaceContext } from './workspace';

const ReportWorkspace = lazy(() => import('./ReportWorkspace'));

// The audit page: its header and stage, then the view for its state. The running view, the specification, a hold or interruption
// with its one action, and the report once the audit reaches it.
export default function AuditPage({ data }: { data: Snapshot }) {
  const { id, auditId } = useParams();
  const workspace = useWorkspace();
  const { review, settings } = workspace;
  const [chat, setChat] = useState<string>();
  const [width, setWidth] = useState(settings.inspectorWidth ?? 360);
  const [small, setSmall] = useState(() => matchMedia('(max-width: 1099px)').matches);
  const chatTrigger = useRef<HTMLButtonElement>(null);
  const inspector = useRef<HTMLElement>(null);
  useEffect(() => {
    const media = matchMedia('(max-width: 1099px)');
    const update = () => setSmall(media.matches);
    media.addEventListener('change', update);
    return () => media.removeEventListener('change', update);
  }, []);
  useEffect(() => { if (chat !== undefined) inspector.current?.focus(); }, [chat !== undefined, small]);
  const navigate = useNavigate();
  const project = data.projects.find(item => item.id === id);
  const detail = useQuery({
    queryKey: ['audit', auditId],
    queryFn: () => getAudit(auditId!),
    enabled: !!auditId,
    // Progress is polled only while a run is live; the revision stream refetches the audit at every other change.
    refetchInterval: query => (query.state.data?.meter.running ? 2000 : false),
  });
  // The shared audit list gives the audit's number and whether Cancel stopped it, and tells whether another audit runs.
  const list = useQuery({ queryKey: ['audits'], queryFn: listAudits });
  const summary = list.data?.audits.find(item => item.id === auditId);
  const [deleting, setDeleting] = useState(false);
  const otherProject = !!detail.data && !!project && detail.data.repo !== project.path;
  const audit = detail.data && project && !otherProject ? detail.data : undefined;
  const needsSpecification = !!audit && (audit.status === 'awaiting_cas_approval' || audit.status === 'held' || audit.status === 'drafting_cas');
  const cas = useQuery({ queryKey: ['cas', auditId], queryFn: () => getCas(auditId!), enabled: needsSpecification });
  if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Home</Link></Empty>;
  if (otherProject || (detail.error instanceof RequestError && detail.error.status === 404)) return <Empty title="Audit Not Found"><Link to={projectHref(project.id)}>Return to the Project</Link></Empty>;
  if (!audit) return <div className="page"><div className="page-body">{detail.error ? <ErrorNotice error={detail.error} retry={() => void detail.refetch()}/> : <p className="page-description" role="status">Loading audit…</p>}</div></div>;
  // A specification edited by a person leaves the audit drafting, with nothing running; it is checked again from its review.
  // A preparation is a run, so it shows the running view whatever the audit's status says.
  const editing = (!!audit.needsRecheck || isEditedSpecification(audit, cas.data)) && !audit.preparing;
  const running = (!!audit.preparing || isRunningStatus(audit.status)) && !editing;
  const specification = audit.status === 'awaiting_cas_approval' || editing;
  const state = { status: audit.status, needsRecheck: audit.needsRecheck, stoppedByUser: summary?.stoppedByUser, preparing: audit.preparing };
  // Another audit holds the one run at a time: this audit's Resume and Run actions wait for it.
  const other = runningAuditOf(list.data?.audits ?? [], audit.id);
  const published = audit.status === 'published';
  const report = published || audit.status === 'awaiting_review';
  const canChat = !running && (specification || audit.status === 'held' || report);
  const panelOpen = canChat && review && chat !== undefined;
  const closeChat = () => { setChat(undefined); chatTrigger.current?.focus(); };
  const thread = canChat && <AuditChat audit={audit} context={chat} clearContext={() => setChat('')} onClaimOpen={small ? closeChat : undefined} editable={specification || (audit.status === 'held' && audit.holdAction === 'edit_specification')}/>;
  const remove = summary && canDeleteAudit(state) && <button className="button ghost danger" onClick={event => { closeActionMenu(event.currentTarget); setDeleting(true); }}>Delete Audit</button>;
  const status = <Status value={auditTone(state)} label={auditStatusText(state)}/>;
  const title = summary ? `Audit ${summary.number}` : 'Audit';
  return <WorkspaceContext.Provider value={{ ...workspace, ask: setChat }}>
    <div className={review ? 'page audit-workspace' : 'page'}>
      {review ? <header className="audit-toolbar">
        <h1>{title}</h1>
        {status}
        <Revision revision={audit.revision}/>
        <span className="audit-date">{formatDate(audit.created)}</span>
        {canChat && <button ref={chatTrigger} className="button secondary chat-trigger" aria-expanded={panelOpen} onClick={() => setChat(panelOpen ? undefined : '')}><MessageSquare size={16}/>Chat</button>}
        <details className="audit-menu"><summary aria-label="Audit Details"><MoreHorizontal size={20}/></summary>
          <div><p>{audit.model} · {money(audit.meter.spentDollars)} of {money(audit.budget.dollars)}</p>
            {audit.prior && <p>Based on <Link to={`${projectHref(project.id)}/audits/${encodeURIComponent(audit.prior.auditId)}`}><code>{audit.prior.revision.slice(0, 7)}</code></Link></p>}
            {!running && <Stepper audit={audit}/>}
            {remove}
          </div>
        </details>
      </header> : <header className="page-header">
        <h1 className="audit-title"><Link to={projectHref(project.id)}>{project.name}</Link> / {title}</h1>
        <p className="audit-label"><code>{audit.revision.slice(0, 7)}</code> · {formatDate(audit.created)} {status}</p>
        {audit.prior && <p className="audit-label">Based on the audit of <code>{audit.prior.revision.slice(0, 7)}</code></p>}
      </header>}
      {(!review || running) && <Stepper audit={audit}/>}
      <div className="audit-panes" data-chat={panelOpen && !small} style={{ '--inspector-width': width + 'px' } as CSSProperties}>
        <div className="page-body">
          <ErrorNotice error={detail.error ?? list.error}/>
          {other && <RunningAuditNote audit={other} projects={data.projects}/>}
          {running && <AuditRunning audit={audit}/>}
          {!running && audit.status === 'held' && <HeldView audit={audit} projectId={project.id} cas={cas.data} stopped={!!summary?.stoppedByUser} busy={other}/>}
          {!running && audit.status === 'interrupted' && <InterruptedView audit={audit} busy={other}/>}
          {!running && audit.status === 'incomplete' && <IncompleteView audit={audit} projectId={project.id}/>}
          {specification && cas.data && <CasReview audit={audit} cas={cas.data} editable busy={!!other}/>}
          {specification && !cas.data && (cas.error ? <ErrorNotice error={cas.error} retry={() => void cas.refetch()}/> : <p role="status">Loading specification…</p>)}
          {report && (review ? <Suspense fallback={<p role="status">Loading report…</p>}><ReportWorkspace key={audit.report?.digest} audit={audit} published={published}/></Suspense> : <ReportView audit={audit} published={published}/>)}
          {!review && <>{thread}{remove && <div className="section-actions audit-footer">{remove}</div>}</>}
          {deleting && summary && <DeleteAuditDialog audit={summary} close={() => setDeleting(false)} deleted={() => navigate(projectHref(project.id))}/>}
        </div>
        {panelOpen && (small ? <Dialog title="Audit Chat" close={closeChat}>{thread}</Dialog> : <>
          <Resizer side="inspectorWidth" value={width} resize={setWidth}/>
          <aside className="chat-inspector" tabIndex={-1} ref={inspector} aria-label="Audit chat" onKeyDown={e => { if (e.key === 'Escape' && !document.querySelector('dialog[open]')) closeChat(); }}>
            <button className="icon-button" aria-label="Close Chat" onClick={closeChat}><X size={17}/></button>
            {thread}
          </aside>
        </>)}
      </div>
    </div>
  </WorkspaceContext.Provider>;
}

function Revision({ revision }: { revision: string }) {
  const [copied, setCopied] = useState(false);
  const [failed, setFailed] = useState(false);
  return <button className="revision-copy" title={revision} aria-label={`Copy Revision ${failed ? revision : revision.slice(0, 8)}${copied ? " Copied" : ""}`} onClick={() => {
    if (!navigator.clipboard) { setFailed(true); return; }
    navigator.clipboard.writeText(revision).then(() => { setCopied(true); setTimeout(() => setCopied(false), 1800); }, () => setFailed(true));
  }}><code>{failed ? revision : revision.slice(0, 8)}</code><Copy size={14}/><span role="status">{copied && 'Copied'}</span></button>;
}

// The engine's own reason is shown beneath Duke's sentence, as detail only.
const reasonLine = (audit: AuditDetail) => audit.holdReason ? <small className="claim-meta">{audit.holdReason}</small> : null;
// The last run that Hypertrial refused or failed, until a run starts.
const runErrorLine = (audit: AuditDetail) => audit.runError ? <p className="notice" role="alert">The last run failed: {audit.runError}</p> : null;
// A control disabled because another audit holds the run names that audit's note.
const busyNote = (busy: AuditListItem | undefined) => busy ? runningNoteId(busy.id) : undefined;

function InterruptedView({ audit, busy }: { audit: AuditDetail; busy?: AuditListItem }) {
  const { run } = useAuditActions(audit.id);
  return <section className="audit-section" aria-labelledby="state-title">
    <h2 id="state-title">Interrupted</h2>
    <p className="audit-status">{statusSentence(audit)}</p>
    {reasonLine(audit)}
    {runErrorLine(audit)}
    <div className="section-actions"><button className="button primary" disabled={run.isPending || !!busy} aria-describedby={busyNote(busy)} onClick={() => run.mutate()}>Resume Audit</button></div>
    <ErrorNotice error={run.error}/>
  </section>;
}

// The audit ended before it finished: the way forward is a new audit with the scope corrected.
function IncompleteView({ audit, projectId }: { audit: AuditDetail; projectId: string }) {
  return <section className="audit-section" aria-labelledby="state-title">
    <h2 id="state-title">Incomplete</h2>
    <p className="audit-status">{statusSentence(audit)}</p>
    {reasonLine(audit)}
    <div className="section-actions"><Link className="button primary" to={`${projectHref(projectId)}/audits/new`}>Start New Audit</Link></div>
  </section>;
}

// A hold shows the one action Hypertrial named for it. Editing opens the specification inline. A stopped audit reads as Stopped.
export function exhaustedLimits(audit: AuditDetail, budget = audit.budget) {
  const { spentDollars, elapsedSeconds, rounds, resumeFrom } = audit.meter;
  const fields: [keyof BudgetForm, number, string][] = [
    ['wallClockSeconds', elapsedSeconds, 'Time in seconds'], ['dollars', spentDollars, 'Dollar budget'],
  ];
  // Match Core's phase-specific round gate. Finishing the previous loop at its cap is allowed.
  if (resumeFrom === 'verifying') fields.unshift(['ivlRounds', rounds.ivl, 'Verification rounds']);
  // Once verification has used a round, a specification phase counts as a re-entry.
  if (resumeFrom === 'drafting_cas' || resumeFrom === 'deriving_fas') fields.unshift(['sclRounds', rounds.ivl > 0 ? rounds.reentry : resumeFrom === 'drafting_cas' ? rounds.cas : rounds.fas, 'Specification rounds']);
  return fields.filter(([key, used]) => used >= budget[key]);
}

function HeldView({ audit, projectId, cas, stopped, busy }: { audit: AuditDetail; projectId: string; cas?: CasView; stopped: boolean; busy?: AuditListItem }) {
  const { run } = useAuditActions(audit.id);
  const [raising, setRaising] = useState(false);
  const [editing, setEditing] = useState(false);
  const action = audit.holdAction;
  return <section className="audit-section" aria-labelledby="state-title">
    <h2 id="state-title">{stopped ? 'Stopped' : 'Held'}</h2>
    <p className="audit-status">{statusSentence(audit)}</p>
    {reasonLine(audit)}
    {runErrorLine(audit)}
    {action === 'raise_budget' && <div className="limit-notice">
      {exhaustedLimits(audit).map(([field, used, label]) => <p key={field}><strong>{label} exhausted</strong> · {used} of {audit.budget[field]} used</p>)}
      <p>{money(audit.meter.spentDollars)} of {money(audit.budget.dollars)} spent · {Math.round(audit.meter.elapsedSeconds)} of {audit.budget.wallClockSeconds} seconds used</p>
    </div>}
    <div className="section-actions">
      {action === 'raise_budget' && <button className="button primary" disabled={!!busy} aria-describedby={busyNote(busy)} onClick={() => setRaising(true)}>Raise Budget</button>}
      {action === 'resume' && <button className="button primary" disabled={run.isPending || !!busy} aria-describedby={busyNote(busy)} onClick={() => run.mutate()}>Resume Audit</button>}
      {action === 'edit_specification' && <button className="button primary" onClick={() => setEditing(true)}>Edit Specification</button>}
      {action === 'new_audit' && <Link className="button primary" to={`${projectHref(projectId)}/audits/new`}>Start New Audit</Link>}
      {action === 'open_settings' && <Link className="button primary" to="/settings">Open Settings</Link>}
      {action === 'open_settings' && <button className="button" disabled={run.isPending || !!busy} aria-describedby={busyNote(busy)} onClick={() => run.mutate()}>Resume Audit</button>}
    </div>
    <ErrorNotice error={run.error}/>
    {editing && cas && <CasReview audit={audit} cas={cas} editable busy={!!busy}/>}
    {raising && <RaiseBudgetDialog audit={audit} close={() => setRaising(false)}/>}
  </section>;
}

// The budget is raised with PUT budget, then the audit resumes. A limit below what is already spent is refused here.
// Hypertrial refuses a budget change while a run holds the lock, so Raise Budget is offered only for a held audit.
function RaiseBudgetDialog({ audit, close }: { audit: AuditDetail; close: () => void }) {
  const { refresh } = useAuditActions(audit.id);
  const [form, setForm] = useState<BudgetForm>({
    dollars: String(audit.budget.dollars),
    wallClockSeconds: String(audit.budget.wallClockSeconds),
    sclRounds: String(audit.budget.sclRounds),
    ivlRounds: String(audit.budget.ivlRounds),
  });
  const [problem, setProblem] = useState<string>();
  const save = useMutation({
    mutationFn: async (budget: AuditBudget) => {
      await setAuditBudget(audit.id, budget);
      await runAudit(audit.id);
    },
    onSuccess: () => { void refresh(); close(); },
    onError: () => void refresh(),
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const parsed = parseBudget(form, audit.meter.spentDollars);
    if (parsed.error || !parsed.budget) { setProblem(parsed.error); return; }
    const budget = parsed.budget;
    const lowered = fields.find(([key]) => budget[key] < audit.budget[key]);
    if (lowered) { setProblem(`Keep or increase ${lowered[1]} from ${audit.budget[lowered[0]]}.`); return; }
    const exhausted = exhaustedLimits(audit, budget);
    if (exhausted.length) { setProblem(`Raise the limit for ${exhausted[0][2].toLowerCase()} above ${exhausted[0][1]}.`); return; }
    setProblem(undefined);
    save.mutate(parsed.budget);
  };
  const fields: [keyof BudgetForm, string][] = [['dollars', 'Dollar Budget'], ['wallClockSeconds', 'Time Limit (Seconds)'], ['sclRounds', 'Specification Rounds'], ['ivlRounds', 'Verification Rounds']];
  const focus = exhaustedLimits(audit)[0]?.[0] ?? 'dollars';
  return <Dialog title="Raise Budget" close={close} locked={save.isPending}>
    <p className="dialog-copy">{money(audit.meter.spentDollars)} is already spent. The audit resumes with the new limits.</p>
    <form onSubmit={submit}>
      <div className="form-grid">
        {fields.map(([key, label]) => <label key={key}>{label}<input type="number" data-autofocus={key === focus ? true : undefined} min="0" step={key === 'dollars' ? '0.01' : '1'} value={form[key]} onChange={event => setForm({ ...form, [key]: event.target.value })}/></label>)}
      </div>
      <ErrorNotice error={problem ?? save.error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={save.isPending}>Cancel</button>
        <button className="button primary" disabled={save.isPending}>Save and Resume</button>
      </div>
    </form>
  </Dialog>;
}
