import type { CasView } from '@hypertrial/contracts';
import { describe, expect, it } from 'vitest';
import { canApprove, claimRows, coverageEdit, coverageGroups, descendantIds, editFailure, editSentence, eventSentence, isEditedSpecification, nextClaimId, parseBudget, parseSources, removeClaimEdit, resolveHeldEdit, statusLabels, statusSentence, updateClaimEdit, type Claim } from './audit-model';

const claim = (id: string, parent: string | null = null, text = `Claim ${id}`): Claim => ({
  id, parent, text, kind: 'observation', sources: [{ path: 'src/queue.py', lines: [1, 2] }], acceptance: [], dependsOn: [], assumptions: [],
});

describe('statusSentence', () => {
  it('says one plain sentence for each state, and the hold sentence for the hold action', () => {
    expect(statusSentence({ status: 'awaiting_cas_approval', holdAction: 'none' })).toBe('The specification is ready for your approval.');
    expect(statusSentence({ status: 'awaiting_review', holdAction: 'none' })).toBe('The draft report is ready for your review.');
    expect(statusSentence({ status: 'published', holdAction: 'none' })).toBe('This report is published.');
    expect(statusSentence({ status: 'interrupted', holdAction: 'none' })).toBe('The audit was interrupted. Resume it to continue.');
    expect(statusSentence({ status: 'held', holdAction: 'raise_budget' })).toBe('The audit reached a limit in its budget. Raise the budget to continue.');
    expect(statusSentence({ status: 'held', holdAction: 'edit_specification' })).toBe('The audit needs a change to the specification before it can continue. Edit the specification.');
  });
  it('resumes a hold that needs only a resume, and says the plain sentence when no action is offered', () => {
    expect(statusSentence({ status: 'held', holdAction: 'resume' })).toBe('The audit stopped before it finished. Resume it to continue.');
    expect(statusSentence({ status: 'held', holdAction: 'none' })).toBe('The audit is on hold.');
  });
  it('labels each status in title case, for headings', () => {
    expect(statusLabels.drafting_cas).toBe('Drafting Specification');
    expect(statusLabels.awaiting_review).toBe('Awaiting Review');
  });
});

describe('edited specification', () => {
  const cas = { qualification: { status: 'unqualified', notes: '' } } as unknown as CasView;
  it('is a drafting audit with no live run that has a specification', () => {
    expect(isEditedSpecification({ status: 'drafting_cas', meter: { running: null } } as never, cas)).toBe(true);
    expect(isEditedSpecification({ status: 'drafting_cas', meter: { running: { pid: 1, since: 'x' } } } as never, cas)).toBe(false);
    expect(isEditedSpecification({ status: 'drafting_cas', meter: { running: null } } as never, undefined)).toBe(false);
    expect(isEditedSpecification({ status: 'awaiting_cas_approval', meter: { running: null } } as never, cas)).toBe(false);
    expect(isEditedSpecification({ status: 'drafting_cas', meter: { running: null } } as never, { ...cas, qualification: { status: 'qualified', notes: '' } } as unknown as CasView)).toBe(true);
  });
});

describe('eventSentence', () => {
  it('turns each journaled event into one plain line, and hides a step that did not move', () => {
    expect(eventSentence({ kind: 'created', note: '' })).toBe('Audit created.');
    expect(eventSentence({ kind: 'step', note: 'drafting_cas -> awaiting_cas_approval' })).toBe('Moved from drafting specification to awaiting approval.');
    expect(eventSentence({ kind: 'step', note: 'drafting_cas -> drafting_cas' })).toBeNull();
    expect(eventSentence({ kind: 'held', note: 'This step is not built yet' })).toBe('The audit was held.');
    expect(eventSentence({ kind: 'cas.edit', note: 'CAS version 2' })).toBe('Specification changed to version 2.');
    expect(eventSentence({ kind: 'approved', note: '' })).toBe('Specification approved.');
    expect(eventSentence({ kind: 'journal.torn', note: '' })).toBe('A torn journal line was ignored.');
    expect(eventSentence({ kind: 'agent.start', note: '' })).toBeNull();
  });
  it('names the agent and the cost of an agent call from its note', () => {
    const note = JSON.stringify({ role: 'generator', task: 'cas.draft', cost: 0.03, status: 'succeeded' });
    expect(eventSentence({ kind: 'agent.call', note })).toBe('Generator drafted the specification ($0.03).');
    const rejected = JSON.stringify({ role: 'discriminator', task: 'cas.qualify', cost: 0, status: 'rejected' });
    expect(eventSentence({ kind: 'agent.call', note: rejected })).toBe('Discriminator checked the specification ($0.00), and the answer was not accepted.');
    expect(eventSentence({ kind: 'agent.call', note: 'not json' })).toBe('An agent call was recorded.');
  });
});

describe('claimRows', () => {
  it('lists each child under its parent, one level deeper', () => {
    const rows = claimRows([claim('c1'), claim('c2', 'c1'), claim('c3'), claim('c4', 'c2')]);
    expect(rows.map(row => [row.claim.id, row.depth])).toEqual([['c1', 0], ['c2', 1], ['c4', 2], ['c3', 0]]);
  });
  it('treats a claim with a missing parent as a root, and lists a cycle once', () => {
    const rows = claimRows([claim('a', 'missing'), claim('b', 'c'), claim('c', 'b')]);
    expect(rows.map(row => row.claim.id)).toEqual(['a', 'b', 'c']);
  });
});

