import { useEffect, useState } from 'react';
import { useInfiniteQuery, useQueries, useQuery } from '@tanstack/react-query';
import { Link, useParams, useSearchParams } from 'react-router-dom';
import type { AuditDetail, NativeEvidence, ReportEvidence } from '@hypertrial/contracts';
import { getCas, getReportPage } from './api';
import DecisionDialog from './DecisionDialog';
import ReportFile from './ReportFile';
import SuspectedDefects from './SuspectedDefects';
import { EvidenceView, evidenceQuery, Reference, References, type ReportLinks } from './Evidence';
import { projectHref } from './ProjectPanel';
import { methodLabel, obligationsOfClaim, observedOnly, outcomeCounts, refOf, type Guidance, type Obligation, type Result } from './report-workspace-model';
import { reviewLabel } from './report-model';
import { ErrorNotice } from './ui';
import { ExampleList, ReviewLayout, SourcePreview, useReviewProgress, useWorkspace } from './workspace';
import { basisLabels, costLine } from './audit-model';
import './report-workspace.css';

export function useReportPages(auditId: string, digest: string | undefined) {
  return useInfiniteQuery({
    queryKey: ['report-view', auditId, digest],
    initialPageParam: 0,
    queryFn: ({ pageParam }) => getReportPage(auditId, digest!, pageParam),
    getNextPageParam: (page) => page.next ?? undefined,
    enabled: !!digest,
    staleTime: Infinity,
  });
}

