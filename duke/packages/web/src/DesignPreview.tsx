import { useEffect, useState } from 'react';
import { Navigate, Route, Routes } from 'react-router-dom';
import type { Assurance, AttentionItem, ContractClaim, NeedsList, Project, ProjectRequirements, Snapshot, Task, TaskDetail, TaskEvidence } from '@hypertrial/contracts';
import ProjectPanel, { projectHref } from './ProjectPanel';

const scenarios = [
 'Awaiting Approval', 'Approved; Ready to Verify', 'Execution Running', 'Verification Running',
 'Violation and Unresolved Check', 'Ready for Acceptance', 'Accepted', 'Candidate Changed',
 'Contract Changed', 'Monitor Disconnected', 'Pause Requested', 'Pause Confirmed',
 'Pause Outcome Unknown', 'Pause Rejected', 'Pause Failed', 'Evidence Integrity Invalid',
] as const;
const stamp = '2026-11-26T08:00:00.000Z';
const base = 'a'.repeat(40), original = 'b'.repeat(40), contractDigest = 'c'.repeat(64);
const checks: ContractClaim[] = [
 {id:'archive-precedence', title:'Apply Archive Precedence', statement:'The first matching archive rule determines the stored result.',
  assumptions:['A matching protected record exists.','Otherwise, a matching local record exists.','Otherwise, only an upstream record matches.'], plannedChecks:['behavior','z3']},
 {id:'atomic-poll', title:'Store Poll Results Atomically', statement:'The archive commits a complete poll or retains its prior state.',
  assumptions:['The archive has a consistent committed state.','A write fails before publication.'], plannedChecks:['behavior']},
 {id:'unchanged-day', title:'Preserve Unchanged-Day Imports', statement:'Repeating the same import adds no duplicate records.',
  assumptions:['The source and day are unchanged.'], plannedChecks:['behavior','z3']},
];

