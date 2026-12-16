"""What the Implementation Verification Loop knows about each obligation, read from the stored records and their dependency
index. Nothing is kept outside the records: a round and a resumed round read the same state.

An obligation's checks, runs, findings, gaps and proposals are the records that depend on it, directly or through the
checks and runs below it. A run covers an obligation when it settles the obligation, not merely when it ran.

Two things are kept outside the records, as events journaled after a round has done its work. RERUN is a completed rerun: a
repeat run that matches the first is the same record with the same digest, so no record can say the check was run again.
JUDGED is a run whose round has made its findings: a run that supports nothing leaves no finding to say so.
"""

from typing import TYPE_CHECKING, TypeVar

from ..canonical import json_bytes
from .records import (
    BEHAVIORAL_KINDS,
    Check,
    CheckKind,
    Construct,
    Finding,
    FindingState,
    Gap,
    Guidance,
    NativeRun,
    Observed,
    ProofStatus,
    Proposal,
    Record,
    RelationBody,
    Returns,
    RunOutcome,
    RunRecord,
    TraceBody,
    same_outcome,
)

if TYPE_CHECKING:
    from .engine import Context

T = TypeVar("T", bound=Record)
RERUN = "rerun"  # the event kind for a check the loop ran again after its only run errored
JUDGED = "judged"  # the event kind for a run whose round made its findings
CONFLICT = "conflicting evidence is not resolved"  # the reason of a conflict gap
NATIVE = "native"  # the event kind for the target's own test run, which no record depends on


def ref_of(obligation) -> str:
    return f"{obligation.id}@{obligation.version}"


def expecting_steps(check: Check, ref: str) -> list[str]:
    """The IDs of a trace's or a relation's steps that expect the obligation ref; empty for a proof. Setup names none."""
    if not isinstance(check.body, (TraceBody, RelationBody)):
        return []
    return [step.id for step in check.body.steps if ref in step.expect.obligations]


def cut_step(run: RunRecord, check: Check) -> str | None:
    """The first step of a trace, in trace order, that the run did not observe matching: a mismatch, an unattempted step or
    a missing one. Steps after it ran from a state the trace did not reach, so they are evidence for nothing. None for a
    proof, or a run that matched every step."""
    if not isinstance(check.body, TraceBody):
        return None
    matched = {item.step for item in run.observations if item.matched}
    return next((step.id for step in check.body.steps if step.id not in matched), None)


def _paired(run: RunRecord) -> tuple[set[str], set[str]]:
    """The observation IDs of a relation run's pairs that hold the same value, and those of the pairs that differ. An errored
    run shows neither."""
    if run.outcome is RunOutcome.ERROR:
        return set(), set()
    seen = {item.observation: item for item in run.observations}
    same: set[str] = set()
    differ: set[str] = set()
    for pair in run.pairs:
        if pair.left in seen and pair.right in seen:
            group = same if same_outcome(seen[pair.left], seen[pair.right]) else differ
            group.update((pair.left, pair.right))
    return same, differ


def agreeing(run: RunRecord, check: Check) -> set[str]:
    """The observation IDs a run shows agreeing: a trace's matched observations, or a relation's observations in pairs that
    hold the same value. An errored run shows none."""
    if run.outcome is RunOutcome.ERROR:
        return set()
    if isinstance(check.body, RelationBody):
        return _paired(run)[0]
    return {item.observation for item in run.observations if item.matched}


def built_object(item: Observed, check: Check) -> bool:
    """Whether a trace's construct step returned an object JSON cannot carry. Only its summary is known, so all it shows is
    that construction succeeded."""
    return (
        isinstance(check.body, TraceBody)
        and isinstance(item.observed, Returns)
        and item.sha256 is None
        and any(step.id == item.step and isinstance(step, Construct) for step in check.body.steps)
    )


def standing(run: RunRecord, check: Check) -> set[str]:
    """The observation IDs that show a mismatch able to contradict: a trace's cut observation when it did not match, or a
    relation's observations in pairs that differ. A proof, and an errored run, shows none. Nor does a construct step that was
    expected to return and did return an object JSON cannot carry: only its guessed summary differs."""
    if run.outcome is RunOutcome.ERROR:
        return set()
    if isinstance(check.body, RelationBody):
        return _paired(run)[1]
    if not isinstance(check.body, TraceBody):
        return set()
    cut = cut_step(run, check)
    return {
        item.observation
        for item in run.observations
        if item.step == cut
        and not item.matched
        and not (isinstance(item.expected, Returns) and built_object(item, check))
    }


def _from_cut(check: Check, cut: str | None) -> set[str]:
    """The cut step and the steps after it; none when the run has no cut."""
    if cut is None or not isinstance(check.body, TraceBody):
        return set()
    ids = [step.id for step in check.body.steps]
    return set(ids[ids.index(cut) :])


