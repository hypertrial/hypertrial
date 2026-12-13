import { useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient, type UseQueryResult } from '@tanstack/react-query';
import { Link, useNavigate } from 'react-router-dom';
import type { AuditListItem } from '@hypertrial/contracts';
import { cancelAudit, getAudit, runAudit } from './api';
import { auditStatusText, auditTone, canDeleteAudit, canResumeAudit, countsSentence, formatDate, isLiveAudit, money } from './audit-model';
import DeleteAuditDialog from './DeleteAudit';
import { auditHref, projectHref } from './ProjectPanel';
import { runningNoteId } from './RunningAuditNote';
import { closeActionMenu, ErrorNotice, Status } from './ui';
import { useWorkspace } from './workspace';

// Once a specification is approved, a new revision of the repository can be audited from it.
const approvedStatuses: string[] = ['deriving_fas', 'verifying', 'awaiting_review', 'published'];

// The Audits section of a project, newest first. The whole row opens its audit; its actions are separate controls.
// busy is the audit that runs now, if any: while it runs, no other audit can be resumed.
export default function ProjectAudits({ projectId, audits, busy }: { projectId: string; audits: UseQueryResult<{ audits: AuditListItem[] }>; busy?: AuditListItem }) {
  const { review } = useWorkspace();
  const [sort, setSort] = useState<'newest' | 'oldest' | 'spend'>('newest');
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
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
  const list = [...(audits.data?.audits ?? [])].sort((a, b) => sort === 'oldest' ? a.number - b.number : sort === 'spend' ? b.spentDollars - a.spentDollars || b.number - a.number : b.number - a.number);
  const published = list.filter(audit => audit.status === 'published').sort((a, b) => b.number - a.number);
  const compareTo = to || published[0]?.id || '';
  const target = useQuery({ queryKey: ['audit', compareTo], queryFn: () => getAudit(compareTo), enabled: review && published.length > 1 && !!compareTo });
  const prior = target.data?.prior?.auditId;
  const compareFrom = from || published.find(audit => audit.id === prior && audit.id !== compareTo)?.id || published[published.findIndex(audit => audit.id === compareTo) + 1]?.id || '';
  return <section className="project-section" aria-labelledby="audit-title">
    <div className="workflow-section-heading"><h2 id="audit-title" ref={headingRef} tabIndex={-1}>Audits</h2>
      {review && list.length > 1 && <label className="workflow-sort">Sort By <select value={sort} onChange={event => setSort(event.target.value as typeof sort)}><option value="newest">Newest</option><option value="oldest">Oldest</option><option value="spend">Most Spent</option></select></label>}
    </div>
    {review && published.length > 1 && <div className="workflow-compare"><div><strong>Compare Published Audits</strong><p>Inspect changes between two snapshots from this project.</p></div><div className="workflow-compare-controls"><label>From <select value={compareFrom} onChange={event => setFrom(event.target.value)}><option value="" disabled>Choose an Audit</option>{published.map(audit => <option key={audit.id} value={audit.id}>Audit {audit.number} · {audit.revision.slice(0, 7)}</option>)}</select></label><label>To <select value={compareTo} onChange={event => { setTo(event.target.value); setFrom(''); }}>{published.map(audit => <option key={audit.id} value={audit.id}>Audit {audit.number} · {audit.revision.slice(0, 7)}</option>)}</select></label>{compareFrom && compareFrom !== compareTo && !target.isPending ? <Link className="button secondary" to={`${projectHref(projectId)}/compare?from=${encodeURIComponent(compareFrom)}&to=${encodeURIComponent(compareTo)}`}>Compare</Link> : <button className="button secondary" disabled>Compare</button>}</div></div>}
    <ErrorNotice error={audits.error} retry={() => void audits.refetch()}/>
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
          {review && !audit.preparing && (audit.needsRecheck || audit.status === 'awaiting_cas_approval' || audit.status === 'awaiting_review' || audit.status === 'published' || (audit.status === 'held' && !canResumeAudit(audit))) &&
            <Link className="button secondary" to={auditHref(projectId, audit.id)}>{audit.needsRecheck ? 'Review Edits' : audit.status === 'awaiting_cas_approval' ? 'Review Specification' : audit.status === 'awaiting_review' ? 'Review Report' : audit.status === 'published' ? 'Open Report' : 'Resolve Hold'}</Link>}
          {canResumeAudit(audit) && <button className="button secondary" disabled={resume.isPending || (!!busy && busy.id !== audit.id)} aria-describedby={busy && busy.id !== audit.id ? runningNoteId(busy.id) : undefined} onClick={() => resume.mutate(audit)}>Resume</button>}
          {isLiveAudit(audit) && !audit.preparing && <button className="button secondary" disabled={stop.isPending} onClick={() => stop.mutate(audit)}>Stop</button>}
          {approvedStatuses.includes(audit.status) && <Link className="button secondary" to={`${projectHref(projectId)}/audits/new?prior=${encodeURIComponent(audit.id)}`}>Audit a New Revision</Link>}
          {canDeleteAudit(audit) && (review ? <details className="row-menu"><summary aria-label={`More for Audit ${audit.number}`}>•••</summary><button className="button ghost danger" onClick={event => { closeActionMenu(event.currentTarget); setDeleting(audit); }}>Delete</button></details> : <button className="button ghost danger" onClick={() => setDeleting(audit)}>Delete</button>)}
        </div>
      </li>)}
    </ul>}
    {deleting && <DeleteAuditDialog audit={deleting} close={() => setDeleting(undefined)} deleted={() => { focusHeading.current = true; setDeleting(undefined); }}/>}
  </section>;
}
