import { describe, expect, it } from 'vitest';
import { deriveNeeds, needSignature } from '../../packages/server/src/needs.js';
import type { AuditListItem, AuditSummary, Project, ReadinessCheck } from '../../packages/contracts/src/index.js';

const ready: ReadinessCheck[] = [
  { id: 'core', label: 'Hypertrial Connection', status: 'ready', detail: 'Connected to Hypertrial.' },
  { id: 'runner', label: 'Runner', status: 'ready', detail: 'Runner is running.' },
  { id: 'claude', label: 'Claude API Key', status: 'ready', detail: 'Claude API key is set' },
];
const project: Project = { id: 'project-1', name: 'Waiting Queue', path: '/work/waiting-queue', branch: 'main', baseRevision: '1'.repeat(40), createdAt: '2026-12-11T12:00:00.000Z' };
const audit = (id: string, status: AuditSummary['status'], holdReason: string | null = null, projectId = project.id, holdAction: AuditSummary['holdAction'] = 'none'): AuditListItem => ({
  id, repo: project.path, revision: '1'.repeat(40), status, holdReason, holdAction, model: 'claude-haiku-5-5', created: '2026-12-11T12:00:00+00:00', spentDollars: 0,
  stoppedByUser: false, projectId, number: 1,
});
const setupMac = (detail: string) => ({ id: 'setup:mac', kind: 'setup', title: 'This Mac Is Not Ready', detail, action: 'Open Settings', href: '/settings' });

