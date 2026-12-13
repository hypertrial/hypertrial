import type { CasView } from '@hypertrial/contracts';
import type { Assumption, Claim, Example } from './audit-model';

export type CasChange = { text: string; claimIds: string[] };
type ExampleKind = Example['kind'];

// Each example kind's sentences: an added, a removed and a changed example of that kind.
const exampleWords: Record<ExampleKind, { added: string; removed: string; changed: string }> = {
  accepted: { added: 'now accepts', removed: 'no longer accepts', changed: 'changed what it accepts' },
  boundary: { added: 'now has an edge case', removed: 'no longer has an edge case', changed: 'changed its edge case' },
  forbidden: { added: 'now forbids', removed: 'no longer forbids', changed: 'changed what it forbids' },
};
const exampleKinds: ExampleKind[] = ['accepted', 'boundary', 'forbidden'];
const assumptionFieldLabels: Record<'text' | 'justification' | 'scope' | 'invalidatedWhen' | 'dependsOn', string> = {
  text: 'text',
  justification: 'justification',
  scope: 'scope',
  invalidatedWhen: 'when it is invalidated',
  dependsOn: 'dependencies',
};

// A comparison is advisory: only snapshots the user explicitly selects are compared. A claim is changed when its own
// content changed, or when it rests on an assumption that changed, directly or through the assumptions it depends on.
export function claimChanged(claim: Claim, prior?: CasView, cas?: CasView): boolean {
  if (!prior) return false;
  const old = prior.claims.find((item) => item.id === claim.id);
  if (!old || JSON.stringify(old) !== JSON.stringify(claim)) return true;
  if (!cas) return false;
  const changed = changedAssumptionIds(cas, prior);
  return [...dependencies(cas.assumptions, claim.assumptions)].some((id) => changed.has(id));
}

export function claimPriority(claim: Claim, cas: CasView, prior?: CasView): number {
  if (cas.held.some((item) => !item.resolution && item.affectedClaimIds.includes(claim.id))) return 0;
  if (claim.kind === 'unknown') return 1;
  if (claim.kind === 'inference') return 2;
  return claimChanged(claim, prior, cas) ? 3 : 4;
}

// What changed between a version and the one it is compared with: each change as one sentence, and the claims it affects,
// which are the claims it touches and every claim that depends on one of them through parent or depends_on, transitively.
export function casChanges(cas: CasView, prior: CasView): CasChange[] {
  const before = new Map(prior.claims.map((claim) => [claim.id, claim]));
  const now = new Map(cas.claims.map((claim) => [claim.id, claim]));
  const priorAssumptions = new Map(prior.assumptions.map((item) => [item.id, item]));
  const currentAssumptions = new Map(cas.assumptions.map((item) => [item.id, item]));
  const changes: CasChange[] = [];
  const add = (text: string, seeds: string[]) => changes.push({ text, claimIds: affected(cas, seeds) });

  for (const claim of cas.claims) {
    const old = before.get(claim.id);
    if (!old) continue;
    for (const kind of exampleKinds) {
      const was = old.examples.filter((example) => example.kind === kind);
      const is = claim.examples.filter((example) => example.kind === kind);
      const gone = was.filter((example) => !is.some((item) => sameExample(item, example)));
      const arrived = is.filter((example) => !was.some((item) => sameExample(item, example)));
      const words = exampleWords[kind];
      if (gone.length === 1 && arrived.length === 1) {
        add(`Claim ${claim.id} ${words.changed}: now ${exampleText(arrived[0])}, was ${exampleText(gone[0])}.`, [claim.id]);
        continue;
      }
      for (const example of arrived) add(`Claim ${claim.id} ${words.added}: ${exampleText(example)}.`, [claim.id]);
      for (const example of gone) add(`Claim ${claim.id} ${words.removed}: ${exampleText(example)}.`, [claim.id]);
    }
  }

  for (const id of changedAssumptionIds(cas, prior)) {
    const old = priorAssumptions.get(id);
    const item = currentAssumptions.get(id);
    const citing = citingClaims(cas, prior, reach(cas.assumptions, [id], (assumption) => assumption.dependsOn));
    if (!old && item) add(`Assumption ${id} was added, as version ${item.version}.`, citing);
    else if (old && !item) add(`Assumption ${id} was removed.`, citing);
    else if (old && item) {
      const fields = (Object.keys(assumptionFieldLabels) as (keyof typeof assumptionFieldLabels)[])
        .filter((key) => JSON.stringify(old[key]) !== JSON.stringify(item[key]))
        .map((key) => assumptionFieldLabels[key]);
      add(`Assumption ${id} changed from version ${old.version} to version ${item.version} (${fields.join(', ')}).`, citing);
    }
  }

  for (const claim of cas.claims) {
    const old = before.get(claim.id);
    if (!old) {
      add(`Claim ${claim.id} was added.`, [claim.id]);
      continue;
    }
    if (old.text !== claim.text) add(`Claim ${claim.id} changed its text.`, [claim.id]);
    for (const id of claim.assumptions.filter((item) => !old.assumptions.includes(item))) {
      add(`Claim ${claim.id} now cites assumption ${id}.`, [claim.id]);
    }
    for (const id of old.assumptions.filter((item) => !claim.assumptions.includes(item))) {
      add(`Claim ${claim.id} no longer cites assumption ${id}.`, [claim.id]);
    }
  }
  for (const old of prior.claims) {
    if (!now.has(old.id)) add(`Claim ${old.id} was removed.`, [old.id]);
  }
  return changes;
}

