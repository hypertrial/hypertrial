import { useState } from 'react';
import { useMutation, useMutationState, useQuery, useQueryClient } from '@tanstack/react-query';
import { useSearchParams } from 'react-router-dom';
import type { AuditDetail, CasView, ChatTurn } from '@hypertrial/contracts';
import { editCas, getChat, getRecord, RequestError, sendChat } from './api';
import { useAuditActions } from './audit-actions';
import { editFailure, editSentence, money } from './audit-model';
import { Dialog, ErrorNotice } from './ui';
import { useWorkspace } from './workspace';

type Link = ChatTurn['links'][number];
type Proposal = NonNullable<ChatTurn['proposedEdits']>;

// Questions about the audit, answered from its own records. The model's text is shown as plain text; its links open
// the record they name. A proposed change is offered only where the specification is editable, and applied only when the person chooses to.
export default function AuditChat({ audit, editable, context, clearContext, onClaimOpen }: { audit: AuditDetail; editable: boolean; context?: string; clearContext?: () => void; onClaimOpen?: () => void }) {
  const { review } = useWorkspace();
  const client = useQueryClient();
  const { refresh } = useAuditActions(audit.id);
  const history = useQuery({ queryKey: ['chat', audit.id], queryFn: () => getChat(audit.id) });
  const draftKey = ['chat-draft', audit.id];
  const draft = useQuery({ queryKey: draftKey, queryFn: () => '', enabled: false, initialData: '', gcTime: Infinity });
  const message = draft.data;
  const setMessage = (value: string) => client.setQueryData(draftKey, value);
  const [, setParams] = useSearchParams();
  const mutationKey = ['chat-send', audit.id];
  const sends = useMutationState({ filters: { mutationKey, exact: true }, select: mutation => ({ status: mutation.state.status, error: mutation.state.error }) });
  const latestSend = sends.at(-1);
  const sending = sends.some(send => send.status === 'pending');
  const question = context ? `Context: ${context}\n\nQuestion: ${message}` : message;
  const [dismissed, setDismissed] = useState<Set<number>>(new Set());
  const [notice, setNotice] = useState<string>();
  const [linked, setLinked] = useState<Link>();
  const unavailable = audit.meter.running !== null || audit.meter.spentDollars >= audit.budget.dollars;
  const ask = useMutation({
    mutationKey,
    mutationFn: ({ auditId, text }: { auditId: string; text: string; draft: string }) => sendChat(auditId, text),
    onSuccess: (_, sent) => {
      const key = ['chat-draft', sent.auditId];
      if (client.getQueryData(key) === sent.draft) client.setQueryData(key, '');
      setNotice(undefined);
      void client.invalidateQueries({ queryKey: ['chat', sent.auditId] });
      void client.invalidateQueries({ queryKey: ['audit', sent.auditId] });
      void client.invalidateQueries({ queryKey: ['audits'] });
    },
    // A refusal is Hypertrial's own plain reason, such as a run in progress or a budget used up.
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
      // The same claim ID and text can survive changes to acceptance criteria or sources.
      // Follow a citation in the current view only if it includes the exact stored record.
      const casKey = ['cas', audit.id];
      const cas = client.getQueryData<CasView>(casKey);
      if (!cas) { setLinked(link); return; }
      const [version, record] = await Promise.all([
        getRecord<{ claims?: unknown }>(audit.id, cas.digest).catch(() => undefined),
        getRecord<{ id?: unknown }>(audit.id, link.digest).catch(() => undefined),
      ]);
      const current = cas.claims.find(claim => claim.id === record?.id);
      if (!current || !Array.isArray(version?.claims) || !version.claims.includes(link.digest) || client.getQueryData<CasView>(casKey)?.digest !== cas.digest) {
        setLinked(link);
        return;
      }
      if (review && document.querySelector('.claim-workspace')) {
        onClaimOpen?.();
        setParams(previous => { const next = new URLSearchParams(previous); next.set('claim', current.id); return next; }, { preventScrollReset: true, state: { fromChat: true } });
        return;
      }
      const claim = document.getElementById(`claim-${current.id}`);
      if (claim) { claim.scrollIntoView({ block: 'center' }); return; }
    }
    setLinked(link);
  };
  const turns = history.data?.turns ?? [];
  return <section className="audit-section" aria-labelledby={review && onClaimOpen ? undefined : 'chat-title'}>
    {!(review && onClaimOpen) && <h2 id="chat-title">Ask About This Audit</h2>}
    {review && <p className="claim-meta">One thread for this audit. Sending uses the audit budget. {money(Math.max(0, audit.budget.dollars - audit.meter.spentDollars))} remaining.</p>}
    {history.isPending && <p role="status">Loading questions…</p>}
    <ErrorNotice error={history.error} retry={() => void history.refetch()}/>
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
    {sending && <p role="status">Sending question…</p>}
    {!sending && latestSend?.status === 'error' && <p className="notice" role="status">{latestSend.error instanceof RequestError && latestSend.error.status === 409 ? latestSend.error.message : 'The question did not send. Try again.'}</p>}
    {unavailable && <p className="page-description">{audit.meter.running !== null ? 'Chat is not available while a run is live.' : 'Chat is not available because the budget is used up. Raise the budget to ask a question.'}</p>}
    <form className="chat-form" onSubmit={event => { event.preventDefault(); if (message.trim() && question.length <= 4000 && !unavailable && client.isMutating({ mutationKey, exact: true }) === 0) ask.mutate({ auditId: audit.id, text: question, draft: message }); }}>
      {context && <div className="chat-context">
        <p className="claim-meta">Context: {context}</p>
        <button type="button" className="text-button" onClick={event => {
          event.currentTarget.form?.querySelector('textarea')?.focus();
          clearContext?.();
        }}>Remove Context</button>
      </div>}
      <label>Question<textarea rows={2} maxLength={4000} value={message} disabled={unavailable} onChange={event => setMessage(event.target.value)}/></label>
      {question.length > 4000 && <p role="status">The question and context exceed 4,000 characters by {question.length - 4000}. Shorten the question or remove the context.</p>}
      <div className="section-actions"><button className="button primary" disabled={unavailable || sending || !message.trim() || question.length > 4000}>Ask</button></div>
    </form>
    {linked && <RecordDialog auditId={audit.id} link={linked} close={() => setLinked(undefined)}/>}
  </section>;
}

// Retain the full record for historical citations, including assumptions and acceptance criteria.
function RecordDialog({ auditId, link, close }: { auditId: string; link: Link; close: () => void }) {
  const record = useQuery({ queryKey: ['record', auditId, link.digest], queryFn: () => getRecord(auditId, link.digest) });
  const fields = Object.entries(record.data ?? {}).filter(([, value]) => ['string', 'number', 'boolean'].includes(typeof value));
  return <Dialog title="Linked Record" close={close}>
    <p className="dialog-copy">{link.label}</p>
    {record.error && <p className="error" role="alert">The record could not be read.</p>}
    <dl className="review-scope">{fields.map(([key, value]) => <div key={key}><dt>{key.replaceAll('_', ' ')}</dt><dd>{String(value)}</dd></div>)}</dl>
    {record.data && <details><summary>Full Record</summary><pre>{JSON.stringify(record.data, null, 2)}</pre></details>}
  </Dialog>;
}