describe('deriveNeeds', () => {
  it('has nothing to show when every setup check is ready', () => {
    expect(deriveNeeds({ projects: [], readiness: ready, audits: [] })).toEqual({ items: [], dismissed: [] });
  });
  it('shows no setup need for a stopped runner or unbuilt images, which Duke starts and builds when an audit runs', () => {
    const readiness: ReadinessCheck[] = [
      ...ready.filter(check => check.id !== 'runner'),
      { id: 'runner', label: 'Runner', status: 'missing', detail: 'The runner is stopped.' },
      { id: 'lean-image', label: 'Lean Image', status: 'missing', detail: 'The Lean image is not built.' },
    ];
    expect(deriveNeeds({ projects: [project], readiness, audits: [] })).toEqual({ items: [], dismissed: [] });
  });
  it('names the checks Duke cannot fix itself when one is not ready, in one setup item that opens Settings', () => {
    const readiness: ReadinessCheck[] = [
      { id: 'core', label: 'Hypertrial Connection', status: 'missing', detail: 'Start the in-tree build.' },
      { id: 'claude', label: 'Claude API Key', status: 'missing', detail: 'No Claude sign-in or API key.' },
    ];
    expect(deriveNeeds({ projects: [], readiness, audits: [] }).items).toEqual([setupMac('Hypertrial Connection and Claude API Key are not ready.')]);
    expect(deriveNeeds({ projects: [], readiness: [ready[0], { ...ready[2], status: 'missing' }], audits: [] }).items).toEqual([setupMac('Claude API Key is not ready.')]);
  });
  it('counts a check whose status is unknown as not ready, so an unread check never reads as ready', () => {
    const readiness: ReadinessCheck[] = [{ id: 'claude', label: 'Claude API Key', status: 'unknown', detail: 'Claude API key status is unavailable.' }];
    expect(deriveNeeds({ projects: [], readiness, audits: [] }).items).toEqual([setupMac('Claude API Key is not ready.')]);
  });
  it('shows the failed preparation as the one setup need, with its error text, until a later preparation succeeds', () => {
    const failed = deriveNeeds({ projects: [], readiness: ready, audits: [], preflightError: 'Colima is not installed.' });
    expect(failed.items).toEqual([setupMac('Colima is not installed.')]);
    expect(deriveNeeds({ projects: [], readiness: ready, audits: [] }).items).toEqual([]);
  });
  it('shows at most one setup item, even when a preparation failed and a check is not ready', () => {
    const readiness: ReadinessCheck[] = [{ id: 'core', label: 'Hypertrial Connection', status: 'missing', detail: 'Start the in-tree build.' }];
    expect(deriveNeeds({ projects: [], readiness, audits: [], preflightError: 'Colima is not installed.' }).items).toEqual([setupMac('Colima is not installed.')]);
  });
  it('names each audit status that needs a person, with one sentence and one action', () => {
    const items = deriveNeeds({
      projects: [project],
      readiness: ready,
      audits: [
        audit('audit-a', 'awaiting_cas_approval'),
        audit('audit-b', 'awaiting_review'),
        audit('audit-c', 'held', 'This step is not built yet', project.id, 'edit_specification'),
        audit('audit-d', 'interrupted'),
      ],
    }).items;
    const href = (id: string) => `/projects/${project.id}/audits/${id}`;
    expect(items).toEqual([
      { id: 'approve-cas:audit-a', kind: 'approve-cas', title: 'Waiting Queue · Audit 1 · 1111111', detail: 'The specification is ready for your approval.', action: 'Review Specification', href: href('audit-a'), projectId: project.id, auditId: 'audit-a' },
      { id: 'review-report:audit-b', kind: 'review-report', title: 'Waiting Queue · Audit 1 · 1111111', detail: 'The draft report is ready for your review.', action: 'Review Report', href: href('audit-b'), projectId: project.id, auditId: 'audit-b' },
      { id: 'audit-held:audit-c', kind: 'audit-held', title: 'Waiting Queue · Audit 1 · 1111111', detail: 'The audit needs a change to the specification before it can continue. Edit the specification.', action: 'View Audit', href: href('audit-c'), projectId: project.id, auditId: 'audit-c' },
      { id: 'audit-interrupted:audit-d', kind: 'audit-interrupted', title: 'Waiting Queue · Audit 1 · 1111111', detail: 'The audit was interrupted. Resume it to continue.', action: 'Resume Audit', href: href('audit-d'), projectId: project.id, auditId: 'audit-d' },
    ]);
  });
  it('shows nothing for audits that are running, finished, or stopped without a decision', () => {
    for (const status of ['drafting_cas', 'deriving_fas', 'verifying', 'published', 'incomplete'] as const) {
      expect(deriveNeeds({ projects: [project], readiness: ready, audits: [audit('audit-x', status)] }).items).toEqual([]);
    }
  });
  it('shows nothing for an audit that is being prepared to run, even one that Hypertrial holds or interrupts', () => {
    const preparing = { ...audit('audit-p', 'interrupted'), preparing: 'Starting the runner' };
    expect(deriveNeeds({ projects: [project], readiness: ready, audits: [preparing] }).items).toEqual([]);
  });
  it('shows an audit only under a registered project', () => {
    const removed = audit('audit-y', 'awaiting_cas_approval', null, 'project-removed');
    expect(deriveNeeds({ projects: [project], readiness: ready, audits: [removed] }).items).toEqual([]);
  });
  it('shows nothing for an audit the person stopped with Cancel, whatever its status', () => {
    const cancelled = { ...audit('audit-z', 'held', 'Cancelled by the user', project.id, 'resume'), stoppedByUser: true };
    expect(deriveNeeds({ projects: [project], readiness: ready, audits: [cancelled] }).items).toEqual([]);
  });
  it('hides a dismissed need while its audit stays in the state it was dismissed in, and returns it when that state changes', () => {
    const held = audit('audit-c', 'held', 'Dollar budget reached', project.id, 'raise_budget');
    const dismissals = new Map([['audit-held:audit-c', needSignature(held)]]);
    const hidden = deriveNeeds({ projects: [project], readiness: ready, audits: [held], dismissals });
    expect(hidden.items).toEqual([]);
    expect(hidden.dismissed.map(item => item.id)).toEqual(['audit-held:audit-c']);

    const changed = { ...held, holdReason: 'Dollar budget reached again' };
    const back = deriveNeeds({ projects: [project], readiness: ready, audits: [changed], dismissals });
    expect(back.items.map(item => item.id)).toEqual(['audit-held:audit-c']);
    expect(back.dismissed).toEqual([]);
  });
  it('never dismisses the setup need', () => {
    const readiness: ReadinessCheck[] = [{ id: 'core', label: 'Hypertrial Connection', status: 'missing', detail: 'Start the in-tree build.' }];
    const dismissals = new Map([['setup:mac', '']]);
    expect(deriveNeeds({ projects: [], readiness, audits: [], dismissals })).toEqual({ items: [expect.objectContaining({ id: 'setup:mac' })], dismissed: [] });
  });
  it('lists setup first, then audits in inbox order', () => {
    const readiness: ReadinessCheck[] = [{ id: 'claude', label: 'Claude API Key', status: 'missing', detail: 'No Claude sign-in or API key: run ant auth login, or add an API key in Settings' }];
    const items = deriveNeeds({ projects: [project], readiness, audits: [audit('audit-held', 'held', 'Dollar budget reached', project.id, 'resume'), audit('audit-cas', 'awaiting_cas_approval')] }).items;
    expect(items.map(item => item.kind)).toEqual(['setup', 'approve-cas', 'audit-held']);
    // Without a holdAction from Hypertrial the held item is resumable, whatever its reason says.
    expect(items[2].detail).toBe('The audit stopped before it finished. Resume it to continue.');
  });
});

it('keeps idle human edits in the inbox without claiming approval is available', () => {
  const edit = { ...audit('edit', 'drafting_cas'), needsRecheck: true as const };
  const input = { projects: [project], readiness: ready, audits: [edit, audit('running', 'drafting_cas')] };
  expect(deriveNeeds(input).items.map(item => [item.auditId, item.action])).toEqual([['edit', 'Review Edits']]);
  expect(deriveNeeds({ ...input, audits: [{ ...edit, preparing: 'Checking the runner' }] }).items).toEqual([]);
});
