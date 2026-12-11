import type { ReactNode } from 'react';
import { useCallback, useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, NavLink, Route, Routes, useNavigate } from 'react-router-dom';
import { ChevronRight, FolderGit2, Inbox as InboxIcon, Plus, Settings as SettingsIcon } from 'lucide-react';
import type { NeedsList, Project, Settings, SystemStatus } from '@hypertrial/contracts';
import { bootstrap, getState, onAuditEvent, patch, post, request, RequestError } from './api';
import AuditPage from './AuditPage';
import AuditSetup from './AuditSetup';
import Inbox from './Inbox';
import ProjectPanel, { projectHref } from './ProjectPanel';
import SetupView from './SetupView';
import { Dialog, Empty, ErrorNotice } from './ui';

export default function App() {
 const client = useQueryClient(); const navigate = useNavigate();
 const [session, setSession] = useState(false); const [sessionError, setSessionError] = useState<unknown>(); const [connected, setConnected] = useState(false);
 const [repoOpen, setRepoOpen] = useState(false); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const connect = useCallback(() => {
   setSessionError(undefined);
   void bootstrap().then(() => setSession(true)).catch(setSessionError);
 }, []);
 useEffect(connect, [connect]);
 const state = useQuery({ queryKey: ['state'], enabled: session, refetchInterval: connected ? 15000 : 10000, queryFn: ({ signal }) => getState(signal) });
 const needs = useQuery({ queryKey: ['needs'], enabled: session, refetchInterval: connected ? 15000 : 10000, queryFn: () => request<NeedsList>('/needs') });
 // The sidebar shows the Hypertrial version; Settings reads the same query.
 const system = useQuery({ queryKey: ['system'], enabled: session, queryFn: () => request<SystemStatus>('/system'), retry: false });
 // The stream names a new revision; every query on screen refetches what it shows.
 useEffect(() => {
  if (!session) return;
  const events = new EventSource('/api/v1/events');
  events.onopen = () => { setConnected(true); void client.invalidateQueries(); };
  events.onmessage = () => { void client.invalidateQueries(); };
  events.onerror = () => setConnected(false);
  // An audit event names the audit that changed; its page and specification refetch.
  const stopAudit = onAuditEvent(events, () => { void client.invalidateQueries({ queryKey: ['audit'] }); void client.invalidateQueries({ queryKey: ['cas'] }); });
  return () => { stopAudit(); events.close(); };
 }, [session, client]);
 useEffect(() => { document.documentElement.dataset.theme = state.data?.settings.theme || 'system'; }, [state.data?.settings.theme]);
 const act = async <T,>(path: string, body?: unknown): Promise<T | undefined> => { setBusy(true); setError(undefined); try { return await post<T>(path, body); } catch(e) { setError(e); return undefined; } finally { setBusy(false); void client.invalidateQueries(); } };
 // A 401 from /state means the server restarted (sessions are in memory), so it gets the same Dock sign-in state.
 const signInError = sessionError ?? (!state.data && state.error instanceof RequestError && state.error.status === 401 ? state.error : undefined);
 if (signInError) return <div className="startup"><div className="brand-mark">✳</div><h1>Can’t Connect to Duke</h1><p>Click Duke in the Dock to sign in.</p><ErrorNotice error={signInError}/><button className="button secondary" onClick={connect}>Try Again</button></div>;
 if (!state.data) return <div className="startup"><div className="brand-mark">✳</div><h1>Opening Your Workspace</h1>{state.error ? <><p>Couldn’t load workspace state.</p><ErrorNotice error={state.error}/><button className="button secondary" onClick={() => state.refetch()}>Try Again</button></> : <p>Connecting to the local Duke server…</p>}</div>;
 const data = state.data;
 const needsItems = needs.data?.items ?? [];
 const allReady = data.readiness.every(check => check.status === 'ready');
 return <div className="app-shell">
  <a className="skip-link" href="#main-content">Skip to Workspace</a>
  <aside className="sidebar">
   <div className="brand">
    <div className="brand-wordmark"><span aria-hidden="true">{'{'}</span> Hypertrial<span aria-hidden="true">{'}'}</span></div>
    <span className="brand-product">Duke {system.data && <small>v{system.data.core.version}</small>}</span>
   </div>
   <nav className="main-nav" aria-label="Workspace">
    <NavLink to="/" end><InboxIcon size={17}/> Needs You{needsItems.length > 0 && <span className="count">{needsItems.length}</span>}</NavLink>
   </nav>
   <div className="side-section">
    <div className="side-label">Projects<button className="icon-button" title="Add Repository" aria-label="Add Repository" onClick={() => setRepoOpen(true)}><Plus size={15}/></button></div>
    {data.projects.map(p => <NavLink className="project-link" to={projectHref(p.id)} key={p.id}>
     <span className="project-icon"><FolderGit2 size={15}/></span><span>{p.name}</span><ChevronRight size={14}/>
    </NavLink>)}
   </div>
   <nav className="main-nav" aria-label="Settings">
    <NavLink to="/settings"><SettingsIcon size={17}/> Settings<span className="readiness-dot" data-status={allReady ? 'ready' : 'missing'} aria-hidden="true"/></NavLink>
   </nav>
   {!connected && <div className="sidebar-bottom" role="status">Live updates paused</div>}
  </aside>
  <main className="main" id="main-content" tabIndex={-1}>
   {state.error && <div className="connection-banner" role="status">Workspace data may be stale. <button className="text-button" onClick={() => void state.refetch()}>Refresh</button></div>}
   <Routes>
    <Route path="/" element={<Inbox data={data} needs={needs} add={() => setRepoOpen(true)}/>}/>
    <Route path="/projects/:id" element={<ProjectPanel data={data}/>}/>
    <Route path="/projects/:id/audits/new" element={<AuditSetup data={data}/>}/>
    <Route path="/projects/:id/audits/:auditId" element={<AuditPage data={data}/>}/>
    <Route path="/settings" element={<SettingsPage settings={data.settings}><SetupView act={act} busy={busy} error={error}/></SettingsPage>}/>
    <Route path="*" element={<Empty title="Page Not Found"><Link to="/">Return to Needs You</Link></Empty>}/>
   </Routes>
  </main>
  {repoOpen && <RepoDialog close={() => {setRepoOpen(false); setError(undefined);}} error={error} busy={busy} submit={async path => {const result = await act<Project>('/projects', {path}); if (result) {setRepoOpen(false); navigate(projectHref(result.id));}}}/>}
 </div>;
}
function RepoDialog({close,submit,error,busy}:{close:()=>void;submit:(path:string)=>void;error:unknown;busy:boolean}) { const [path,setPath]=useState(''); return <Dialog title="Add a Repository" close={close}><p className="dialog-copy">Connect a local Git repository by its absolute path. Duke will read its branch and base revision.</p><form onSubmit={e=>{e.preventDefault();submit(path);}}><label>Repository path<input autoFocus data-autofocus value={path} onChange={e=>setPath(e.target.value)} placeholder="/Users/you/projects/my-project" required/></label><ErrorNotice error={error}/><div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button><button className="button primary" disabled={busy || !path.trim()}>Add Repository</button></div></form></Dialog>; }
function SettingsPage({settings,children}:{settings:Settings;children:ReactNode}) {
 const client = useQueryClient();
 const [error,setError]=useState<unknown>();
 const theme=async(value:Settings['theme'])=>{
  setError(undefined);
  try { await patch('/settings',{theme:value}); await client.invalidateQueries({queryKey:['state']}); }
  catch(e) { setError(e); }
 };
 return <div className="page settings-page"><div className="eyebrow"><span className="eyebrow-line"/> Workspace</div><h1>Settings</h1><p className="page-description">Choose how Duke looks and runs on this machine.</p><section className="settings-section"><div><h2>Appearance</h2><p>Choose a theme or follow your system.</p></div><label>Theme<select aria-label="Theme" value={settings.theme} onChange={e=>void theme(e.target.value as Settings['theme'])}><option value="system">System</option><option value="light">Light</option><option value="dark">Dark</option></select></label></section><ErrorNotice error={error}/><section className="this-mac" aria-labelledby="this-mac-title"><h2 className="eyebrow" id="this-mac-title"><span className="eyebrow-line"/> This Mac</h2>{children}</section></div>;
}
