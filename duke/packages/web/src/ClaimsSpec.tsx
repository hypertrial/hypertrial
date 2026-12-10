import { useId, useState } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import type { ClaimsRenderResult, ClaimsResult, OperationReceipt, Project, SystemStatus } from '@hypertrial/contracts';
import { post, request } from './api';
import { Dialog, ErrorNotice, short } from './ui';
import './claims-spec.css';

const active = (receipt?: OperationReceipt) => receipt?.status === 'running' || receipt?.status === 'cancel_requested';

// ClaimsSpec: the committed Claims Spec at the project's base, checked against and published to a Notion page. Mentat runs both
// Notion steps as operations, so the receipt is polled until it settles. Duke keeps only the page; the token stays in Mentat.
export default function ClaimsSpec({ project, readOnly }: { project: Project; readOnly: boolean }) {
  const titleId = useId();
  const pageId = useId();
  const base = project.baseRevision;
  const scope = `/projects/${encodeURIComponent(project.id)}/claims`;
  const claims = useQuery({ queryKey: ['project-claims', project.id, base], queryFn: () => request<ClaimsRenderResult & { page: string | null }>(scope), retry: false });
  const system = useQuery({ queryKey: ['system'], queryFn: () => request<SystemStatus>('/system'), retry: false });
  const [draft, setDraft] = useState<string>();
  const [operation, setOperation] = useState<{ id: string; kind: 'check' | 'publish' }>();
  const [confirmPublish, setConfirmPublish] = useState(false);
  const receipt = useQuery({
    queryKey: ['operation', operation?.id],
    queryFn: () => request<OperationReceipt>('/operations/' + encodeURIComponent(operation!.id)),
    enabled: !!operation,
    retry: false,
    refetchInterval: ({ state }) => state.error || (state.data && !active(state.data)) ? false : 2000,
  });
  const start = useMutation({
    mutationFn: (input: { kind: 'check' | 'publish'; page: string }) => post<{ operationId: string }>(`${scope}/${input.kind}`, { page: input.page }),
    onSuccess: (started, input) => setOperation({ id: started.operationId, kind: input.kind }),
  });
  // The saved page is the default; Mentat saves the page a check or publish starts with, so a refetch matches what was typed.
  const page = (draft ?? claims.data?.page ?? '').trim();
  const tokenSet = !!system.data?.notionToken.set;
  const running = !!operation && !receipt.isError && (!receipt.data || active(receipt.data));
  const busy = running || start.isPending;
  const kind = start.isPending ? start.variables?.kind : operation?.kind;
  const result = receipt.data?.status === 'completed' ? receipt.data.result as ClaimsResult : undefined;
  const failed = receipt.data && !running && receipt.data.status !== 'completed' ? receipt.data : undefined;
  const inSync = claims.data?.inSync === true;
  const notionOff = readOnly || !tokenSet || busy;
  const check = () => start.mutate({ kind: 'check', page });

  return <section className="claims-spec" aria-labelledby={titleId}>
    <h3 id={titleId}>Claims Spec</h3>
    {claims.isError && <>
      <ErrorNotice error={claims.error}/>
      <p>Select Check Claims Again to read the committed spec.</p>
      <div className="section-actions"><button className="button secondary" onClick={() => void claims.refetch()}>Check Claims Again</button></div>
    </>}
    {!claims.data && !claims.isError && <p role="status">Reading the committed spec…</p>}
    {claims.data && (inSync
      ? <div>
        <h4>{`Claims Spec Matches the Project Rules · ${claims.data.claims} ${claims.data.claims === 1 ? 'Claim' : 'Claims'}`}</h4>
        <details><summary>Preview</summary><pre>{claims.data.markdown}</pre></details>
      </div>
      : <div>
        <h4>Claims Spec Out of Date</h4>
        <p>The committed <code>.mentat/claims.md</code> does not match the project rules at <code>{short(base)}</code>. Run <code>mentat claims render</code> in the repository and commit it.</p>
      </div>)}
    <div className="claims-spec-notion">
      {system.data && !tokenSet && <div>
        <p>Mentat needs the Notion token to check or publish this spec. Set it, then return here.</p>
        <Link className="button secondary" to="/settings">Set the Notion Token in Settings</Link>
      </div>}
      <label htmlFor={pageId}>Notion Page</label>
      <input id={pageId} type="text" autoComplete="off" spellCheck={false} placeholder="Page URL or ID" value={draft ?? claims.data?.page ?? ''} disabled={notionOff} onChange={event => setDraft(event.target.value)}/>
      {busy && <p role="status">{kind === 'publish' ? 'Publishing to Notion…' : 'Checking Notion…'}</p>}
      <ErrorNotice error={start.error}/>
      <ErrorNotice error={receipt.error}/>
      {failed && <>
        <ErrorNotice error={failed.error ?? 'Mentat did not finish the Notion check.'}/>
        <p>Fix the reported error, then select Check Claims Again.</p>
      </>}
      {result && (result.local === 'violation'
        ? <p role="status">{result.detail}</p>
        : result.notion === 'pass'
          ? <div><h4>Notion Page Matches</h4><p>No action needed. Publish again after the committed spec changes.</p></div>
          : <div><h4>Notion Page Is Missing or Stale</h4><p>Publish to Notion to write the committed spec to the managed section.</p></div>)}
      <div className="section-actions">
        <button className="button secondary" disabled={notionOff || !page} onClick={check}>{failed ? 'Check Claims Again' : 'Check Notion'}</button>
        <button className="button primary" disabled={notionOff || !page || !inSync} onClick={() => setConfirmPublish(true)}>Publish to Notion</button>
      </div>
    </div>
    {confirmPublish && <Dialog title="Publish to Notion?" close={() => setConfirmPublish(false)}>
      <p className="dialog-copy">Mentat replaces only the managed Claims Spec section on this page. Notes after the divider stay.</p>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus onClick={() => setConfirmPublish(false)}>Cancel</button>
        <button className="button primary" onClick={() => { setConfirmPublish(false); start.mutate({ kind: 'publish', page }); }}>Publish to Notion</button>
      </div>
    </Dialog>}
  </section>;
}
