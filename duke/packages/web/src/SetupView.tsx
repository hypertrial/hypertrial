import { useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import type { NextAction, OperationReceipt, ProofTemplate, ProofToolStatus, RunnerStatus, SystemStatus } from '@hypertrial/contracts';
import { request } from './api';
import { KeychainSection } from './KeychainSection';
import { Dialog, ErrorNotice, Status } from './ui';

type Act = <T>(path: string, body?: unknown) => Promise<T | undefined>;
// Guidance is keyed on Hypertrial's next action, never on message text.
const nextAction: Partial<Record<NextAction, string>> = {
  install_colima: 'Install Colima, then select Check Again.',
  start_runner: 'Start the runner, then select Check Again.',
  recreate_runner: 'Recreate the runner, then select Check Again.',
};
const mounts: Record<RunnerStatus['mounts'], string> = { unshared: 'Unshared', mounted: 'Mounted', unknown: 'Unknown' };
const versionNames: Record<string, string> = { colima: 'Colima', docker: 'Docker', buildx: 'Buildx' };
const active = (receipt?: OperationReceipt) => receipt?.status === 'running' || receipt?.status === 'cancel_requested';

// Each unsuccessful outcome names what to do next; success needs no note here.
function OperationOutcome({ receipt }: { receipt?: OperationReceipt }) {
  if (receipt?.status === 'failed') return <><ErrorNotice error={receipt.error ?? 'The operation failed.'}/><p>Fix the reported error, then start the runner again.</p></>;
  if (receipt?.status === 'incomplete') return <><ErrorNotice error={receipt.error ?? 'Hypertrial did not report a complete result.'}/><p>Select Check Again, then start the runner again.</p></>;
  if (receipt?.status === 'interrupted') return <><p role="status">The operation was interrupted before it finished.</p><p>Select Check Again, then start the runner again.</p></>;
  if (receipt?.status === 'canceled') return <p role="status">The operation was canceled.</p>;
  return null;
}

// One proof tool's checker image: its version, whether it is built, and the build that makes it. Builds run on the runner.
function ProofTool({ template, label, tool, operation, runnerRunning, busy, act }: { template: ProofTemplate; label: string; tool: ProofToolStatus; operation?: string; runnerRunning: boolean; busy: boolean; act: Act }) {
  // A build this page started is followed by its ID; one Hypertrial already runs is followed from the status.
  const [started, setStarted] = useState<string>();
  const operationId = operation ?? started;
  const receipt = useQuery({ queryKey: ['operation', operationId], queryFn: () => request<OperationReceipt>('/operations/' + encodeURIComponent(operationId!)), enabled: !!operationId, retry: false });
  const building = !!operation || active(receipt.data);
  const build = async () => { const result = await act<{ operationId: string }>('/images', { template }); if (result) setStarted(result.operationId); };
  return <div className="proof-tool">
    <h3>{label}</h3>
    <dl className="review-scope">
      <div><dt>Version</dt><dd>{tool.version}</dd></div>
      <div><dt>Image</dt><dd>{tool.imageId ? 'Ready' : 'Not Built'}</dd></div>
    </dl>
    {building && <p role="status">The {label} image is building. This can take several minutes.</p>}
    {!building && receipt.data?.status === 'completed' && <p role="status">The {label} image is built.</p>}
    {receipt.data?.status === 'failed' && <ErrorNotice error={receipt.data.error ?? 'The image build failed.'}/>}
    {receipt.data?.status === 'incomplete' && <ErrorNotice error={receipt.data.error ?? 'Hypertrial did not report a complete result.'}/>}
    {!tool.imageId && !building && <div className="section-actions">
      <button className="button primary" disabled={busy || !runnerRunning} onClick={() => void build()}>Build {label} Image</button>
      {!runnerRunning && <p className="page-description">Start the runner before building the {label} image.</p>}
    </div>}
  </div>;
}

// Settings: the Docker runner, the proof tools' images and the Claude API key. Duke reads them from Hypertrial; Hypertrial owns every runner change.
export default function SetupView({ act, busy, error }: { act: Act; busy: boolean; error: unknown }) {
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const status = system.data;
  // Operation IDs are not stored: a started operation is attached by its ID, and one Hypertrial names as in progress is followed.
  const [startedOperation, setStartedOperation] = useState<string>();
  const operationId = status?.operations?.runner ?? startedOperation;
  const receipt = useQuery({ queryKey: ['operation', operationId], queryFn: () => request<OperationReceipt>('/operations/' + encodeURIComponent(operationId!)), enabled: !!operationId, retry: false });
  const [confirmRecreate, setConfirmRecreate] = useState(false);
  const runner = status?.runner;
  // Hypertrial omits a resource it cannot read, so only the reported ones are shown.
  const resources = [['CPUs', runner?.resources?.cpu], ['Memory', runner?.resources?.memory], ['Disk', runner?.resources?.disk]].filter(([, value]) => value !== undefined);
  const runnerBusy = !!status?.operations?.runner || active(receipt.data);
  const startRunner = async (recreate: boolean) => {
    const result = await act<{ operationId: string }>('/runner/start', { recreate });
    if (result) { setStartedOperation(result.operationId); setConfirmRecreate(false); }
  };
  return <>
    <p className="page-description">Hypertrial runs checks in a Docker runner on this Mac.</p>
    <div className="section-actions"><button className="button secondary" disabled={busy || system.isFetching} onClick={() => void system.refetch()}>Check Again</button></div>
    {!confirmRecreate && <ErrorNotice error={error}/>}
    {system.isError && <ErrorNotice error={system.error}/>}
    {!status && !system.isError && <p className="page-description" role="status">Checking the runner…</p>}
    {runner && <section className="settings-section" aria-labelledby="setup-runner">
      <div><h2 id="setup-runner">Runner</h2><p>The Docker VM that runs checks.</p></div>
      <div>
        <Status value={runner.state}/>
        <p>{runner.detail}</p>
        <dl className="review-scope">
          <div><dt>Mounts</dt><dd>{mounts[runner.mounts]}</dd></div>
          {resources.length > 0 && <div><dt>Resources</dt><dd>{resources.map(([name, value]) => `${name} ${value}`).join(' · ')}</dd></div>}
          {Object.entries(runner.versions).map(([name, version]) => <div key={name}><dt>{versionNames[name] ?? name}</dt><dd>{version ?? 'Unknown'}</dd></div>)}
        </dl>
        {nextAction[runner.next] && <p>{nextAction[runner.next]}</p>}
        {runnerBusy && <p role="status">Runner operation running…</p>}
        <OperationOutcome receipt={receipt.data}/>
        <div className="section-actions">
          {runner.next === 'recreate_runner'
            ? <button className="button primary" disabled={busy || runnerBusy} onClick={() => setConfirmRecreate(true)}>Recreate Runner</button>
            : runner.state !== 'running' && <button className="button primary" disabled={busy || runnerBusy} onClick={() => void startRunner(false)}>Start Runner</button>}
          {runner.state === 'running' && <button className="button secondary" disabled={busy || runnerBusy} onClick={() => void act('/runner/stop')}>Stop Runner</button>}
        </div>
      </div>
    </section>}
    {status && <section className="settings-section" aria-labelledby="setup-proof-tools">
      <div><h2 id="setup-proof-tools">Proof Tools</h2><p>The checker images that run Z3 and Lean.</p></div>
      <div>
        <ProofTool template="z3" label="Z3" tool={status.z3} operation={status.operations?.z3Image} runnerRunning={runner?.state === 'running'} busy={busy} act={act}/>
        <ProofTool template="lean" label="Lean" tool={status.lean} operation={status.operations?.leanImage} runnerRunning={runner?.state === 'running'} busy={busy} act={act}/>
      </div>
    </section>}
    {status && <KeychainSection status={status.apiKey} signedIn={status.claude.ready}/>}
    {status && <details className="diagnostics">
      <summary>Diagnostics</summary>
      <dl className="review-scope">
        <div><dt>Hypertrial</dt><dd>{status.core.version}</dd></div>
        <div><dt>Package Digest</dt><dd><code>{status.core.packageDigest}</code></dd></div>
        <div><dt>Claude Access</dt><dd>{status.claude.detail}</dd></div>
      </dl>
    </details>}
    {confirmRecreate && <Dialog title="Recreate Runner?" locked={busy} close={() => setConfirmRecreate(false)}>
      <p className="dialog-copy">Deletes the runner VM and all its images.</p>
      <ErrorNotice error={error}/>
      <div className="dialog-actions"><button className="button secondary" data-autofocus disabled={busy} onClick={() => setConfirmRecreate(false)}>Cancel</button><button className="button destructive" disabled={busy} onClick={() => void startRunner(true)}>Recreate Runner</button></div>
    </Dialog>}
  </>;
}
