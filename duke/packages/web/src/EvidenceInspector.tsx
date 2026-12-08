import { useEffect, useRef, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { Link, useLocation } from 'react-router-dom';
import type { EvidenceProjection, EvidenceRunRef, ScopedComparison, Task, TaskRunHistory } from '@hypertrial/contracts';
import { request } from './api';
import { ErrorNotice } from './ui';

export default function EvidenceInspector({task, history, changes, selected, onSelect}: {task:Task; history:TaskRunHistory[]; changes:string; selected:string; onSelect:(run:string)=>void}) {
 const section = useRef<HTMLElement>(null);
 const {hash} = useLocation();
 const runs = [...history];
 if (task.assurance.runId && !runs.some(run => run.runId === task.assurance.runId)) runs.unshift({runId:task.assurance.runId,revision:task.assurance.revision ?? '',base:task.assurance.base ?? task.baseRevision,status:task.assurance.status,observedAt:task.updatedAt,accepted:task.assurance.accepted,contractDigest:task.assurance.contractDigest});
 const [before, setBefore] = useState('');
 const [pair, setPair] = useState<{before:string;after:string}>();
 const comparisonBase = runs.some(run => run.runId === before && run.runId !== selected) ? before : '';
 const inspection = useQuery({queryKey:['evidence-inspect',task.id,selected], queryFn:({signal})=>request<EvidenceProjection>(`/tasks/${encodeURIComponent(task.id)}/evidence/inspect?` + new URLSearchParams({run:selected}),{signal}), enabled:!!selected, retry:false});
 const comparison = useQuery({queryKey:['evidence-compare',task.id,pair?.before,pair?.after], queryFn:({signal})=>request<ScopedComparison>(`/tasks/${encodeURIComponent(task.id)}/evidence/compare?` + new URLSearchParams({before:pair!.before,after:pair!.after}),{signal}), enabled:!!pair, retry:false});
 const evidence = inspection.data;
 useEffect(() => {
  const claim = evidence?.claims.find(item => hash === `#claim-${encodeURIComponent(item.id)}`);
  if (!claim) return;
  const target = document.getElementById(`claim-${encodeURIComponent(claim.id)}`);
  if (!target || !section.current?.contains(target)) return;
  const disclosure = target.querySelector('details');
  if (!disclosure) return;
  disclosure.open = true;
  target.scrollIntoView({block:'start'});
  disclosure.querySelector('summary')?.focus({preventScroll:true});
 }, [evidence, hash]);
 return <section ref={section}><h3 className="section-title">Recorded Evidence</h3>
  <label htmlFor="inspect-run">Inspect a Recorded Run</label>{' '}<select id="inspect-run" value={selected} onChange={e=>{onSelect(e.target.value);setPair(undefined);}}><option value="">Select a Run</option>{runs.map(run=><option key={run.runId} value={run.runId}>{run.runId} · {run.status}</option>)}</select>
  {inspection.isFetching && <p>Loading Evidence…</p>}<ErrorNotice error={inspection.error}/>
  {evidence && <><p><strong>{selected === task.assurance.runId ? 'Current Run Record' : 'Selected Historical Run'}</strong> · Recorded evidence does not establish current eligibility.</p><details className="console-disclosure"><summary>Recorded Scope</summary><dl className="review-scope">
   {Object.entries({Run:evidence.run.runId,Base:evidence.run.base,Revision:evidence.run.revision,Runner:evidence.environment.runner,'Contract Digest':evidence.run.contractDigest,'Manifest Digest':evidence.run.manifestDigest,Status:evidence.run.status,Qualification:evidence.run.qualificationStatus ?? 'Not Reported'}).map(([label,value])=><div key={label}><dt>{label}</dt><dd><code>{value}</code></dd></div>)}
   <div><dt>Environment</dt><dd>{Object.entries(evidence.environment).flatMap(([name,value]) => typeof value === 'string' ? [`${name}: ${value}`] : Object.entries(value).map(([tool,version])=>`${tool}: ${version}`)).join(' · ') || 'Unavailable'}</dd></div>
  </dl>{evidence.omissions.map(item=><p className="notice" key={item}>{item}</p>)}</details>{selected === task.assurance.runId && <Link className="button secondary" to={changes}>View Candidate Changes</Link>}
  {evidence.claims.map((claim,index)=><div className="claim" id={`claim-${encodeURIComponent(claim.id)}`} key={claim.id}><details className="console-disclosure evidence-claim"><summary><span className="evidence-claim-summary">Claim {index+1} · {claim.statement}</span></summary><p>{claim.statement}</p><p><code>{claim.id}</code></p>{claim.assumptions.map((a,i)=><p key={i}>Condition {index+1}.{i+1} · {a}</p>)}
   {claim.locations?.length ? claim.locations.map(location=><p key={JSON.stringify(location)}>Provenance · <code>{location.path}:{location.start_line}–{location.end_line}</code> at <code>{location.commit}</code> · Blob <code>{location.blob}</code></p>) : <p>Provenance Unavailable</p>}
   {claim.assurance ? <div><strong>Recorded Assurance</strong>{claim.assurance.bounds?.map(bound=><p key={bound.id}>{bound.kind} · {bound.statement}{bound.assumption && ` · ${bound.assumption}`} {bound.checks?.map(ref=>`${ref.check_id} (${ref.case_ids?.join(', ') || 'all cases'})`).join(', ')}</p>)}{claim.assurance.exclusions?.map((item,i)=><p key={i}>Exclusion · {item.scenario} · {item.reason} · {item.effect} · {item.affected_claims.join(', ')}</p>)}{claim.assurance.deviations?.map((item,i)=><p key={i}>Deviation · {item.citation.path}:{item.citation.start_line}–{item.citation.end_line} · {item.citation.commit} · Blob {item.citation.blob} · {item.rationale} · {item.effect}</p>)}{(['implementation_checks','witness_checks'] as const).map(kind=>claim.assurance?.[kind]?.map(ref=><p key={kind+ref.check_id}>{kind === 'implementation_checks' ? 'Implementation' : 'Witness'} · {ref.check_id} · {ref.case_ids?.join(', ') || 'All Cases'}</p>))}</div> : <p>Structured Assurance Unavailable</p>}
   {claim.checks.length ? claim.checks.map(check=><div key={check.id}><p><strong>{check.method}{check.engine ? ` · ${check.engine}` : ''} · {check.status}</strong> · <code>{check.id}</code>{check.outcome && ` · ${check.outcome}`}{check.qualified !== undefined && ` · Qualified: ${check.qualified ? 'Yes' : 'No'}`}</p>{check.requiredCases?.map(item=><p key={item}>Required Case · {item} · {check.caseResults?.[item] ?? 'Unavailable'}</p>)}{Object.entries(check.artifacts).map(([role,artifact])=><p key={role}>{role} · <code>{artifact.name}</code> · SHA-256 <code>{artifact.sha256}</code></p>)}{[...check.artifactOmissions,...check.logOmissions].map((omission,i)=><p key={i}>Omitted · {omission}</p>)}</div>) : <p>Checks Unavailable</p>}
  </details></div>)}</>}
  <div className="compare"><label htmlFor="before-run">Compare Recorded Runs</label><div><select id="before-run" value={comparisonBase} onChange={e=>setBefore(e.target.value)}><option value="">Select Earlier Run</option>{runs.filter(run=>run.runId!==selected).map(run=><option key={run.runId} value={run.runId}>{run.runId} · {run.status}</option>)}</select><button className="button secondary" disabled={!comparisonBase || !selected} onClick={()=>setPair({before:comparisonBase,after:selected})}>Compare</button></div>
  {comparison.isFetching && <p>Comparing…</p>}<ErrorNotice error={comparison.error}/>{comparison.data && pair?.after === selected && <><p>{comparison.data.mode === 'across-contracts' ? 'Cross-Contract History' : 'Same-Scope Comparison'}</p><p>Before · <code>{comparison.data.before.runId}</code> · {comparison.data.before.status}</p><p>After · <code>{comparison.data.after.runId}</code> · {comparison.data.after.status}</p><details className="console-disclosure"><summary>Comparison Scope and Environment</summary><p>Scope Changes: {comparison.data.scopeDifferences.join(', ') || 'None Reported'} · Environment Changed: {comparison.data.environmentChanged ? 'Yes' : 'No'}</p>{comparison.data.inputChanges && Object.entries(comparison.data.inputChanges).map(([key,value])=><p key={key}>{key} · {value}</p>)}</details>{comparison.data.claims.map(claim=><div key={claim.id}><strong>Claim <code>{claim.id}</code>{claim.definition && ` · Definition ${claim.definition}`}</strong>{claim.checks?.map(check=><p key={check.id}>{check.id} · {check.kind} · {check.before?.status ?? 'Unavailable'} → {check.after?.status ?? 'Unavailable'}</p>)}{(['before','after'] as const).map(side=>claim[side] && <p key={side}>{side === 'before' ? 'Before' : 'After'} · {claim[side]!.checks.map(check=>`${check.id}: ${check.status}`).join(', ') || 'No Checks'}</p>)}</div>)}{comparison.data.omissions.map(item=><p className="notice" key={item}>{item}</p>)}<RunDiff key={pair!.before + pair!.after} taskId={task.id} before={pair!.before} after={pair!.after}/></>}</div>
 </section>;
}

function RunDiff({taskId,before,after}:{taskId:string;before:string;after:string}) {
 const [open,setOpen] = useState(false);
 const query = useQuery({queryKey:['evidence-diff',taskId,before,after], queryFn:({signal})=>request<{before:EvidenceRunRef;after:EvidenceRunRef;diff:string}>(`/tasks/${encodeURIComponent(taskId)}/evidence/diff?` + new URLSearchParams({before,after}),{signal}), enabled:open, retry:false});
 return <details className="console-disclosure" onToggle={event=>setOpen(event.currentTarget.open)}><summary>Compare Recorded Revisions</summary>
  {query.isFetching && <p>Loading Changes…</p>}<ErrorNotice error={query.error}/>{query.data && <><p>Before <code>{query.data.before.revision}</code> → After <code>{query.data.after.revision}</code></p>{query.data.diff ? <pre className="diff">{query.data.diff}</pre> : <p>No Changes Between Revisions.</p>}</>}
 </details>;
}
