import { useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, NavLink, Outlet, Route, Routes, useLocation, useMatch, useNavigate, useOutletContext, useParams } from 'react-router-dom';
import { Activity, ChevronRight, FolderGit2, Home, Plus, Search, Settings as SettingsIcon } from 'lucide-react';
import type { DecisionReview, Project, ReadinessCheck, Settings, Snapshot } from '@hypertrial/contracts';
import { bootstrap, getState, patch, post } from './api';
import TaskView, { DecisionDialog } from './TaskView';
import MentatSession from './MentatSession';
import FlightBoard from './FlightBoard';
import ContractClaims from './ContractClaims';
import { Dialog, Empty, ErrorNotice, short } from './ui';

type Modal = 'repo' | 'task' | 'command' | null;
const readinessStatuses: Record<ReadinessCheck['status'], string> = {
 ready: 'Ready', missing: 'Missing', error: 'Error', unknown: 'Unknown',
};
export default function App() {
 const client = useQueryClient(); const navigate = useNavigate(); const [session, setSession] = useState(false); const [sessionError, setSessionError] = useState<unknown>(); const [connected, setConnected] = useState(false); const [modal, setModal] = useState<Modal>(null); const [error, setError] = useState<unknown>(); const [busy, setBusy] = useState(false);
 const { search } = useLocation();
 const projectRoute = useMatch('/projects/:id');
 useEffect(() => { bootstrap().then(() => setSession(true)).catch(setSessionError); }, []);
 const state = useQuery({queryKey:['state'], queryFn:getState, enabled:session, refetchInterval: connected ? 15000 : 10000});
 useEffect(() => { if (!session) return; const events = new EventSource('/api/v1/events'); events.onopen = () => setConnected(true); events.onmessage = () => { client.invalidateQueries({predicate: query => query.queryKey[0] !== 'mentat-session'}); }; events.onerror = () => setConnected(false); return () => events.close(); }, [session, client]);
 useEffect(() => { const handler = (e: KeyboardEvent) => { if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); setModal('command'); } }; window.addEventListener('keydown', handler); return () => window.removeEventListener('keydown', handler); }, []);
 useEffect(() => { const theme = state.data?.settings.theme || 'system'; document.documentElement.dataset.theme = theme; }, [state.data?.settings.theme]);
 const act = async <T,>(path: string, body?: unknown): Promise<T | undefined> => { setBusy(true); setError(undefined); try { const result = await post<T>(path, body); await client.invalidateQueries(); return result; } catch(e) { setError(e); return undefined; } finally { setBusy(false); } };
 if (sessionError) return <div className="startup"><div className="brand-mark">✳</div><h1>Can’t Connect to Cockpit</h1><p>Open Cockpit from its local launch link and make sure the server is running.</p><ErrorNotice error={sessionError}/></div>;
 if (!state.data) return <div className="startup"><div className="brand-mark">✳</div><h1>Opening Your Workspace</h1>{state.error ? <><p>Couldn’t load workspace state.</p><ErrorNotice error={state.error}/><button className="button secondary" onClick={() => state.refetch()}>Try Again</button></> : <p>Connecting to the local Cockpit server…</p>}</div>;
 const data = state.data;
 return <div className="app-shell">
  <aside className="sidebar">
   <div className="brand">
    <div className="brand-wordmark"><span aria-hidden="true">{'{'}</span> Hypertrial<span aria-hidden="true">{'}'}</span></div>
    <span className="brand-product">Cockpit <small>v0.1</small></span>
   </div>
   <button className="search-trigger" onClick={() => setModal('command')}><Search size={16}/><span>Search or Jump…</span><kbd>⌘ K</kbd></button>
   <nav className="main-nav" aria-label="Workspace">
    <NavLink to="/" end><Home size={17}/> Overview</NavLink>
    <NavLink to="/settings"><SettingsIcon size={17}/> Settings</NavLink>
    {data.mentatSessionMonitoring && <NavLink to="/mentat-session"><Activity size={17}/> Mentat Session</NavLink>}
   </nav>
   <div className="side-section">
    <div className="side-label">Projects</div>
    {data.projects.map(p => <NavLink className="project-link" to={'/projects/' + encodeURIComponent(p.id)} key={p.id}>
     <span className="project-icon"><FolderGit2 size={15}/></span><span>{p.name}</span><ChevronRight size={14}/>
    </NavLink>)}
   </div>
   <div className="sidebar-bottom">Local workspace</div>
  </aside>
  <a className="skip-link" href="#main-content">Skip to Workspace</a>
  <main className="main" id="main-content" tabIndex={-1}>
   <div className="topbar">
    <div className="panel-readiness" aria-label="Workspace Readiness">
     <span className="readiness-indicator"><span className={'readiness-dot ' + (connected ? 'ready' : 'unknown')}/>{connected ? 'Live Updates' : 'Live Updates Paused'}</span>
     {data.readiness.map(check => check.status === 'ready'
      ? <span className="readiness-indicator" key={check.id} title={check.detail}>
       <span className={'readiness-dot ' + check.status}/>{check.label}: {readinessStatuses[check.status]}
      </span>
      : <details className="readiness-disclosure" key={check.id} name="workspace-readiness">
       <summary className="readiness-indicator">
        <span className={'readiness-dot ' + check.status}/>{check.label}: {readinessStatuses[check.status]}
        <ChevronRight className="readiness-chevron" size={13} aria-hidden="true"/>
       </summary>
       <p>{check.detail}</p>
      </details>)}
    </div>
    <div className="top-actions">
     {data.projects.length > 0 && <button className="button ghost" onClick={() => setModal('repo')}><Plus size={15}/> Add Repository</button>}
     <button className="button primary" disabled={!data.projects.length} onClick={() => setModal('task')}><Plus size={15}/> New Task</button>
    </div>
   </div>
   {state.error && <div className="connection-banner" role="status">Workspace data may be stale. <button className="text-button" onClick={() => void state.refetch()}>Refresh</button></div>}
   <Routes>
    <Route path="/" element={<Workspace data={data} demo={() => act('/demo')} add={() => setModal('repo')} busy={busy} error={error}/>}>
     <Route index element={null}/>
     <Route path="tasks/:id" element={<TaskRoute data={data}/>}/>
    </Route>
    <Route path="/projects/:id" element={<ProjectPage key={projectRoute?.params.id} data={data} act={act} busy={busy} error={error}/>}/>
    <Route path="/mentat-session" element={data.mentatSessionMonitoring ? <MentatSession/> : <Empty title="Page Not Found"><Link to="/">Return to the Board</Link></Empty>}/>
    <Route path="/settings" element={<SettingsPage settings={data.settings} models={data.models} refresh={() => client.invalidateQueries()}/>}/>
    <Route path="*" element={<Empty title="Page Not Found"><Link to="/">Return to the Board</Link></Empty>}/>
   </Routes>
  </main>
 {modal === 'repo' && <RepoDialog close={() => {setModal(null); setError(undefined);}} error={error} busy={busy} submit={async path => {const result = await act<Project>('/projects',{path}); if(result) {setModal(null); navigate('/projects/' + result.id);}}}/>}
 {modal === 'task' && <TaskDialog data={data} close={() => {setModal(null); setError(undefined);}} error={error} busy={busy} submit={async body => {
  const result = await act<{id:string}>('/tasks',body);
  if (result) {
   const boardParams = new URLSearchParams(search);
   boardParams.delete('tab');
   setModal(null);
   navigate({ pathname: '/tasks/' + encodeURIComponent(result.id), search: boardParams.toString() });
  }
 }}/>}
 {modal === 'command' && <CommandDialog data={data} close={() => setModal(null)} go={path => {setModal(null); navigate(path);}} action={m => setModal(m)}/>}
 </div>;
}
function Workspace({data,demo,add,busy,error}:{data:Snapshot;demo:()=>void;add:()=>void;busy:boolean;error:unknown}) {
 const location=useLocation(); const match=useMatch('/tasks/:id'); const selectedId=match?.params.id; const [expanded,setExpanded]=useState(false);
 const boardRef=useRef<HTMLDivElement>(null); const selectedRef=useRef<string | undefined>(undefined); const scrollRef=useRef(0);
 useEffect(() => {
  if(selectedId) { selectedRef.current=selectedId; setExpanded(false); document.getElementById('task-inspector-title')?.focus(); }
  else if(selectedRef.current) { if(boardRef.current) boardRef.current.scrollTop=scrollRef.current; const link=Array.from(boardRef.current?.querySelectorAll<HTMLAnchorElement>('[data-task-id]') || []).find(a=>a.dataset.taskId===selectedRef.current); (link || document.getElementById('board-title'))?.focus(); selectedRef.current=undefined; }
 },[selectedId]);
 const boardParams=new URLSearchParams(location.search); boardParams.delete('tab'); const boardHref='/' + (boardParams.size ? '?'+boardParams.toString() : '');
 return <div className={'flight-workspace' + (selectedId ? ' has-inspector' : '') + (expanded ? ' is-expanded' : '')}><FlightBoard data={data} selectedId={selectedId} scrollRef={boardRef} onSelect={() => { if(boardRef.current) scrollRef.current=boardRef.current.scrollTop; }} demo={demo} add={add} busy={busy} error={error}/>{selectedId && <div className="flight-inspector"><Outlet context={{boardHref,expanded,onToggleExpanded:()=>setExpanded(v=>!v)}}/></div>}</div>;
}
function TaskRoute({data}:{data:Snapshot}) { const {id} = useParams(); const task = data.tasks.find(t=>t.id===id); const context=useOutletContext<{boardHref:string;expanded:boolean;onToggleExpanded:()=>void}>(); return task ? <TaskView key={task.id} task={task} project={data.projects.find(p=>p.id===task.projectId)} {...context}/> : <Empty title="Task Not Found">This task is not in the current workspace. <Link to={context.boardHref}>Return to Overview</Link>.</Empty>; }
const contractStatuses = { 'needs-approval': 'Needs approval', approved: 'Contract approved', error: 'Contract error', unconfigured: 'Contract unconfigured' } as const;
function ProjectPage({data,act,busy,error}:{
 data:Snapshot; act:<T>(path:string,body?:unknown)=>Promise<T|undefined>; busy:boolean; error:unknown;
}) {
 const {id} = useParams();
 const navigate = useNavigate();
 const project = data.projects.find(p => p.id === id);
 const [review,setReview] = useState<DecisionReview>();
 const reviewOpener = useRef<HTMLElement|null>(null);
 if (!project) return <Empty title="Project Not Found"><Link to="/">Return to the Board</Link></Empty>;
 const contract = project.contract;
 const projectScope = '/projects/' + encodeURIComponent(project.id);
 return <div className="page project-page">
  <Link className="back-link" to="/">‹ Back to Board</Link>
  <div className="project-header">
   <h1>{project.name}</h1>
   <Link className="button secondary" to={'/?' + new URLSearchParams({project: project.id})}>View Project Tasks</Link>
  </div>
  <ErrorNotice error={error}/>
  <section className="content-section">
   <div className="section-heading">
    <h2>Contract</h2>
    {contract.status === 'needs-approval' && <button className="button secondary" disabled={busy} onClick={async event => {
     reviewOpener.current = event.currentTarget;
     const result = await act<DecisionReview>(projectScope + '/approval/prepare');
     if (result) setReview(result);
    }}>Review Contract</button>}
   </div>
   <div className="contract-readout" aria-label="Contract status and scope">
    <span className={`contract-readout-status ${contract.status}`}><span aria-hidden="true" />{contractStatuses[contract.status]}</span>
    <span>{contract.runner === 'docker' ? 'Docker' : 'Host'}</span>
    <span>Base <code>{short(project.baseRevision)}</code></span>
   </div>
   {contract.detail ? <p className="notice">{contract.detail}</p> : contract.status === 'unconfigured' && <p className="notice">Add a committed contract to verify candidates.</p>}
   {(contract.claims.length > 0 || contract.status === 'approved') && <ContractClaims claims={contract.claims}/>}
   <details className="project-contract-details">
    <summary>Exact Scope</summary>
    <dl className="review-scope">
     <div><dt>Repository</dt><dd>{project.path}</dd></div>
     <div><dt>Branch</dt><dd>{project.branch || 'Unavailable'}</dd></div>
     <div><dt>Base Revision</dt><dd>{project.baseRevision}</dd></div>
     {contract.digest && <div><dt>Contract Digest</dt><dd>{contract.digest}</dd></div>}
     {contract.approvedSource && <div><dt>Approved By</dt><dd>{contract.approvedSource}</dd></div>}
    </dl>
   </details>
   {project.demo && <button className="button secondary" disabled={busy || contract.status !== 'approved'} onClick={async () => {
    const result = await act<{id:string}>(projectScope + '/baseline');
    if (result) navigate('/tasks/' + encodeURIComponent(result.id));
   }}>Verify Baseline Without a Coding Agent</button>}
  </section>
  {review && <DecisionDialog review={review} error={error} returnFocus={reviewOpener.current} close={() => setReview(undefined)} confirm={async () => {
   const result = await act(projectScope + '/approval', {token: review.token});
   if (result !== undefined) setReview(undefined);
  }}/>}
 </div>;
}
function RepoDialog({close,submit,error,busy}:{close:()=>void;submit:(path:string)=>void;error:unknown;busy:boolean}) { const [path,setPath]=useState(''); return <Dialog title="Add a Repository" close={close}><p className="dialog-copy">Connect a local Git repository by its absolute path. Cockpit will inspect its project contract.</p><form onSubmit={e=>{e.preventDefault();submit(path);}}><label>Repository path<input autoFocus data-autofocus value={path} onChange={e=>setPath(e.target.value)} placeholder="/Users/you/projects/my-project" required/></label><ErrorNotice error={error}/><div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button><button className="button primary" disabled={busy || !path.trim()}>Add Repository</button></div></form></Dialog>; }
function TaskDialog({data,close,submit,error,busy}:{data:Snapshot;close:()=>void;submit:(body:unknown)=>void;error:unknown;busy:boolean}) { const location=useLocation(); const filteredProject=new URLSearchParams(location.search).get('project'); const [projectId,setProject]=useState(data.projects.find(p => location.pathname === '/projects/'+encodeURIComponent(p.id) || p.id===filteredProject)?.id || data.projects[0]?.id || ''); const [title,setTitle]=useState(''); const [goal,setGoal]=useState(''); const [model,setModel]=useState(data.settings.model || data.models[0]?.id || ''); const current=data.models.find(m=>m.id===model); const [effort,setEffort]=useState(data.settings.effort || current?.defaultEffort || ''); return <Dialog title="Start a New Task" close={close}><p className="dialog-copy">Describe the outcome you want. Cockpit will work from the project’s current base.</p><form onSubmit={e=>{e.preventDefault();submit({projectId,title,goal,model,effort});}}><label>Project<select aria-label="Project" value={projectId} onChange={e=>setProject(e.target.value)}>{data.projects.map(p=><option value={p.id} key={p.id}>{p.name}</option>)}</select></label><label>Title<input autoFocus data-autofocus required maxLength={160} value={title} onChange={e=>setTitle(e.target.value)} placeholder="A short name for this work"/></label><label>What should the agent do?<textarea required maxLength={24000} rows={5} value={goal} onChange={e=>setGoal(e.target.value)} placeholder="Describe the goal, context, and any constraints…"/></label><div className="form-grid"><label>Model<select aria-label="Model" value={model} onChange={e=>{setModel(e.target.value);setEffort(data.models.find(m=>m.id===e.target.value)?.defaultEffort || '');}}>{!data.models.length && <option value="">Unavailable</option>}{model && !current && <option value={model}>{model} (unavailable)</option>}{data.models.map(m=><option value={m.id} key={m.id}>{m.name}</option>)}</select></label><label>Effort<select aria-label="Effort" value={effort} onChange={e=>setEffort(e.target.value)}>{!current?.efforts.length && <option value="">Unavailable</option>}{effort && !current?.efforts.includes(effort) && <option value={effort}>{effort} (unavailable)</option>}{current?.efforts.map(v=><option key={v}>{v}</option>)}</select></label></div>{!data.models.length && <p className="notice">No models are available. Check provider readiness before starting work.</p>}<ErrorNotice error={error}/><div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button><button className="button primary" disabled={busy || !projectId || !title.trim() || !goal.trim() || !current || !current.efforts.includes(effort)}>Start Task</button></div></form></Dialog>; }
function SettingsPage({settings,models,refresh}:{settings:Settings;models:Snapshot['models'];refresh:()=>void}) { const [draft,setDraft]=useState(settings); const [error,setError]=useState<unknown>(); const [saved,setSaved]=useState(false); const [consent,setConsent]=useState(false); const [saving,setSaving]=useState(false); const model=models.find(m=>m.id===draft.model); const save=async(e:React.FormEvent)=>{e.preventDefault();if(saving)return;setSaving(true);setSaved(false);setError(undefined);try {await patch('/settings',draft);setSaved(true);refresh();}catch(e){setError(e);}finally{setSaving(false);}}; return <div className="page settings-page"><div className="eyebrow"><span className="eyebrow-line"/> Workspace</div><h1>Settings</h1><p className="page-description">Choose how Cockpit looks and runs on this machine.</p><form onSubmit={save} onChange={()=>setSaved(false)} aria-busy={saving}><fieldset className="settings-fields" disabled={saving}><section className="settings-section"><div><h2>Appearance</h2><p>Choose a theme or follow your system.</p></div><label>Theme<select aria-label="Theme" value={draft.theme} onChange={e=>setDraft({...draft,theme:e.target.value as Settings['theme']})}><option value="system">System</option><option value="light">Light</option><option value="dark">Dark</option></select></label></section><section className="settings-section"><div><h2>Task Defaults</h2><p>Defaults can be changed for each new task.</p></div><div><label>Model<select aria-label="Model" value={draft.model} onChange={e=>{const m=models.find(x=>x.id===e.target.value);setDraft({...draft,model:e.target.value,effort:m?.defaultEffort || ''});}}><option value="">{models.length ? 'Automatic' : 'Unavailable'}</option>{draft.model && !model && <option value={draft.model}>{draft.model} (unavailable)</option>}{models.map(m=><option value={m.id} key={m.id}>{m.name}</option>)}</select></label><label>Effort<select aria-label="Effort" value={draft.effort} onChange={e=>setDraft({...draft,effort:e.target.value})}><option value="">{models.length ? 'Model default' : 'Unavailable'}</option>{draft.effort && !model?.efforts.includes(draft.effort) && <option value={draft.effort}>{draft.effort} (unavailable)</option>}{model?.efforts.map(e=><option key={e}>{e}</option>)}</select></label><label>Concurrent tasks<input type="number" min="1" max="4" value={draft.concurrency} onChange={e=>setDraft({...draft,concurrency:Number(e.target.value)})}/></label></div></section><section className="settings-section"><div><h2>Verification Runner</h2><p>Choose where project checks run.</p></div><div><label>Runner<select aria-label="Runner" value={draft.runner} onChange={e=>{setDraft({...draft,runner:e.target.value as Settings['runner']});setConsent(false);}}><option value="docker">Docker</option><option value="host">Host machine</option></select></label>{draft.runner==='host' && settings.runner!=='host' && <label className="check-label"><input type="checkbox" checked={consent} onChange={e=>setConsent(e.target.checked)}/> I understand verification commands will run on this host machine.</label>}</div></section><ErrorNotice error={error}/><div className="settings-save">{saved && <span role="status">Settings saved</span>}<button className="button primary" disabled={saving || draft.runner==='host' && settings.runner!=='host' && !consent}>{saving ? 'Saving…' : 'Save Settings'}</button></div></fieldset></form></div>; }
function CommandDialog({data,close,go,action}:{data:Snapshot;close:()=>void;go:(path:string)=>void;action:(m:Modal)=>void}) { const [query,setQuery]=useState(''); const items=[{label:'Overview',run:()=>go('/')},{label:'Settings',run:()=>go('/settings')},{label:'Add Repository',run:()=>action('repo')},...(data.projects.length ? [{label:'New Task',run:()=>action('task')}] : []),...data.projects.map(p=>({label:p.name,run:()=>go('/projects/'+p.id)})),...data.tasks.map(t=>({label:t.title,run:()=>go('/tasks/'+t.id)}))].filter(x=>x.label.toLowerCase().includes(query.toLowerCase())); return <Dialog title="Jump To" close={close}><div className="command-search"><Search size={18}/><input aria-label="Search projects, tasks, and actions" autoFocus data-autofocus value={query} onChange={e=>setQuery(e.target.value)} placeholder="Search projects, tasks, and actions" onKeyDown={e=>{if(e.key==='Enter')items[0]?.run();}}/></div><div className="command-results">{items.map((item,i)=><button key={i} onClick={item.run}>{item.label}<ChevronRight size={15}/></button>)}{!items.length && <p>No matches found.</p>}</div><div className="command-hint">Press Enter to open the first result <kbd>esc</kbd> to close</div></Dialog>; }
