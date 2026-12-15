import type { AuditBudget, AuditDetail, AuditListItem, AuditStatus, AuditSummary, CasView } from '@hypertrial/contracts';
import { auditHoldSentences } from '@hypertrial/contracts/constants';

// Pure logic behind the audit screens: what each state says, what the one action is, and how edits are built.
export type Claim = CasView['claims'][number];
export type Assumption = CasView['assumptions'][number];
export type Edit = Record<string, unknown>;
export type Coverage = CasView['coverage'][string]['status'];
export type HeldItem = CasView['held'][number];

export const runningStatuses: AuditStatus[] = ['drafting_cas', 'deriving_fas', 'verifying'];
export const isRunningStatus = (status: AuditStatus) => runningStatuses.includes(status);

export const statusLabels: Record<AuditStatus, string> = {
  drafting_cas: 'Drafting Specification',
  awaiting_cas_approval: 'Awaiting Approval',
  deriving_fas: 'Deriving Obligations',
  verifying: 'Verifying',
  awaiting_review: 'Awaiting Review',
  published: 'Published',
  held: 'Held',
  incomplete: 'Incomplete',
  interrupted: 'Interrupted',
};

export const money = (value: number) => `$${value.toFixed(2)}`;
// A result's cost as one line. A call or run shared by several obligations is split across them, so a count can be a fraction.
const costCount = (value: number, noun: string) => `${Number(value.toFixed(1))} ${noun}${value === 1 ? '' : 's'}`;
export const costLine = (cost: { dollars: number; model_calls: number; checker_runs: number; seconds: number }) =>
  [money(cost.dollars), costCount(cost.model_calls, 'model call'), costCount(cost.checker_runs, 'run'), `${Math.round(cost.seconds)} s`].join(' · ');
export const formatDate = (iso: string) => new Date(iso).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
export const formatTime = (iso: string) => new Date(iso).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' });

// The audit's name in lists: "Clamp · Audit 7 · 246b8b2". Numbers are per project, so they repeat across projects.
export const auditTitle = (projectName: string, audit: Pick<AuditListItem, 'number' | 'revision'>) => `${projectName} · Audit ${audit.number} · ${audit.revision.slice(0, 7)}`;

// An audit is live while Duke prepares it to run (preparing is set) or Hypertrial runs it. Hypertrial runs one audit at a time.
export const isLiveAudit = (audit: Pick<AuditListItem, 'status' | 'preparing' | 'needsRecheck'>) => !!audit.preparing || (!audit.needsRecheck && isRunningStatus(audit.status));
// The live audit other than the one named, which blocks starting or resuming another. Only one audit can run at a time.
export const runningAuditOf = <T extends Pick<AuditListItem, 'id' | 'status' | 'preparing'>>(audits: T[], exceptId?: string) => audits.find(audit => audit.id !== exceptId && isLiveAudit(audit));

// The fields that say how an audit reads in a list or a header. stoppedByUser is on list rows only; preparing is set while Duke prepares a run.
type AuditState = Pick<AuditSummary, 'status' | 'needsRecheck'> & { stoppedByUser?: boolean; preparing?: string };
// Audits the sidebar lists under their project: live, or waiting for a person. An audit Cancel stopped needs nothing.
const waitingForPerson = (audit: AuditState) =>
  !!audit.needsRecheck || audit.status === 'awaiting_cas_approval' || audit.status === 'awaiting_review' || audit.status === 'interrupted' || (audit.status === 'held' && !audit.stoppedByUser);
export const isActiveAudit = (audit: AuditState) => isLiveAudit(audit) || waitingForPerson(audit);

// The colour of an audit's status: info while it is live, success when published, quiet when stopped, attention otherwise.
export type Tone = 'info' | 'success' | 'attention' | 'quiet';
export function auditTone(audit: AuditState): Tone {
  if (isLiveAudit(audit)) return 'info';
  if (audit.status === 'published') return 'success';
  if (audit.stoppedByUser) return 'quiet';
  return 'attention';
}
// The status as a list shows it. A held audit that Cancel stopped reads as Stopped, not as Held; one being prepared reads as Getting Ready.
export const auditStatusText = (audit: AuditState) => audit.preparing ? 'Getting Ready' : audit.needsRecheck ? 'Needs Recheck' : audit.stoppedByUser ? 'Stopped' : statusLabels[audit.status];

