import { useState, type FormEvent } from 'react';
import { useMutation } from '@tanstack/react-query';
import type { AuditDetail, CasView } from '@hypertrial/contracts';
import { editCas, RequestError } from './api';
import { useAuditActions } from './audit-actions';
import { basisLabels, canApprove, claimRows, coverageEdit, coverageGroups, coverageLabels, addClaimEdit, descendantIds, editFailure, exampleLabels, nextClaimId, nextId, parseSources, removeAssumptionEdit, removeClaimEdit, resolveHeldEdit, setAssumptionEdit, sourceLabel, statusSentence, updateClaimEdit, type Assumption, type Basis, type Claim, type Coverage, type Edit, type Example } from './audit-model';
import DecisionDialog from './DecisionDialog';
import { Dialog, ErrorNotice } from './ui';
import { AssumptionList, ExampleList, useWorkspace } from './workspace';
import ClaimWorkspace from './ClaimWorkspace';

type Open =
  | { kind: 'claim'; claim?: Claim }
  | { kind: 'remove'; claim: Claim }
  | { kind: 'assumption'; assumption?: Assumption }
  | { kind: 'remove-assumption'; assumption: Assumption }
  | { kind: 'coverage'; path?: string }
  | { kind: 'resolve'; index: number }
  | { kind: 'approve' };

const coverageStatuses: Coverage[] = ['mapped', 'unresolved', 'out_of_scope'];
const toggle = (ids: string[], id: string) => (ids.includes(id) ? ids.filter(item => item !== id) : [...ids, id]);
// A source row in the claim editor: a path with optional lines, and the basis the source gives the claim.
type SourceRow = { text: string; basis: Basis };

