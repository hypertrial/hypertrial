// The Private Copy and Rules steps of the Audit page. WorkspaceView creates the copy; ScopeView drafts, edits, trial-runs and approves the rules.
// onReviewScope opens the Gate A dialog ("Approve Scope") for the saved rules. Both views render inside the Audit page, so they add no h1.
// The Rules step shows one status line with one primary action, then the rules, the changes since approval, and disclosures for editing and details.
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { DryRunRecord, NextAction, OperationReceipt, Project, ScopeComponent, ScopeForm, ScopeManifest, ScopeObligation, ScopeRequirement, ScopeSaveResult, ScopeSnapshot, WorkspaceRecord, WorkspaceTemplate } from '@hypertrial/contracts';
import { post, request } from './api';
import { ChangeList, ChangeTable, DraftPanel, Failure, TrialDetails, Verdict, type Tone } from './ScopeAssist';
import { RequirementsEditor } from './RequirementsEditor';
import { Dialog, Empty, ErrorNotice, short } from './ui';
import './workspace-scope.css';

type ProjectWorkspace = { workspace: WorkspaceRecord | null; creating: { operationId: string } | null };
type ScopeState = ScopeSnapshot & { unknownDecision?: { requestId: string } };
type SavedScope = Extract<ScopeSaveResult, { status: 'saved' }>;
// Requirement IDs are optional on save, but the contract type makes them required on read.
type ManifestInput = Omit<ScopeManifest, 'obligations'> & { obligations: (Omit<ScopeObligation, 'requirement_id'> & { requirement_id?: string })[] };
type ScopeBody = { summary: string; plan: string[][]; manifest: ManifestInput; requirements: ScopeRequirement[] };
// Mentat names the next action on a refused operation; the shared receipt type does not declare it yet.
type ReceiptWithNext = OperationReceipt & { next?: NextAction };

const templates: Record<WorkspaceTemplate, string> = { rust: 'Rust', python: 'Python', node: 'Node' };
const areas: ScopeRequirement['area'][] = ['product', 'functional', 'nonfunctional', 'architecture', 'data-api', 'acceptance'];
const active = (receipt?: OperationReceipt) => receipt?.status === 'running' || receipt?.status === 'cancel_requested';
const lines = (text: string) => text.split('\n').flatMap((raw, index) => raw.trim() ? [{ text: raw.trim(), line: index + 1 }] : []);
const list = (text: string) => text.split(',').map(item => item.trim()).filter(Boolean);
const display = (key: string) => (JSON.parse(key) as string[]).join(' ');
const planText = (plan: string[][]) => plan.map(argv => JSON.stringify(argv)).join('\n');

function parseArgv(text: string): string[] | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return Array.isArray(value) && value.every(item => typeof item === 'string') ? value : undefined;
  } catch { return undefined; }
}

function useProjectWorkspace(project: Project) {
  return useQuery({ queryKey: ['project-workspace', project.id], queryFn: () => request<ProjectWorkspace>(`/projects/${encodeURIComponent(project.id)}/workspace`), retry: false });
}

// Mentat runs the copy, the draft and the trial run as operations, so each is polled every 2 s until it settles.
// A receipt of another kind is not the operation the view asked for, so polling stops on it.
function useOperation(operationId?: string, kind?: string) {
  return useQuery({
    queryKey: ['operation', operationId],
    queryFn: () => request<ReceiptWithNext>('/operations/' + encodeURIComponent(operationId!)),
    enabled: !!operationId,
    retry: false,
    refetchInterval: ({ state }) => state.error || (state.data && (!active(state.data) || (kind !== undefined && state.data.kind !== kind))) ? false : 2000,
  });
}

// Where an operation stands: still running, or failed with the reason Mentat gave. A receipt of another kind is not this operation.
function runState(query: { data?: ReceiptWithNext; isError: boolean; error: unknown }, operationId: string | undefined, kind: string, fallback: string) {
  const { data } = query;
  if (data && data.kind !== kind) return { running: false, failure: undefined, next: undefined };
  const running = !!operationId && !query.isError && (!data || active(data));
  const outcome = !running && data && data.status !== 'completed' ? data : undefined;
  return { running, failure: query.isError ? query.error : outcome ? (outcome.error ?? fallback) : undefined, next: outcome?.next };
}

