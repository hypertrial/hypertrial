"""The draft audit report: one result row per FAS obligation, the corroborated findings, every gap, and the summary.

build_draft runs once every obligation is settled, at the end of the Implementation Verification Loop. It stores the draft
and makes it the head's report. A result whose inputs are stale is shown with fresh false, and it is a gap rather than
an established result. Publishing, review and export are not here.
"""

from typing import TYPE_CHECKING

from .ledger import Ledger, passes, ref_of
from .records import (
    Audit,
    Check,
    CheckKind,
    FasVersion,
    FindingState,
    Gap,
    GapLabel,
    Handoff,
    Obligation,
    ProofBody,
    Report,
    ReportState,
    ResultKind,
    ResultRow,
    Verdict,
)

if TYPE_CHECKING:
    from .engine import Context


def _gap_digests(ctx: "Context") -> list[str]:
    """Every gap of the audit: the SCL hand-off's gaps, then the gaps the loop recorded, in journal order."""
    events = ctx.events()
    names: list[str] = []
    handoffs = [event.record for event in events if event.kind == "handoff"]
    if handoffs:
        names.extend(ctx.get(handoffs[-1], Handoff).gaps)
    names.extend(event.record for event in events if event.kind == "gap")
    return list(dict.fromkeys(names))


def build_draft(ctx: "Context") -> Report:
    """Store the draft report for the head's FAS and make it the head's report. Every obligation must be settled."""
    head = ctx.head()
    if head.fas is None or head.approved_cas is None:
        raise ValueError("there is no FAS to report on")
    audit = ctx.audit
    fas = ctx.get(head.fas, FasVersion)
    ledger = Ledger(ctx)
    stale = ctx.stale()
    rows: list[ResultRow] = []
    findings: list[str] = []
    gaps = _gap_digests(ctx)
    for digest in fas.obligations:
        obligation = ctx.get(digest, Obligation)
        ref = ref_of(obligation)
        corroborated = [
            (name, finding)
            for name, finding in ledger.findings(digest, ref)
            if finding.state is FindingState.CORROBORATED
        ]
        findings.extend(name for name, _ in corroborated)
        runs = {run_digest: (run, check) for run_digest, run, check in ledger.runs_of(digest, ref)}
        bugs = [item for item in corroborated if item[1].verdict is Verdict.CONTRADICTS]
        supports = [item for item in corroborated if item[1].verdict is Verdict.SUPPORTS]
        chosen = bugs or supports
        obligation_gaps = [name for name, _ in ledger.gaps(digest, ref)]
        if not chosen and not obligation_gaps:
            carried = _carried(ctx, obligation, ref)
            if carried is None:
                raise ValueError(
                    f"{ref} has no result yet: the report is drafted once every obligation is settled"
                )
            rows.append(carried)
            continue
        if not chosen:
            reasons = "; ".join(ctx.get(name, Gap).reason for name in obligation_gaps)
            rows.append(
                ResultRow(
                    obligation=ref,
                    cornerstone=obligation.cornerstone,
                    result=ResultKind.GAP,
                    evidence=obligation.evidence,
                    coverage="none",
                    limits=reasons,
                    applicability="none",
                    fresh=digest not in stale,
                )
            )
            continue
        replay = list(dict.fromkeys(run for _, finding in chosen for run in finding.runs))
        _, check = runs[replay[0]]
        proof = check.kind is not CheckKind.TRACE
        if bugs:
            kind = ResultKind.BUG
            applicability = "model" if proof else "implementation"
        else:
            tied = _tied(ledger, digest, ref, check)
            kind = ResultKind.ESTABLISHED if tied or not proof else ResultKind.MODEL_RESULT_WITH_GAP
            applicability = (
                "model" if kind is ResultKind.MODEL_RESULT_WITH_GAP else "implementation"
            )
        inputs = {
            digest,
            *(name for name, _ in chosen),
            *replay,
            *(runs[r][0].check for r in replay),
        }
        fresh = not (inputs & stale)
        if not fresh:
            # A result on stale inputs is not counted as established: it becomes a gap that says why.
            kind = ResultKind.GAP
            stale_gap = ctx.put(
                Gap(
                    ref=ref,
                    label=GapLabel.INCONCLUSIVE,
                    reason="an input of this result changed since it was found, so the result is stale",
                    depends=[digest],
                )
            )
            gaps.append(stale_gap)
        limits = "; ".join(dict.fromkeys(limit for run in replay for limit in runs[run][0].limits))
        rows.append(
            ResultRow(
                obligation=ref,
                cornerstone=obligation.cornerstone,
                result=kind,
                evidence=obligation.evidence,
                coverage=check.coverage or "not stated",
                limits=limits or "none",
                applicability=applicability,
                fresh=fresh,
                replay=[] if kind is ResultKind.GAP else replay,
            )
        )
    findings = list(dict.fromkeys(findings))
    gaps = list(dict.fromkeys(gaps))
    replay_all = [digest for row in rows for digest in row.replay]
    bugs_found = [row.obligation for row in rows if row.result is ResultKind.BUG]
    if bugs_found:
        summary = (
            f"{len(bugs_found)} supported bug(s), each corroborated by a reproduction and two separate Discriminators: "
            f"{', '.join(bugs_found)}. {len(gaps)} gap record(s) are listed with their labels."
        )
    else:
        summary = (
            "No supported bugs: no obligation has a corroborated mismatch against the approved CAS. Each result holds "
            "only within its coverage, and every gap is listed with its label."
        )
    depends = list(dict.fromkeys([head.approved_cas, head.fas, *findings, *gaps, *replay_all]))
    draft = Report(
        audit=audit.id,
        revision=audit.revision,
        scope=audit.scope,
        cas=head.approved_cas,
        fas=head.fas,
        summary=summary,
        results=rows,
        findings=findings,
        gaps=gaps,
        state=ReportState.DRAFT,
        depends=depends,
    )
    ctx.set_report(ctx.put(draft))
    return draft


