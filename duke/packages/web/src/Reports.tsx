import { useState } from 'react';
import type { UseQueryResult } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditListItem, Snapshot } from '@hypertrial/contracts';
import { auditTitle, countsSentence, formatDate } from './audit-model';
import { auditHref } from './ProjectPanel';
import ReportFile from './ReportFile';
import { ErrorNotice } from './ui';

// Every published audit across projects, newest first by creation. The filter matches a project's name, or the revision as its row shows it, ignoring case.
export default function Reports({ data, audits }: { data: Snapshot; audits: UseQueryResult<{ audits: AuditListItem[] }> }) {
  const [filter, setFilter] = useState('');
  // An audit row names its project; an audit whose project is gone has nothing to open.
  const projects = new Map(data.projects.map(project => [project.id, project]));
  const published = (audits.data?.audits ?? [])
    .flatMap(audit => { const project = projects.get(audit.projectId); return audit.status === 'published' && project ? [{ audit, project }] : []; })
    .sort((a, b) => Date.parse(b.audit.created) - Date.parse(a.audit.created));
  const query = filter.trim().toLowerCase();
  // A revision matches by the prefix the row shows, so a query never matches text the row does not show.
  const shown = published.filter(({ audit, project }) => project.name.toLowerCase().includes(query) || audit.revision.slice(0, 7).toLowerCase().startsWith(query));
  return <div className="page">
    <header className="page-header"><h1>Reports</h1></header>
    <ErrorNotice error={audits.error}/>
    {audits.isPending && <p className="page-description" role="status">Loading reports…</p>}
    {audits.isSuccess && !published.length && <div className="quiet-state">
      <div>
        <strong>No Reports Yet</strong>
        <p>A report appears here once its audit is published.</p>
      </div>
    </div>}
    {published.length > 0 && <>
      <label className="report-filter">Filter by Project or Revision<input value={filter} onChange={event => setFilter(event.target.value)}/></label>
      {!shown.length && <p className="quiet-line" role="status">No reports match “{filter.trim()}”.</p>}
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
