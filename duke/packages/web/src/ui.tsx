import { useEffect, useId, useRef, type ReactNode } from 'react';
import { X } from 'lucide-react';
export function Dialog({ title, children, close, returnFocus }: { returnFocus?: HTMLElement | null; title: string; children: ReactNode; close: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => { const d = ref.current; const opener = returnFocus ?? document.activeElement as HTMLElement | null; d?.showModal(); d?.querySelector<HTMLElement>('[data-autofocus]')?.focus(); return () => { d?.close(); if (opener?.isConnected && !document.querySelector('dialog[open]')) opener.focus(); }; }, []);
  return <dialog ref={ref} aria-labelledby={titleId} onCancel={close} onClose={close}><div className="dialog-head"><h2 id={titleId}>{title}</h2><button className="icon-button" onClick={close} aria-label="Close"><X size={18}/></button></div>{children}</dialog>;
}
export function Status({ value }: { value: string }) { return <span className={'status status-' + value}><span className="status-dot"/>{value.replaceAll('-', ' ')}</span>; }
export function ErrorNotice({ error }: { error: unknown }) { return error ? <div role="alert" className="error">{error instanceof Error ? error.message : String(error)}</div> : null; }
export function Empty({ title, children }: { title: string; children: ReactNode }) { return <div className="empty"><div className="empty-mark">✳</div><h3>{title}</h3><p>{children}</p></div>; }
export function short(value?: string) { return value ? value.slice(0, 9) : 'Not captured'; }
export function date(value: string) { return new Date(value).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }); }
