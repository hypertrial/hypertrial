import { describe, expect, it } from 'vitest';
import type { CasView } from '@hypertrial/contracts';
import { claimChanged, claimPriority } from './claim-review-model';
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
const cas = { claims: [claim], held: [] } as unknown as CasView;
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
