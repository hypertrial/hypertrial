import { describe, expect, it } from 'vitest';
import type { CasView } from '@hypertrial/contracts';
import { casChanges, claimChanged, claimPriority } from './claim-review-model';
import type { Claim } from './audit-model';

const claim: Claim = {
  id: 'c1',
  parent: null,
  text: 'Original',
  kind: 'observation',
  sources: [],
  examples: [],
  dependsOn: [],
  assumptions: [],
};
const cas = { claims: [claim], held: [], assumptions: [] } as unknown as CasView;
describe('claim review comparison', () => {
  it('only marks new or changed claims with an explicitly selected snapshot', () => {
    expect(claimChanged(claim)).toBe(false);
    expect(claimChanged(claim, cas)).toBe(false);
    expect(claimChanged({ ...claim, assumptions: ['limit'] }, cas)).toBe(true);
    expect(claimChanged({ ...claim, id: 'c2' }, cas)).toBe(true);
  });
  it('prioritizes open intent, unknowns, inferences and changes', () => {
    const open = { index: 0, kind: 'question', question: 'Why?', consequence: 'The order changes.', material: true, example: null, affectedClaimIds: ['c1'], resolution: null, assumptions: [], sources: [] };
    const held = { ...cas, held: [open] } as unknown as CasView;
    expect(claimPriority(claim, held)).toBe(0);
    expect(claimPriority({ ...claim, kind: 'unknown' }, cas)).toBe(1);
    expect(claimPriority({ ...claim, kind: 'inference' }, cas)).toBe(2);
    expect(claimPriority({ ...claim, text: 'Changed' }, cas, cas)).toBe(3);
    expect(claimPriority(claim, cas, cas)).toBe(4);
  });
});

const example = (kind: 'accepted' | 'boundary' | 'forbidden', result: string) => ({ kind, start: 'Queue holds A', action: 'Dequeue', result });
const claimOf = (id: string, overrides: Record<string, unknown> = {}) => ({ id, parent: null, text: `Claim ${id}.`, kind: 'observation', sources: [], examples: [], dependsOn: [], assumptions: [], ...overrides }) as unknown as Claim;
const assumptionOf = (id: string, overrides: Record<string, unknown> = {}) => ({ id, version: 1, text: `Assumption ${id}.`, justification: 'The sources show it.', scope: 'The queue.', invalidatedWhen: 'A second reader starts.', dependsOn: [], ...overrides });
const viewOf = (claims: Claim[], assumptions: unknown[] = []) => ({ claims, assumptions, held: [] }) as unknown as CasView;

