import type { UseQueryResult } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { NeedsList, Snapshot } from '@hypertrial/contracts';

// The home route: what needs the person first. Each item opens the screen that answers it.
export default function Inbox({ data, needs, add }: { data: Snapshot; needs: UseQueryResult<NeedsList>; add: () => void }) {
  const items = needs.data?.items ?? [];
  const heading = !needs.isSuccess ? 'Needs You' : items.length === 1 ? '1 Thing Needs You' : items.length ? `${items.length} Things Need You` : 'Nothing Needs You';
  return <section className="page" aria-labelledby="inbox-title">
    <div className="console-view-header">
      <h1 id="inbox-title">{heading}</h1>
    </div>
    {needs.isPending && <p className="page-description" role="status">Checking…</p>}
    {needs.isSuccess && !items.length && data.projects.length > 0 && <p className="page-description">Nothing is waiting for you right now.</p>}
    {needs.isError && <p className="page-description" role="status">Couldn’t load what needs you. <button className="button ghost" onClick={() => void needs.refetch()}>Retry</button></p>}
    {needs.isSuccess && !data.projects.length && <div className="quiet-state">
      <div>
        <strong>No Projects Yet</strong>
        <p>Add a repository to start.</p>
        <div className="section-actions">
          <button className="button secondary" onClick={add}>Add Repository</button>
        </div>
      </div>
    </div>}
    {items.length > 0 && <div className="task-list">
      {items.map(item => <div className="work-row" key={item.id}>
        <div>
          <strong>{item.title}</strong>
          <small>{item.detail}</small>
        </div>
        <Link className="button primary" to={item.href} aria-label={`${item.action}: ${item.title}`}>{item.action}</Link>
      </div>)}
    </div>}
  </section>;
}