def passes(run: RunRecord, check: Check, ref: str) -> bool:
    """Whether a run passes an obligation: a validated proof of it, or a trace in which the obligation has a tagged step and
    every tagged step lies before the run's cut. A run can pass one obligation and fail another, so passing is judged per
    obligation."""
    if run.outcome is RunOutcome.ERROR:
        return False
    if run.proof is not None:
        return run.proof.status is ProofStatus.VALIDATED
    expected = set(expecting_steps(check, ref))
    if isinstance(check.body, RelationBody):
        return run.outcome is RunOutcome.PASSED and bool(expected)
    return bool(expected) and not expected & _from_cut(check, cut_step(run, check))


def starting_failure(run: RunRecord, check: Check, ref: str) -> str | None:
    """The run's cut step when it is the obligation's starting condition: a tagged step lies at or after the cut and the cut
    contradicts nothing for the obligation. None otherwise."""
    cut = cut_step(run, check)
    if cut is None or not set(expecting_steps(check, ref)) & _from_cut(check, cut):
        return None
    if unmatched(run, check, ref):
        return None
    return cut


def validated(run: RunRecord) -> bool:
    """Whether the run is a proof the checker validated."""
    return run.proof is not None and run.proof.status is ProofStatus.VALIDATED


def unmatched(run: RunRecord, check: Check, ref: str) -> frozenset[tuple[str, str, str | None]]:
    """The run's standing mismatches of the obligation's steps, as (observation ID, observed outcome, sha256): what a
    reproduction must match again, the same observation with the same observed value. An object JSON cannot carry has no
    value to compare, so it counts as returned whatever its summary, which may differ between runs. A trace's only standing mismatch is
    its cut, so an unattempted cut contradicts nothing, and a later mismatch contradicts nothing. An errored run has none."""
    if run.outcome is RunOutcome.ERROR:
        return frozenset()
    steps = set(expecting_steps(check, ref))
    shown = standing(run, check)
    return frozenset(
        (
            item.observation,
            "returned an object"
            if built_object(item, check)
            else json_bytes(item.observed.model_dump(mode="json")).decode(),
            item.sha256,
        )
        for item in run.observations
        if item.observation in shown and item.step in steps
    )


