import { useQuery } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import { listProjectAudits } from './api';
import { formatDate, money, statusLabels, statusSentence } from './audit-model';
import { ErrorNotice } from './ui';

// Once a specification is approved, a new revision of the repository can be audited from it.
const approvedStatuses: string[] = ['deriving_fas', 'verifying', 'awaiting_review', 'published'];

// The Audit section of a project: its audits, newest first as Hypertrial lists them, and the way to start one.
export default function ProjectAudits({ projectId }: { projectId: string }) {
  const audits = useQuery({ queryKey: ['audits', projectId], queryFn: () => listProjectAudits(projectId) });
  const base = `/projects/${encodeURIComponent(projectId)}`;
  return <section className="project-section" aria-labelledby="audit-title">
    <div className="section-head">
      <h2 id="audit-title">Audits</h2>
      <Link className="button primary" to={`${base}/audits/new`}>Start Audit</Link>
    </div>
    <ErrorNotice error={audits.error}/>
    {audits.isPending && <p className="page-description" role="status">Loading audits…</p>}
    {audits.data && audits.data.audits.length === 0 && <div className="quiet-state"><div><strong>No Audits Yet</strong><p>Start an audit to check this repository against its specification.</p></div></div>}
    {audits.data && audits.data.audits.length > 0 && <ul className="audit-list">
      {audits.data.audits.map(audit => <li className="audit-row" key={audit.id}>
        <h3><Link to={`${base}/audits/${encodeURIComponent(audit.id)}`}><code>{audit.revision.slice(0, 7)}</code></Link> <span className="audit-label">{statusLabels[audit.status]}</span></h3>
        <p>{statusSentence(audit)}</p>
        <small>{money(audit.spentDollars)} spent · Created {formatDate(audit.created)}</small>
        {approvedStatuses.includes(audit.status) && <Link className="button secondary" to={`${base}/audits/new?prior=${encodeURIComponent(audit.id)}`}>Audit a New Revision</Link>}
      </li>)}
    </ul>}
  </section>;
}