// The specification of a held or awaiting audit: its held items, claims, coverage, and the one approval action.
// Each edit is a single request against the current version's digest, so a stale view is refused rather than merged.
export default function CasReview({ audit, cas, editable, busy = false }: { audit: AuditDetail; cas: CasView; editable: boolean; busy?: boolean }) {
  const { run, refresh } = useAuditActions(audit.id);
  const { review } = useWorkspace();
  const [open, setOpen] = useState<Open & { snapshot: CasView }>();
  const [notice, setNotice] = useState<string>();
  const save = useMutation({
    mutationFn: ({ baseDigest, edit }: { baseDigest: string; edit: Edit }) => editCas(audit.id, { baseDigest, edits: [edit] }),
    // Returning the reload keeps the save pending until the new digest is loaded, so the next edit cannot send the old one.
    onSuccess: () => { setOpen(undefined); return refresh(); },
    // A refused edit means the specification moved on: the page reloads it and says so, and the dialog closes.
    onError: error => {
      if (error instanceof RequestError && error.status === 409) { setOpen(undefined); setNotice(editFailure(409)); return refresh(); }
    },
  });
  // A reset while a save is pending would re-enable the controls before the new version loads.
  const show = (next: Open) => { if (save.isPending) return; save.reset(); setNotice(undefined); setOpen({ ...next, snapshot: cas }); };
  const submitEdit = (edit: Edit) => {
    if (open && !save.isPending) save.mutate({ baseDigest: open.snapshot.digest, edit });
  };
  const saveProblem = save.error ? editFailure(save.error instanceof RequestError ? save.error.status : undefined) : undefined;
  const rows = claimRows(cas.claims);
  const groups = coverageGroups(cas.coverage);
  const needsCheck = cas.qualification.status !== 'qualified' || cas.stale;
  const approvable = !busy && canApprove(audit, cas);
  const edited = audit.status === 'drafting_cas';
  const heldItems = cas.held.map((item, index) => ({ ...item, index }));
  return <section className="audit-section" aria-labelledby="cas-title">
    <div className="section-head">
      <h2 id="cas-title">Specification</h2>
      <span className="audit-version">Version {cas.version}</span>
    </div>
    {audit.status === 'awaiting_cas_approval' && <p className="audit-status">{statusSentence(audit)}</p>}
    {notice && <div className="notice" role="status"><p>{notice}</p></div>}
    {edited && <div className="notice" role="status">
      <p>The specification changed. Check it again before approving.</p>
      <div className="section-actions"><button className="button secondary" disabled={run.isPending || busy} onClick={() => run.mutate()}>Check Specification Again</button></div>
    </div>}
    {!edited && needsCheck && <div className="notice" role="status">
      <p>The specification must be checked again before you can approve it.</p>
      {cas.qualification.notes && <p>{cas.qualification.notes}</p>}
      <div className="section-actions"><button className="button secondary" disabled={run.isPending || busy} onClick={() => run.mutate()}>Check Specification Again</button></div>
    </div>}
    <ErrorNotice error={run.error}/>
    {review ? <ClaimWorkspace key={cas.digest} audit={audit} cas={cas} editable={editable} pending={save.isPending} approvable={approvable} busy={busy} show={show}/> : <>
    {heldItems.length > 0 && <div className="held-list">
      <h3>Held Items</h3>
      {heldItems.map(item => <div className="held-item" key={item.index}>
        <p>{item.question}</p>
        <small>Affects {item.affectedClaimIds.length ? item.affectedClaimIds.join(', ') : 'no claims'}</small>
        {item.resolution && <p className="claim-meta">Resolved: {item.resolution}</p>}
        {item.resolution && item.assumptions.length > 0 && <p className="claim-meta">Assumes: {item.assumptions.join('; ')}</p>}
        {editable && !item.resolution && <button className="button secondary" disabled={save.isPending} aria-label={`Resolve Held Item ${item.index + 1}`} onClick={() => show({ kind: 'resolve', index: item.index })}>Resolve</button>}
      </div>)}
    </div>}
    <div className="section-head">
      <h3>Assumptions</h3>
      {editable && <button className="button secondary" disabled={save.isPending} onClick={() => show({ kind: 'assumption' })}>Add Assumption</button>}
    </div>
    {cas.assumptions.length === 0 && <p className="claim-meta">None recorded.</p>}
    <AssumptionList assumptions={cas.assumptions} pending={save.isPending} edit={editable ? assumption => show({ kind: 'assumption', assumption }) : undefined} remove={editable ? assumption => show({ kind: 'remove-assumption', assumption }) : undefined}/>
    <div className="section-head">
      <h3>Claims</h3>
      {editable && <button className="button secondary" disabled={save.isPending} onClick={() => show({ kind: 'claim' })}>Add Claim</button>}
    </div>
    {rows.length === 0 && <p className="page-description">The specification has no claims.</p>}
    <ol className="claim-tree">
      {rows.map(({ claim, depth }) => <li className="claim" id={`claim-${claim.id}`} key={claim.id} style={{ paddingInlineStart: depth * 22 }}>
        <div className="claim-head"><code>{claim.id}</code><span className={`kind kind-${claim.kind}`}>{claim.kind}</span></div>
        <p>{claim.text}</p>
        {claim.sources.length > 0 && <p className="claim-meta">Sources: {claim.sources.map((source, index) => <span key={index}>{index > 0 && ', '}{sourceLabel(source)} <small>{basisLabels[source.basis]}</small></span>)}</p>}
        {claim.examples.length > 0 && <ExampleList examples={claim.examples}/>}
        {claim.assumptions.length > 0 && <p className="claim-meta">Assumptions: {claim.assumptions.join(', ')}</p>}
        {editable && <div className="claim-actions">
          <button className="button ghost" disabled={save.isPending} aria-label={`Edit Claim ${claim.id}`} onClick={() => show({ kind: 'claim', claim })}>Edit</button>
          <button className="button ghost" disabled={save.isPending} aria-label={`Remove Claim ${claim.id}`} onClick={() => show({ kind: 'remove', claim })}>Remove</button>
        </div>}
      </li>)}
    </ol>
    <div className="section-head">
      <h3>Coverage Map</h3>
      {editable && <button className="button secondary" disabled={save.isPending} onClick={() => show({ kind: 'coverage' })}>Set Coverage</button>}
    </div>
    {coverageStatuses.map(status => <div className="coverage-group" key={status}>
      <h4>{coverageLabels[status]} <span className="count">{groups[status].length}</span></h4>
      {groups[status].length === 0 && <p className="claim-meta">No paths.</p>}
      <ul>{groups[status].map(row => <li key={row.path}>
        <code>{row.path}</code> {row.claimIds.length > 0 && <small>Claims {row.claimIds.join(', ')}</small>}
        {editable && <button className="button ghost" disabled={save.isPending} aria-label={`Edit Coverage for ${row.path}`} onClick={() => show({ kind: 'coverage', path: row.path })}>Edit</button>}
      </li>)}</ul>
    </div>)}
    {audit.status === 'awaiting_cas_approval' && <div className="approve-bar">
      <p className="claim-meta">{busy ? 'Approval is unavailable while another audit is running.' : approvable ? 'Approval records exactly this version.' : 'Approval opens when the specification is checked and qualified.'}</p>
      <button className="button primary" disabled={!approvable || save.isPending} onClick={() => show({ kind: 'approve' })}>Approve Specification</button>
    </div>}
    </>}
    {open?.kind === 'claim' && <ClaimDialog claim={open.claim} claims={open.snapshot.claims} assumptions={open.snapshot.assumptions} pending={save.isPending} error={saveProblem} close={() => setOpen(undefined)} save={submitEdit}/>}
    {open?.kind === 'assumption' && <AssumptionDialog assumption={open.assumption} assumptions={open.snapshot.assumptions} pending={save.isPending} error={saveProblem} close={() => setOpen(undefined)} save={submitEdit}/>}
    {open?.kind === 'remove-assumption' && <Dialog title="Remove Assumption?" close={() => setOpen(undefined)} locked={save.isPending}>
      <p className="dialog-copy">Assumption <code>{open.assumption.id}</code> is removed from the specification.</p>
      <ErrorNotice error={saveProblem}/>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus disabled={save.isPending} onClick={() => setOpen(undefined)}>Cancel</button>
        <button className="button destructive" disabled={save.isPending} onClick={() => submitEdit(removeAssumptionEdit(open.assumption.id))}>Remove Assumption</button>
      </div>
    </Dialog>}
    {open?.kind === 'remove' && <Dialog title="Remove Claim?" close={() => setOpen(undefined)} locked={save.isPending}>
      <p className="dialog-copy">Claim <code>{open.claim.id}</code> is removed from the specification.</p>
      <ErrorNotice error={saveProblem}/>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus disabled={save.isPending} onClick={() => setOpen(undefined)}>Cancel</button>
        <button className="button destructive" disabled={save.isPending} onClick={() => submitEdit(removeClaimEdit(open.claim.id))}>Remove Claim</button>
      </div>
    </Dialog>}
    {open?.kind === 'coverage' && <CoverageDialog cas={open.snapshot} path={open.path} pending={save.isPending} error={saveProblem} close={() => setOpen(undefined)} save={submitEdit}/>}
    {open?.kind === 'resolve' && <ResolveDialog question={open.snapshot.held[open.index].question} index={open.index} pending={save.isPending} error={saveProblem} close={() => setOpen(undefined)} save={submitEdit}/>}
    {open?.kind === 'approve' && <DecisionDialog kind="cas.approval" audit={audit} digest={open.snapshot.digest} close={() => setOpen(undefined)} refused={setNotice}/>}
  </section>;
}