describe('coverageGroups', () => {
  it('groups paths by status, sorted by path', () => {
    const groups = coverageGroups({
      'src/queue.py': { status: 'mapped', claimIds: ['c1'] },
      'docs/readme.md': { status: 'out_of_scope', claimIds: [] },
      'src/app.py': { status: 'unresolved', claimIds: [] },
      'src/a.py': { status: 'mapped', claimIds: ['c2'] },
    });
    expect(groups.mapped.map(row => row.path)).toEqual(['src/a.py', 'src/queue.py']);
    expect(groups.unresolved.map(row => row.path)).toEqual(['src/app.py']);
    expect(groups.out_of_scope.map(row => row.path)).toEqual(['docs/readme.md']);
  });
});

describe('edit construction', () => {
  it('builds the wire edits the engine reads', () => {
    const c1 = claim('c1');
    expect(updateClaimEdit({ ...c1, text: 'Queue entries are ordered by arrival.' })).toEqual({ op: 'update_claim', claim: { ...c1, text: 'Queue entries are ordered by arrival.' } });
    expect(removeClaimEdit('c1')).toEqual({ op: 'remove_claim', id: 'c1', mergedInto: [] });
    expect(coverageEdit('src/queue.py', 'mapped', ['c1'])).toEqual({ op: 'set_coverage', path: 'src/queue.py', status: 'mapped', claimIds: ['c1'] });
    expect(resolveHeldEdit(0, 'Arrival order is intended.')).toEqual({ op: 'resolve_held', index: 0, resolution: 'Arrival order is intended.' });
  });
  it('gives a new claim the next free cN identifier', () => {
    expect(nextClaimId([])).toBe('c1');
    expect(nextClaimId([claim('c1'), claim('c7'), claim('custom')])).toBe('c8');
  });
  it('parses sources as path or path:first-last, and refuses paths outside the repository', () => {
    expect(parseSources('src/queue.py:3-9\nsrc/app.py')).toEqual({ sources: [{ path: 'src/queue.py', lines: [3, 9] }, { path: 'src/app.py', lines: null }] });
    expect(parseSources('src/queue.py:9-3').error).toMatch(/Lines must start/);
    expect(parseSources('../secret.py').error).toMatch(/inside the repository/);
    expect(parseSources('/etc/passwd').error).toMatch(/inside the repository/);
  });
});

describe('approval', () => {
  it('is available only for a qualified, unapproved, current specification awaiting approval', () => {
    const cas = { qualification: { status: 'qualified', notes: '' }, stale: false, approved: false } as unknown as CasView;
    expect(canApprove({ status: 'awaiting_cas_approval' }, cas)).toBe(true);
    expect(canApprove({ status: 'awaiting_cas_approval' }, { ...cas, qualification: { status: 'unqualified', notes: '' } } as unknown as CasView)).toBe(false);
    expect(canApprove({ status: 'held' }, cas)).toBe(false);
    expect(canApprove({ status: 'awaiting_cas_approval' }, undefined)).toBe(false);
  });
  it('says what changed when an edit is refused against an old version, without engine text', () => {
    expect(editFailure(409)).toBe('This specification changed and was reloaded. Review it, then edit again.');
    expect(editFailure(400)).toBe('The edit did not save. Check the entries and try again.');
  });
});

describe('descendantIds', () => {
  it('returns a claim and every claim beneath it, but not its siblings', () => {
    const tree = [
      { id: 'c1', parent: null }, { id: 'c2', parent: 'c1' }, { id: 'c3', parent: 'c2' }, { id: 'c4', parent: null }, { id: 'c5', parent: 'c4' },
    ] as Claim[];
    expect([...descendantIds(tree, 'c1')].sort()).toEqual(['c1', 'c2', 'c3']);
    expect([...descendantIds(tree, 'c3')]).toEqual(['c3']);
  });
});

describe('parseBudget', () => {
  const form = { dollars: '10', wallClockSeconds: '3600', sclRounds: '6', ivlRounds: '6' };
  it('accepts a budget the engine can use, and refuses one below the spend', () => {
    expect(parseBudget(form)).toEqual({ budget: { dollars: 10, wallClockSeconds: 3600, sclRounds: 6, ivlRounds: 6 } });
    expect(parseBudget({ ...form, dollars: '5' }, 5).error).toMatch(/above the \$5\.00 already spent/);
    expect(parseBudget({ ...form, sclRounds: '1.5' }).error).toMatch(/whole number/);
    expect(parseBudget({ ...form, wallClockSeconds: '0' }).error).toMatch(/time limit/);
  });
});

describe('editSentence', () => {
  it('says each proposed edit in plain words', () => {
    expect(editSentence({ op: 'add_claim', claim: { id: 'c3', text: 'Items are kept.' } })).toBe('Add claim c3: Items are kept.');
    expect(editSentence({ op: 'remove_claim', id: 'c2', mergedInto: [] })).toBe('Remove claim c2');
    expect(editSentence({ op: 'set_coverage', path: 'src/queue.py', status: 'mapped', claimIds: ['c1'] })).toBe('Set the coverage of src/queue.py to mapped');
    expect(editSentence({ op: 'resolve_held', index: 0, resolution: 'Yes.' })).toBe('Resolve held item 1: Yes.');
  });
});
