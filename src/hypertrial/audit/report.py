"""The draft audit report: one result row per FAS obligation, the corroborated and rejected findings, every gap, and the summary.

build_draft runs once every obligation is settled, at the end of the Implementation Verification Loop. It stores the draft
and makes it the head's report. A result whose inputs are stale is shown with fresh false, and it is a gap rather than
an established result. Each result carries its cost, computed from the journal and the run records at build time. Publishing,
review and export are not here.
"""

from collections import Counter
from dataclasses import dataclass
from typing import TYPE_CHECKING

from ..canonical import decode_json
from .cas import reached
from .inventory import classify
from .ledger import (
    CONFLICT,
    Ledger,
    built_object,
    cut_step,
    expecting_steps,
    passes,
    ref_of,
    unmatched,
    validated,
)
from .records import (
    BEHAVIORAL_KINDS,
    Call,
    CasVersion,
    Check,
    CheckKind,
    Claim,
    Construct,
    Cost,
    Disputed,
    Evidence,
    FasVersion,
    Finding,
    FindingState,
    Gap,
    GapLabel,
    Handoff,
    HeldIntent,
    HeldKind,
    InventoryKind,
    Loop,
    ModelLink,
    NativeOutcome,
    NativeRun,
    Obligation,
    ProofBody,
    ProofStatus,
    Report,
    ReportState,
    ResultKind,
    ResultRow,
    RunRecord,
    SuspectedDefect,
    TraceBody,
    Verdict,
)
from .store import Store

if TYPE_CHECKING:
    from .engine import Context

REPLACED = "the CAS amendment replaced this obligation, so its finding is stale"
UNEXERCISED = "the modelled operation was not exercised in the target: no passing trace calls it on the class the model names"
UNCLAIMED = "it names no claim, so no obligation tests it"
UNSETTLED = "no run of the code established what its claims require"
CONSTRUCTED = "only construction was observed: the object returned shows that it succeeded, nothing of its state"


def _reasons(gaps: list[Gap], rows: list[ResultRow], unexplained: set[str]) -> dict[str, list[str]]:
    """Why each obligation or claim is not settled, by its ref: its gap reasons, or else its result's limits, without the
    sentences that do not say why."""
    found: dict[str, list[str]] = {}
    for gap in gaps:
        if gap.reason not in unexplained:
            found.setdefault(gap.ref, []).append(gap.reason)
    for row in rows:
        found.setdefault(row.obligation, [line for line in row.limits if line not in unexplained])
    return found


def _suspected(
    held: list[HeldIntent],
    results: list[tuple[Obligation, ResultRow]],
    reasons: dict[str, list[str]],
    bug_claims: set[str],
) -> list[SuspectedDefect]:
    """The unresolved disagreements between code and a document whose claims have no bug and are not all established. The
    reasons are those of _reasons."""
    found = []
    for item in held:
        kinds = {classify(source.path) for source in item.sources}
        if (
            item.kind is not HeldKind.DISAGREEMENT
            or item.resolution is not None
            or not {InventoryKind.CODE, InventoryKind.DOC} <= kinds
            or bug_claims & set(item.affected_claim_ids)
        ):
            continue
        settled = True
        why: list[str] = []
        for claim in item.affected_claim_ids:
            rows = [row for obligation, row in results if claim in obligation.claim_ids]
            if not rows:
                settled = False
                why += reasons.get(claim, [])
            for row in rows:
                if row.result is not ResultKind.ESTABLISHED:
                    settled = False
                    why += reasons.get(row.obligation, [])
        if not item.affected_claim_ids:
            why = [UNCLAIMED]
        elif settled:
            continue
        found.append(
            SuspectedDefect(
                question=item.question,
                claims=item.affected_claim_ids,
                sources=item.sources,
                reasons=list(dict.fromkeys(why)) or [UNSETTLED],
            )
        )
    return found


def _disputed(held: list[HeldIntent], obligation: Obligation) -> list[Disputed]:
    """The unresolved material disagreements that name one of the obligation's claims and cite two or more distinct
    files that are not code: two requirement sources that differ, not the bug's own code against one document.

    A source does not record which side it takes, so any two non-code sources mark the bug even when they agree with
    each other, or one (a test or other file) sides with the code. A code file whose suffix inventory.classify does
    not know counts as not code.
    """
    return [
        Disputed(question=item.question, claims=item.affected_claim_ids, sources=item.sources)
        for item in held
        if item.kind is HeldKind.DISAGREEMENT
        and item.material
        and item.resolution is None
        and set(item.affected_claim_ids) & set(obligation.claim_ids)
        and len(
            {
                source.path
                for source in item.sources
                if classify(source.path) is not InventoryKind.CODE
            }
        )
        >= 2
    ]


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


