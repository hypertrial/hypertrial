import type { AuditListItem, CasView } from '@hypertrial/contracts';
import { describe, expect, it } from 'vitest';
import { auditStages, auditStatusText, auditTitle, auditTone, canApprove, canDeleteAudit, canResumeAudit, claimRows, costLine, countsSentence, coverageEdit, nextId, removeAssumptionEdit, setAssumptionEdit, coverageGroups, currentAgent, currentSentence, descendantIds, editFailure, editSentence, eventSentence, heldKindLabels, isActiveAudit, isEditedSpecification, isLiveAudit, nextClaimId, parseBudget, parseSources, removeClaimEdit, resolveHeldEdit, runningAuditOf, spendAcross, statusLabels, statusSentence, updateClaimEdit, type Claim } from './audit-model';

const claim = (id: string, parent: string | null = null, text = `Claim ${id}`): Claim => ({
  id, parent, text, kind: 'observation', sources: [{ path: 'src/queue.py', lines: [1, 2], basis: 'observation' }], examples: [], dependsOn: [], assumptions: [],
});

describe('costLine', () => {
  it('states dollars, model calls, runs and seconds in one line, with singular nouns for one and whole seconds', () => {
    expect(costLine({ dollars: 0.12, model_calls: 5, checker_runs: 3, seconds: 41 })).toBe('$0.12 · 5 model calls · 3 runs · 41 s');
    expect(costLine({ dollars: 0, model_calls: 1, checker_runs: 1, seconds: 0.4 })).toBe('$0.00 · 1 model call · 1 run · 0 s');
    expect(costLine({ dollars: 0.5, model_calls: 2.5, checker_runs: 0.5, seconds: 9.6 })).toBe('$0.50 · 2.5 model calls · 0.5 runs · 10 s');
  });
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
    const a1 = { id: 'a1', text: 'One consumer.', justification: 'The worker is the only reader.', scope: 'The queue.', invalidatedWhen: 'A second reader starts.', dependsOn: [] };
    expect(setAssumptionEdit(a1)).toEqual({ op: 'set_assumption', assumption: a1 });
    expect(removeAssumptionEdit('a1')).toEqual({ op: 'remove_assumption', id: 'a1' });
  });
  it('gives a new claim the next free cN identifier', () => {
    expect(nextClaimId([])).toBe('c1');
    expect(nextClaimId([claim('c1'), claim('c7'), claim('custom')])).toBe('c8');
    expect(nextId('a', [])).toBe('a1');
    expect(nextId('a', ['a1', 'a4', 'c9'])).toBe('a5');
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
    expect(editSentence({ op: 'set_assumption', assumption: { id: 'a1', text: 'One consumer.' } })).toBe('Set assumption a1: One consumer.');
    expect(editSentence({ op: 'remove_assumption', id: 'a1' })).toBe('Remove assumption a1');
  });
});

