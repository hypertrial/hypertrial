import { useEffect, useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { useLocation, useSearchParams } from 'react-router-dom';
import { Check, MessageSquare } from 'lucide-react';
import type { AuditDetail, CasView } from '@hypertrial/contracts';
import { getCas, getCasHistory } from './api';
import { basisLabels, claimRows, coverageLabels, exampleLabels, sourceLabel, type Assumption, type Claim, type Example } from './audit-model';
import { AssumptionList, ExampleList, HeldFacts, ReviewLayout, SourcePreview, useReviewProgress, useWorkspace } from './workspace';
import './claim-workspace.css';
import { casChanges, claimChanged, claimPriority, type CasChange } from './claim-review-model';

type Action =
  | { kind: 'claim'; claim?: Claim }
  | { kind: 'remove'; claim: Claim }
  | { kind: 'coverage'; path?: string }
  | { kind: 'resolve'; index: number }
  | { kind: 'assumption'; assumption?: Assumption }
  | { kind: 'remove-assumption'; assumption: Assumption }
  | { kind: 'approve' };

export default function ClaimWorkspace({
  audit,
  cas,
  editable,
  pending,
  approvable,
  busy,
  show,
}: {
  audit: AuditDetail;
  cas: CasView;
  editable: boolean;
  pending: boolean;
  approvable: boolean;
  busy: boolean;
  show: (action: Action) => void;
}) {
  const { ask } = useWorkspace();
  const progress = useReviewProgress(audit.id, 'cas', cas.digest);
  const history = useQuery({ queryKey: ['cas-history', audit.id], queryFn: () => getCasHistory(audit.id) });
  const [comparison, setComparison] = useState('');
  const prior = useQuery({
    queryKey: ['cas', audit.id, comparison],
    queryFn: () => getCas(audit.id, comparison),
    enabled: !!comparison,
  });
  const [source, setSource] = useState<Claim['sources'][number]>();
  const [filter, setFilter] = useState('');
  const rows = useMemo(() => claimRows(cas.claims), [cas.claims]);
  const [params, setParams] = useSearchParams();
  const linkedClaim = params.get('claim');
  const ordered = [...rows].sort(
    (a, b) => claimPriority(a.claim, cas, prior.data) - claimPriority(b.claim, cas, prior.data)
  );
  const choose = (id: string) => {
    progress.select(id);
    const next = new URLSearchParams(params);
    next.set('claim', id);
    setParams(next, { preventScrollReset: true });
    setSource(undefined);
  };
  const changed = (claim: Claim) => claimChanged(claim, prior.data, cas);
  const [kind, setKind] = useState('all');
  const location = useLocation();
  useEffect(() => {
    if (!linkedClaim || !location.state?.fromChat) return;
    setFilter('');
    setKind('all');
    const frame = requestAnimationFrame(() => {
      const article = document.getElementById(`claim-${linkedClaim}`);
      article?.scrollIntoView({ block: 'center' });
      article?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [location.key, location.state, linkedClaim]);
  const sorted = ordered.filter(
    ({ claim }) =>
      (kind === 'all' ||
        claim.kind === kind ||
        (kind === 'changed' && changed(claim)) ||
        (kind === 'unreviewed' && !progress.reviewed.includes(claim.id))) &&
      `${claim.id} ${claim.text}`.toLowerCase().includes(filter.trim().toLowerCase())
  );
  const selected = sorted.find(({ claim }) => claim.id === (linkedClaim || progress.selected))?.claim ?? sorted[0]?.claim;
  useEffect(() => {
    setSource(undefined);
  }, [audit.id, cas.digest, selected?.id]);
  const previous = prior.data?.claims.find((claim) => claim.id === selected?.id);
  const nextUnreviewed = sorted.find(({ claim }) => claim.id !== selected?.id && !progress.reviewed.includes(claim.id));
  const openHeld = cas.held.filter((item) => !item.resolution);
  const resolvedHeld = cas.held.filter((item) => item.resolution);
  const heldList = (items: typeof openHeld) =>
    items.map((item) => (
      <li key={item.index}>
        <HeldFacts item={item} />
        {item.resolution && <p>Resolution: {item.resolution}</p>}
        {item.assumptions.length > 0 && <p>Assumptions: {item.assumptions.join('; ')}</p>}
        {editable && !item.resolution && (
          <button
            className="button secondary"
            disabled={pending}
            onClick={() => show({ kind: 'resolve', index: item.index })}
          >
            Resolve
          </button>
        )}
      </li>
    ));
  return (
    <div className="claim-workspace">
      <ReviewLayout
        title={
          <>
            Claims <span className="count">{cas.claims.length}</span>
          </>
        }
        nav={
          <>
            <div className="review-filters">
              <label>
                Search Claims
                <input
                  type="search"
                  value={filter}
                  onChange={(event) => setFilter(event.target.value)}
                  placeholder="ID or text"
                />
              </label>
              <label>
                Filter Claims
                <select value={kind} onChange={(event) => setKind(event.target.value)}>
                  <option value="all">All Claims</option>
                  <option value="unknown">Unknown</option>
                  <option value="inference">Inference</option>
                  <option value="observation">Observation</option>
                  <option value="changed" disabled={!prior.data}>
                    Changed
                  </option>
                  <option value="unreviewed">Unreviewed</option>
                </select>
              </label>
            </div>
            <p className="claim-meta">
              {progress.reviewed.filter((id) => cas.claims.some((claim) => claim.id === id)).length} of {cas.claims.length}{' '}
              reviewed
            </p>
            <button
              className="button secondary"
              data-review-item
              disabled={!nextUnreviewed}
              onClick={() => nextUnreviewed && choose(nextUnreviewed.claim.id)}
            >
              Next Unreviewed Claim
            </button>
            <p>
              <a href="#claim-open-questions">Open Questions ({openHeld.length})</a> ·{' '}
              <a href="#claim-assumptions">Assumptions ({cas.assumptions.length})</a> ·{' '}
              <a href="#claim-coverage">Coverage Map ({Object.keys(cas.coverage).length})</a>
            </p>
            {progress.error && <p role="status">Review progress is unavailable.</p>}
            {sorted.length === 0 && cas.claims.length > 0 && (
              <div className="review-no-results">
                <p role="status">No matching claims.</p>
                <button
                  className="text-button"
                  onClick={(event) => {
                    setKind('all');
                    setFilter('');
                    event.currentTarget.closest('nav')?.querySelector('input')?.focus();
                  }}
                >
                  Clear Filters
                </button>
              </div>
            )}
            <ol className="claim-workspace-list review-items">
              {sorted.map(({ claim }) => (
                <li key={claim.id}>
                  <button
                    type="button"
                    data-review-item
                    className={selected?.id === claim.id ? 'selected' : ''}
                    onClick={() => choose(claim.id)}
                    aria-current={selected?.id === claim.id ? 'true' : undefined}
                  >
                    <span>
                      {progress.reviewed.includes(claim.id) ? '✓ ' : ''}
                      {claim.id}
                    </span>
                    <small>
                      {claim.kind}
                      {changed(claim) ? ' · Changed' : ''}
                    </small>
                    <span>{claim.text}</span>
                  </button>
                </li>
              ))}
            </ol>
            {editable && (
              <button className="button secondary" disabled={pending} onClick={() => show({ kind: 'claim' })}>
                Add Claim
              </button>
            )}
          </>
        }
        actions={
          audit.status === 'awaiting_cas_approval' && (
            <>
              <span>
                {busy
                  ? 'Approval is unavailable while another audit is running.'
                  : approvable
                    ? 'Approval records exactly this version.'
                    : 'Approval opens when the specification is checked and qualified.'}
              </span>
              <button className="button primary" disabled={!approvable || pending} onClick={() => show({ kind: 'approve' })}>
                Approve Specification
              </button>
            </>
          )
        }
      >
        <div className="claim-workspace-body">
          <label>
            Compare With Version
            <select
              value={comparison}
              onChange={(event) => {
                setComparison(event.target.value);
                if (!event.target.value && kind === 'changed') setKind('all');
              }}
            >
              <option value="">No comparison</option>
              {history.data?.versions
                .filter((version) => version.digest !== cas.digest)
                .map((version) => (
                  <option key={version.digest} value={version.digest}>
                    Version {version.version} · {version.digest.slice(0, 12)} · {version.status}
                  </option>
                ))}
            </select>
          </label>
          {history.error && <p>Version history is unavailable.</p>}
          {history.data?.partial && <p>Version history is partial.</p>}
          {prior.error && <p>Comparison is unavailable.</p>}
          {prior.data && (
            <WhatChanged
              changes={casChanges(cas, prior.data)}
              select={(id) => {
                setKind('all');
                setFilter('');
                choose(id);
              }}
            />
          )}
          {selected ? (
            <article id={`claim-${selected.id}`} tabIndex={-1}>
              <div className="section-head">
                <h3>{selected.id}</h3>
                <span className={`kind kind-${selected.kind}`}>{selected.kind}</span>
              </div>
              <p>{selected.text}</p>
              {comparison && prior.data && (
                <div className="notice">
                  <strong>{previous ? (changed(selected) ? 'Changed Claim' : 'Unchanged Claim') : 'Added Claim'}</strong>
                  {previous && changed(selected) && <ClaimDiff before={previous} after={selected} />}
                </div>
              )}
              <h4>Examples</h4>
              {selected.examples.length ? <ExampleList examples={selected.examples} /> : <p>None recorded.</p>}
              <Field name="Assumptions" values={selected.assumptions} />
              <h4>Dependencies</h4>
              {selected.dependsOn.length ? (
                <ul>
                  {selected.dependsOn.map((id) => (
                    <li key={id}>
                      {cas.claims.some((claim) => claim.id === id) ? (
                        <button
                          className="button ghost"
                          onClick={() => {
                            setKind('all');
                            setFilter('');
                            choose(id);
                          }}
                        >
                          {id}
                        </button>
                      ) : (
                        id
                      )}
                    </li>
                  ))}
                </ul>
              ) : (
                <p>None recorded.</p>
              )}
              <h4>Sources</h4>
              {selected.sources.length ? (
                <ul>
                  {selected.sources.map((item, index) => (
                    <li key={`${item.path}-${index}`}>
                      <button className="button ghost" onClick={() => setSource(item)}>
                        {item.path}
                        {item.lines && `:${item.lines[0]}-${item.lines[1]}`}
                      </button>{' '}
                      <small>{basisLabels[item.basis]}</small>
                    </li>
                  ))}
                </ul>
              ) : (
                <p>No sources recorded.</p>
              )}
              {source && (
                <SourcePreview
                  key={`${selected.id}-${source.path}-${source.lines?.join('-')}`}
                  auditId={audit.id}
                  digest={cas.digest}
                  path={source.path}
                  lines={source.lines}
                  autoOpen
                />
              )}
              <div className="section-actions">
                <button className="button secondary" onClick={() => progress.toggle(selected.id)}>
                  <Check size={16} /> {progress.reviewed.includes(selected.id) ? 'Mark Unreviewed' : 'Mark Reviewed'}
                </button>
                <button className="button secondary" onClick={() => ask(`Claim ${selected.id}: ${selected.text}`)}>
                  <MessageSquare size={16} /> Ask About Claim
                </button>
                {editable && (
                  <>
                    <button
                      className="button secondary"
                      disabled={pending}
                      onClick={() => show({ kind: 'claim', claim: selected })}
                    >
                      Edit Claim
                    </button>
                    <button
                      className="button ghost"
                      disabled={pending}
                      onClick={() => show({ kind: 'remove', claim: selected })}
                    >
                      Remove Claim
                    </button>
                  </>
                )}
              </div>
            </article>
          ) : (
            <p>{cas.claims.length ? 'Change the filters to review a claim.' : 'The specification has no claims.'}</p>
          )}
          {prior.data && (
            <section>
              <h3>Removed Claims</h3>
              {prior.data.claims
                .filter((claim) => !cas.claims.some((item) => item.id === claim.id))
                .map((claim) => (
                  <p key={claim.id}>
                    <code>{claim.id}</code> {claim.text}
                  </p>
                ))}
              {prior.data.claims.every((claim) => cas.claims.some((item) => item.id === claim.id)) && <p>None.</p>}
            </section>
          )}
          <section id="claim-open-questions">
            <h3>
              Open Questions <span className="count">{openHeld.length}</span>
            </h3>
            {openHeld.length ? <ul>{heldList(openHeld)}</ul> : <p>None recorded.</p>}
            <h3>Resolved Intent</h3>
            {resolvedHeld.length ? <ul>{heldList(resolvedHeld)}</ul> : <p>None recorded.</p>}
          </section>
          <section id="claim-assumptions">
            <div className="section-head">
              <h3>
                Assumptions <span className="count">{cas.assumptions.length}</span>
              </h3>
              {editable && (
                <button className="button secondary" disabled={pending} onClick={() => show({ kind: 'assumption' })}>
                  Add Assumption
                </button>
              )}
            </div>
            {cas.assumptions.length ? (
              <AssumptionList
                assumptions={cas.assumptions}
                pending={pending}
                edit={editable ? (assumption) => show({ kind: 'assumption', assumption }) : undefined}
                remove={editable ? (assumption) => show({ kind: 'remove-assumption', assumption }) : undefined}
              />
            ) : (
              <p>None recorded.</p>
            )}
          </section>
          <section id="claim-coverage">
            <div className="section-head">
              <h3>
                Specification Coverage Map <span className="count">{Object.keys(cas.coverage).length}</span>
              </h3>
              {editable && (
                <button className="button secondary" disabled={pending} onClick={() => show({ kind: 'coverage' })}>
                  Set Coverage
                </button>
              )}
            </div>
            <p className="claim-meta">Mapping is separate from verification coverage.</p>
            {Object.entries(cas.coverage).map(([path, item]) => (
              <div key={path}>
                <code>{path}</code> — {coverageLabels[item.status]} {item.claimIds.join(', ')}{' '}
                {editable && (
                  <button className="button ghost" disabled={pending} onClick={() => show({ kind: 'coverage', path })}>
                    Edit
                  </button>
                )}
              </div>
            ))}
          </section>
        </div>
      </ReviewLayout>
    </div>
  );
}
function Field({ name, values }: { name: string; values: string[] }) {
  return (
    <>
      <h4>{name}</h4>
      {values.length ? (
        <ul>
          {values.map((value, index) => (
            <li key={index}>{value}</li>
          ))}
        </ul>
      ) : (
        <p>None recorded.</p>
      )}
    </>
  );
}

// What changed from the comparison version: each change as one sentence, with the claims it affects, which select that claim.
function WhatChanged({ changes, select }: { changes: CasChange[]; select: (id: string) => void }) {
  return (
    <section className="notice" aria-labelledby="what-changed-title">
      <h3 id="what-changed-title">What Changed</h3>
      {changes.length ? (
        <ul>
          {changes.map((change, index) => (
            <li key={index}>
              <p>{change.text}</p>
              {change.claimIds.length > 0 && (
                <p className="claim-meta">
                  Affects{' '}
                  {change.claimIds.map((id) => (
                    <button key={id} className="button ghost" aria-label={`Show Claim ${id}`} onClick={() => select(id)}>
                      {id}
                    </button>
                  ))}
                </p>
              )}
            </li>
          ))}
        </ul>
      ) : (
        <p>No change in permitted behaviour, restrictions or assumptions.</p>
      )}
    </section>
  );
}
function ClaimDiff({ before, after }: { before: Claim; after: Claim }) {
  const fields: [string, string, string][] = [
    ['Text', before.text, after.text],
    ['Kind', before.kind, after.kind],
    ['Parent', before.parent ?? 'None', after.parent ?? 'None'],
    ['Sources', before.sources.map(sourceDiff).join('; ') || 'None', after.sources.map(sourceDiff).join('; ') || 'None'],
    ['Examples', before.examples.map(exampleDiff).join('; ') || 'None', after.examples.map(exampleDiff).join('; ') || 'None'],
    ['Assumptions', before.assumptions.join('; ') || 'None', after.assumptions.join('; ') || 'None'],
    ['Dependencies', before.dependsOn.join('; ') || 'None', after.dependsOn.join('; ') || 'None'],
  ];
  return (
    <dl>
      {fields
        .filter(([, old, current]) => old !== current)
        .map(([name, old, current]) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>Previous: {old}</dd>
            <dd>Current: {current}</dd>
          </div>
        ))}
    </dl>
  );
}
function sourceDiff(source: Claim['sources'][number]) {
  return `${sourceLabel(source)} ${basisLabels[source.basis]}`;
}
function exampleDiff(example: Example) {
  return `${exampleLabels[example.kind]}: ${example.start}, ${example.action}, ${example.result}`;
}
