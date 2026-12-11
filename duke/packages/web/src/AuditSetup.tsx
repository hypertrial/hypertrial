import { useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { defaultAuditBudget } from '@hypertrial/contracts/constants';
import type { Project, Snapshot, SystemStatus } from '@hypertrial/contracts';
import { createAudit, getRepoRefs, request, runAudit } from './api';
import { parseBudget, parseScope } from './audit-model';
import { projectHref } from './ProjectPanel';
import { Empty, ErrorNotice } from './ui';

// Start Audit: a revision, a scope, a model and a budget. Submitting creates the audit and starts its first run.
export default function AuditSetup({ data }: { data: Snapshot }) {
  const { id } = useParams();
  const project = data.projects.find(item => item.id === id);
  if (!project) return <Empty title="Project Not Found"><Link to="/">Return to Needs You</Link></Empty>;
  return <AuditSetupForm project={project}/>;
}

const budgetFields = [
  ['dollars', 'Dollar Budget'],
  ['wallClockSeconds', 'Time Limit (Seconds)'],
  ['sclRounds', 'Specification Rounds'],
  ['ivlRounds', 'Verification Rounds'],
] as const;

function AuditSetupForm({ project }: { project: Project }) {
  const client = useQueryClient();
  const navigate = useNavigate();
  const refs = useQuery({ queryKey: ['refs', project.id], queryFn: () => getRepoRefs(project.id) });
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const models = system.data?.claude.models ?? [];
  const [revision, setRevision] = useState<string>();
  const [scopeText, setScopeText] = useState('');
  const [note, setNote] = useState('');
  const [model, setModel] = useState<string>();
  const [budget, setBudget] = useState(() => Object.fromEntries(budgetFields.map(([key]) => [key, String(defaultAuditBudget[key])])) as Record<(typeof budgetFields)[number][0], string>);
  const chosenRevision = revision ?? refs.data?.head ?? '';
  const chosenModel = model ?? models.find(item => item.id === 'claude-haiku-5-5')?.id ?? models[0]?.id ?? '';
  // A second submit before the first settles would create a second audit, so the form refuses it.
  const submitting = useRef(false);
  const start = useMutation({
    mutationFn: async () => {
      const scope = parseScope(scopeText);
      if (scope.error) throw new Error(scope.error);
      const parsed = parseBudget(budget);
      if (parsed.error || !parsed.budget) throw new Error(parsed.error);
      const audit = await createAudit(project.id, { revision: chosenRevision, scope: { paths: scope.paths, note }, model: chosenModel, budget: parsed.budget });
      // A run that does not start leaves the audit to its page, which offers Resume Audit.
      await runAudit(audit.id).catch(() => undefined);
      return audit;
    },
    onSuccess: audit => {
      void client.invalidateQueries({ queryKey: ['audits', project.id] });
      navigate(`${projectHref(project.id)}/audits/${encodeURIComponent(audit.id)}`);
    },
  });
  const branches = refs.data?.branches ?? [], tags = refs.data?.tags ?? [], recent = refs.data?.recent ?? [];
  return <div className="project-console">
    <header className="console-header">
      <div className="console-topline"><Link className="back-link" to={projectHref(project.id)}>‹ {project.name}</Link></div>
      <h1>Start Audit</h1>
    </header>
    <div className="console-content">
      <form className="audit-form" onSubmit={event => {
        event.preventDefault();
        if (submitting.current) return;
        submitting.current = true;
        start.mutate(undefined, { onError: () => { submitting.current = false; } });
      }}>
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
          <label>Scope Paths
            <textarea aria-describedby="scope-hint" rows={4} value={scopeText} placeholder="src/"onChange={event => setScopeText(event.target.value)}/>
          </label>
          <p id="scope-hint" className="page-description">One path per line. Leave empty to audit the whole repository. The engine checks each path against the revision when the audit runs.</p>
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
        <div className="dialog-actions">
          <Link className="button secondary" to={projectHref(project.id)}>Cancel</Link>
          <button className="button primary" disabled={start.isPending || !chosenRevision || !chosenModel}>Start Audit</button>
        </div>
      </form>
    </div>
  </div>;
}