describe('what changed between two versions', () => {
  it('reports no change as an empty list', () => {
    const version = viewOf([claimOf('c1', { examples: [example('accepted', 'A')] })], [assumptionOf('a1')]);
    expect(casChanges(version, version)).toEqual([]);
  });
  it('states a changed accepted example as one change under its claim, with what it was', () => {
    const before = viewOf([claimOf('c1', { examples: [example('accepted', 'A is returned')] })]);
    const after = viewOf([claimOf('c1', { examples: [example('accepted', 'B is returned')] })]);
    expect(casChanges(after, before)).toEqual([
      { text: 'Claim c1 changed what it accepts: now Queue holds A → Dequeue → B is returned, was Queue holds A → Dequeue → A is returned.', claimIds: ['c1'] },
    ]);
  });
  it('states added and removed boundary and forbidden examples as added and removed', () => {
    const before = viewOf([claimOf('c1', { examples: [example('accepted', 'A'), example('forbidden', 'B'), example('boundary', 'C')] })]);
    const after = viewOf([claimOf('c1', { examples: [example('accepted', 'A'), example('boundary', 'C'), example('forbidden', 'D')] })]);
    expect(casChanges(after, before).map((change) => change.text)).toEqual([
      'Claim c1 changed what it forbids: now Queue holds A → Dequeue → D, was Queue holds A → Dequeue → B.',
    ]);
    const added = viewOf([claimOf('c1', { examples: [example('accepted', 'A'), example('forbidden', 'B')] })]);
    const grown = viewOf([claimOf('c1', { examples: [example('accepted', 'A'), example('forbidden', 'B'), example('boundary', 'C')] })]);
    expect(casChanges(grown, added).map((change) => change.text)).toEqual([
      'Claim c1 now has an edge case: Queue holds A → Dequeue → C.',
    ]);
    expect(casChanges(added, grown).map((change) => change.text)).toEqual([
      'Claim c1 no longer has an edge case: Queue holds A → Dequeue → C.',
    ]);
  });
  it('treats two forbidden examples that replace one as added and removed, not as a change', () => {
    const before = viewOf([claimOf('c1', { examples: [example('forbidden', 'B')] })]);
    const after = viewOf([claimOf('c1', { examples: [example('forbidden', 'C'), example('forbidden', 'D')] })]);
    expect(casChanges(after, before).map((change) => change.text)).toEqual([
      'Claim c1 now forbids: Queue holds A → Dequeue → C.',
      'Claim c1 now forbids: Queue holds A → Dequeue → D.',
      'Claim c1 no longer forbids: Queue holds A → Dequeue → B.',
    ]);
  });
  it('states a changed assumption with its old and new versions, and names the claims that cite it', () => {
    const before = viewOf([claimOf('c1'), claimOf('c2', { assumptions: ['a1'] })], [assumptionOf('a1')]);
    const after = viewOf([claimOf('c1'), claimOf('c2', { assumptions: ['a1'] })], [assumptionOf('a1', { version: 2, text: 'Two consumers.', scope: 'The shared queue.' })]);
    expect(casChanges(after, before)).toEqual([
      { text: 'Assumption a1 changed from version 1 to version 2 (text, scope).', claimIds: ['c2'] },
    ]);
  });
  it('names the claims that cite an assumption through the assumptions that depend on it, transitively', () => {
    const claims = [claimOf('c1', { assumptions: ['a3'] }), claimOf('c2', { assumptions: ['a1'] }), claimOf('c3', { assumptions: ['a2'] })];
    const assumptions = [assumptionOf('a1'), assumptionOf('a2', { dependsOn: ['a1'] }), assumptionOf('a3', { dependsOn: ['a2'] })];
    const before = viewOf(claims, assumptions);
    const after = viewOf(claims, assumptions.map((item) => (item.id === 'a1' ? { ...item, version: 2, invalidatedWhen: 'Two readers start.' } : item)));
    expect(casChanges(after, before)).toEqual([
      { text: 'Assumption a1 changed from version 1 to version 2 (when it is invalidated).', claimIds: ['c1', 'c2', 'c3'] },
    ]);
  });
  it('states an assumption that was added or removed, and a claim that started or stopped citing one', () => {
    const before = viewOf([claimOf('c1', { assumptions: ['a1'] }), claimOf('c2')], [assumptionOf('a1')]);
    const after = viewOf([claimOf('c1', { assumptions: [] }), claimOf('c2', { assumptions: ['a2'] })], [assumptionOf('a2')]);
    // A removed assumption names the claims that cited it in the prior version, here c1.
    expect(casChanges(after, before)).toEqual([
      { text: 'Assumption a1 was removed.', claimIds: ['c1'] },
      { text: 'Assumption a2 was added, as version 1.', claimIds: ['c2'] },
      { text: 'Claim c1 no longer cites assumption a1.', claimIds: ['c1'] },
      { text: 'Claim c2 now cites assumption a2.', claimIds: ['c2'] },
    ]);
  });
  it('states added claims, removed claims and changed text, and names the claims that depend on a changed one', () => {
    const before = viewOf([claimOf('c1'), claimOf('c2', { parent: 'c1' }), claimOf('c3', { dependsOn: ['c2'] }), claimOf('c5')]);
    const after = viewOf([claimOf('c1', { text: 'Queue entries are ordered.' }), claimOf('c2', { parent: 'c1' }), claimOf('c3', { dependsOn: ['c2'] }), claimOf('c4')]);
    expect(casChanges(after, before)).toEqual([
      { text: 'Claim c1 changed its text.', claimIds: ['c1', 'c2', 'c3'] },
      { text: 'Claim c4 was added.', claimIds: ['c4'] },
      { text: 'Claim c5 was removed.', claimIds: [] },
    ]);
  });
  it('names the claims that depend on a claim whose example changed', () => {
    const before = viewOf([claimOf('c1', { examples: [example('accepted', 'A')] }), claimOf('c2', { parent: 'c1' })]);
    const after = viewOf([claimOf('c1', { examples: [example('accepted', 'B')] }), claimOf('c2', { parent: 'c1' })]);
    expect(casChanges(after, before).map((change) => change.claimIds)).toEqual([['c1', 'c2']]);
  });
});

describe('claim comparison with assumptions', () => {
  it('treats a claim that cites a changed assumption through its dependencies as changed', () => {
    const assumptions = [assumptionOf('a1'), assumptionOf('a2', { dependsOn: ['a1'] })];
    const before = viewOf([claimOf('c1', { assumptions: ['a2'] }), claimOf('c2', { assumptions: ['a2'] })], assumptions);
    const after = viewOf(
      [claimOf('c1', { assumptions: ['a2'] }), claimOf('c2', { assumptions: ['a2'] })],
      [assumptionOf('a1', { text: 'Two consumers.' }), assumptionOf('a2', { dependsOn: ['a1'] })]
    );
    expect(claimChanged(after.claims[0], before, after)).toBe(true);
    expect(claimChanged(after.claims[1], before)).toBe(false);
  });
  it('does not treat a claim as changed by an assumption it does not rest on', () => {
    const before = viewOf([claimOf('c1')], [assumptionOf('a1')]);
    const after = viewOf([claimOf('c1')], [assumptionOf('a1', { text: 'Two consumers.' })]);
    expect(claimChanged(after.claims[0], before, after)).toBe(false);
  });
});
