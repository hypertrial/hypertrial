import type { CasView } from '@hypertrial/contracts';
import { describe, expect, it } from 'vitest';
import { approvalFailure, canApprove, claimRows, coverageEdit, coverageGroups, eventSentence, holdAction, nextClaimId, parseBudget, parseScope, parseSources, removeClaimEdit, resolveHeldEdit, statusSentence, updateClaimEdit, type Claim } from './audit-model';

const claim = (id: string, parent: string | null = null, text = `Claim ${id}`): Claim => ({
  id, parent, text, kind: 'observation', sources: [{ path: 'src/queue.py', lines: [1, 2] }], acceptance: [], dependsOn: [], assumptions: [],
});

describe('statusSentence', () => {
  it('says one plain sentence for each state, and the hold reason for a hold', () => {
    expect(statusSentence({ status: 'awaiting_cas_approval', holdReason: null })).toBe('The specification is ready for your approval.');
    expect(statusSentence({ status: 'awaiting_review', holdReason: null })).toBe('The draft report is ready for your review.');
    expect(statusSentence({ status: 'interrupted', holdReason: null })).toBe('The audit was interrupted. Resume it to continue.');
    expect(statusSentence({ status: 'held', holdReason: 'This step is not built yet' })).toBe('This step is not built yet.');
    expect(statusSentence({ status: 'held', holdReason: 'Dollar budget reached: $5.00 of $5.00 spent.' })).toBe('Dollar budget reached: $5.00 of $5.00 spent.');
  });
});

describe('holdAction', () => {
  it('raises the budget for a dollar, time, or round cap', () => {
    expect(holdAction('Dollar budget reached: $5.00 of $5.00 spent')).toBe('raise-budget');
    expect(holdAction('Wall-clock budget reached: 3601 of 3600 seconds used')).toBe('raise-budget');
    expect(holdAction('SCL round cap reached: 3 rounds used')).toBe('raise-budget');
  });
  it('edits the specification when the engine says editing is the way forward', () => {
    expect(holdAction('The proposed CAS amendment did not qualify: it changes no claim. Editing the CAS is the way forward: resuming would replay this same judgment.')).toBe('edit-specification');
  });
  it('starts a new audit for a scope the revision does not contain, and resumes otherwise', () => {
    expect(holdAction('Scope path is not in the pinned revision: docs/')).toBe('start-new-audit');
    expect(holdAction('Run stopped before it finished (process 42 is gone)')).toBe('resume');
    expect(holdAction(null)).toBe('resume');
  });
});

describe('eventSentence', () => {
  it('turns each journaled event into one plain line, and hides a step that did not move', () => {
    expect(eventSentence({ kind: 'created', note: '' })).toBe('Audit created.');
    expect(eventSentence({ kind: 'step', note: 'drafting_cas -> awaiting_cas_approval' })).toBe('Moved from drafting specification to awaiting approval.');
    expect(eventSentence({ kind: 'step', note: 'drafting_cas -> drafting_cas' })).toBeNull();
    expect(eventSentence({ kind: 'held', note: 'This step is not built yet' })).toBe('The audit was held. This step is not built yet.');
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
  it('parses a scope of path prefixes, where empty is the whole repository', () => {
    expect(parseScope('')).toEqual({ paths: [] });
    expect(parseScope('src/\nsrc\n tests/unit ')).toEqual({ paths: ['src', 'tests/unit'] });
    expect(parseScope('src/../etc').error).toMatch(/inside the repository/);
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
  it('says one way forward for each refusal', () => {
    expect(approvalFailure(409)).toMatch(/Check the specification again/);
    expect(approvalFailure(400)).toMatch(/expired\. Try again/);
    expect(approvalFailure(500)).toMatch(/Try again\.$/);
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