class Ledger:
    """The loop's view of the stored records, read once from the dependency index. Build a new one after storing."""

    def __init__(self, ctx: "Context") -> None:
        self._ctx = ctx
        self._dependents = ctx.dependents()
        self._stale = ctx.stale()
        events = ctx.events()
        self._reruns = {event.record for event in events if event.kind == RERUN}
        self._judged = {event.record for event in events if event.kind == JUDGED}
        self._natives = [event.record for event in events if event.kind == NATIVE]

    def _all(self, digest: str, kind: type[T]) -> list[tuple[str, T]]:
        found: list[tuple[str, T]] = []
        for name in self._dependents.get(digest, []):
            try:
                found.append((name, self._ctx.get(name, kind)))
            except ValueError:
                continue  # a dependent of another kind
        return found

    def checks(self, obligation: str) -> list[tuple[str, Check]]:
        """The Check records that test an obligation, by digest."""
        return self._all(obligation, Check)

    def runs(self, check: str) -> list[tuple[str, RunRecord]]:
        return self._all(check, RunRecord)

    def runs_of(self, obligation: str, ref: str) -> list[tuple[str, RunRecord, Check]]:
        """Every run of a check that tests the obligation, with its digest and its check. A smallest reproduction is left
        out: it shows one mismatch of a shorter trace, so it is no evidence for the other obligations that trace tests."""
        found = []
        for check_digest, check in self.checks(obligation):
            for run_digest, run in self.runs(check_digest):
                if not self.smallest_reproduction(run_digest):
                    found.append((run_digest, run, check))
        return found

    def fresh_runs_of(self, obligation: str, ref: str) -> list[tuple[str, RunRecord, Check]]:
        """The runs of the obligation's checks that are not stale: the only evidence a new finding may cite."""
        return [item for item in self.runs_of(obligation, ref) if item[0] not in self._stale]

    def unjudged_runs_of(self, obligation: str, ref: str) -> list[tuple[str, RunRecord, Check]]:
        """The fresh runs no finding on the obligation rests on and no completed round judged: their round stopped first."""
        found = {run for _, finding in self.findings(obligation, ref) for run in finding.runs}
        return [
            item
            for item in self.fresh_runs_of(obligation, ref)
            if item[0] not in self._judged and item[0] not in found
        ]

    def smallest_reproduction(self, run_digest: str) -> bool:
        """Whether a finding's smallest reproduction is this run."""
        return any(finding.reduced == run_digest for _, finding in self._all(run_digest, Finding))

    def checked_run(self, run_digest: str) -> tuple[RunRecord, Check]:
        """A run and its check by digest, including a smallest reproduction that runs_of leaves out."""
        run = self._ctx.get(run_digest, RunRecord)
        return run, self._ctx.get(run.check, Check)

    def is_bug(self, finding: Finding, ref: str) -> bool:
        """Whether the report classes a corroborated contradiction as a bug: one of its runs is a trace or relation with a
        standing mismatch of the obligation. A refuted proof alone is a model result."""
        for run_digest in finding.runs:
            run, check = self.checked_run(run_digest)
            if check.kind in BEHAVIORAL_KINDS and unmatched(run, check, ref):
                return True
        return False

    def due_reruns(self, obligation: str) -> list[tuple[str, Check]]:
        """The fresh checks that test the obligation and either never ran, because their round stopped first, or have an
        errored run and no completed rerun. The loop runs each of them before it proposes new checks. The rerun's record can differ from the errored run, so the test is
        the errored run and the missing event, not a run count: a rerun that a stop interrupted is due again."""
        due = []
        for check_digest, check in self.checks(obligation):
            runs = self.runs(check_digest)
            owed = not runs or any(run.outcome is RunOutcome.ERROR for _, run in runs)
            if owed and check_digest not in self._stale and check_digest not in self._reruns:
                due.append((check_digest, check))
        return due

    def findings(self, obligation: str, ref: str) -> list[tuple[str, Finding]]:
        """The findings on an obligation: each finding rests on runs of its obligation's checks."""
        seen: dict[str, Finding] = {}
        for run_digest, _, _ in self.runs_of(obligation, ref):
            for name, finding in self._all(run_digest, Finding):
                if finding.obligation == ref:
                    seen[name] = finding
        return list(seen.items())

    def guidance(self, finding: str) -> list[tuple[str, Guidance]]:
        """The Guidance records proposed for a finding."""
        return self._all(finding, Guidance)

    def native(self) -> tuple[str, NativeRun] | None:
        """The target's own test run of this audit, found by its journal event; None until it has run."""
        return next(((name, self._ctx.get(name, NativeRun)) for name in self._natives), None)

    def gaps(self, obligation: str, ref: str) -> list[tuple[str, Gap]]:
        """The gaps that settle an obligation. A conflict gap is not one: it stands beside a result, which settles it."""
        return [
            (name, gap)
            for name, gap in self._all(obligation, Gap)
            if gap.ref == ref and gap.reason != CONFLICT
        ]

    def proposals(self, obligation: str) -> list[tuple[str, Proposal]]:
        """The proposals on the obligation that are not stale: a round that tested a since-changed check does not count."""
        return [(name, p) for name, p in self._all(obligation, Proposal) if name not in self._stale]

    def corroborated(self, obligation: str, ref: str) -> bool:
        return any(
            f.state is FindingState.CORROBORATED and name not in self._stale
            for name, f in self.findings(obligation, ref)
        )

    def settled(self, obligation: str, ref: str) -> bool:
        """Whether the obligation has a result: a gap, or a corroborated finding that is not stale. A stale finding rests on
        an input that changed, so it does not settle the obligation: verification runs it again."""
        return bool(self.gaps(obligation, ref)) or self.corroborated(obligation, ref)

    def tried(self, obligation: str, ref: str) -> list[Proposal]:
        """The proposals that stored a check testing the obligation: the rounds that tried it."""
        return [
            proposal
            for _, proposal in self.proposals(obligation)
            if any(ref in self._refs(digest) for digest in proposal.checks)
        ]

    def unqualified(self, obligation: str, ref: str) -> list[Proposal]:
        """The proposals that asked about the obligation and stored no check that tests it. A round whose check a missing
        checker blocked is not one: the check was never judged."""
        return [
            proposal
            for _, proposal in self.proposals(obligation)
            if ref not in proposal.blocked
            and not any(ref in self._refs(digest) for digest in proposal.checks)
        ]

    def blocked_kind(self, obligation: str, ref: str) -> CheckKind | None:
        """The checker kind that blocks the ref, from its latest round that named it: a block carries over, and a round
        that stored a check testing the ref without blocking it ends the block. None when no such round blocked it."""
        for _, proposal in sorted(
            self.proposals(obligation), key=lambda item: item[1].round, reverse=True
        ):
            if ref in proposal.blocked:
                return CheckKind(proposal.blocked[ref])
            if any(ref in self._refs(digest) for digest in proposal.checks):
                return None
        return None

    def _refs(self, check_digest: str) -> list[str]:
        return list(self._ctx.get(check_digest, Check).obligations)
