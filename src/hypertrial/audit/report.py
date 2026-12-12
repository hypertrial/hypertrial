"""The draft audit report: one result row per FAS obligation, the corroborated findings, every gap, and the summary.

build_draft runs once every obligation is settled, at the end of the Implementation Verification Loop. It stores the draft
and makes it the head's report. A result whose inputs are stale is shown with fresh false, and it is a gap rather than
an established result. Publishing, review and export are not here.
"""

from collections import Counter
from typing import TYPE_CHECKING

from .ledger import Ledger, passes, ref_of, unmatched, validated
from .records import (
    CasVersion,
    Check,
    CheckKind,
    Claim,
    Construct,
    Evidence,
    FasVersion,
    Finding,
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
    RunRecord,
    TraceBody,
    Verdict,
)

if TYPE_CHECKING:
    from .engine import Context

REPLACED = "the CAS amendment replaced this obligation, so its finding is stale"


def _gap_digests(ctx: "Context") -> list[str]:
    """Every gap of the audit: the SCL hand-off's gaps, then the gaps the loop recorded, in journal order."""
    events = ctx.events()
    names: list[str] = []
    handoffs = [event.record for event in events if event.kind == "handoff"]
    if handoffs:
        names.extend(ctx.get(handoffs[-1], Handoff).gaps)
    names.extend(event.record for event in events if event.kind == "gap")
    return list(dict.fromkeys(names))


def _replaced(
    ctx: "Context", current: set[str], stale: frozenset[str]
) -> dict[str, tuple[str, list[str]]]:
    """The obligations a CAS amendment replaced that had corroborated findings, by ref: the obligation's digest and the
    digests of its findings. Each finding is stale, and its obligation is named by the checks its runs replay."""
    found: dict[str, tuple[str, list[str]]] = {}
    for name in sorted(stale):
        try:
            finding = ctx.get(name, Finding)
        except ValueError:
            continue  # a stale record of another kind
        if finding.state is not FindingState.CORROBORATED or finding.obligation in current:
            continue
        if finding.obligation not in found:
            known = {
                ref_of(ctx.get(digest, Obligation)): digest
                for run in finding.runs
                for digest in ctx.get(ctx.get(run, RunRecord).check, Check).depends
            }
            found[finding.obligation] = (known[finding.obligation], [])
        found[finding.obligation][1].append(name)
    return found


def _prior_notes(ctx: "Context") -> dict[tuple[str, str], str]:
    """A note for each obligation the prior audit's published report settled, keyed by ID and statement: the prior result
    does not carry over to this revision, so a GAP row for the same obligation says so."""
    prior = ctx.prior_store()
    if prior is None:
        return {}
    digest = prior.head().report
    if digest is None:
        return {}
    report = prior.get(digest, Report)
    if report.state is not ReportState.PUBLISHED:
        return {}
    fas = prior.get(report.fas, FasVersion)
    obligations = {
        ref_of(item): item for item in (prior.get(d, Obligation) for d in fas.obligations)
    }
    notes: dict[tuple[str, str], str] = {}
    for row in report.results:
        if row.result is not ResultKind.GAP:
            item = obligations[row.obligation]
            notes[(item.id, item.statement)] = (
                f"The prior audit {ctx.audit.prior} at revision {report.revision} reported this obligation as "
                f"{row.result}; that result is stale for this revision."
            )
    return notes


def _noted(
    ctx: "Context",
    notes: dict[tuple[str, str], str],
    gaps: list[str],
    digest: str,
    obligation: Obligation,
    row: ResultRow,
) -> ResultRow:
    """A GAP row whose obligation the prior audit settled is not fresh, its limits name the prior result, and a gap
    record carries the same sentence so the review shows it."""
    note = notes.get((obligation.id, obligation.statement))
    if note is None or row.result is not ResultKind.GAP:
        return row
    gaps.append(
        ctx.put(Gap(ref=row.obligation, label=GapLabel.INCONCLUSIVE, reason=note, depends=[digest]))
    )
    limits = note if row.limits == "none" else f"{row.limits}; {note}"
    return row.model_copy(update={"fresh": False, "limits": limits})


