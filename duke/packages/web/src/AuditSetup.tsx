import { useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { defaultAuditBudget } from '@hypertrial/contracts/constants';
import type { Project, RepoTree, Snapshot, SystemStatus } from '@hypertrial/contracts';
import { createAudit, getRepoRefs, getRepoTree, listAudits, request, runAudit } from './api';
import { parseBudget, runningAuditOf } from './audit-model';
import { projectHref } from './ProjectPanel';
import RunningAuditNote, { runningNoteId } from './RunningAuditNote';
import { Empty, ErrorNotice } from './ui';

// Start Audit: a revision, a scope, a model and a budget. Submitting creates the audit and starts its first run.
// A re-audit (from a prior audit's page) starts from that audit's last approved specification.
export default function AuditSetup({ data }: { data: Snapshot }) {
  const { id } = useParams();
  const project = data.projects.find(item => item.id === id);
  if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Home</Link></Empty>;
  return <AuditSetupForm project={project} projects={data.projects}/>;
}

const budgetFields = [
  ['dollars', 'Dollar Budget'],
  ['wallClockSeconds', 'Time Limit (Seconds)'],
  ['sclRounds', 'Specification Rounds'],
  ['ivlRounds', 'Verification Rounds'],
] as const;

// The scope picker shows the entries Hypertrial returns: the top two levels. A directory expands to its direct entries.
const parentOf = (path: string) => (path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '');
const nameOf = (path: string) => path.slice(path.lastIndexOf('/') + 1);

function AuditSetupForm({ project, projects }: { project: Project; projects: Project[] }) {
  const client = useQueryClient();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const priorAuditId = params.get('prior') ?? undefined;
  const refs = useQuery({ queryKey: ['refs', project.id], queryFn: () => getRepoRefs(project.id) });
  // Hypertrial runs one audit at a time: while another runs or is being prepared, this one cannot start.
  const everyAudit = useQuery({ queryKey: ['audits'], queryFn: listAudits });
  const busy = runningAuditOf(everyAudit.data?.audits ?? []);
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const models = system.data?.claude.models ?? [];
  const [revision, setRevision] = useState<string>();
  const [whole, setWhole] = useState(true);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [note, setNote] = useState('');
  const [model, setModel] = useState<string>();
  const [budget, setBudget] = useState(() => Object.fromEntries(budgetFields.map(([key]) => [key, String(defaultAuditBudget[key])])) as Record<(typeof budgetFields)[number][0], string>);
  const chosenRevision = revision ?? refs.data?.head ?? '';
  const chosenModel = model ?? models.find(item => item.id === 'claude-haiku-5-5')?.id ?? models[0]?.id ?? '';
  const tree = useQuery({ queryKey: ['tree', project.id, chosenRevision], queryFn: () => getRepoTree(project.id, chosenRevision), enabled: !!chosenRevision });
  // A second submit before the first settles would create a second audit, so the form refuses it.
  const submitting = useRef(false);
  const start = useMutation({
    mutationFn: async () => {
      const paths = whole ? [] : [...picked];
      if (!whole && paths.length === 0) throw new Error('Pick a path, or audit the whole repository.');
      const parsed = parseBudget(budget);
      if (parsed.error || !parsed.budget) throw new Error(parsed.error);
      const audit = await createAudit(project.id, { revision: chosenRevision, scope: { paths, note }, model: chosenModel, budget: parsed.budget, priorAuditId });
      // A run that does not start leaves the audit to its page, which offers Resume Audit.
      await runAudit(audit.id).catch(() => undefined);
      return audit;
    },
    onSuccess: audit => {
      void client.invalidateQueries({ queryKey: ['audits'] });
      navigate(`${projectHref(project.id)}/audits/${encodeURIComponent(audit.id)}`);
    },
  });
  const branches = refs.data?.branches ?? [], tags = refs.data?.tags ?? [], recent = refs.data?.recent ?? [];
  const entries = tree.data?.entries ?? [];
  const toggleSet = (set: Set<string>, path: string) => { const next = new Set(set); if (next.has(path)) next.delete(path); else next.add(path); return next; };
  // Picking a path narrows the scope, so Whole Repository is no longer the one checked.
  const pick = (path: string) => { setWhole(false); setPicked(set => toggleSet(set, path)); };
  const renderLevel = (parent: string, entries: RepoTree['entries']) => <ul className="scope-tree">
    {entries.filter(entry => parentOf(entry.path) === parent).map(entry => {
      const hasChildren = entry.kind === 'dir' && entries.some(item => parentOf(item.path) === entry.path);
      const isOpen = expanded.has(entry.path);
      return <li key={entry.path}>
        <div className="scope-row">
          {hasChildren
            ? <button type="button" className="button ghost scope-toggle" aria-expanded={isOpen} aria-label={`${isOpen ? 'Collapse' : 'Expand'} ${entry.path}`} onClick={() => setExpanded(set => toggleSet(set, entry.path))}>{isOpen ? '▾' : '▸'}</button>
            : <span className="scope-toggle" aria-hidden="true"/>}
          <label><input type="checkbox" aria-label={entry.path} checked={picked.has(entry.path)} onChange={() => pick(entry.path)}/> {nameOf(entry.path)}{entry.kind === 'dir' ? '/' : ''}</label>
        </div>
        {hasChildren && isOpen && renderLevel(entry.path, entries)}
      </li>;
    })}
  </ul>;
  return <div className="page">
    <header className="page-header">
      <div className="page-topline"><Link className="back-link" to={projectHref(project.id)}>‹ {project.name}</Link></div>
      <h1>Start Audit</h1>
    </header>
    <div className="page-body">
      <form className="audit-form" onSubmit={event => {
        event.preventDefault();
        if (submitting.current) return;
        submitting.current = true;
        start.mutate(undefined, { onError: () => { submitting.current = false; } });
      }}>
        {priorAuditId && <p className="notice" role="status">The last approved specification will be the starting point. It must be checked and approved again.</p>}
        <section className="audit-section" aria-labelledby="scope-title">
          <h2 id="scope-title">Revision & Scope</h2>
          <ErrorNotice error={refs.error}/>
          <label>Revision
            <select value={chosenRevision} disabled={!refs.data} onChange={event => setRevision(event.target.value)}>
              <optgroup label="Branches">{branches.map(item => <option key={'branch-' + item.name} value={item.commit}>{item.name}</option>)}</optgroup>
              <optgroup label="Tags">{tags.map(item => <option key={'tag-' + item.name} value={item.commit}>{item.name}</option>)}</optgroup>
              <optgroup label="Recent Commits">{recent.map(item => <option key={'commit-' + item.commit} value={item.commit}>{item.subject}</option>)}</optgroup>
            </select>
          </label>
          <p className="page-description">Resolved commit <code className="resolved-commit">{chosenRevision || 'Loading…'}</code></p>
          <fieldset className="scope-picker">
            <legend>Scope</legend>
            <div className="scope-row">
              <span className="scope-toggle" aria-hidden="true"/>
              <label><input type="checkbox" aria-label="Whole Repository" checked={whole} onChange={event => setWhole(event.target.checked)}/> Whole Repository</label>
            </div>
            <ErrorNotice error={tree.error}/>
            {entries.length > 0 && renderLevel('', entries)}
          </fieldset>
          <p id="scope-hint" className="page-description">Pick the paths to audit, or keep Whole Repository checked. The engine checks each path against the revision when the audit runs.</p>
          <label>Note
            <textarea rows={2} value={note} onChange={event => setNote(event.target.value)}/>
          </label>
        </section>
        <section className="audit-section" aria-labelledby="budget-title">
          <h2 id="budget-title">Model & Budget</h2>
          <label>Model
            <select value={chosenModel} disabled={!models.length} onChange={event => setModel(event.target.value)}>
              {models.map(item => <option key={item.id} value={item.id}>{item.label}</option>)}
            </select>
          </label>
          {!models.length && system.isSuccess && <p className="page-description">Add a Claude API key in Settings to choose a model.</p>}
          <div className="form-grid">
            {budgetFields.map(([key, label]) => <label key={key}>{label}
              <input type="number" min="0" step={key === 'dollars' ? '0.01' : '1'} value={budget[key]} onChange={event => setBudget({ ...budget, [key]: event.target.value })}/>
            </label>)}
          </div>
        </section>
        <ErrorNotice error={start.error}/>
        {busy && <RunningAuditNote audit={busy} projects={projects}/>}
        <div className="dialog-actions">
          <Link className="button secondary" to={projectHref(project.id)}>Cancel</Link>
          <button className="button primary" disabled={start.isPending || !!busy || !chosenRevision || !chosenModel} aria-describedby={busy ? runningNoteId(busy.id) : undefined}>Start Audit</button>
        </div>
      </form>
    </div>
  </div>;
}
