import { useEffect, useRef, useState } from 'react';
import { useMutation, useQueryClient, type UseQueryResult } from '@tanstack/react-query';
import { Link, useNavigate } from 'react-router-dom';
import type { AuditListItem } from '@hypertrial/contracts';
import { cancelAudit, runAudit } from './api';
import { auditStatusText, auditTone, canDeleteAudit, canResumeAudit, countsSentence, formatDate, isRunningStatus, money } from './audit-model';
import DeleteAuditDialog from './DeleteAudit';
import { auditHref, projectHref } from './ProjectPanel';
import { runningNoteId } from './RunningAuditNote';
import { ErrorNotice, Status } from './ui';

// Once a specification is approved, a new revision of the repository can be audited from it.
const approvedStatuses: string[] = ['deriving_fas', 'verifying', 'awaiting_review', 'published'];

// The Audits section of a project, newest first. The whole row opens its audit; its actions are separate controls.
// busy is the audit that runs now, if any: while it runs, no other audit can be resumed.
export default function ProjectAudits({ projectId, audits, busy }: { projectId: string; audits: UseQueryResult<{ audits: AuditListItem[] }>; busy?: AuditListItem }) {
  const client = useQueryClient();
  const navigate = useNavigate();
  const [deleting, setDeleting] = useState<AuditListItem>();
  const headingRef = useRef<HTMLHeadingElement>(null);
  const focusHeading = useRef(false);
  const refresh = () => client.invalidateQueries({ queryKey: ['audits'] });
  // The dialog returns focus to the Delete button it was opened from. After a delete that button is removed, so focus moves to the heading once the dialog has closed.
  useEffect(() => { if (!deleting && focusHeading.current) { focusHeading.current = false; headingRef.current?.focus(); } }, [deleting]);
  const resume = useMutation({
    mutationFn: (audit: AuditListItem) => runAudit(audit.id),
    onSuccess: (_, audit) => navigate(auditHref(projectId, audit.id)),
    onSettled: () => void refresh(),
  });
  const stop = useMutation({ mutationFn: (audit: AuditListItem) => cancelAudit(audit.id), onSettled: () => void refresh() });
  const list = [...(audits.data?.audits ?? [])].sort((a, b) => b.number - a.number);
  return <section className="project-section" aria-labelledby="audit-title">
    <h2 id="audit-title" ref={headingRef} tabIndex={-1}>Audits</h2>
    <ErrorNotice error={audits.error}/>
    <ErrorNotice error={resume.error ?? stop.error}/>
    {audits.isPending && <p className="page-description" role="status">Loading audits…</p>}
    {audits.data && list.length === 0 && <div className="quiet-state"><div><strong>No Audits Yet</strong><p>Start an audit to check this repository against its specification.</p></div></div>}
    {list.length > 0 && <ul className="audit-list">
      {list.map(audit => <li className="audit-row" key={audit.id}>
        <div className="audit-main">
          <h3><Link className="row-link" to={auditHref(projectId, audit.id)}>{`Audit ${audit.number} · ${audit.revision.slice(0, 7)} · ${formatDate(audit.created)}`}</Link></h3>
          <div className="audit-meta">
            <Status value={auditTone(audit)} label={auditStatusText(audit)}/>
            {audit.counts && <span>{countsSentence(audit.counts)}</span>}
            <span>{money(audit.spentDollars)} spent</span>
          </div>
        </div>
        <div className="audit-actions">
          {canResumeAudit(audit) && <button className="button secondary" disabled={resume.isPending || (!!busy && busy.id !== audit.id)} aria-describedby={busy && busy.id !== audit.id ? runningNoteId(busy.id) : undefined} onClick={() => resume.mutate(audit)}>Resume</button>}
          {isRunningStatus(audit.status) && !audit.preparing && <button className="button secondary" disabled={stop.isPending} onClick={() => stop.mutate(audit)}>Stop</button>}
          {approvedStatuses.includes(audit.status) && <Link className="button secondary" to={`${projectHref(projectId)}/audits/new?prior=${encodeURIComponent(audit.id)}`}>Audit a New Revision</Link>}
          {canDeleteAudit(audit) && <button className="button ghost danger" onClick={() => setDeleting(audit)}>Delete</button>}
        </div>
      </li>)}
    </ul>}
    {deleting && <DeleteAuditDialog audit={deleting} close={() => setDeleting(undefined)} deleted={() => { focusHeading.current = true; setDeleting(undefined); }}/>}
  </section>;
}
