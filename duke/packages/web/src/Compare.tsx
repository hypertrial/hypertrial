import { useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useParams, useSearchParams } from 'react-router-dom';
import type { Snapshot, ReportEvidence } from '@hypertrial/contracts';
import { getAudit, getReportPage, listProjectAudits } from './api';
import { EvidenceView, evidenceQuery } from './Evidence';
import {
  changedInputs,
  pairObligations,
  partitionObligations,
  refOf,
  uniqueObligations,
  type Obligation,
  type ReportPage,
  type Result,
} from './report-workspace-model';
import { projectHref } from './ProjectPanel';
import { Empty, ErrorNotice } from './ui';
import './report-workspace.css';

async function readReport(id: string) {
  const audit = await getAudit(id);
  if (audit.status !== 'published' || !audit.report || audit.report.state !== 'published')
    throw new Error('Only published reports can be compared.');
  const pages: ReportPage[] = [];
  let offset: number | null = 0;
  while (offset !== null) {
    const page = await getReportPage(id, audit.report.digest, offset);
    if (page.revision !== audit.revision || page.state !== 'published')
      throw new Error('The report does not match the published audit. Reload the comparison.');
    pages.push(page);
    offset = page.next;
  }
  return {
    audit,
    pages,
    obligations: uniqueObligations(pages.flatMap((page) => page.obligations)),
    results: pages.flatMap((page) => page.results),
    missing: pages.flatMap((page) => page.missing),
  };
}

