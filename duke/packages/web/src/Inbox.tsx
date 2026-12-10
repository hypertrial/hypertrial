import type { UseQueryResult } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { NeedsList, QueueEntry, Snapshot, Task } from '@hypertrial/contracts';
import { projectHref, type View } from './ProjectPanel';
import { taskPhase } from './taskPresentation';
import { ErrorNotice } from './ui';

const working: Task['status'][] = ['queued', 'starting', 'running', 'capturing', 'verifying'];
const kinds: Record<QueueEntry['kind'], string> = { audit: 'Audit', verification: 'Verification', autonomy: 'Autonomy' };

// The home route: what needs the human first, then what Duke is doing without them.
export default function Inbox({ data, needs, queue, demo, add, newTask, busy, error, connected }: {
  data: Snapshot;
  needs: UseQueryResult<NeedsList>;
  queue: QueueEntry[];
  demo: () => void;
  add: () => void;
  newTask: () => void;
  busy: boolean;
  error: unknown;
  connected: boolean;
}) {
  // Same offline rule as ProjectPanel: stale only once a workspace observation exists.
  const offline = !!data.observation && !connected;
  const items = needs.data?.items ?? [];
  const unavailable = needs.data?.unavailable ?? [];
  const projects = new Map(data.projects.map(project => [project.id, project.name]));
  const tasks = new Map(data.tasks.map(task => [task.id, task]));
  const running = data.tasks.filter(task => working.includes(task.status));
  // Only a successful read can say that nothing needs the person; pending, failed, and unavailable reads keep the plain heading.
  const heading = !needs.isSuccess || (!items.length && unavailable.length) ? 'Needs You' : items.length === 1 ? '1 Thing Needs You' : items.length ? `${items.length} Things Need You` : 'Nothing Needs You';
  return <section className="page" aria-labelledby="inbox-title">
    <div className="console-view-header">
      <h1 id="inbox-title">{heading}</h1>
      {data.projects.length > 0 && <button className="button primary" disabled={offline} onClick={newTask}>New Task</button>}
    </div>
    {needs.isPending && <p className="page-description" role="status">Checking…</p>}
    {needs.isSuccess && !items.length && !unavailable.length && <p className="page-description">Nothing is waiting for you right now.</p>}
    {needs.isError && <p className="page-description" role="status">Couldn’t load what needs you. <button className="button ghost" onClick={() => void needs.refetch()}>Retry</button></p>}
    <ErrorNotice error={error}/>
    {!data.projects.length && <div className="quiet-state">
      <div>
        <strong>No Projects Yet</strong>
        <p>Add a repository or create a demo project to start.</p>
        <div className="section-actions">
          <button className="button secondary" disabled={offline} onClick={add}>Add Repository</button>
          <button className="button ghost" disabled={busy || offline} onClick={demo}>Create Demo Project</button>
        </div>
      </div>
    </div>}
    {(items.length > 0 || unavailable.length > 0) && <div className="task-list">
      {items.map(item => {
        const context = [item.projectId && projects.get(item.projectId), item.taskId && tasks.get(item.taskId)?.title].filter(Boolean).join(' · ');
        return <div className="work-row" key={item.id}>
          <div>
            {context && <small>{context}</small>}
            <strong>{item.title}</strong>
            <small>{item.detail}</small>
          </div>
          <Link className="button primary" to={item.projectId ? projectHref(item.projectId, item.view as View | undefined, item.taskId, false, item.step) : '/settings'} aria-label={`${item.action}: ${item.title}`}>{item.action}</Link>
        </div>;
      })}
      {unavailable.map(id => {
        const name = projects.get(id) ?? 'Project';
        return <div className="work-row" key={`unavailable:${id}`}>
          <div>
            <small>{`${name}: some of its state could not be read.`}</small>
          </div>
          <Link className="button secondary" to={projectHref(id)} aria-label={`Open: ${name}`}>Open</Link>
        </div>;
      })}
    </div>}
    {(queue.length > 0 || running.length > 0) && <section className="inbox-working" aria-labelledby="inbox-working-title">
      <h2 id="inbox-working-title">Working Without You</h2>
      <div className="task-list">
        {queue.map(entry => <div className="work-row" key={entry.position}>
          <div>
            <strong>{entry.local ? entry.label : 'Another workspace'}</strong>
            <small>{kinds[entry.kind]} · {entry.running ? 'Running' : 'Waiting'}</small>
          </div>
        </div>)}
        {running.map(task => <div className="work-row" key={task.id}>
          <div>
            <strong>{task.title}</strong>
            <small>{projects.get(task.projectId) ?? 'Project unavailable'} · {taskPhase(task)}</small>
          </div>
        </div>)}
      </div>
    </section>}
  </section>;
}