function ClaimDialog({ claim, claims, assumptions, pending, error, close, save }: { claim?: Claim; claims: Claim[]; assumptions: Assumption[]; pending: boolean; error: unknown; close: () => void; save: (edit: Edit) => void }) {
  const id = claim?.id ?? nextClaimId(claims);
  // A claim cannot be its own parent or a parent of one of its descendants, so those are not offered.
  const excluded = descendantIds(claims, id);
  const [text, setText] = useState(claim?.text ?? '');
  const [kind, setKind] = useState<Claim['kind']>(claim?.kind ?? 'observation');
  const [parent, setParent] = useState(claim?.parent ?? '');
  const [sources, setSources] = useState<SourceRow[]>(claim?.sources.map(source => ({ text: sourceLabel(source), basis: source.basis })) ?? []);
  const [examples, setExamples] = useState<Example[]>(claim?.examples ?? []);
  const [cited, setCited] = useState<string[]>(claim?.assumptions ?? []);
  const [problem, setProblem] = useState<string>();
  const changeSource = (index: number, change: Partial<SourceRow>) => setSources(rows => rows.map((row, i) => (i === index ? { ...row, ...change } : row)));
  const changeExample = (index: number, change: Partial<Example>) => setExamples(rows => rows.map((row, i) => (i === index ? { ...row, ...change } : row)));
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const parsed = sources.map(row => ({ basis: row.basis, ...parseSources(row.text) }));
    const failed = parsed.find(row => row.error);
    if (failed) { setProblem(failed.error); return; }
    if (examples.some(example => !example.start.trim() || !example.action.trim() || !example.result.trim())) { setProblem('Each example needs a start, an action and a result.'); return; }
    // The engine refuses this too, but its refusal says only that the entries are wrong; this one says why.
    const accepted = examples.some(example => example.kind === 'accepted');
    const forbidden = examples.some(example => example.kind === 'forbidden');
    if (kind !== 'unknown' && !(accepted && forbidden)) { setProblem('A claim of kind observation or inference needs an accepted and a forbidden example.'); return; }
    const next: Claim = {
      id, parent: parent || null, text: text.trim(), kind,
      sources: parsed.flatMap(row => row.sources.map(source => ({ ...source, basis: row.basis }))),
      examples: examples.map(example => ({ kind: example.kind, start: example.start.trim(), action: example.action.trim(), result: example.result.trim() })),
      dependsOn: claim?.dependsOn ?? [], assumptions: cited,
    };
    save(claim ? updateClaimEdit(next) : addClaimEdit(next));
  };
  return <Dialog title={claim ? 'Edit Claim' : 'Add Claim'} close={close} locked={pending}>
    <form onSubmit={submit}>
      <p className="dialog-copy">Claim <code>{id}</code></p>
      <label>Claim Text<textarea data-autofocus required rows={3} value={text} onChange={event => setText(event.target.value)}/></label>
      <label>Kind<select value={kind} onChange={event => setKind(event.target.value as Claim['kind'])}>
        <option value="observation">Observation</option><option value="inference">Inference</option><option value="unknown">Unknown</option>
      </select></label>
      <label>Parent Claim<select value={parent} onChange={event => setParent(event.target.value)}>
        <option value="">None</option>{claims.filter(item => !excluded.has(item.id)).map(item => <option key={item.id} value={item.id}>{item.id}</option>)}
      </select></label>
      <fieldset>
        <legend>Sources</legend>
        {sources.map((row, index) => <div className="claim-row" key={index}>
          <label>Source Path<input value={row.text} placeholder="src/queue.py:1-2" onChange={event => changeSource(index, { text: event.target.value })}/></label>
          <label>Basis<select value={row.basis} onChange={event => changeSource(index, { basis: event.target.value as Basis })}>
            {Object.entries(basisLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select></label>
          <button type="button" className="button ghost" disabled={pending} aria-label={`Remove Source ${index + 1}`} onClick={() => setSources(rows => rows.filter((_, i) => i !== index))}>Remove Source</button>
        </div>)}
        <button type="button" className="button secondary" disabled={pending} onClick={() => setSources(rows => [...rows, { text: '', basis: 'observation' }])}>Add Source</button>
      </fieldset>
      <fieldset>
        <legend>Examples</legend>
        {examples.map((example, index) => <div className="claim-row" key={index}>
          <label>Example Kind<select value={example.kind} onChange={event => changeExample(index, { kind: event.target.value as Example['kind'] })}>
            {Object.entries(exampleLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select></label>
          <label>Start<textarea rows={2} value={example.start} onChange={event => changeExample(index, { start: event.target.value })}/></label>
          <label>Action<textarea rows={2} value={example.action} onChange={event => changeExample(index, { action: event.target.value })}/></label>
          <label>Result<textarea rows={2} value={example.result} onChange={event => changeExample(index, { result: event.target.value })}/></label>
          <button type="button" className="button ghost" disabled={pending} aria-label={`Remove Example ${index + 1}`} onClick={() => setExamples(rows => rows.filter((_, i) => i !== index))}>Remove Example</button>
        </div>)}
        <button type="button" className="button secondary" disabled={pending} onClick={() => setExamples(rows => [...rows, { kind: 'accepted', start: '', action: '', result: '' }])}>Add Example</button>
      </fieldset>
      <fieldset>
        <legend>Assumptions</legend>
        {assumptions.length === 0 && <p className="claim-meta">The specification has no assumptions.</p>}
        {assumptions.map(item => <label key={item.id}><input type="checkbox" checked={cited.includes(item.id)} disabled={pending} onChange={() => setCited(ids => toggle(ids, item.id))}/> {item.id} <small>{item.text}</small></label>)}
      </fieldset>
      <ErrorNotice error={problem ?? error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={pending}>Cancel</button>
        <button className="button primary" disabled={pending || !text.trim()}>Save Claim</button>
      </div>
    </form>
  </Dialog>;
}

function AssumptionDialog({ assumption, assumptions, pending, error, close, save }: { assumption?: Assumption; assumptions: Assumption[]; pending: boolean; error: unknown; close: () => void; save: (edit: Edit) => void }) {
  const id = assumption?.id ?? nextId('a', assumptions.map(item => item.id));
  const [text, setText] = useState(assumption?.text ?? '');
  const [justification, setJustification] = useState(assumption?.justification ?? '');
  const [scope, setScope] = useState(assumption?.scope ?? '');
  const [invalidatedWhen, setInvalidatedWhen] = useState(assumption?.invalidatedWhen ?? '');
  const [dependsOn, setDependsOn] = useState<string[]>(assumption?.dependsOn ?? []);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    save(setAssumptionEdit({ id, text: text.trim(), justification: justification.trim(), scope: scope.trim(), invalidatedWhen: invalidatedWhen.trim(), dependsOn }));
  };
  return <Dialog title={assumption ? 'Edit Assumption' : 'Add Assumption'} close={close} locked={pending}>
    <form onSubmit={submit}>
      <p className="dialog-copy">Assumption <code>{id}</code></p>
      <label>Assumption Text<textarea data-autofocus required rows={2} value={text} onChange={event => setText(event.target.value)}/></label>
      <label>Justification<textarea required rows={2} value={justification} onChange={event => setJustification(event.target.value)}/></label>
      <label>Scope<textarea required rows={2} value={scope} onChange={event => setScope(event.target.value)}/></label>
      <label>Invalidated When<textarea required rows={2} value={invalidatedWhen} onChange={event => setInvalidatedWhen(event.target.value)}/></label>
      <fieldset>
        <legend>Depends On</legend>
        {assumptions.filter(item => item.id !== id).map(item => <label key={item.id}><input type="checkbox" checked={dependsOn.includes(item.id)} disabled={pending} onChange={() => setDependsOn(ids => toggle(ids, item.id))}/> {item.id}</label>)}
      </fieldset>
      <ErrorNotice error={error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={pending}>Cancel</button>
        <button className="button primary" disabled={pending || !text.trim() || !justification.trim() || !scope.trim() || !invalidatedWhen.trim()}>Save Assumption</button>
      </div>
    </form>
  </Dialog>;
}

function CoverageDialog({ cas, path, pending, error, close, save }: { cas: CasView; path?: string; pending: boolean; error: unknown; close: () => void; save: (edit: Edit) => void }) {
  const [value, setValue] = useState(path ?? '');
  const existing = cas.coverage[value.trim()];
  const [status, setStatus] = useState<Coverage>(existing?.status ?? 'mapped');
  const [ids, setIds] = useState((existing?.claimIds ?? []).join(', '));
  const [problem, setProblem] = useState<string>();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const target = value.trim();
    if (!target) { setProblem('Enter the path this coverage applies to.'); return; }
    save(coverageEdit(target, status, ids.split(',').map(item => item.trim()).filter(Boolean)));
  };
  return <Dialog title="Set Coverage" close={close} locked={pending}>
    <form onSubmit={submit}>
      <label>Path<input data-autofocus required value={value} onChange={event => setValue(event.target.value)} placeholder="src/queue.py"/></label>
      <label>Status<select value={status} onChange={event => setStatus(event.target.value as Coverage)}>
        {coverageStatuses.map(item => <option key={item} value={item}>{coverageLabels[item]}</option>)}
      </select></label>
      <label>Claim IDs, Separated by Commas<input value={ids} onChange={event => setIds(event.target.value)} placeholder="c1, c2"/></label>
      <ErrorNotice error={problem ?? error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={pending}>Cancel</button>
        <button className="button primary" disabled={pending}>Save Coverage</button>
      </div>
    </form>
  </Dialog>;
}

function ResolveDialog({ question, index, pending, error, close, save }: { question: string; index: number; pending: boolean; error: unknown; close: () => void; save: (edit: Edit) => void }) {
  const [resolution, setResolution] = useState('');
  const submit = (event: FormEvent) => { event.preventDefault(); save(resolveHeldEdit(index, resolution.trim())); };
  return <Dialog title="Resolve Held Item" close={close} locked={pending}>
    <p className="dialog-copy">{question}</p>
    <form onSubmit={submit}>
      <label>Resolution<textarea data-autofocus required rows={3} value={resolution} onChange={event => setResolution(event.target.value)}/></label>
      <ErrorNotice error={error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={pending}>Cancel</button>
        <button className="button primary" disabled={pending || !resolution.trim()}>Save Resolution</button>
      </div>
    </form>
  </Dialog>;
}
