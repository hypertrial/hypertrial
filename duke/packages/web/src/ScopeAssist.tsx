// Draft, Changes and Dry Run panels of the Scope view. Controlled: WorkspaceScope owns the operations, the polling and the
// form. `running` disables the action and shows progress. `failure` and `next` come from a failed operation; `next` adds
// Open Settings when Mentat names a setup step. Callbacks start work or load a draft; nothing here saves or approves.
import { Link } from 'react-router-dom';
import type { DryRunRecord, NextAction, ScopeChange, ScopeDraft, ScopeForm } from '@hypertrial/contracts';
import { ErrorNotice } from './ui';
import './scope-assist.css';

type Tone = 'pass' | 'fail' | 'incomplete' | 'violation' | '';
const checkResults: Record<DryRunRecord['checks'][number]['status'], [Tone, string]> = { passed: ['pass', 'Passed'], failed: ['fail', 'Failed'], incomplete: ['incomplete', 'Incomplete'] };
const predictions: Record<DryRunRecord['obligations'][number]['checks'][number]['predicted'], [Tone, string]> = { pass: ['pass', 'Pass'], violation: ['violation', 'Violation'], incomplete: ['incomplete', 'Incomplete'] };
const fieldLabels: Record<string, string> = { area: 'Area', origin: 'Origin', source: 'Source', statement: 'Statement', requirement_id: 'Requirement ID', components: 'Components', depends_on: 'Depends On', assumptions: 'Assumptions', checks: 'Checks', witness: 'Witness' };
const pathNames: Record<string, string> = { components: 'Component', obligations: 'Obligation', requirements: 'Requirement' };

// Readable labels for the diff paths in h1-spec §1.1. Plan indexes are zero-based.
export function changeLabel(path: string): string {
  if (path === 'summary') return 'Summary';
  if (path === 'notes_path') return 'Notes Path';
  const [kind, id, field] = path.split('/');
  if (kind === 'plan') return `Check Plan Item ${Number(id) + 1}`;
  return [`${pathNames[kind] ?? kind} ${id}`, field && (fieldLabels[field] ?? field)].filter(Boolean).join(' · ');
}

function Verdict({ tone, children }: { tone: Tone; children: string }) {
  return <span className={tone ? `status status-${tone}` : 'status'}><span className="status-dot"/>{children}</span>;
}

function Failure({ error, next }: { error: unknown; next?: NextAction }) {
  if (!error) return null;
  return <>
    <ErrorNotice error={error}/>
    {next && next !== 'none' && <p><Link className="text-button" to="/settings">Open Settings</Link></p>}
    <p className="scope-hint">Fix the reported error, then try again.</p>
  </>;
}

function Value({ value }: { value: unknown }) {
  return value === null || value === undefined ? <span className="scope-hint">None</span> : <code>{JSON.stringify(value)}</code>;
}

function ChangeTable({ label, changes }: { label: string; changes: ScopeChange[] }) {
  return <div className="scope-scroll" role="region" aria-label={label} tabIndex={0}>
    <table className="scope-table">
      <thead><tr><th scope="col">Field</th><th scope="col">Before</th><th scope="col">After</th></tr></thead>
      <tbody>{changes.map(change => <tr key={change.path}><td>{changeLabel(change.path)}</td><td><Value value={change.before}/></td><td><Value value={change.after}/></td></tr>)}</tbody>
    </table>
  </div>;
}

