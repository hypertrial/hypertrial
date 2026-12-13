import { useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams } from 'react-router-dom';
import type { Project, Snapshot } from '@hypertrial/contracts';
import { listAudits, listProjectAudits, renameProject, request } from './api';
import { runningAuditOf, spendAcross } from './audit-model';
import ProjectAudits from './ProjectAudits';
import RunningAuditNote, { runningNoteId } from './RunningAuditNote';
import { Dialog, Empty, ErrorNotice } from './ui';
import { useWorkspace } from './workspace';
import './workflow-review.css';

export function projectHref(id: string) { return '/projects/' + encodeURIComponent(id); }
export function auditHref(projectId: string, auditId: string) { return `${projectHref(projectId)}/audits/${encodeURIComponent(auditId)}`; }

// The project page: its name and spend, Start Audit, Details, and the list of its audits.
export default function ProjectPanel({ data }: { data: Snapshot }) {
  const { review } = useWorkspace();
  const { id } = useParams();
  const project = data.projects.find(item => item.id === id);
  const audits = useQuery({ queryKey: ['audits', id], queryFn: () => listProjectAudits(id!), enabled: !!project });
  // Hypertrial runs one audit at a time, so the running audit is looked up across every project.
  const everyAudit = useQuery({ queryKey: ['audits'], queryFn: listAudits, enabled: !!project });
  const busy = runningAuditOf(everyAudit.data?.audits ?? []);
  if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Home</Link></Empty>;
  return <div className={`page ${review ? "workflow-review workflow-project" : ""}`}>
    <header className="page-header">
      <div className="page-topline"><Link className="back-link" to="/">{review ? '‹ Inbox' : '‹ Home'}</Link></div>
      <div className="page-title-row">
        <div>{review && <p className="workflow-eyebrow">Project</p>}<h1>{project.name}</h1></div>
        {busy ? <button className="button primary" disabled aria-describedby={runningNoteId(busy.id)}>Start Audit</button> : <Link className="button primary" to={`${projectHref(project.id)}/audits/new`}>Start Audit</Link>}
      </div>
      {busy && <RunningAuditNote audit={busy} projects={data.projects}/>}
      {audits.data && <p className="page-description">Total spent: {spendAcross(audits.data.audits)}</p>}
      <details className="project-details">
        <summary>Details</summary>
        <dl className="review-scope">
          <div><dt>Repository</dt><dd>{project.path}</dd></div>
          <div><dt>Branch</dt><dd>{project.branch || 'Unavailable'}</dd></div>
          <div><dt>Base Revision</dt><dd>{project.baseRevision}</dd></div>
        </dl>
        <div className="section-actions"><RenameProject project={project}/><RemoveRepository project={project}/></div>
      </details>
    </header>
    <ProjectAudits projectId={project.id} audits={audits} busy={busy}/>
  </div>;
}

// Renames the project in Duke only. The repository on disk keeps its name.
function RenameProject({ project }: { project: Project }) {
  const client = useQueryClient();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState(project.name);
  const rename = useMutation({
    mutationFn: (value: string) => renameProject(project.id, value),
    onSuccess: () => { void client.invalidateQueries({ queryKey: ['state'] }); setOpen(false); },
  });
  return <>
    <button className="button secondary" onClick={() => { rename.reset(); setName(project.name); setOpen(true); }}>Rename</button>
    {open && <Dialog title="Rename Project" close={() => setOpen(false)} locked={rename.isPending}>
      <form onSubmit={event => { event.preventDefault(); rename.mutate(name.trim()); }}>
        <label>Project Name<input data-autofocus value={name} onChange={event => setName(event.target.value)} required/></label>
        <ErrorNotice error={rename.error}/>
        <div className="dialog-actions">
          <button type="button" className="button secondary" onClick={() => setOpen(false)} disabled={rename.isPending}>Cancel</button>
          <button className="button primary" disabled={rename.isPending || !name.trim()}>Save Name</button>
        </div>
      </form>
    </Dialog>}
  </>;
}

// Removes Duke's record of the repository. The repository on disk is not changed.
function RemoveRepository({ project }: { project: Project }) {
  const client = useQueryClient();
  const navigate = useNavigate();
  const [confirm, setConfirm] = useState(false);
  const remove = useMutation({
    mutationFn: () => request<void>(`/projects/${encodeURIComponent(project.id)}`, { method: 'DELETE' }),
    onSuccess: () => { void client.invalidateQueries({ queryKey: ['state'] }); navigate('/'); },
  });
  return <>
    <button className="button secondary" onClick={() => { remove.reset(); setConfirm(true); }}>Remove Repository</button>
    {confirm && <Dialog title="Remove Repository?" locked={remove.isPending} close={() => setConfirm(false)}>
      <p className="dialog-copy">Hypertrial stops tracking {project.name}. The repository on disk is not changed.</p>
      <ErrorNotice error={remove.error}/>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus disabled={remove.isPending} onClick={() => setConfirm(false)}>Cancel</button>
        <button className="button destructive" disabled={remove.isPending} onClick={() => remove.mutate()}>{remove.isPending ? "Removing Repository…" : "Remove Repository"}</button>
      </div>
    </Dialog>}
  </>;
}
