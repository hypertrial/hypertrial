import type { NeedItem, NeedKind, NeedsList, Project, ReadinessCheck } from '@hypertrial/contracts';

// Duke derives "Needs you" from its own state and names who is next; it decides nothing here.
export interface NeedsInput {
  projects: Project[];
  readiness: ReadinessCheck[];
}

// Kinds are listed in the order the inbox shows them. Later audit PRs add their kinds here.
const kindOrder: NeedKind[] = ['setup'];

export function deriveNeeds(input: NeedsInput): NeedsList {
  const items: NeedItem[] = [];
  for (const check of input.readiness) {
    if (check.status === 'missing' || check.status === 'error') items.push({ id: `setup:${check.id}`, kind: 'setup', title: check.label, detail: check.detail, action: 'Open Settings' });
  }
  // Stable sort keeps the order each kind was built in.
  items.sort((a, b) => kindOrder.indexOf(a.kind) - kindOrder.indexOf(b.kind));
  return { items };
}