export default function ReportWorkspace({ audit, published }: { audit: AuditDetail; published: boolean }) {
  const { id: projectId } = useParams();
  const digest = audit.report?.digest;
  const pages = useReportPages(audit.id, digest);
  const progress = useReviewProgress(audit.id, 'report', digest ?? '');
  const { ask } = useWorkspace();
  const [params, setParams] = useSearchParams();
  const [completing, setCompleting] = useState(false);
  const [filter, setFilter] = useState('');
  const [viewFilter, setViewFilter] = useState('all');
  const [notice, setNotice] = useState<string>();
  const all = pages.data?.pages ?? [];
  const first = all[0];
  const cas = useQuery({
    queryKey: ['report-cas', audit.id, first?.cas],
    queryFn: () => getCas(audit.id, first!.cas),
    enabled: !!first?.cas,
    staleTime: Infinity,
  });
  const results = all.flatMap((page) => page.results);
  const obligations = all.flatMap((page) => page.obligations);
  const findings = all.flatMap((page) => page.findings);
  const guidance = all.flatMap((page) => page.guidance);
  const rejected = all.flatMap((page) => page.rejected);
  const gaps = all.flatMap((page) => page.gaps);
  const deepLink = params.get('finding') ?? progress.selected;
  const requested =
    findings.find((item) => item.id === deepLink)?.digest ??
    deepLink ??
    results.find((row) => row.fresh && row.result === 'bug')?.obligation ??
    results.find((row) => row.fresh && (row.result === 'gap' || row.result === 'model_result_with_gap'))?.obligation ??
    results[0]?.obligation ??
    findings[0]?.digest ??
    gaps[0]?.digest;
  const byObligation = new Map(results.map((row) => [row.obligation, row]));
  const byReference = new Map(obligations.map((item) => [refOf(item), item]));
  const loaded =
    requested &&
    (byObligation.has(requested) ||
      findings.some((item) => item.digest === requested) ||
      gaps.some((item) => item.digest === requested));
  useEffect(() => {
    if (deepLink && !loaded && pages.hasNextPage && !pages.isFetchingNextPage && !pages.isFetchNextPageError)
      void pages.fetchNextPage();
  }, [deepLink, loaded, pages.hasNextPage, pages.isFetchingNextPage, pages.isFetchNextPageError, pages.fetchNextPage]);
  const open = (id: string) => {
    progress.select(id);
    setParams(
      (current) => {
        const next = new URLSearchParams(current);
        next.set('finding', id);
        return next;
      },
      { preventScrollReset: true }
    );
  };
  if (!digest)
    return (
      <section>
        <h2>Report</h2>
        <p>The report is not ready to show.</p>
      </section>
    );
  const counts = outcomeCounts(results, gaps.length);
  const statusOf = (ref: string) => {
    const row = byObligation.get(ref);
    return row ? (row.fresh ? 'current' : 'historical') : 'unavailable';
  };
  // A nav item: a result, a finding or a gap record. A cornerstone gap carries a marker.
  type Entry = { id: string; text?: string; group: string; label: string; search: string; status: string; priority: number; marker?: string };
  const entries: Entry[] = [
    ...results.map((row) => ({
      id: row.obligation,
      text: byReference.get(row.obligation)?.statement,
      group: row.result,
      label: `${row.result.replaceAll('_', ' ')} · ${row.obligation}`,
      search: `${row.obligation} ${row.result} ${byReference.get(row.obligation)?.statement ?? ''}`,
      status: row.fresh ? 'current' : 'historical',
      priority: row.result === 'bug' ? 0 : row.result === 'gap' || row.result === 'model_result_with_gap' ? 1 : 3,
    })),
    ...findings.map((row) => ({
      id: row.digest,
      text: row.statement,
      group: 'finding',
      label: `Finding · ${row.id}`,
      search: `${row.id} ${row.statement} ${row.obligation}`,
      status: statusOf(row.obligation),
      priority: row.verdict === 'contradicts' ? 0 : 2,
    })),
    ...gaps.map((row) => ({
      id: row.digest,
      text: row.reason,
      group: 'record',
      label: `Gap Record · ${row.ref}`,
      marker: row.cornerstone ? 'Cornerstone' : undefined,
      search: `${row.ref} ${row.reason} ${row.label}`,
      status: statusOf(row.ref),
      priority: 1,
    })),
  ].sort((a, b) => a.priority - b.priority);
  const shown = entries.filter(
    (entry) =>
      entry.search.toLowerCase().includes(filter.trim().toLowerCase()) &&
      (viewFilter === 'all' ||
        (viewFilter === 'unreviewed'
          ? !progress.reviewed.includes(entry.id)
          : (entry.status === viewFilter &&
              (entry.status !== 'historical' || !['finding', 'record'].includes(entry.group))) ||
            (entry.group === viewFilter && (entry.status === 'current' || entry.group === 'record'))))
  );
  // Filtering previews a visible item without overwriting the saved selection or deep link.
  const filtering = viewFilter !== 'all' || !!filter.trim();
  // A link to an item the filters hide clears them, so the item opens rather than the first visible one.
  const select = (id: string) => {
    if (!shown.some((entry) => entry.id === id)) {
      setFilter('');
      setViewFilter('all');
    }
    open(id);
  };
  const selected = filtering && !shown.some((entry) => entry.id === requested) ? shown[0]?.id : requested;
  const result = selected ? byObligation.get(selected) : undefined;
  const finding = findings.find((item) => item.digest === selected);
  const gap = gaps.find((item) => item.digest === selected);
  const obligation = byReference.get(result?.obligation ?? finding?.obligation ?? gap?.ref ?? '');
  const groups = [
    ['bug', 'Bugs', counts.bugs],
    ['gap', 'Gap Outcomes', counts.gapOutcomes],
    ['established', 'Established', counts.established],
    ['model_result_with_gap', 'Model Only', counts.model],
    ['record', 'Gap Records', counts.gapRecords],
    ['historical', 'Historical Outcomes', counts.historical],
  ] as const;
  const related = findings.filter((item) => item.obligation === result?.obligation);
  const relatedGaps = gaps.filter((item) => item.ref === result?.obligation);
  const reproductions = related.flatMap((item) =>
    item.reproduction && item.state === 'corroborated' && item.verdict === 'contradicts' ? [item.reproduction] : []
  );
  const runs = [...new Set([...reproductions, ...(result?.replay ?? []), ...related.flatMap((f) => f.runs)])];
  const smallest = related.flatMap((item) => (item.reduced && item.reproduction ? [{ original: item.reproduction, reduced: item.reduced }] : []))[0];
  // The report's own items open by their selection.
  // shortcut: links reach loaded items only, so an item on a later page reads as plain text until Load More, upgrade when report-view can open an item by digest.
  const links: ReportLinks = { open: select, reachable: (ref) => byObligation.has(ref), findings };
  const nav = (
    <div className="rw-nav">
      <div className="review-filters">
        <label>
          Search Report
          <input type="search" placeholder="ID or text" value={filter} onChange={(event) => setFilter(event.target.value)} />
        </label>
        <label>
          Filter Items
          <select value={viewFilter} onChange={(event) => setViewFilter(event.target.value)}>
            <option value="all">All Items</option>
            <option value="current">Current</option>
            {groups.map(([group, label]) => (
              <option key={group} value={group}>
                {label}
              </option>
            ))}
            <option value="unavailable">Status Unavailable</option>
            <option value="unreviewed">Unreviewed</option>
          </select>
        </label>
      </div>
      <p>
        {entries.filter((entry) => progress.reviewed.includes(entry.id)).length} of {entries.length} loaded items reviewed
      </p>
      <div className="review-items">
        {(['current', 'unavailable', 'historical'] as const).map(
          (status) =>
            shown.some((entry) => entry.status === status) && (
              <div key={status}>
                <h4>
                  {status === 'historical'
                    ? 'Historical or Replaced'
                    : status === 'unavailable'
                      ? 'Status Unavailable'
                      : 'Current'}
                </h4>
                {shown
                  .filter((entry) => entry.status === status)
                  .map((entry) => (
                    <button
                      key={entry.id}
                      data-review-item
                      aria-current={selected === entry.id ? 'true' : undefined}
                      onClick={() => select(entry.id)}
                      data-group={entry.group}
                    >
                      <strong>
                        {progress.reviewed.includes(entry.id) ? '✓ ' : ''}
                        {entry.marker && <span className="rw-cornerstone">{entry.marker} </span>}
                        {entry.label}
                      </strong>
                      <span>{entry.text}</span>
                    </button>
                  ))}
              </div>
            )
        )}
      </div>
      {!shown.length && (
        <div className="review-no-results">
          <p role="status">No loaded items match.</p>
          {filtering && (
            <button
              className="text-button"
              onClick={(event) => {
                setFilter('');
                setViewFilter('all');
                event.currentTarget.closest('nav')?.querySelector('input')?.focus();
              }}
            >
              Clear Filters
            </button>
          )}
        </div>
      )}
      <SuspectedDefects items={first?.suspected ?? []} />
      <details className="rw-rejected">
        <summary>Rejected Findings · {rejected.length}</summary>
        {rejected.map((item) => (
          <div key={item.digest} className="rw-finding">
            <p>{item.statement}</p>
            <dl className="rw-facts">
              <div>
                <dt>Obligation</dt>
                <dd>
                  <code>{item.obligation}</code>
                </dd>
              </div>
              <div>
                <dt>Proposed Verdict</dt>
                <dd>{item.verdict}</dd>
              </div>
            </dl>
            <ul>
              {item.critiques.map((critique, i) => (
                <li key={i}>
                  <strong>{reviewLabel(critique)}</strong> · {critique.verdict}: {critique.notes}
                </li>
              ))}
            </ul>
            <EvidenceView
              auditId={audit.id}
              digest={digest}
              runs={item.runs}
              statement={byReference.get(item.obligation)?.statement}
              links={links}
            />
          </div>
        ))}
      </details>
      {pages.hasNextPage && (
        <button className="button secondary" disabled={pages.isFetchingNextPage} onClick={() => void pages.fetchNextPage()}>
          Load More
        </button>
      )}
    </div>
  );
  const actions = !published && (
    <>
      <span>
        {pages.hasNextPage
          ? `Loaded ${entries.length} of ${first?.total} items. Completion publishes the entire report.`
          : `${entries.filter((entry) => progress.reviewed.includes(entry.id)).length} of ${entries.length} items reviewed · Completion publishes this report.`}
      </span>
      <button className="button primary" disabled={!first || !!pages.error} onClick={() => setCompleting(true)}>
        Mark Review Complete
      </button>
    </>
  );
  return (
    <section className="report-workspace">
      <header>
        <div className="section-head">
          <h2>{published ? 'Published Report' : 'Report Review'}</h2>
          {published && (
            <div className="section-actions">
              {projectId && (
                <Link
                  className="button secondary"
                  to={`${projectHref(projectId)}/compare?to=${encodeURIComponent(audit.id)}`}
                >
                  Compare Reports
                </Link>
              )}
              <ReportFile auditId={audit.id} htmlPath={audit.report?.htmlPath} />
            </div>
          )}
        </div>
        {first && (
          <>
            <p>{first.summary}</p>
            <p>
              <strong>Cost Not Tied to an Obligation</strong> · {costLine(first.unattributed)}
            </p>
            <p>
              Scope · {first.scope.paths.length ? first.scope.paths.join(', ') : 'Whole repository'}
              {first.scope.note && ' · ' + first.scope.note}
            </p>
            {pages.hasNextPage && <p>Totals cover loaded items only.</p>}
            <div className="rw-counts" role="group" aria-label="Filter report items">
              {groups.map(([group, label, count]) => (
                <button
                  key={group}
                  data-group={group}
                  disabled={count === 0 && viewFilter !== group}
                  aria-pressed={viewFilter === group}
                  onClick={() => {
                    const filter = viewFilter === group ? 'all' : group;
                    setViewFilter(filter);
                    setFilter('');
                    const match = entries.find(
                      (entry) =>
                        filter === 'all' ||
                        (filter === 'historical'
                          ? entry.status === filter && entry.group !== 'record' && entry.group !== 'finding'
                          : entry.group === filter && (filter === 'record' || entry.status === 'current'))
                    );
                    if (match) open(match.id);
                  }}
                >
                  <strong>{count}</strong>
                  {count === 1 ? label.replace(/s$/, '') : label}
                </button>
              ))}
            </div>
          </>
        )}
      </header>
      <ErrorNotice
        error={pages.error}
        retry={() => (pages.isFetchNextPageError ? void pages.fetchNextPage() : void pages.refetch())}
      />
      <ErrorNotice error={progress.error} />
      {notice && <p role="status">{notice}</p>}
      {pages.isPending && <p role="status">Loading report…</p>}
      {first && (
        <ReviewLayout title="Report Items" nav={nav} actions={actions}>
          <div className="rw-detail">
            {all.some((page) => page.missing.length) && (
              <p role="status">Some report records are unavailable: {all.flatMap((page) => page.missing).join(', ')}</p>
            )}
            {pages.hasNextPage && <p>Showing loaded report items. Load more to review the complete report.</p>}
            {!result && !finding && !gap && (
              <p>
                {selected
                  ? 'This item is not in the loaded report.'
                  : filtering
                    ? 'No matching report items.'
                    : 'No report items recorded.'}
              </p>
            )}
            {result && (
              <div className="rw-result-label">
                <strong data-group={result.fresh ? result.result : 'historical'}>
                  {result.result === 'bug' ? 'Supported bug' : result.result.replaceAll('_', ' ')}
                </strong>
                <code>{result.obligation}</code>
                <span>{result.fresh ? 'Current' : 'Out of date'}</span>
              </div>
            )}
            {obligation && <h3 className="rw-statement">{obligation.statement}</h3>}
            {result && (
              <>
                {related.map((item) => (
                  <div key={item.digest} className="rw-finding">
                    <p>{item.statement}</p>
                    <small>
                      <button className="text-button" onClick={() => select(item.digest)}>
                        {item.id}
                      </button>{' '}
                      · {item.verdict} · {item.state}
                      {item.reproduction && (
                        <>
                          {' '}
                          · Reproduction <code title={item.reproduction}>{item.reproduction.slice(0, 10)}</code>
                        </>
                      )}
                    </small>
                  </div>
                ))}
                {guidance
                  .filter((item) => related.some((finding) => finding.digest === item.finding))
                  .map((item) => (
                    <Proposal key={item.digest} item={item} requirement={result.obligation} />
                  ))}
                {relatedGaps.map((item) => (
                  <p key={item.digest}>
                    {item.label} · {item.reason}
                  </p>
                ))}
                <ResultFacts
                  auditId={audit.id}
                  digest={digest}
                  result={result}
                  runs={runs}
                  claimIds={obligation?.claim_ids ?? []}
                  smallest={smallest}
                />
                <EvidenceView
                  auditId={audit.id}
                  digest={digest}
                  runs={runs}
                  conflicts={result.conflicts}
                  statement={obligation?.statement}
                  highlightFor={result.fresh && result.result === 'bug' ? result.obligation : undefined}
                  links={links}
                />
                {pages.hasNextPage && <p>More related records may appear on later pages.</p>}
              </>
            )}
            {finding && (
              <>
                <h3>Finding · {finding.id}</h3>
                <p>{finding.statement}</p>
                <p>
                  {finding.verdict} · {finding.state} ·{' '}
                  {statusOf(finding.obligation) === 'historical'
                    ? 'Historical or replaced'
                    : statusOf(finding.obligation) === 'unavailable'
                      ? 'Freshness unavailable'
                      : 'Current'}
                </p>
                <p>
                  Obligation · <Reference id={finding.obligation} links={links} />
                </p>
                {finding.reproduction && (
                  <p>
                    Reproduction: <code>{finding.reproduction}</code>
                  </p>
                )}
                {guidance
                  .filter((item) => item.finding === finding.digest)
                  .map((item) => (
                    <Proposal key={item.digest} item={item} requirement={finding.obligation} />
                  ))}
                <EvidenceView
                  auditId={audit.id}
                  digest={digest}
                  runs={finding.runs}
                  statement={obligation?.statement}
                  highlightFor={finding.obligation}
                  links={links}
                />
              </>
            )}
            {gap && (
              <>
                <h3>Gap Record · {gap.label}</h3>
                {gap.cornerstone && (
                  <p>
                    <span className="rw-cornerstone">Cornerstone</span>
                  </p>
                )}
                <p>
                  {statusOf(gap.ref) === 'historical'
                    ? 'Historical or replaced'
                    : statusOf(gap.ref) === 'unavailable'
                      ? 'Freshness unavailable'
                      : 'Current'}
                </p>
                <p>{gap.reason}</p>
                <p>
                  {gap.ref.includes('@') ? 'Obligation' : 'Claim'} · <Reference id={gap.ref} links={links} />
                </p>
                <p>
                  Affected Claims · {gap.affected_claims.length}
                </p>
                <Specification
                  auditId={audit.id}
                  casDigest={first.cas}
                  claimIds={gap.affected_claims}
                  cas={cas.data}
                  error={cas.error}
                  obligations={obligations}
                  links={links}
                />
              </>
            )}
            {obligation && obligation.assumptions.length > 0 && <p>Assumptions · {obligation.assumptions.join(', ')}</p>}
            {obligation && !gap && (
              <>
                {statusOf(refOf(obligation)) === 'current' ? (
                  <Specification
                    auditId={audit.id}
                    casDigest={first.cas}
                    claimIds={obligation.claim_ids}
                    cas={cas.data}
                    error={cas.error}
                    obligations={obligations}
                    links={links}
                  />
                ) : (
                  <p className="notice">
                    The original specification mapping is unavailable for this historical or unverified result. Referenced
                    claims · {obligation.claim_ids.join(', ') || 'None'}
                  </p>
                )}
              </>
            )}
            {(result || finding || gap) && selected && (
              <div className="section-actions">
                <button className="button secondary" onClick={() => progress.toggle(selected)}>
                  {progress.reviewed.includes(selected) ? 'Mark Unreviewed' : 'Mark Reviewed'}
                </button>
                <button className="button secondary" onClick={() => ask(`Report item ${selected}`)}>
                  Ask About This
                </button>
              </div>
            )}
          </div>
        </ReviewLayout>
      )}
      {completing && (
        <DecisionDialog
          kind="review.complete"
          audit={audit}
          digest={digest}
          close={() => setCompleting(false)}
          refused={setNotice}
        />
      )}
    </section>
  );
}

