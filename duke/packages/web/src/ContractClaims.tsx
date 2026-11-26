import { useId } from 'react';
import type { ContractCheckKind, ContractClaim } from '@hypertrial/contracts';

const checkLabels: Record<ContractCheckKind, string> = { behavior: 'Behavior', z3: 'Z3 Model', lean: 'Lean', 'lean-comparator': 'Lean Comparator' };

export default function ContractClaims({ claims }: { claims: ContractClaim[] }) {
  const group = useId();
  if (!claims.length) return <p className="contract-empty">No claims available.</p>;
  return <div className="contract-signals">
    <div className="contract-signal-labels" aria-hidden="true"><span>Claim</span><span>Planned Checks</span><span /></div>
    {claims.map((claim, index) => {
      const number = index + 1;
      const title = typeof claim.title === 'string' && claim.title.trim() || claim.statement;
      const checks = Array.isArray(claim.plannedChecks)
        ? claim.plannedChecks.filter(kind => Object.hasOwn(checkLabels, kind)).map(kind => checkLabels[kind]).join(' · ')
        : '';
      return <details className="contract-signal" name={group} key={`${claim.id}-${index}`}>
        <summary className="contract-signal-row">
          <span className="contract-claim">
            <span className="contract-number">Claim {number}</span>
            <span className="contract-claim-title">{title}</span>
          </span>
          <span className="contract-checks"><span className="contract-sr-only">Planned Checks: </span>{checks || 'Not Reported'}</span>
          <span className="contract-chevron" aria-hidden="true">›</span>
        </summary>
        <div className="contract-signal-detail">
          <div className={claim.assumptions.length && checks ? 'contract-check-flow' : 'contract-check-flow incomplete'}>
            {claim.assumptions.length > 0 && <div className="contract-conditions">
              {claim.assumptions.map((assumption, i) => <p key={i}>
                <span className="contract-number">Condition {number}.{i + 1}</span>{' '}
                <span>{assumption}</span>
              </p>)}
            </div>}
            {checks && <div><span className="contract-detail-label">Verification</span>{checks}</div>}
            <div className="contract-statement"><span className="contract-detail-label">Expected</span>{claim.statement}</div>
          </div>
          {claim.formal && <div className="contract-formal"><span className="contract-detail-label">Formal Text</span><pre>{claim.formal}</pre></div>}
        </div>
      </details>;
    })}
  </div>;
}
