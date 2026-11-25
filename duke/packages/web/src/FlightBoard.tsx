import { Link, useLocation, useNavigate } from 'react-router-dom';
import type { RefObject } from 'react';
import type { AttentionItem, Project, Snapshot, Task } from '@hypertrial/contracts';
import { ErrorNotice, Status } from './ui';
import { canReviewAcceptance, evidenceFreshness, taskPhase } from './taskPresentation';

const views = [
  { id: 'all', label: 'All' },
  { id: 'attention', label: 'Needs attention' },
  { id: 'active', label: 'Active' },
  { id: 'settled', label: 'Settled' },
] as const;

const active: Task['status'][] = ['queued', 'starting', 'running', 'waiting', 'capturing', 'verifying'];
const severity = { high: 0, medium: 1, low: 2 };

function nextAction(task: Task, project: Project | undefined, items: AttentionItem[]) {
  if (task.archived) return;
  if (items.some(item => item.kind === 'permission')) return { label: 'Respond to request', tab: 'controls', priority: 0 };
  if (task.status === 'waiting') return { label: 'Review requests', tab: 'controls', priority: 0 };
  if (task.status === 'interrupted') return { label: 'Recover task', tab: 'controls', priority: 1 };
  if (task.status === 'failed') return { label: 'Inspect failure', tab: 'controls', priority: 1 };
  if (active.includes(task.status) || task.status === 'canceled') return;
  if (['fail', 'incomplete'].includes(task.assurance.status) && evidenceFreshness(task) !== 'historical') {
    return { label: 'Inspect evidence', tab: 'evidence', priority: 2 };
  }
  if (project && canReviewAcceptance(task)) return { label: 'Review acceptance', tab: 'evidence', priority: 3 };
  if (!task.candidateRevision || !['review', 'accepted'].includes(task.status)) return;
  if (project?.contract.status === 'needs-approval') return { label: 'Review contract', tab: 'controls', priority: 4 };
  if (project?.contract.status === 'approved' && (task.assurance.status !== 'pass' || evidenceFreshness(task) !== 'current')) {
    return { label: 'Verify candidate', tab: 'evidence', priority: 4 };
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
      <div className="board-heading"><h1 id="board-title" tabIndex={-1}>Flight board</h1></div>
      <ErrorNotice error={error}/>
      <div className="board-toolbar">
        <div className="board-filters" aria-label="Task views">
          {views.map(option => <button key={option.id} aria-pressed={view === option.id} onClick={() => setFilter('view', option.id)}>
            {option.label}{option.id === 'attention' && <> ({attentionCount})</>}
          </button>)}
        </div>
        <label className="board-project-filter">Project
          <select value={projectId} onChange={event => setFilter('project', event.target.value)}>
            <option value="">All projects</option>
            {data.projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}
          </select>
        </label>
      </div>
      {visible.length ? <table className="flight-table" aria-label="Tasks">
        <thead><tr>
          <th scope="col">Task</th><th scope="col">Phase</th>
          <th scope="col">Verification</th><th scope="col">Next action</th>
        </tr></thead>
        <tbody>{visible.map(({ task, project, action }) => {
          const query = new URLSearchParams(location.search);
          query.set('tab', action?.tab ?? 'controls');
          const freshness = evidenceFreshness(task);
          const verdict = task.assurance.status;
          return <tr key={task.id}>
            <td><div className="board-task-identity">
              <Link aria-current={task.id === selectedId ? 'page' : undefined} onClick={onSelect} data-task-id={task.id}
                to={'/tasks/' + encodeURIComponent(task.id) + '?' + query.toString()}
                aria-label={action ? `${task.title}, ${action.label}` : undefined}>{task.title}</Link>
              <small>{project?.name ?? 'Project unavailable'}{task.archived ? ' · Archived' : ''}</small>
            </div></td>
            <td className={'board-phase phase-' + task.status}>{taskPhase(task)}</td>
            <td>{verdict === 'pass' && freshness !== 'current' ? <span>Pass</span> : <Status value={verdict}/>}
              {['pass', 'fail', 'incomplete'].includes(verdict) && <small>{freshness}</small>}
            </td>
            <td className={'board-action' + (action ? ' needs-attention' : '')}>{action?.label ?? '–'}</td>
          </tr>;
        })}</tbody>
      </table> : <div className="quiet-state">
        <div>
          <strong>{data.tasks.length ? 'No tasks in this view' : 'No tasks yet'}</strong>
          {!data.projects.length && <div className="board-empty-actions">
            <button className="button secondary" onClick={add}>Add repository</button>
            <button className="button ghost" disabled={busy} onClick={demo}>Create demo project</button>
          </div>}
        </div>
      </div>}
    </div>
  </section>;
}