const sameExample = (left: Example, right: Example) =>
  JSON.stringify([left.kind, left.start, left.action, left.result]) === JSON.stringify([right.kind, right.start, right.action, right.result]);

const exampleText = (example: Example) => `${example.start} → ${example.action} → ${example.result}`;

const assumptionContent = (item: Assumption) =>
  JSON.stringify([item.text, item.justification, item.scope, item.invalidatedWhen, item.dependsOn]);

// The assumption IDs whose content differs between the versions, including those only one of them has.
function changedAssumptionIds(cas: CasView, prior: CasView): Set<string> {
  const before = new Map(prior.assumptions.map((item) => [item.id, item]));
  const now = new Map(cas.assumptions.map((item) => [item.id, item]));
  const ids = new Set([...before.keys(), ...now.keys()]);
  return new Set(
    [...ids].filter((id) => {
      const old = before.get(id);
      const item = now.get(id);
      return !old || !item || assumptionContent(old) !== assumptionContent(item);
    })
  );
}

// The named assumptions and every assumption they rest on, transitively.
function dependencies(assumptions: Assumption[], ids: string[]): Set<string> {
  const found = new Set<string>();
  const pending = [...ids];
  while (pending.length) {
    const id = pending.pop()!;
    if (found.has(id)) continue;
    found.add(id);
    pending.push(...(assumptions.find((item) => item.id === id)?.dependsOn ?? []));
  }
  return found;
}

// The IDs named, and every item whose links reach one of them, directly or through other items.
function reach<T extends { id: string }>(items: T[], ids: Iterable<string>, linksOf: (item: T) => string[]): Set<string> {
  const found = new Set(ids);
  let grew = true;
  while (grew) {
    grew = false;
    for (const item of items) {
      if (!found.has(item.id) && linksOf(item).some((link) => found.has(link))) {
        found.add(item.id);
        grew = true;
      }
    }
  }
  return found;
}

// The current claims that the seed claims touch: the seeds, and every claim that depends on one through parent or depends_on.
function affected(cas: CasView, seeds: Iterable<string>): string[] {
  const found = reach(cas.claims, seeds, (claim) => [...(claim.parent ? [claim.parent] : []), ...claim.dependsOn]);
  return cas.claims.map((claim) => claim.id).filter((id) => found.has(id));
}

// The current claims that cite one of the assumptions, in either version: a claim removed since is not listed.
function citingClaims(cas: CasView, prior: CasView, assumptionIds: Set<string>): string[] {
  const current = new Set(cas.claims.map((claim) => claim.id));
  const citing = [...cas.claims, ...prior.claims].filter((claim) => claim.assumptions.some((id) => assumptionIds.has(id)));
  return [...new Set(citing.map((claim) => claim.id))].filter((id) => current.has(id));
}
