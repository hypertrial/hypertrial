import type { ReactNode } from 'react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, NavLink, Route, Routes, useLocation, useMatch, useNavigate } from 'react-router-dom';
import { ChevronRight, FolderGit2, Inbox as InboxIcon, Plus, Search, Settings as SettingsIcon } from 'lucide-react';
import type { AuditUpdated, NeedsList, Project, QueueList, Settings, Snapshot, TaskBackend } from '@hypertrial/contracts';
import { bootstrap, getState, patch, post, request, RequestError } from './api';
import Inbox from './Inbox';
import ProjectPanel, { projectHref } from './ProjectPanel';
import SetupView from './SetupView';
import { Dialog, Empty, ErrorNotice } from './ui';

type Modal = 'repo' | 'task' | 'command' | null;
export default function App() {
 const client = useQueryClient(); const navigate = useNavigate(); const [session, setSession] = useState(false); const [sessionError, setSessionError] = useState<unknown>(); const [connected, setConnected] = useState(false); const [modal, setModal] = useState<Modal>(null); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const [navigationOpen, setNavigationOpen] = useState(false);
 const sidebarRef = useRef<HTMLElement>(null);
 const navigationTriggerRef = useRef<HTMLButtonElement>(null);
 const location = useLocation();
 const { search } = location;
 const streamSince = useRef<number | undefined>(undefined);
 const projectRoute = useMatch('/projects/:id');
 const priority = {projectId:projectRoute?.params.id,taskId:projectRoute ? new URLSearchParams(search).get('task') ?? undefined : undefined};
 const priorityRef = useRef(priority); priorityRef.current = priority;
 const connect = useCallback(() => {
   setSessionError(undefined);
   void bootstrap().then(() => setSession(true)).catch(setSessionError);
 }, []);
 useEffect(connect, [connect]);
 useEffect(() => { if (session) void client.invalidateQueries({queryKey:['state']}); }, [client, session, priority.projectId, priority.taskId]);
 const state = useQuery({
   queryKey: ['state'], enabled: session, refetchInterval: connected ? 15000 : 10000,
   queryFn: async ({ signal }) => {
    const snapshot = await getState(signal,priorityRef.current);
    const previous = client.getQueryData<Snapshot>(['state']);
    if (snapshot.observation && previous?.observation?.generation === snapshot.observation.generation && snapshot.revision < previous.revision) return previous;
    return snapshot;
   },
 });
 const queue = useQuery({ queryKey: ['queue'], enabled: session, queryFn: () => request<QueueList>('/queue') });
 const needs = useQuery({ queryKey: ['needs'], enabled: session, refetchInterval: connected ? 15000 : 10000, queryFn: () => request<NeedsList>('/needs') });
 useEffect(() => {
  if (!session) return;
  const events = new EventSource('/api/v1/events');
  let opening = 0;
  let synchronizing = false;
  let pendingNotification = false;
  const refresh = () => client.invalidateQueries({predicate: query => query.queryKey[0] !== 'project-readiness' && !(query.queryKey[0] === 'task-changes' && query.queryKey[2])}, {cancelRefetch: false});
  const refreshRuns = () => { void client.invalidateQueries({queryKey: ['audit']}); void client.invalidateQueries({queryKey: ['audits']}); void client.invalidateQueries({queryKey: ['queue']}); };
  events.onopen = async () => {
   const attempt = ++opening;
   synchronizing = true;
   pendingNotification = false;
   try {
    await client.cancelQueries({queryKey: ['state']});
    if (attempt !== opening) return;
    streamSince.current = Date.now();
    await client.fetchQuery({queryKey: ['state'], staleTime: 0, retry: false});
    refreshRuns();
    void client.invalidateQueries({queryKey: ['needs']});
    if (attempt === opening) setConnected(true);
   } catch {
    if (attempt === opening) setConnected(false);
   } finally {
    if (attempt === opening) {
     synchronizing = false;
     if (pendingNotification) void refresh();
    }
   }
  };
  events.onmessage = () => { if (synchronizing) pendingNotification = true; else void refresh(); };
  events.onerror = () => { opening++; synchronizing = false; streamSince.current = undefined; setConnected(false); };
  // Named events are not delivered to onmessage. The 15 s safety refetch for active audits is in RunView.
  events.addEventListener('audit', event => {
    const update: AuditUpdated = JSON.parse(event.data);
    client.setQueryData(['audit-log-bytes', update.auditId], update.logBytes);
    void client.invalidateQueries({queryKey: ['audit', update.auditId]});
    void client.invalidateQueries({queryKey: ['audits', update.workspaceId]});
    void client.invalidateQueries({queryKey: ['queue']});
    void client.invalidateQueries({queryKey: ['needs']});
  });
  // A run's progress carries its project, so the project's list and the run are refreshed (Autonomy.tsx).
  events.addEventListener('autonomy', event => {
    const update: {runId: string; projectId: string; logBytes: number} = JSON.parse(event.data);
    client.setQueryData(['autonomy-log-bytes', update.runId], update.logBytes);
    void client.invalidateQueries({queryKey: ['autonomy-run', update.runId]});
    void client.invalidateQueries({queryKey: ['autonomy', update.projectId]});
    void client.invalidateQueries({queryKey: ['needs']});
  });
  events.addEventListener('queue', () => { void client.invalidateQueries({queryKey: ['queue']}); void client.invalidateQueries({queryKey: ['needs']}); });
  return () => { opening++; streamSince.current = undefined; events.close(); };
 }, [session, client]);
 useEffect(() => {
  if (streamSince.current !== undefined && state.dataUpdatedAt >= streamSince.current && !state.error) setConnected(true);
 }, [state.dataUpdatedAt, state.error]);
 useEffect(() => { const handler = (e: KeyboardEvent) => { if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); setModal('command'); } }; window.addEventListener('keydown', handler); return () => window.removeEventListener('keydown', handler); }, []);
 useEffect(() => {
  if (!navigationOpen) return;
  const dismiss = (event: PointerEvent) => {
   if (!sidebarRef.current?.contains(event.target as Node)) {
    if (document.getElementById('workspace-navigation')?.contains(document.activeElement)) navigationTriggerRef.current?.focus();
    setNavigationOpen(false);
   }
  };
  document.addEventListener('pointerdown', dismiss);
  return () => document.removeEventListener('pointerdown', dismiss);
 }, [navigationOpen]);
 useEffect(() => { const theme = state.data?.settings.theme || 'system'; document.documentElement.dataset.theme = theme; }, [state.data?.settings.theme]);
 const act = async <T,>(path: string, body?: unknown): Promise<T | undefined> => { setBusy(true); setError(undefined); try { return await post<T>(path, body); } catch(e) { setError(e); return undefined; } finally { setBusy(false); void client.invalidateQueries({predicate: query => query.queryKey[0] !== 'project-readiness' && !(query.queryKey[0] === 'task-changes' && query.queryKey[2])}); } };
 // A 401 from /state means the server restarted (sessions are in memory), so it gets the same Dock sign-in state.
