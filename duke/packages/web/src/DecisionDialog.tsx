import { useEffect, useRef, useState } from 'react';
import { useMutation } from '@tanstack/react-query';
import type { AuditDetail, DecisionPrepared } from '@hypertrial/contracts';
import { commitDecision, prepareDecision, RequestError, runAudit } from './api';
import { useAuditActions } from './audit-actions';
import { Dialog } from './ui';

// Two steps: prepare the version the person reviewed, then commit that exact version with a fresh request ID. The digest is
// captured when the dialog opens. Any refusal closes the dialog, refreshes the audit and reports that it changed.
export default function DecisionDialog({ kind, audit, digest, close, refused }: {
  kind: 'cas.approval' | 'review.complete';
  audit: AuditDetail;
  digest: string;
  close: () => void;
  refused: (message: string) => void;
}) {
  const [reviewed] = useState(digest);
  const [prepared, setPrepared] = useState<DecisionPrepared>();
  const submitting = useRef(false);
  const { refresh } = useAuditActions(audit.id);
  const subject = kind === 'cas.approval' ? 'specification' : 'report';
  const refuse = (message: string) => { close(); void refresh(); refused(message); };
  const changed = `The ${subject} changed and must be reviewed again.`;
  const unfinished = `The ${kind === 'cas.approval' ? 'approval' : 'review'} did not finish. Check the ${subject} again before you continue.`;
  const prepare = useMutation({
    mutationFn: () => prepareDecision(audit.id, { kind, digest: reviewed }),
    onSuccess: value => value.summary.digest === reviewed ? setPrepared(value) : refuse(changed),
    onError: error => refuse(refusalCopy(error, changed, unfinished)),
  });
  const commit = useMutation({
    mutationFn: async (token: string) => {
      await commitDecision({ token, requestId: crypto.randomUUID() });
      // An approved specification starts its next run here; a run that does not start waits on the page, which offers Resume Audit.
      if (kind === 'cas.approval') await runAudit(audit.id).catch(() => undefined);
    },
    onSuccess: () => { void refresh(); close(); },
    onError: error => refuse(refusalCopy(error, changed, unfinished)),
  });
  useEffect(() => { prepare.mutate(); }, []);
  const approve = () => {
    if (!prepared || submitting.current) return;
    submitting.current = true;
    commit.mutate(prepared.token);
  };
  const summary = prepared?.summary;
  const cas = summary && 'version' in summary ? summary : undefined;
  const review = summary && 'supportedBugs' in summary ? summary : undefined;
  return <Dialog title={kind === 'cas.approval' ? 'Approve Specification' : 'Complete Review'} close={close} locked={commit.isPending || prepare.isPending}>
    {!summary && <p className="dialog-copy" role="status">Preparing…</p>}
    {summary && <>
      <p className="dialog-copy">{kind === 'cas.approval' ? 'You are approving exactly this version. Approval starts the next run and can spend the remaining audit budget.' : 'You are completing review of exactly this report. This publishes a frozen report.'}</p>
      <dl className="review-scope">
        {cas && <>
          <div><dt>Version</dt><dd>{cas.version}</dd></div>
          <div><dt>Version Fingerprint</dt><dd className="fingerprint"><code>{cas.digest}</code></dd></div>
          <div><dt>Claims</dt><dd>{cas.claims}</dd></div>
          <div><dt>Unresolved Held Items</dt><dd>{cas.heldItems}</dd></div>
          <div><dt>Unresolved Material Items</dt><dd>{cas.materialHeldItems}</dd></div>
          <div><dt>Coverage</dt><dd>{cas.coverage.mapped} mapped · {cas.coverage.unresolved} unresolved · {cas.coverage.outOfScope} out of scope</dd></div>
          {cas.leftOut.length > 0 && <div><dt>Files Not Read</dt><dd>{cas.leftOut.join(', ')}</dd></div>}
        </>}
        {review && <>
          <div><dt>Report Fingerprint</dt><dd className="fingerprint"><code>{review.digest}</code></dd></div>
          <div><dt>Supported Bugs</dt><dd>{review.supportedBugs}</dd></div>
          <div><dt>Established Results</dt><dd>{review.establishedResults}</dd></div>
          <div><dt>Model Results with Gaps</dt><dd>{review.modelResultsWithGaps}</dd></div>
          <div><dt>Gaps</dt><dd>{review.gaps}</dd></div>
          <div><dt>Out of Date</dt><dd>{review.stale}</dd></div>
        </>}
        <div><dt>Revision</dt><dd><code>{summary.revision.slice(0, 7)}</code></dd></div>
        <div><dt>Scope</dt><dd>{summary.scope.paths.length ? summary.scope.paths.join(', ') : 'Whole repository'}</dd></div>
      </dl>
    </>}
    <div className="dialog-actions">
      <button className="button secondary" onClick={close} disabled={prepare.isPending || commit.isPending}>Cancel</button>
      {summary && <button className="button primary" disabled={commit.isPending} onClick={approve}>{kind === 'cas.approval' ? 'Approve Specification' : 'Mark Review Complete'}</button>}
    </div>
  </Dialog>;
}

// A refusal from Hypertrial is a 4xx; anything else may have reached it, so the person is told to check before going on.
function refusalCopy(error: unknown, changed: string, unfinished: string) {
  return error instanceof RequestError && error.status >= 400 && error.status < 500 ? changed : unfinished;
}