@dataclass(frozen=True)
class _Prior:
    """What the prior audit's published report said about one obligation."""

    sentence: str
    settled: bool
    obligation: str  # digest
    checks: frozenset[str]
    runs: frozenset[str]


def _prior_rows(ctx: "Context") -> dict[tuple[str, str], _Prior]:
    """The rows of the prior audit's published report, keyed by obligation ID and statement."""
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
        ref_of(item): (name, item)
        for name, item in ((d, prior.get(d, Obligation)) for d in fas.obligations)
    }
    found: dict[tuple[str, str], _Prior] = {}
    for row in report.results:
        if row.obligation not in obligations:
            continue  # a row for an obligation an amendment replaced
        name, item = obligations[row.obligation]
        found[(item.id, item.statement)] = _Prior(
            sentence=(
                f"The prior audit {ctx.audit.prior} at revision {report.revision} reported this obligation as "
                f"{row.result}; that result does not carry over to this audit."
            ),
            settled=row.result is not ResultKind.GAP,
            obligation=name,
            checks=frozenset(prior.get(run, RunRecord).check for run in row.replay),
            runs=frozenset(row.replay),
        )
    return found


def _compared(
    ctx: "Context",
    priors: dict[tuple[str, str], _Prior],
    gaps: list[str],
    digest: str,
    obligation: Obligation,
    row: ResultRow,
) -> ResultRow:
    """The row with what the prior audit reported for its obligation and the inputs that differ. The prior result never
    makes the row fresh: a GAP row whose obligation the prior audit settled is not fresh, its limits name the prior
    result, and a gap record carries the same sentence so the review shows it."""
    prior = priors.get((obligation.id, obligation.statement))
    if prior is None:
        return row
    checks = list(dict.fromkeys(ctx.get(run, RunRecord).check for run in row.replay))
    new = [name for name in checks if name not in prior.checks]
    dropped = len(prior.checks - set(checks))
    differs = "differs from" if digest != prior.obligation else "is the same as"
    note = (
        f"{prior.sentence} The obligation record {differs} the prior one. This result rests on {len(checks)} check(s), "
        f"{len(new)} of them new, and {dropped} of the prior result's check(s) are not used."
    )
    inputs = [digest, *checks, *row.replay]
    known = {prior.obligation, *prior.checks, *prior.runs}
    update: dict[str, object] = {
        "prior_note": note,
        "changed": [name for name in inputs if name not in known],
    }
    if prior.settled and row.result is ResultKind.GAP:
        gap = Gap(
            ref=row.obligation,
            label=GapLabel.INCONCLUSIVE,
            reason=prior.sentence,
            depends=[digest],
        )
        gaps.append(ctx.put(gap))
        update |= {"fresh": False, "limits": [*row.limits, prior.sentence]}
    return row.model_copy(update=update)


def _guidance(ledger: Ledger, ref: str, bugs: list[tuple[str, Finding]]) -> list[str]:
    """The Guidance records proposed for a row's supported bugs, in finding order. Only a finding the report classes as a bug."""
    return [
        digest
        for name, finding in bugs
        if ledger.is_bug(finding, ref)
        for digest, _ in ledger.guidance(name)
    ]


def _plus(total: Cost, cost: Cost, share: float = 1.0) -> Cost:
    return Cost(
        dollars=total.dollars + share * cost.dollars,
        model_calls=total.model_calls + share * cost.model_calls,
        checker_runs=total.checker_runs + share * cost.checker_runs,
        seconds=total.seconds + share * cost.seconds,
    )


def _journal_calls(ctx: "Context") -> list[tuple[list[str], Cost]]:
    """Each model call in the journal, with the refs of the obligations it names. Every settled call counts, whatever its
    status, at its cost and at the seconds from its start to its settlement. A call that started and never settled counts at
    its reservation, as the spend does, and has no seconds."""
    started: dict[str, tuple[float, dict]] = {}  # call ID -> its start's time and note
    calls: list[tuple[list[str], Cost]] = []
    for event in ctx.events():
        if event.kind == "agent.start":
            start = decode_json(event.note)
            started[start["call"]] = (event.at.timestamp(), start)
        elif event.kind == "agent.call":
            note = decode_json(event.note)
            begun = started.pop(note["call"], None)
            seconds = event.at.timestamp() - begun[0] if begun is not None else 0.0
            calls.append(
                (
                    note.get("obligations", []),
                    Cost(dollars=note["cost"], model_calls=1, seconds=seconds),
                )
            )
    for _, start in started.values():
        calls.append((start.get("obligations", []), Cost(dollars=start["reserve"], model_calls=1)))
    return [
        ([ref_of(ctx.get(digest, Obligation)) for digest in digests], cost)
        for digests, cost in calls
    ]