// Resume continues a run that stopped: an interruption, a hold that needs only a resume, or an audit Stop stopped. Not while Duke is preparing it.
export const canResumeAudit = (audit: Pick<AuditSummary, 'status' | 'holdAction' | 'stoppedByUser'> & { preparing?: string }) =>
  !audit.preparing && (audit.status === 'interrupted' || (audit.status === 'held' && (audit.holdAction === 'resume' || !!audit.stoppedByUser)));
// Delete erases an audit on disk, so it is offered only for an audit that is neither published nor live.
export const canDeleteAudit = (audit: AuditState) => audit.status !== 'published' && !isLiveAudit(audit);

// A published report's result counts in plain words. Model results appear only when there are some.
export function countsSentence(counts: NonNullable<AuditSummary['counts']>): string {
  const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;
  const parts = [plural(counts.bugs, 'Bug', 'Bugs'), `${counts.established} Established`, plural(counts.gaps, 'Gap', 'Gaps')];
  if (counts.modelResults > 0) parts.push(plural(counts.modelResults, 'Model Result', 'Model Results'));
  return parts.join(' · ');
}

// Spend across a set of audits: "$12.50 across 3 audits".
export function spendAcross(audits: Pick<AuditSummary, 'spentDollars'>[]): string {
  const total = audits.reduce((sum, audit) => sum + audit.spentDollars, 0);
  return `${money(total)} across ${audits.length} ${audits.length === 1 ? 'audit' : 'audits'}`;
}

// One plain sentence per state. A hold says what it needs, by its action; the engine's reason is shown beneath it, not in place of it.
export function statusSentence(audit: Pick<AuditSummary, 'status' | 'holdAction'>): string {
  switch (audit.status) {
    case 'drafting_cas': return 'Agents are drafting the specification.';
    case 'deriving_fas': return 'Agents are deriving obligations from the approved specification.';
    case 'verifying': return 'Agents are checking the implementation against the obligations.';
    case 'awaiting_cas_approval': return 'The specification is ready for your approval.';
    case 'awaiting_review': return 'The draft report is ready for your review.';
    case 'published': return 'This report is published.';
    case 'held': return auditHoldSentences[audit.holdAction];
    case 'incomplete': return 'The audit ended before it finished.';
    case 'interrupted': return 'The audit was interrupted. Resume it to continue.';
  }
}

// The six stages an audit goes through, in order. Each is the step a person or agents take next.
export const stageLabels = ['Draft Specification', 'Approve Specification', 'Derive Obligations', 'Verify', 'Review Report', 'Published'] as const;
export type StageMark = 'done' | 'current' | 'stopped' | 'todo';
const stageOf: Partial<Record<AuditStatus, number>> = { drafting_cas: 1, awaiting_cas_approval: 2, deriving_fas: 3, verifying: 4, awaiting_review: 5, published: 6 };
// The latest step the journal records, as the status it moved to. A step event reads "from -> to".
function lastStepTo(events: { kind: string; note: string }[]): AuditStatus | undefined {
  for (const event of [...events].reverse()) {
    const to = event.kind === 'step' ? event.note.split(' -> ')[1] : undefined;
    if (to) return to as AuditStatus;
  }
  return undefined;
}

// Each stage's mark. A held, interrupted or incomplete audit marks the stage it stopped at, with a warning, unless Duke is preparing it to resume.
// When the stop is unknown, no stage is marked current.
export function auditStages(audit: Pick<AuditDetail, 'status' | 'meter' | 'events' | 'preparing'>): StageMark[] {
  if (audit.status === 'published') return stageLabels.map((): StageMark => 'done');
  // A live status names its stage. A stopped audit names the stage it stopped at: where it resumes, else its latest step.
  const stopAt = audit.meter.resumeFrom ?? lastStepTo(audit.events);
  const stage = stageOf[audit.status] ?? (stopAt ? stageOf[stopAt] : undefined);
  if (stage === undefined) return stageLabels.map((): StageMark => 'todo');
  const stopped = stageOf[audit.status] === undefined && !audit.preparing;
  return stageLabels.map((_, index): StageMark => (index + 1 < stage ? 'done' : index + 1 === stage ? (stopped ? 'stopped' : 'current') : 'todo'));
}

