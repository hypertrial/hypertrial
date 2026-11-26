import type { ContractCheckKind, ContractClaim, ContractSummary } from '@hypertrial/contracts';
import { readLocalGitBlob } from './git.js';

interface CommittedContract {
  claims?: { id?: unknown; title?: unknown; statement?: unknown; assumptions?: unknown }[];
  behavior?: { id?: unknown; claim?: unknown }[];
  formal?: { id?: unknown; claim?: unknown; engine?: unknown }[];
}

type ClaimPresentation = Pick<ContractClaim, 'statement' | 'assumptions' | 'title' | 'expectedOutcome' | 'plannedChecks' | 'plannedSignals'>;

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
    function addCheck(claimId: unknown, kind: ContractCheckKind, id: unknown) {
      const claim = typeof claimId === 'string' ? claims.get(claimId) : undefined;
      if (!claim) return;
      if (!claim.plannedChecks?.includes(kind)) (claim.plannedChecks ??= []).push(kind);
      if (typeof id === 'string' && id.length > 0 && id.length <= 256 && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(id)) (claim.plannedSignals ??= []).push({ id, kind });
    }
    if (Array.isArray(source.behavior)) for (const check of source.behavior) addCheck(check?.claim, 'behavior', check?.id);
    if (Array.isArray(source.formal)) for (const check of source.formal) {
      if (check?.engine === 'z3' || check?.engine === 'lean' || check?.engine === 'lean-comparator') addCheck(check.claim, check.engine, check.id);
    }
    try {
      const mappingRaw = await readLocalGitBlob(repo, `${base}:.mentat/project-contract-links.json`);
      if (Buffer.byteLength(mappingRaw) <= 256 * 1024) {
        const mapping = JSON.parse(mappingRaw);
        if (mapping?.schema_version === 1 && mapping.path === '.mentat/contract.json' && Array.isArray(mapping.claims) && mapping.claims.length <= 500) {
          const counts = new Map<string, number>();
          for (const item of mapping.claims) if (typeof item?.id === 'string') counts.set(item.id, (counts.get(item.id) ?? 0) + 1);
          const validText = (value: unknown): value is string => typeof value === 'string' && value.length > 0 && value.length <= 4096 && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(value);
          for (const item of mapping.claims) {
            const claim = typeof item?.id === 'string' ? claims.get(item.id) : undefined;
            const outcome = item?.expected_outcome;
            if (claim && counts.get(item.id) === 1 && validText(item.id) && validText(item.statement) &&
                Array.isArray(item.requirement_ids) && item.requirement_ids.length <= 500 && item.requirement_ids.every(validText) &&
                (item.gap === undefined || validText(item.gap)) && item.statement === claim.statement && Array.isArray(item.assumptions) &&
                item.assumptions.length === claim.assumptions.length && item.assumptions.every((v: unknown, i: number) => v === claim.assumptions[i]) &&
                typeof outcome === 'string' && outcome.trim().length > 0 && outcome.length <= 160 && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(outcome)) claim.expectedOutcome = outcome.trim();
          }
        }
      }
    } catch { /* Optional presentation metadata is independent of requirement links. */ }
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
      return { ...claim, ...(input.title ? { title: input.title } : {}), ...(input.expectedOutcome ? { expectedOutcome: input.expectedOutcome } : {}), ...(input.plannedChecks ? { plannedChecks: input.plannedChecks } : {}), ...(input.plannedSignals ? { plannedSignals: input.plannedSignals } : {}) };
    }),
  };
}
