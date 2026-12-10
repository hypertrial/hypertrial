import { useId } from 'react';
import { Link } from 'react-router-dom';
import type { ContractCheckKind, ContractClaim } from '@hypertrial/contracts';

const checkLabels: Record<ContractCheckKind, string> = {
 behavior: 'Behavior', z3: 'Z3 Model', lean: 'Lean', 'lean-comparator': 'Lean Comparator',
};

// Rule rows. Claim IDs and formal blocks are machine detail: ClaimIdentifiers puts them in a Details disclosure.
export default function ContractClaims({ claims, links }: {
 claims: ContractClaim[];
 links?: { evidence: string };
}) {
 const group = useId();
 if (!claims.length) return <p className="contract-empty">No rules available.</p>;
 return <div className="contract-signals">
  <div className="contract-signal-labels" aria-hidden="true"><span>Rule</span><span>Expected Outcome</span><span>Planned Checks</span><span /></div>
  {claims.map((claim, index) => {
   const number = index + 1;
   const title = claim.title?.trim();
   const outcome = claim.expectedOutcome || claim.statement;
   const planned = claim.plannedChecks?.filter(kind => Object.hasOwn(checkLabels, kind)).map(kind => checkLabels[kind]) ?? [];
   const signals = claim.plannedSignals?.map(check => `${checkLabels[check.kind]}: ${check.id}`) ?? [];
   const represented = new Set(claim.plannedSignals?.map(check => check.kind));
   const badges = [...(claim.plannedSignals ?? []).map(signal => ({ kind: signal.kind, id: signal.id })), ...(claim.plannedChecks?.filter(kind => !represented.has(kind) && Object.hasOwn(checkLabels, kind)).map(kind => ({ kind, id: undefined })) ?? [])];
   const checks = [...signals, ...(claim.plannedChecks?.filter(kind => !represented.has(kind) && Object.hasOwn(checkLabels, kind)).map(kind => checkLabels[kind]) ?? [])].join(' · ') || planned.join(' · ');
   return <details className="contract-signal" name={group} key={claim.id}>
    <summary className="contract-signal-row">
     <span className="contract-claim"><span className="contract-number">Rule {number}</span>{title && title !== outcome && <span className="contract-claim-title">{title}</span>}</span>
     <span className="contract-outcome"><span className="contract-inline-label">Expected Outcome: </span><span className="contract-outcome-text">{outcome}</span></span>
     <span className="contract-checks"><span className="contract-inline-label">Planned Checks: </span>{badges.slice(0, 4).map((signal, i) => <span className="contract-check-badge" key={`${signal.kind}-${signal.id}-${i}`} title={signal.id} aria-label={signal.id ? `${checkLabels[signal.kind]}: ${signal.id}` : undefined}>{signal.id && badges.filter(other => other.kind === signal.kind).length > 1 ? `${checkLabels[signal.kind]}: ${signal.id}` : checkLabels[signal.kind]}</span>)}{badges.length > 4 && <span className="contract-check-badge" aria-label={`${badges.length - 4} more planned checks; expand for details`}>+{badges.length - 4}</span>}{!checks && 'Not Reported'}</span>
     <span className="contract-chevron" aria-hidden="true">›</span>
    </summary>
    <div className="contract-signal-detail">
     <dl className="contract-matrix">
      <div className="contract-conditions">
       <dt>Given</dt>
       <dd>{claim.assumptions.length ? <ol>{claim.assumptions.map((assumption, i) => <li key={i}>
        <span className="contract-number">Condition {number}.{i + 1}</span>{' '}{assumption}
       </li>)}</ol> : 'No Preconditions Reported'}</dd>
      </div>
      <div><dt>Expect</dt><dd className="contract-statement">{claim.statement}</dd></div>
      <div><dt>Checks</dt><dd>{checks || 'Not Reported'}</dd></div>
     </dl>
     <div className="contract-inspection">
      <details><summary>Exact Wording</summary><p>{claim.statement}</p>{claim.assumptions.length > 0 && <ul>{claim.assumptions.map((item, i) => <li key={i}>{item}</li>)}</ul>}</details>
      <details><summary>Evidence</summary>{claim.checks?.length ? <ul>{claim.checks.map(check => <li key={check.id}><strong>{check.kind} · {check.status}</strong> {check.detail}</li>)}</ul>
       : links ? <Link to={links.evidence}>Open Candidate Assurance</Link> : <p>Recorded evidence is on the task page, under Checks.</p>}</details>
     </div>
    </div>
   </details>;
  })}
 </div>;
}

export function ClaimIdentifiers({ claims }: { claims: ContractClaim[] }) {
 return <ul className="console-list">{claims.map(claim => <li key={claim.id}><code>{claim.id}</code>{claim.formal && <pre>{claim.formal}</pre>}</li>)}</ul>;
}