describe('audit lists', () => {
  const audit = (overrides: Partial<Pick<AuditListItem, 'status' | 'stoppedByUser' | 'holdAction' | 'spentDollars'>> = {}) =>
    ({ status: 'verifying', stoppedByUser: false, holdAction: 'none', spentDollars: 0, ...overrides }) as Pick<AuditListItem, 'status' | 'stoppedByUser' | 'holdAction' | 'spentDollars'>;

  it('lists running audits and audits that need a person, but not a stopped or finished one', () => {
    expect(isActiveAudit(audit({ status: 'drafting_cas' }))).toBe(true);
    expect(isActiveAudit(audit({ status: 'awaiting_cas_approval' }))).toBe(true);
    expect(isActiveAudit(audit({ status: 'awaiting_review' }))).toBe(true);
    expect(isActiveAudit(audit({ status: 'interrupted' }))).toBe(true);
    expect(isActiveAudit(audit({ status: 'held', holdAction: 'raise_budget' }))).toBe(true);
    expect(isActiveAudit(audit({ status: 'held', holdAction: 'resume', stoppedByUser: true }))).toBe(false);
    expect(isActiveAudit(audit({ status: 'published' }))).toBe(false);
    expect(isActiveAudit(audit({ status: 'incomplete' }))).toBe(false);
  });

  it('colours a status by what it asks for, and reads a stopped audit as Stopped', () => {
    expect(auditTone(audit({ status: 'verifying' }))).toBe('info');
    expect(auditTone(audit({ status: 'published' }))).toBe('success');
    expect(auditTone(audit({ status: 'awaiting_review' }))).toBe('attention');
    expect(auditTone(audit({ status: 'held', stoppedByUser: true }))).toBe('quiet');
    expect(auditStatusText(audit({ status: 'held', stoppedByUser: true }))).toBe('Stopped');
    expect(auditStatusText(audit({ status: 'awaiting_review' }))).toBe('Awaiting Review');
  });

  it('offers Resume for an interruption, a resumable hold, or a stop, and Delete only when the audit is neither published nor running', () => {
    expect(canResumeAudit(audit({ status: 'interrupted' }))).toBe(true);
    expect(canResumeAudit(audit({ status: 'held', holdAction: 'resume' }))).toBe(true);
    expect(canResumeAudit(audit({ status: 'held', holdAction: 'resume', stoppedByUser: true }))).toBe(true);
    expect(canResumeAudit(audit({ status: 'held', holdAction: 'raise_budget' }))).toBe(false);
    expect(canResumeAudit({ status: 'interrupted', holdAction: 'resume', stoppedByUser: false, preparing: 'Starting the runner' })).toBe(false);
    expect(canDeleteAudit(audit({ status: 'held' }))).toBe(true);
    expect(canDeleteAudit(audit({ status: 'verifying' }))).toBe(false);
    expect(canDeleteAudit(audit({ status: 'published' }))).toBe(false);
  });

  it('names an audit by project, number and revision', () => {
    expect(auditTitle('Clamp', { number: 7, revision: 'abcdef0123456789abcdef0123456789abcdef01' })).toBe('Clamp · Audit 7 · abcdef0');
  });

  it('says result counts in plain words, and adds model results only when there are some', () => {
    expect(countsSentence({ bugs: 2, established: 9, modelResults: 0, gaps: 1 })).toBe('2 Bugs · 9 Established · 1 Gap');
    expect(countsSentence({ bugs: 1, established: 0, modelResults: 3, gaps: 2 })).toBe('1 Bug · 0 Established · 2 Gaps · 3 Model Results');
  });

  it('totals spend across audits, with the audit count in the right form', () => {
    expect(spendAcross([{ spentDollars: 1.25 }, { spentDollars: 2 }])).toBe('$3.25 across 2 audits');
    expect(spendAcross([{ spentDollars: 0.5 }])).toBe('$0.50 across 1 audit');
    expect(spendAcross([])).toBe('$0.00 across 0 audits');
  });
});

