import { lazy, Suspense } from 'react';
import { PanelLeft, Search } from 'lucide-react';
import { WorkspaceProvider, useWorkspace, reviewEnabled } from './workspace';
import SettingsPage from './SettingsPage';
import CommandPalette from './CommandPalette';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, NavLink, Route, Routes, useLocation, useNavigate } from 'react-router-dom';
import { FileText, FolderGit2, Home as HomeIcon, Menu, Plus, Settings as SettingsIcon } from 'lucide-react';
import type { NeedsList, Project, Snapshot, SystemStatus } from '@hypertrial/contracts';
import { bootstrap, getState, listAudits, onAuditEvent, post, request, RequestError } from './api';
import AuditPage from './AuditPage';
import AuditSetup from './AuditSetup';
import { auditStatusText, auditTone, isActiveAudit } from './audit-model';
import Home from './Home';
import ProjectPanel, { auditHref, projectHref } from './ProjectPanel';
import Reports from './Reports';
import SetupView from './SetupView';
import { Dialog, Empty, ErrorNotice } from './ui';

const Compare = lazy(() => import('./Compare'));
const revisionKeys = ['state', 'needs', 'audits', 'system', 'operation', 'audit', 'cas-history', 'cas', 'chat', 'refs', 'tree'];

export default function App() {
 const client = useQueryClient(); const navigate = useNavigate(); const location = useLocation();
 const menuButton = useRef<HTMLButtonElement>(null);
 const [narrow, setNarrow] = useState(() => window.matchMedia('(max-width: 899px)').matches);
 const [palette, setPalette] = useState(false);
 const [session, setSession] = useState(false); const [sessionError, setSessionError] = useState<unknown>(); const [connected, setConnected] = useState(false);
 const [repoOpen, setRepoOpen] = useState(false); const [navOpen, setNavOpen] = useState(false); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const connect = useCallback(() => {
   setSessionError(undefined);
   void bootstrap().then(() => {
     // Reconnecting an already enabled session must refresh its failed reads immediately.
     setSession(true);
     void client.invalidateQueries({ predicate: query => query.state.status === 'error' });
   }).catch(setSessionError);
 }, [client]);
 useEffect(connect, [connect]);
 const state = useQuery({ queryKey: ['state'], enabled: session, refetchInterval: connected ? 15000 : 10000, queryFn: ({ signal }) => getState(signal) });
 const needs = useQuery({ queryKey: ['needs'], enabled: session, refetchInterval: connected ? 15000 : 10000, queryFn: () => request<NeedsList>('/needs') });
 // One audit list serves the sidebar and Home.
 const audits = useQuery({ queryKey: ['audits'], enabled: session, refetchInterval: connected ? 15000 : 10000, queryFn: () => listAudits() });
 // The sidebar shows the Hypertrial version; Settings reads the same query.
 const system = useQuery({ queryKey: ['system'], enabled: session, queryFn: () => request<SystemStatus>('/system'), retry: false });
 // The stream names a new revision; every query on screen refetches what it shows.
 useEffect(() => {
  if (!session) return;
  const events = new EventSource('/api/v1/events');
  let opened = false;
  events.onopen = () => { setConnected(true); if (opened) void client.invalidateQueries(); opened = true; };
  // A revision names a change in Duke's state. The queries that show live state refetch; digest-keyed reports and replays never change, so they stay cached.
  events.onmessage = () => { for (const key of revisionKeys) void client.invalidateQueries({ queryKey: [key] }); };
  events.onerror = () => setConnected(false);
  // An audit event names the audit that changed; its page, its specification and the audit lists refetch.
  const stopAudit = onAuditEvent(events, () => { void client.invalidateQueries({ queryKey: ['audit'] }); void client.invalidateQueries({ queryKey: ['cas'] }); void client.invalidateQueries({ queryKey: ['audits'] }); });
  return () => { stopAudit(); events.close(); };
 }, [session, client]);
 useEffect(() => { document.documentElement.dataset.theme = state.data?.settings.theme || 'system'; }, [state.data?.settings.theme]);
 // Choosing a page closes the menu on a narrow window.
 const review = !!state.data && reviewEnabled(state.data.settings);
 const focused = /\/audits\/(?!new$)/.test(location.pathname);
 const collapsed = focused || !!state.data?.settings.sidebarCollapsed;
 useEffect(() => {
   const query = window.matchMedia('(max-width: 899px)');
   const onResize = () => {
     setNarrow(query.matches);
     if (document.activeElement?.closest('#sidebar-nav')) menuButton.current?.focus();
     setNavOpen(false);
   };
   query.addEventListener('change', onResize);
   return () => query.removeEventListener('change', onResize);
 }, []);
 useEffect(() => {
   setNavOpen(false);
   document.getElementById('main-content')?.focus({ preventScroll: true });
   window.scrollTo(0, 0);
 }, [location.pathname]);
 const dismissNav = useCallback(() => {
   setNavOpen(false);
   menuButton.current?.focus();
 }, []);
 useEffect(() => {
   if (navOpen) document.querySelector<HTMLElement>('#sidebar-nav a')?.focus();
 }, [navOpen]);
 useEffect(() => {
   const dismissMenus = (event: Event) => {
     for (const menu of document.querySelectorAll<HTMLDetailsElement>('.audit-menu[open], .row-menu[open]')) {
       if (!menu.contains(event.target as Node)) menu.open = false;
     }
   };
   const keys = (e: KeyboardEvent) => {
     if (document.querySelector('dialog[open]')) return;
     if (e.key === 'Escape') {
       if (navOpen) dismissNav();
       const details = document.querySelector<HTMLDetailsElement>('.audit-menu[open], .row-menu[open]');
       if (details) { details.open = false; details.querySelector('summary')?.focus(); }
     }
     if (review && (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
       e.preventDefault(); if (navOpen) dismissNav(); setPalette(true);
     }
   };
   window.addEventListener('keydown', keys);
   document.addEventListener('pointerdown', dismissMenus);
   document.addEventListener('focusin', dismissMenus);
   return () => {
     window.removeEventListener('keydown', keys);
     document.removeEventListener('pointerdown', dismissMenus);
     document.removeEventListener('focusin', dismissMenus);
   };
 }, [review, navOpen, dismissNav]);
 const act = async <T,>(path: string, body?: unknown): Promise<T | undefined> => { setBusy(true); setError(undefined); try { return await post<T>(path, body); } catch(e) { setError(e); return undefined; } finally { setBusy(false); void client.invalidateQueries(); } };
 // After a restart, a new Dock sign-in changes the cookie. Pause polling until
 // bootstrap has also refreshed this tab's CSRF token. Keep open forms mounted.
 const expired = state.error instanceof RequestError && state.error.status === 401;
 useEffect(() => {
   if (expired) setSession(false);
 }, [expired, state.error]);
 const signInError = !state.data && (sessionError ?? (expired && state.error));
 if (signInError) return <div className="startup"><div className="brand-mark">✳</div><h1>Can’t Connect to Duke</h1><p>Click Duke in the Dock to sign in.</p><ErrorNotice error={signInError}/><button className="button secondary" onClick={connect}>Try Again</button></div>;
 if (!state.data) return <div className="startup"><div className="brand-mark">✳</div><h1>Opening Your Workspace</h1>{state.error ? <><p>Couldn’t load workspace state.</p><ErrorNotice error={state.error}/><button className="button secondary" onClick={() => state.refetch()}>Try Again</button></> : <p>Connecting to the local Duke server…</p>}</div>;
 const data = state.data;
 const needsItems = needs.data?.items ?? [];
 const activeAudits = (audits.data?.audits ?? []).filter(isActiveAudit);
 const currentProject = data.projects.find(p => location.pathname.startsWith(projectHref(p.id) + '/') || projectHref(p.id) === location.pathname);
 const allReady = data.readiness.every(check => check.status === 'ready');
 return <WorkspaceProvider settings={data.settings}>
 <div className={review ? 'app-shell ht' : 'app-shell'} data-folded={collapsed} data-drawer={navOpen} data-density={data.settings.density ?? 'comfortable'}>
  <a className="skip-link" inert={navOpen} href="#main-content">Skip to Workspace</a>
  {review && <Topbar project={currentProject} menuButton={menuButton} drawer={narrow || focused} expanded={navOpen || (!narrow && !collapsed)} toggle={() => setNavOpen(v => !v)} search={() => { setNavOpen(false); setPalette(true); }}/>}
  {navOpen && <button className="navigation-scrim" tabIndex={-1} aria-label="Close Navigation" onClick={dismissNav}/>}
  <aside className="sidebar">
   <div className="sidebar-head">
    <div className="brand">
     <div className="brand-wordmark"><span aria-hidden="true">{'{'}</span> Hypertrial<span aria-hidden="true">{'}'}</span></div>
     <span className="brand-product">Duke {system.data && <small>v{system.data.core.version}</small>}</span>
    </div>
    <button className="menu-button" ref={review ? undefined : menuButton} type="button" aria-controls="sidebar-nav" aria-expanded={navOpen} onClick={() => setNavOpen(open => !open)}><Menu size={17}/> Menu</button>
   </div>
   {/* Any link in the navigation closes the menu, including a link to the page already open. */}
   <div className="sidebar-nav" id="sidebar-nav" data-open={navOpen} onClick={event => { if (navOpen && (event.target as Element).closest('a')) dismissNav(); }}>
    <nav className="main-nav" aria-label="Workspace">
     <NavLink to="/" end><HomeIcon size={17}/> {review ? 'Inbox' : 'Home'}{needsItems.length > 0 && <span className="count">{needsItems.length}</span>}</NavLink>
     <NavLink to="/reports"><FileText size={17}/> Reports</NavLink>
    </nav>
    <div className="side-section">
     <div className="side-label">Projects<button className="icon-button" title="Add Repository" aria-label="Add Repository" onClick={() => { if (navOpen) dismissNav(); setRepoOpen(true); }}><Plus size={15}/></button></div>
     {data.projects.map(project => {
      const own = activeAudits.filter(audit => audit.projectId === project.id).sort((a, b) => b.number - a.number);
      return <div className="side-project" key={project.id}>
       <NavLink className="project-link" to={projectHref(project.id)}><FolderGit2 size={15}/><span>{project.name}</span></NavLink>
       {own.length > 0 && <ul className="side-audits">
        {own.map(audit => <li key={audit.id}><NavLink className="side-audit" to={auditHref(project.id, audit.id)}><span className={`side-dot status-${auditTone(audit)}`} aria-hidden="true"/>Audit {audit.number} · {auditStatusText(audit)}</NavLink></li>)}
       </ul>}
      </div>;
     })}
    </div>
    <nav className="main-nav" aria-label="Settings">
     <NavLink to="/settings"><SettingsIcon size={17}/> Settings<span className="readiness-dot" data-status={allReady ? 'ready' : 'missing'} aria-hidden="true"/></NavLink>
    </nav>
    {review && system.data && <div className="local-version">Hypertrial v{system.data.core.version}</div>}
    {!connected && <div className="sidebar-bottom" role="status">Live updates paused</div>}
   </div>
  </aside>
  <main className="main" inert={navOpen} id="main-content" tabIndex={-1}>
   {(state.error || !session) && <div className="connection-banner" role="status">
     {sessionError ? 'Couldn’t reconnect. ' : null}
     {expired || !session ? 'Click Duke in the Dock to sign in, then select Refresh.' : 'Workspace data may be stale.'}{' '}
     <button className="text-button" onClick={expired || !session ? connect : () => void state.refetch()}>Refresh</button>
   </div>}
   <Routes>
    <Route path="/" element={<Home data={data} needs={needs} audits={audits} add={() => setRepoOpen(true)}/>}/>
    <Route path="/reports" element={<Reports data={data} audits={audits}/>}/>
    <Route path="/projects/:id" element={<ProjectPanel key={location.pathname} data={data}/>}/>
    <Route path="/projects/:id/compare" element={<Suspense fallback={<p role="status">Loading comparison…</p>}><Compare key={location.pathname + location.search} data={data}/></Suspense>}/>
    <Route path="/projects/:id/audits/new"  element={<AuditSetup key={location.pathname + location.search} data={data}/>}/>
    <Route path="/projects/:id/audits/:auditId" element={<AuditPage key={location.pathname} data={data}/>}/>
    <Route path="/settings" element={<SettingsPage><SetupView act={act} busy={busy} error={error}/></SettingsPage>}/>
    <Route path="*" element={<Empty title="Page Not Found"><Link to="/">{review ? 'Return to Inbox' : 'Return to Home'}</Link></Empty>}/>
   </Routes>
  </main>
  {palette && <CommandPalette projects={data.projects} audits={audits.data?.audits ?? []} close={() => setPalette(false)} add={() => setRepoOpen(true)}/>}
  {repoOpen && <RepoDialog close={() => setRepoOpen(false)} added={project => { setRepoOpen(false); navigate(projectHref(project.id)); }}/>}
 </div>
 </WorkspaceProvider>;
}
function Topbar({project, menuButton, drawer, expanded, toggle, search}: { project?: Project; menuButton: React.RefObject<HTMLButtonElement | null>; drawer: boolean; expanded: boolean; toggle: () => void; search: () => void }) {
 const { settings, save } = useWorkspace();
 return <header className="topbar">
  <button className="icon-button" ref={menuButton} aria-label="Toggle Navigation" aria-expanded={expanded} aria-controls="sidebar-nav" onClick={() => {
    if (drawer) toggle();
    else save({sidebarCollapsed: !settings.sidebarCollapsed});
  }}><PanelLeft size={18}/></button>
  <Link to="/" className="brand-wordmark"><span aria-hidden="true">{'{'}</span>Hypertrial<span aria-hidden="true">{'}'}</span></Link>
  {project && <Link className="top-project" to={projectHref(project.id)}>{project.name}</Link>}
  <button className="jump-button" onClick={search} title="Search Workspace" aria-keyshortcuts="Meta+k Control+k"><Search size={16}/><span>Search</span><span className="screen-reader"> Workspace</span><kbd aria-hidden="true">⌘ K</kbd></button>
 </header>;
}
function RepoDialog({close, added}: {close: () => void; added: (project: Project) => void}) {
 const [path, setPath] = useState('');
 const client = useQueryClient();
 const add = useMutation({
   mutationFn: () => post<Project>('/projects', {path}),
   onSuccess: project => {
     client.setQueryData<Snapshot>(['state'], current => current && {
       ...current, projects: [...current.projects.filter(item => item.id !== project.id), project],
     });
     added(project);
   },
   onSettled: () => {
     for (const key of ['state', 'needs', 'audits']) void client.invalidateQueries({queryKey: [key]});
   },
 });
 return <Dialog title="Add a Repository" close={close} locked={add.isPending}>
   <p className="dialog-copy">Connect a local Git repository by its absolute path. Hypertrial will read its branch and base revision.</p>
   <form onSubmit={event => {
     event.preventDefault();
     if (path.trim() && !add.isPending) add.mutate();
   }}>
     <label>Repository Path<input data-autofocus value={path} disabled={add.isPending} onChange={event => { setPath(event.target.value); add.reset(); }} placeholder="/Users/you/code/repo" required/></label>
     <ErrorNotice error={add.error}/>
     <div className="dialog-actions">
       <button type="button" className="button secondary" onClick={close} disabled={add.isPending}>Cancel</button>
       <button className="button primary" disabled={add.isPending || !path.trim()}>{add.isPending ? 'Adding Repository…' : 'Add Repository'}</button>
     </div>
   </form>
 </Dialog>;
}
