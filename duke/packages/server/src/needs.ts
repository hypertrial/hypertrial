import { auditHoldSentences, type AuditListItem, type AuditStatus, type NeedItem, type NeedKind, type NeedsList, type Project, type ReadinessCheck } from '@hypertrial/contracts';

// Duke derives "Needs you" from its own state and names who is next; it decides nothing here.
export interface NeedsInput {
  projects: Project[];
  readiness: ReadinessCheck[];
  audits: AuditListItem[];
  // Each dismissed need's ID, with the signature of its audit when it was dismissed.
  dismissals?: ReadonlyMap<string, string>;
  // The last preparation's failure, until a later preparation succeeds.
  preflightError?: string;
}

// The checks Duke cannot fix by itself. The runner and the proof images are started and built when an audit runs.
const personChecks = ['core', 'claude'];

// Kinds are listed in the order the inbox shows them.
const kindOrder: NeedKind[] = ['setup', 'approve-cas', 'review-report', 'audit-held', 'audit-interrupted'];

// The statuses that need a person, with the sentence and action each shows.
const auditNeeds: Partial<Record<AuditStatus, { kind: NeedKind; detail: (audit: AuditListItem) => string; action: string }>> = {
  awaiting_cas_approval: { kind: 'approve-cas', detail: () => 'The specification is ready for your approval.', action: 'Review Specification' },
  awaiting_review: { kind: 'review-report', detail: () => 'The draft report is ready for your review.', action: 'Review Report' },
  held: { kind: 'audit-held', detail: audit => auditHoldSentences[audit.holdAction], action: 'View Audit' },
  interrupted: { kind: 'audit-interrupted', detail: audit => audit.runError ?? 'The audit was interrupted. Resume it to continue.', action: 'Resume Audit' },
};

// A need's ID is its kind and its audit's ID, so the ID names the audit it belongs to.
export const auditNeedIds = (auditId: string) => Object.values(auditNeeds).filter(need => need !== undefined).map(need => `${need.kind}:${auditId}`);
export function auditOfNeed(needId: string): string | undefined {
  const auditId = needId.slice(needId.indexOf(':') + 1);
  return auditNeedIds(auditId).includes(needId) ? auditId : undefined;
}
// A dismissed need returns once its audit's status or hold changes, so the signature is those three fields.
export const needSignature = (audit: Pick<AuditListItem, 'status' | 'holdAction' | 'holdReason'>) => JSON.stringify([audit.status, audit.holdAction, audit.holdReason]);

export function deriveNeeds(input: NeedsInput): NeedsList {
  const items: NeedItem[] = [];
  const dismissed: NeedItem[] = [];
  // Setup is one item at most: the last preparation failed, or a check Duke cannot fix is not ready. A check Duke could not read is unknown, not ready.
  const blocked = input.readiness.filter(check => personChecks.includes(check.id) && check.status !== 'ready');
  const setup = input.preflightError ?? (blocked.length ? `${blocked.map(check => check.label).join(' and ')} ${blocked.length > 1 ? 'are' : 'is'} not ready.` : undefined);
  if (setup) items.push({ id: 'setup:mac', kind: 'setup', title: 'This Mac Is Not Ready', detail: setup, action: 'Open Settings', href: '/settings' });
  // An audit belongs to the project it is listed under. A stopped audit is one the person cancelled, and a preparing one is Duke's to finish: neither needs anything from them.
  for (const audit of input.audits) {
    const need = audit.needsRecheck && audit.status === 'drafting_cas'
      ? { kind: 'approve-cas' as const, detail: () => 'Your edits need a new specification check before approval.', action: 'Review Edits' }
      : auditNeeds[audit.status];
    const project = input.projects.find(candidate => candidate.id === audit.projectId);
    if (!need || !project || audit.stoppedByUser || audit.preparing) continue;
    const id = `${need.kind}:${audit.id}`;
    const item: NeedItem = { id, kind: need.kind, title: `${project.name} · Audit ${audit.number} · ${audit.revision.slice(0, 7)}`, detail: need.detail(audit), action: need.action, href: `/projects/${project.id}/audits/${audit.id}`, projectId: project.id, auditId: audit.id };
    (input.dismissals?.get(id) === needSignature(audit) ? dismissed : items).push(item);
  }
  // Stable sort keeps the order each kind was built in.
  const byKind = (a: NeedItem, b: NeedItem) => kindOrder.indexOf(a.kind) - kindOrder.indexOf(b.kind);
  return { items: items.sort(byKind), dismissed: dismissed.sort(byKind) };
}
