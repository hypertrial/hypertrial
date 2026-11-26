import { useId } from 'react';
import { Link } from 'react-router-dom';
import type { ContractCheckKind, ContractClaim } from '@hypertrial/contracts';

const checkLabels: Record<ContractCheckKind, string> = {
 behavior: 'Behavior', z3: 'Z3 Model', lean: 'Lean', 'lean-comparator': 'Lean Comparator',
};

export default function ContractClaims({ claims, links }: {
 claims: ContractClaim[];
 links?: { evidence: string; scope: string };
}) {
 const group = useId();
 if (!claims.length) return <p className="contract-empty">No claims available.</p>;
 return <div className="contract-signals">
  <div className="contract-signal-labels" aria-hidden="true"><span>Claim</span><span>Planned Checks</span><span /></div>
  {claims.map((claim, index) => {
   const number = index + 1;
   const title = claim.title?.trim() || claim.statement;
   const planned = claim.plannedChecks?.filter(kind => Object.hasOwn(checkLabels, kind)).map(kind => checkLabels[kind]) ?? [];
   const checks = planned.join(' · ');
   return <details className="contract-signal" name={group} key={claim.id}>
    <summary className="contract-signal-row">
     <span className="contract-claim"><span className="contract-number">Claim {number}</span><span className="contract-claim-title">{title}</span></span>
     <span className="contract-checks"><span className="contract-sr-only">Planned Checks: </span>{checks || 'Not Reported'}</span>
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
       : links ? <Link to={links.evidence}>Open Candidate Assurance</Link> : <p>Recorded evidence is available in Assurance.</p>}</details>
      <details><summary>Technical</summary><p>Claim ID <code>{claim.id}</code></p>{claim.formal && <pre>{claim.formal}</pre>}
       {links && <a href={links.scope} onClick={() => { const scope = document.getElementById(links.scope.slice(1)); if (scope instanceof HTMLDetailsElement) scope.open = true; }}>Open Exact Scope</a>}</details>
     </div>
    </div>
   </details>;
  })}
 </div>;
}
