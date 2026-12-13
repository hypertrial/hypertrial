import { useState } from 'react';
import { useMutation, useQuery, useQueryClient, type UseQueryResult } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { AuditListItem, NeedsList, Project, Snapshot } from '@hypertrial/contracts';
import { dismissNeed, getAudit, restoreNeed } from './api';
import { auditStatusText, auditTitle, auditTone, countsSentence, currentSentence, isLiveAudit, money, spendAcross, statusSentence } from './audit-model';
import { FolderGit2, ArrowRight } from 'lucide-react';
import { auditHref, projectHref } from './ProjectPanel';
import Stepper from './Stepper';
import { ErrorNotice, Status } from './ui';
import { useWorkspace } from './workspace';
import './workflow-review.css';

// The home route: what needs you first, what is running, and what finished recently. Each audit row opens its audit.
export default function Home({ data, needs, audits, add }: { data: Snapshot; needs: UseQueryResult<NeedsList>; audits: UseQueryResult<{ audits: AuditListItem[] }>; add: () => void }) {
  const { review } = useWorkspace();
  const client = useQueryClient();
  const [showDismissed, setShowDismissed] = useState(false);
  const items = needs.data?.items ?? [];
  const dismissed = needs.data?.dismissed ?? [];
  const heading = !needs.isSuccess ? 'Needs You' : items.length === 1 ? '1 Thing Needs You' : items.length ? `${items.length} Things Need You` : 'Nothing Needs You';
  const refresh = () => client.invalidateQueries({ queryKey: ['needs'] });
  const dismiss = useMutation({ mutationFn: (id: string) => dismissNeed(id), onSettled: () => void refresh() });
  const restore = useMutation({ mutationFn: (id: string) => restoreNeed(id), onSettled: () => void refresh() });
  // An audit row names its project; an audit whose project is gone has nothing to open.
  const projects = new Map(data.projects.map(project => [project.id, project]));
  const named = (audits.data?.audits ?? []).flatMap(audit => { const project = projects.get(audit.projectId); return project ? [{ audit, project }] : []; });
  // Newest first by creation, whatever order the server lists them in.
  const newestFirst = (a: { audit: AuditListItem }, b: { audit: AuditListItem }) => Date.parse(b.audit.created) - Date.parse(a.audit.created);
  const running = named.filter(({ audit }) => isLiveAudit(audit)).sort(newestFirst);
  const finished = named.filter(({ audit }) => audit.status === 'published').sort(newestFirst).slice(0, 5);
  const firstRun = review && (!data.projects.length || (audits.isSuccess && !audits.data.audits.length));
  const showNeeds = !firstRun || !needs.isSuccess || items.length > 0 || dismissed.length > 0;
  return <div className={`page ${review ? "workflow-review workflow-home" : ""}`}>
    <header className="page-header">{review && <p className="workflow-eyebrow">Your Workspace</p>}<h1>{review ? "Inbox" : "Home"}</h1>{review && !firstRun && <p className="page-description">Decisions, active audits and recent reports.</p>}</header>

    {showNeeds && <section className="home-section" aria-labelledby="needs-title">
      <h2 id="needs-title">{heading}</h2>
      <ErrorNotice error={dismiss.error ?? restore.error}/>
      {needs.isPending && <p className="page-description" role="status">Checking…</p>}
      <ErrorNotice error={needs.isError && 'Couldn’t load what needs you.'} retry={() => void needs.refetch()}/>
      {!review && needs.isSuccess && !items.length && data.projects.length > 0 && <p className="quiet-line">Nothing is waiting for you right now.</p>}
      {!review && needs.isSuccess && !data.projects.length && <div className="quiet-state">
        <div>
          <strong>No Projects Yet</strong>
          <p>Add a repository to start.</p>
          <div className="section-actions"><button className="button secondary" onClick={add}>Add Repository</button></div>
        </div>
      </div>}
      {items.length > 0 && <ul className="work-list">
        {items.map(item => <li className="work-row" key={item.id}>
          <div className="work-main"><strong>{item.title}</strong><small>{item.detail}</small></div>
          <div className="work-actions">
            <Link className="button primary" to={item.href} aria-label={`${item.action}: ${item.title}`}>{item.action}</Link>
            {item.kind !== 'setup' && <button className="button ghost" disabled={dismiss.isPending} onClick={() => dismiss.mutate(item.id)} aria-label={`Dismiss: ${item.title}`}>Dismiss</button>}
          </div>
        </li>)}
      </ul>}
      {dismissed.length > 0 && <>
        <button className="button ghost" aria-expanded={showDismissed} onClick={() => setShowDismissed(open => !open)}>{showDismissed ? `Hide Dismissed (${dismissed.length})` : `Show Dismissed (${dismissed.length})`}</button>
        {showDismissed && <ul className="work-list">
          {dismissed.map(item => <li className="work-row" key={item.id}>
            <div className="work-main"><strong>{item.title}</strong><small>{item.detail}</small></div>
            <div className="work-actions"><button className="button secondary" disabled={restore.isPending} onClick={() => restore.mutate(item.id)} aria-label={`Restore: ${item.title}`}>Restore</button></div>
          </li>)}
        </ul>}
      </>}
    </section>}
    {firstRun && <FirstAudit projects={data.projects} add={add}/>}
    {audits.isPending && <p role="status">Loading audits…</p>}
    {audits.isError && <ErrorNotice error="Couldn’t load audits." retry={() => void audits.refetch()}/>}
    {!firstRun && audits.data && <>
    <section className="home-section" aria-labelledby="running-title">
      <h2 id="running-title">Running Now</h2>
      {audits.isSuccess && !running.length && <p className="quiet-line">Nothing is running.</p>}
      {running.length > 0 && <ul className="work-list">
        {running.map(({ audit, project }) => <RunningRow key={audit.id} audit={audit} project={project}/>)}
      </ul>}
    </section>

    <section className="home-section" aria-labelledby="finished-title">
      <div className="page-title-row">
        <h2 id="finished-title">Recently Finished</h2>
        {review && finished.length > 0 && <Link className="text-button" to="/reports">All Reports</Link>}
      </div>
      {audits.isSuccess && !finished.length && <p className="quiet-line">No audits have finished yet.</p>}
      {finished.length > 0 && <ul className="work-list">
        {finished.map(({ audit, project }) => {
          const title = auditTitle(project.name, audit);
          return <li className="work-row" key={audit.id}>
            <div className="work-main"><strong>{title}</strong><small>{audit.counts ? countsSentence(audit.counts) : 'No results recorded.'}</small></div>
            <div className="work-actions"><Link className="button secondary" to={auditHref(project.id, audit.id)} aria-label={`Open: ${title}`}>Open</Link></div>
          </li>;
        })}
      </ul>}
      {audits.isSuccess && audits.data.audits.length > 0 && <p className="quiet-line">Total spent: {spendAcross(audits.data.audits)}</p>}
    </section>
    </>}
  </div>;
}

