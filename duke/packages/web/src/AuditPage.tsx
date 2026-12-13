import { useState, type FormEvent } from 'react';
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
import { Dialog, Empty, ErrorNotice, Status } from './ui';

// The audit page: its header and stage, then the view for its state. The running view, the specification, a hold or interruption
// with its one action, and the report once the audit reaches it.
export default function AuditPage({ data }: { data: Snapshot }) {
  const { id, auditId } = useParams();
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
  if (!audit) return <div className="page"><div className="page-body">{detail.error ? <ErrorNotice error={detail.error}/> : <p className="page-description" role="status">Loading audit…</p>}</div></div>;
  // A specification edited by a person leaves the audit drafting, with nothing running; it is checked again from its review.
  // A preparation is a run, so it shows the running view whatever the audit's status says.
  const editing = isEditedSpecification(audit, cas.data) && !audit.preparing;
  const running = (!!audit.preparing || isRunningStatus(audit.status)) && !editing;
  const specification = audit.status === 'awaiting_cas_approval' || editing;
  const state = { status: audit.status, stoppedByUser: summary?.stoppedByUser, preparing: audit.preparing };
  // Another audit holds the one run at a time: this audit's Resume and Run actions wait for it.
  const other = runningAuditOf(list.data?.audits ?? [], audit.id);
  // A proposed change from chat is offered only where the specification can be edited: its approval, an edited draft, or a hold's Edit Specification.
  return <div className="page">
    <header className="page-header">
      <h1 className="audit-title"><Link to={projectHref(project.id)}>{project.name}</Link> / {summary ? `Audit ${summary.number}` : 'Audit'}</h1>
      <p className="audit-label"><code>{audit.revision.slice(0, 7)}</code> · {formatDate(audit.created)} <Status value={auditTone(state)} label={auditStatusText(state)}/></p>
      {audit.prior && <p className="audit-label">Based on the audit of <code>{audit.prior.revision.slice(0, 7)}</code></p>}
    </header>
    <Stepper audit={audit}/>
    <div className="page-body">
      {other && <RunningAuditNote audit={other} projects={data.projects}/>}
      {running && <AuditRunning audit={audit}/>}
      {!running && audit.status === 'held' && <HeldView audit={audit} projectId={project.id} cas={cas.data} stopped={!!summary?.stoppedByUser} busy={other}/>}
      {!running && audit.status === 'interrupted' && <InterruptedView audit={audit} busy={other}/>}
      {!running && audit.status === 'incomplete' && <IncompleteView audit={audit} projectId={project.id}/>}
      {specification && cas.data && <CasReview audit={audit} cas={cas.data} editable/>}
      {specification && !cas.data && <ErrorNotice error={cas.error}/>}
      {(audit.status === 'awaiting_review' || audit.status === 'published') && <ReportView audit={audit} published={audit.status === 'published'}/>}
      {!running && (specification || audit.status === 'held' || audit.status === 'awaiting_review' || audit.status === 'published') && <AuditChat audit={audit} editable={specification || (audit.status === 'held' && audit.holdAction === 'edit_specification')}/>}
      {summary && canDeleteAudit(state) && <div className="section-actions audit-footer"><button className="button ghost danger" onClick={() => setDeleting(true)}>Delete Audit</button></div>}
      {deleting && summary && <DeleteAuditDialog audit={summary} close={() => setDeleting(false)} deleted={() => navigate(projectHref(project.id))}/>}
    </div>
  </div>;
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
    <div className="section-actions">
      {action === 'raise_budget' && <button className="button primary" disabled={!!busy} aria-describedby={busyNote(busy)} onClick={() => setRaising(true)}>Raise Budget</button>}
      {action === 'resume' && <button className="button primary" disabled={run.isPending || !!busy} aria-describedby={busyNote(busy)} onClick={() => run.mutate()}>Resume Audit</button>}
      {action === 'edit_specification' && <button className="button primary" onClick={() => setEditing(true)}>Edit Specification</button>}
      {action === 'new_audit' && <Link className="button primary" to={`${projectHref(projectId)}/audits/new`}>Start New Audit</Link>}
      {action === 'open_settings' && <Link className="button primary" to="/settings">Open Settings</Link>}
      {action === 'open_settings' && <button className="button" disabled={run.isPending || !!busy} aria-describedby={busyNote(busy)} onClick={() => run.mutate()}>Resume Audit</button>}
    </div>
    <ErrorNotice error={run.error}/>
    {editing && cas && <CasReview audit={audit} cas={cas} editable/>}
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
    setProblem(undefined);
    save.mutate(parsed.budget);
  };
  const fields: [keyof BudgetForm, string][] = [['dollars', 'Dollar Budget'], ['wallClockSeconds', 'Time Limit (Seconds)'], ['sclRounds', 'Specification Rounds'], ['ivlRounds', 'Verification Rounds']];
  return <Dialog title="Raise Budget" close={close} locked={save.isPending}>
    <p className="dialog-copy">{money(audit.meter.spentDollars)} is already spent. The audit resumes with the new limits.</p>
    <form onSubmit={submit}>
      <div className="form-grid">
        {fields.map(([key, label]) => <label key={key}>{label}<input type="number" min="0" step={key === 'dollars' ? '0.01' : '1'} value={form[key]} onChange={event => setForm({ ...form, [key]: event.target.value })}/></label>)}
      </div>
      <ErrorNotice error={problem ?? save.error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={save.isPending}>Cancel</button>
        <button className="button primary" disabled={save.isPending}>Save and Resume</button>
      </div>
    </form>
  </Dialog>;
}