// The claims an item rests on: each with the obligations that cite it, its examples, and the pinned source of each.
function Specification({
  auditId,
  casDigest,
  claimIds,
  cas,
  error,
  obligations,
  links,
}: {
  auditId: string;
  casDigest: string;
  claimIds: string[];
  cas: Awaited<ReturnType<typeof getCas>> | undefined;
  error: unknown;
  obligations: Obligation[];
  links: ReportLinks;
}) {
  const claims = cas?.claims.filter((claim) => claimIds.includes(claim.id)) ?? [];
  // An assumption is its ID and its text, so a reader need not look it up in the specification.
  const assumptionLabel = (id: string) => {
    const text = cas?.assumptions.find((item) => item.id === id)?.text;
    return text ? `${id}: ${text}` : id;
  };
  return (
    <section className="rw-mapping">
      <h3>Specification Mapping</h3>
      <ErrorNotice error={error} />
      {!cas && !error && <p>Loading specification…</p>}
      {cas && claims.length === 0 && <p>No mapped claims available.</p>}
      {claims.map((claim) => {
        const citing = obligationsOfClaim(claim.id, obligations);
        return (
          <div key={claim.id}>
            <p>
              <code>{claim.id}</code> · {claim.text} · {claim.kind}
            </p>
            {citing.length > 0 && (
              <p>
                Obligations · <References refs={citing} links={links} />
              </p>
            )}
            {claim.examples.length > 0 && <ExampleList examples={claim.examples} />}
            {claim.assumptions.length > 0 && <p>Assumptions: {claim.assumptions.map(assumptionLabel).join('; ')}</p>}
            {claim.dependsOn.length > 0 && <p>Dependencies: {claim.dependsOn.join(', ')}</p>}
            {claim.sources.map((source, i) => (
              <details key={`${source.path}-${i}`}>
                <summary>
                  {source.path}
                  {source.lines && `:${source.lines.join('–')}`} <small>{basisLabels[source.basis]}</small>
                </summary>
                <SourcePreview auditId={auditId} digest={casDigest} path={source.path} lines={source.lines} />
              </details>
            ))}
          </div>
        );
      })}
    </section>
  );
}

