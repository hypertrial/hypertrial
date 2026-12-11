"""What the Implementation Verification Loop knows about each obligation, read from the stored records and their dependency
index. Nothing is kept outside the records: a round and a resumed round read the same state.

An obligation's checks, runs, findings, gaps and proposals are the records that depend on it, directly or through the
checks and runs below it. A run covers an obligation when it settles the obligation, not merely when it ran.
"""

from typing import TYPE_CHECKING, TypeVar

from .records import (
    Check,
    Finding,
    FindingState,
    Gap,
    ProofStatus,
    Proposal,
    Record,
    RunRecord,
    TraceBody,
)

if TYPE_CHECKING:
    from .engine import Context

T = TypeVar("T", bound=Record)


def ref_of(obligation) -> str:
    return f"{obligation.id}@{obligation.version}"


def expecting_steps(check: Check, ref: str) -> list[str]:
    """The IDs of a trace's steps that expect the obligation ref; empty for a proof."""
    if not isinstance(check.body, TraceBody):
        return []
    return [step.id for step in check.body.steps if ref in step.expect.obligations]


def covers(run: RunRecord, check: Check, ref: str) -> bool:
    """Whether a run settles an obligation: a proof that validated or refuted it, a trace mismatch on a step that expects
    it, or every step that expects it observed."""
    if run.proof is not None:
        return run.proof.status in (ProofStatus.VALIDATED, ProofStatus.REFUTED)
    expected = expecting_steps(check, ref)
    observed = {item.step: item for item in run.observations}
    if any(step in observed and not observed[step].matched for step in expected):
        return True
    return set(expected) <= set(observed)


def passes(run: RunRecord, check: Check, ref: str) -> bool:
    """Whether a run passes an obligation: a validated proof of it, or a trace in which every step that expects it ran and
    matched. A run can pass one obligation and fail another, so passing is judged per obligation."""
    if run.proof is not None:
        return run.proof.status is ProofStatus.VALIDATED
    expected = set(expecting_steps(check, ref))
    matched = {item.step for item in run.observations if item.matched}
    return bool(expected) and expected <= matched


def unmatched(run: RunRecord, check: Check, ref: str) -> frozenset[str]:
    """The observation IDs of the obligation's steps that did not match: what a reproduction must match again."""
    steps = set(expecting_steps(check, ref))
    return frozenset(
        item.observation for item in run.observations if item.step in steps and not item.matched
    )


class Ledger:
    """The loop's view of the stored records, read once from the dependency index. Build a new one after storing."""

    def __init__(self, ctx: "Context") -> None:
        self._ctx = ctx
        self._dependents = ctx.dependents()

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
        """Every run of a check that tests the obligation, with its digest and its check."""
        found = []
        for check_digest, check in self.checks(obligation):
            for run_digest, run in self.runs(check_digest):
                found.append((run_digest, run, check))
        return found

    def findings(self, obligation: str, ref: str) -> list[tuple[str, Finding]]:
        """The findings on an obligation: each finding rests on runs of its obligation's checks."""
        seen: dict[str, Finding] = {}
        for run_digest, _, _ in self.runs_of(obligation, ref):
            for name, finding in self._all(run_digest, Finding):
                if finding.obligation == ref:
                    seen[name] = finding
        return list(seen.items())

    def gaps(self, obligation: str, ref: str) -> list[tuple[str, Gap]]:
        return [(name, gap) for name, gap in self._all(obligation, Gap) if gap.ref == ref]

    def proposals(self, obligation: str) -> list[tuple[str, Proposal]]:
        return self._all(obligation, Proposal)

    def settled(self, obligation: str, ref: str) -> bool:
        """Whether the obligation has a result: a gap, or a corroborated finding."""
        if self.gaps(obligation, ref):
            return True
        return any(f.state is FindingState.CORROBORATED for _, f in self.findings(obligation, ref))

    def unqualified(self, obligation: str, ref: str) -> list[Proposal]:
        """The proposals that asked about the obligation and left it unqualified: they carry notes and stored no check
        that tests it."""
        rounds = []
        for _, proposal in self.proposals(obligation):
            if not proposal.notes:
                continue
            tested = {ref_name for digest in proposal.checks for ref_name in self._refs(digest)}
            if ref not in tested:
                rounds.append(proposal)
        return rounds

    def _refs(self, check_digest: str) -> list[str]:
        return list(self._ctx.get(check_digest, Check).obligations)