// What each agent is doing, in the present tense, by its task.
const agentDoing: Record<string, string> = {
  'intent.infer': 'is inferring the intent',
  'cas.draft': 'is drafting the specification',
  'cas.refine': 'is refining the specification',
  'cas.refine.whole': 'is refining the whole specification',
  'cas.qualify': 'is checking the specification',
  'cas.amend': 'is amending the specification',
  'cas.amendment.judge': 'is judging the amendment',
  'fas.derive': 'is deriving the obligations',
  'fas.refine': 'is refining the obligations',
  'fas.qualify': 'is checking the obligations',
};
const agentWho: Record<string, string> = { generator: 'A generator', discriminator: 'A discriminator' };
// The agent call under way: the newest agent.start whose call has no agent.call yet. Calls can overlap. Any other event means that none is: a stopped run leaves its calls open.
export function currentAgent(events: { kind: string; note: string }[]): string | null {
  type Note = { call?: string; role?: string; task?: string };
  const note = (text: string): Note => { try { return JSON.parse(text); } catch { return {}; } };
  let calls: Note[] = [];
  for (const event of events) {
    if (event.kind === 'agent.start') calls.push(note(event.note));
    else if (event.kind === 'agent.call') { const { call } = note(event.note); calls = calls.filter((open) => open.call !== call); }
    else if (event.kind !== 'agent.replay') calls = [];
  }
  const open = calls.at(-1);
  const doing = open?.task ? agentDoing[open.task] : undefined;
  return open && doing ? `${agentWho[open.role ?? ''] ?? 'An agent'} ${doing}.` : null;
}
// The one sentence on what is happening now: the step Duke is taking to get this Mac ready, else the agent at work, else the status.
export function currentSentence(audit: Pick<AuditDetail, 'status' | 'holdAction' | 'events' | 'preparing'>): string {
  if (audit.preparing) return `Getting This Mac Ready: ${audit.preparing}.`;
  return currentAgent(audit.events) ?? statusSentence(audit);
}

// A drafting audit with a specification and no live run: a person's edit stopped it there, so it is checked again from its review.
// The qualification is not read here, so the view does not swap while the specification is refetched.
export const isEditedSpecification = (audit: Pick<AuditDetail, 'status' | 'meter'>, cas: CasView | undefined) =>
  audit.status === 'drafting_cas' && audit.meter.running === null && !!cas;

const roleNames: Record<string, string> = { generator: 'Generator', discriminator: 'Discriminator' };
const taskVerbs: Record<string, string> = {
  'intent.infer': 'inferred intent',
  'cas.draft': 'drafted the specification',
  'cas.refine': 'refined the specification',
  'cas.refine.whole': 'refined the whole specification',
  'cas.qualify': 'checked the specification',
  'cas.amend': 'amended the specification',
  'cas.amendment.judge': 'judged the amendment',
  'fas.derive': 'derived the obligations',
  'fas.refine': 'refined the obligations',
  'fas.qualify': 'checked the obligations',
};

// One line per journaled event. Null hides an event that adds nothing for a person to read.
export function eventSentence(event: { kind: string; note: string }): string | null {
  switch (event.kind) {
    case 'created': return 'Audit created.';
    case 'step': {
      const [from, to] = event.note.split(' -> ');
      if (!from || !to || from === to) return null;
      return `Moved from ${statusLabels[from as AuditStatus]?.toLowerCase() ?? from} to ${statusLabels[to as AuditStatus]?.toLowerCase() ?? to}.`;
    }
    case 'held': return 'The audit was held.';
    case 'cas.edit': {
      const version = /^CAS version (\d+)$/.exec(event.note);
      return version ? `Specification changed to version ${version[1]}.` : 'Specification changed.';
    }
    case 'approved': return 'Specification approved.';
    case 'agent.call': {
      let note: { role?: string; task?: string; cost?: number; status?: string };
      try { note = JSON.parse(event.note); } catch { return 'An agent call was recorded.'; }
      const role = roleNames[note.role ?? ''] ?? 'Agent';
      const verb = taskVerbs[note.task ?? ''] ?? `ran ${note.task ?? 'a task'}`;
      const cost = typeof note.cost === 'number' ? ` (${money(note.cost)})` : '';
      return `${role} ${verb}${cost}${note.status && note.status !== 'succeeded' ? ', and the answer was not accepted' : ''}.`;
    }
    case 'agent.replay': return 'Reused a saved answer.';
    case 'budget': return 'Budget changed.';
    case 'journal.torn': return 'A torn journal line was ignored.';
    default: return null;
  }
}

