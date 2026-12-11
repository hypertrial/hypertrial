import { useState } from 'react';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams } from 'react-router-dom';
import type { Project, Snapshot } from '@hypertrial/contracts';
import { request } from './api';
import { Dialog, Empty, ErrorNotice } from './ui';

export function projectHref(id: string) { return '/projects/' + encodeURIComponent(id); }

// The project page: its header, Details, and the Audit section that the audit PRs fill.
export default function ProjectPanel({ data }: { data: Snapshot }) {
  const { id } = useParams();
  const project = data.projects.find(item => item.id === id);
  if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Needs You</Link></Empty>;
  return <div className="project-console">
    <header className="console-header">
      <div className="console-topline"><Link className="back-link" to="/">‹ Needs You</Link></div>
      <h1>{project.name}</h1>
      <details className="console-disclosure">
        <summary>Details</summary>
        <dl className="review-scope">
          <div><dt>Repository</dt><dd>{project.path}</dd></div>
          <div><dt>Branch</dt><dd>{project.branch || 'Unavailable'}</dd></div>
          <div><dt>Base Revision</dt><dd>{project.baseRevision}</dd></div>
        </dl>
        <RemoveRepository project={project}/>
      </details>
    </header>
    <div className="console-content">
      <section className="project-section" aria-labelledby="audit-title">
        <h2 id="audit-title">Audit</h2>
        <p className="page-description">Audits arrive in the next version.</p>
      </section>
    </div>
  </div>;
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
    <div className="section-actions"><button className="button secondary" onClick={() => setConfirm(true)}>Remove Repository</button></div>
    {confirm && <Dialog title="Remove Repository?" close={() => setConfirm(false)}>
      <p className="dialog-copy">Duke stops tracking {project.name}. The repository on disk is not changed.</p>
      <ErrorNotice error={remove.error}/>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus onClick={() => setConfirm(false)}>Cancel</button>
        <button className="button primary" disabled={remove.isPending} onClick={() => remove.mutate()}>Remove Repository</button>
      </div>
    </Dialog>}
  </>;
}
