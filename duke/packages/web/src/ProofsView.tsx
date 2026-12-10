import { useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { OperationReceipt, Project, ProofCheckResult, ProofGetResult, ProofListResult, ProofPrepareResult, SystemStatus } from '@hypertrial/contracts';
import { post, request } from './api';
import { Empty, ErrorNotice, short } from './ui';
import './audit-run.css';
import './proofs.css';

const verdicts = { accepted: 'Accepted', rejected: 'Rejected', incomplete: 'Incomplete' } as const;
const outcomes = { pass: 'Accepted', violation: 'Rejected', incomplete: 'Incomplete' } as const;
const retry = { prepare: 'Prepare Campaign', check: 'Check Submission' } as const;
const enc = encodeURIComponent;
const active = (receipt?: Pick<OperationReceipt, 'status'>) => receipt?.status === 'running' || receipt?.status === 'cancel_requested';
const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;

// Each target is a lean-comparator check that the project's contract declares.
export function proofTargets(project: Project) {
  return project.contract.claims.flatMap(claim => claim.plannedSignals?.filter(signal => signal.kind === 'lean-comparator').map(signal => signal.id) ?? []);
}

// ProofsView({project, readOnly}): lists campaigns, prepares one for a candidate and checks a submission folder against it.
// Query keys: ['system'], ['proofs', id], ['proof', campaignId], ['operation', operationId].
export default function ProofsView({ project, readOnly }: { project: Project; readOnly: boolean }) {
  const client = useQueryClient();
  const targets = proofTargets(project);
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false, enabled: targets.length > 0 });
  const lean = system.data?.lean;
  const campaigns = useQuery({ queryKey: ['proofs', project.id], queryFn: () => request<ProofListResult>(`/projects/${enc(project.id)}/proofs`), retry: false, enabled: targets.length > 0 });
  const [selected, setSelected] = useState<string>();
  const detail = useQuery({ queryKey: ['proof', selected], queryFn: () => request<ProofGetResult>('/proofs/' + enc(selected!)), enabled: !!selected, retry: false });
  const [revision, setRevision] = useState('');
  const [chosen, setChosen] = useState<string[]>(targets);
  const [submission, setSubmission] = useState('');
  const [operation, setOperation] = useState<{ operationId: string; kind: keyof typeof retry }>();
  const receipt = useQuery({
    queryKey: ['operation', operation?.operationId],
    queryFn: () => request<OperationReceipt>('/operations/' + enc(operation!.operationId)),
    enabled: !!operation,
    retry: false,
    refetchInterval: ({ state }) => state.error || (state.data && !active(state.data)) ? false : 2000,
  });
  const prepare = useMutation({
    mutationFn: () => post<{ operationId: string }>(`/projects/${enc(project.id)}/proofs`, { revision: revision.trim(), targets: chosen }),
    onSuccess: result => setOperation({ operationId: result.operationId, kind: 'prepare' }),
  });
  const check = useMutation({
    mutationFn: () => post<{ operationId: string }>(`/proofs/${enc(selected!)}/check`, { submission: submission.trim() }),
    onSuccess: result => setOperation({ operationId: result.operationId, kind: 'check' }),
  });
  const cancel = useMutation({
    mutationFn: () => post(`/operations/${enc(operation!.operationId)}/cancel`),
    onSuccess: () => void receipt.refetch(),
  });
  // A settled operation refreshes the campaign lists, and a prepared campaign becomes the selection.
  useEffect(() => {
    if (!operation || !receipt.data || active(receipt.data)) return;
    void client.invalidateQueries({ queryKey: ['proofs', project.id] });
    void client.invalidateQueries({ queryKey: ['proof'] });
    if (receipt.data.status === 'completed' && operation.kind === 'prepare') setSelected((receipt.data.result as ProofPrepareResult).campaign_id);
  }, [client, project.id, operation, receipt.data]);
  if (!targets.length) return <Empty title="No Proof Targets">Declare a lean-comparator check in the approved contract.</Empty>;

  const outcome = receipt.data;
  const running = !!operation && !receipt.isError && (!outcome || active(outcome));
  const approved = project.contract.status === 'approved';
  const mutating = readOnly || running || prepare.isPending || check.isPending || cancel.isPending;
  const canPrepare = !mutating && approved && !!lean?.imageId && !!revision.trim() && chosen.length > 0;
  const canCheck = !mutating && !!detail.data?.checker.current && !!submission.trim();
  const prepareNote = readOnly ? 'Duke is offline. Reconnect to prepare a campaign.'
    : !lean ? 'Checking the Lean image…'
    : !approved ? 'Approve the project rules before preparing proofs.'
    : !lean.imageId ? 'Build the Lean image in Settings before preparing proofs.'
    : running ? 'Wait for the running operation to finish, or cancel it.'
    : !revision.trim() ? 'Enter the candidate revision to prepare.'
    : chosen.length === 0 ? 'Choose at least one target.' : '';
  const usage = detail.data?.usage;

  return <div className="proofs">
    <ErrorNotice error={system.error || campaigns.error || prepare.error || check.error || cancel.error}/>
    {lean && !lean.imageId && <div className="notice"><strong>Lean Image Not Built</strong><p>Build the Lean image in <Link className="text-button" to="/settings">Settings</Link>.</p></div>}
    {!approved && <div className="notice"><strong>Project Rules Not Approved</strong><p>Approve the project rules before preparing proofs. <Link className="text-button" to={`/projects/${enc(project.id)}?view=rules`}>Review Project Rules</Link></p></div>}
    {running && <div className="notice" role="status">
      <strong>Running in the Docker runner…</strong>
      <p>{outcome?.queuePosition ? `Queue position ${outcome.queuePosition}. ` : ''}Cancel stops the operation.</p>
      <div className="section-actions"><button className="button secondary" disabled={readOnly || cancel.isPending || outcome?.status === 'cancel_requested'} onClick={() => cancel.mutate()}>Cancel</button></div>
    </div>}
    {operation && !running && outcome?.status === 'completed' && operation.kind === 'check' && <div className="notice">
      <strong>Check {outcomes[(outcome.result as ProofCheckResult).status]}</strong>
      <p>Review the targets below, then check another submission or prepare a new campaign.</p>
    </div>}
    {operation && !running && outcome?.status === 'canceled' && <p role="status">The operation was canceled. Select {retry[operation.kind]} to start again.</p>}
    {operation && !running && outcome && !['completed', 'canceled'].includes(outcome.status) && <div className="notice">
      <ErrorNotice error={outcome.error ?? 'The operation did not finish.'}/>
      <p>{outcome.next === 'build_lean_image' ? `Build the Lean image in Settings, then select ${retry[operation.kind]} again.` : `Fix the reported error, then select ${retry[operation.kind]} again.`}</p>
    </div>}

    <section className="proofs-section" aria-labelledby="proofs-campaigns-title">
      <h3 id="proofs-campaigns-title">Campaigns</h3>
      {campaigns.isError ? <button className="button secondary" onClick={() => void campaigns.refetch()}>Retry Loading Campaigns</button>
        : !campaigns.data ? <p role="status">Loading campaigns…</p>
        : campaigns.data.campaigns.length ? <table className="audit-table">
          <thead><tr><th scope="col">Campaign</th><th scope="col">Revision</th><th scope="col">Targets</th><th scope="col">Status</th><th scope="col">Action</th></tr></thead>
          <tbody>{campaigns.data.campaigns.map(item => <tr key={item.campaignId}>
            <th scope="row"><code>{short(item.campaignId)}</code></th>
            <td><code>{short(item.revision)}</code></td>
            <td>{item.targets.join(', ')}</td>
            <td>{item.status === 'open' ? 'Open' : 'Invalid'}{item.detail && <small>{item.detail}</small>}</td>
            <td>{item.status === 'open' ? <button className="button secondary" aria-pressed={selected === item.campaignId} disabled={readOnly} onClick={() => setSelected(item.campaignId)}>Open Campaign</button> : <small>Prepare a new campaign.</small>}</td>
          </tr>)}</tbody>
        </table>
        : <p>No campaigns yet. Prepare one below.</p>}
    </section>

    {selected && detail.isError && <section className="proofs-section">
      <ErrorNotice error={detail.error}/>
      <button className="button secondary" onClick={() => void detail.refetch()}>Retry Loading Campaign</button>
    </section>}
    {detail.data && usage && <section className="proofs-section" aria-labelledby="proofs-campaign-title">
      <h3 id="proofs-campaign-title">Campaign <code>{short(detail.data.campaignId)}</code></h3>
      {!detail.data.checker.current && <div className="notice"><strong>The Lean Image Changed</strong><p>Prepare a new campaign.</p></div>}
      <dl className="review-scope">
        <div><dt>Task Folder</dt><dd><input readOnly aria-label="Task Folder" value={detail.data.taskDirectory} onFocus={event => event.currentTarget.select()}/></dd></div>
        <div><dt>Candidate Revision</dt><dd><code>{detail.data.revision}</code></dd></div>
        <div><dt>Checking Time</dt><dd>{clock(usage.seconds)} of {clock(usage.limitSeconds)}</dd></div>
      </dl>
      <table className="audit-table">
        <thead><tr><th scope="col">Target</th><th scope="col">Theorem</th><th scope="col">Rounds</th><th scope="col">Latest</th><th scope="col">Detail</th></tr></thead>
        <tbody>{detail.data.targets.map(target => <tr key={target.id}>
          <th scope="row">{target.id}</th>
          <td><code>{target.theorem}</code></td>
          <td>{target.rounds} of {usage.maxRounds}</td>
          <td>{target.latest ? <span className="proof-verdict" data-verdict={target.latest.status}>{verdicts[target.latest.status]}</span> : 'Not Submitted'}</td>
          <td>{target.latest?.detail ?? 'Check a submission to record a result.'}</td>
        </tr>)}</tbody>
      </table>
      <form className="proofs-form" onSubmit={event => { event.preventDefault(); if (canCheck) check.mutate(); }}>
        <label>Submission Folder<input value={submission} placeholder="Absolute folder path" disabled={mutating || !detail.data.checker.current} onChange={event => setSubmission(event.target.value)}/></label>
        <p className="proofs-note">{readOnly ? 'Duke is offline. Reconnect to check a submission.' : !detail.data.checker.current ? 'Prepare a new campaign to check a submission.' : running ? 'Wait for the running operation to finish, or cancel it.' : 'Type the absolute path of the folder holding the submission.'}</p>
        <div className="section-actions"><button className="button primary" disabled={!canCheck}>Check Submission</button></div>
      </form>
    </section>}

    <section className="proofs-section" aria-labelledby="proofs-prepare-title">
      <h3 id="proofs-prepare-title">New Campaign</h3>
      <p>Freezes the approved targets and creates a task folder for proof authors.</p>
      <form className="proofs-form" onSubmit={event => { event.preventDefault(); if (canPrepare) prepare.mutate(); }}>
        <label>Candidate Revision<input value={revision} disabled={mutating} onChange={event => setRevision(event.target.value)}/></label>
        <fieldset className="proofs-targets">
          <legend>Targets</legend>
          {targets.map(id => <label className="check-label" key={id}>
            <input type="checkbox" checked={chosen.includes(id)} disabled={mutating} onChange={() => setChosen(current => current.includes(id) ? current.filter(item => item !== id) : [...current, id])}/> <code>{id}</code>
          </label>)}
        </fieldset>
        <p className="proofs-note">{prepareNote}</p>
        <div className="section-actions"><button className="button primary" disabled={!canPrepare}>Prepare Campaign</button></div>
      </form>
    </section>
  </div>;
}

