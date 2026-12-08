import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { CodexLogin, ImageBuildResult, NextAction, OperationReceipt, Project, RunnerStatus, Snapshot, SystemStatus } from '@hypertrial/contracts';
import { request } from './api';
import { KeychainSection } from './KeychainSection';
import { Dialog, ErrorNotice, Status } from './ui';

type Act = <T>(path: string, body?: unknown) => Promise<T | undefined>;
// Guidance is keyed on Mentat's next action, never on message text.
const nextAction: Record<NextAction, string> = {
  install_colima: 'Install Colima, then select Check Again.',
  start_runner: 'Start the runner before verifying candidates.',
  recreate_runner: 'Recreate the runner, then select Check Again.',
  build_image: 'Build each project image below to check its committed .mentat/Dockerfile.',
  install_codex: 'Install the pinned Codex on PATH, then select Check Again.',
  sign_in_codex: 'Run codex login in a terminal, then select Check Again.',
  none: 'Resolve the detail above, then select Check Again.',
};
const guidance = (next: NextAction, ready: boolean) => ready && next === 'none' ? 'No action needed.' : nextAction[next];
const signIn: Record<CodexLogin, string> = { chatgpt: 'Signed in with ChatGPT', 'api key': 'Signed in with an API key', none: 'Not signed in' };
const mounts: Record<RunnerStatus['mounts'], string> = { unshared: 'Unshared', mounted: 'Mounted', unknown: 'Unknown' };
const versionNames: Record<string, string> = { colima: 'Colima', docker: 'Docker', buildx: 'Buildx' };
const active = (receipt?: OperationReceipt) => receipt?.status === 'running' || receipt?.status === 'cancel_requested';

function useOperation(operationId?: string) {
  return useQuery({ queryKey: ['operation', operationId], queryFn: () => request<OperationReceipt>('/operations/' + encodeURIComponent(operationId!)), enabled: !!operationId, retry: false });
}

// Each unsuccessful outcome names what to do next; success needs no note here.
function OperationOutcome({ receipt, retry }: { receipt?: OperationReceipt; retry: string }) {
  if (receipt?.status === 'failed') return <><ErrorNotice error={receipt.error ?? 'The operation failed.'}/><p>Fix the reported error, then {retry}.</p></>;
  if (receipt?.status === 'incomplete') return <><ErrorNotice error={receipt.error ?? 'Mentat did not report a complete result.'}/><p>Select Check Again, then {retry}.</p></>;
  if (receipt?.status === 'interrupted') return <><p role="status">The operation was interrupted before it finished.</p><p>Select Check Again, then {retry}.</p></>;
  if (receipt?.status === 'canceled') return <p role="status">The operation was canceled. Then {retry}.</p>;
  return null;
}