// Claims as an indented list: each child follows its parent. A claim whose parent is missing is a root, and a cycle is listed once.
export function claimRows(claims: Claim[]): { claim: Claim; depth: number }[] {
  const ids = new Set(claims.map(claim => claim.id));
  const children = new Map<string, Claim[]>();
  const roots: Claim[] = [];
  for (const claim of claims) {
    if (claim.parent && ids.has(claim.parent)) children.set(claim.parent, [...(children.get(claim.parent) ?? []), claim]);
    else roots.push(claim);
  }
  const rows: { claim: Claim; depth: number }[] = [];
  const seen = new Set<string>();
  const walk = (claim: Claim, depth: number) => {
    if (seen.has(claim.id)) return;
    seen.add(claim.id);
    rows.push({ claim, depth });
    for (const child of children.get(claim.id) ?? []) walk(child, depth + 1);
  };
  roots.forEach(claim => walk(claim, 0));
  claims.forEach(claim => walk(claim, 0));
  return rows;
}

export function coverageGroups(coverage: CasView['coverage']) {
  const groups: Record<Coverage, { path: string; claimIds: string[] }[]> = { mapped: [], unresolved: [], out_of_scope: [] };
  for (const [path, entry] of Object.entries(coverage).sort(([a], [b]) => a.localeCompare(b))) groups[entry.status].push({ path, claimIds: entry.claimIds });
  return groups;
}

export const sourceLabel = (source: Pick<Claim['sources'][number], 'path' | 'lines'>) => source.path + (source.lines ? `:${source.lines[0]}-${source.lines[1]}` : '');
export const coverageLabels: Record<Coverage, string> = { mapped: 'Mapped', unresolved: 'Unresolved', out_of_scope: 'Out of Scope' };
export type Basis = Claim['sources'][number]['basis'];
export type Example = Claim['examples'][number];
export const basisLabels: Record<Basis, string> = { observation: 'Observation', inference: 'Inference', unknown: 'Unknown' };
export const exampleLabels: Record<Example['kind'], string> = { accepted: 'Accepted', forbidden: 'Forbidden', boundary: 'Boundary' };
// A held item's kind: a question about intent, a claim that allows an outcome it should forbid (too loose), a claim that excludes a valid alternative (too strict), a conflict between sources, or an objection the reviewer's refinements did not settle.
export const heldKindLabels: Record<HeldItem['kind'], string> = { question: 'Question', weakness: 'Too Loose', overconstraint: 'Too Strict', disagreement: 'Disagreement', dispute: 'Disputed' };

// A new ID with a prefix: one more than the highest prefixN already in use, so IDs stay unique across edits.
export function nextId(prefix: string, ids: string[]): string {
  let highest = 0;
  for (const id of ids) {
    const match = new RegExp(`^${prefix}(\\d+)$`).exec(id);
    if (match) highest = Math.max(highest, Number(match[1]));
  }
  return `${prefix}${highest + 1}`;
}
export const nextClaimId = (claims: Claim[]) => nextId('c', claims.map(claim => claim.id));

export const addClaimEdit = (claim: Claim): Edit => ({ op: 'add_claim', claim });
export const updateClaimEdit = (claim: Claim): Edit => ({ op: 'update_claim', claim });
export const removeClaimEdit = (id: string): Edit => ({ op: 'remove_claim', id, mergedInto: [] });
export const coverageEdit = (path: string, status: Coverage, claimIds: string[]): Edit => ({ op: 'set_coverage', path, status, claimIds });
export const resolveHeldEdit = (index: number, resolution: string): Edit => ({ op: 'resolve_held', index, resolution });
// The version field is the record's own, so the edit carries only the fields the engine reads.
export const setAssumptionEdit = (assumption: Omit<Assumption, 'version'>): Edit => ({ op: 'set_assumption', assumption });
export const removeAssumptionEdit = (id: string): Edit => ({ op: 'remove_assumption', id });