// A trial run counts only for the subject the scope is reviewed against, so an edit after it makes it stale.
function currentDryRun(scope: ScopeState): DryRunRecord | undefined {
  return scope.dryRun.status === 'done' && scope.dryRun.record.subjectDigest === scope.approval.subjectDigest ? scope.dryRun.record : undefined;
}

// What the current trial run says about one rule: every check it runs must pass for the rule to pass.
function ruleOutcome(rule: ScopeObligation, trial?: DryRunRecord): [Tone, string] {
  if (!trial) return ['', 'Not tried yet'];
  const statuses = rule.checks.map(argv => trial.checks.find(check => JSON.stringify(check.command) === JSON.stringify(argv))?.status);
  if (!statuses.length) return ['', 'No check to run'];
  if (statuses.includes(undefined)) return ['', 'Not tried yet'];
  if (statuses.includes('incomplete')) return ['incomplete', 'Check could not run'];
  if (statuses.includes('failed')) return ['fail', 'Check fails on current code'];
  return ['pass', 'Check passes on current code'];
}

// The components a rule covers, named with their paths in plain text.
function coverage(rule: ScopeObligation, components: ScopeComponent[]) {
  return rule.components.map(id => {
    const component = components.find(item => item.id === id);
    return component ? `${id} (${component.paths.join(', ')})` : id;
  }).join('; ');
}

