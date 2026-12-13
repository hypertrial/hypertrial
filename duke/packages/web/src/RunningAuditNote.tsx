import { Link } from 'react-router-dom';
import type { AuditListItem, Project } from '@hypertrial/contracts';
import { auditHref } from './ProjectPanel';

// The note's ID, which a control disabled by the running audit names in aria-describedby.
export const runningNoteId = (auditId: string) => `running-note-${auditId}`;
// One audit runs at a time. This note names the audit that holds the run, and links to it.
export default function RunningAuditNote({ audit, projects }: { audit: AuditListItem; projects: Project[] }) {
  const name = projects.find(project => project.id === audit.projectId)?.name ?? 'another project';
  return <p id={runningNoteId(audit.id)} className="notice running-note" role="status">Audit {audit.number} of {name} is running. <Link className="text-link" to={auditHref(audit.projectId, audit.id)}>Open Audit {audit.number}</Link></p>;
}
