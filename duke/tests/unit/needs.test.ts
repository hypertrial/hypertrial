import { describe, expect, it } from 'vitest';
import { deriveNeeds } from '../../packages/server/src/needs.js';
import type { AuditSummary, Project, ReadinessCheck } from '../../packages/contracts/src/index.js';

const ready: ReadinessCheck[] = [
  { id: 'core', label: 'Hypertrial Connection', status: 'ready', detail: 'Connected to Hypertrial.' },
  { id: 'runner', label: 'Runner', status: 'ready', detail: 'Runner is running.' },
];
const project: Project = { id: 'project-1', name: 'Waiting Queue', path: '/work/waiting-queue', branch: 'main', baseRevision: '1'.repeat(40), createdAt: '2026-12-11T12:00:00.000Z' };
const audit = (id: string, status: AuditSummary['status'], holdReason: string | null = null, repo = project.path, holdAction: AuditSummary['holdAction'] = 'none'): AuditSummary => ({
  id, repo, revision: '1'.repeat(40), status, holdReason, holdAction, model: 'claude-haiku-5-5', created: '2026-12-11T12:00:00+00:00', spentDollars: 0,
});

describe('deriveNeeds', () => {
  it('has nothing to show when every setup check is ready', () => {
    expect(deriveNeeds({ projects: [], readiness: ready, audits: [] })).toEqual({ items: [] });
  });
  it('names each setup check that is missing or in error, and opens Settings', () => {
    const readiness: ReadinessCheck[] = [
      { id: 'core', label: 'Hypertrial Connection', status: 'missing', detail: 'Start the in-tree build.' },
      { id: 'runner', label: 'Runner', status: 'error', detail: 'Runner drifted.' },
    ];
    expect(deriveNeeds({ projects: [], readiness, audits: [] }).items).toEqual([
      { id: 'setup:core', kind: 'setup', title: 'Hypertrial Connection', detail: 'Start the in-tree build.', action: 'Open Settings', href: '/settings' },
      { id: 'setup:runner', kind: 'setup', title: 'Runner', detail: 'Runner drifted.', action: 'Open Settings', href: '/settings' },
    ]);
  });
  it('names a check whose status is unknown as a setup item, so an unread check never reads as ready', () => {
    const readiness: ReadinessCheck[] = [{ id: 'claude', label: 'Claude API Key', status: 'unknown', detail: 'Claude API key status is unavailable.' }];
    expect(deriveNeeds({ projects: [], readiness, audits: [] }).items).toEqual([expect.objectContaining({ id: 'setup:claude', kind: 'setup', action: 'Open Settings' })]);
  });
  it('names each audit status that needs a person, with one sentence and one action', () => {
    const items = deriveNeeds({
      projects: [project],
      readiness: ready,
      audits: [
        audit('audit-a', 'awaiting_cas_approval'),
        audit('audit-b', 'awaiting_review'),
        audit('audit-c', 'held', 'This step is not built yet', project.path, 'edit_specification'),
        audit('audit-d', 'interrupted'),
      ],
    }).items;
    const href = (id: string) => `/projects/${project.id}/audits/${id}`;
    expect(items).toEqual([
      { id: 'approve-cas:audit-a', kind: 'approve-cas', title: 'Waiting Queue', detail: 'The specification is ready for your approval.', action: 'Review Specification', href: href('audit-a'), projectId: project.id, auditId: 'audit-a' },
      { id: 'review-report:audit-b', kind: 'review-report', title: 'Waiting Queue', detail: 'The draft report is ready for your review.', action: 'Review Report', href: href('audit-b'), projectId: project.id, auditId: 'audit-b' },
      { id: 'audit-held:audit-c', kind: 'audit-held', title: 'Waiting Queue', detail: 'The audit needs a change to the specification before it can continue. Edit the specification.', action: 'View Audit', href: href('audit-c'), projectId: project.id, auditId: 'audit-c' },
      { id: 'audit-interrupted:audit-d', kind: 'audit-interrupted', title: 'Waiting Queue', detail: 'The audit was interrupted. Resume it to continue.', action: 'Resume Audit', href: href('audit-d'), projectId: project.id, auditId: 'audit-d' },
    ]);
  });
  it('shows nothing for audits that are running, finished, or stopped without a decision', () => {
    for (const status of ['drafting_cas', 'deriving_fas', 'verifying', 'published', 'incomplete'] as const) {
      expect(deriveNeeds({ projects: [project], readiness: ready, audits: [audit('audit-x', status)] }).items).toEqual([]);
    }
  });
  it('shows an audit only under the project whose repository it names', () => {
    const elsewhere = audit('audit-y', 'awaiting_cas_approval', null, '/work/other');
    expect(deriveNeeds({ projects: [project], readiness: ready, audits: [elsewhere] }).items).toEqual([]);
  });
  it('lists setup first, then audits in inbox order', () => {
    const readiness: ReadinessCheck[] = [{ id: 'claude', label: 'Claude API Key', status: 'missing', detail: 'No Claude sign-in or API key: run ant auth login, or add an API key in Settings' }];
    const items = deriveNeeds({ projects: [project], readiness, audits: [audit('audit-held', 'held', 'Dollar budget reached', project.path, 'resume'), audit('audit-cas', 'awaiting_cas_approval')] }).items;
    expect(items.map(item => item.kind)).toEqual(['setup', 'approve-cas', 'audit-held']);
    // Without a holdAction from Hypertrial the held item is resumable, whatever its reason says.
    expect(items[2].detail).toBe('The audit stopped before it finished. Resume it to continue.');
  });
});
