import { Link, useLocation, useNavigate } from 'react-router-dom';
import type { RefObject } from 'react';
import type { AttentionItem, Project, Snapshot, Task } from '@hypertrial/contracts';
import { ErrorNotice, Status } from './ui';
import { canReviewAcceptance, canVerifyCandidate, evidenceFreshness, taskPhase } from './taskPresentation';

const views = [
  { id: 'all', label: 'All' },
  { id: 'attention', label: 'Needs Attention' },
  { id: 'active', label: 'Active' },
  { id: 'settled', label: 'Settled' },
] as const;

const active: Task['status'][] = ['queued', 'starting', 'running', 'waiting', 'capturing', 'verifying'];
const severity = { high: 0, medium: 1, low: 2 };

function nextAction(task: Task, project: Project | undefined, items: AttentionItem[]) {
  if (task.archived) return;
  if (items.some(item => item.kind === 'permission')) return { label: 'Respond to Request', tab: 'controls', priority: 0 };
  if (task.status === 'waiting') return { label: 'Review Requests', tab: 'controls', priority: 0 };
  if (task.status === 'interrupted') return { label: 'Recover Task', tab: 'controls', priority: 1 };
  if (task.status === 'failed') return { label: 'Inspect Failure', tab: 'controls', priority: 1 };
  if (active.includes(task.status) || task.status === 'canceled') return;
  if (['fail', 'incomplete'].includes(task.assurance.status) && evidenceFreshness(task) !== 'historical') {
    return { label: 'Inspect Evidence', tab: 'evidence', priority: 2 };
  }
  if (project && canReviewAcceptance(task)) return { label: 'Review Acceptance', tab: 'evidence', priority: 3 };
  if (!task.candidateRevision || !['review', 'accepted'].includes(task.status)) return;
  if (project?.baseRevision === task.baseRevision && project.contract.status === 'needs-approval') return { label: 'Review Contract', tab: 'controls', priority: 4 };
  if (canVerifyCandidate(task, project) && (task.assurance.status !== 'pass' || evidenceFreshness(task) !== 'current')) {
    return { label: 'Verify Candidate', tab: 'evidence', priority: 4 };
  }
}

export default function FlightBoard({
  data, selectedId, scrollRef, onSelect, demo, add, busy, error,
}: {
  data: Snapshot;
  selectedId?: string;
  scrollRef: RefObject<HTMLDivElement | null>;
  onSelect: () => void;
  demo: () => void;
  add: () => void;
  busy: boolean;
  error: unknown;
}) {
  const location = useLocation();
  const navigate = useNavigate();
  const params = new URLSearchParams(location.search);
  const view = views.find(view => view.id === params.get('view'))?.id ?? 'all';
  const projects = new Map(data.projects.map(project => [project.id, project]));
  const projectId = projects.get(params.get('project') ?? '')?.id ?? '';
  const setFilter = (name: string, value: string) => {
    const next = new URLSearchParams(location.search);
    if (value) next.set(name, value);
    else next.delete(name);
    navigate({ pathname: location.pathname, search: next.toString() });
  };

  const attentionByTask = new Map<string, AttentionItem[]>();
  for (const item of data.attention) {
    if (!item.taskId) continue;
    const items = attentionByTask.get(item.taskId) ?? [];
    items.push(item);
    attentionByTask.set(item.taskId, items);
  }

  const rows = data.tasks.filter(task => !projectId || task.projectId === projectId).map(task => {
    const project = projects.get(task.projectId);
    const attention = attentionByTask.get(task.id) ?? [];
    const action = nextAction(task, project, attention);
    return {
      task, project, action,
      severity: Math.min(action && action.priority <= 1 ? severity.high : 3, ...attention.map(item => severity[item.severity])),
    };
  });

  const attentionCount = rows.filter(row => row.action).length;
  const visible = rows.filter(({ task, action }) => {
    if (view === 'settled') return task.archived || (!active.includes(task.status) && !action);
    if (task.archived) return false;
    if (view === 'active') return active.includes(task.status);
    if (view === 'attention') return Boolean(action);
    return true;
  }).sort((a, b) => {
    if (a.action && b.action) {
      return a.severity - b.severity
        || a.task.createdAt.localeCompare(b.task.createdAt)
        || a.task.id.localeCompare(b.task.id);
    }
    if (a.action || b.action) return a.action ? -1 : 1;
    return b.task.createdAt.localeCompare(a.task.createdAt) || a.task.id.localeCompare(b.task.id);
  });

  return <section className="flight-board" aria-labelledby="board-title">
    <div className="flight-board-scroll" ref={scrollRef}>
      <div className="board-heading"><h1 id="board-title" tabIndex={-1}>Flight Board</h1></div>
      <ErrorNotice error={error}/>
      <div className="board-toolbar">
        <div className="board-filters" aria-label="Task views">
          {views.map(option => <button key={option.id} aria-pressed={view === option.id} onClick={() => setFilter('view', option.id)}>
            {option.label}{option.id === 'attention' && <> ({attentionCount})</>}
          </button>)}
        </div>
        <label className="board-project-filter">Project
          <select value={projectId} onChange={event => setFilter('project', event.target.value)}>
            <option value="">All Projects</option>
            {data.projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}
          </select>
        </label>
      </div>
      {visible.length ? <table className="flight-table" role="table" aria-label="Tasks">
        <thead role="rowgroup"><tr role="row">
          <th scope="col" role="columnheader">Task</th><th scope="col" role="columnheader">Phase</th>
          <th scope="col" role="columnheader">Verification</th><th scope="col" role="columnheader">Next Action</th>
        </tr></thead>
        <tbody role="rowgroup">{visible.map(({ task, project, action }) => {
          const query = new URLSearchParams(location.search);
          query.set('tab', action?.tab ?? 'controls');
          const freshness = evidenceFreshness(task);
          const verdict = task.assurance.status;
          return <tr role="row" key={task.id}>
            <td role="cell"><div className="board-task-identity">
              <Link aria-current={task.id === selectedId ? 'page' : undefined} onClick={onSelect} data-task-id={task.id}
                to={'/tasks/' + encodeURIComponent(task.id) + '?' + query.toString()}
                aria-label={action ? `${task.title}, ${action.label}` : undefined}>{task.title}</Link>
              <small>
                <span className="board-project-name">{project?.name ?? 'Project unavailable'}</span>
                {task.archived && <span className="board-archived"> · Archived</span>}
              </small>
            </div></td>
            <td role="cell" className={'board-phase phase-' + task.status}>
              <span className="board-cell-label" aria-hidden="true">Phase</span>{taskPhase(task)}
            </td>
            <td role="cell"><span className="board-cell-label" aria-hidden="true">Verification</span>
              {verdict === 'pass' && freshness !== 'current' ? <span>Pass</span> : <Status value={verdict}/>}
              {['pass', 'fail', 'incomplete'].includes(verdict) && <small>{freshness}</small>}
            </td>
            <td role="cell" className={'board-action' + (action ? ' needs-attention' : '')}>
              <span className="board-cell-label" aria-hidden="true">Next Action</span>{action?.label ?? '–'}
            </td>
          </tr>;
        })}</tbody>
      </table> : <div className="quiet-state">
        <div>
          <strong>{data.tasks.length ? 'No Tasks in This View' : 'No Tasks Yet'}</strong>
          {!data.projects.length && <div className="board-empty-actions">
            <button className="button secondary" onClick={add}>Add Repository</button>
            <button className="button ghost" disabled={busy} onClick={demo}>Create Demo Project</button>
          </div>}
        </div>
      </div>}
    </div>
  </section>;
}
