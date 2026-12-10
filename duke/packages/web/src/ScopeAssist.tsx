// Presentation pieces of the Rules step: the proposed rules, the change lists and the trial run details. Controlled: WorkspaceScope
// owns the operations, the polling and the form. `running` disables the action and shows progress. `failure` and `next` come from a
// failed operation; `next` adds Open Settings when Mentat names a setup step. Callbacks start work or load a draft; nothing here saves or approves.
import { Link } from 'react-router-dom';
import type { DryRunRecord, NextAction, ScopeChange, ScopeDraft, ScopeForm } from '@hypertrial/contracts';
import { ErrorNotice } from './ui';
import './scope-assist.css';

export type Tone = 'pass' | 'fail' | 'incomplete' | 'violation' | '';
const checkResults: Record<DryRunRecord['checks'][number]['status'], [Tone, string]> = { passed: ['pass', 'Passed'], failed: ['fail', 'Failed'], incomplete: ['incomplete', 'Incomplete'] };
const predictions: Record<DryRunRecord['obligations'][number]['checks'][number]['predicted'], [Tone, string]> = { pass: ['pass', 'Pass'], violation: ['violation', 'Violation'], incomplete: ['incomplete', 'Incomplete'] };
const fieldLabels: Record<string, string> = { area: 'Area', origin: 'Origin', source: 'Source', statement: 'Statement', requirement_id: 'Requirement ID', components: 'Components', depends_on: 'Depends On', assumptions: 'Assumptions', checks: 'Checks', witness: 'Check Shown to Fail' };
const pathNames: Record<string, string> = { components: 'Component', obligations: 'Rule', requirements: 'Requirement' };

// Readable labels for the diff paths in h1-spec §1.1. Plan indexes are zero-based.
export function changeLabel(path: string): string {
  if (path === 'summary') return 'Summary';
  if (path === 'notes_path') return 'Notes Path';
  const [kind, id, field] = path.split('/');
  if (kind === 'plan') return `Check Plan Item ${Number(id) + 1}`;
  return [`${pathNames[kind] ?? kind} ${id}`, field && (fieldLabels[field] ?? field)].filter(Boolean).join(' · ');
}

export function Verdict({ tone, children }: { tone: Tone; children: string }) {
  return <span className={tone ? `status status-${tone}` : 'status'}><span className="status-dot"/>{children}</span>;
}

export function Failure({ error, next }: { error: unknown; next?: NextAction }) {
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

// The before and after values of each change, for the Details disclosure.
export function ChangeTable({ label, changes }: { label: string; changes: ScopeChange[] }) {
  return <div className="scope-scroll" role="region" aria-label={label} tabIndex={0}>
    <table className="scope-table">
      <thead><tr><th scope="col">Field</th><th scope="col">Before</th><th scope="col">After</th></tr></thead>
      <tbody>{changes.map(change => <tr key={change.path}><td>{changeLabel(change.path)}</td><td><Value value={change.before}/></td><td><Value value={change.after}/></td></tr>)}</tbody>
    </table>
  </div>;
}

export function ChangeList({ changes }: { changes: ScopeChange[] }) {
  return <ul className="scope-assist-list">{changes.map(change => <li key={change.path}>{changeLabel(change.path)}</li>)}</ul>;
}

export function DraftPanel({ draft, changes, running, failure, next, readOnly, onDraft, onLoad }: {
  draft?: ScopeDraft; changes: ScopeChange[] | null; running: boolean; failure?: unknown; next?: NextAction; readOnly: boolean;
  onDraft: () => void; onLoad: (form: ScopeForm) => void;
}) {
  return <section className="scope-panel" aria-labelledby="proposed-rules-title">
    <h2 id="proposed-rules-title">Proposed Rules</h2>
    <Failure error={failure} next={next}/>
    {running ? <p role="status">Drafting the Rules… This usually takes a few minutes.</p>
      : draft ? <>
        <p role="status">Draft <Verdict tone={draft.status === 'valid' ? 'pass' : 'fail'}>{draft.status === 'valid' ? 'Valid' : 'Invalid'}</Verdict> · {draft.agent.tokens.toLocaleString()} tokens</p>
        {draft.errors.length > 0 && <ul className="scope-assist-list">{draft.errors.map((message, index) => <li key={index}>{message}</li>)}</ul>}
        <p className="scope-hint">{draft.status === 'valid' ? 'Load Draft into Form to review it, then save the rules.' : 'Load Draft into Form, fix these errors, then save the rules.'}</p>
        <div className="section-actions"><button className="button secondary" onClick={() => onLoad(draft.form)}>Load Draft into Form</button></div>
        {changes && <>
          <h3>Changes from Saved Rules</h3>
          {changes.length ? <ChangeList changes={changes}/> : <p className="scope-hint">The draft matches the saved rules.</p>}
          <details className="console-disclosure"><summary>Details</summary>
            <dl className="review-scope"><div><dt>Draft Revision</dt><dd><code>{draft.revision}</code></dd></div></dl>
            {changes.length > 0 && <ChangeTable label="Changes from Saved Rules" changes={changes}/>}
          </details>
        </>}
      </>
      : !failure && <p>Mentat's agent reads the copy and proposes rules. Nothing is saved or approved until you do it.</p>}
    <div className="section-actions"><button className="button secondary" disabled={running || readOnly} onClick={onDraft}>{draft ? 'Draft Rules Again' : 'Draft Rules'}</button></div>
  </section>;
}

// The raw trial run: each check's command, result, exit code and output, and the verdict each obligation is predicted to get.
export function TrialDetails({ record }: { record: DryRunRecord }) {
  return <>
    <div className="scope-scroll" role="region" aria-label="Trial Run Checks" tabIndex={0}>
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
    <h3>Predicted Verdicts</h3>
    <div className="scope-scroll" role="region" aria-label="Predicted Verdicts" tabIndex={0}>
      <table className="scope-table">
        <thead><tr><th scope="col">Rule</th><th scope="col">Predicted Verdict</th></tr></thead>
        <tbody>{record.obligations.map(obligation => <tr key={obligation.id}>
          <td><code>{obligation.id}</code></td>
          <td>{obligation.checks.length ? <ul className="scope-assist-list">{obligation.checks.map((check, index) => <li key={index}><Verdict tone={predictions[check.predicted][0]}>{predictions[check.predicted][1]}</Verdict> <code>{check.command.join(' ')}</code></li>)}</ul> : 'No checks'}</td>
        </tr>)}</tbody>
      </table>
    </div>
  </>;
}