function example(index: number) {
 const disconnected = index === 9;
 const candidateRevision = index === 2 ? undefined : index === 7 ? 'd'.repeat(40) : original;
 const digest = index === 8 ? 'e'.repeat(64) : contractDigest;
 const reviewNeeded = index === 0 || index === 8;
 const project: Project = {
  id: 'archive', name: 'Archive Qualification', branch: 'fixture', baseRevision: base, path: '/preview/archive', createdAt: stamp,
  contract: {status: reviewNeeded ? 'needs-approval' : 'approved', digest, claims: checks},
 };
 const checkStatus = index === 4 ? 'incomplete' : index === 3 ? 'running' : index < 3 ? 'pending' : 'pass';
 const haveRun = index >= 4;
 const assurance: Assurance = {
  status: checkStatus, freshness: index === 7 || index === 8 ? 'historical' : haveRun ? 'current' : 'unknown',
  eligible: index === 5 || index === 6, accepted: index === 6,
  revision: haveRun ? original : undefined, base, contractDigest, runId: haveRun ? 'f'.repeat(32) : undefined,
  claims: haveRun ? checks.map((claim, i) => ({
   ...claim, status: index === 4 ? i === 0 ? 'fail' : i === 1 ? 'incomplete' : 'pass' : 'pass',
   checks: [{id:claim.id + '-check', kind:'behavior', status: index === 4 ? i === 0 ? 'violation' : i === 1 ? 'incomplete' : 'pass' : 'pass',
    detail: index === 4 && i === 0 ? 'Synthetic counterexample: the second rule won when the protected record matched.'
     : index === 4 && i === 1 ? 'Synthetic runner timeout.' : 'Synthetic check result.'}],
  })) : [],
 };
 const task: Task = {
  id:'archive-task', projectId:project.id, title:'Archive Qualification Run', goal:'Synthetic verification fixture',
  model:'Preview', effort:'fixture', status:index === 2 || index >= 10 && index <= 14 && index !== 11 ? 'running'
   : index === 3 ? 'verifying' : index === 6 ? 'accepted' : index === 11 ? 'interrupted' : 'review',
  createdAt:stamp, updatedAt:stamp, baseRevision:base, candidateRevision, assurance,
 };
 const attention: AttentionItem[] = [];
 if (reviewNeeded) attention.push({id:'approval', projectId:project.id, kind:'unconfigured', severity:'medium', title:'Contract Review Needed', detail:'Review the selected contract scope.', createdAt:stamp});
 if (index === 4) attention.push(
  {id:'violation', projectId:project.id, taskId:task.id, kind:'violation', severity:'high', title:'Archive Precedence Violation', detail:'See the synthetic counterexample in Assurance.', createdAt:stamp},
  {id:'timeout', projectId:project.id, taskId:task.id, kind:'incomplete', severity:'medium', title:'Poll Check Unresolved', detail:'The synthetic check timed out.', createdAt:stamp});
 if (index === 15) attention.push({id:'integrity', projectId:project.id, taskId:task.id, kind:'incomplete', severity:'high', title:'Evidence Integrity Invalid', detail:'The fixture artifact failed its integrity check.', createdAt:stamp});
 const data: Snapshot = {
  version:1, mode:'fixture', revision:index, observation:{generation:'design-fixture', observedAt:stamp},
  projects:[project], tasks:[task], attention, readiness:[], models:[], claudeModels:[], settings:{theme:'dark', model:'', effort:'', concurrency:1},
 };
 const detail: TaskDetail = {
  task, diff:'--- a/archive\n+++ b/archive\n- select newest record\n+ apply the first matching rule',
  requests:[], messages:index >= 10 && index <= 14 ? [{id:'fixture-control', role:'system', text:scenarios[index], createdAt:stamp}] : [],
 };
 const requirements: ProjectRequirements = {
  projectId:project.id, base, status:'available', unmatchedClaims:[],
  requirements:[...checks.map(claim => ({
   id:'requirement-' + claim.id, area:'Archive', statement:claim.statement, origin:'recorded', specPath:'preview/archive.md',
   citations:[], status:'fixture', claims:[{id:claim.id, statement:claim.statement, active:true}],
  })), {id:'unmapped', area:'Recovery', statement:'Clarify the archive retention period.', origin:'unresolved',
   specPath:'preview/archive.md', citations:[], status:'unattempted', claims:[]}],
 };
 const evidence: TaskEvidence = {
  taskId:task.id, runId:assurance.runId, revision:candidateRevision,
  status:index === 15 ? 'invalid' : !haveRun ? 'unavailable' : 'available',
  assurance, record:haveRun ? {status:checkStatus, recordedAt:stamp, runner:'docker', artifactNames:['synthetic-result.json'], toolVersions:[], omissions:[]} : undefined,
 };
 // Same wording as the server's needs.ts for the items these scenarios raise.
 const needs: NeedsList = {items: [], audit: {archive: 'approve'}};
 if (reviewNeeded) needs.items.push({id:'approve-rules:'+project.id, kind:'approve-rules', projectId:project.id, title:'Approve rules for '+project.name, detail:'Review the verification rules before candidates are verified.', action:'Review', view:'contract'});
 if (assurance.eligible && !assurance.accepted) needs.items.push({id:'accept-change:'+task.id, kind:'accept-change', projectId:project.id, taskId:task.id, title:task.title+' is ready to accept', detail:'Independent checks are complete. Review what they cover before accepting.', action:'Review', view:'assurance'});
 if (index === 4) needs.items.push({id:'checks-failed:'+task.id, kind:'checks-failed', projectId:project.id, taskId:task.id, title:task.title+' has failed checks', detail:'At least one check reports a violation.', action:'Inspect', view:'assurance'});
 return {data, connected:!disconnected, needs, fixture:{detail, requirements, evidence}};
}

export default function DesignPreview() {
 const [index, setIndex] = useState(0);
 const [system, setSystem] = useState(false);
 useEffect(() => {
  const previous = document.documentElement.dataset.theme;
  document.documentElement.dataset.theme = 'dark';
  return () => {
   if (previous) document.documentElement.dataset.theme = previous;
   else delete document.documentElement.dataset.theme;
  };
 }, []);
 const {data, connected, needs, fixture} = example(index);
 return <div className="app-shell" data-testid="design-preview">
  <main className="main">
   <header className="topbar">
    <label className="console-task-picker">Synthetic Scenario
     <select value={index} onChange={event => setIndex(Number(event.target.value))}>
      {scenarios.map((name, i) => <option key={name} value={i}>{name}</option>)}
     </select>
    </label>
    <button className="button secondary" aria-pressed={system} onClick={() => setSystem(value => !value)}>Design System</button>
   </header>
   <Routes>
    <Route path="/design-preview/:id" element={system ? <section className="page">
     <h1>Design System</h1>
     <p>With synthetic data only. The preview has no connection to a live workspace.</p>
     <h2>Independent Signals</h2>
     <ul className="console-list">{['Execution', 'Check Activity', 'Check Outcome', 'Applicability', 'Freshness', 'Integrity', 'Telemetry', 'Approval', 'Eligibility', 'Operator Decision'].map(label => <li key={label}>{label}</li>)}</ul>
    </section> : <ProjectPanel data={data} needs={needs} connected={connected} fixture={fixture} busy={false} error={undefined} act={async () => undefined} newTask={() => {}}/>}/>
    <Route path="*" element={<Navigate replace to={projectHref('archive',undefined,undefined,true)}/>}/>
   </Routes>
  </main>
 </div>;
}