def _runs(ctx: "Context") -> list[tuple[list[str], Cost]]:
    """Each checker run the audit stored, with the refs of the obligations its check names, and the native run, which names
    none. A run that was not kept, such as a shortened trace that did not reproduce, is not a record and is not counted."""
    names = sorted({name for found in ctx.dependents().values() for name in found})
    runs: list[tuple[list[str], Cost]] = []
    for name in names:
        try:
            run = ctx.get(name, RunRecord)
        except ValueError:
            continue  # a record of another kind
        check = ctx.get(run.check, Check)
        runs.append((list(check.obligations), Cost(checker_runs=1, seconds=run.seconds)))
    native = Ledger(ctx).native()
    if native is not None:
        runs.append(([], Cost(checker_runs=1, seconds=native[1].seconds)))
    return runs


def _costs(ctx: "Context", refs: set[str]) -> tuple[dict[str, Cost], Cost]:
    """Each obligation's cost, by ref, and the unattributed remainder. A call or run is split evenly across the obligations
    it names that have a row. One that names none has no row to go to: an SCL or FAS call, the native run, or a call for an
    obligation no row covers. Attributed and unattributed cost add up to everything the audit spent and ran."""
    costs = {ref: Cost() for ref in refs}
    unattributed = Cost()
    for names, cost in [*_journal_calls(ctx), *_runs(ctx)]:
        owned = list(dict.fromkeys(ref for ref in names if ref in refs))
        if not owned:
            unattributed = _plus(unattributed, cost)
        for ref in owned:
            costs[ref] = _plus(costs[ref], cost, 1 / len(owned))
    return costs, unattributed


def _gap_obligation(store: Store, gap: Gap) -> Obligation | None:
    """The obligation that a gap's ref names, when one of the gap's dependencies is that obligation; None for a claim gap."""
    for dependency in gap.depends:
        try:
            obligation = store.get(dependency, Obligation)
        except (OSError, ValueError):
            continue
        if ref_of(obligation) == gap.ref:
            return obligation
    return None


def ranked_gaps(store: Store, report: Report) -> list[tuple[str, bool, list[str]]]:
    """The report's gaps, most consequential first: a cornerstone gap before a peripheral one, then the gap that affects the
    most claims, then the report's order. Each comes with whether it is cornerstone and the claim IDs it affects: the claims of
    its obligation or its claim, and every claim reached from them. A claim gap is cornerstone when a cornerstone obligation of
    the FAS rests on a claim it affects."""
    claims = [store.get(digest, Claim) for digest in store.get(report.cas, CasVersion).claims]
    cornerstone_claims: set[str] = set()
    for digest in store.get(report.fas, FasVersion).obligations:
        obligation = store.get(digest, Obligation)
        if obligation.cornerstone:
            cornerstone_claims.update(obligation.claim_ids)
    ranked = []
    for name in report.gaps:
        try:
            gap = store.get(name, Gap)
        except (OSError, ValueError):
            ranked.append((name, False, []))  # reported as missing by the view, and ranked last
            continue
        obligation = _gap_obligation(store, gap)
        affected = sorted(reached(claims, obligation.claim_ids if obligation else [gap.ref]))
        cornerstone = (
            obligation.cornerstone if obligation else bool(cornerstone_claims & set(affected))
        )
        ranked.append((name, cornerstone, affected))
    return sorted(ranked, key=lambda row: (not row[1], -len(row[2])))


