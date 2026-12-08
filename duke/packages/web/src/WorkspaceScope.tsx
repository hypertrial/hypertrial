// Wiring for T11 (ProjectPanel views array, ahead of 'operations'):
//   ['workspace', 'Workspace', FolderGit2] -> <WorkspaceView project={project}/>
//   ['scope', 'Scope', ListTree]           -> <ScopeView project={project} onReviewScope={openScopeReview}/>
// onReviewScope opens the Gate A dialog ("Approve Audit Scope") for the saved scope. Both views render inside the console content, so they add no h1.
import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { NextAction, OperationReceipt, Project, ScopeManifest, ScopeObligation, ScopeSaveResult, ScopeSnapshot, WorkspaceRecord, WorkspaceTemplate } from '@hypertrial/contracts';
import { post, request } from './api';
import { Empty, ErrorNotice, short } from './ui';
import './workspace-scope.css';

type ProjectWorkspace = { workspace: WorkspaceRecord | null; creating: { operationId: string } | null };
type ScopeState = ScopeSnapshot & { unknownDecision?: { requestId: string } };
type SavedScope = Extract<ScopeSaveResult, { status: 'saved' }>;
// Requirement IDs are optional on save, but the contract type makes them required on read.
type ManifestInput = Omit<ScopeManifest, 'obligations'> & { obligations: (Omit<ScopeObligation, 'requirement_id'> & { requirement_id?: string })[] };
type ScopeBody = { summary: string; plan: string[][]; manifest: ManifestInput };
// Mentat names the next action on a refused operation; the shared receipt type does not declare it yet.
type ReceiptWithNext = OperationReceipt & { next?: NextAction };

const templates: Record<WorkspaceTemplate, string> = { rust: 'Rust', python: 'Python', node: 'Node' };
const active = (receipt?: OperationReceipt) => receipt?.status === 'running' || receipt?.status === 'cancel_requested';
const lines = (text: string) => text.split('\n').flatMap((raw, index) => raw.trim() ? [{ text: raw.trim(), line: index + 1 }] : []);
const list = (text: string) => text.split(',').map(item => item.trim()).filter(Boolean);
const display = (key: string) => (JSON.parse(key) as string[]).join(' ');

function parseArgv(text: string): string[] | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return Array.isArray(value) && value.every(item => typeof item === 'string') ? value : undefined;
  } catch { return undefined; }
}

function useProjectWorkspace(project: Project) {
  return useQuery({ queryKey: ['project-workspace', project.id], queryFn: () => request<ProjectWorkspace>(`/projects/${encodeURIComponent(project.id)}/workspace`), retry: false });
}

// The copy is built by a Mentat operation, so the view polls it every 2 s until it settles.
function useCopyOperation(operationId?: string) {
  return useQuery({
    queryKey: ['operation', operationId],
    queryFn: () => request<OperationReceipt>('/operations/' + encodeURIComponent(operationId!)),
    enabled: !!operationId,
    retry: false,
    refetchInterval: ({ state }) => state.error || (state.data && !active(state.data)) ? false : 2000,
  });
}

