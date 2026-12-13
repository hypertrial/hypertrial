import { useEffect, useId, useRef, type ReactNode } from 'react';
import { X } from 'lucide-react';
// `locked` keeps the dialog open while work it started is still running: Escape is ignored and the close button is disabled.
export function Dialog({ title, children, close, locked }: { title: string; children: ReactNode; close: () => void; locked?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  // Focus returns to the control that opened the dialog, when that control is still on the page.
  useEffect(() => { const d = ref.current; const opener = document.activeElement as HTMLElement | null; d?.showModal(); d?.querySelector<HTMLElement>('[data-autofocus]')?.focus(); return () => { d?.close(); if (opener?.isConnected && !document.querySelector('dialog[open]')) opener.focus(); }; }, []);
  return <dialog ref={ref} aria-labelledby={titleId} onCancel={event => { if (locked) event.preventDefault(); else close(); }} onClose={close}><div className="dialog-head"><h2 id={titleId}>{title}</h2><button className="icon-button" onClick={close} disabled={locked} aria-label="Close"><X size={18}/></button></div>{children}</dialog>;
}
// The pill's colour follows value (a tone or a runner state); its text is label, or value when no label is given.
export function Status({ value, label }: { value: string; label?: string }) { return <span className={'status status-' + value}><span className="status-dot"/>{label ?? value.replaceAll('-', ' ')}</span>; }
export function ErrorNotice({ error }: { error: unknown }) { return error ? <div role="alert" className="error">{error instanceof Error ? error.message : String(error)}</div> : null; }
export function Empty({ title, children }: { title: string; children: ReactNode }) { return <div className="empty"><div className="empty-mark">✳</div><h3>{title}</h3><p>{children}</p></div>; }