function FirstAudit({ projects, add }: { projects: Project[]; add: () => void }) {
  return <section className="first-audit" aria-labelledby="first-title">
    <FolderGit2 size={26} aria-hidden="true"/>
    <h2 id="first-title">{projects.length ? 'Set Up Your First Audit' : 'Connect Your First Repository'}</h2>
    <p>{projects.length ? 'Choose a project to review the revision, scope and spending limits before you start.' : 'Add a local Git repository. You’ll choose a revision, the files to check and a spending limit before the audit starts.'}</p>
    {!projects.length
      ? <button className="button primary" onClick={add}>Add Repository</button>
      : <ul className="work-list">{projects.map(project =>
        <li key={project.id} className="work-row">
          <div className="work-main"><strong>{project.name}</strong><small>{project.path}</small></div>
          <Link className="button primary" to={projectHref(project.id) + '/audits/new'} aria-label={'Set Up Audit for ' + project.name}>Set Up Audit <ArrowRight size={16}/></Link>
        </li>)}</ul>}
  </section>;
}

// A live audit in Running Now: its stage, the one sentence on what it is doing, and its spend. Only one audit runs, so its detail is read here.
function RunningRow({ audit, project }: { audit: AuditListItem; project: Project }) {
  const title = auditTitle(project.name, audit);
  const detail = useQuery({ queryKey: ['audit', audit.id], queryFn: () => getAudit(audit.id) });
  return <li className="work-row running-row">
    <div className="work-main">
      <strong>{title}</strong>
      <small className="running-now">{detail.data ? currentSentence(detail.data) : audit.preparing ? `Getting This Mac Ready: ${audit.preparing}.` : statusSentence(audit)}</small>
      {detail.data && <Stepper audit={detail.data} compact/>}
      <div className="work-meta"><Status value={auditTone(audit)} label={auditStatusText(audit)}/><span>{money(audit.spentDollars)} spent</span></div>
    </div>
    <div className="work-actions"><Link className="button secondary" to={auditHref(project.id, audit.id)} aria-label={`Open: ${title}`}>Open</Link></div>
  </li>;
}
