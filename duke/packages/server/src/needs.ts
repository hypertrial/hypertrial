import { auditHoldSentences, type AuditStatus, type AuditSummary, type NeedItem, type NeedKind, type NeedsList, type Project, type ReadinessCheck } from '@hypertrial/contracts';

// Duke derives "Needs you" from its own state and names who is next; it decides nothing here.
export interface NeedsInput {
  projects: Project[];
  readiness: ReadinessCheck[];
  audits: AuditSummary[];
}

// Kinds are listed in the order the inbox shows them.
const kindOrder: NeedKind[] = ['setup', 'approve-cas', 'review-report', 'audit-held', 'audit-interrupted'];

// The statuses that need a person, with the sentence and action each shows.
const auditNeeds: Partial<Record<AuditStatus, { kind: NeedKind; detail: (audit: AuditSummary) => string; action: string }>> = {
  awaiting_cas_approval: { kind: 'approve-cas', detail: () => 'The specification is ready for your approval.', action: 'Review Specification' },
  awaiting_review: { kind: 'review-report', detail: () => 'The draft report is ready for your review.', action: 'Review Report' },
  // Without a hold action from Hypertrial, a held audit is treated as resumable.
  held: { kind: 'audit-held', detail: audit => auditHoldSentences[audit.holdAction ?? 'resume'], action: 'View Audit' },
  interrupted: { kind: 'audit-interrupted', detail: () => 'The audit was interrupted. Resume it to continue.', action: 'Resume Audit' },
};

export function deriveNeeds(input: NeedsInput): NeedsList {
  const items: NeedItem[] = [];
  for (const check of input.readiness) {
    if (check.status === 'missing' || check.status === 'error') items.push({ id: `setup:${check.id}`, kind: 'setup', title: check.label, detail: check.detail, action: 'Open Settings', href: '/settings' });
  }
  // An audit belongs to the project whose repository it names; audits of removed projects are not shown.
  for (const audit of input.audits) {
    const need = auditNeeds[audit.status];
    const project = input.projects.find(candidate => candidate.path === audit.repo);
    if (!need || !project) continue;
    items.push({ id: `${need.kind}:${audit.id}`, kind: need.kind, title: project.name, detail: need.detail(audit), action: need.action, href: `/projects/${project.id}/audits/${audit.id}`, projectId: project.id, auditId: audit.id });
  }
  // Stable sort keeps the order each kind was built in.
  items.sort((a, b) => kindOrder.indexOf(a.kind) - kindOrder.indexOf(b.kind));
  return { items };
}
