import { useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import type { AuditDetail, ChatTurn } from '@hypertrial/contracts';
import { editCas, getChat, getRecord, RequestError, sendChat } from './api';
import { useAuditActions } from './audit-actions';
import { editFailure, editSentence } from './audit-model';
import { Dialog, ErrorNotice } from './ui';

type Link = ChatTurn['links'][number];
type Proposal = NonNullable<ChatTurn['proposedEdits']>;

// Questions about the audit, answered from its own records. The model's text is shown as plain text; its links open
// the record they name. A proposed change is offered only where the specification is editable, and applied only when the person chooses to.
export default function AuditChat({ audit, projectId, editable }: { audit: AuditDetail; projectId: string; editable: boolean }) {
  const client = useQueryClient();
  const { refresh } = useAuditActions(audit.id, projectId);
  const history = useQuery({ queryKey: ['chat', audit.id], queryFn: () => getChat(audit.id) });
  const [message, setMessage] = useState('');
  const [dismissed, setDismissed] = useState<Set<number>>(new Set());
  const [notice, setNotice] = useState<string>();
  const [linked, setLinked] = useState<Link>();
  const unavailable = audit.meter.running !== null || audit.meter.spentDollars >= audit.budget.dollars;
  const ask = useMutation({
    mutationFn: () => sendChat(audit.id, message),
    onSuccess: () => { setMessage(''); setNotice(undefined); void client.invalidateQueries({ queryKey: ['chat', audit.id] }); },
    // A refusal is Hypertrial's own plain reason, such as a run in progress or a budget used up.
    onError: error => setNotice(error instanceof RequestError && error.status === 409 ? error.message : 'The question did not send. Try again.'),
  });
  const apply = useMutation({
    mutationFn: (proposal: Proposal) => editCas(audit.id, proposal),
    onSuccess: () => setNotice(undefined),
    // A proposal against a version that moved on is refused; the specification reloads and the proposal is dropped.
    onError: error => setNotice(editFailure(error instanceof RequestError ? error.status : undefined)),
    onSettled: () => void refresh(),
  });
  const dismiss = (index: number) => setDismissed(set => new Set(set).add(index));
  // A claim link scrolls to the claim in the specification; any other link opens the record itself.
  const open = async (link: Link) => {
    if (link.kind === 'claim') {
      const record = await getRecord<{ id?: unknown }>(audit.id, link.digest).catch(() => undefined);
      const claim = typeof record?.id === 'string' ? document.getElementById(`claim-${record.id}`) : null;
      if (claim) { claim.scrollIntoView({ block: 'center' }); return; }
    }
    setLinked(link);
  };
  const turns = history.data?.turns ?? [];
  return <section className="audit-section" aria-labelledby="chat-title">
    <h2 id="chat-title">Ask About This Audit</h2>
    {history.error && <ErrorNotice error={history.error}/>}
    {history.data && turns.length === 0 && <p className="claim-meta">No questions yet.</p>}
    <ol className="chat-thread">{turns.map((turn, index) => <li className={`chat-turn chat-${turn.role}`} key={index}>
      <p className="chat-text">{turn.text}</p>
      {turn.links.length > 0 && <div className="chat-links">{turn.links.map(link => <button type="button" className="button ghost" key={link.digest} onClick={() => open(link)}>{link.label}</button>)}</div>}
      {turn.proposedEdits && editable && !dismissed.has(index) && <div className="notice">
        <h3>Proposed Changes</h3>
        <ul>{turn.proposedEdits.edits.map((edit, position) => <li key={position}>{editSentence(edit)}</li>)}</ul>
        <div className="section-actions">
          <button type="button" className="button primary" disabled={apply.isPending} onClick={() => apply.mutate(turn.proposedEdits!, { onSettled: () => dismiss(index) })}>Apply Changes</button>
          <button type="button" className="button secondary" onClick={() => dismiss(index)}>Dismiss</button>
        </div>
      </div>}
    </li>)}</ol>
    {notice && <p className="notice" role="status">{notice}</p>}
    {unavailable && <p className="page-description">{audit.meter.running !== null ? 'Chat is not available while a run is live.' : 'Chat is not available because the budget is used up. Raise the budget to ask a question.'}</p>}
    <form className="chat-form" onSubmit={event => { event.preventDefault(); if (message.trim()) ask.mutate(); }}>
      <label>Question<textarea rows={2} maxLength={4000} value={message} disabled={unavailable} onChange={event => setMessage(event.target.value)}/></label>
      <div className="section-actions"><button className="button primary" disabled={unavailable || ask.isPending || !message.trim()}>Ask</button></div>
    </form>
    {linked && <RecordDialog auditId={audit.id} link={linked} close={() => setLinked(undefined)}/>}
  </section>;
}

// A record in plain fields: its scalar values, labelled by their names. Nested structure is left to the report view.
function RecordDialog({ auditId, link, close }: { auditId: string; link: Link; close: () => void }) {
  const record = useQuery({ queryKey: ['record', auditId, link.digest], queryFn: () => getRecord(auditId, link.digest) });
  const fields = Object.entries(record.data ?? {}).filter(([, value]) => ['string', 'number', 'boolean'].includes(typeof value));
  return <Dialog title="Linked Record" close={close}>
    <p className="dialog-copy">{link.label}</p>
    {record.error && <p className="error" role="alert">The record could not be read.</p>}
    <dl className="review-scope">{fields.map(([key, value]) => <div key={key}><dt>{key.replaceAll('_', ' ')}</dt><dd>{String(value)}</dd></div>)}</dl>
  </Dialog>;
}
