import type { AuditBudget, AuditDetail, AuditStatus, AuditSummary, CasView } from '@hypertrial/contracts';

// Pure logic behind the audit screens: what each state says, what the one action is, and how edits are built.
export type Claim = CasView['claims'][number];
export type Edit = Record<string, unknown>;
export type Coverage = CasView['coverage'][string]['status'];
export type HoldAction = 'raise-budget' | 'edit-specification' | 'start-new-audit' | 'resume';

export const runningStatuses: AuditStatus[] = ['drafting_cas', 'deriving_fas', 'verifying'];
export const isRunningStatus = (status: AuditStatus) => runningStatuses.includes(status);

export const statusLabels: Record<AuditStatus, string> = {
  drafting_cas: 'Drafting specification',
  awaiting_cas_approval: 'Awaiting approval',
  deriving_fas: 'Deriving obligations',
  verifying: 'Verifying',
  awaiting_review: 'Awaiting review',
  published: 'Published',
  held: 'Held',
  incomplete: 'Incomplete',
  interrupted: 'Interrupted',
};

const sentence = (text: string) => (/[.!?]$/.test(text) ? text : `${text}.`);
export const money = (value: number) => `$${value.toFixed(2)}`;
export const formatDate = (iso: string) => new Date(iso).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
export const formatTime = (iso: string) => new Date(iso).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' });

// One plain sentence per state. A hold shows its reason; the audit list and the audit page both use it.
export function statusSentence(audit: Pick<AuditSummary, 'status' | 'holdReason'>): string {
  switch (audit.status) {
    case 'drafting_cas': return 'Agents are drafting the specification.';
    case 'deriving_fas': return 'Agents are deriving obligations from the approved specification.';
    case 'verifying': return 'Agents are checking the implementation against the obligations.';
    case 'awaiting_cas_approval': return 'The specification is ready for your approval.';
    case 'awaiting_review': return 'The draft report is ready for your review.';
    case 'published': return 'The report is published.';
    case 'held': return sentence(audit.holdReason ?? 'The audit is on hold');
    case 'incomplete': return 'The audit ended before it finished.';
    case 'interrupted': return 'The audit was interrupted. Resume it to continue.';
  }
}

// The one way forward for a hold, keyed on the reason's wording as the engine words it.
export function holdAction(reason: string | null): HoldAction {
  if (reason && /budget reached|round cap reached/.test(reason)) return 'raise-budget';
  if (reason && reason.includes('Editing the CAS is the way forward')) return 'edit-specification';
  if (reason && reason.startsWith('Scope path is not in the pinned revision')) return 'start-new-audit';
  return 'resume';
}

const roleNames: Record<string, string> = { generator: 'Generator', discriminator: 'Discriminator' };
const taskVerbs: Record<string, string> = {
  'intent.infer': 'inferred intent',
  'cas.draft': 'drafted the specification',
  'cas.refine': 'refined the specification',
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
    case 'held': return `The audit was held. ${sentence(event.note)}`;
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

export const coverageLabels: Record<Coverage, string> = { mapped: 'Mapped', unresolved: 'Unresolved', out_of_scope: 'Out of Scope' };

// A new claim ID: one more than the highest cN already in use, so IDs stay unique across edits.
export function nextClaimId(claims: Claim[]): string {
  let highest = 0;
  for (const claim of claims) {
    const match = /^c(\d+)$/.exec(claim.id);
    if (match) highest = Math.max(highest, Number(match[1]));
  }
  return `c${highest + 1}`;
}

export const addClaimEdit = (claim: Claim): Edit => ({ op: 'add_claim', claim });
export const updateClaimEdit = (claim: Claim): Edit => ({ op: 'update_claim', claim });
export const removeClaimEdit = (id: string): Edit => ({ op: 'remove_claim', id, mergedInto: [] });
export const coverageEdit = (path: string, status: Coverage, claimIds: string[]): Edit => ({ op: 'set_coverage', path, status, claimIds });
export const resolveHeldEdit = (index: number, resolution: string): Edit => ({ op: 'resolve_held', index, resolution });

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

// Scope: one path prefix per line. Empty means the whole repository, as the engine reads it.
export function parseScope(text: string): { paths: string[]; error?: string } {
  const lines = text.split('\n').map(line => line.trim().replace(/\/$/, '')).filter(Boolean);
  const bad = lines.find(path => !pathOk(path));
  if (bad) return { paths: [], error: `Use a path inside the repository: ${bad}` };
  return { paths: [...new Set(lines)] };
}

function pathOk(path: string) {
  return path.length > 0 && !path.startsWith('/') && !path.split('/').includes('..') && !path.includes('\0');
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

// The approval is refused with 409 when the version moved, and with 400 when the token has expired. Each gets its one way forward.
export function approvalFailure(status: number | undefined): string {
  if (status === 409) return 'This version changed before you approved it. Check the specification again, then approve it.';
  if (status === 400) return 'This approval expired. Try again to get a new one.';
  return 'The approval did not go through. Try again.';
}
