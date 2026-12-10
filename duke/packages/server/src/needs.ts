import type { ApprovalRequest, AuditPage, AuditResult, AuditStep, AuditSummary, AutonomyList, CampaignGetResult, CohortList, DecisionKind, DryRunRecord, NeedItem, NeedKind, NeedsList, Project, ReadinessCheck, ScopeSnapshot, Task } from '@hypertrial/contracts';
import { canReviewAcceptance, evidenceFreshness } from '@hypertrial/contracts';

// Duke reads these from Mentat and its own records; deriveNeeds decides nothing and only names who is next.
export type ScopeRead = ScopeSnapshot & { unknownDecision?: { requestId: string } };
// `unread` means the campaign or its result could not be read: the scope and audits still stand, but the audit step is unknown.
export type AuditReads = { copy: false } | { copy: true; scope: ScopeRead; audits: AuditSummary[]; campaign?: CampaignGetResult; result?: AuditResult; unread?: true };
// A section is undefined when its read failed, so its items and (for audit) its step are left out. `unavailable` marks any failed or timed-out read.
export interface ProjectReads { audit?: AuditReads; autonomy?: AutonomyList; cohorts?: CohortList; unavailable?: true }
export interface UnknownDecision { requestId: string; kind: DecisionKind; projectId?: string; taskId?: string }
export interface NeedsInput {
  projects: Project[];
  tasks: Task[];
  requests: ApprovalRequest[];
  unknownDecisions: UnknownDecision[];
  readiness: ReadinessCheck[];
  reads: Record<string, ProjectReads | undefined>;
}

const kindOrder: NeedKind[] = ['agent-question', 'decision-unconfirmed', 'task-interrupted', 'audit-stopped', 'approve-scope', 'review-results', 'accept-change', 'approve-rules', 'checks-failed', 'autonomy-blocked', 'blind-test-stopped', 'setup'];
const unconfirmed: Record<DecisionKind, { view: string; step?: AuditPage; what: string }> = {
  'contract.approval': { view: 'contract', what: 'a rules approval' },
  'acceptance': { view: 'assurance', what: 'a task acceptance' },
  'review': { view: 'assurance', what: 'a task review' },
  'scope.approval': { view: 'audit', step: 'rules', what: 'a scope approval' },
  'rule.decision': { view: 'audit', step: 'results', what: 'an audit rule decision' },
  'intent.answers': { view: 'audit', step: 'results', what: 'an audit question answer' },
};
const count = (value: number, singular: string, plural = `${singular}s`) => `${value} ${value === 1 ? singular : plural}`;
const newest = <T extends { createdAt: string }>(list: T[]) => list.reduce<T | undefined>((best, item) => !best || item.createdAt > best.createdAt ? item : best, undefined);
// Mentat's trial run counts as current only for the subject the scope was approved on, and only while no new trial run is running.
const trialRun = (scope: ScopeRead): DryRunRecord | undefined => scope.dryRun.status === 'done' && scope.dryRun.record.subjectDigest === scope.approval.subjectDigest ? scope.dryRun.record : undefined;

// Results of the campaign's latest completed run. An answer counts for this run only when it was given on it.
function latestResults(campaign: CampaignGetResult | undefined, result: AuditResult | undefined) {
  const latest = campaign?.runs.filter(run => run.status === 'completed').at(-1);
  if (!campaign || !latest) return undefined;
  const undecided = latest.rules.filter(rule => rule.decision === 'none' || rule.decision === 'unresolved').length;
  const questions = (result?.questions ?? []).filter(question => question.answer.status !== 'answered' || question.answer.auditId !== latest.auditId).length;
  return { latest, undecided, questions, passed: latest.rules.filter(rule => rule.status === 'pass').length, violations: latest.rules.filter(rule => rule.status === 'violation').length, incomplete: latest.rules.filter(rule => rule.status === 'incomplete').length };
}

