import { useState } from 'react';
import { useNavigate } from 'react-router-dom';
import type { AuditListItem, Project } from '@hypertrial/contracts';
import { auditHref, projectHref } from './ProjectPanel';
import { auditStatusText } from './audit-model';
import { Dialog } from './ui';

export default function CommandPalette({
  projects,
  audits,
  close,
  add,
}: {
  projects: Project[];
  audits: AuditListItem[];
  close: () => void;
  add: () => void;
}) {
  const navigate = useNavigate();
  const [term, setTerm] = useState('');
  const [index, setIndex] = useState(0);
  const items = [
    { label: 'Inbox', href: '/', description: 'Workspace' },
    { label: 'Reports', href: '/reports', description: 'Workspace' },
    { label: 'Settings', href: '/settings', description: 'Workspace' },
    { label: 'Add Repository', href: '', description: 'Action' },
    ...projects.flatMap((project) => [
      { label: project.name, href: projectHref(project.id), description: 'Project' },
      { label: 'New Audit · ' + project.name, href: projectHref(project.id) + '/audits/new', description: 'Action' },
    ]),
    ...audits.flatMap((audit) => {
      const project = projects.find((p) => p.id === audit.projectId);
      return project
        ? [
            {
              label: project.name + ' · Audit ' + audit.number,
              href: auditHref(project.id, audit.id),
              description: auditStatusText(audit) + ' · ' + audit.revision,
            },
          ]
        : [];
    }),
  ].filter((item) =>
    term
      .toLowerCase()
      .trim()
      .split(/\s+/)
      .every((word) => (item.label + ' ' + item.description).toLowerCase().includes(word))
  );
  const choose = (href: string) => {
    close();
    if (href) navigate(href);
    else add();
  };
  const selected = Math.min(index, items.length - 1);
  return (
    <Dialog title="Search Workspace" close={close}>
      <input
        type="search"
        aria-label="Search projects, audits, revisions and actions"
        role="combobox"
        aria-expanded="true"
        aria-controls="jump-list"
        aria-activedescendant={selected >= 0 ? 'jump-' + selected : undefined}
        value={term}
        data-autofocus
        placeholder="Project, audit, revision or action"
        onChange={(event) => {
          setTerm(event.target.value);
          setIndex(0);
        }}
        onKeyDown={(event) => {
          if (!items.length || event.nativeEvent.isComposing) return;
          if (event.key === 'Enter') {
            event.preventDefault();
            choose(items[selected].href);
          }
          if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
          event.preventDefault();
          const next = (selected + (event.key === 'ArrowUp' ? -1 : 1) + items.length) % items.length;
          setIndex(next);
          document.getElementById('jump-' + next)?.scrollIntoView({ block: 'nearest' });
        }}
      />
      <div role="listbox" id="jump-list" className="jump-list" aria-label="Matches">
        {items.map((item, i) => (
          <div
            role="option"
            aria-selected={selected === i}
            id={'jump-' + i}
            key={item.href}
            onClick={() => choose(item.href)}
          >
            <strong>{item.label}</strong>
            <small>{item.description}</small>
          </div>
        ))}
      </div>
      {!items.length && <p role="status">No matches. Try an audit number or a shorter revision.</p>}
    </Dialog>
  );
}
