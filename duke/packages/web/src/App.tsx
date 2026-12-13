import { lazy, Suspense } from 'react';
import { PanelLeft, Search } from 'lucide-react';
import { WorkspaceProvider, useWorkspace, reviewEnabled } from './workspace';
import SettingsPage from './SettingsPage';
import CommandPalette from './CommandPalette';
import { useCallback, useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, NavLink, Route, Routes, useLocation, useNavigate } from 'react-router-dom';
import { FileText, FolderGit2, Home as HomeIcon, Menu, Plus, Settings as SettingsIcon } from 'lucide-react';
import type { NeedsList, Project, SystemStatus } from '@hypertrial/contracts';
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
 const [palette, setPalette] = useState(false);
 const [session, setSession] = useState(false); const [sessionError, setSessionError] = useState<unknown>(); const [connected, setConnected] = useState(false);
 const [repoOpen, setRepoOpen] = useState(false); const [navOpen, setNavOpen] = useState(false); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const connect = useCallback(() => {
   setSessionError(undefined);
   void bootstrap().then(() => setSession(true)).catch(setSessionError);
 }, []);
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
   const onResize = () => setNavOpen(false);
   query.addEventListener('change', onResize);
   return () => query.removeEventListener('change', onResize);
 }, []);
 useEffect(() => {
   setNavOpen(false);
   document.getElementById('main-content')?.focus({ preventScroll: true });
   window.scrollTo(0, 0);
 }, [location.pathname]);
 useEffect(() => {
   if (!review) return;
   const keys = (e: KeyboardEvent) => {
     if (document.querySelector('dialog[open]')) return;
     if (e.key === 'Escape') {
       if (navOpen) { setNavOpen(false); document.querySelector<HTMLElement>('.topbar > button')?.focus(); }
       const details = document.querySelector<HTMLDetailsElement>('.audit-menu[open], .row-menu[open]');
       if (details) { details.open = false; details.querySelector('summary')?.focus(); }
     }
     if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
       e.preventDefault(); setNavOpen(false); setPalette(true);
     }
   };
   window.addEventListener('keydown', keys);
   return () => window.removeEventListener('keydown', keys);
 }, [review, navOpen]);
 const act = async <T,>(path: string, body?: unknown): Promise<T | undefined> => { setBusy(true); setError(undefined); try { return await post<T>(path, body); } catch(e) { setError(e); return undefined; } finally { setBusy(false); void client.invalidateQueries(); } };
 // A 401 from /state means the server restarted (sessions are in memory), so it gets the same Dock sign-in state.
 const signInError = sessionError ?? (!state.data && state.error instanceof RequestError && state.error.status === 401 ? state.error : undefined);
 if (signInError) return <div className="startup"><div className="brand-mark">✳</div><h1>Can’t Connect to Duke</h1><p>Click Duke in the Dock to sign in.</p><ErrorNotice error={signInError}/><button className="button secondary" onClick={connect}>Try Again</button></div>;
 if (!state.data) return <div className="startup"><div className="brand-mark">✳</div><h1>Opening Your Workspace</h1>{state.error ? <><p>Couldn’t load workspace state.</p><ErrorNotice error={state.error}/><button className="button secondary" onClick={() => state.refetch()}>Try Again</button></> : <p>Connecting to the local Duke server…</p>}</div>;
 const data = state.data;
 const needsItems = needs.data?.items ?? [];
 const activeAudits = (audits.data?.audits ?? []).filter(isActiveAudit);
 const currentProject = data.projects.find(p => location.pathname.startsWith(projectHref(p.id) + '/') || projectHref(p.id) === location.pathname);
 const allReady = data.readiness.every(check => check.status === 'ready');
 return <WorkspaceProvider settings={data.settings}>
 <div className={review ? 'app-shell ht' : 'app-shell'} data-folded={collapsed} data-drawer={navOpen} data-density={data.settings.density ?? 'comfortable'}>
  <a className="skip-link" href="#main-content">Skip to Workspace</a>
  {review && <Topbar project={currentProject} focused={focused} toggle={() => setNavOpen(v => !v)} search={() => { setNavOpen(false); setPalette(true); }}/>}
  {review && navOpen && <button className="navigation-scrim" tabIndex={-1} aria-label="Close Navigation" onClick={() => setNavOpen(false)}/>}
  <aside className="sidebar">
   <div className="sidebar-head">
    <div className="brand">
     <div className="brand-wordmark"><span aria-hidden="true">{'{'}</span> Hypertrial<span aria-hidden="true">{'}'}</span></div>
     <span className="brand-product">Duke {system.data && <small>v{system.data.core.version}</small>}</span>
    </div>
    <button className="menu-button" type="button" aria-controls="sidebar-nav" aria-expanded={navOpen} onClick={() => setNavOpen(open => !open)}><Menu size={17}/> Menu</button>
   </div>
   {/* Any link in the navigation closes the menu, including a link to the page already open. */}
   <div className="sidebar-nav" id="sidebar-nav" data-open={navOpen} onClick={event => { if ((event.target as Element).closest('a')) setNavOpen(false); }}>
    <nav className="main-nav" aria-label="Workspace">
     <NavLink to="/" end><HomeIcon size={17}/> {review ? 'Inbox' : 'Home'}{needsItems.length > 0 && <span className="count">{needsItems.length}</span>}</NavLink>
     <NavLink to="/reports"><FileText size={17}/> Reports</NavLink>
    </nav>
    <div className="side-section">
     <div className="side-label">Projects<button className="icon-button" title="Add Repository" aria-label="Add Repository" onClick={() => { setNavOpen(false); setRepoOpen(true); }}><Plus size={15}/></button></div>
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
  <main className="main" inert={review && navOpen} id="main-content" tabIndex={-1}>
   {state.error && <div className="connection-banner" role="status">Workspace data may be stale. <button className="text-button" onClick={() => void state.refetch()}>Refresh</button></div>}
   <Routes>
    <Route path="/" element={<Home data={data} needs={needs} audits={audits} add={() => setRepoOpen(true)}/>}/>
    <Route path="/reports" element={<Reports data={data} audits={audits}/>}/>
    <Route path="/projects/:id" element={<ProjectPanel key={location.pathname} data={data}/>}/>
    <Route path="/projects/:id/compare" element={<Suspense fallback={<p role="status">Loading comparison…</p>}><Compare key={location.pathname + location.search} data={data}/></Suspense>}/>
    <Route path="/projects/:id/audits/new"  element={<AuditSetup key={location.pathname + location.search} data={data}/>}/>
    <Route path="/projects/:id/audits/:auditId" element={<AuditPage key={location.pathname} data={data}/>}/>
    <Route path="/settings" element={<SettingsPage><SetupView act={act} busy={busy} error={error}/></SettingsPage>}/>
    <Route path="*" element={<Empty title="Page Not Found"><Link to="/">Return to Home</Link></Empty>}/>
   </Routes>
  </main>
  {palette && <CommandPalette projects={data.projects} audits={audits.data?.audits ?? []} close={() => setPalette(false)} add={() => setRepoOpen(true)}/>}
  {repoOpen && <RepoDialog close={() => {setRepoOpen(false); setError(undefined);}} error={error} busy={busy} submit={async path => {const result = await act<Project>('/projects', {path}); if (result) {setRepoOpen(false); navigate(projectHref(result.id));}}}/>}
 </div>
 </WorkspaceProvider>;
}
function Topbar({project, focused, toggle, search}: { project?: Project; focused: boolean; toggle: () => void; search: () => void }) {
 const { settings, save } = useWorkspace();
 return <header className="topbar">
  <button className="icon-button" aria-label="Toggle Navigation" aria-controls="sidebar-nav" onClick={() => {
    if (focused || window.matchMedia('(max-width: 899px)').matches) toggle();
    else save({sidebarCollapsed: !settings.sidebarCollapsed});
  }}><PanelLeft size={18}/></button>
  <Link to="/" className="brand-wordmark"><span aria-hidden="true">{'{'}</span>Hypertrial<span aria-hidden="true">{'}'}</span></Link>
  {project && <Link className="top-project" to={projectHref(project.id)}>{project.name}</Link>}
  <button className="jump-button" onClick={search} title="Search Workspace" aria-keyshortcuts="Meta+k Control+k"><Search size={16}/><span>Search</span><span className="screen-reader"> Workspace</span><kbd aria-hidden="true">⌘ K</kbd></button>
 </header>;
}
function RepoDialog({close,submit,error,busy}:{close:()=>void;submit:(path:string)=>void;error:unknown;busy:boolean}) { const [path,setPath]=useState(''); return <Dialog title="Add a Repository" close={close}><p className="dialog-copy">Connect a local Git repository by its absolute path. Hypertrial will read its branch and base revision.</p><form onSubmit={e=>{e.preventDefault();submit(path);}}><label>Repository path<input autoFocus data-autofocus value={path} onChange={e=>setPath(e.target.value)} placeholder="/Users/you/projects/my-project" required/></label><ErrorNotice error={error}/><div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button><button className="button primary" disabled={busy || !path.trim()}>Add Repository</button></div></form></Dialog>; }