def build_draft(ctx: "Context") -> Report:
    """Store the draft report for the head's FAS and make it the head's report. Every obligation must be settled.

    A result is a corroborated contradiction (a bug) or corroborated support, and only a trace contradiction is a bug. A
    refuted proof is a model result. Support on an obligation whose evidence is proof needs a validated proof, and it is
    established only when a passing trace reaches the code the proof's model stands for.
    """
    head = ctx.head()
    if head.fas is None or head.approved_cas is None:
        raise ValueError("there is no FAS to report on")
    fas = ctx.get(head.fas, FasVersion)
    ledger = Ledger(ctx)
    stale = ctx.stale()
    rows: list[ResultRow] = []
    findings: list[str] = []
    rejected = 0
    current = {ref_of(ctx.get(digest, Obligation)) for digest in fas.obligations}
    claims = {ctx.get(digest, Claim).id for digest in ctx.get(head.approved_cas, CasVersion).claims}
    gaps = [gap for gap in _gap_digests(ctx) if ctx.get(gap, Gap).ref in current | claims]
    notes = _prior_notes(ctx)
    for digest in fas.obligations:
        obligation = ctx.get(digest, Obligation)
        ref = ref_of(obligation)
        rejected += sum(
            1
            for _, finding in ledger.findings(digest, ref)
            if finding.state is FindingState.REJECTED
        )
        # A prior-result note this builder wrote earlier is not a reason of its own, so a rebuilt draft is the same.
        obligation_gaps = [
            name for name, gap in ledger.gaps(digest, ref) if gap.reason not in notes.values()
        ]
        every = [
            (name, finding)
            for name, finding in ledger.findings(digest, ref)
            if finding.state is FindingState.CORROBORATED
        ]
        # A re-verified obligation reports its fresh finding; a stale one is shown only when nothing else settles it.
        corroborated = [item for item in every if item[0] not in stale] or (
            [] if obligation_gaps else every
        )
        findings.extend(name for name, _ in corroborated)
        runs = {run_digest: (run, check) for run_digest, run, check in ledger.runs_of(digest, ref)}
        bugs = [item for item in corroborated if item[1].verdict is Verdict.CONTRADICTS]
        supports = [item for item in corroborated if item[1].verdict is Verdict.SUPPORTS]
        chosen = bugs or supports
        if not chosen and not obligation_gaps:
            raise ValueError(
                f"{ref} has no result yet: the report is drafted once every obligation is settled"
            )
        replay = list(dict.fromkeys(run for _, finding in chosen for run in finding.runs))
        proofs = [run for run in replay if runs[run][1].kind is not CheckKind.TRACE]
        proven = any(validated(runs[run][0]) for run in proofs)
        if not chosen or (obligation.evidence is Evidence.PROOF and not proven and not bugs):
            reason = "; ".join(ctx.get(name, Gap).reason for name in obligation_gaps) or (
                f"{ref} needs a validated proof, and its runs show none"
            )
            rows.append(
                _noted(
                    ctx,
                    notes,
                    gaps,
                    digest,
                    obligation,
                    ResultRow(
                        obligation=ref,
                        cornerstone=obligation.cornerstone,
                        result=ResultKind.GAP,
                        evidence=obligation.evidence,
                        coverage="none",
                        limits=reason,
                        applicability="none",
                        fresh=digest not in stale,
                    ),
                )
            )
            continue
        if bugs:
            # A bug is a trace whose observation did not match and was reproduced; a refuted proof alone is a model result.
            trace_bug = any(
                runs[run][1].kind is CheckKind.TRACE and bool(unmatched(*runs[run], ref))
                for _, finding in bugs
                for run in finding.runs
            )
            kind = ResultKind.BUG if trace_bug else ResultKind.MODEL_RESULT_WITH_GAP
        else:
            tie = _tying(runs, ref, replay, stale)
            if tie is not None and tie not in replay:
                replay.append(tie)
            kind = (
                ResultKind.ESTABLISHED
                if tie is not None or not proofs
                else ResultKind.MODEL_RESULT_WITH_GAP
            )
        applicability = "model" if kind is ResultKind.MODEL_RESULT_WITH_GAP else "implementation"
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
            _noted(
                ctx,
                notes,
                gaps,
                digest,
                obligation,
                ResultRow(
                    obligation=ref,
                    cornerstone=obligation.cornerstone,
                    result=kind,
                    evidence=obligation.evidence,
                    coverage="; ".join(
                        sorted({runs[run][1].coverage for run in replay if runs[run][1].coverage})
                    )
                    or "not stated",
                    limits=limits or "none",
                    applicability="none" if kind is ResultKind.GAP else applicability,
                    fresh=fresh,
                    replay=[] if kind is ResultKind.GAP else replay,
                ),
            )
        )
    for ref, (digest, names) in _replaced(ctx, current, stale).items():
        # The report shows a replaced obligation's findings as stale rather than dropping them.
        obligation = ctx.get(digest, Obligation)
        findings.extend(names)
        gaps.append(
            ctx.put(Gap(ref=ref, label=GapLabel.INCONCLUSIVE, reason=REPLACED, depends=[digest]))
        )
        rows.append(
            ResultRow(
                obligation=ref,
                cornerstone=obligation.cornerstone,
                result=ResultKind.GAP,
                evidence=obligation.evidence,
                coverage="none",
                limits=REPLACED,
                applicability="none",
                fresh=False,
            )
        )
    findings = list(dict.fromkeys(findings))
    gaps = list(dict.fromkeys(gaps))
    replay_all = [digest for row in rows for digest in row.replay]
    bugs_found = [row.obligation for row in rows if row.result is ResultKind.BUG]
    counts = Counter(row.result for row in rows)
    tally = (
        f"{len(rows)} obligations: {counts[ResultKind.ESTABLISHED]} established, "
        f"{counts[ResultKind.BUG]} supported bug(s), "
        f"{counts[ResultKind.MODEL_RESULT_WITH_GAP]} model result(s) with gaps, "
        f"{counts[ResultKind.GAP]} gap result(s). {len(gaps)} gap record(s) and "
        f"{rejected} rejected candidate finding(s) are listed."
    )
    if bugs_found:
        summary = (
            f"{len(bugs_found)} supported bug(s), each corroborated by a reproduction and two separate "
            f"Discriminators: {', '.join(bugs_found)}. {tally}"
        )
    else:
        summary = (
            "No supported bugs: no obligation has a corroborated mismatch against the approved specification. "
            f"{tally}"
        )
    depends = list(dict.fromkeys([head.approved_cas, head.fas, *findings, *gaps, *replay_all]))
    draft = Report(
        audit=ctx.audit.id,
        revision=ctx.audit.revision,
        scope=ctx.audit.scope,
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


def _module(path: str) -> str:
    """The dotted module a source path names: src/<pkg>/mod.py is pkg.mod, and a package's __init__.py is the package."""
    name = path[4:] if path.startswith("src/") else path
    return name.removesuffix(".py").replace("/", ".").removesuffix(".__init__")


def _reaches(body: TraceBody, modules: set[str]) -> bool:
    """Whether a trace constructs an object from a module of the set: the class's own module, not a package above it."""
    return any(
        isinstance(step, Construct) and step.target.rpartition(".")[0] in modules
        for step in body.steps
    )


def _tying(
    runs: dict[str, tuple[RunRecord, Check]], ref: str, replay: list[str], stale: frozenset[str]
) -> str | None:
    """The obligation's passing trace that calls into the code the replayed proofs' models stand for, or None. A proof
    names its model's code in model_of; a trace reaches it when it constructs an object from that module."""
    modules: set[str] = set()
    for run in replay:
        body = runs[run][1].body
        if isinstance(body, ProofBody):
            modules.update(_module(source.path) for source in body.model_of)
    if not modules:
        return None
    for digest, (run, check) in runs.items():
        if (
            digest not in stale  # a stale trace ties nothing: the proof is then a model result
            and check.kind is CheckKind.TRACE
            and isinstance(check.body, TraceBody)
            and _reaches(check.body, modules)
            and passes(run, check, ref)
        ):
            return digest
    return None
