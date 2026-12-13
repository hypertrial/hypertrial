import { useMutation } from '@tanstack/react-query';
import { reportHtmlHref, revealAudit } from './api';
import { ErrorNotice } from './ui';

// The exported report of a published audit: its HTML in a new tab, and the file shown in Finder. Both exist only once it is exported.
// A list passes the row's title, so each row's controls have their own names.
export default function ReportFile({ auditId, htmlPath, title }: { auditId: string; htmlPath?: string; title?: string }) {
  const reveal = useMutation({ mutationFn: () => revealAudit(auditId) });
  if (!htmlPath) return null;
  return <>
    <a className="button secondary" href={reportHtmlHref(auditId)} target="_blank" rel="noopener" aria-label={title && `Open HTML in a New Tab: ${title}`}>Open HTML</a>
    <button className="button secondary" disabled={reveal.isPending} onClick={() => reveal.mutate()} aria-label={title && `Reveal File: ${title}`}>Reveal File</button>
    <ErrorNotice error={reveal.error}/>
  </>;
}