function auditStep(audit: AuditReads): AuditStep {
  if (!audit.copy) return 'copy';
  const { scope, campaign } = audit;
  if (scope.status === 'empty' || scope.status === 'stale') return 'rules';
  if (scope.approval.status === 'approved') {
    const runs = campaign?.runs ?? [];
    if (runs.some(run => ['queued', 'running', 'cancel_requested'].includes(run.status))) return 'running';
    const results = latestResults(campaign, audit.result);
    if (!results) return 'run';
    // A stop does not close decisions or answers that are still open on the latest run.
    if (results.undecided || results.questions) return 'results';
    if (campaign?.stop) return 'done';
    // Run Again stays available after every rule is decided, so the results view still leads there.
    return campaign?.again.allowed ? 'results' : 'done';
  }
  if (!trialRun(scope) || scope.running.dryRun) return 'trial-run';
  return scope.approval.status === 'needs-approval' ? 'approve' : 'rules';
}

function auditItems(project: Project, audit: Extract<AuditReads, { copy: true }>): NeedItem[] {
  const items: NeedItem[] = [];
  const { scope, campaign } = audit;
  const stopped = newest(audit.audits);
  if (stopped && (stopped.status === 'failed' || stopped.status === 'interrupted')) {
    items.push({ id: `audit-stopped:${project.id}:${stopped.auditId}`, kind: 'audit-stopped', projectId: project.id, title: `Audit stopped in ${project.name}`, detail: stopped.status === 'failed' ? 'The audit failed before it finished.' : 'The audit was interrupted before it finished.', action: 'Inspect', view: 'audit', step: 'run' });
  }
  const record = trialRun(scope);
  if (scope.status === 'saved' && scope.approval.status === 'needs-approval' && !scope.unknownDecision && record && !scope.running.dryRun) {
    const passed = record.checks.filter(check => check.status === 'passed').length;
    const rules = scope.manifest ? count(scope.manifest.obligations.length, 'rule') + ' · ' : '';
    items.push({ id: `approve-scope:${project.id}`, kind: 'approve-scope', projectId: project.id, title: `Approve scope for ${project.name}`, detail: `${rules}trial run passed ${passed} of ${record.checks.length}`, action: 'Review', view: 'audit', step: 'rules' });
  }
  const results = latestResults(campaign, audit.result);
  if (results && (results.undecided || results.questions)) {
    items.push({ id: `review-results:${project.id}`, kind: 'review-results', projectId: project.id, title: `Review results for ${project.name}`, detail: `${results.passed} passed · ${count(results.violations, 'violation')} · ${results.incomplete} could not finish · ${count(results.questions, 'question')}`, action: 'Review', view: 'audit', step: 'results' });
  }
  return items;
}