describe('live audit', () => {
  const row = (overrides: Partial<AuditListItem> = {}) => ({
    id: 'audit-1', repo: '/work/clamp', revision: 'a'.repeat(40), status: 'verifying', holdReason: null, holdAction: 'none', model: 'claude-haiku-5-5',
    created: '2026-12-11T12:00:00+00:00', spentDollars: 0, stoppedByUser: false, projectId: 'p1', number: 1, ...overrides,
  }) as AuditListItem;

  it('finds the one audit that is running or being prepared, other than the one named', () => {
    const verifying = row({ id: 'a', status: 'verifying' });
    const preparing = row({ id: 'b', status: 'interrupted', holdAction: 'resume', preparing: 'Starting the runner' });
    expect(runningAuditOf([row({ id: 'c', status: 'awaiting_review' }), verifying])).toBe(verifying);
    expect(runningAuditOf([verifying, preparing], 'a')).toBe(preparing);
    expect(runningAuditOf([verifying], 'a')).toBeUndefined();
    expect(isLiveAudit(preparing)).toBe(true);
  });

  it('reads a preparing audit as Getting Ready, is not deletable, and is active in the sidebar', () => {
    const preparing = { status: 'interrupted' as const, holdAction: 'resume' as const, stoppedByUser: false, preparing: 'Starting the runner' };
    expect(auditStatusText(preparing)).toBe('Getting Ready');
    expect(auditTone(preparing)).toBe('info');
    expect(canDeleteAudit(preparing)).toBe(false);
    expect(isActiveAudit(preparing)).toBe(true);
  });

  it('marks the stage of a live audit as current, and the stages before it as done', () => {
    const detail = (overrides: Record<string, unknown>) => ({ status: 'drafting_cas', meter: { resumeFrom: null }, events: [], preparing: undefined, ...overrides }) as unknown as Parameters<typeof auditStages>[0];
    expect(auditStages(detail({ status: 'drafting_cas' }))).toEqual(['current', 'todo', 'todo', 'todo', 'todo', 'todo']);
    expect(auditStages(detail({ status: 'awaiting_review' }))).toEqual(['done', 'done', 'done', 'done', 'current', 'todo']);
    expect(auditStages(detail({ status: 'published' }))).toEqual(['done', 'done', 'done', 'done', 'done', 'done']);
  });

  it('marks the stage a stopped audit stopped at, from its resume point or its latest step, and none when that is unknown', () => {
    const detail = (overrides: Record<string, unknown>) => ({ status: 'held', meter: { resumeFrom: null }, events: [], preparing: undefined, ...overrides }) as unknown as Parameters<typeof auditStages>[0];
    expect(auditStages(detail({ meter: { resumeFrom: 'verifying' } }))).toEqual(['done', 'done', 'done', 'stopped', 'todo', 'todo']);
    expect(auditStages(detail({ status: 'interrupted', events: [{ kind: 'step', note: 'deriving_fas -> awaiting_review' }] }))).toEqual(['done', 'done', 'done', 'done', 'stopped', 'todo']);
    expect(auditStages(detail({ status: 'interrupted' }))).toEqual(['todo', 'todo', 'todo', 'todo', 'todo', 'todo']);
  });

  it('marks the stage an interrupted audit stopped at by the stored status it was interrupted in', () => {
    const detail = (resumeFrom: string) => ({ status: 'interrupted', meter: { resumeFrom }, events: [], preparing: undefined }) as unknown as Parameters<typeof auditStages>[0];
    expect(auditStages(detail('drafting_cas'))).toEqual(['stopped', 'todo', 'todo', 'todo', 'todo', 'todo']);
    expect(auditStages(detail('deriving_fas'))).toEqual(['done', 'done', 'stopped', 'todo', 'todo', 'todo']);
  });

  it('marks a preparing audit by where it resumes, as current rather than stopped', () => {
    expect(auditStages({ status: 'interrupted', meter: { resumeFrom: 'drafting_cas' }, events: [], preparing: 'Starting the runner' } as unknown as Parameters<typeof auditStages>[0])).toEqual(['current', 'todo', 'todo', 'todo', 'todo', 'todo']);
  });

  it('names the agent at work from its start, until its own call settles', () => {
    const start = { kind: 'agent.start', note: JSON.stringify({ call: 'a1', role: 'generator', task: 'cas.draft', reserve: 0.1 }) };
    const answered = { kind: 'agent.call', note: JSON.stringify({ call: 'a1', role: 'generator', task: 'cas.draft', cost: 0.02, status: 'succeeded' }) };
    expect(currentAgent([{ kind: 'created', note: '' }, start])).toBe('A generator is drafting the specification.');
    expect(currentAgent([start, answered])).toBeNull();
    expect(currentAgent([start, answered, { ...start, note: JSON.stringify({ role: 'discriminator', task: 'fas.qualify' }) }])).toBe('A discriminator is checking the obligations.');
  });

  it('names an agent while any overlapping call is open, and none once the run stops', () => {
    const start = (call: string) => ({ kind: 'agent.start', note: JSON.stringify({ call, role: 'generator', task: 'cas.draft' }) });
    const settled = (call: string) => ({ kind: 'agent.call', note: JSON.stringify({ call, role: 'generator', task: 'cas.draft' }) });
    expect(currentAgent([start('a'), start('b'), settled('b')])).toBe('A generator is drafting the specification.');
    expect(currentAgent([start('a'), start('b'), settled('b'), settled('a')])).toBeNull();
    expect(currentAgent([start('a'), { kind: 'held', note: '' }])).toBeNull();
  });

  it('says what is happening now: the preparation step first, then the agent, then the status', () => {
    const base = { status: 'drafting_cas' as const, holdAction: 'none' as const, events: [] };
    expect(currentSentence({ ...base, preparing: 'Building the Lean image' })).toBe('Getting This Mac Ready: Building the Lean image.');
    expect(currentSentence({ ...base, events: [{ at: '', kind: 'agent.start', record: '', note: JSON.stringify({ role: 'generator', task: 'cas.draft' }) }] })).toBe('A generator is drafting the specification.');
    expect(currentSentence(base)).toBe('Agents are drafting the specification.');
  });
});

describe('held kinds', () => {
  it('labels a dispute as Disputed', () => {
    expect(heldKindLabels.dispute).toBe('Disputed');
  });
});
