import { useId, useState, type FormEvent } from 'react';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import type { ApiKeyStatus } from '@hypertrial/contracts';
import { request } from './api';
import { Dialog, ErrorNotice } from './ui';
import './run-hardening.css';

// ApiKeySection({apiKey}): the OpenAI API key section in Setup. Duke sees only {set, last4}. The typed key is cleared from the
// field on submit and is never logged or displayed.
export function ApiKeySection({ apiKey }: { apiKey: ApiKeyStatus }) {
  const client = useQueryClient();
  const titleId = useId();
  const fieldId = useId();
  const [key, setKey] = useState('');
  const [replacing, setReplacing] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const refresh = () => client.invalidateQueries({ queryKey: ['system'] });
  const save = useMutation({
    mutationFn: (value: string) => request<ApiKeyStatus>('/settings/api-key', { method: 'PUT', body: JSON.stringify({ key: value }) }),
    onSuccess: () => { setReplacing(false); void refresh(); },
  });
  const remove = useMutation({
    mutationFn: () => request<ApiKeyStatus>('/settings/api-key', { method: 'DELETE' }),
    onSuccess: () => { setConfirmRemove(false); void refresh(); },
  });
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const value = key;
    setKey('');
    save.mutate(value);
  };
  const showForm = !apiKey.error && (!apiKey.set || replacing);

  return <section className="settings-section api-key-section" aria-labelledby={titleId}>
    <div><h2 id={titleId}>OpenAI API Key</h2><p>Mentat keeps the key in your macOS Keychain. Duke never stores or shows it.</p></div>
    <div>
      {apiKey.error
        ? <><span className="status status-error"><span className="status-dot"/>{apiKey.error}</span><p>Unlock your login keychain, then select Check Again.</p></>
        : apiKey.set
          ? <span className="status status-ready"><span className="status-dot"/>Key Set · Ends in {apiKey.last4}</span>
          : <span className="status status-missing"><span className="status-dot"/>Not Set</span>}
      <ErrorNotice error={save.error}/>
      {showForm
        ? <form className="api-key-form" onSubmit={submit}>
          <label htmlFor={fieldId}>API Key</label>
          <input id={fieldId} type="password" autoComplete="off" spellCheck={false} required value={key} disabled={save.isPending} onChange={event => setKey(event.target.value)}/>
          <div className="section-actions">
            <button className="button primary" type="submit" disabled={save.isPending}>Save Key</button>
            {apiKey.set && <button className="button secondary" type="button" onClick={() => setReplacing(false)}>Cancel</button>}
          </div>
        </form>
        : apiKey.error
          ? <div className="section-actions"><button className="button secondary" onClick={() => void refresh()}>Check Again</button></div>
          : <div className="section-actions">
          <button className="button secondary" onClick={() => setReplacing(true)}>Replace Key</button>
          <button className="button secondary" onClick={() => setConfirmRemove(true)}>Remove Key</button>
        </div>}
    </div>
    {confirmRemove && <Dialog title="Remove API Key?" close={() => setConfirmRemove(false)}>
      <p className="dialog-copy">Mentat deletes the key from your macOS Keychain. API audits cannot start until you save a key again.</p>
      <ErrorNotice error={remove.error}/>
      <div className="dialog-actions">
        <button className="button secondary" data-autofocus onClick={() => setConfirmRemove(false)}>Cancel</button>
        <button className="button primary" disabled={remove.isPending} onClick={() => remove.mutate()}>Remove Key</button>
      </div>
    </Dialog>}
  </section>;
}