export function DraftPanel({ draft, changes, running, failure, next, onDraft, onLoad }: {
  draft?: ScopeDraft; changes: ScopeChange[] | null; running: boolean; failure?: unknown; next?: NextAction;
  onDraft: () => void; onLoad: (form: ScopeForm) => void;
}) {
  return <section className="scope-panel">
    <h3>Draft</h3>
    <Failure error={failure} next={next}/>
    {running ? <p role="status">Drafting the Scope… This usually takes a few minutes.</p>
      : draft ? <>
        <p role="status">Draft from <code>{draft.revision.slice(0, 7)}</code> · <Verdict tone={draft.status === 'valid' ? 'pass' : 'fail'}>{draft.status === 'valid' ? 'Valid' : 'Invalid'}</Verdict> · {draft.agent.tokens.toLocaleString()} tokens</p>
        {draft.errors.length > 0 && <ul className="scope-assist-list">{draft.errors.map((message, index) => <li key={index}>{message}</li>)}</ul>}
        <p className="scope-hint">{draft.status === 'valid' ? 'Load Draft into Form to review it, then save the scope.' : 'Load Draft into Form, fix these errors, then save the scope.'}</p>
        <div className="section-actions"><button className="button secondary" onClick={() => onLoad(draft.form)}>Load Draft into Form</button></div>
        {changes && <>
          <h4>Changes from Saved Scope</h4>
          {changes.length ? <ChangeTable label="Changes from Saved Scope" changes={changes}/> : <p className="scope-hint">The draft matches the saved scope.</p>}
        </>}
      </>
      : !failure && <p>Mentat's agent reads the copy and proposes a scope. Nothing is saved or approved until you do it.</p>}
    <div className="section-actions"><button className="button primary" disabled={running} onClick={onDraft}>{draft ? 'Draft Scope Again' : 'Draft Scope'}</button></div>
  </section>;
}

export function ChangesPanel({ changes }: { changes: ScopeChange[] | null }) {
  return <section className="scope-panel">
    <h3>Changes Since Approval</h3>
    {changes === null ? <p>Review and approve the scope to track changes since approval.</p>
      : changes.length ? <ChangeTable label="Changes Since Approval" changes={changes}/>
      : <p>No changes since approval. The approved scope matches the saved scope.</p>}
  </section>;
}

export function DryRunPanel({ scopeStatus, approved, record, running, failure, next, onRun }: {
  scopeStatus: 'empty' | 'saved' | 'stale'; approved: boolean; record?: DryRunRecord; running: boolean; failure?: unknown; next?: NextAction;
  onRun: () => void;
}) {
  const blocked = approved ? 'This scope is approved, so its Dry Run is final.'
    : scopeStatus === 'empty' ? 'Save the scope before running the Dry Run.'
    : scopeStatus === 'stale' ? 'The copy changed since this scope was saved. Save the scope again, then run the Dry Run.'
    : undefined;
  const passed = record?.checks.filter(check => check.status === 'passed').length ?? 0;
  return <section className="scope-panel">
    <h3>Dry Run</h3>
    <Failure error={failure} next={next}/>
    {running ? <p role="status">Running Checks… Each check builds in a fresh container.</p>
      : record ? <>
        <p role="status">{passed} of {record.checks.length} Checks Pass.</p>
        <p className="scope-hint">{passed === record.checks.length ? 'Every check passed. Review the scope to approve it.' : 'Open the output of each check that did not pass. Healthy code should pass every check.'}</p>
        <div className="scope-scroll" role="region" aria-label="Dry Run Checks" tabIndex={0}>
          <table className="scope-table">
            <thead><tr><th scope="col">Check</th><th scope="col">Result</th><th scope="col">Exit</th><th scope="col">Output</th></tr></thead>
            <tbody>{record.checks.map((check, index) => <tr key={index}>
              <td><code>{check.command.join(' ')}</code></td>
              <td><Verdict tone={checkResults[check.status][0]}>{checkResults[check.status][1]}</Verdict>{check.reason && <p className="scope-hint">{check.reason}</p>}</td>
              <td>{check.exitCode ?? 'None'}</td>
              <td><details><summary>Output</summary><pre>{check.stdoutTail || 'No output'}</pre></details></td>
            </tr>)}</tbody>
          </table>
        </div>
        <h4>Predicted Verdicts</h4>
        <div className="scope-scroll" role="region" aria-label="Predicted Verdicts" tabIndex={0}>
          <table className="scope-table">
            <thead><tr><th scope="col">Obligation</th><th scope="col">Predicted Verdict</th></tr></thead>
            <tbody>{record.obligations.map(obligation => <tr key={obligation.id}>
              <td><code>{obligation.id}</code></td>
              <td>{obligation.checks.length ? <ul className="scope-assist-list">{obligation.checks.map((check, index) => <li key={index}><Verdict tone={predictions[check.predicted][0]}>{predictions[check.predicted][1]}</Verdict> <code>{check.command.join(' ')}</code></li>)}</ul> : 'No checks'}</td>
            </tr>)}</tbody>
          </table>
        </div>
      </>
      : !failure && <p>Runs every planned check once on the saved scope. On healthy code every check should pass.</p>}
    {!running && blocked && <p className="scope-hint">{blocked}</p>}
    <div className="section-actions"><button className="button primary" disabled={running || approved || scopeStatus !== 'saved'} onClick={onRun}>{record ? 'Run Dry Run Again' : 'Run Dry Run'}</button></div>
  </section>;
}
