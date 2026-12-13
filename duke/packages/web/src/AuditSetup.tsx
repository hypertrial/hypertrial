import { useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { defaultAuditBudget } from '@hypertrial/contracts/constants';
import type { Project, RepoTree, Snapshot, SystemStatus } from '@hypertrial/contracts';
import { createAudit, getAudit, getReportPage, getRepoRefs, getRepoTree, listAudits, request, runAudit } from './api';
import { parseBudget, runningAuditOf } from './audit-model';
import { projectHref } from './ProjectPanel';
import RunningAuditNote, { runningNoteId } from './RunningAuditNote';
import { Empty, ErrorNotice } from './ui';
import { useWorkspace } from './workspace';
import './workflow-review.css';

// Start Audit: a revision, a scope, a model and a budget. Submitting creates the audit and starts its first run.
// A re-audit (from a prior audit's page) starts from that audit's last approved specification.
export default function AuditSetup({ data }: { data: Snapshot }) {
  const { id } = useParams();
  const project = data.projects.find(item => item.id === id);
  if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Home</Link></Empty>;
  return <AuditSetupForm project={project} projects={data.projects}/>;
}

class PriorProjectMismatch extends Error {}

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
  const { review, settings } = useWorkspace();
  const client = useQueryClient();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const priorAuditId = params.get('prior') ?? undefined;
  const refs = useQuery({ queryKey: ['refs', project.id], queryFn: () => getRepoRefs(project.id) });
  const priorScope = useQuery({ queryKey: ['prior-scope', project.id, priorAuditId], queryFn: async () => { const prior = await getAudit(priorAuditId!); if (prior.repo !== project.path) throw new PriorProjectMismatch('Choose an audit from this project.'); return prior.report ? (await getReportPage(priorAuditId!, prior.report.digest)).scope : null; }, enabled: review && !!priorAuditId });
  // Hypertrial runs one audit at a time: while another runs or is being prepared, this one cannot start.
  const everyAudit = useQuery({ queryKey: ['audits'], queryFn: listAudits });
  const busy = runningAuditOf(everyAudit.data?.audits ?? []);
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const models = system.data?.claude.models ?? [];
  const [chosenRevision, setRevision] = useState('');
  // Start from a fresh HEAD once. A refetch can move branches while the user is reviewing the form.
  useEffect(() => {
    if (!chosenRevision && refs.data && !refs.isFetching && !refs.error) setRevision(refs.data.head);
  }, [chosenRevision, refs.data, refs.isFetching, refs.error]);
  const [confirmNewScope, setConfirmNewScope] = useState(false);
  const priorMismatch = priorScope.error instanceof PriorProjectMismatch;
  const loadingScope = review && !!priorAuditId && priorScope.isPending;
  const scopeMissing = review && !!priorAuditId && !loadingScope && !priorScope.data;
  const [wholeChoice, setWhole] = useState<boolean>();
  const [pickedChoice, setPicked] = useState<Set<string>>();
  const whole = wholeChoice ?? !(priorScope.data?.paths.length);
  const picked = pickedChoice ?? new Set(priorScope.data?.paths ?? []);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [noteChoice, setNote] = useState<string>();
  const note = noteChoice ?? priorScope.data?.note ?? '';
  const [testCommand, setTestCommand] = useState('');
  const [model, setModel] = useState<string>();
  const [budget, setBudget] = useState(() => Object.fromEntries(budgetFields.map(([key]) => [key, String((settings.auditDefaults ?? defaultAuditBudget)[key])])) as Record<(typeof budgetFields)[number][0], string>);
  const preferredModel = model ?? models.find(item => item.id === 'claude-haiku-5-5')?.id ?? models[0]?.id;
  const chosenModel = models.find(item => item.id === preferredModel)?.id ?? '';
  const budgetError = parseBudget(budget).error;
  const emptyScope = !loadingScope && !whole && picked.size === 0;
  const blocked = priorMismatch || !everyAudit.isSuccess || !!busy || !chosenRevision || !chosenModel || loadingScope ||
    (scopeMissing && !confirmNewScope) || emptyScope || !!budgetError;
  const tree = useQuery({ queryKey: ['tree', project.id, chosenRevision], queryFn: () => getRepoTree(project.id, chosenRevision), enabled: !!chosenRevision });
  // A second submit before the first settles would create a second audit, so the form refuses it.
  const submitting = useRef(false);
  const start = useMutation({
    mutationFn: async () => {
      if (priorMismatch) throw priorScope.error;
      if (loadingScope) throw new Error('Wait for the previous scope to load.');
      if (scopeMissing && !confirmNewScope) throw new Error('Confirm the new scope before starting.');
      const paths = whole ? [] : [...picked];
      if (!whole && paths.length === 0) throw new Error('Pick a path, or audit the whole repository.');
      const parsed = parseBudget(budget);
      if (parsed.error || !parsed.budget) throw new Error(parsed.error);
      const command = testCommand.trim();
      const audit = await createAudit(project.id, { revision: chosenRevision, scope: { paths, note }, model: chosenModel, budget: parsed.budget, priorAuditId, ...(command ? { nativeCommand: command } : {}) });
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
  const pinnedOnly = chosenRevision && ![...branches, ...tags, ...recent].some(item => item.commit === chosenRevision);
  const entries = tree.data?.entries ?? [];
  const toggleSet = (set: Set<string>, path: string) => { const next = new Set(set); if (next.has(path)) next.delete(path); else next.add(path); return next; };
  // Picking a path narrows the scope, so Whole Repository is no longer the one checked.
  const pick = (path: string) => { setWhole(false); setPicked(set => toggleSet(set ?? picked, path)); };
  const renderLevel = (parent: string, entries: RepoTree['entries']) => <ul className="scope-tree">
    {entries.filter(entry => parentOf(entry.path) === parent).map(entry => {
      const hasChildren = entry.kind === 'dir' && entries.some(item => parentOf(item.path) === entry.path);
      const isOpen = expanded.has(entry.path);
      return <li key={entry.path}>
        <div className="scope-row">
          {hasChildren
            ? <button type="button" className="button ghost scope-toggle" aria-expanded={isOpen} aria-label={`${isOpen ? 'Collapse' : 'Expand'} ${entry.path}`} onClick={() => setExpanded(set => toggleSet(set, entry.path))}>{isOpen ? '▾' : '▸'}</button>
            : <span className="scope-toggle" aria-hidden="true"/>}
          <label><input type="checkbox" aria-label={entry.path} checked={!whole && picked.has(entry.path)} onChange={() => pick(entry.path)}/> {nameOf(entry.path)}{entry.kind === 'dir' ? '/' : ''}</label>
        </div>
        {hasChildren && isOpen && renderLevel(entry.path, entries)}
      </li>;
    })}
  </ul>;
  return <div className={`page ${review ? "workflow-review workflow-setup" : ""}`}>
    <header className="page-header">
      <div className="page-topline"><Link className="back-link" to={projectHref(project.id)}>‹ {project.name}</Link></div>
      <h1>Start Audit</h1>{review && <p className="page-description">Choose exactly what to inspect and set limits before starting.</p>}
    </header>
    <div className="page-body">
      <form className="audit-form" aria-busy={start.isPending} onSubmit={event => {
        event.preventDefault();
        if (submitting.current || blocked) return;
        submitting.current = true;
        start.mutate(undefined, { onError: () => { submitting.current = false; } });
      }}>
        {review && <p className="workflow-setup-note">Hypertrial pins your revision and prepares the tools automatically. The audit can use the selected model up to your spending limit.</p>}
        {loadingScope && <p role="status">Loading the previous scope…</p>}
        {priorMismatch && <ErrorNotice error={priorScope.error}/>}
        {scopeMissing && !priorMismatch && <div className="notice"><p role="status">The previous scope is unavailable. Choose a scope below.</p><label><input type="checkbox" disabled={start.isPending} checked={confirmNewScope} onChange={event => setConfirmNewScope(event.target.checked)}/> Use the new scope I selected</label></div>}
        {priorAuditId && <p className="notice" role="status">The last approved specification will be the starting point. It must be checked and approved again.</p>}
        <section className="audit-section" aria-labelledby="scope-title">
          <h2 id="scope-title">Revision & Scope</h2>
          <ErrorNotice error={refs.error} retry={() => void refs.refetch()}/>
          <label>Revision
            <select value={chosenRevision} disabled={!chosenRevision || start.isPending} onChange={event => setRevision(event.target.value)}>
              {!chosenRevision && <option value="">Choose a revision</option>}
              {pinnedOnly && <option value={chosenRevision}>Pinned commit · {chosenRevision.slice(0, 12)}</option>}
              <optgroup label="Branches">{branches.map(item => <option key={'branch-' + item.name} value={item.commit}>{item.name}</option>)}</optgroup>
              <optgroup label="Tags">{tags.map(item => <option key={'tag-' + item.name} value={item.commit}>{item.name}</option>)}</optgroup>
              <optgroup label="Recent Commits">{recent.map(item => <option key={'commit-' + item.commit} value={item.commit}>{item.subject}</option>)}</optgroup>
            </select>
          </label>
          <p className="page-description">Resolved commit <code className="resolved-commit">{chosenRevision || (refs.isPending ? 'Loading…' : 'Unavailable')}</code></p>
          <fieldset className="scope-picker" disabled={loadingScope || start.isPending} aria-describedby="scope-hint" aria-invalid={emptyScope}>
            <legend>Scope</legend>
            <div className="scope-row">
              <span className="scope-toggle" aria-hidden="true"/>
              <label><input type="checkbox" aria-label="Whole Repository" checked={whole} onChange={event => { setWhole(event.target.checked); if (event.target.checked) setPicked(new Set()); }}/> Whole Repository</label>
            </div>
            <ErrorNotice error={tree.error} retry={() => void tree.refetch()}/>
            {entries.length > 0 && renderLevel('', entries)}
            {review && !whole && [...picked].filter(path => !entries.some(entry => entry.path === path)).map(path => <div className="scope-row" key={path}><span className="scope-toggle" aria-hidden="true"/><label><input type="checkbox" checked onChange={() => pick(path)}/> {path} <small>(not shown in this tree)</small></label></div>)}
          </fieldset>
          <p id="scope-hint" className={emptyScope ? 'error' : 'page-description'} role="status">
            {emptyScope ? 'Select at least one path or choose Whole Repository.' : 'Hypertrial checks the selected paths against the pinned revision when the audit runs.'}
          </p>
          <label>Note
            <textarea rows={2} value={note} disabled={loadingScope || start.isPending} onChange={event => setNote(event.target.value)}/>
          </label>
          <label>Test Command
            <input type="text" value={testCommand} disabled={start.isPending} aria-describedby="test-command-hint" onChange={event => setTestCommand(event.target.value)}/>
          </label>
          <p id="test-command-hint" className="page-description">Optional. Hypertrial runs this once inside the audit’s sandbox and records the result, for example uv run pytest tests/unit.</p>
        </section>
        <section className="audit-section" aria-labelledby="budget-title">
          <h2 id="budget-title">Model & Budget</h2>
          <label>Model
            <select value={chosenModel} disabled={!models.length || start.isPending} onChange={event => setModel(event.target.value)}>
              {!chosenModel && <option value="" disabled>{models.length ? 'Model unavailable. Choose another.' : 'No model selected'}</option>}
              {models.map(item => <option key={item.id} value={item.id}>{item.label}</option>)}
            </select>
          </label>
          {system.isSuccess && !system.data.claude.ready && <p className="notice" role="status">
            Claude access is unavailable. Check your sign-in or API key in <Link className="text-button" to="/settings" target="_blank" rel="noopener">Settings (Opens in a New Tab)</Link> before starting.
          </p>}
          {system.isSuccess && !models.length && <ErrorNotice error="No models are available." retry={() => void system.refetch()}/>}
          <div className="form-grid">
            {budgetFields.map(([key, label]) => <label key={key}>{label}
              <input type="number" required disabled={start.isPending} min={key === 'dollars' ? '0.01' : '1'} step={key === 'dollars' ? '0.01' : '1'} value={budget[key]}
                onKeyDown={event => { if (event.key === 'Enter') event.preventDefault(); }}
                onChange={event => setBudget({ ...budget, [key]: event.target.value })}/>
            </label>)}
          </div>
          <ErrorNotice error={budgetError}/>
        </section>
        <ErrorNotice error={system.error} retry={() => void system.refetch()}/>
        {everyAudit.isPending && <p role="status">Checking for running audits…</p>}
        <ErrorNotice error={everyAudit.isError && 'Couldn’t check for running audits.'} retry={() => void everyAudit.refetch()}/>
        <ErrorNotice error={start.error}/>
        {start.isPending && <p role="status">Creating the audit and preparing the run…</p>}
        {busy && <RunningAuditNote audit={busy} projects={projects}/>}
        <div className="dialog-actions setup-actions">
          {review && !blocked && <p className="setup-confirmation">Start at <code>{chosenRevision.slice(0, 8)}</code> · {whole ? 'Whole repository' : `${picked.size} selected ${picked.size === 1 ? 'path' : 'paths'}`} · Up to ${budget.dollars} and {budget.wallClockSeconds} seconds</p>}
          {!start.isPending && <Link className="button secondary" to={projectHref(project.id)}>Cancel</Link>}
          <button className="button primary" disabled={blocked || start.isPending} aria-describedby={busy ? runningNoteId(busy.id) : undefined}>Start Audit</button>
        </div>
      </form>
    </div>
  </div>;
}
