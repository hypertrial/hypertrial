import { useState } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';
import type { Project, SpecGraphSnapshot } from '@hypertrial/contracts';
import { post, request } from './api';
import { ErrorNotice } from './ui';

export default function SpecGraph({project, readOnly}: {project: Project; readOnly: boolean}) {
 const [base, setBase] = useState(project.baseRevision);
 const [search, setSearch] = useState('');
 const [selected, setSelected] = useState<string>();
 const [map, setMap] = useState(false);
 const [message, setMessage] = useState('');
 const [repairScope, setRepairScope] = useState('');
 const [receipt, setReceipt] = useState('');
 const [requestId, setRequestId] = useState(() => crypto.randomUUID());
 const scope = '/projects/' + encodeURIComponent(project.id) + '/spec-graph';
 const query = useQuery({
  queryKey: ['spec-graph', project.id, base],
  queryFn: ({signal}) => request<SpecGraphSnapshot>(scope + '?' + new URLSearchParams({base}), {signal}),
  retry: false,
  refetchInterval: query => ['queued', 'running'].includes(query.state.data?.status ?? '') ? 2000 : query.state.data?.canClarify ? 5000 : false,
 });
 const repairPaths = repairScope.split('\n').map(path => path.trim()).filter(Boolean);
 const approvedDigest = project.contract.status === 'approved' ? project.contract.digest : undefined;
 const enable = useMutation({
  mutationFn: () => post(scope + '/enable', {base: project.baseRevision, ...(approvedDigest && repairPaths.length ? {repairPaths, contractDigest:approvedDigest} : {})}),
  onSuccess: () => void query.refetch(),
 });
 const feedback = useMutation({
  mutationFn: async (body: {base:string; sessionId:string; snapshotId:string; requirementId:string; requestId:string; message:string}) => {
   const result = await post<{requestId:string; status:'queued'|'requested'}>(scope + '/feedback', body);
   if (result.requestId !== body.requestId || !['queued', 'requested'].includes(result.status)) throw new Error('Clarification receipt did not match the request.');
   return result;
  },
  onSuccess: result => { setReceipt('Clarification ' + result.status + ' · ' + result.requestId); setMessage(''); setRequestId(crypto.randomUUID()); void query.refetch(); },
 });
 const graph = query.data?.projectId === project.id && query.data.base === base ? query.data : undefined;
 const selectedRequirement = graph?.requirements.find(item => item.id === selected);
 const filtered = graph?.requirements.filter(item => (item.statement + ' ' + item.area + ' ' + item.id + ' ' + (item.provenance ?? '')).toLocaleLowerCase().includes(search.toLocaleLowerCase())) ?? [];
 const historical = base !== project.baseRevision || graph?.status === 'historical';
 return <section className="spec-graph" aria-labelledby="draft-requirements-title">
  <h3 id="draft-requirements-title">Generated Requirements Draft</h3>
  <p className="console-basis">Analysis is scoped to a repository base. Draft requirements and links are not recorded evidence.</p>
  <p>Base: <code>{base}</code>{historical && ' · Historical'}</p>
  {historical && <button className="button secondary" disabled={feedback.isPending} onClick={() => {setBase(project.baseRevision); setSelected(undefined); setReceipt(''); feedback.reset();}}>Return to Current Base</button>}
  {query.isPending && <p role="status">Loading analysis…</p>}
  {query.error && <><ErrorNotice error={query.error}/><button className="button secondary" onClick={() => void query.refetch()}>Retry Analysis</button></>}
  {query.data && !graph && <p className="notice">Analysis is unavailable for this scope.</p>}
  {graph && <>
   <p role="status">Analysis: <strong>{graph.status}</strong>{graph.detail && <> · {graph.detail}</>}</p>
   {historical && <p className="notice">This is a historical snapshot. Return to the current base to request analysis or clarification.</p>}
   {!historical && !graph.enabled && <>
    {approvedDigest && !readOnly && <details className="console-disclosure"><summary>Allow Isolated Repairs</summary>
     <label>Repair paths, one per line <textarea value={repairScope} onChange={event => setRepairScope(event.target.value)} disabled={enable.isPending}/></label>
     <p>Starting with repair paths allows Mentat to draft changes in those files. Review any candidate before accepting it.</p>
    </details>}
    <button className="button primary" disabled={readOnly || !!query.error || enable.isPending} onClick={() => enable.mutate()}>{enable.isPending ? 'Enabling Analysis…' : approvedDigest && repairPaths.length ? 'Enable Analysis and Allow Repairs' : 'Enable Analysis'}</button>
   </>}
   {enable.error && <ErrorNotice error={enable.error}/>}
   {(graph.history.length > 0 || historical) && <label>Analysis scope <select disabled={feedback.isPending} value={base} onChange={event => {setBase(event.target.value); setSelected(undefined); setReceipt('');}}>
    <option value={project.baseRevision}>Current base · {project.baseRevision}</option>
    {graph.history.filter((item, index, all) => item.base !== project.baseRevision && all.findIndex(other => other.base === item.base) === index).map(item => <option key={item.base} value={item.base}>Historical · {item.base}</option>)}
    {historical && !graph.history.some(item => item.base === base) && <option value={base}>Historical · {base}</option>}
   </select></label>}
   {graph.surfaces.length > 0 && <details className="console-disclosure"><summary>Analysis Surfaces and Gaps</summary><ul>{graph.surfaces.map(item => <li key={item.path}><code>{item.path}</code> · {item.status}{item.reason && <> · {item.reason}</>}</li>)}</ul></details>}
   {graph.findings.length > 0 && <details className="console-disclosure"><summary>Analysis Findings</summary><ul>{graph.findings.map(item => <li key={item.id}>{item.status} · {item.summary}</li>)}</ul></details>}
   {graph.requirements.length > 0 && <>
    <div className="spec-graph-controls"><label>Search draft requirements <input type="search" value={search} onChange={event => setSearch(event.target.value)}/></label>
     <button className="button secondary" aria-pressed={map} onClick={() => setMap(!map)}>{map ? 'Hide Map' : 'Show Map'}</button></div>
    <p>{filtered.length} of {graph.requirements.length} requirements</p>
    {map && <div className="spec-graph-map" aria-label="Requirement and claim map">
     <p>Each requirement connects to the claims listed beneath it. Select a requirement to inspect it.</p>
     {filtered.map(item => <div className="spec-map-row" key={item.id}>
      <button disabled={feedback.isPending} className="button secondary" aria-pressed={selected === item.id} onClick={() => {setSelected(item.id); setReceipt(''); setMessage(''); setRequestId(crypto.randomUUID()); feedback.reset();}}>{item.statement}</button>
      <span aria-hidden="true">→</span><div>{graph.claims.filter(claim => claim.requirementIds.includes(item.id)).map(claim => <p key={claim.id}>{claim.statement}</p>)}{!graph.claims.some(claim => claim.requirementIds.includes(item.id)) && <p>No linked claims</p>}</div>
     </div>)}
    </div>}
    <ul className="console-list" aria-label="Draft requirement outline">{filtered.map(item => {
     const claims = graph.claims.filter(claim => claim.requirementIds.includes(item.id));
     return <li key={item.id}><div className="console-requirement-meta"><span>{item.area}</span><span><code>{item.id}</code></span></div>
      <strong>{item.statement}</strong><p>Provenance: {item.provenance || 'Not reported'}</p>
      {claims.length ? <ul>{claims.map(claim => <li key={claim.id}>{claim.statement} <small>({claim.requirementIds.length > 1 ? 'Shared claim' : 'Linked claim'} · <code>{claim.id}</code>)</small></li>)}</ul> : <p>No linked claims reported.</p>}
      <button disabled={feedback.isPending} className="button secondary" aria-pressed={selected === item.id} onClick={() => {setSelected(item.id); setReceipt(''); setMessage(''); setRequestId(crypto.randomUUID()); feedback.reset();}}>Select Requirement</button>
     </li>;
    })}</ul>
    {filtered.length === 0 && <p>No draft requirements match this search.</p>}
    {selectedRequirement && <section className="spec-graph-feedback" aria-labelledby="clarify-title"><h4 id="clarify-title">Clarify Selected Requirement</h4><p>{selectedRequirement.statement}</p>
     {historical || readOnly || !!query.error || !graph.canClarify || !graph.sessionId || !graph.snapshotId ? <p>Clarification is unavailable for this scope.</p> : <form onSubmit={event => {event.preventDefault(); if (!message.trim() || feedback.isPending) return; setReceipt(''); feedback.mutate({base, sessionId: graph.sessionId!, snapshotId: graph.snapshotId!, requirementId: selectedRequirement.id, requestId, message: message.trim()});}}>
      <label>Clarification <textarea maxLength={8000} disabled={feedback.isPending} value={message} onChange={event => {setMessage(event.target.value); setRequestId(crypto.randomUUID());}} required/></label>
      <button className="button primary" disabled={feedback.isPending || !message.trim()}>{feedback.isPending ? 'Submitting…' : 'Submit Clarification'}</button>
     </form>}
     {receipt && <p role="status">{receipt}</p>}{feedback.error && <ErrorNotice error={feedback.error}/>}
    </section>}
   </>}
  </>}
 </section>;
}
