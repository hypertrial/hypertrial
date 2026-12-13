import { useState, type FormEvent } from 'react';
import { useMutation } from '@tanstack/react-query';
import type { AuditDetail, CasView } from '@hypertrial/contracts';
import { editCas, RequestError } from './api';
import { useAuditActions } from './audit-actions';
import { canApprove, claimRows, coverageEdit, coverageGroups, coverageLabels, addClaimEdit, descendantIds, editFailure, nextClaimId, parseSources, removeClaimEdit, resolveHeldEdit, statusSentence, updateClaimEdit, type Claim, type Coverage, type Edit } from './audit-model';
import DecisionDialog from './DecisionDialog';
import { Dialog, ErrorNotice } from './ui';
import { useWorkspace } from './workspace';
import ClaimWorkspace from './ClaimWorkspace';

type Open =
  | { kind: 'claim'; claim?: Claim }
  | { kind: 'remove'; claim: Claim }
  | { kind: 'coverage'; path?: string }
  | { kind: 'resolve'; index: number }
  | { kind: 'approve' };

const coverageStatuses: Coverage[] = ['mapped', 'unresolved', 'out_of_scope'];
const lines = (text: string) => text.split('\n').map(line => line.trim()).filter(Boolean);
const sourceText = (claim: Claim) => claim.sources.map(source => source.lines ? `${source.path}:${source.lines[0]}-${source.lines[1]}` : source.path).join('\n');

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
      <h3>Claims</h3>
      {editable && <button className="button secondary" disabled={save.isPending} onClick={() => show({ kind: 'claim' })}>Add Claim</button>}
    </div>
    {rows.length === 0 && <p className="page-description">The specification has no claims.</p>}
    <ol className="claim-tree">
      {rows.map(({ claim, depth }) => <li className="claim" id={`claim-${claim.id}`} key={claim.id} style={{ paddingInlineStart: depth * 22 }}>
        <div className="claim-head"><code>{claim.id}</code><span className={`kind kind-${claim.kind}`}>{claim.kind}</span></div>
        <p>{claim.text}</p>
        {claim.sources.length > 0 && <p className="claim-meta">Sources: {claim.sources.map(source => source.lines ? `${source.path}:${source.lines[0]}-${source.lines[1]}` : source.path).join(', ')}</p>}
        {claim.acceptance.length > 0 && <p className="claim-meta">Acceptance: {claim.acceptance.join('; ')}</p>}
        {claim.assumptions.length > 0 && <p className="claim-meta">Assumptions: {claim.assumptions.join('; ')}</p>}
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
    {open?.kind === 'claim' && <ClaimDialog claim={open.claim} claims={open.snapshot.claims} pending={save.isPending} error={saveProblem} close={() => setOpen(undefined)} save={submitEdit}/>}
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

function ClaimDialog({ claim, claims, pending, error, close, save }: { claim?: Claim; claims: Claim[]; pending: boolean; error: unknown; close: () => void; save: (edit: Edit) => void }) {
  const id = claim?.id ?? nextClaimId(claims);
  // A claim cannot be its own parent or a parent of one of its descendants, so those are not offered.
  const excluded = descendantIds(claims, id);
  const [text, setText] = useState(claim?.text ?? '');
  const [kind, setKind] = useState<Claim['kind']>(claim?.kind ?? 'observation');
  const [parent, setParent] = useState(claim?.parent ?? '');
  const [sources, setSources] = useState(claim ? sourceText(claim) : '');
  const [acceptance, setAcceptance] = useState(claim?.acceptance.join('\n') ?? '');
  const [assumptions, setAssumptions] = useState(claim?.assumptions.join('\n') ?? '');
  const [problem, setProblem] = useState<string>();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const parsed = parseSources(sources);
    if (parsed.error) { setProblem(parsed.error); return; }
    const next: Claim = { id, parent: parent || null, text: text.trim(), kind, sources: parsed.sources, acceptance: lines(acceptance), dependsOn: claim?.dependsOn ?? [], assumptions: lines(assumptions) };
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
      <label>Sources, One Per Line<textarea rows={3} placeholder="src/queue.py:1-2" value={sources} onChange={event => setSources(event.target.value)}/></label>
      <label>Acceptance, One Per Line<textarea rows={2} value={acceptance} onChange={event => setAcceptance(event.target.value)}/></label>
      <label>Assumptions, One Per Line<textarea rows={2} value={assumptions} onChange={event => setAssumptions(event.target.value)}/></label>
      <ErrorNotice error={problem ?? error}/>
      <div className="dialog-actions">
        <button type="button" className="button secondary" onClick={close} disabled={pending}>Cancel</button>
        <button className="button primary" disabled={pending || !text.trim()}>Save Claim</button>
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