def _carried(ctx: "Context", obligation: Obligation, ref: str) -> ResultRow | None:
    """The prior audit's result for an obligation this audit carries over unchanged: shown as a gap that is not fresh,
    until it is re-verified at this audit's revision. None when the prior audit has no such result."""
    prior = ctx.prior_store()
    if prior is None:
        return None
    prior_head = prior.head()
    if prior_head.fas is None or prior_head.report is None:
        return None
    fas = prior.get(prior_head.fas, FasVersion)
    unchanged = [
        item
        for item in (prior.get(digest, Obligation) for digest in fas.obligations)
        if ref_of(item) == ref and item.statement == obligation.statement
    ]
    results = [row for row in prior.get(prior_head.report, Report).results if row.obligation == ref]
    if not unchanged or not results:
        return None
    earlier = prior.get(prior_head.audit, Audit)
    return ResultRow(
        obligation=ref,
        cornerstone=obligation.cornerstone,
        result=ResultKind.GAP,
        evidence=obligation.evidence,
        coverage=results[0].coverage,
        limits=(
            f"Carried over from audit {earlier.id} at revision {earlier.revision} "
            f"(its result was {results[0].result}); not re-verified at revision {ctx.audit.revision}"
        ),
        applicability="none",
        fresh=False,
    )


def _tied(ledger: Ledger, digest: str, ref: str, check: Check) -> bool:
    """Whether a proof's model is tied to the code: the proof names the code its model stands for, and a trace that tests
    the same obligation passed."""
    body = check.body
    if not isinstance(body, ProofBody) or not body.model_of:
        return False
    return any(
        tracing.kind is CheckKind.TRACE and passes(run, tracing, ref)
        for _, run, tracing in ledger.runs_of(digest, ref)
    )