export default function Compare({ data }: { data: Snapshot }) {
  const { id } = useParams();
  const [params, setParams] = useSearchParams();
  const project = data.projects.find((item) => item.id === id);
  const audits = useQuery({ queryKey: ['audits', id], queryFn: () => listProjectAudits(id!), enabled: !!project });
  const published = (audits.data?.audits ?? [])
    .filter((a) => a.status === 'published')
    .sort((a, b) => Date.parse(b.created) - Date.parse(a.created));
  const to = params.get('to') ?? published[0]?.id ?? '';
  const target = useQuery({
    queryKey: ['compare-report', id, to],
    queryFn: () => readReport(to),
    enabled: published.some((a) => a.id === to),
  });
  const prior = target.data?.audit.prior?.auditId;
  const defaultFrom = published.some((a) => a.id === prior && a.id !== to)
    ? prior
    : published[published.findIndex((a) => a.id === to) + 1]?.id;
  const from = params.get('from') ?? defaultFrom ?? '';
  const source = useQuery({
    queryKey: ['compare-report', id, from],
    queryFn: () => readReport(from),
    enabled: published.some((a) => a.id === from) && from !== to && (params.has('from') || target.isSuccess),
  });
  const [manual, setManual] = useState<Record<string, string>>({});
  if (!project)
    return (
      <Empty title="Project Not Found">
        <Link to="/">Return to Home</Link>
      </Empty>
    );
  const change = (key: string, value: string) => {
    setManual({});
    setParams((current) => {
      const next = new URLSearchParams(current);
      next.set(key, value);
      return next;
    });
  };
  const valid = from !== to && published.some((a) => a.id === from) && published.some((a) => a.id === to);
  const left = valid ? source.data : undefined,
    right = valid ? target.data : undefined;
  const leftParts = left && partitionObligations(left.obligations, left.results);
  const rightParts = right && partitionObligations(right.obligations, right.results);
  const automatic = leftParts && rightParts ? pairObligations(leftParts.current, rightParts.current) : [];
  const matchedLeft = new Set(automatic.map(([a]) => refOf(a)));
  const matchedRight = new Set(automatic.map(([, b]) => refOf(b)));
  const leftUnmatched = leftParts?.current.filter((o) => !matchedLeft.has(refOf(o))) ?? [];
  const rightUnmatched = rightParts?.current.filter((o) => !matchedRight.has(refOf(o))) ?? [];
  return (
    <div className="page report-workspace">
      <header className="page-header">
        <Link to={projectHref(project.id)}>‹ {project.name}</Link>
        <h1>Compare Reports</h1>
        <p>Compare published snapshots from this project. A missing finding does not prove a fix.</p>
      </header>
      <ErrorNotice error={audits.error} retry={() => void audits.refetch()} />
      {audits.isPending && <p role="status">Loading reports…</p>}
      {published.length < 2 && audits.isSuccess && <p>Publish two reports in this project to compare them.</p>}
      {published.length >= 2 && (
        <>
          <div className="rw-selectors">
            <label>
              From
              <select value={from} onChange={(event) => change('from', event.target.value)}>
                <option value="">Choose a report</option>
                {published.map((a) => (
                  <option key={a.id} value={a.id}>
                    Audit {a.number} · {a.revision.slice(0, 7)}
                  </option>
                ))}
              </select>
            </label>
            <label>
              To
              <select value={to} onChange={(event) => change('to', event.target.value)}>
                {published.map((a) => (
                  <option key={a.id} value={a.id}>
                    Audit {a.number} · {a.revision.slice(0, 7)}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {(!published.some((a) => a.id === from) || !published.some((a) => a.id === to) || from === to) && (
            <p role="alert">Choose two different published reports in this project.</p>
          )}
          <ErrorNotice error={source.error} retry={() => void source.refetch()} />
          <ErrorNotice error={target.error} retry={() => void target.refetch()} />
          {valid && (target.isPending || source.isPending) && <p role="status">Reading both published snapshots…</p>}
          {left && right && (
            <>
              <div className="rw-columns rw-snapshots">
                <div>
                  <h2>From</h2>
                  <Scope page={left.pages[0]} />
                </div>
                <div>
                  <h2>To</h2>
                  <Scope page={right.pages[0]} />
                </div>
              </div>
              {(left.missing.length > 0 || right.missing.length > 0) && (
                <p role="status">
                  Some report records are unavailable; comparison is incomplete:{' '}
                  {[...left.missing, ...right.missing].join(', ')}
                </p>
              )}
              <p>
                {JSON.stringify(left.pages[0].scope) === JSON.stringify(right.pages[0].scope)
                  ? 'Scope is unchanged.'
                  : 'Scope changed. Review each scope before comparing the outcomes.'}
              </p>
              <p>
                Only unique obligations with identical statements, assumptions and evidence requirements are paired
                automatically.
              </p>
              <h2>Paired Obligations ({automatic.length})</h2>
              {automatic.map(([a, b], index) => (
                <Pair inspect={index === 0} key={`${refOf(a)}-${refOf(b)}`} a={a} b={b} left={left} right={right} />
              ))}
              <h2>Unpaired Obligations</h2>
              {leftUnmatched.length === 0 && rightUnmatched.length === 0 && <p>None.</p>}
              {leftUnmatched.map((a) => (
                <div className="rw-pair" key={refOf(a)}>
                  <Unpaired obligation={a} report={left} />
                  <label>
                    Advisory Pairing
                    <select
                      value={manual[refOf(a)] ?? ''}
                      onChange={(e) => setManual((current) => ({ ...current, [refOf(a)]: e.target.value }))}
                    >
                      <option value="">Unpaired</option>
                      {rightUnmatched.map((b) => (
                        <option
                          key={refOf(b)}
                          value={refOf(b)}
                          disabled={Object.entries(manual).some(([key, value]) => key !== refOf(a) && value === refOf(b))}
                        >
                          {refOf(b)} · {b.statement}
                        </option>
                      ))}
                    </select>
                  </label>
                  {rightUnmatched
                    .filter((b) => refOf(b) === manual[refOf(a)])
                    .map((b) => (
                      <Pair key={refOf(b)} a={a} b={b} left={left} right={right} advisory />
                    ))}
                </div>
              ))}
              {rightUnmatched
                .filter((b) => !Object.values(manual).includes(refOf(b)))
                .map((b) => (
                  <div className="rw-pair" key={refOf(b)}>
                    <p>Only in To</p>
                    <Unpaired obligation={b} report={right} />
                  </div>
                ))}
              <h2>Historical or Replaced Obligations</h2>
              <p>These are excluded from current pairing.</p>
              <div className="rw-columns">
                <Historical label="From" obligations={leftParts?.historical ?? []} results={left.results} />
                <Historical label="To" obligations={rightParts?.historical ?? []} results={right.results} />
              </div>
              <h2>Unavailable Outcomes</h2>
              <p>These obligations have no result record in the loaded report and are excluded from pairing.</p>
              <div className="rw-columns">
                <Historical label="From" obligations={leftParts?.unavailable ?? []} />
                <Historical label="To" obligations={rightParts?.unavailable ?? []} />
              </div>
              <Link
                className="button secondary"
                to={`${projectHref(project.id)}/audits/new?prior=${encodeURIComponent(to)}`}
              >
                Prepare Re-Audit
              </Link>
            </>
          )}
        </>
      )}
    </div>
  );
}
function Historical({ label, obligations, results = [] }: { label: string; obligations: Obligation[]; results?: Result[] }) {
  return (
    <div>
      <h3>{label}</h3>
      {obligations.length ? (
        obligations.map((o) => {
          const note = results.find((row) => row.obligation === refOf(o))?.prior_note;
          return (
            <div key={refOf(o)}>
              <p>
                {o.statement} · <code>{refOf(o)}</code>
              </p>
              {note && <p>Prior Result · {note}</p>}
            </div>
          );
        })
      ) : (
        <p>None recorded.</p>
      )}
    </div>
  );
}
function Scope({ page }: { page: ReportPage }) {
  return (
    <>
      <p>
        Revision: <code>{page.revision}</code>
      </p>
      <p>Scope: {page.scope.paths.length ? page.scope.paths.join(', ') : 'Whole repository'}</p>
      <p>{page.scope.note}</p>
      <p>{page.summary}</p>
    </>
  );
}
type Loaded = Awaited<ReturnType<typeof readReport>>;
function linkedRuns(report: Loaded, ref: string, replay: string[]) {
  const findings = report.pages.flatMap((page) => page.findings).filter((finding) => finding.obligation === ref);
  return [...new Set([...replay, ...findings.flatMap((finding) => finding.runs)])];
}
function Unpaired({ obligation, report }: { obligation: Obligation; report: Loaded }) {
  const result = report.results.find((row) => row.obligation === refOf(obligation));
  return (
    <div>
      <strong>{obligation.statement}</strong>
      <p>
        <code>{refOf(obligation)}</code>
      </p>
      <p>
        Assumptions: {obligation.assumptions.join('; ') || 'None recorded'} · Evidence required: {obligation.evidence}
      </p>
      {result ? (
        <>
          <p>
            Outcome: {result.result.replaceAll('_', ' ')} · Proof Coverage: {result.formal_coverage || 'Not recorded'} · Run Coverage:{' '}
            {result.concrete_coverage || 'Not recorded'} · Limits:{' '}
            {result.limits.join('; ') || 'Not recorded'}
          </p>
          {result.prior_note && <p>Prior Result · {result.prior_note}</p>}
          <EvidenceView
            auditId={report.audit.id}
            digest={report.pages[0].digest}
            runs={linkedRuns(report, result.obligation, result.replay)}
          />
        </>
      ) : (
        <p>Outcome unavailable.</p>
      )}
    </div>
  );
}
function Pair({
  a,
  b,
  left,
  right,
  advisory = false,
  inspect = false,
}: {
  a: Obligation;
  b: Obligation;
  left: Loaded;
  right: Loaded;
  advisory?: boolean;
  inspect?: boolean;
}) {
  const x = left.results.find((r) => r.obligation === refOf(a));
  const y = right.results.find((r) => r.obligation === refOf(b));
  const [checkInputs, setCheckInputs] = useState(inspect);
  const client = useQueryClient();
  const readInputs = async (report: Loaded, runs: string[]) => {
    const records: ReportEvidence[] = [];
    for (const run of runs) {
      // Replayed runs are never native runs, so the record is a run.
      records.push((await client.fetchQuery(evidenceQuery(report.audit.id, report.pages[0].digest, run))) as ReportEvidence);
    }
    return records;
  };
  const before = linkedRuns(left, refOf(a), x?.replay ?? []);
  const after = linkedRuns(right, refOf(b), y?.replay ?? []);
  const comparison = useQuery({
    queryKey: [
      'input-comparison',
      left.audit.id,
      right.audit.id,
      left.pages[0].digest,
      right.pages[0].digest,
      before,
      after,
    ],
    queryFn: async () => changedInputs(await readInputs(left, before), await readInputs(right, after)),
    enabled: checkInputs && before.length > 0 && after.length > 0,
    staleTime: Infinity,
    retry: false,
  });
  const limitsDiffer = x && y && (x.formal_coverage !== y.formal_coverage || x.concrete_coverage !== y.concrete_coverage || x.limits !== y.limits || x.applicability !== y.applicability);
  return (
    <article className="rw-pair">
      <h3>
        {advisory ? 'Advisory Pair' : 'Paired Obligation'} · {refOf(a)} → {refOf(b)}
      </h3>
      {x && y && (
        <p>
          {x.result === y.result ? 'Outcome unchanged' : 'Outcome changed'} · {x.result.replaceAll('_', ' ')} →{' '}
          {y.result.replaceAll('_', ' ')}
        </p>
      )}
      {limitsDiffer && <p className="rw-differences">Coverage, limits or applicability changed.</p>}
      {!before.length || !after.length ? (
        <p>Evidence inputs unavailable on one or both sides.</p>
      ) : !checkInputs ? (
        <button className="text-button" onClick={() => setCheckInputs(true)}>
          Compare Evidence Inputs
        </button>
      ) : comparison.isPending ? (
        <p role="status">Comparing evidence inputs…</p>
      ) : comparison.error ? (
        <p role="status">Some evidence is unavailable. Input comparison is incomplete.</p>
      ) : comparison.data?.length ? (
        <p className="rw-differences">Different inputs · {comparison.data.join(', ')}</p>
      ) : (
        <p>The recorded inputs compared here match. Other conditions may still differ.</p>
      )}
      <div className="rw-columns">
        {(
          [
            [a, x, left, before],
            [b, y, right, after],
          ] as const
        ).map(([o, result, report, runs]) => (
          <div key={report.audit.id}>
            <strong>{o.statement}</strong>
            <p>Assumptions · {o.assumptions.join(', ') || 'None recorded'}</p>
            <p>Evidence required · {o.evidence}</p>
            {result ? (
              <>
                <p>Proof Coverage · {result.formal_coverage || 'Not recorded'}</p>
                <p>Run Coverage · {result.concrete_coverage || 'Not recorded'}</p>
                <p>Limits · {result.limits.join('; ') || 'Not recorded'}</p>
                <p>Applies to · {result.applicability}</p>
                {result.prior_note && <p>Prior Result · {result.prior_note}</p>}
                <EvidenceView auditId={report.audit.id} digest={report.pages[0].digest} runs={runs} />
              </>
            ) : (
              <p>No result recorded.</p>
            )}
            {report.pages
              .flatMap((page) => page.findings)
              .filter((f) => f.obligation === refOf(o))
              .map((f) => (
                <p key={f.digest}>
                  {f.statement} · {f.verdict} · {f.state}
                </p>
              ))}
            {report.pages
              .flatMap((page) => page.gaps)
              .filter((g) => g.ref === refOf(o))
              .map((g) => (
                <p key={g.digest}>
                  {g.label} · {g.reason}
                </p>
              ))}
          </div>
        ))}
      </div>
    </article>
  );
}
