import { useQuery } from '@tanstack/react-query';
import type { Project } from '@hypertrial/contracts';
import { request } from './api';
import { ErrorNotice, short } from './ui';
import './contract-review.css';

// ContractChanges({project}): the committed contract compared with the last approved base of this repository (spec.check, against "approved").
// Query key: ['project-contract-changes', id, base, digest]. The route answers 409 when the base or digest moved during the call.
type Change = { before: unknown; after: unknown };
type Changes = Record<string, Change>;
type Delta = { against: string; claims: Changes; formal: Changes; behavior: Changes; order: Changes; settings: Changes; approved_files: Changes; base_files: Changes };
type ContractChangesResult = { base: string; contractDigest: string; delta: Delta | null };
type Row = [string, Change];

const rows = (changes: Changes, prefix = ''): Row[] => Object.entries(changes).map(([key, change]): Row => [prefix + key, change]);
const show = (value: unknown) => value === null ? 'None' : JSON.stringify(value, null, 2);

// A claim has no before side when it was added, and no after side when it was removed.
function categories(delta: Delta): [string, Row[]][] {
  const claims = rows(delta.claims);
  return [
    ['Claims Added', claims.filter(([, change]) => change.before === null)],
    ['Claims Changed', [...claims.filter(([, change]) => change.before !== null && change.after !== null), ...rows(delta.order, 'order · ')]],
    ['Claims Removed', claims.filter(([, change]) => change.after === null)],
    ['Checks Changed', [...rows(delta.formal, 'formal · '), ...rows(delta.behavior, 'behavior · ')]],
    ['Settings Changed', rows(delta.settings)],
    ['Files Changed', [...rows(delta.approved_files, 'approved · '), ...rows(delta.base_files, 'base · ')]],
  ];
}

export default function ContractChanges({ project }: { project: Project }) {
  const changes = useQuery({
    queryKey: ['project-contract-changes', project.id, project.baseRevision, project.contract.digest],
    queryFn: () => request<ContractChangesResult>(`/projects/${encodeURIComponent(project.id)}/contract/changes`),
    retry: false,
    refetchOnWindowFocus: false,
  });
  if (changes.isError) return <section className="contract-review">
    <h3>Changes Unavailable</h3>
    <ErrorNotice error={changes.error}/>
    <p>Choose <strong>Check Again</strong>, or review the full contract with <strong>Review Contract</strong>.</p>
    <div className="contract-actions"><button className="button secondary" disabled={changes.isFetching} onClick={() => void changes.refetch()}>Check Again</button></div>
  </section>;
  if (!changes.data) return <section className="contract-review"><p role="status">Comparing with the Last Approved Contract…</p></section>;
  const delta = changes.data.delta;
  if (!delta) return <section className="contract-review">
    <h3>First Approval</h3>
    <p>No earlier contract for this repository was approved. Read every claim below, then choose <strong>Review Contract</strong>.</p>
  </section>;
  return <section className="contract-review">
    <h3>Changes Since Approved Base {short(delta.against)}</h3>
    <p>Review these changes, then choose <strong>Review Contract</strong>.</p>
    {categories(delta).map(([label, items]) => <details className="console-disclosure" key={label}>
      <summary>{label} · {items.length}</summary>
      {items.length ? <dl className="contract-change-list">{items.map(([key, change]) => <div key={key}>
        <dt><code>{key}</code></dt>
        <dd className="contract-change-pair"><div><span>Before</span><pre>{show(change.before)}</pre></div><div><span>After</span><pre>{show(change.after)}</pre></div></dd>
      </div>)}</dl> : <p>None</p>}
    </details>)}
  </section>;
}
