import { describe, expect, it } from 'vitest';
import { deriveNeeds, type AuditReads, type NeedsInput, type ProjectReads, type ScopeRead } from '../../packages/server/src/needs.js';

const T = '2026-12-10T00:00:00.000Z';
const BASE = 'a'.repeat(40);
const DIGEST = 'd'.repeat(64);

const project = (id: string, contract: object = { status: 'approved', claims: [] }) => ({ id, name: `Repo ${id}`, path: `/repos/${id}`, branch: 'main', baseRevision: BASE, createdAt: T, contract }) as NeedsInput['projects'][number];
// A candidate whose evidence is current for it: the same fields canReviewAcceptance reads.
const ready = (extra: object = {}) => ({ status: 'pass', runId: 'run', revision: BASE, eligible: true, accepted: false, freshness: 'current', claims: [], ...extra });
const task = (id: string, projectId: string, extra: object = {}) => ({ id, projectId, title: `Task ${id}`, goal: 'goal', model: 'm', effort: 'e', status: 'review', createdAt: T, updatedAt: T, baseRevision: BASE, candidateRevision: BASE, assurance: ready({ eligible: false }), ...extra }) as NeedsInput['tasks'][number];
const scope = (extra: object = {}): ScopeRead => ({ status: 'saved', approval: { status: 'needs-approval', subjectDigest: DIGEST }, dryRun: { status: 'done', record: { subjectDigest: DIGEST, checks: [{ status: 'passed' }, { status: 'passed' }] } }, running: {}, changes: { draft: null, approved: null }, manifest: { obligations: [{}, {}, {}, {}, {}] }, ...extra }) as unknown as ScopeRead;
const rule = (obligationId: string, status: string, decision = 'approve') => ({ obligationId, status, decision });
const run = (auditId: string, n: number, status: string, rules: object[] = []) => ({ auditId, run: n, againOf: null, status, passed: false, rules });
const campaign = (runs: object[], extra: object = {}) => ({ campaignId: DIGEST, cap: 3, runs, stop: null, again: { allowed: false, from: null }, ...extra });
const approved = (runs: object[], extra: object = {}): AuditReads => ({ copy: true, scope: scope({ status: 'saved', approval: { status: 'approved', subjectDigest: DIGEST } }), audits: [], campaign: campaign(runs, extra) as never, result: { auditId: 'r2', questions: [] } as never });
const empty: NeedsInput = { projects: [], tasks: [], requests: [], unknownDecisions: [], readiness: [], reads: {} };

