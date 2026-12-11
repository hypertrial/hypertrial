import { useEffect, useState } from 'react';
import { useMutation } from '@tanstack/react-query';
import type { CasView, DecisionPrepared } from '@hypertrial/contracts';
import { commitDecision, prepareDecision, runAudit, RequestError } from './api';
import { approvalFailure } from './audit-model';
import { useAuditActions } from './audit-actions';
import { Dialog, ErrorNotice } from './ui';

// Approving the specification in two steps. Step one prepares the exact version and shows it; step two commits that
// version with a fresh request ID, then starts the next run. A refused commit prepares again, so the next approval names the current version.
export default function DecisionDialog({ auditId, projectId, cas, close }: { auditId: string; projectId: string; cas: CasView; close: () => void }) {
  const [prepared, setPrepared] = useState<DecisionPrepared>();
  const [message, setMessage] = useState<string>();
  const { refresh } = useAuditActions(auditId, projectId);
  const prepare = useMutation({
    mutationFn: () => prepareDecision(auditId, { kind: 'cas.approval', digest: cas.digest }),
    onSuccess: value => setPrepared(value),
    onError: error => { setPrepared(undefined); setMessage(approvalFailure(error instanceof RequestError ? error.status : undefined)); },
  });
  const commit = useMutation({
    mutationFn: async (token: string) => {
      setMessage(undefined);
      await commitDecision({ token, requestId: crypto.randomUUID() });
      // An approved audit whose next run does not start waits on its page, which offers Resume Audit.
      await runAudit(auditId).catch(() => undefined);
    },
    onSuccess: () => { void refresh(); close(); },
    onError: error => { setMessage(approvalFailure(error instanceof RequestError ? error.status : undefined)); setPrepared(undefined); prepare.mutate(); },
  });
  useEffect(() => { prepare.mutate(); }, []);
  const summary = prepared?.summary;
  return <Dialog title="Approve Specification" close={close} locked={commit.isPending}>
    {!summary && !prepare.isError && <p className="dialog-copy" role="status">Preparing the approval…</p>}
    {summary && <>
      <p className="dialog-copy">You are approving exactly this version.</p>
      <dl className="review-scope">
        <div><dt>Version</dt><dd>{summary.version}</dd></div>
        <div><dt>Version Fingerprint</dt><dd className="fingerprint"><code>{summary.digest}</code></dd></div>
        <div><dt>Claims</dt><dd>{summary.claims}</dd></div>
        <div><dt>Held Items</dt><dd>{summary.heldItems}</dd></div>
        <div><dt>Coverage</dt><dd>{summary.coverage.mapped} mapped · {summary.coverage.unresolved} unresolved · {summary.coverage.outOfScope} out of scope</dd></div>
      </dl>
    </>}
    <ErrorNotice error={message}/>
    {prepare.isError && !summary && <div className="section-actions"><button className="button secondary" onClick={() => prepare.mutate()}>Try Again</button></div>}
    <div className="dialog-actions">
      <button className="button secondary" onClick={close} disabled={commit.isPending}>Cancel</button>
      {summary && <button className="button primary" data-autofocus disabled={commit.isPending} onClick={() => commit.mutate(prepared!.token)}>Approve Specification</button>}
    </div>
  </Dialog>;
}