export function WorkspaceView({ project, readOnly }: { project: Project; readOnly: boolean }) {
  const client = useQueryClient();
  const workspace = useProjectWorkspace(project);
  const [template, setTemplate] = useState<WorkspaceTemplate>('rust');
  const [started, setStarted] = useState<string>();
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<unknown>();
  const operationId = workspace.data?.creating?.operationId ?? started;
  const receipt = useOperation(operationId);
  const pending = !!operationId && !receipt.isError && (!receipt.data || active(receipt.data));
  const outcome = !pending && receipt.data?.status !== 'completed' ? receipt.data : undefined;
  const completed = receipt.data?.status === 'completed';
  useEffect(() => {
    if (completed) void client.invalidateQueries({ queryKey: ['project-workspace', project.id] });
  }, [client, completed, project.id]);
  const create = async () => {
    setStarting(true);
    setStartError(undefined);
    try {
      const result = await post<{ operationId: string }>(`/projects/${encodeURIComponent(project.id)}/workspace`, { template });
      setStarted(result.operationId);
    } catch (error) { setStartError(error); }
    finally { setStarting(false); }
  };
  if (workspace.isError) return <>
    <ErrorNotice error={workspace.error}/>
    <button className="button secondary" onClick={() => void workspace.refetch()}>Retry Loading Private Copy</button>
  </>;
  if (!workspace.data) return <p className="page-description">Checking the Private Copy…</p>;
  const record = workspace.data.workspace;
  if (record) return <div className="workspace-view">
    <p role="status">The Private Copy is ready.</p>
    <p><Link className="button primary" to={`/projects/${encodeURIComponent(project.id)}?view=audit&step=rules`}>Continue to Rules</Link></p>
    <details className="console-disclosure"><summary>Details</summary>
      <dl className="review-scope workspace-facts">
        <div><dt>Copy Path</dt><dd><code>{record.copy}</code></dd></div>
        <div><dt>Branch</dt><dd><code>{record.branch}</code></dd></div>
        <div><dt>Source Head</dt><dd><code title={record.sourceHead}>{short(record.sourceHead)}</code></dd></div>
        <div><dt>Image ID</dt><dd><code>{record.imageId}</code></dd></div>
      </dl>
    </details>
  </div>;
  if (pending) return <p role="status">Creating Private Copy… Building the runner image can take several minutes.</p>;
  const next = (outcome as ReceiptWithNext | undefined)?.next;
  const notice = startError ?? (receipt.isError ? receipt.error : undefined);
  return <div className="workspace-view">
    <p className="page-description">Mentat clones this repository into the Private Copy. The original is never written.</p>
    {outcome && <>
      <ErrorNotice error={outcome.error ?? 'Mentat did not create the Private Copy.'}/>
      {next && next !== 'none' && <p><Link className="text-button" to="/settings">Open Settings</Link></p>}
      <p>Fix the reported error, then select Create Private Copy again.</p>
    </>}
    <ErrorNotice error={notice}/>
    <div className="section-actions">
      <label className="workspace-template"><span className="field-label">Template</span>
        <select value={template} onChange={event => setTemplate(event.target.value as WorkspaceTemplate)}>
          {Object.entries(templates).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select>
      </label>
      <button className="button primary" disabled={starting || readOnly} onClick={() => void create()}>Create Private Copy</button>
    </div>
  </div>;
}

export function ScopeView({ project, readOnly, onReviewScope }: { project: Project; readOnly: boolean; onReviewScope: () => void }) {
  const workspace = useProjectWorkspace(project);
  if (workspace.isError) return <>
    <ErrorNotice error={workspace.error}/>
    <button className="button secondary" onClick={() => void workspace.refetch()}>Retry Loading Private Copy</button>
  </>;
  if (!workspace.data) return <p className="page-description">Checking the Private Copy…</p>;
  const record = workspace.data.workspace;
  if (!record) return <Empty title="No Private Copy Yet">{workspace.data.creating ? 'The Private Copy is still being created. Write its rules once it is ready.' : <>Create one on <Link to={`/projects/${encodeURIComponent(project.id)}?view=audit&step=copy`}>Private Copy</Link> first, then write its rules here.</>}</Empty>;
  return <ScopeEditor key={record.workspaceId} projectId={project.id} workspaceId={record.workspaceId} readOnly={readOnly} onReviewScope={onReviewScope}/>;
}

function ScopeEditor({ projectId, workspaceId, readOnly, onReviewScope }: { projectId: string; workspaceId: string; readOnly: boolean; onReviewScope: () => void }) {
  const scopeQuery = useQuery({ queryKey: ['workspace-scope', workspaceId], queryFn: () => request<ScopeState>(`/workspaces/${encodeURIComponent(workspaceId)}/scope`), retry: false });
  const scope = scopeQuery.data;
  return <>
    <ErrorNotice error={scopeQuery.error}/>
    {scope ? <ScopeSections projectId={projectId} workspaceId={workspaceId} scope={scope} readOnly={readOnly} onReviewScope={onReviewScope}/>
    : scopeQuery.isError ? <button className="button secondary" onClick={() => void scopeQuery.refetch()}>Retry Loading Rules</button>
    : <p className="page-description">Loading the rules…</p>}
  </>;
}

interface ObligationDraft { id: string; requirementId: string; statement: string; source: string; components: string; dependsOn: string; assumptions: string[]; checks: string[]; witness: string; exitCode: string; stdoutLine: string }
interface ScopeFormDraft { summary: string; capability: string; components: string; plan: string; requirements: ScopeRequirement[]; obligations: ObligationDraft[] }
const blankObligation: ObligationDraft = { id: '', requirementId: '', statement: '', source: '', components: '', dependsOn: '', assumptions: [], checks: [], witness: '', exitCode: '1', stdoutLine: '' };

// Checks and the witness are kept as JSON argv strings so they compare by value.
function manifestDraft(manifest: ManifestInput): Pick<ScopeFormDraft, 'capability' | 'components' | 'obligations'> {
  return {
    capability: manifest.notes_path.replace(/^openspec\/specs\/(.+)\/spec\.md$/, '$1'),
    components: manifest.components.map(item => `${item.id}: ${item.paths.join(', ')}`).join('\n'),
    obligations: manifest.obligations.map(item => ({
      id: item.id,
      requirementId: item.requirement_id ?? '',
      statement: item.statement,
      source: item.source,
      components: item.components.join(', '),
      dependsOn: item.depends_on.join(', '),
      assumptions: item.assumptions,
      checks: item.checks.map(argv => JSON.stringify(argv)),
      witness: item.witness ? JSON.stringify(item.witness.command) : '',
      exitCode: item.witness ? String(item.witness.exit_code) : '1',
      stdoutLine: item.witness?.stdout_line ?? '',
    })),
  };
}

function initialDraft(scope: ScopeState): ScopeFormDraft {
  return {
    summary: scope.summary ?? '',
    plan: planText(scope.plan ?? []),
    requirements: scope.requirements ?? [],
    capability: '',
    components: '',
    obligations: [],
    ...(scope.manifest ? manifestDraft(scope.manifest) : {}),
  };
}

// Reports every line it cannot read, so nothing reaches Mentat that the form misread.
function payloadFrom(draft: ScopeFormDraft): { body: ScopeBody } | { errors: string[] } {
  const errors: string[] = [];
  const plan: string[][] = [];
  for (const { text, line } of lines(draft.plan)) {
    const argv = parseArgv(text);
    if (argv) plan.push(argv);
    else errors.push(`Check plan line ${line} must be a JSON list of arguments, such as ["cargo", "test"].`);
  }
  const components: ScopeManifest['components'] = [];
  for (const { text, line } of lines(draft.components)) {
    const colon = text.indexOf(':');
    if (colon < 0) errors.push(`Component line ${line} must read "id: path".`);
    else components.push({ id: text.slice(0, colon).trim(), paths: list(text.slice(colon + 1)) });
  }
  if (errors.length) return { errors };
  const obligations: ManifestInput['obligations'] = draft.obligations.map(item => {
    const requirementId = item.requirementId.trim();
    return {
      id: item.id.trim(),
      ...(requirementId ? { requirement_id: requirementId } : {}),
      statement: item.statement,
      source: item.source.trim(),
      components: list(item.components),
      depends_on: list(item.dependsOn),
      assumptions: item.assumptions,
      checks: item.checks.map(key => JSON.parse(key) as string[]),
      ...(item.witness ? { witness: { command: JSON.parse(item.witness) as string[], exit_code: Number(item.exitCode), stdout_line: item.stdoutLine } } : {}),
    };
  });
  return { body: { summary: draft.summary.trim(), plan, manifest: { version: 1, notes_path: `openspec/specs/${draft.capability.trim()}/spec.md`, components, obligations }, requirements: draft.requirements } };
}

function ScopeSections({ projectId, workspaceId, scope, readOnly, onReviewScope }: { projectId: string; workspaceId: string; scope: ScopeState; readOnly: boolean; onReviewScope: () => void }) {
  const client = useQueryClient();
  // Mounted once per copy: later refetches keep the form the user is editing.
  const [draft, setDraft] = useState(() => initialDraft(scope));
  // The form as last saved, so the status can tell when the form has edits Mentat does not have yet.
  const [savedForm, setSavedForm] = useState(() => JSON.stringify(payloadFrom(initialDraft(scope))));
  const [pasted, setPasted] = useState('');
  const [errors, setErrors] = useState<string[]>([]);
  const [failure, setFailure] = useState<unknown>();
  const [saved, setSaved] = useState<SavedScope>();
  const [saving, setSaving] = useState(false);
  // Operations this view started; the scope's running IDs take over after a reload.
  const [started, setStarted] = useState<{ draft?: string; dryRun?: string }>({});
  const [startFailure, setStartFailure] = useState<{ draft?: unknown; dryRun?: unknown }>({});
  const draftId = scope.running.draft ?? started.draft;
  const dryRunId = scope.running.dryRun ?? started.dryRun;
  const draftQuery = useOperation(draftId, 'scope.draft');
  const dryRunQuery = useOperation(dryRunId, 'scope.dryRun');
  const draftRun = runState(draftQuery, draftId, 'scope.draft', 'Mentat did not finish drafting the rules.');
  const dryRunRun = runState(dryRunQuery, dryRunId, 'scope.dryRun', 'Mentat did not finish the trial run.');
  // Refresh the scope when an operation ends, so its draft or trial run and the running IDs are current.
  const draftDone = !!draftQuery.data && !active(draftQuery.data);
  const dryRunDone = !!dryRunQuery.data && !active(dryRunQuery.data);
  useEffect(() => {
    if (draftDone || dryRunDone) void client.invalidateQueries({ queryKey: ['workspace-scope', workspaceId] });
  }, [client, workspaceId, draftDone, dryRunDone]);
  // Drafting spends model credit, so it asks first.
  const [confirmDraft, setConfirmDraft] = useState(false);
  // Stale and unavailable rules send the person to Edit Rules, opened and focused.
  const editRef = useRef<HTMLDetailsElement>(null);
  const editRules = () => { if (!editRef.current) return; editRef.current.open = true; editRef.current.scrollIntoView({ block: 'start' }); editRef.current.querySelector('summary')?.focus(); };
  const start = async (kind: 'draft' | 'dryRun', path: string) => {
    setStartFailure(current => ({ ...current, [kind]: undefined }));
    try {
      const result = await post<{ operationId: string }>(`/workspaces/${encodeURIComponent(workspaceId)}/scope/${path}`);
      setStarted(current => ({ ...current, [kind]: result.operationId }));
    } catch (error) { setStartFailure(current => ({ ...current, [kind]: error })); }
  };
  const patch = (index: number, change: (item: ObligationDraft) => Partial<ObligationDraft>) => setDraft(current => ({
    ...current,
    obligations: current.obligations.map((item, position) => position === index ? { ...item, ...change(item) } : item),
  }));
  const fillFromPaste = () => {
    try {
      const { source_revision: _revision, ...manifest } = JSON.parse(pasted) as ManifestInput & { source_revision?: unknown };
      const fields = manifestDraft(manifest);
      setDraft(current => ({ ...current, ...fields }));
      setErrors([]);
    } catch {
      setErrors(['The pasted text is not an audit scope manifest. It needs notes_path, components and obligations.']);
    }
  };
  // Fills the form only; nothing is saved until Save Rules.
  const loadDraft = (form: ScopeForm) => {
    setDraft({ summary: form.summary, plan: planText(form.plan), requirements: form.requirements, ...manifestDraft(form.manifest) });
    setErrors([]);
    setSaved(undefined);
  };
  const save = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setSaved(undefined);
    setFailure(undefined);
    const built = payloadFrom(draft);
    if ('errors' in built) { setErrors(built.errors); return; }
    setErrors([]);
    setSaving(true);
    try {
      const result = await post<ScopeSaveResult>(`/workspaces/${encodeURIComponent(workspaceId)}/scope`, built.body);
      if (result.status === 'invalid') setErrors(result.errors);
      else {
        setSaved(result);
        setSavedForm(JSON.stringify(built));
        await client.invalidateQueries({ queryKey: ['workspace-scope', workspaceId] });
      }
    } catch (error) { setFailure(error); }
    finally { setSaving(false); }
  };
  const edited = JSON.stringify(payloadFrom(draft)) !== savedForm;
  const planKeys = lines(draft.plan).flatMap(({ text }) => { const argv = parseArgv(text); return argv ? [JSON.stringify(argv)] : []; });
  const componentPaths = lines(draft.components).flatMap(({ text }) => { const colon = text.indexOf(':'); return colon < 0 ? [] : list(text.slice(colon + 1)); });
  // Obligation records are seeded as functional, so they cover that area; owner requirements cover their own.
  const covered = new Set<string>([...(draft.obligations.length ? ['functional'] : []), ...draft.requirements.map(item => item.area)]);
  const unknownAreas = areas.filter(area => !covered.has(area));
  const trial = currentDryRun(scope);
  const trialFailure = startFailure.dryRun ?? dryRunRun.failure;
  const draftFailure = startFailure.draft ?? draftRun.failure;
  const approved = scope.approval.status === 'approved';
  const rules = scope.manifest?.obligations ?? [];
  const components = scope.manifest?.components ?? [];
  const couldNotRun = rules.filter(rule => ruleOutcome(rule, trial)[0] === 'incomplete');
  const passed = trial?.checks.filter(check => check.status === 'passed').length ?? 0;
  const runTrial = <button className="button primary" disabled={readOnly} onClick={() => void start('dryRun', 'dry-run')}>Run Trial</button>;
  const editButton = <button className="button secondary" onClick={editRules}>Edit Rules</button>;
  // One status line and at most one primary action. Earlier states win: the draft, then the saved rules, then the trial run, then approval.
  let message: ReactNode = null;
  let action: ReactNode = null;
  let hint: ReactNode = null;
  if (draftRun.running) {
    // The proposal below shows the draft in progress.
  } else if (scope.status === 'empty') {
    message = 'No rules yet. Draft them from the Private Copy, or write them in Edit Rules.';
    action = <button className="button primary" disabled={readOnly} onClick={() => setConfirmDraft(true)}>Draft Rules</button>;
  }
  else if (scope.status === 'stale') {
    message = 'The copy changed since these rules were saved. Save the rules again in Edit Rules.';
    action = editButton;
  }
  else if (approved) {
    message = 'Scope approved.';
    action = <Link className="button primary" to={`/projects/${encodeURIComponent(projectId)}?view=audit&step=run`}>Continue to Run Audit</Link>;
  }
  else if (dryRunRun.running) message = 'Running the trial… Each check builds in a fresh container.';
  else if (scope.approval.status === 'unavailable') {
    message = `Approval is unavailable for these rules${scope.approval.detail ? `: ${scope.approval.detail}` : '.'} Save the rules again in Edit Rules.`;
    action = editButton;
  }
  else if (!trial) {
    message = 'Run the trial to see whether each check passes on current code.';
    action = runTrial;
  }
  else if (trial.checks.some(check => check.status === 'incomplete')) {
    message = couldNotRun.length ? <>
      <p>Checks could not run for these rules:</p>
      <ul className="scope-assist-list">{couldNotRun.map(rule => <li key={rule.id}>{rule.statement}</li>)}</ul>
    </> : 'Some checks could not run. Run the trial again.';
    // Approval stays open here: the server and the inbox allow it, so the person can decide with the list above in view.
    action = <>
      {runTrial}
      <button className="button secondary" disabled={readOnly || !!scope.unknownDecision} onClick={onReviewScope}>Approve Scope</button>
    </>;
  }
  else {
    message = scope.unknownDecision ? 'A scope decision has an unknown outcome. Check it before approving again.'
      : `${passed} of ${trial.checks.length} checks pass on current code. Approve the rules before the audit starts.`;
    hint = 'On healthy code every check should pass.';
    action = <>
      <button className="button primary" disabled={readOnly || !!scope.unknownDecision} onClick={onReviewScope}>Approve Scope</button>
      <button className="button secondary" disabled={readOnly} onClick={() => void start('dryRun', 'dry-run')}>Run Trial Again</button>
    </>;
  }
  return <div className="scope-view">
    {(message || action || !!trialFailure || edited) && <div className="scope-status">
      <Failure error={trialFailure} next={dryRunRun.next}/>
      {message && <div role="status">{message}</div>}
      {hint && <p className="scope-hint">{hint}</p>}
      {edited && !approved && <p className="scope-hint">Unsaved rule edits are not part of this status. Save them in Edit Rules.</p>}
      {action && <div className="section-actions">{action}</div>}
    </div>}
    {confirmDraft && <Dialog title="Draft Rules?" close={() => setConfirmDraft(false)}>
      <p className="dialog-copy">Mentat’s agent reads the private copy and proposes rules. This spends model credit and usually takes a few minutes. Nothing is saved or approved until you do it.</p>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus onClick={() => setConfirmDraft(false)}>Cancel</button>
        <button className="button primary" disabled={readOnly} onClick={() => { setConfirmDraft(false); void start('draft', 'draft'); }}>Draft Rules</button>
      </div>
    </Dialog>}
    {rules.length > 0 && <section aria-labelledby="rules-list-title">
      <h2 id="rules-list-title">Rules</h2>
      <div className="task-list">{rules.map(rule => {
        const [tone, label] = ruleOutcome(rule, trial);
        const covers = coverage(rule, components);
        return <div className="work-row" key={rule.id}>
          <div>
            <strong>{rule.statement}</strong>
            {covers && <small>Covers {covers}</small>}
          </div>
          <Verdict tone={tone}>{label}</Verdict>
        </div>;
      })}</div>
    </section>}
    {scope.changes.approved && scope.changes.approved.length > 0 && <section aria-labelledby="changed-rules-title">
      <h2 id="changed-rules-title">Changed Since Last Approval</h2>
      <ChangeList changes={scope.changes.approved}/>
    </section>}
    {(scope.draft || draftRun.running || !!draftFailure) && <DraftPanel draft={scope.draft} changes={scope.changes.draft} running={draftRun.running} failure={draftFailure} next={draftRun.next} readOnly={readOnly}
      onDraft={() => setConfirmDraft(true)} onLoad={loadDraft}/>}
    <details className="console-disclosure" ref={editRef}>
      <summary>Edit Rules</summary>
      {rules.length > 0 && !scope.draft && <div className="section-actions">
        <button type="button" className="button secondary" disabled={readOnly || draftRun.running} onClick={() => setConfirmDraft(true)}>Draft Rules Again</button>
      </div>}
      <form className="scope-form" onSubmit={save} aria-busy={saving}>
        <p className="page-description">Save Rules writes these rules into the Private Copy. Review them before the audit starts.</p>
        <details className="scope-disclosure">
          <summary>Paste Manifest JSON</summary>
          <label className="scope-field"><span className="field-label">Manifest JSON</span>
            <textarea rows={6} value={pasted} onChange={event => setPasted(event.target.value)}/>
          </label>
          <div className="section-actions"><button type="button" className="button secondary" onClick={fillFromPaste}>Fill Form from Manifest</button></div>
        </details>
        <fieldset disabled={saving}>
          <div className="scope-grid">
            <label className="scope-field"><span className="field-label">Summary</span>
              <input required maxLength={500} value={draft.summary} onChange={event => setDraft({ ...draft, summary: event.target.value })}/>
            </label>
            <label className="scope-field"><span className="field-label">Capability</span>
              <input required value={draft.capability} onChange={event => setDraft({ ...draft, capability: event.target.value })}/>
              <small className="scope-hint">Writes <code>openspec/specs/{draft.capability.trim() || 'capability'}/spec.md</code>.</small>
            </label>
          </div>
          <label className="scope-field"><span className="field-label">Components</span>
            <textarea rows={4} value={draft.components} onChange={event => setDraft({ ...draft, components: event.target.value })}/>
            <small className="scope-hint">One per line: an ID, a colon, then paths separated by commas, such as exchange: src/exchange, src/api</small>
          </label>
          <label className="scope-field"><span className="field-label">Check Plan</span>
            <textarea rows={4} value={draft.plan} onChange={event => setDraft({ ...draft, plan: event.target.value })}/>
            <small className="scope-hint">One JSON argument list per line, such as ["cargo", "test"]</small>
          </label>
          <fieldset className="scope-obligations">
            <legend>Rules</legend>
            {draft.obligations.map((item, index) => {
              const checkOptions = [...new Set([...planKeys, ...item.checks])];
              const witnessOptions = [...new Set([...planKeys, ...(item.witness ? [item.witness] : [])])];
              return <fieldset key={index} className="scope-obligation">
                <legend>{`Rule ${index + 1}`}</legend>
                <div className="scope-grid">
                  <Field label="ID"><input required value={item.id} onChange={event => patch(index, () => ({ id: event.target.value }))}/></Field>
                  <Field label="Requirement ID (Optional)"><input value={item.requirementId} onChange={event => patch(index, () => ({ requirementId: event.target.value }))}/></Field>
                  <Field label="Source"><input required value={item.source} onChange={event => patch(index, () => ({ source: event.target.value }))}/></Field>
                  <Field label="Components"><input value={item.components} onChange={event => patch(index, () => ({ components: event.target.value }))}/></Field>
                  <Field label="Depends On"><input value={item.dependsOn} onChange={event => patch(index, () => ({ dependsOn: event.target.value }))}/></Field>
                </div>
                <Field label="Statement"><textarea required rows={3} value={item.statement} onChange={event => patch(index, () => ({ statement: event.target.value }))}/></Field>
                <fieldset className="scope-checks">
                  <legend>Checks</legend>
                  {checkOptions.length ? checkOptions.map(key => <label key={key} className="scope-check">
                    <input type="checkbox" checked={item.checks.includes(key)} onChange={event => patch(index, current => ({ checks: event.target.checked ? [...current.checks, key] : current.checks.filter(check => check !== key) }))}/>
                    <code>{display(key)}</code>
                  </label>) : <p className="scope-hint">Add checks to the check plan first.</p>}
                </fieldset>
                <div className="scope-grid">
                  <Field label="Check Shown to Fail"><select value={item.witness} onChange={event => patch(index, () => ({ witness: event.target.value }))}>
                    <option value="">No Check Shown to Fail</option>
                    {witnessOptions.map(key => <option key={key} value={key}>{display(key)}</option>)}
                  </select></Field>
                  {item.witness && <>
                    <Field label="Expected Exit Code"><input type="number" min={1} max={125} required value={item.exitCode} onChange={event => patch(index, () => ({ exitCode: event.target.value }))}/></Field>
                    <Field label="Expected Failure Line"><input required value={item.stdoutLine} onChange={event => patch(index, () => ({ stdoutLine: event.target.value }))}/></Field>
                  </>}
                </div>
                <div className="section-actions">
                  <button type="button" className="button secondary" aria-label={`Remove Rule ${index + 1}`} onClick={() => setDraft({ ...draft, obligations: draft.obligations.filter((_, position) => position !== index) })}>Remove Rule</button>
                </div>
              </fieldset>;
            })}
            <div className="section-actions">
              <button type="button" className="button secondary" onClick={() => setDraft({ ...draft, obligations: [...draft.obligations, blankObligation] })}>Add Rule</button>
            </div>
          </fieldset>
          <RequirementsEditor
            obligations={draft.obligations.map(item => ({ id: item.id, statement: item.statement }))}
            requirements={draft.requirements}
            unknownAreas={unknownAreas}
            componentPaths={componentPaths}
            onChange={requirements => setDraft({ ...draft, requirements })}/>
        </fieldset>
        {errors.length > 0 && <div role="alert" className="error scope-errors"><p>The rules were not saved.</p><ul>{errors.map((message, index) => <li key={index}>{message}</li>)}</ul></div>}
        <ErrorNotice error={failure}/>
        {saved && <p role="status">Saved · {saved.fas.records} requirements seeded across {saved.fas.areas} areas</p>}
        <div className="section-actions"><button className="button primary" type="submit" disabled={saving || readOnly}>Save Rules</button></div>
      </form>
    </details>
    <details className="console-disclosure">
      <summary>Details</summary>
      <dl className="review-scope">
        {scope.scopeDigest && <div><dt>Scope Digest</dt><dd><code>{scope.scopeDigest}</code></dd></div>}
        {scope.revision && <div><dt>Revision</dt><dd><code>{scope.revision}</code></dd></div>}
        {scope.approval.subjectDigest && <div><dt>Approved Subject</dt><dd><code>{scope.approval.subjectDigest}</code></dd></div>}
        {trial && <div><dt>Trial Image</dt><dd><code>{trial.imageId}</code></dd></div>}
      </dl>
      {trial && <TrialDetails record={trial}/>}
      {scope.changes.approved && scope.changes.approved.length > 0 && <ChangeTable label="Changes Since Last Approval" changes={scope.changes.approved}/>}
    </details>
  </div>;
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return <label className="scope-field"><span className="field-label">{label}</span>{children}</label>;
}