// Open campaigns for a candidate. None is preselected; the verification checks the ones chosen here.
export function ProofCampaignPicker({ project, revision, selected, onChange, disabled }: { project: Project; revision: string; selected: string[]; onChange: (ids: string[]) => void; disabled: boolean }) {
  const targets = proofTargets(project);
  const campaigns = useQuery({ queryKey: ['proofs', project.id, revision], queryFn: () => request<ProofListResult>(`/projects/${enc(project.id)}/proofs?revision=${enc(revision)}`), retry: false, enabled: targets.length > 0 });
  if (!targets.length) return null;
  if (campaigns.isError) return <ErrorNotice error={campaigns.error}/>;
  const open = campaigns.data?.campaigns.filter(item => item.status === 'open') ?? [];
  if (!open.length) return null;
  const toggle = (id: string) => onChange(selected.includes(id) ? selected.filter(item => item !== id) : [...selected, id]);
  return <fieldset className="proof-campaigns">
    <legend>Proof Campaigns</legend>
    {open.map(item => <label className="check-label" key={item.campaignId}>
      <input type="checkbox" checked={selected.includes(item.campaignId)} disabled={disabled || (!selected.includes(item.campaignId) && selected.length >= 8)} onChange={() => toggle(item.campaignId)}/> <code>{short(item.campaignId)}</code> {item.targets.join(', ')}
    </label>)}
  </fieldset>;
}