export function deriveNeeds(input: NeedsInput): NeedsList {
  const items: NeedItem[] = [];
  const audit: Record<string, AuditStep> = {};
  const unavailable: string[] = [];
  // A rules approval with an unknown decision is shown as decision-unconfirmed, and its view disables Review.
  const approvalUnknown = new Set(input.unknownDecisions.filter(decision => decision.kind === 'contract.approval').map(decision => decision.projectId));
  for (const project of input.projects) {
    const reads = input.reads[project.id] ?? {};
    const tasks = input.tasks.filter(task => task.projectId === project.id && !task.archived);
    if (reads.unavailable) unavailable.push(project.id);
    if (project.contract.status === 'needs-approval' && !approvalUnknown.has(project.id)) items.push({ id: `approve-rules:${project.id}`, kind: 'approve-rules', projectId: project.id, title: `Approve rules for ${project.name}`, detail: 'Review the verification rules before changes are verified.', action: 'Review', view: 'contract' });
    if (reads.audit) {
      if (!reads.audit.copy || !reads.audit.unread) audit[project.id] = auditStep(reads.audit);
      if (reads.audit.copy) items.push(...auditItems(project, reads.audit));
    }
    if (reads.autonomy) {
      const session = newest(reads.autonomy.sessions);
      if (session && (session.status === 'blocked' || session.status === 'paused')) items.push({ id: `autonomy-blocked:${project.id}:${session.sessionId}`, kind: 'autonomy-blocked', projectId: project.id, title: `Autonomy ${session.status} in ${project.name}`, detail: session.status === 'blocked' ? 'The autonomy session is blocked and needs a decision.' : 'The autonomy session is paused.', action: 'Open', view: 'autonomy' });
    }
    if (reads.cohorts) {
      const cohort = newest(reads.cohorts.cohorts);
      if (cohort?.status === 'stopped') items.push({ id: `blind-test-stopped:${project.id}:${cohort.cohortId}`, kind: 'blind-test-stopped', projectId: project.id, title: `Blind test stopped in ${project.name}`, detail: 'The blind test stopped before it finished.', action: 'Open', view: 'cohort' });
    }
    for (const task of tasks) {
      const { assurance } = task;
      for (const request of input.requests) if (request.taskId === task.id && request.status === 'pending') items.push({ id: `agent-question:${task.id}:${request.id}`, kind: 'agent-question', projectId: project.id, taskId: task.id, title: `${task.title} is waiting for an answer`, detail: request.title, action: 'Answer', view: 'operations' });
      if (task.status === 'interrupted' || task.status === 'failed') items.push({ id: `task-interrupted:${task.id}`, kind: 'task-interrupted', projectId: project.id, taskId: task.id, title: `${task.title} stopped`, detail: task.status === 'interrupted' ? 'The task was interrupted before it finished.' : 'The task failed before it finished.', action: 'Inspect', view: 'operations' });
      const checks = assurance.claims.flatMap(claim => claim.checks ?? []);
      // Historical evidence describes an earlier candidate, so its failures are not the person's next step.
      if (evidenceFreshness(task) !== 'historical' && (assurance.status === 'fail' || assurance.status === 'incomplete' || checks.some(check => check.status === 'violation' || check.status === 'incomplete'))) {
        const violation = assurance.status === 'fail' || checks.some(check => check.status === 'violation');
        items.push({ id: `checks-failed:${task.id}`, kind: 'checks-failed', projectId: project.id, taskId: task.id, title: `${task.title} has failed checks`, detail: violation ? 'At least one check reports a violation.' : 'At least one required check is incomplete.', action: 'Inspect', view: 'assurance' });
      }
      // The same gate as the task view's Accept, and no decision on the task may still be unconfirmed.
      if (canReviewAcceptance(task) && !input.unknownDecisions.some(decision => decision.taskId === task.id)) items.push({ id: `accept-change:${task.id}`, kind: 'accept-change', projectId: project.id, taskId: task.id, title: `${task.title} is ready to accept`, detail: 'Independent checks are complete. Review what they cover before accepting.', action: 'Review', view: 'assurance' });
    }
  }
  for (const decision of input.unknownDecisions) {
    const { view, step, what } = unconfirmed[decision.kind];
    items.push({ id: `decision-unconfirmed:${decision.requestId}`, kind: 'decision-unconfirmed', projectId: decision.projectId, taskId: decision.taskId, title: 'A decision needs checking', detail: `Duke sent ${what}, but Mentat has not confirmed whether it was recorded. Check it before deciding again.`, action: 'Check', view, step });
  }
  for (const check of input.readiness) if (check.status === 'missing' || check.status === 'error') items.push({ id: `setup:${check.id}`, kind: 'setup', title: check.label, detail: check.detail, action: 'Open Settings' });
  // Stable sort keeps the order each kind was built in; projects and tasks keep their list order.
  const projectOrder = new Map(input.projects.map((project, index) => [project.id, index] as const));
  const taskOrder = new Map(input.tasks.map((task, index) => [task.id, index] as const));
  const position = (map: Map<string, number>, id?: string) => id === undefined ? Infinity : map.get(id) ?? Infinity;
  const compare = (a: number, b: number) => a === b ? 0 : a < b ? -1 : 1;
  items.sort((a, b) => compare(kindOrder.indexOf(a.kind), kindOrder.indexOf(b.kind)) || compare(position(projectOrder, a.projectId), position(projectOrder, b.projectId)) || compare(position(taskOrder, a.taskId), position(taskOrder, b.taskId)));
  return { items, audit, unavailable };
}