// A result's facts, each on its own: verdict, method, what it applies to, coverage and freshness. The method is read from the checks
// of the runs the result rests on, and an established result observed only in traces or relations says so.
function ResultFacts({
  auditId,
  digest,
  result,
  runs,
  claimIds,
  smallest,
}: {
  auditId: string;
  digest: string;
  result: Result;
  runs: string[];
  claimIds: string[];
  smallest?: { original: string; reduced: string };
}) {
  const evidence = useQueries({ queries: runs.map((run) => evidenceQuery(auditId, digest, run)) });
  const kinds = evidence.flatMap((query) => (query.data && 'check' in query.data ? [query.data.check.kind] : []));
  const loaded = evidence.every((query) => query.data || query.error);
  const complete = evidence.every((query) => query.data);
  const observed = complete && result.result === 'established' && observedOnly(kinds);
  return (
    <>
      <dl className="rw-facts">
        {smallest && (
          <div>
            <dt>Smallest Reproduction</dt>
            <dd>
              <SmallestReproduction auditId={auditId} digest={digest} original={smallest.original} reduced={smallest.reduced} />
            </dd>
          </div>
        )}
        <div>
          <dt>Verdict</dt>
          <dd>{result.result === 'bug' ? 'Supported bug' : result.result.replaceAll('_', ' ')}</dd>
        </div>
        {(result.disputed ?? []).length > 0 && (
          <div className="rw-disputed">
            <dt>Requirement Disputed</dt>
            <dd>
              <small>Its sources disagree about a requirement this bug rests on, and no one has settled it. It is still a bug.</small>
              <ul>
                {(result.disputed ?? []).map((item) => (
                  <li key={item.question}>
                    {item.question}
                    {(['a', 'b', null] as const).map((side) => item.sources.some((source) => (source.side ?? null) === side) && (
                      <div key={side ?? 'none'}>
                        <small>
                          {side === 'a' ? 'One side' : side === 'b' ? 'The other' : 'Side not recorded'}: {item.sources.filter((source) => (source.side ?? null) === side).map((source) => source.path + (source.lines ? `:${source.lines[0]}-${source.lines[1]}` : '')).join(', ')}
                        </small>
                      </div>
                    ))}
                  </li>
                ))}
              </ul>
            </dd>
          </div>
        )}
        <div>
          <dt>Evidence Standard</dt>
          <dd>{evidenceStandard[result.evidence]}</dd>
        </div>
        <div>
          <dt>Method</dt>
          <dd>
            {!loaded ? 'Loading…' : evidence.some((query) => query.error) ? 'Unavailable' : methodLabel(kinds)}
            {observed && (
              <>
                <br />
                <small>Observed within the executions run, not proven for all inputs.</small>
              </>
            )}
          </dd>
        </div>
        <div>
          <dt>Applies To</dt>
          <dd>
            {result.applicability}
            {claimIds.length > 0 && <> · Claims {claimIds.join(', ')}</>}
          </dd>
        </div>
        <div>
          <dt>Coverage</dt>
          <dd>
            Proof · {result.formal_coverage || 'Not recorded'}
            <br />
            Run · {result.concrete_coverage || 'Not recorded'}
          </dd>
        </div>
        <div>
          <dt>Freshness</dt>
          <dd>{result.fresh ? 'Fresh' : 'Stale'}</dd>
        </div>
        <div>
          <dt>Cost</dt>
          <dd>{costLine(result.cost)}</dd>
        </div>
        <div>
          <dt>Not Covered</dt>
          <dd>
            {result.limits.length ? (
              <ul>
                {result.limits.map((limit, i) => (
                  <li key={i}>{limit}</li>
                ))}
              </ul>
            ) : (
              'None recorded'
            )}
          </dd>
        </div>
        {result.conflicts.length > 0 && (
          <div>
            <dt>Conflicting Evidence</dt>
            <dd>{result.conflicts.length}</dd>
          </div>
        )}
      </dl>
      {result.result === 'established' && loaded && !observed && <p>Established within the recorded checks and their limits.</p>}
    </>
  );
}

