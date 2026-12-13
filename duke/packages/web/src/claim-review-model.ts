import type { CasView } from '@hypertrial/contracts';
import type { Claim } from './audit-model';

// A comparison is advisory: only snapshots the user explicitly selects are compared.
export function claimChanged(claim: Claim, prior?: CasView): boolean {
  if (!prior) return false;
  const old = prior.claims.find((item) => item.id === claim.id);
  return !old || JSON.stringify(old) !== JSON.stringify(claim);
}

export function claimPriority(claim: Claim, cas: CasView, prior?: CasView): number {
  if (cas.held.some((item) => !item.resolution && item.affectedClaimIds.includes(claim.id))) return 0;
  if (claim.kind === 'unknown') return 1;
  if (claim.kind === 'inference') return 2;
  return claimChanged(claim, prior) ? 3 : 4;
}