export default function SetupView({ data, act, busy, error }: { data: Snapshot; act: Act; busy: boolean; error: unknown }) {
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const status = system.data;
  // Operation IDs are not stored; Mentat's system status names the operations in progress, and a conflict attaches to the named one.
  const [runnerOperation, setRunnerOperation] = useState<string>();
  const runnerReceipt = useOperation(status?.operations?.runner ?? runnerOperation);
  const [confirmRecreate, setConfirmRecreate] = useState(false);
  const runnerBusy = !!status?.operations?.runner || active(runnerReceipt.data);
  const runner = status?.runner;
  const codex = status?.codex;
  const startRunner = async (recreate: boolean) => {
    const result = await act<{ operationId: string }>('/runner/start', { recreate });
    if (result) { setRunnerOperation(result.operationId); setConfirmRecreate(false); }
  };
  const recreateButton = (kind: 'primary' | 'secondary') => <button className={`button ${kind}`} disabled={busy || runnerBusy} onClick={() => setConfirmRecreate(true)}>Recreate Runner</button>;
  // Mentat's next action picks the primary button; Stop and Recreate remain available as secondary actions.
  const primaryAction = runner?.next === 'start_runner'
    ? <button className="button primary" disabled={busy || runnerBusy} onClick={() => void startRunner(false)}>Start Runner</button>
    : runner?.next === 'recreate_runner' ? recreateButton('primary') : null;
  const runnerActions = runner && <>
    {primaryAction}
    {runner.state === 'running' && <button className="button secondary" disabled={busy || runnerBusy} onClick={() => void act('/runner/stop')}>Stop Runner</button>}
    {runner.state !== 'missing' && runner.next !== 'recreate_runner' && recreateButton('secondary')}
  </>;
  return <div className="page settings-page">
    <div className="eyebrow"><span className="eyebrow-line"/> Workspace</div>
    <h1>Setup</h1>
    <p className="page-description">Check Codex, the Docker runner and each project image.</p>
    <div className="section-actions"><button className="button secondary" disabled={busy || system.isFetching} onClick={() => void system.refetch()}>Check Again</button></div>
    {!confirmRecreate && <ErrorNotice error={error}/>}
    {system.isError && <ErrorNotice error={system.error}/>}
    {!status && !system.isError && <p className="page-description">Checking Codex and the runner…</p>}
    {codex && <section className="settings-section" aria-labelledby="setup-codex">
      <div><h2 id="setup-codex">Codex</h2><p>The Codex runtime Mentat uses for checks and tasks.</p></div>
      <div>
        <Status value={codex.ready ? 'ready' : 'missing'}/>
        <p>{codex.detail}</p>
        <dl className="review-scope">
          <div><dt>Pinned Version</dt><dd>{codex.required}</dd></div>
          <div><dt>Found</dt><dd>{codex.found ?? 'Not found'}</dd></div>
          <div><dt>Sign-In</dt><dd>{signIn[codex.login]}</dd></div>
        </dl>
        <p>{guidance(codex.next, codex.ready)}</p>
      </div>
    </section>}
    {status && <KeychainSection status={status.apiKey} title="OpenAI API Key" label="API Key" field="key" route="/settings/api-key" copy="Mentat keeps the key in your macOS Keychain. Duke never stores or shows it." removeCopy="Mentat deletes the key from your macOS Keychain. API audits cannot start until you save a key again."/>}
    {status && <KeychainSection status={status.notionToken} title="Notion Token" label="Notion Token" field="token" route="/settings/notion-token" copy="Mentat keeps the token in your macOS Keychain. Duke never stores or shows it. Share the Claims page with your Notion connection." removeCopy="Mentat deletes the token from your macOS Keychain. Claims checks and Notion publishing cannot run until you save a token again."/>}
    {runner && <section className="settings-section" aria-labelledby="setup-runner">
      <div><h2 id="setup-runner">Runner</h2><p>The Docker VM that runs verification.</p></div>
      <div>
        <Status value={runner.state}/>
        <p>{runner.detail}</p>
        <dl className="review-scope">
          <div><dt>Mounts</dt><dd>{mounts[runner.mounts]}</dd></div>
          {runner.resources && <div><dt>Resources</dt><dd>{`CPUs ${runner.resources.cpu} · Memory ${runner.resources.memory} · Disk ${runner.resources.disk}`}</dd></div>}
          {Object.entries(runner.versions).map(([name, version]) => <div key={name}><dt>{versionNames[name] ?? name}</dt><dd>{version ?? 'Unknown'}</dd></div>)}
        </dl>
        <p>{guidance(runner.next, runner.state === 'running')}</p>
        {runnerBusy && <p role="status">Runner operation running…</p>}
        <OperationOutcome receipt={runnerReceipt.data} retry="select a runner action again"/>
        <div className="section-actions">{runnerActions}</div>
      </div>
    </section>}
    <section className="settings-section" aria-labelledby="setup-images">
      <div><h2 id="setup-images">Images</h2><p>Build each project image from its committed .mentat/Dockerfile at its base revision.</p></div>
      <div>
        {data.projects.length ? data.projects.map(project => <ProjectImage key={project.id} project={project} act={act} busy={busy} runnerState={runner?.state} runnerBusy={runnerBusy} image={status?.operations?.image}/>) : <p>Add a repository, then build its image here.</p>}
      </div>
    </section>
    {confirmRecreate && <Dialog title="Recreate Runner?" close={() => setConfirmRecreate(false)}>
      <p className="dialog-copy">Deletes the runner VM and all its images.</p>
      <ErrorNotice error={error}/>
      <div className="dialog-actions"><button className="button secondary" data-autofocus onClick={() => setConfirmRecreate(false)}>Cancel</button><button className="button primary" disabled={busy} onClick={() => void startRunner(true)}>Recreate Runner</button></div>
    </Dialog>}
  </div>;
}

function ProjectImage({ project, act, busy, runnerState, runnerBusy, image }: { project: Project; act: Act; busy: boolean; runnerState?: RunnerStatus['state']; runnerBusy: boolean; image?: { operationId: string; repo: string } }) {
  // A build this session started is kept for its outcome; an operation Mentat reports for this repository is attached to.
  const [started, setStarted] = useState<string>();
  const receipt = useOperation(image?.repo === project.path ? image.operationId : started);
  const building = active(receipt.data);
  const built = receipt.data?.status === 'completed' ? receipt.data.result as ImageBuildResult | undefined : undefined;
  const build = async () => {
    const result = await act<{ operationId: string }>(`/projects/${encodeURIComponent(project.id)}/image`);
    if (result) setStarted(result.operationId);
  };
  const imageRunning = !!image;
  const blocked = runnerState !== 'running' || runnerBusy || imageRunning;
  return <div>
    <h3>{project.name}</h3>
    {building && <p role="status">Building image…</p>}
    {built && <>
      <dl className="review-scope"><div><dt>Image ID</dt><dd>{built.imageId}</dd></div></dl>
      <pre>{built.logTail}</pre>
    </>}
    <OperationOutcome receipt={receipt.data} retry="select Build Image again"/>
    <p>{runnerState === undefined ? 'The runner state is unknown. Select Check Again above.'
      : runnerState !== 'running' ? 'Start the runner before building this image.'
      : runnerBusy || imageRunning ? 'Wait for the running operation to finish.'
      : built ? 'Build Image again after the base or Dockerfile changes.' : 'Build Image builds the committed .mentat/Dockerfile and checks that the image runs as required.'}</p>
    <button className="button secondary" disabled={busy || blocked || building} onClick={() => void build()}>Build Image</button>
  </div>;
}
