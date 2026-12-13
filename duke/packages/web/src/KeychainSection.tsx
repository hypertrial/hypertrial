import { useId, useState, type FormEvent } from 'react';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import type { ApiKeyStatus } from '@hypertrial/contracts';
import { request } from './api';
import { Dialog, ErrorNotice } from './ui';

// The Claude API key Hypertrial keeps in the macOS Keychain. Duke sees only {set, last4}. The typed value is cleared
// from the field on submit and is never logged or displayed. Without a key, signedIn shows the ant sign-in Hypertrial uses instead.
export function KeychainSection({ status, signedIn }: { status: ApiKeyStatus; signedIn: boolean }) {
  const client = useQueryClient();
  const titleId = useId();
  const fieldId = useId();
  const [secret, setSecret] = useState('');
  const [replacing, setReplacing] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const refresh = () => client.invalidateQueries({ queryKey: ['system'] });
  const save = useMutation({
    mutationFn: (value: string) => request<ApiKeyStatus>('/settings/api-key', { method: 'PUT', body: JSON.stringify({ key: value }) }),
    onSuccess: () => { setReplacing(false); void refresh(); },
  });
  const clear = useMutation({
    mutationFn: () => request<ApiKeyStatus>('/settings/api-key', { method: 'DELETE' }),
    onSuccess: () => { setConfirmClear(false); void refresh(); },
  });
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const value = secret;
    setSecret('');
    save.mutate(value);
  };
  const showForm = !status.error && (!status.set || replacing);

  return <section className="settings-section keychain-section" aria-labelledby={titleId}>
    <div><h2 id={titleId}>Claude API Key</h2><p>Use <code>ant auth login</code> in Terminal or save an API key in macOS Keychain. Only the last four characters of a saved key are shown.</p></div>
    <div>
      {status.error
        ? <><span className="status status-error"><span className="status-dot"/>{status.error}</span><p>Unlock your login keychain, then select Check Again.</p></>
        : status.set
          ? <span className="status status-ready"><span className="status-dot"/>Set · Ends in {status.last4}</span>
          : signedIn
            ? <span className="status status-ready"><span className="status-dot"/>Signed In With ant</span>
            : <span className="status status-missing"><span className="status-dot"/>Not Set</span>}
      <ErrorNotice error={save.error}/>
      {showForm
        ? <form className="keychain-form" onSubmit={submit}>
          <label htmlFor={fieldId}>API Key</label>
          <input id={fieldId} type="password" autoComplete="off" spellCheck={false} required value={secret} disabled={save.isPending} onChange={event => setSecret(event.target.value)}/>
          <div className="section-actions">
            <button className="button primary" type="submit" disabled={save.isPending}>Set</button>
            {status.set && <button className="button secondary" type="button" disabled={save.isPending} onClick={() => { setSecret(''); save.reset(); setReplacing(false); }}>Cancel</button>}
          </div>
        </form>
        : status.error
          ? <div className="section-actions"><button className="button secondary" onClick={() => void refresh()}>Check Again</button></div>
          : <div className="section-actions">
          <button className="button secondary" onClick={() => setReplacing(true)}>Replace</button>
          <button className="button secondary" onClick={() => { clear.reset(); setConfirmClear(true); }}>Clear</button>
        </div>}
    </div>
    {confirmClear && <Dialog title="Clear Claude API Key?" locked={clear.isPending} close={() => setConfirmClear(false)}>
      <p className="dialog-copy">Hypertrial deletes the key from your macOS Keychain. You will need an active ant sign-in or another key for future runs.</p>
      <ErrorNotice error={clear.error}/>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus disabled={clear.isPending} onClick={() => setConfirmClear(false)}>Cancel</button>
        <button className="button destructive" disabled={clear.isPending} onClick={() => clear.mutate()}>Clear</button>
      </div>
    </Dialog>}
  </section>;
}
