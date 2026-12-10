import { useQuery, useQueryClient } from '@tanstack/react-query';
import type { Project, ProjectRequirements as Requirements, Task, TaskEvidence } from '@hypertrial/contracts';
import { request } from './api';
import { Link } from 'react-router-dom';
import { date, ErrorNotice } from './ui';

const requirementOrigins: Record<string, string> = {
 observed: 'Observed Behavior',
 recorded: 'Recorded Intent',
 intended: 'Recorded Intent',
 approved: 'Approved Intent',
 inferred: 'Inferred Intent',
 unresolved: 'Unresolved',
 uncertain: 'Unresolved',
};

export function ProjectRequirements({project, fixture, task}: {project: Project; fixture?: Requirements; task?: Task}) {
 const query = useQuery({
  queryKey: ['requirements', project.id, project.baseRevision],
  queryFn: ({signal}) => request<Requirements>(
   '/projects/' + encodeURIComponent(project.id) + '/requirements?' + new URLSearchParams({base: project.baseRevision}), {signal}),
  retry: false, enabled: !fixture,
 });
 if (!fixture && query.isPending) return <p role="status">Loading Requirements…</p>;
 if (query.error) return <><ErrorNotice error={query.error}/><button className="button secondary" onClick={() => void query.refetch()}>Retry Loading Requirements</button></>;
 const result = fixture ?? query.data;
 if (!result || result.projectId !== project.id || result.base !== project.baseRevision) return <p className="notice">Requirements are unavailable for this base.</p>;
 if (result.status !== 'available') return <p className="notice">{result.status === 'missing'
  ? 'No requirements source is committed at this base.' : result.status === 'invalid'
   ? 'The requirements source at this base could not be validated.' : 'Requirements are unavailable for this base.'}</p>;
 const covered = result.requirements.filter(item => item.claims.some(claim => claim.active)).length;
 return <>
  <p className="console-basis"><strong>{covered} of {result.requirements.length}</strong> recorded requirements linked to an active claim. Links describe scope.</p>
  <ul className="console-list">
   {result.requirements.map((item, index) => <li key={item.id}>
    <div className="console-requirement-meta"><span>{Object.hasOwn(requirementOrigins, item.origin) ? requirementOrigins[item.origin] : item.origin}</span><span>{item.area}</span></div>
    <strong>Requirement {index + 1} · {item.statement}</strong>
    <p>{item.claims.some(claim => claim.active) ? 'Linked to Active Claim' : 'No Active Claim Link'}</p>
    <details className="console-disclosure"><summary>Provenance</summary>
     <dl className="review-scope">
      <div><dt>Stable ID</dt><dd><code>{item.id}</code></dd></div>
      <div><dt>Source</dt><dd><code>{item.specPath}</code></dd></div>
      <div><dt>Recorded State</dt><dd>{item.status}</dd></div>
     </dl>
     {item.citations.length > 0 && <ul>{item.citations.map(citation => <li key={JSON.stringify(citation)}><code>{citation.path}</code> at <code>{citation.revision}</code> · {citation.source}</li>)}</ul>}
     {item.claims.length > 0 && <ul>{item.claims.map(claim => <li key={claim.id}><code>{claim.id}</code> · {claim.active ? 'Active' : 'Historical'} · {claim.statement}{claim.active && task?.assurance.runId && task.assurance.contractDigest && task.assurance.base === project.baseRevision && task.assurance.contractDigest === project.contract.digest && <p><Link to={`/projects/${encodeURIComponent(project.id)}?view=assurance&task=${encodeURIComponent(task.id)}&run=${encodeURIComponent(task.assurance.runId)}#claim-${encodeURIComponent(claim.id)}`}>Inspect Recorded Claim</Link></p>}{claim.gap && <p>{claim.gap}</p>}</li>)}</ul>}
    </details>
   </li>)}
  </ul>
  {result.unmatchedClaims.length > 0 && <section>
   <h3>Unmapped Claims</h3>
   <ul className="console-list">{result.unmatchedClaims.map(claim => <li key={claim.id + ':' + claim.reason}><strong>{claim.statement}</strong><p>{claim.reason}</p><small><code>{claim.id}</code></small></li>)}</ul>
  </section>}
 </>;
}

export function RunEvidence({task, fixture, current}: {task: Task; fixture?: TaskEvidence; current: boolean}) {
 const runId = task.assurance.runId;
 const revision = task.candidateRevision;
 const client = useQueryClient();
 const key = ['run-evidence', task.id, runId, revision] as const;
 const query = useQuery({
  queryKey: key,
  queryFn: async ({signal}): Promise<TaskEvidence> => {
   const result = await request<TaskEvidence>('/tasks/' + encodeURIComponent(task.id) + '/evidence', {signal});
   if (result.status !== 'unavailable' || result.taskId !== task.id || result.runId !== runId || result.revision !== revision) return result;
   const last = client.getQueryData<TaskEvidence>(key);
   return last?.record && last.status !== 'invalid' ? {...result, record:last.record} : result;
  },
  enabled: !!runId && !fixture,
  retry: false,
 });
 if (!runId) return null;
 const result = fixture ?? query.data;
 const matches = result?.taskId === task.id && result.runId === runId && result.revision === revision;
 return <details className="console-disclosure">
  <summary>Evidence Provenance</summary>
  <dl className="review-scope">
   <div><dt>Run</dt><dd><code>{runId}</code></dd></div>
   <div><dt>Base</dt><dd><code>{task.assurance.base ?? 'Not Reported'}</code></dd></div>
   <div><dt>Evidence Revision</dt><dd><code>{task.assurance.revision ?? 'Not Reported'}</code></dd></div>
   <div><dt>Contract Digest</dt><dd><code>{task.assurance.contractDigest ?? 'Not Reported'}</code></dd></div>
   <div><dt>Record</dt><dd>{!fixture && query.isPending ? 'Checking' : !matches ? 'Unavailable' : result.status === 'invalid' ? 'Invalid' : result.status === 'available' && current && !query.error ? 'Available from Mentat' : result.record ? 'Last Observed · Currently Unavailable' : 'Unavailable'}</dd></div>
   {matches && result.record?.recordedAt && <div><dt>Recorded At</dt><dd><time dateTime={result.record.recordedAt}>{date(result.record.recordedAt)}</time></dd></div>}
   {matches && result.record?.behaviorSkipped && <div><dt>Behavior Checks</dt><dd>Skipped</dd></div>}
   <div><dt>Applicability</dt><dd>{matches && result.status === 'available' && current && !query.error && task.assurance.freshness === 'current' && task.assurance.eligible ? 'Established for Acceptance' : 'Not Reported Separately'}</dd></div>
   {matches && result.record?.runner && <div><dt>Behavior Runner</dt><dd>{result.record.runner}</dd></div>}
   {matches && !!result.record?.toolVersions?.length && <div><dt>Toolchain</dt><dd>{result.record.toolVersions.map(tool => <p key={tool.name}>{tool.name} · {tool.version}</p>)}</dd></div>}
   {matches && !!result.record?.artifactNames?.length && <div><dt>Artifacts</dt><dd>{result.record.artifactNames.map(name => <p key={name}><code>{name}</code></p>)}</dd></div>}
   <div><dt>Method Environment</dt><dd>Inspect the exported evidence for available reproduction inputs and execution details.</dd></div>
  </dl>
  {matches && result.record?.omissions?.map(item => <p key={item} className="notice">{item}</p>)}
  {query.error && <button className="button secondary" onClick={() => void query.refetch()}>Retry Loading Evidence</button>}
 </details>;
}