def build_draft(ctx: "Context") -> Report:
    """Store the draft report for the head's FAS and make it the head's report. Every obligation must be settled.

    A result is a corroborated contradiction (a bug) or corroborated support, and only a trace or relation contradiction is a
    bug. A refuted proof is a model result. Support on an obligation whose evidence is proof needs a validated proof, and it is
    established only when a passing trace exercises the operation the proof's model stands for.
    """
    head = ctx.head()
    if head.fas is None or head.approved_cas is None:
        raise ValueError("there is no FAS to report on")
    fas = ctx.get(head.fas, FasVersion)
    ledger = Ledger(ctx)
    stale = ctx.stale()
    native = ledger.native()
    rows: list[ResultRow] = []
    findings: list[str] = []
    rejected: list[str] = []
    current = {ref_of(ctx.get(digest, Obligation)) for digest in fas.obligations}
    approved = ctx.get(head.approved_cas, CasVersion)
    claims = {ctx.get(digest, Claim).id for digest in approved.claims}
    gaps = [gap for gap in _gap_digests(ctx) if ctx.get(gap, Gap).ref in current | claims]
    priors = _prior_rows(ctx)
    prior_sentences = {item.sentence for item in priors.values()}
    replaced = _replaced(ctx, current, stale)
    costs, unattributed = _costs(ctx, {*current, *replaced})
    for digest in fas.obligations:
        obligation = ctx.get(digest, Obligation)
        ref = ref_of(obligation)
        rejected.extend(
            name
            for name, finding in ledger.findings(digest, ref)
            if finding.state is FindingState.REJECTED and name not in stale
        )
        # A prior-result note this builder wrote earlier is not a reason of its own, so a rebuilt draft is the same.
        obligation_gaps = [
            name for name, gap in ledger.gaps(digest, ref) if gap.reason not in prior_sentences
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
        # A bug's replay names its smallest reproduction, which the evidence of the obligation leaves out.
        runs.update(
            {
                run: ledger.checked_run(run)
                for _, finding in chosen
                for run in finding.runs
                if run not in runs
            }
        )
        if not chosen and not obligation_gaps:
            raise ValueError(
                f"{ref} has no result yet: the report is drafted once every obligation is settled"
            )
        replay = list(dict.fromkeys(run for _, finding in chosen for run in finding.runs))
        proofs = [run for run in replay if runs[run][1].kind not in BEHAVIORAL_KINDS]
        proven = any(validated(runs[run][0]) for run in proofs)
        if not chosen or (obligation.evidence is Evidence.PROOF and not proven and not bugs):
            reasons = [ctx.get(name, Gap).reason for name in obligation_gaps] or [
                f"{ref} needs a validated proof, and its runs show none"
            ]
            rows.append(
                _compared(
                    ctx,
                    priors,
                    gaps,
                    digest,
                    obligation,
                    ResultRow(
                        obligation=ref,
                        cornerstone=obligation.cornerstone,
                        result=ResultKind.GAP,
                        evidence=obligation.evidence,
                        formal_coverage="none",
                        concrete_coverage="none",
                        limits=reasons,
                        applicability="none",
                        fresh=digest not in stale,
                        cost=costs[ref],
                    ),
                )
            )
            continue
        unexercised = False  # a proof names its model's operation and no trace exercises it
        if bugs:
            # A bug is a trace or relation whose observations did not match and was reproduced; a refuted proof alone is a model result.
            trace_bug = any(ledger.is_bug(finding, ref) for _, finding in bugs)
            kind = ResultKind.BUG if trace_bug else ResultKind.MODEL_RESULT_WITH_GAP
        else:
            ties, loose = _tying(runs, ref, replay, stale)
            tied = not loose and all(_links(runs[run][1]) for run in proofs)
            if tied:
                replay.extend(digest for digest in ties if digest not in replay)
            kind = ResultKind.ESTABLISHED if tied else ResultKind.MODEL_RESULT_WITH_GAP
            unexercised = bool(loose)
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
        run_limits = [limit for run in replay for limit in runs[run][0].limits]
        assumed = [
            f"holds only under its assumptions: {'; '.join(check.body.assumptions)}"
            for check in {runs[run][0].check: runs[run][1] for run in proofs}.values()
            if isinstance(check.body, ProofBody) and check.body.assumptions
        ]
        unexercised_limits: list[str] = [UNEXERCISED] if unexercised else []
        shown = [
            built_object(item, runs[run][1])
            for run in replay
            for item in runs[run][0].observations
            if item.step in expecting_steps(runs[run][1], ref)
        ]
        only_built = supports and not bugs and not proven and shown and all(shown)
        constructed = [CONSTRUCTED] if only_built else []
        limits = list(dict.fromkeys([*run_limits, *assumed, *unexercised_limits, *constructed]))
        conflicts = _conflicts(runs, ref, kind, replay, stale, native)
        if conflicts and kind is not ResultKind.BUG:  # a bug is already put to a person
            conflict_gap = Gap(
                ref=ref,
                label=GapLabel.INCONCLUSIVE,
                reason=CONFLICT,
                depends=[digest, *conflicts],
            )
            gaps.append(ctx.put(conflict_gap))
        rows.append(
            _compared(
                ctx,
                priors,
                gaps,
                digest,
                obligation,
                ResultRow(
                    obligation=ref,
                    cornerstone=obligation.cornerstone,
                    result=kind,
                    evidence=obligation.evidence,
                    formal_coverage=_coverage(runs, replay, trace=False),
                    concrete_coverage=_coverage(runs, replay, trace=True),
                    conflicts=conflicts,
                    guidance=_guidance(ledger, ref, bugs) if fresh else [],
                    limits=limits,
                    applicability="none" if kind is ResultKind.GAP else applicability,
                    fresh=fresh,
                    replay=[] if kind is ResultKind.GAP else replay,
                    cost=costs[ref],
                ),
            )
        )
    # A bug counts even when its inputs are stale or its obligation was replaced: it was reproduced on this revision.
    bug_claims: set[str] = set()
    for digest in [*fas.obligations, *(digest for digest, _ in replaced.values())]:
        obligation = ctx.get(digest, Obligation)
        ref = ref_of(obligation)
        if any(
            finding.state is FindingState.CORROBORATED
            and finding.verdict is Verdict.CONTRADICTS
            and ledger.is_bug(finding, ref)
            for _, finding in ledger.findings(digest, ref)
        ):
            bug_claims.update(obligation.claim_ids)
    # What the prior audit said, and a held question itself, do not say why this audit settled nothing.
    unexplained = prior_sentences | {item.question for item in approved.held}
    suspected = _suspected(
        approved.held,
        [
            (ctx.get(digest, Obligation), row)
            for digest, row in zip(fas.obligations, rows, strict=True)
        ],
        _reasons([ctx.get(name, Gap) for name in gaps], rows, unexplained),
        bug_claims,
    )
    # Only a current obligation's row can be a bug; one whose requirement is questioned says so, and stays a bug.
    rows = [
        row.model_copy(update={"disputed": _disputed(approved.held, ctx.get(digest, Obligation))})
        if row.result is ResultKind.BUG
        else row
        for digest, row in zip(fas.obligations, rows, strict=True)
    ]
    for ref, (digest, names) in replaced.items():
        # The report shows a replaced obligation's findings as stale rather than dropping them.
        obligation = ctx.get(digest, Obligation)
        findings.extend(names)
        gaps.append(
            ctx.put(Gap(ref=ref, label=GapLabel.INCONCLUSIVE, reason=REPLACED, depends=[digest]))
        )
        rows.append(
            _compared(
                ctx,
                priors,
                gaps,
                digest,
                obligation,
                ResultRow(
                    obligation=ref,
                    cornerstone=obligation.cornerstone,
                    result=ResultKind.GAP,
                    evidence=obligation.evidence,
                    formal_coverage="none",
                    concrete_coverage="none",
                    limits=[REPLACED],
                    applicability="none",
                    fresh=False,
                    cost=costs[ref],
                ),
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
        f"{len(rejected)} rejected candidate finding(s) are listed."
    )
    if bugs_found:
        summary = (
            f"{len(bugs_found)} supported bug(s), each corroborated by a reproduction and two separate "
            f"Discriminators: {', '.join(bugs_found)}. {tally}"
        )
        if disputed := sum(1 for row in rows if row.disputed):
            summary += (
                f" Sources disagree, unsettled, about a requirement of {disputed} supported bug(s), "
                "an open question for a person; each is still a bug."
            )
    else:
        summary = (
            "No supported bugs: no obligation has a corroborated mismatch against the approved specification. "
            f"{tally}"
        )
    conflicts_all = [digest for row in rows for digest in row.conflicts]
    guidance_all = [digest for row in rows for digest in row.guidance]
    native_digests: list[str] = [] if native is None else [native[0]]
    depends = list(
        dict.fromkeys(
            [
                head.approved_cas,
                head.fas,
                *findings,
                *rejected,
                *gaps,
                *replay_all,
                *conflicts_all,
                *guidance_all,
                *native_digests,
            ]
        )
    )
    if native is not None:
        summary = f"{summary} {_native_sentence(native[1])}"
    draft = Report(
        audit=ctx.audit.id,
        revision=ctx.audit.revision,
        scope=ctx.audit.scope,
        cas=head.approved_cas,
        fas=head.fas,
        summary=summary,
        results=rows,
        findings=findings,
        rejected=rejected,
        gaps=gaps,
        suspected=suspected,
        native=native[0] if native else None,
        unattributed=unattributed,
        state=ReportState.DRAFT,
        depends=depends,
    )
    ctx.set_report(ctx.put(draft))
    return draft


def _native_sentence(run: NativeRun) -> str:
    """The plain sentence the summary gives the target's own tests."""
    if run.outcome is NativeOutcome.PASSED:
        return "The target's own tests passed."
    if run.outcome is NativeOutcome.FAILED:
        return "The target's own tests failed."
    reason = " ".join(run.output.split()).rstrip(".") or "the command did not complete"
    return f"The target's own tests could not be run: {reason}."


def _conflicts(
    runs: dict[str, tuple[RunRecord, Check]],
    ref: str,
    kind: ResultKind,
    replay: list[str],
    stale: frozenset[str],
    native: tuple[str, NativeRun] | None,
) -> list[str]:
    """The fresh evidence that disagrees with a result, kept with it. For a supported bug, the runs that pass
    the obligation and a passing native run. For an established or model result, the runs that mismatch it without being
    corroborated and the refuted proofs, outside its replay, and a failed native run. A gap disagrees with nothing it shows."""
    fresh = {digest: item for digest, item in runs.items() if digest not in stale}
    if kind is ResultKind.BUG:
        found = [
            digest
            for digest, (run, check) in fresh.items()
            if digest not in replay and passes(run, check, ref)
        ]
        disagrees = NativeOutcome.PASSED
    elif kind in (ResultKind.ESTABLISHED, ResultKind.MODEL_RESULT_WITH_GAP):
        found = [
            digest
            for digest, (run, check) in fresh.items()
            if digest not in replay
            and (
                bool(unmatched(run, check, ref))
                or (run.proof is not None and run.proof.status is ProofStatus.REFUTED)
            )
        ]
        disagrees = NativeOutcome.FAILED
    else:
        return []
    if native is not None and native[0] not in stale and native[1].outcome is disagrees:
        found.append(native[0])
    return list(dict.fromkeys(found))


def _links(check: Check) -> list[ModelLink]:
    return check.body.model_of if isinstance(check.body, ProofBody) else []


def _coverage(runs: dict[str, tuple[RunRecord, Check]], replay: list[str], *, trace: bool) -> str:
    """The coverage of the replayed behavioural checks, traces and relations (trace), or proof checks, sorted and joined;
    none when there is no such check."""
    checks = [runs[run][1] for run in replay if (runs[run][1].kind in BEHAVIORAL_KINDS) is trace]
    if not checks:
        return "none"
    return "; ".join(sorted({check.coverage for check in checks if check.coverage})) or "not stated"


def _exercises(body: TraceBody, cut: str | None, link: ModelLink) -> bool:
    """Whether a trace calls the link's operation on an object its construct step built as the link's target, in a step
    before the cut. Constructing the object alone exercises nothing, and a call on another object of another class does not."""
    built: dict[str, str] = {}  # construct step ID -> the class it built
    for step in body.steps:
        if step.id == cut:
            return False
        if isinstance(step, Construct):
            built[step.id] = step.target
        elif any(
            isinstance(call, Call)
            and built.get(call.receiver) == link.target
            and call.method == link.operation
            for call in (step.steps if isinstance(step, Loop) else [step])
        ):
            return True
    return False


def _tying(
    runs: dict[str, tuple[RunRecord, Check]], ref: str, replay: list[str], stale: frozenset[str]
) -> tuple[list[str], list[ModelLink]]:
    """The passing traces that exercise the replayed proofs' model links, and the links no trace exercises. A link is
    exercised by a non-stale trace that passes the obligation; different links may be exercised by different traces."""
    traces = [
        (digest, check.body, cut_step(run, check))
        for digest, (run, check) in runs.items()
        if digest not in stale  # a stale trace ties nothing: the proof is then a model result
        and check.kind is CheckKind.TRACE
        and isinstance(check.body, TraceBody)
        and any(
            isinstance(step, Call) and ref in step.expect.obligations for step in check.body.steps
        )
        and passes(run, check, ref)
    ]
    ties: list[str] = []
    loose: list[ModelLink] = []
    for run in replay:
        for link in _links(runs[run][1]):
            digest = next((name for name, body, cut in traces if _exercises(body, cut, link)), None)
            if digest is None:
                loose.append(link)
            elif digest not in ties:
                ties.append(digest)
    return ties, loose
