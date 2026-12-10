import { useQuery } from '@tanstack/react-query';
import type { Project, SpecCheckChange, SpecCheckDelta } from '@hypertrial/contracts';
import { request } from './api';
import { ErrorNotice } from './ui';
import './contract-review.css';

// The project rules compared with the last approved base of this repository (spec.check, against "approved").
// Query key: ['project-contract-changes', id, base, digest]. The route answers 409 when the base or digest moved during the call.
type ContractChangesResult = { base: string; contractDigest: string; delta: SpecCheckDelta | null };
type Row = [string, SpecCheckChange];
export type RuleChange = { id: string; kind: 'added' | 'changed' | 'removed'; statement: string };

const rows = (changes: Record<string, SpecCheckChange>, prefix = ''): Row[] => Object.entries(changes).map(([key, change]): Row => [prefix + key, change]);
const show = (value: unknown) => value === null ? 'None' : JSON.stringify(value, null, 2);

export function useContractChanges(project: Project, enabled = true) {
  return useQuery({
    queryKey: ['project-contract-changes', project.id, project.baseRevision, project.contract.digest],
    queryFn: () => request<ContractChangesResult>(`/projects/${encodeURIComponent(project.id)}/contract/changes`),
    enabled,
    retry: false,
    refetchOnWindowFocus: false,
  });
}

// A claim has no before side when it was added, and no after side when it was removed.
function categories(delta: SpecCheckDelta): [string, Row[]][] {
  const claims = rows(delta.claims);
  return [
    ['Rules Added', claims.filter(([, change]) => change.before === null)],
    ['Rules Changed', [...claims.filter(([, change]) => change.before !== null && change.after !== null), ...rows(delta.order, 'order · ')]],
    ['Rules Removed', claims.filter(([, change]) => change.after === null)],
    ['Checks Changed', [...rows(delta.formal, 'formal · '), ...rows(delta.behavior, 'behavior · ')]],
    ['Settings Changed', rows(delta.settings)],
    ['Files Changed', [...rows(delta.approved_files, 'approved · '), ...rows(delta.base_files, 'base · ')]],
  ];
}

// Each added, changed or removed rule, named by the statement on the side that exists.
export function ruleChanges(delta: SpecCheckDelta): RuleChange[] {
  return Object.entries(delta.claims).map(([id, change]): RuleChange => {
    const kind = change.before === null ? 'added' : change.after === null ? 'removed' : 'changed';
    const claim = (kind === 'removed' ? change.before : change.after) as { statement?: unknown } | null;
    return { id, kind, statement: typeof claim?.statement === 'string' ? claim.statement : id };
  });
}

export function RuleChangeList({ delta }: { delta: SpecCheckDelta }) {
  const changes = ruleChanges(delta);
  if (!changes.length) return <p>No rules were added, changed or removed.</p>;
  return <ul className="console-list">{changes.map(change => <li key={change.id}>A rule was {change.kind}: {change.statement}</li>)}</ul>;
}

export default function ContractChanges({ project }: { project: Project }) {
  const changes = useContractChanges(project);
  if (changes.isError) return <section className="contract-review">
    <h2>Changes Unavailable</h2>
    <ErrorNotice error={changes.error}/>
    <p>Choose <strong>Check Again</strong> to compare these rules with the last approval again.</p>
    <div className="contract-actions"><button className="button secondary" disabled={changes.isFetching} onClick={() => void changes.refetch()}>Check Again</button></div>
  </section>;
  if (!changes.data) return <p role="status">Comparing with the last approval…</p>;
  const delta = changes.data.delta;
  if (!delta) return <section className="contract-review">
    <h2>First Approval</h2>
    <p>No earlier rules for this repository were approved. Read every rule below, then approve.</p>
  </section>;
  if (!categories(delta).some(([, items]) => items.length)) return null;
  return <section className="contract-review">
    <h2>Changed Since Last Approval</h2>
    <RuleChangeList delta={delta}/>
    <details className="console-disclosure">
      <summary>Details</summary>
      <p>Approved base <code>{delta.against}</code></p>
      {categories(delta).map(([label, items]) => <details className="console-disclosure" key={label}>
        <summary>{label} · {items.length}</summary>
        {items.length ? <dl className="contract-change-list">{items.map(([key, change]) => <div key={key}>
          <dt><code>{key}</code></dt>
          <dd className="contract-change-pair"><div><span>Before</span><pre>{show(change.before)}</pre></div><div><span>After</span><pre>{show(change.after)}</pre></div></dd>
        </div>)}</dl> : <p>None</p>}
      </details>)}
    </details>
  </section>;
}