const signInError = sessionError ?? (!state.data && state.error instanceof RequestError && state.error.status === 401 ? state.error : undefined);
if (signInError) return <div className="startup"><div className="brand-mark">✳</div><h1>Can’t Connect to Duke</h1><p>Click Duke in the Dock to sign in.</p><ErrorNotice error={signInError}/><button className="button secondary" onClick={connect}>Try Again</button></div>;
 if (!state.data) return <div className="startup"><div className="brand-mark">✳</div><h1>Opening Your Workspace</h1>{state.error ? <><p>Couldn’t load workspace state.</p><ErrorNotice error={state.error}/><button className="button secondary" onClick={() => state.refetch()}>Try Again</button></> : <p>Connecting to the local Duke server…</p>}</div>;
 const data = state.data;
 const offline = !!data.observation && !(connected && !state.error);
 const needsItems = needs.data?.items ?? [];
 const needingProjects = new Set(needsItems.map(item => item.projectId));
 const allReady = data.readiness.every(check => check.status === 'ready');
 return <div className="app-shell">
  <a className="skip-link" href="#main-content">Skip to Workspace</a>
  <aside className="sidebar" ref={sidebarRef} onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setNavigationOpen(false); }} onKeyDown={event => { if (event.key === 'Escape' && navigationOpen) { event.preventDefault(); setNavigationOpen(false); navigationTriggerRef.current?.focus(); } }}>
   <div className="brand">
    <div className="brand-wordmark"><span aria-hidden="true">{'{'}</span> Hypertrial<span aria-hidden="true">{'}'}</span></div>
    <span className="brand-product">Duke <small>v0.1</small></span>
   </div>
   <button className="search-trigger" onClick={() => setModal('command')}><Search size={16}/><span>Search or Jump…</span><kbd>⌘ K</kbd></button>
   <button ref={navigationTriggerRef} className="navigation-trigger button secondary" type="button" aria-expanded={navigationOpen} aria-controls="workspace-navigation" onClick={() => setNavigationOpen(open => !open)}>Navigation</button>
   <div id="workspace-navigation" className="sidebar-navigation" data-open={navigationOpen} onClick={event => { if ((event.target as HTMLElement).closest('a') && window.matchMedia('(max-width: 720px)').matches) { setNavigationOpen(false); navigationTriggerRef.current?.focus(); } }}>
   <nav className="main-nav" aria-label="Workspace">
    <NavLink to="/" end><InboxIcon size={17}/> Needs You{needsItems.length > 0 && <span className="count">{needsItems.length}</span>}</NavLink>
   </nav>
   <div className="side-section">
    <div className="side-label">Projects<button className="icon-button" title="Add Repository" aria-label="Add Repository" onClick={() => setModal('repo')}><Plus size={15}/></button></div>
    {data.projects.map(p => <NavLink className="project-link" to={projectHref(p.id)} key={p.id}>
     <span className="project-icon"><FolderGit2 size={15}/></span><span>{p.name}</span>{needingProjects.has(p.id) && <><span className="readiness-dot" data-status="missing" aria-hidden="true"/><span className="visually-hidden"> (Needs You)</span></>}<ChevronRight size={14}/>
    </NavLink>)}
   </div>
   <nav className="main-nav" aria-label="Settings">
    <NavLink to="/settings"><SettingsIcon size={17}/> Settings<span className="readiness-dot" data-status={allReady ? 'ready' : 'missing'} aria-hidden="true"/></NavLink>
   </nav>
   </div>
   {!connected && <div className="sidebar-bottom" role="status">Live updates paused</div>}
  </aside>
  <main className="main" id="main-content" tabIndex={-1}>
   {state.error && <div className="connection-banner" role="status">Workspace data may be stale. <button className="text-button" onClick={() => void state.refetch()}>Refresh</button></div>}
   <Routes>
    <Route path="/" element={<Inbox data={data} needs={needs} queue={queue.data?.entries ?? []} demo={() => act('/demo')} add={() => setModal('repo')} newTask={() => setModal('task')} busy={busy} error={error} connected={connected && !state.error}/>}/>
    <Route path="/projects/:id" element={<ProjectPanel key={projectRoute?.params.id} data={data} needs={needs.data} needsFailed={needs.isError} retryNeeds={() => void needs.refetch()} act={act} busy={busy} error={error} connected={connected && !state.error} newTask={() => setModal('task')}/>}/>
    <Route path="/settings" element={<SettingsPage settings={data.settings} models={data.models}><SetupView data={data} act={act} busy={busy} error={error}/></SettingsPage>}/>
    <Route path="*" element={<Empty title="Page Not Found"><Link to="/">Return to Needs You</Link></Empty>}/>
   </Routes>
  </main>
 {modal === 'repo' && <RepoDialog close={() => {setModal(null); setError(undefined);}} error={error} busy={busy} offline={offline} submit={async path => {const result = await act<Project>('/projects',{path}); if(result) {setModal(null); navigate(projectHref(result.id));}}}/>}
 {modal === 'task' && <TaskDialog data={data} close={() => {setModal(null); setError(undefined);}} error={error} busy={busy} offline={offline} submit={async body => {
  const result = await act<{id:string}>('/tasks',body);
  if (result) {
   setModal(null);
   navigate(projectHref((body as {projectId: string}).projectId, 'task', result.id));
  }
 }}/>}
 {modal === 'command' && <CommandDialog data={data} close={() => setModal(null)} go={path => {setModal(null); navigate(path);}} action={m => setModal(m)}/>}
 </div>;
}
function RepoDialog({close,submit,error,busy,offline}:{close:()=>void;submit:(path:string)=>void;error:unknown;busy:boolean;offline:boolean}) { const [path,setPath]=useState(''); return <Dialog title="Add a Repository" close={close}><p className="dialog-copy">Connect a local Git repository by its absolute path. Duke will inspect its project contract.</p><form onSubmit={e=>{e.preventDefault();submit(path);}}><label>Repository path<input autoFocus data-autofocus value={path} onChange={e=>setPath(e.target.value)} placeholder="/Users/you/projects/my-project" required/></label><ErrorNotice error={error}/><div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button><button className="button primary" disabled={busy || offline || !path.trim()}>Add Repository</button></div></form></Dialog>; }
// Claude is the default backend, offered only once it is signed in and its sandbox probe has passed.
const claudeChecks = ['claude', 'claude-sandbox'];
function TaskDialog({data,close,submit,error,busy,offline}:{data:Snapshot;close:()=>void;submit:(body:unknown)=>void;error:unknown;busy:boolean;offline:boolean}) {
 const location=useLocation();
 const [projectId,setProject]=useState(data.projects.find(p => location.pathname === '/projects/'+encodeURIComponent(p.id))?.id || data.projects[0]?.id || '');
 const [title,setTitle]=useState(''); const [goal,setGoal]=useState('');
 // Codex keeps the Settings defaults; Claude has one fixed model and effort.
 const modelsFor=(next:TaskBackend)=>next==='claude'?data.claudeModels:data.models;
 const defaults=(next:TaskBackend)=>{ const stored=next==='codex'?data.settings:{model:'',effort:''}; const id=stored.model||modelsFor(next)[0]?.id||''; return {id, effort:stored.effort||modelsFor(next).find(m=>m.id===id)?.defaultEffort||''}; };
 const claudeReady=claudeChecks.every(id=>data.readiness.find(check=>check.id===id)?.status==='ready');
 const claudeReason=data.readiness.find(check=>claudeChecks.includes(check.id)&&check.status!=='ready')?.detail ?? 'Claude readiness is unknown.';
 // New Task starts on Claude only while it is ready; otherwise it starts on Codex.
 const initialBackend:TaskBackend=claudeReady?'claude':'codex';
 const [backend,setBackend]=useState<TaskBackend>(initialBackend);
 const [model,setModel]=useState(()=>defaults(initialBackend).id);
 const [effort,setEffort]=useState(()=>defaults(initialBackend).effort);
 const models=modelsFor(backend);
 const current=models.find(m=>m.id===model);
 const chooseBackend=(next:TaskBackend)=>{ const chosen=defaults(next); setBackend(next); setModel(chosen.id); setEffort(chosen.effort); };
 return <Dialog title="Start a New Task" close={close}><p className="dialog-copy">Describe the outcome you want. Duke will work from the project’s current base.</p><form onSubmit={e=>{e.preventDefault();submit({projectId,title,goal,backend,model,effort});}}><label>Project<select aria-label="Project" value={projectId} onChange={e=>setProject(e.target.value)}>{data.projects.map(p=><option value={p.id} key={p.id}>{p.name}</option>)}</select></label><label>Title<input autoFocus data-autofocus required maxLength={160} value={title} onChange={e=>setTitle(e.target.value)} placeholder="A short name for this work"/></label><label>What should the agent do?<textarea required maxLength={24000} rows={5} value={goal} onChange={e=>setGoal(e.target.value)} placeholder="Describe the goal, context, and any constraints…"/></label><div className="form-grid"><label>Backend<select aria-label="Backend" value={backend} aria-describedby={claudeReady?undefined:'new-task-claude-reason'} onChange={e=>chooseBackend(e.target.value as TaskBackend)}><option value="claude" disabled={!claudeReady}>Claude (Haiku 5.5)</option><option value="codex">Codex</option></select></label><label>Model<select aria-label="Model" value={model} disabled={backend==='claude'} onChange={e=>{setModel(e.target.value);setEffort(models.find(m=>m.id===e.target.value)?.defaultEffort || '');}}>{!models.length && <option value="">Unavailable</option>}{model && !current && <option value={model}>{model} (unavailable)</option>}{models.map(m=><option value={m.id} key={m.id}>{m.name}</option>)}</select></label><label>Effort<select aria-label="Effort" value={effort} disabled={backend==='claude'} onChange={e=>setEffort(e.target.value)}>{!current?.efforts.length && <option value="">Unavailable</option>}{effort && !current?.efforts.includes(effort) && <option value={effort}>{effort} (unavailable)</option>}{current?.efforts.map(v=><option key={v}>{v}</option>)}</select></label></div>{!claudeReady && <p className="notice" id="new-task-claude-reason">Claude is not ready: {claudeReason} <Link to="/settings" onClick={close}>Open Settings</Link></p>}{!models.length && <p className="notice">No models are available. Check provider readiness before starting work.</p>}<ErrorNotice error={error}/><div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button><button className="button primary" disabled={busy || offline || !projectId || !title.trim() || !goal.trim() || !current || !current.efforts.includes(effort) || (backend==='claude' && !claudeReady)}>Start Task</button></div></form></Dialog>; }
