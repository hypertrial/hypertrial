import type { ContractCheckKind, ContractClaim, ContractSummary } from '@hypertrial/contracts';
import { readLocalGitBlob } from './git.js';

interface CommittedContract {
  claims?: { id?: unknown; title?: unknown; statement?: unknown; assumptions?: unknown }[];
  behavior?: { claim?: unknown }[];
  formal?: { claim?: unknown; engine?: unknown }[];
}

type ClaimPresentation = Pick<ContractClaim, 'statement' | 'assumptions' | 'title' | 'plannedChecks'>;

export async function readContractPresentation(repo: string, base: string): Promise<Map<string, ClaimPresentation> | undefined> {
  if (!/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(base)) return;
  try {
    // This Git read is presentation-only. Mentat's inspection still owns scope and approval.
    const raw = await readLocalGitBlob(repo, `${base}:.mentat/contract.json`);
    const source = JSON.parse(raw) as CommittedContract | null;
    if (!Array.isArray(source?.claims)) return;
    const claims = new Map<string, ClaimPresentation>();
    for (const claim of source.claims) {
      if (typeof claim?.id !== 'string' || typeof claim.statement !== 'string') continue;
      const assumptions = claim.assumptions ?? [];
      if (!Array.isArray(assumptions) || !assumptions.every(item => typeof item === 'string')) continue;
      const title = typeof claim.title === 'string' && claim.title.length <= 256 && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(claim.title) ? claim.title.trim() : '';
      claims.set(claim.id, { statement: claim.statement, assumptions, ...(title ? { title } : {}) });
    }
    function addCheck(claimId: unknown, kind: ContractCheckKind) {
      const claim = typeof claimId === 'string' ? claims.get(claimId) : undefined;
      if (claim && !claim.plannedChecks?.includes(kind)) (claim.plannedChecks ??= []).push(kind);
    }
    if (Array.isArray(source.behavior)) for (const check of source.behavior) addCheck(check?.claim, 'behavior');
    if (Array.isArray(source.formal)) for (const check of source.formal) {
      if (check?.engine === 'z3' || check?.engine === 'lean' || check?.engine === 'lean-comparator') addCheck(check.claim, check.engine);
    }
    return claims;
  } catch {
    // A missing local presentation read leaves the authoritative claim text available.
  }
}

export function withContractPresentation(contract: ContractSummary, source: Map<string, ClaimPresentation> | undefined): ContractSummary {
  if (!source?.size) return contract;
  return {
    ...contract,
    claims: contract.claims.map(claim => {
      const input = source.get(claim.id);
      if (!input || input.statement !== claim.statement ||
          input.assumptions.length !== claim.assumptions.length ||
          !input.assumptions.every((assumption, index) => assumption === claim.assumptions[index])) return claim;
      return { ...claim, ...(input.title ? { title: input.title } : {}), ...(input.plannedChecks ? { plannedChecks: input.plannedChecks } : {}) };
    }),
  };
}
