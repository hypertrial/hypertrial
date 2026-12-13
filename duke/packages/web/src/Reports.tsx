import { useRef, useState } from 'react';
import type { UseQueryResult } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditListItem, Snapshot } from '@hypertrial/contracts';
import { auditTitle, countsSentence, formatDate } from './audit-model';
import { auditHref } from './ProjectPanel';
import ReportFile from './ReportFile';
import { ErrorNotice } from './ui';
import { useWorkspace } from './workspace';
import './workflow-review.css';

// Every published audit across projects, newest first by creation. The filter matches a project's name, or the revision as its row shows it, ignoring case.
export default function Reports({ data, audits }: { data: Snapshot; audits: UseQueryResult<{ audits: AuditListItem[] }> }) {
  const { review } = useWorkspace();
  const search = useRef<HTMLInputElement>(null);
  const [filter, setFilter] = useState('');
  // An audit row names its project; an audit whose project is gone has nothing to open.
  const projects = new Map(data.projects.map(project => [project.id, project]));
  const published = (audits.data?.audits ?? [])
    .flatMap(audit => { const project = projects.get(audit.projectId); return audit.status === 'published' && project ? [{ audit, project }] : []; })
    .sort((a, b) => Date.parse(b.audit.created) - Date.parse(a.audit.created));
  const query = filter.trim().toLowerCase();
  // A revision matches by the prefix the row shows, so a query never matches text the row does not show.
  const shown = published.filter(({ audit, project }) => project.name.toLowerCase().includes(query) || audit.revision.slice(0, 7).toLowerCase().startsWith(query));
  return <div className={`page ${review ? "workflow-review workflow-reports" : ""}`}>
    <header className="page-header">{review && <p className="workflow-eyebrow">Library</p>}<h1>Reports</h1>{review && <p className="page-description">Published audit results, ready to revisit and share.</p>}</header>
    <ErrorNotice error={audits.error} retry={() => void audits.refetch()}/>
    {audits.isPending && <p className="page-description" role="status">Loading reports…</p>}
    {audits.isSuccess && !published.length && <div className="quiet-state">
      <div>
        <strong>No Reports Yet</strong>
        <p>A report appears here once its audit is published.</p>
        <div className="section-actions"><Link className="button secondary" to="/">{review ? 'Go to Inbox' : 'Go to Home'}</Link></div>
      </div>
    </div>}
    {published.length > 0 && <>
      <label className="report-filter">Filter by Project or Revision<input type="search" ref={search} placeholder="Name or short revision" value={filter} onChange={event => setFilter(event.target.value)}/></label>
      {!shown.length && <div className="quiet-state"><div>
        <p role="status">{filter.trim().length > 40 ? 'No reports match this filter.' : <>No reports match “{filter.trim()}”.</>}</p>
        <button className="button secondary" onClick={() => { setFilter(''); search.current?.focus(); }}>Clear Filter</button>
      </div></div>}
      {shown.length > 0 && <ul className="work-list">
        {shown.map(({ audit, project }) => {
          const title = auditTitle(project.name, audit);
          return <li className="work-row" key={audit.id}>
            <div className="work-main">
              <strong>{title}</strong>
              <small>{`Started ${formatDate(audit.created)} · ${audit.counts ? countsSentence(audit.counts) : 'No results recorded.'}`}</small>
            </div>
            <div className="work-actions">
              <Link className="button primary" to={auditHref(project.id, audit.id)} aria-label={`Open Report: ${title}`}>Open Report</Link>
              <ReportFile auditId={audit.id} htmlPath={audit.htmlPath} title={title}/>
            </div>
          </li>;
        })}
      </ul>}
    </>}
  </div>;
}