function SettingsPage({settings,models,children}:{settings:Settings;models:Snapshot['models'];children:ReactNode}) {
 const client=useQueryClient();
 const [edits,setEdits]=useState<Partial<Settings>>({});
 const [savedEdits,setSavedEdits]=useState<{values:Partial<Settings>; observation?:number}>();
 const observation=client.getQueryState(['state'])?.dataUpdateCount;
 const confirmed=savedEdits && savedEdits.observation===observation ? {...settings,...savedEdits.values} : settings;
 const draft={...confirmed,...edits};
 const [error,setError]=useState<unknown>();
 const [saved,setSaved]=useState(false);
 const [saving,setSaving]=useState(false);
 const model=models.find(m=>m.id===draft.model);
 const edit=(changes:Partial<Settings>)=>{
  setEdits(previous=>{
   const next={...previous,...changes};
   for (const key of Object.keys(changes) as (keyof Settings)[]) {
    if(next[key]===confirmed[key] && (key!=='effort' || next.model===undefined)) delete next[key];
   }
   return next;
  });
 };
 const save=async(e:React.FormEvent)=>{
  e.preventDefault();
  if(saving) return;
  setSaving(true);
  setSaved(false);
  setError(undefined);
  try {
   await patch('/settings',edits);
   // Keep confirmed edits on screen until the next successful workspace read.
   const savedAt=client.getQueryState(['state'])?.dataUpdateCount;
   setSavedEdits(previous => ({
    values:previous?.observation===savedAt ? {...previous?.values,...edits} : edits,
    observation:savedAt,
   }));
   setEdits({});
   setSaved(true);
   await client.invalidateQueries({queryKey:['state']});
  } catch(e) { setError(e); }
  finally { setSaving(false); }
 };
 return <div className="page settings-page"><div className="eyebrow"><span className="eyebrow-line"/> Workspace</div><h1>Settings</h1><p className="page-description">Choose how Duke looks and runs on this machine.</p><form onSubmit={save} onChange={()=>setSaved(false)} aria-busy={saving}><fieldset className="settings-fields" disabled={saving}><section className="settings-section"><div><h2>Appearance</h2><p>Choose a theme or follow your system.</p></div><label>Theme<select aria-label="Theme" value={draft.theme} onChange={e=>edit({theme:e.target.value as Settings['theme']})}><option value="system">System</option><option value="light">Light</option><option value="dark">Dark</option></select></label></section><section className="settings-section"><div><h2>Task Defaults</h2><p>Defaults can be changed for each new task.</p></div><div><label>Model<select aria-label="Model" value={draft.model} onChange={e=>{const modelId=e.target.value;const effort=modelId===confirmed.model ? confirmed.effort : models.find(m=>m.id===modelId)?.defaultEffort || '';edit({model:modelId,effort});}}><option value="">{models.length ? 'Automatic' : 'Unavailable'}</option>{draft.model && !model && <option value={draft.model}>{draft.model} (unavailable)</option>}{models.map(m=><option value={m.id} key={m.id}>{m.name}</option>)}</select></label><label>Effort<select aria-label="Effort" value={draft.effort} onChange={e=>edit({effort:e.target.value})}><option value="">{models.length ? 'Model default' : 'Unavailable'}</option>{draft.effort && !model?.efforts.includes(draft.effort) && <option value={draft.effort}>{draft.effort} (unavailable)</option>}{model?.efforts.map(e=><option key={e}>{e}</option>)}</select></label><label>Concurrent tasks<input type="number" min="1" max="4" value={draft.concurrency} onChange={e=>edit({concurrency:Number(e.target.value)})}/></label></div></section><ErrorNotice error={error}/><div className="settings-save">{saved && <span role="status">Settings saved</span>}<button className="button primary" disabled={saving}>{saving ? 'Saving…' : 'Save Settings'}</button></div></fieldset></form><section className="this-mac" aria-labelledby="this-mac-title"><h2 className="eyebrow" id="this-mac-title"><span className="eyebrow-line"/> This Mac</h2>{children}</section></div>;
}
function CommandDialog({data,close,go,action}:{data:Snapshot;close:()=>void;go:(path:string)=>void;action:(m:Modal)=>void}) { const [query,setQuery]=useState(''); const items=[{label:'Needs You',run:()=>go('/')},{label:'Settings',run:()=>go('/settings')},{label:'Add Repository',run:()=>action('repo')},...(data.projects.length ? [{label:'New Task',run:()=>action('task')}] : []),...data.projects.map(p=>({label:p.name,run:()=>go('/projects/'+p.id)})),...data.tasks.map(t=>({label:t.title,run:()=>go(projectHref(t.projectId,'task',t.id))}))].filter(x=>x.label.toLowerCase().includes(query.toLowerCase())); return <Dialog title="Jump To" close={close}><div className="command-search"><Search size={18}/><input aria-label="Search projects, tasks, and actions" autoFocus data-autofocus value={query} onChange={e=>setQuery(e.target.value)} placeholder="Search projects, tasks, and actions" onKeyDown={e=>{if(e.key==='Enter')items[0]?.run();}}/></div><div className="command-results">{items.map((item,i)=><button key={i} onClick={item.run}>{item.label}<ChevronRight size={15}/></button>)}{!items.length && <p>No matches found.</p>}</div><div className="command-hint">Press Enter to open the first result <kbd>esc</kbd> to close</div></Dialog>; }
