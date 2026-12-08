import { useQuery } from '@tanstack/react-query';
import type { Project } from '@hypertrial/contracts';
import { request } from './api';
import { Empty, ErrorNotice } from './ui';
import './contract-review.css';

// OpenSpecDraft({project, primary, readOnly}): drafts claims from the committed openspec/specs on request. Nothing is written.
// Query key: ['project-openspec', id, base].
type Citation = { path: string; start_line: number; end_line: number };
type OpenspecDraft = {
  status: 'pass' | 'incomplete';
  claims: { claim: { id: string; title: string; statement: string; provenance: { citations: Citation[] } } }[];
  diagnostics: { path: string; line: number; detail: string }[];
};

export default function OpenSpecDraft({ project, primary, readOnly }: { project: Project; primary: boolean; readOnly: boolean }) {
  const draft = useQuery({
    queryKey: ['project-openspec', project.id, project.baseRevision],
    queryFn: () => request<OpenspecDraft>(`/projects/${encodeURIComponent(project.id)}/openspec`),
    enabled: false,
    retry: false,
  });
  return <div className="contract-review">
    <div className="contract-actions">
      <button className={'button ' + (primary ? 'primary' : 'secondary')} disabled={readOnly || draft.isFetching} onClick={() => void draft.refetch()}>Draft Claims from OpenSpec</button>
    </div>
    {draft.isFetching && <p role="status">Reading OpenSpec Specs…</p>}
    <ErrorNotice error={draft.error}/>
    {draft.data && !draft.isFetching && <Draft draft={draft.data}/>}
  </div>;
}

function Draft({ draft }: { draft: OpenspecDraft }) {
  const { claims, diagnostics } = draft;
  const diagnosticList = diagnostics.length > 0 && <>
    <p>Fix these lines, commit, then draft again.</p>
    <ul className="openspec-list" aria-label="Diagnostics">{diagnostics.map((item, index) => <li key={index}><code>{item.path}:{item.line}</code> · {item.detail}</li>)}</ul>
  </>;
  if (!claims.length && !diagnostics.length) return <Empty title="No OpenSpec Requirements Found">Add <code>{'openspec/specs/<capability>/spec.md'}</code>, commit, then choose <strong>Draft Claims from OpenSpec</strong> again.</Empty>;
  if (!claims.length) return <div className="notice"><h3>OpenSpec Draft Incomplete</h3>{diagnosticList}</div>;
  return <>
    <h3>{claims.length} Draft {claims.length === 1 ? 'Claim' : 'Claims'}</h3>
    <ol className="openspec-list">{claims.map(({ claim }) => <li key={claim.id}>
      <dl className="openspec-claim">
        <dt>ID</dt><dd><code>{claim.id}</code></dd>
        <dt>Title</dt><dd>{claim.title}</dd>
        <dt>Statement</dt><dd>{claim.statement}</dd>
        <dt>Provenance</dt><dd className="openspec-provenance">{claim.provenance.citations.map((citation, index) => <code key={index}>{`${citation.path}:${citation.start_line}–${citation.end_line}`}</code>)}</dd>
      </dl>
      <span className="openspec-badge">Needs a Behavior Check</span>
    </li>)}</ol>
    <p>Nothing was written. Copy the claims you keep into <code>.mentat/contract.json</code>, give each a behavior check, commit, then reload this project.</p>
    {diagnosticList}
  </>;
}