describe('deriveNeeds', () => {
  it('names each audit step from the scope, campaign, and results', () => {
    const steps: [string, AuditReads, string][] = [
      ['copy', { copy: false }, 'copy'],
      ['rules', { copy: true, scope: scope({ status: 'empty' }), audits: [] }, 'rules'],
      ['trial-run', { copy: true, scope: scope({ dryRun: { status: 'none' } }), audits: [] }, 'trial-run'],
      ['approve', { copy: true, scope: scope(), audits: [] }, 'approve'],
      ['run', approved([]), 'run'],
      ['running', approved([run('r1', 1, 'running')]), 'running'],
      ['results', approved([run('r1', 1, 'completed', [rule('o1', 'pass', 'none')])]), 'results'],
      ['done after a stop', approved([run('r1', 1, 'completed', [rule('o1', 'pass')])], { stop: { reason: 'all_pass' } }), 'done'],
      ['results after a stop while a rule is undecided', approved([run('r1', 1, 'completed', [rule('o1', 'pass', 'none')])], { stop: { reason: 'all_pass' } }), 'results'],
      ['results while a rule is left unresolved', approved([run('r1', 1, 'completed', [rule('o1', 'fail', 'unresolved')])], { stop: { reason: 'all_pass' } }), 'results'],
      ['results while Run Again is allowed', approved([run('r1', 1, 'completed', [rule('o1', 'pass')])], { again: { allowed: true, from: 'r1' } }), 'results'],
      ['done when everything is decided', approved([run('r1', 1, 'completed', [rule('o1', 'pass')])]), 'done'],
    ];
    for (const [, audit, step] of steps) {
      const output = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { audit } } });
      expect(output.audit).toEqual({ p: step });
    }
  });

  it('omits a project from audit and skips its audit items when the audit read failed', () => {
    const output = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { autonomy: undefined } } });
    expect(output.audit).toEqual({});
    expect(output.items.some(item => item.kind === 'review-results' || item.kind === 'approve-scope')).toBe(false);
  });

  it('derives approve-scope and review-results with counts', () => {
    const scopeItem = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { audit: { copy: true, scope: scope(), audits: [] } } } }).items;
    expect(scopeItem).toEqual([expect.objectContaining({ kind: 'approve-scope', projectId: 'p', view: 'audit', step: 'rules', action: 'Review', detail: '5 rules · trial run passed 2 of 2' })]);
    const review = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { audit: approved([run('r1', 1, 'completed', [rule('o1', 'pass'), rule('o2', 'violation', 'none'), rule('o3', 'incomplete')])], {}) } } }).items;
    expect(review).toEqual([expect.objectContaining({ kind: 'review-results', view: 'audit', step: 'results', detail: '1 passed · 1 violation · 1 could not finish · 0 questions' })]);
  });

  it('counts an answer given on an earlier run as unanswered for the latest run', () => {
    const audit = approved([run('r1', 1, 'completed', [rule('o1', 'pass')])], {});
    (audit as { result: unknown }).result = { auditId: 'r1', questions: [{ questionId: 'Q-0000000001', answer: { status: 'answered', auditId: 'old' } }] };
    const items = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { audit } } }).items;
    expect(items).toEqual([expect.objectContaining({ kind: 'review-results', detail: '1 passed · 0 violations · 0 could not finish · 1 question' })]);
  });

  it('asks for rules only when they need approval, never when unconfigured', () => {
    const items = deriveNeeds({ ...empty, projects: [project('a', { status: 'needs-approval', claims: [] }), project('b', { status: 'unconfigured', claims: [] })] }).items;
    expect(items.map(item => [item.kind, item.projectId, item.view])).toEqual([['approve-rules', 'a', 'contract']]);
  });

  it('answers pending requests and flags tasks with failed checks, interruptions, and acceptance', () => {
    const input: NeedsInput = {
      ...empty,
      projects: [project('p')],
      tasks: [
        task('t1', 'p', { status: 'waiting' }),
        task('t2', 'p', { status: 'interrupted' }),
        task('t3', 'p', { assurance: { status: 'fail', eligible: false, accepted: false, freshness: 'current', claims: [] } }),
        task('t4', 'p', { assurance: ready({ eligible: true, claims: [{ id: 'c', statement: 's', assumptions: [], checks: [{ id: 'k', kind: 'z3', status: 'incomplete', detail: '' }] }] }) }),
        task('t5', 'p', { archived: true, status: 'failed' }),
      ],
      requests: [{ id: 'q1', taskId: 't1', title: 'Allow a command', detail: '', status: 'pending', kind: 'command' }, { id: 'q2', taskId: 't1', title: 'Old', detail: '', status: 'approved', kind: 'command' }],
    };
    expect(deriveNeeds(input).items.map(item => [item.kind, item.taskId, item.view, item.action])).toEqual([
      ['agent-question', 't1', 'operations', 'Answer'],
      ['task-interrupted', 't2', 'operations', 'Inspect'],
      ['accept-change', 't4', 'assurance', 'Review'],
      ['checks-failed', 't3', 'assurance', 'Inspect'],
      ['checks-failed', 't4', 'assurance', 'Inspect'],
    ]);
  });

  it('orders items by kind, then project, then task', () => {
    const input: NeedsInput = {
      ...empty,
      projects: [project('p1', { status: 'needs-approval', claims: [] }), project('p2', { status: 'needs-approval', claims: [] })],
      tasks: [task('t2', 'p2', { status: 'interrupted' }), task('t1', 'p1', { status: 'interrupted' }), task('t3', 'p1', { assurance: ready({ eligible: true }) })],
      readiness: [{ id: 'codex', label: 'Codex', status: 'missing', detail: 'Sign in.' }],
      unknownDecisions: [{ requestId: 'u1', kind: 'contract.approval', projectId: 'p2' }],
      requests: [{ id: 'q', taskId: 't2', title: 'Ask', detail: '', status: 'pending', kind: 'question' } as never],
    };
    expect(deriveNeeds(input).items.map(item => item.id)).toEqual([
      'agent-question:t2:q',
      'decision-unconfirmed:u1',
      'task-interrupted:t1',
      'task-interrupted:t2',
      'accept-change:t3',
      'approve-rules:p1',
      'setup:codex',
    ]);
  });

  it('names each unconfirmed decision by what it covers, and leaves out setup checks that are ready or unknown', () => {
    const input: NeedsInput = {
      ...empty,
      projects: [project('p')],
      unknownDecisions: [
        { requestId: 'a', kind: 'scope.approval', projectId: 'p' },
        { requestId: 'b', kind: 'rule.decision', projectId: 'p' },
        { requestId: 'c', kind: 'review', projectId: 'p', taskId: 't' },
      ],
      readiness: [
        { id: 'runner', label: 'Runner', status: 'ready', detail: '' },
        { id: 'claude', label: 'Claude', status: 'unknown', detail: '' },
        { id: 'mentat', label: 'Mentat Bridge', status: 'error', detail: 'Refused.' },
      ],
    };
    const items = deriveNeeds(input).items;
    expect(items.filter(item => item.kind === 'decision-unconfirmed').map(item => [item.view, item.step, item.action])).toEqual([['audit', 'rules', 'Check'], ['audit', 'results', 'Check'], ['assurance', undefined, 'Check']]);
    expect(items.filter(item => item.kind === 'setup')).toEqual([expect.objectContaining({ id: 'setup:mentat', title: 'Mentat Bridge', action: 'Open Settings' })]);
    expect(items.find(item => item.kind === 'setup')).not.toHaveProperty('projectId');
  });

  it('flags a stopped autonomy session, a stopped blind test, and a stopped newest audit', () => {
    const reads: ProjectReads = {
      audit: { copy: true, scope: scope({ status: 'saved', approval: { status: 'approved', subjectDigest: DIGEST } }), audits: [{ auditId: 'old', status: 'completed', createdAt: '2026-12-01T00:00:00.000Z' }, { auditId: 'new', status: 'failed', createdAt: '2026-12-09T00:00:00.000Z' }] as never, campaign: campaign([]) as never },
      autonomy: { sessions: [{ sessionId: 's1', status: 'paused', createdAt: T }] } as never,
      cohorts: { cohorts: [{ cohortId: 'c1', status: 'stopped', createdAt: T, cases: 2 }] } as never,
    };
    const items = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: reads } }).items;
    expect(items.map(item => [item.kind, item.view, item.step])).toEqual([['audit-stopped', 'audit', 'run'], ['autonomy-blocked', 'autonomy', undefined], ['blind-test-stopped', 'cohort', undefined]]);
  });

  it('raises review-results after a stop while a rule is undecided or a question is unanswered', () => {
    const undecided = approved([run('r1', 1, 'completed', [rule('o1', 'pass', 'none')])], { stop: { reason: 'all_pass' } });
    const unanswered = approved([run('r1', 1, 'completed', [rule('o1', 'pass')])], { stop: { reason: 'all_pass' } });
    (unanswered as { result: unknown }).result = { auditId: 'r1', questions: [{ questionId: 'Q-0000000001', answer: { status: 'open' } }] };
    for (const audit of [undecided, unanswered]) {
      const items = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { audit } } }).items;
      expect(items.map(item => [item.kind, item.view, item.step])).toEqual([['review-results', 'audit', 'results']]);
    }
  });

  it('keeps the audit step and the stopped-audit item when the campaign read failed', () => {
    const audit: AuditReads = { copy: true, scope: scope({ status: 'saved', approval: { status: 'approved', subjectDigest: DIGEST } }), audits: [{ auditId: 'a', status: 'failed', createdAt: T }] as never, unread: true };
    const output = deriveNeeds({ ...empty, projects: [project('p')], reads: { p: { audit, unavailable: true } } });
    expect(output.audit).toEqual({});
    expect(output.items.map(item => item.kind)).toEqual(['audit-stopped']);
    expect(output.unavailable).toEqual(['p']);
  });

  it('lists a project whose reads failed or timed out as unavailable, and gives no all-clear for it', () => {
    const output = deriveNeeds({ ...empty, projects: [project('p'), project('q')], reads: { p: { unavailable: true }, q: {} } });
    expect(output).toEqual({ items: [], audit: {}, unavailable: ['p'] });
  });

  it('derives no audit or Mentat items for a project with no reads', () => {
    const output = deriveNeeds({ ...empty, projects: [project('demo', { status: 'approved', claims: [] })], reads: { demo: {} } });
    expect(output).toEqual({ items: [], audit: {}, unavailable: [] });
  });

  it('does not ask for a rules approval while its decision is unconfirmed, and says changes, not candidates', () => {
    const input: NeedsInput = { ...empty, projects: [project('p', { status: 'needs-approval', claims: [] })], unknownDecisions: [{ requestId: 'u', kind: 'contract.approval', projectId: 'p' }] };
    expect(deriveNeeds(input).items.map(item => item.kind)).toEqual(['decision-unconfirmed']);
    const asked = deriveNeeds({ ...input, unknownDecisions: [] }).items[0];
    expect(asked).toEqual(expect.objectContaining({ kind: 'approve-rules', detail: 'Review the verification rules before changes are verified.' }));
  });

  it('skips checks-failed for historical evidence, and accept-change for a task with an unconfirmed decision or an open deferral', () => {
    const input: NeedsInput = {
      ...empty,
      projects: [project('p')],
      tasks: [
        task('old', 'p', { assurance: ready({ status: 'fail', eligible: false, freshness: 'historical' }) }),
        task('unconfirmed', 'p', { assurance: ready({ eligible: true }) }),
        task('deferred', 'p', { assurance: ready({ eligible: true, review: { status: 'defer' } }) }),
        task('pending', 'p', { assurance: ready({ eligible: true, review: { status: 'pending' } }) }),
      ],
      unknownDecisions: [{ requestId: 'u', kind: 'acceptance', projectId: 'p', taskId: 'unconfirmed' }],
    };
    const items = deriveNeeds(input).items.map(item => [item.kind, item.taskId]);
    expect(items).toEqual([['decision-unconfirmed', 'unconfirmed'], ['accept-change', 'pending']]);
  });
});