const evidenceStandard: Record<Result['evidence'], string> = {
  behavioral: 'Behavioral · observed in executions, not proven for every input',
  proof: 'Proof · holds for every input the checker covers',
};

// A proposed fix for a supported bug. Nothing applies it: it names the requirement it addresses and the run that shows the mismatch.
function Proposal({ item, requirement }: { item: Guidance; requirement: string }) {
  return (
    <div className="rw-finding">
      <h4>Proposed Fix (Not Applied)</h4>
      <p>{item.proposal}</p>
      <small>
        Requirement <code>{requirement}</code> · Witness Run <code title={item.witness}>{item.witness.slice(0, 10)}</code>
      </small>
    </div>
  );
}

// The steps of the original trace and of its smallest reproduction; the reduced run is opened from the evidence below.
function SmallestReproduction({ auditId, digest, original, reduced }: { auditId: string; digest: string; original: string; reduced: string }) {
  const before = useQuery(evidenceQuery(auditId, digest, original));
  const after = useQuery(evidenceQuery(auditId, digest, reduced));
  return (
    <>
      {stepCount(before.data)} → {stepCount(after.data)} steps · <code title={reduced}>Run {reduced.slice(0, 10)}</code>
    </>
  );
}

function stepCount(evidence?: ReportEvidence | NativeEvidence): string {
  if (!evidence || !('check' in evidence)) return '…';
  return evidence.check.kind === 'trace' ? String(evidence.check.body.steps.length) : 'no';
}