// Parses "path" or "path:first-last" per line. The engine checks the path and line range against the pinned revision.
export function parseSources(text: string): { sources: { path: string; lines: [number, number] | null }[]; error?: string } {
  const sources: { path: string; lines: [number, number] | null }[] = [];
  for (const raw of text.split('\n').map(line => line.trim()).filter(Boolean)) {
    const match = /^(.+?)(?::(\d+)(?:-(\d+))?)?$/.exec(raw);
    const path = match?.[1] ?? raw;
    if (!pathOk(path)) return { sources: [], error: `Use a path inside the repository: ${raw}` };
    if (!match?.[2]) { sources.push({ path, lines: null }); continue; }
    const first = Number(match[2]), last = match[3] ? Number(match[3]) : first;
    if (first < 1 || last < first) return { sources: [], error: `Lines must start at 1 or later and end after they start: ${raw}` };
    sources.push({ path, lines: [first, last] });
  }
  return { sources };
}

function pathOk(path: string) {
  return path.length > 0 && !path.startsWith('/') && !path.split('/').includes('..') && !path.includes('\0');
}

// One proposed edit in plain words, for the chat's Proposed Changes card. The edit has already been checked by Hypertrial.
export function editSentence(edit: Edit): string {
  const claim = edit.claim as Claim | undefined;
  switch (edit.op) {
    case 'add_claim': return `Add claim ${claim?.id}: ${claim?.text}`;
    case 'update_claim': return `Change claim ${claim?.id}: ${claim?.text}`;
    case 'remove_claim': return `Remove claim ${String(edit.id)}`;
    case 'set_coverage': return `Set the coverage of ${String(edit.path)} to ${coverageLabels[edit.status as Coverage]?.toLowerCase() ?? String(edit.status)}`;
    case 'resolve_held': return `Resolve held item ${Number(edit.index) + 1}: ${String(edit.resolution)}`;
    case 'set_assumption': return `Set assumption ${String((edit.assumption as Partial<Assumption> | undefined)?.id)}: ${String((edit.assumption as Partial<Assumption> | undefined)?.text)}`;
    case 'remove_assumption': return `Remove assumption ${String(edit.id)}`;
    default: return 'Change the specification.';
  }
}

// A claim and every claim beneath it: none of them can be a parent of the claim being edited.
export function descendantIds(claims: Claim[], id: string): Set<string> {
  const found = new Set([id]);
  let grew = true;
  while (grew) {
    grew = false;
    for (const claim of claims) if (claim.parent && found.has(claim.parent) && !found.has(claim.id)) { found.add(claim.id); grew = true; }
  }
  return found;
}

export function canApprove(audit: Pick<AuditDetail, 'status'>, cas: CasView | undefined): boolean {
  return audit.status === 'awaiting_cas_approval' && !!cas && cas.qualification.status === 'qualified' && !cas.stale && !cas.approved;
}

export interface BudgetForm { dollars: string; wallClockSeconds: string; sclRounds: string; ivlRounds: string }

// A budget the engine accepts, or the first sentence that says what to fix. A dollar limit must exceed the spend so far.
export function parseBudget(form: BudgetForm, spentDollars = 0): { budget?: AuditBudget; error?: string } {
  const dollars = Number(form.dollars), wall = Number(form.wallClockSeconds), scl = Number(form.sclRounds), ivl = Number(form.ivlRounds);
  if (!(dollars > 0) || !Number.isFinite(dollars)) return { error: 'Enter a dollar budget above zero.' };
  if (dollars <= spentDollars) return { error: `Raise the dollar budget above the ${money(spentDollars)} already spent.` };
  if (!(wall > 0) || !Number.isFinite(wall)) return { error: 'Enter a time limit above zero seconds.' };
  if (!Number.isInteger(scl) || scl < 1) return { error: 'Enter a whole number of specification rounds, at least 1.' };
  if (!Number.isInteger(ivl) || ivl < 1) return { error: 'Enter a whole number of verification rounds, at least 1.' };
  return { budget: { dollars, wallClockSeconds: wall, sclRounds: scl, ivlRounds: ivl } };
}

// An edit against an old version is refused with 409: the page reloads the specification and says so. Engine text is never shown.
export function editFailure(status: number | undefined): string {
  if (status === 409) return 'This specification changed and was reloaded. Review it, then edit again.';
  return 'The edit did not save. Check the entries and try again.';
}