export function WorkspaceView({ project }: { project: Project }) {
  const client = useQueryClient();
  const workspace = useProjectWorkspace(project);
  const [template, setTemplate] = useState<WorkspaceTemplate>('rust');
  const [started, setStarted] = useState<string>();
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<unknown>();
  const operationId = workspace.data?.creating?.operationId ?? started;
  const receipt = useCopyOperation(operationId);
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
    <button className="button secondary" onClick={() => void workspace.refetch()}>Retry Loading Workspace</button>
  </>;
  if (!workspace.data) return <p className="page-description">Checking the Audit Copy…</p>;
  const record = workspace.data.workspace;
  if (record) return <div className="workspace-view">
    <dl className="review-scope workspace-facts">
      <div><dt>Copy Path</dt><dd><code>{record.copy}</code></dd></div>
      <div><dt>Branch</dt><dd><code>{record.branch}</code></dd></div>
      <div><dt>Source Head</dt><dd><code title={record.sourceHead}>{short(record.sourceHead)}</code></dd></div>
      <div><dt>Image ID</dt><dd><code>{record.imageId}</code></dd></div>
    </dl>
    <p>Next: <Link to={`/projects/${encodeURIComponent(project.id)}?view=scope`}>Define the Scope</Link></p>
  </div>;
  if (pending) return <p role="status">Creating Audit Copy… Building the runner image can take several minutes.</p>;
  const next = (outcome as ReceiptWithNext | undefined)?.next;
  const notice = startError ?? (receipt.isError ? receipt.error : undefined);
  return <div className="workspace-view">
    <p className="page-description">Mentat clones this repository into a private copy. The original is never written.</p>
    {outcome && <>
      <ErrorNotice error={outcome.error ?? 'Mentat did not create the Audit Copy.'}/>
      {next && next !== 'none' && <p><Link className="text-button" to="/setup">Open Setup</Link></p>}
      <p>Fix the reported error, then select Create Audit Copy again.</p>
    </>}
    <ErrorNotice error={notice}/>
    <div className="section-actions">
      <label className="workspace-template"><span className="field-label">Template</span>
        <select value={template} onChange={event => setTemplate(event.target.value as WorkspaceTemplate)}>
          {Object.entries(templates).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select>
      </label>
      <button className="button primary" disabled={starting} onClick={() => void create()}>Create Audit Copy</button>
    </div>
  </div>;
}

export function ScopeView({ project, onReviewScope }: { project: Project; onReviewScope: () => void }) {
  const workspace = useProjectWorkspace(project);
  if (workspace.isError) return <>
    <ErrorNotice error={workspace.error}/>
    <button className="button secondary" onClick={() => void workspace.refetch()}>Retry Loading Workspace</button>
  </>;
  if (!workspace.data) return <p className="page-description">Checking the Audit Copy…</p>;
  const record = workspace.data.workspace;
  if (!record) return <Empty title="No Audit Copy Yet">{workspace.data.creating ? 'The Audit Copy is still being created. Define its scope once it is ready.' : 'Create an Audit Copy in Workspace, then define its scope here.'}</Empty>;
  return <ScopeEditor key={record.workspaceId} workspaceId={record.workspaceId} onReviewScope={onReviewScope}/>;
}

function ScopeEditor({ workspaceId, onReviewScope }: { workspaceId: string; onReviewScope: () => void }) {
  const scopeQuery = useQuery({ queryKey: ['workspace-scope', workspaceId], queryFn: () => request<ScopeState>(`/workspaces/${encodeURIComponent(workspaceId)}/scope`), retry: false });
  const scope = scopeQuery.data;
  return <>
    <ErrorNotice error={scopeQuery.error}/>
    {scope ? <>
      <ScopeStatus scope={scope} onReviewScope={onReviewScope}/>
      <ScopeForm workspaceId={workspaceId} scope={scope}/>
    </> : scopeQuery.isError ? <button className="button secondary" onClick={() => void scopeQuery.refetch()}>Retry Loading Scope</button>
    : <p className="page-description">Loading the scope…</p>}
  </>;
}

function ScopeStatus({ scope, onReviewScope }: { scope: ScopeState; onReviewScope: () => void }) {
  if (scope.status === 'empty') return null;
  if (scope.status === 'stale') return <div className="scope-status" role="status"><p>The copy changed since this scope was saved. Save the scope again.</p></div>;
  if (scope.approval.status === 'approved') return <div className="scope-status" role="status"><p>Scope Approved · Next: Start the Audit</p></div>;
  if (scope.approval.status === 'needs-approval') return <div className="scope-status" role="status">
    <p>Review the saved scope before the audit starts.</p>
    {scope.unknownDecision && <p>A scope decision has an unknown outcome. Check it before reviewing the scope again.</p>}
    <button className="button primary" disabled={!!scope.unknownDecision} onClick={onReviewScope}>Review Scope</button>
  </div>;
  return <div className="scope-status" role="status"><p>Approval is unavailable for this scope{scope.approval.detail ? `: ${scope.approval.detail}` : '.'} Save the scope again.</p></div>;
}

interface ObligationDraft { id: string; requirementId: string; statement: string; source: string; components: string; dependsOn: string; assumptions: string[]; checks: string[]; witness: string; exitCode: string; stdoutLine: string }
interface ScopeDraft { summary: string; capability: string; components: string; plan: string; obligations: ObligationDraft[] }
const blankObligation: ObligationDraft = { id: '', requirementId: '', statement: '', source: '', components: '', dependsOn: '', assumptions: [], checks: [], witness: '', exitCode: '1', stdoutLine: '' };

// Checks and the witness are kept as JSON argv strings so they compare by value.
function manifestDraft(manifest: ManifestInput): Pick<ScopeDraft, 'capability' | 'components' | 'obligations'> {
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

function initialDraft(scope: ScopeState): ScopeDraft {
  return {
    summary: scope.summary ?? '',
    plan: (scope.plan ?? []).map(argv => JSON.stringify(argv)).join('\n'),
    capability: '',
    components: '',
    obligations: [],
    ...(scope.manifest ? manifestDraft(scope.manifest) : {}),
  };
}

// Reports every line it cannot read, so nothing reaches Mentat that the form misread.
function payloadFrom(draft: ScopeDraft): { body: ScopeBody } | { errors: string[] } {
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
  return { body: { summary: draft.summary.trim(), plan, manifest: { version: 1, notes_path: `openspec/specs/${draft.capability.trim()}/spec.md`, components, obligations } } };
}

function ScopeForm({ workspaceId, scope }: { workspaceId: string; scope: ScopeState }) {
  const client = useQueryClient();
  // Mounted once per copy: later refetches keep the form the user is editing.
  const [draft, setDraft] = useState(() => initialDraft(scope));
  const [pasted, setPasted] = useState('');
  const [errors, setErrors] = useState<string[]>([]);
  const [failure, setFailure] = useState<unknown>();
  const [saved, setSaved] = useState<SavedScope>();
  const [saving, setSaving] = useState(false);
  const planKeys = lines(draft.plan).flatMap(({ text }) => { const argv = parseArgv(text); return argv ? [JSON.stringify(argv)] : []; });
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
        await client.invalidateQueries({ queryKey: ['workspace-scope', workspaceId] });
      }
    } catch (error) { setFailure(error); }
    finally { setSaving(false); }
  };
  return <form className="scope-form" onSubmit={save} aria-busy={saving}>
    <p className="page-description">Save Scope writes this scope into the audit copy. Review it before the audit starts.</p>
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
        <legend>Obligations</legend>
        {draft.obligations.map((item, index) => {
          const checkOptions = [...new Set([...planKeys, ...item.checks])];
          const witnessOptions = [...new Set([...planKeys, ...(item.witness ? [item.witness] : [])])];
          return <fieldset key={index} className="scope-obligation">
            <legend>Obligation {index + 1}</legend>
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
              <Field label="Witness Check"><select value={item.witness} onChange={event => patch(index, () => ({ witness: event.target.value }))}>
                <option value="">No Witness</option>
                {witnessOptions.map(key => <option key={key} value={key}>{display(key)}</option>)}
              </select></Field>
              {item.witness && <>
                <Field label="Witness Exit Code"><input type="number" min={1} max={125} required value={item.exitCode} onChange={event => patch(index, () => ({ exitCode: event.target.value }))}/></Field>
                <Field label="Witness FAILED Line"><input required value={item.stdoutLine} onChange={event => patch(index, () => ({ stdoutLine: event.target.value }))}/></Field>
              </>}
            </div>
            <div className="section-actions">
              <button type="button" className="button secondary" aria-label={`Remove Obligation ${index + 1}`} onClick={() => setDraft({ ...draft, obligations: draft.obligations.filter((_, position) => position !== index) })}>Remove Obligation</button>
            </div>
          </fieldset>;
        })}
        <div className="section-actions">
          <button type="button" className="button secondary" onClick={() => setDraft({ ...draft, obligations: [...draft.obligations, blankObligation] })}>Add Obligation</button>
        </div>
      </fieldset>
    </fieldset>
    {errors.length > 0 && <div role="alert" className="error scope-errors"><p>The scope was not saved.</p><ul>{errors.map((message, index) => <li key={index}>{message}</li>)}</ul></div>}
    <ErrorNotice error={failure}/>
    {saved && <p role="status">Saved · <code>{saved.scopeDigest}</code> · {saved.fas.records} requirements seeded across {saved.fas.areas} areas</p>}
    <div className="section-actions"><button className="button primary" type="submit" disabled={saving}>Save Scope</button></div>
  </form>;
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return <label className="scope-field"><span className="field-label">{label}</span>{children}</label>;
}
