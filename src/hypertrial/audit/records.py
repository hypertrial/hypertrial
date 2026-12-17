"""Records of a v1 audit, from the audit itself through its checks, runs, findings and report.

Every record is frozen and rejects unknown fields. Records that rest on other records name their digests in `depends`
(claim, obligation, check, run, finding, then report). A record with a named digest field (a CAS version's claims, a
run's check) must list the same digests in `depends`, so the store walks the same edges the record states. Staleness is
not a field: store.py keeps it in an index, so a record's digest never changes.
"""

import re
from collections.abc import Iterable, Iterator
from enum import StrEnum
from pathlib import Path, PurePosixPath
from typing import Annotated, Literal, Self

from pydantic import (
    AfterValidator,
    AwareDatetime,
    BaseModel,
    ConfigDict,
    Field,
    JsonValue,
    StringConstraints,
    model_validator,
)

from hypertrial.audit.trace_harness import (
    MAX_CALLS,
    OPERATIONS,
    built_ref,
    counted,
    is_counter,
    is_ref,
    nested_marker,
)

ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
DIGEST = re.compile(r"[0-9a-f]{64}")
Ident = Annotated[str, StringConstraints(pattern=rf"^{ID.pattern}$")]
MethodName = Annotated[
    str, StringConstraints(pattern=rf"^({'|'.join(OPERATIONS)}|{ID.pattern})$")
]  # a public name, or an operation the trace harness applies with the built-in
Ref = Annotated[
    str, StringConstraints(pattern=rf"^{ID.pattern}@[1-9][0-9]*$")
]  # obligation ID@version
Digest = Annotated[str, StringConstraints(pattern=rf"^{DIGEST.pattern}$")]
ObjectId = Annotated[str, StringConstraints(pattern=r"^([0-9a-f]{40}|[0-9a-f]{64})$")]
Text = Annotated[str, StringConstraints(min_length=1)]


def _relative(value: str) -> str:
    parts = value.split("/")
    if (
        "\\" in value
        or any(ord(char) < 32 for char in value)
        or any(part in ("", ".", "..") for part in parts)
        or PurePosixPath(value).is_absolute()
    ):
        raise ValueError(f"not a normalised relative path: {value!r}")
    return value


def _absolute(value: str) -> str:
    if not Path(value).is_absolute():
        raise ValueError(f"not an absolute path: {value!r}")
    return value


RelPath = Annotated[str, AfterValidator(_relative)]
AbsPath = Annotated[str, AfterValidator(_absolute)]


class Record(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)


def _unique(values: Iterable[object], what: str) -> None:
    listed = list(values)
    if len(set(listed)) != len(listed):
        raise ValueError(f"duplicate {what}")


class AuditStatus(StrEnum):
    DRAFTING_CAS = "drafting_cas"
    AWAITING_CAS_APPROVAL = "awaiting_cas_approval"
    DERIVING_FAS = "deriving_fas"
    VERIFYING = "verifying"
    AWAITING_REVIEW = "awaiting_review"
    PUBLISHED = "published"
    HELD = "held"
    INCOMPLETE = "incomplete"
    INTERRUPTED = "interrupted"


class InventoryKind(StrEnum):
    CODE = "code"
    TEST = "test"
    DOC = "doc"
    OTHER = "other"


class ClaimKind(StrEnum):
    OBSERVATION = "observation"
    INFERENCE = "inference"
    UNKNOWN = "unknown"


class Basis(StrEnum):
    """How a claim source bears on its claim: it shows the behaviour, the claim is concluded from it, or the Generator could
    not tell."""

    OBSERVATION = "observation"
    INFERENCE = "inference"
    UNKNOWN = "unknown"


class ExampleKind(StrEnum):
    ACCEPTED = "accepted"
    FORBIDDEN = "forbidden"
    BOUNDARY = "boundary"


class CoverageStatus(StrEnum):
    MAPPED = "mapped"
    UNRESOLVED = "unresolved"
    OUT_OF_SCOPE = "out_of_scope"


class QualStatus(StrEnum):
    UNQUALIFIED = "unqualified"
    QUALIFIED = "qualified"
    REJECTED = "rejected"


class Evidence(StrEnum):
    BEHAVIORAL = "behavioral"
    PROOF = "proof"


class CheckKind(StrEnum):
    TRACE = "trace"
    RELATION = "relation"
    Z3 = "z3"
    LEAN = "lean"


# The kinds whose runs execute the target's code: a trace, and a relation's two traces.
BEHAVIORAL_KINDS = frozenset({CheckKind.TRACE, CheckKind.RELATION})


class RunOutcome(StrEnum):
    PASSED = "passed"
    FAILED = "failed"
    ERROR = "error"
    STOPPED = "stopped"


class ProofStatus(StrEnum):
    VALIDATED = "validated"  # z3 proved the negation unsatisfiable, or the Lean checker accepted the solution
    REFUTED = "refuted"  # z3 found a model of the negation
    UNKNOWN = "unknown"  # z3 gave up
    REJECTED = "rejected"  # the check itself is not acceptable: a script or a solution that does not qualify
    INCOMPLETE = "incomplete"  # the checker did not finish


# How a proof's status reads as a run's outcome: only a validated proof passes, only a refuted one fails.
PROOF_OUTCOMES = {
    ProofStatus.VALIDATED: RunOutcome.PASSED,
    ProofStatus.REFUTED: RunOutcome.FAILED,
    ProofStatus.UNKNOWN: RunOutcome.ERROR,
    ProofStatus.REJECTED: RunOutcome.ERROR,
    ProofStatus.INCOMPLETE: RunOutcome.ERROR,
}


class NativeOutcome(StrEnum):
    PASSED = "passed"
    FAILED = "failed"
    ERROR = "error"  # the command did not run to completion; the output names the reason


class MutationOperator(StrEnum):
    COMPARISON = (
        "comparison"  # a comparison operator flipped to its neighbour: < to <=, == to !=, and so on
    )
    CONSTANT = "constant"  # an integer constant shifted up by one


class Detection(StrEnum):
    DETECTED = "detected"  # at least one check failed on the mutant
    UNDETECTED = "undetected"  # no check failed on the mutant
    INVALID = "invalid"  # the mutant does not compile, or no check ran it to a result


class Verdict(StrEnum):
    SUPPORTS = "supports"
    CONTRADICTS = "contradicts"
    OPEN = "open"


class FindingState(StrEnum):
    CANDIDATE = "candidate"
    CORROBORATED = "corroborated"
    REJECTED = "rejected"


class CritiqueVerdict(StrEnum):
    REPRODUCED = "reproduced"
    WITNESS_CONFIRMED = "witness_confirmed"
    CONFIRMED = "confirmed"  # a supports finding's evidence meets its obligation's standard
    REJECTED = "rejected"


# Critique verdicts that count toward corroborating a contradiction, and toward confirming a supports finding.
CORROBORATING = frozenset({CritiqueVerdict.REPRODUCED, CritiqueVerdict.WITNESS_CONFIRMED})
CONFIRMING = frozenset({CritiqueVerdict.CONFIRMED})


class ResultKind(StrEnum):
    ESTABLISHED = "established"
    BUG = "bug"
    MODEL_RESULT_WITH_GAP = "model_result_with_gap"  # a proof of a model, with no tying trace or no model-to-code evidence
    GAP = "gap"


class GapLabel(StrEnum):
    INCONCLUSIVE = "inconclusive"
    UNSUPPORTED = "unsupported"
    UNATTEMPTED = "unattempted"


class ReportState(StrEnum):
    DRAFT = "draft"
    PUBLISHED = "published"


class HoldAction(StrEnum):
    """What a person can do about a held, incomplete or interrupted audit; the wire's holdAction."""

    RESUME = "resume"
    RAISE_BUDGET = "raise_budget"
    EDIT_SPECIFICATION = "edit_specification"
    NEW_AUDIT = "new_audit"
    OPEN_SETTINGS = "open_settings"


# Audit statuses that name why work stopped, and so must carry a hold reason.
STOPPED_STATUSES = frozenset({AuditStatus.HELD, AuditStatus.INCOMPLETE, AuditStatus.INTERRUPTED})
# Stopped audits that a run continues from the status in resume_from.
RESUMABLE = frozenset({AuditStatus.HELD, AuditStatus.INTERRUPTED})


class Scope(Record):
    paths: list[RelPath] = []  # empty means the whole repository
    note: str = ""

    @model_validator(mode="after")
    def _unique_paths(self) -> Self:
        _unique(self.paths, "scope path")
        return self


class Budget(Record):
    dollars: float = Field(gt=0, allow_inf_nan=False)
    wall_clock_seconds: float = Field(gt=0, allow_inf_nan=False)
    scl_rounds: int = Field(ge=1)  # per-loop round caps
    ivl_rounds: int = Field(ge=1)


class Audit(Record):
    id: Ident
    repo: AbsPath
    revision: ObjectId  # full commit ID the audit pins
    scope: Scope
    model: Text
    budget: Budget
    status: AuditStatus
    hold_reason: Text | None = None
    hold_action: HoldAction | None = (
        None  # what fixes a stopped audit; set exactly when hold_reason is
    )
    resume_from: AuditStatus | None = None  # the status a held or interrupted audit continues from
    created: AwareDatetime
    prior: Ident | None = None  # the audit this one re-audits
    native_command: list[
        Text
    ] = []  # the target's own test command as an argv; empty when it is not run

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if (self.status in STOPPED_STATUSES) != (self.hold_reason is not None):
            raise ValueError(
                "a hold reason is required exactly when the audit is held, incomplete or interrupted"
            )
        if (self.status in STOPPED_STATUSES) != (self.hold_action is not None):
            raise ValueError(
                "a hold action is required exactly when the audit is held, incomplete or interrupted"
            )
        if (self.status in RESUMABLE) != (self.resume_from is not None):
            raise ValueError(
                "a resume point is required exactly when the audit is held or interrupted"
            )
        if self.prior == self.id:
            raise ValueError("an audit cannot re-audit itself")
        return self


class InventoryItem(Record):
    path: RelPath
    kind: InventoryKind
    blob_digest: ObjectId  # Git object ID of the blob at the pinned revision
    symlink: bool = False  # the blob is a link target, which is never classified as code or tests

    @model_validator(mode="after")
    def _symlink_is_other(self) -> Self:
        if self.symlink and self.kind is not InventoryKind.OTHER:
            raise ValueError("a symlink is classified other")
        return self


class Inventory(Record):
    revision: ObjectId
    items: list[InventoryItem]

    @model_validator(mode="after")
    def _unique_paths(self) -> Self:
        _unique((item.path for item in self.items), "inventory path")
        return self


class Source(Record):
    path: RelPath
    lines: tuple[int, int] | None = None  # 1-based, inclusive

    @model_validator(mode="after")
    def _line_range(self) -> Self:
        if self.lines is not None and not 1 <= self.lines[0] <= self.lines[1]:
            raise ValueError("line range must start at 1 or later and not end before it starts")
        return self


class SidedSource(Source):
    # The side a disagreement's source takes. None when none was recorded, which never marks a bug (records stored before sides).
    side: Literal["a", "b"] | None = None


class ClaimSource(Source):
    basis: Basis


def _not_a_write(operation: str) -> str:
    if operation in ("__setattr__", "__delattr__"):
        raise ValueError("a model link stands for a method, never an attribute write")
    return operation


class ModelLink(Source):
    target: Text  # the dotted path of the class the model stands for, as a trace's construct step names it
    # The method the model's transition stands for. Not an attribute write: a link names no attribute, so any write
    # would tie it.
    operation: Annotated[MethodName, AfterValidator(_not_a_write)]
    transitions: Text  # the state changes the model captures, in words


class Example(Record):
    kind: ExampleKind
    start: Text  # the starting condition
    action: Text
    result: Text


class Assumption(Record):
    """A premise a version's claims rest on. Its digest covers its dependencies, so a change to one reaches every claim
    that cites it, directly or through `depends`."""

    id: Ident
    version: int = Field(ge=1)
    text: Text
    justification: Text  # why the sources make it reasonable
    scope: Text  # where it applies, in words
    invalidated_when: Text  # what would make it false, in words
    depends: list[Digest]  # digests of the Assumption records it rests on

    @model_validator(mode="after")
    def _links(self) -> Self:
        _unique(self.depends, "assumption dependency")
        return self


class Claim(Record):
    id: Ident
    parent: Ident | None = None
    text: Text
    kind: ClaimKind
    sources: list[ClaimSource] = Field(min_length=1)
    examples: list[Example] = []
    depends_on: list[Ident] = []  # claim IDs
    assumptions: list[Digest] = []  # digests of the Assumption records this claim rests on
    depends: list[Digest] = []  # the same digests: staleness walks depends

    @model_validator(mode="after")
    def _links(self) -> Self:
        _unique(self.depends_on, "claim dependency")
        _unique(self.assumptions, "claim assumption")
        if self.parent == self.id or self.id in self.depends_on:
            raise ValueError("a claim cannot be its own parent or dependency")
        if self.depends != self.assumptions:
            raise ValueError("depends must list the assumption digests, in order")
        return self


class Coverage(Record):
    status: CoverageStatus
    claim_ids: list[Ident] = []

    @model_validator(mode="after")
    def _claims(self) -> Self:
        if (self.status is CoverageStatus.MAPPED) != bool(self.claim_ids):
            raise ValueError("only mapped coverage names claim IDs")
        _unique(self.claim_ids, "coverage claim ID")
        return self


class HeldKind(StrEnum):
    """What a held item raises: a question about intent, a weakness (a forbidden outcome a claim allows), an overconstraint
    (a valid alternative a claim excludes), a disagreement between sources, or a dispute (a confirmed objection that the
    refinements of its claims have already tried twice)."""

    QUESTION = "question"
    WEAKNESS = "weakness"
    OVERCONSTRAINT = "overconstraint"
    DISAGREEMENT = "disagreement"
    DISPUTE = "dispute"


class HeldIntent(Record):
    """An item the CAS holds for a person: a question about intent, a weakness or overconstraint in a claim, or a disagreement
    between sources. A supported intent is kept with its resolution and assumptions, so later rounds do not infer it again;
    an unresolved item is still held at approval."""

    kind: HeldKind
    question: Text
    consequence: Text  # what would change in the audit depending on the answer
    material: bool  # the answer changes what behaviour the audit accepts or forbids
    example: Text | None = None  # a concrete case, when useful
    affected_claim_ids: list[Ident] = []
    resolution: Text | None = None  # None while the item is still held
    assumptions: list[Text] = []  # what the resolution rests on
    sources: list[SidedSource] = []  # a disagreement's sources, each with the side it states

    @model_validator(mode="after")
    def _disagreement(self) -> Self:
        places = {(source.path, source.lines) for source in self.sources}
        if self.kind is HeldKind.DISAGREEMENT and len(places) < 2:
            raise ValueError(
                "a disagreement needs at least two distinct sources, each stating one side"
            )
        return self


class Qualification(Record):
    status: QualStatus = QualStatus.UNQUALIFIED
    notes: str = ""  # the Discriminator's notes


class Objection(BaseModel):
    """A confirmed objection the Discriminator raised: the IDs it names and its defect. The judge reads its own earlier
    objections back on later passes."""

    model_config = ConfigDict(extra="forbid", frozen=True)
    ids: list[str]
    defect: str


class CasVersion(Record):
    version: int = Field(ge=1)
    claims: list[Digest]  # digests of the Claim records in this version
    assumptions: list[
        Digest
    ]  # digests of the Assumption records in this version, in dependency order
    coverage: dict[RelPath, Coverage]  # keyed by inventory path
    held: list[HeldIntent] = []
    merges: dict[Ident, list[Ident]] = {}  # prior claim ID to the claim IDs it became
    disputes: dict[
        str, int
    ] = {}  # claim or assumption ID to the refinements a confirmed objection or supported hit sent it back for
    objections: list[
        Objection
    ] = []  # the confirmed objections the judge raised on earlier passes, in order
    judged: Digest | None = None  # the CasVersion the judge last read
    challenged: list[
        Digest
    ] = []  # every Claim a challenge has read, so each text is challenged once
    # On a version the engine's checks refused: the repairs its round had used, so a stopped round resumes its count.
    repairs: int | None = None
    qualification: Qualification = Field(default_factory=Qualification)
    depends: list[Digest]

    @model_validator(mode="after")
    def _depends_on_claims(self) -> Self:
        _unique(self.claims, "claim digest")
        _unique(self.assumptions, "assumption digest")
        if self.depends != [*self.claims, *self.assumptions]:
            raise ValueError("depends must list the claim digests, then the assumption digests")
        return self


class Obligation(Record):
    id: Ident
    version: int = Field(ge=1)
    statement: Text
    claim_ids: list[Ident] = Field(min_length=1)
    assumptions: list[Text] = []
    cornerstone: bool
    evidence: Evidence
    qualification: Qualification = Field(default_factory=Qualification)
    depends: list[Digest]  # digests of the Claim records it rests on

    @model_validator(mode="after")
    def _claims(self) -> Self:
        _unique(self.claim_ids, "obligation claim ID")
        return self


class FasVersion(Record):
    version: int = Field(ge=1)
    cas: Digest  # the CAS version this FAS derives from
    obligations: list[Digest]
    # Prior obligation ref to the refs it became, as the CAS merge map does for claims. Assumptions and
    # counterexample findings carry over to the new obligations through this map.
    merges: dict[Ref, list[Ref]] = {}
    # The highest version each obligation ID has reached in this audit's FAS versions, so a removed ID that returns
    # does not restart at version 1.
    versions: dict[Ident, int] = {}
    qualification: Qualification = Field(default_factory=Qualification)
    # The Discriminator's last objection, kept through an engine refusal so the next refinement sees it with the refusal.
    objection: str = ""
    disputes: dict[
        str, int
    ] = {}  # obligation ID to the refinements a confirmed objection sent it back for; "" for one naming none
    disputed: list[
        Objection
    ] = []  # the disputed objections still on an obligation of this version; each flags its claims at handoff
    objections: list[
        Objection
    ] = []  # the judge's confirmed objections on earlier passes of this CAS, in order
    judged: Digest | None = None  # the FasVersion the judge last read
    # On a version the engine's checks refused: the repairs its round had used, so a stopped round resumes its count.
    repairs: int | None = None
    depends: list[Digest]

    @model_validator(mode="after")
    def _depends(self) -> Self:
        _unique(self.obligations, "obligation digest")
        if self.depends != [self.cas, *self.obligations]:
            raise ValueError("depends must list the CAS digest, then the obligation digests")
        for targets in self.merges.values():
            _unique(targets, "merge target")
        return self


class Returns(Record):
    kind: Literal["returns"] = "returns"
    value: JsonValue


class Raises(Record):
    kind: Literal["raises"] = "raises"
    exception: Ident


Outcome = Annotated[Returns | Raises, Field(discriminator="kind")]


class Expected(Record):
    observation: Ident
    # the exact obligation versions this observation tests; setup steps name none
    obligations: list[Ref] = []
    outcome: Outcome


class Observation(Record):
    step: Ident
    observation: Ident
    outcome: Outcome


class Construct(Record):
    op: Literal["construct"] = "construct"
    id: Ident
    target: Text  # class or function path
    args: list[JsonValue] = []
    expect: Expected


class Call(Record):
    op: Literal["call"] = "call"
    id: Ident
    receiver: Ident  # ID of the construct step that made the object
    method: MethodName
    args: list[JsonValue] = []
    repeat: int = Field(1, ge=1)  # how many times the call runs with these arguments
    expect: Expected

    @model_validator(mode="after")
    def _setup_repeats(self) -> Self:
        if self.repeat > 1 and self.expect.obligations:
            raise ValueError("a step that tests an obligation may not repeat: only setup repeats")
        return self


class Loop(Record):
    """A setup group of call steps that run in order `times` times. In its steps, an argument or an expected returned value
    {"$i": k} is the iteration number, from 0, plus k. It gives one observation: the first call that did not match, with
    its iteration and inner step, after which the loop stops, or else the last call. Its own expectation is to return
    null and names no obligation; its steps name none and do not repeat, and loops do not nest."""

    op: Literal["loop"] = "loop"
    id: Ident
    times: int = Field(ge=1)
    steps: list[Call] = Field(min_length=1)
    expect: Expected

    @model_validator(mode="after")
    def _setup(self) -> Self:
        if self.expect.obligations or self.expect.outcome != Returns(value=None):
            raise ValueError(f"loop {self.id} is setup: it tests no obligation and expects null")
        for step in self.steps:
            if step.repeat != 1 or step.expect.obligations:
                raise ValueError(
                    f"step {step.id} is in loop {self.id}, so it tests no obligation and does not repeat"
                )
        return self


Step = Annotated[Construct | Call | Loop, Field(discriminator="op")]


def _calls(step: Step) -> list[Construct | Call]:
    """The steps that run: a loop's call steps, or the step itself."""
    return list(step.steps) if isinstance(step, Loop) else [step]


def refs(step: Step) -> list:
    """The construct step IDs a step, or a loop's steps, pass as {"$ref": <id>} arguments."""
    return [
        arg["$ref"]
        for item in _calls(step)
        for arg in item.args
        if isinstance(arg, dict) and is_ref(arg)
    ]


def _sequence(steps: list[Step]) -> None:
    """The rules a sequence of steps keeps, for a trace and for each side of a relation: unique IDs, a {"$ref": <id>} or
    {"$i": k} only as a whole value, $i only in a loop's steps, and every call on an object, and every $ref argument
    naming one, that an earlier construct step built."""
    every = [*steps, *(item for step in steps if isinstance(step, Loop) for item in step.steps)]
    _unique((step.id for step in every), "step ID")
    _unique((step.expect.observation for step in every), "observation ID")
    built: set[str] = set()
    for step in steps:
        for item in _calls(step):
            value = item.expect.outcome.value if isinstance(item.expect.outcome, Returns) else None
            if any(map(nested_marker, [*item.args, value])):
                raise ValueError(f"step {item.id} nests a $ref or $i: each is a whole value only")
            for counter in [
                v for v in [*item.args, value] if isinstance(v, dict) and is_counter(v)
            ]:
                if not isinstance(step, Loop) or type(counter["$i"]) is not int:
                    raise ValueError(
                        f"step {item.id} counts with $i, which only a loop's steps may, with an int"
                    )
            for ref in refs(item):
                if not isinstance(ref, str) or ref not in built:
                    raise ValueError(
                        f"step {item.id} passes {ref!r}, which no earlier construct step built"
                    )
            if isinstance(item, Call) and item.receiver not in built:
                raise ValueError(
                    f"call {item.id} has no earlier construct for receiver {item.receiver}"
                )
        if isinstance(step, Construct):
            built.add(step.id)


class TraceBody(Record):
    entry_point: Text
    initial_state: dict[str, JsonValue] = {}
    steps: list[Step] = Field(min_length=1)

    @model_validator(mode="after")
    def _steps(self) -> Self:
        _sequence(self.steps)
        return self


class Pair(Record):
    left: Ident  # the ID of a call observation on the left side
    right: Ident  # the ID of a call observation on the right side


def _count(steps: list[Step]) -> int:
    """How many calls an execution runs: each call's repeats, and each loop's times its steps."""
    return sum(
        step.times * len(step.steps) if isinstance(step, Loop) else getattr(step, "repeat", 0)
        for step in steps
    )


def _behaviour(steps: list[Step]) -> list[tuple[dict[str, object], int]]:
    """An execution's steps as they run, each with how often it runs in a row: IDs and expectations left out, and a call's
    receiver and {"$ref": <id>} arguments as their construct's position among the constructs. The same calls compare equal
    whether repeated, looped or written out: a loop counts as its calls, each with $i counted for its iteration."""
    built = [step.id for step in steps if isinstance(step, Construct)]

    def plain(step: Construct | Call, iteration: int = 0) -> dict[str, object]:
        entry: dict[str, object] = step.model_dump(exclude={"id", "expect", "repeat"})
        entry["args"] = [
            {"$ref": built.index(ref)}
            if isinstance(ref := built_ref(arg), str)
            else counted(arg, iteration)
            for arg in step.args
        ]
        if isinstance(step, Call):
            entry["receiver"] = built.index(step.receiver)
        return entry

    def run() -> Iterator[tuple[dict[str, object], int]]:
        for step in steps:
            if isinstance(step, Loop):
                for iteration in range(step.times):
                    yield from ((plain(item, iteration), 1) for item in step.steps)
            else:
                yield plain(step), step.repeat if isinstance(step, Call) else 1

    runs: list[tuple[dict[str, object], int]] = []
    for entry, times in run():
        if runs and runs[-1][0] == entry:
            times += runs.pop()[1]
        runs.append((entry, times))
    return runs


class RelationBody(Record):
    """Two executions of one entry point, each run in fresh state, whose paired call observations must hold the same value.
    It states a relation when no exact output is derivable from the claim, but two executions must agree."""

    entry_point: Text
    premise: Text  # why the two executions must agree, in words
    premise_sources: list[Source] = Field(
        min_length=1
    )  # where the premise is stated: a source of the obligation's claims
    left: list[Step] = Field(min_length=1)
    right: list[Step] = Field(min_length=1)
    equal: list[Pair] = Field(min_length=1)

    @property
    def steps(self) -> list[Step]:
        """Both executions' steps, the left first."""
        return [*self.left, *self.right]

    @model_validator(mode="after")
    def _relation(self) -> Self:
        if not self.premise.strip():
            raise ValueError("a relation's premise is blank")
        _sequence(self.left)
        _sequence(self.right)
        # A side over the call cap is refused later; its loops are never expanded to compare it.
        if max(_count(self.left), _count(self.right)) <= MAX_CALLS and _behaviour(
            self.left
        ) == _behaviour(self.right):
            raise ValueError(
                "a relation compares two different executions, and these are identical"
            )
        every = [
            *self.steps,
            *(item for step in self.steps if isinstance(step, Loop) for item in step.steps),
        ]
        _unique((step.id for step in every), "step ID across both executions")
        _unique(
            (step.expect.observation for step in every),
            "observation ID across both executions",
        )
        _unique(((pair.left, pair.right) for pair in self.equal), "pair")
        for step in self.steps:
            if isinstance(step, Construct) and step.expect.obligations:
                raise ValueError(
                    f"construct step {step.id} of a relation tests no obligation: only its paired calls do"
                )
        left = {step.expect.observation for step in self.left if isinstance(step, Call)}
        right = {step.expect.observation for step in self.right if isinstance(step, Call)}
        for pair in self.equal:
            if pair.left not in left or pair.right not in right:
                raise ValueError(
                    f"pair {pair.left}/{pair.right} does not name a call observation on each side"
                )
        return self


class ProofBody(Record):
    source: Text  # z3: the SMT-LIB2 script, which asserts the negation of the property; lean: the submitted solution
    stated_property: Text  # z3: the model property in words; lean: the approved Lean source with its theorem statements
    theorem: Ident | None = None  # lean: the approved theorem the solution must prove
    allowed_imports: list[Text] = []  # lean: the modules the solution may import
    permitted_axioms: list[Text] = []  # lean: the axioms the theorem may depend on
    # the premises the proof rests on, in words: z3 the other asserts, lean the theorem's hypotheses
    assumptions: list[Text] = []
    # the operations this proof's model stands for; empty makes the result a model result
    model_of: list[ModelLink]


class Controls(Record):
    known_good: list[list[Observation]] = []  # sequences the comparator must accept
    known_bad: list[list[Observation]] = []  # sequences the comparator must reject


class Check(Record):
    id: Ident
    kind: CheckKind
    obligations: list[Ref] = Field(min_length=1)
    body: TraceBody | RelationBody | ProofBody
    controls: Controls = Field(default_factory=Controls)
    coverage: str = ""
    qualification: Qualification = Field(default_factory=Qualification)
    depends: list[Digest]  # digests of the Obligation records it tests

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        bodies = {
            CheckKind.TRACE: TraceBody,
            CheckKind.RELATION: RelationBody,
            CheckKind.Z3: ProofBody,
            CheckKind.LEAN: ProofBody,
        }
        if not isinstance(self.body, bodies[self.kind]):
            raise ValueError(
                "a trace check needs a trace body, a relation check a relation body; "
                "z3 and lean checks need a proof body"
            )
        if self.kind is CheckKind.LEAN and getattr(self.body, "theorem", None) is None:
            raise ValueError("a lean check names the approved theorem it proves")
        _unique(self.obligations, "obligation ref")
        return self


class ToolIdentity(Record):
    package_version: Text
    package_digest: Digest  # the digest of the Hypertrial package's Python sources
    harness_sha256: Digest | None = (
        None  # a trace run: the trace harness bytes that ran in the sandbox
    )
    checker: dict[str, JsonValue] | None = (
        None  # a proof run: the z3 or Lean checker identity, with its image
    )
    image_id: Text | None = None  # a trace run: the target image the harness ran in
    interpreter: Text | None = (
        None  # a trace run: the target's Python version, as the harness reports it
    )


class Observed(Record):
    step: Ident
    observation: Ident
    expected: Outcome  # the outcome the step's expectation names
    observed: Outcome
    sha256: Text | None = (
        None  # the digest of the full canonical returned value, when JSON carries it
    )
    matched: bool
    iteration: int | None = (
        None  # a loop's observation: the iteration it stopped at or ended on, from 0
    )
    inner: Ident | None = None  # a loop's observation: the step in the loop that gave it


def same_outcome(left: Observed, right: Observed) -> bool:
    """Whether two observations hold the same returned value, by the digest of its full canonical JSON. A raise has no digest,
    and neither does a value JSON cannot carry, so neither is ever the same."""
    return left.sha256 is not None and left.sha256 == right.sha256


def uncompared(left: Observed, right: Observed) -> bool:
    """Whether a relation's pair compares no value: an observation that raised, one whose value JSON cannot carry, or two
    nulls. A relation run with such a pair is an error, never a pass or a failure."""
    if any(isinstance(item.observed, Raises) or item.sha256 is None for item in (left, right)):
        return True
    return all(
        isinstance(item.observed, Returns) and item.observed.value is None for item in (left, right)
    )


class ProofResult(Record):
    status: ProofStatus
    detail: Text
    counterexample: str | None = None  # the model z3 found for a refuted property

    @model_validator(mode="after")
    def _counterexample(self) -> Self:
        if self.counterexample is not None and self.status is not ProofStatus.REFUTED:
            raise ValueError("only a refuted proof has a counterexample")
        return self


class RunRecord(Record):
    check: Digest  # digest of the Check record that ran
    revision: ObjectId
    image: Text | None = (
        None  # the image the run executed in: the target's for a trace, the checker's for a proof
    )
    tool: ToolIdentity
    entry_point: Text | None = None  # a trace run names the entry point it ran
    observations: list[Observed] = []
    unattempted: list[Ident] = []  # step IDs never reached
    outcome: RunOutcome
    limits: list[Text] = []  # what the run could not establish, such as a model-only result
    # a relation run: the pairs it compared, whose observed values decide its outcome; its observations are both sides'
    pairs: list[Pair] = []
    proof: ProofResult | None = None  # a proof run's result, in place of observations
    seconds: float = Field(ge=0)  # wall-clock seconds the runner took
    depends: list[Digest]

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if self.depends != [self.check]:
            raise ValueError("depends must list the check digest")
        if self.proof is not None:
            if self.observations or self.unattempted or self.entry_point is not None:
                raise ValueError(
                    "a proof run has no observations, unattempted steps or entry point"
                )
            if self.outcome is not PROOF_OUTCOMES[self.proof.status]:
                raise ValueError("a proof run's outcome follows from its proof status")
            return self
        if self.image is None or self.entry_point is None:
            raise ValueError("a trace run names its image and its entry point")
        _unique((item.observation for item in self.observations), "observation ID")
        attempted = {item.step for item in self.observations}
        if attempted & set(self.unattempted):
            raise ValueError("a step cannot be both observed and unattempted")
        if self.pairs:
            return self._relation_outcome()
        all_matched = all(item.matched for item in self.observations)
        if self.outcome is RunOutcome.PASSED and (self.unattempted or not all_matched):
            raise ValueError("a passed run has no unattempted steps and every observation matched")
        if self.outcome is RunOutcome.FAILED and all_matched:
            raise ValueError("a failed run has at least one unmatched observation")
        return self

    def _relation_outcome(self) -> Self:
        """A relation run's outcome follows from its pairs: a failed run has a pair that differs, and a passed one ran every
        step and has every pair the same. A pair that compares no value makes the run an error. An errored run needs no more
        than its reason. A step outside the pairs sets the starting condition, so a run in which one did not match is an
        error too."""
        if self.outcome not in (RunOutcome.PASSED, RunOutcome.FAILED):
            return self
        seen = {item.observation: item for item in self.observations}
        if any(pair.left not in seen or pair.right not in seen for pair in self.pairs):
            raise ValueError("a relation run's pairs name observations it does not hold")
        if any(uncompared(seen[pair.left], seen[pair.right]) for pair in self.pairs):
            raise ValueError("a relation run with a pair that compares no value is an error")
        paired = {name for pair in self.pairs for name in (pair.left, pair.right)}
        if any(not item.matched and item.observation not in paired for item in self.observations):
            raise ValueError("a relation run whose starting condition did not match is an error")
        differs = any(not same_outcome(seen[pair.left], seen[pair.right]) for pair in self.pairs)
        if self.outcome is RunOutcome.PASSED and (self.unattempted or differs):
            raise ValueError("a passed relation run ran every step and has every pair the same")
        if self.outcome is RunOutcome.FAILED and not differs:
            raise ValueError("a failed relation run has a pair that differs")
        return self


class NativeRun(Record):
    command: list[Text] = Field(min_length=1)  # the argv the target's own tests ran with
    revision: ObjectId
    image: Text
    outcome: NativeOutcome
    returncode: int | None  # None when the command did not complete
    output: str  # the last characters of its combined output, or the reason it could not run; may be empty
    seconds: float = Field(ge=0)  # wall-clock seconds the runner took


class CheckOutcome(Record):
    check: Digest  # the Check record that ran
    outcome: RunOutcome


class MutationControl(Record):
    """The unmutated copy's run of the selected checks. A mutation is compared with it only when every check passed."""

    revision: ObjectId  # the audit's pinned commit, which the copy was made from
    image: Text  # the runner image the checks ran in
    outcomes: list[CheckOutcome] = Field(min_length=1)
    depends: list[Digest]  # the checks the outcomes name

    @model_validator(mode="after")
    def _checks(self) -> Self:
        if self.depends != [item.check for item in self.outcomes]:
            raise ValueError("depends must list the checks the outcomes name")
        return self

    @property
    def healthy(self) -> bool:
        return all(item.outcome is RunOutcome.PASSED for item in self.outcomes)


class MutationRun(Record):
    """One seeded alteration of the pinned source, and how the selected checks answered it."""

    operator: MutationOperator
    path: RelPath
    line: int = Field(ge=1)
    column: int = Field(ge=1)  # 1-based, in characters
    original: Text  # the text the mutation replaced
    mutated: Text  # the text it put in its place
    control: Digest  # the MutationControl record the mutation was compared with
    outcomes: list[CheckOutcome]  # the checks run on the mutant; empty when it did not compile
    detection: Detection
    reason: str = ""  # why the mutant is invalid
    depends: list[Digest]  # the control, then the checks run

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if self.depends != [self.control, *(item.check for item in self.outcomes)]:
            raise ValueError("depends must list the control, then the checks run")
        failed = any(item.outcome is RunOutcome.FAILED for item in self.outcomes)
        if (self.detection is Detection.DETECTED) != failed:
            raise ValueError("a mutation is detected exactly when a check failed on it")
        if self.detection is Detection.INVALID and not self.reason:
            raise ValueError("an invalid mutation names its reason")
        return self


class Critique(Record):
    agent: Text  # the Discriminator that qualified or reproduced the finding
    verdict: CritiqueVerdict
    notes: str = ""
    # The first review is blind: it saw the obligation and its runs, never the proposal, and `assessed` is its own verdict.
    blind: bool = False
    assessed: Verdict | None = (
        None  # None when the review saw the proposal, and for an engine critique
    )

    @model_validator(mode="after")
    def _blind(self) -> Self:
        if self.blind != (self.assessed is not None):
            raise ValueError("only a blind critique names its own assessed verdict")
        return self


class Cite(Record):
    step: Ident
    observation: Ident


class Finding(Record):
    id: Ident
    obligation: Ref
    verdict: Verdict
    state: FindingState
    statement: Text  # the Generator's plain account of the evidence
    proposer: Text  # the agent that proposed the finding
    runs: list[Digest] = Field(min_length=1)  # digests of the RunRecords it rests on
    reproduction: Digest | None = None  # the fresh run that reproduced a contradiction; one of runs
    # the shortest trace run that shows the same mismatch, of a corroborated contradiction; one of runs
    reduced: Digest | None = None
    cited: list[Cite] = []
    critiques: list[Critique] = []
    depends: list[Digest]

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if self.depends != self.runs:
            raise ValueError("depends must list the run digests, in order")
        if self.verdict is Verdict.OPEN:
            raise ValueError("an open verdict is not a finding: the obligation stays open")
        if self.reproduction is not None and self.reproduction not in self.runs:
            raise ValueError("the reproduction is one of the finding's runs")
        if self.reduced is not None and (
            self.reduced not in self.runs
            or self.verdict is not Verdict.CONTRADICTS
            or self.state is not FindingState.CORROBORATED
        ):
            raise ValueError(
                "a smallest reproduction is one of the runs of a corroborated contradiction"
            )
        if any(critique.agent == self.proposer for critique in self.critiques):
            raise ValueError("a finding's proposer cannot critique it")
        if self.state is not FindingState.CORROBORATED:
            return self
        if not any(
            critique.blind and critique.assessed is self.verdict for critique in self.critiques
        ):
            raise ValueError(
                "a corroborated finding's blind review must assess the finding's verdict"
            )
        if self.verdict is Verdict.CONTRADICTS:
            # A bug needs its reproduction and two separate Discriminators, both of which must be positive.
            agents = {critique.agent for critique in self.critiques}
            if (
                self.reproduction is None
                or len(self.critiques) < 2
                or len(agents) != len(self.critiques)
                or any(critique.verdict not in CORROBORATING for critique in self.critiques)
            ):
                raise ValueError(
                    "a corroborated contradiction needs its reproduction and two positive critiques from separate agents"
                )
        elif self.verdict is Verdict.SUPPORTS:
            # An ESTABLISHED result needs two confirmations from separate agents, as a contradiction needs two reproductions.
            confirming = [critique for critique in self.critiques if critique.verdict in CONFIRMING]
            if len(confirming) < 2 or len({critique.agent for critique in confirming}) < 2:
                raise ValueError(
                    "a corroborated supports finding needs two confirming critiques from separate agents"
                )
        else:
            raise ValueError("only a supports or contradicts finding is corroborated")
        return self


class Guidance(Record):
    """A proposed fix for one supported bug: what to change and why, in plain words. It is a proposal only: no change is
    applied, and the engine never touches the target. Its witness is the finding's smallest reproduction, else its
    reproduction."""

    finding: Digest  # the corroborated contradiction the fix is proposed for
    obligation: Digest  # the Obligation record: the requirement the bug breaks
    witness: Digest  # the run that shows the mismatch; one of the finding's runs
    proposal: Text
    depends: list[Digest]

    @model_validator(mode="after")
    def _depends(self) -> Self:
        if self.depends != [self.finding, self.obligation, self.witness]:
            raise ValueError(
                "depends must list the finding, obligation and witness digests, in order"
            )
        return self


class Difference(Record):
    """One way a replay differs from its recorded run: the run's outcome, an observation's value or match, a proof's status, or
    an environment field both runs record."""

    step: Ident | None = (
        None  # an observation's step; None for a proof status, the outcome or an environment field
    )
    observation: Ident | None = None
    field: Text | None = (
        None  # the run's outcome, an environment field: image, or tool.<name> for a tool identity field
    )
    recorded: JsonValue  # the recorded value; None when the recorded run has no such step
    replayed: JsonValue  # the replayed value; None when the replay has no such step


class Replay(Record):
    """A later run of a recorded run's check, against the revision and environment that run captured. It compares the two, or
    names why the check could not run. It is a comparison, not evidence: no obligation depends on it and no report lists it.
    The journal records each replay of a run, in order."""

    run: Digest  # the recorded RunRecord that was replayed
    replayed: RunRecord | None = None  # the fresh run; None when it could not run
    unavailable: Text | None = None  # the plain reason it could not run
    # the proof status row, the outcome row, the observation rows in step order, then the environment fields that differ;
    # the first observation or proof row is the first difference
    differences: list[Difference] = []
    depends: list[Digest]  # the recorded run

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if self.depends != [self.run]:
            raise ValueError("depends must list the recorded run digest")
        if (self.replayed is None) == (self.unavailable is None):
            raise ValueError("a replay holds either its fresh run or the reason it could not run")
        if self.replayed is None and self.differences:
            raise ValueError("a replay that could not run has no differences")
        return self


class Gap(Record):
    ref: Text  # an obligation ref or a claim ID
    label: GapLabel
    reason: Text
    depends: list[Digest]


class Cost(Record):
    """What model calls and checker runs cost. A call or run shared by several obligations is split evenly across them, so
    the counts may be fractions; the unattributed remainder holds what no obligation has."""

    dollars: float = Field(default=0.0, ge=0)
    model_calls: float = Field(default=0.0, ge=0)
    checker_runs: float = Field(default=0.0, ge=0)
    seconds: float = Field(default=0.0, ge=0)


class Disputed(Record):
    """An open question about a requirement a bug rests on: a material disagreement no person has resolved, whose sources that
    are not code take both sides."""

    question: Text  # the held disagreement, as the specification review states it
    claims: list[Ident]  # the claims it affects
    sources: list[SidedSource]  # the places that disagree, each with its side


class ResultRow(Record):
    obligation: Ref
    cornerstone: bool
    result: ResultKind
    evidence: Evidence
    formal_coverage: str  # the coverage of the proof checks it replays, or "none"
    concrete_coverage: str  # the coverage of the trace checks it replays, or "none"
    # what the result does not cover, one sentence each; empty when nothing is recorded
    limits: list[Text]
    applicability: Text  # model or implementation
    fresh: bool = False  # the result was produced against the current inputs
    replay: list[Digest] = []  # run digests that replay the result
    conflicts: list[
        Digest
    ] = []  # run and native-run digests that disagree with the result; shown, not routed
    # Guidance records for this row's supported bugs; shown, not applied
    guidance: list[Digest] = []
    # what the prior audit reported for this obligation and which inputs differ; None when it did not report it
    prior_note: Text | None = None
    changed: list[
        Digest
    ] = []  # this row's obligation, checks and runs that the prior result did not rest on
    cost: Cost  # what the calls and runs made for this obligation cost, failed attempts included
    # a bug's open questions: unresolved material disagreements naming one of its claims whose non-code sources take both
    # sides; shown, and the bug stays a bug
    disputed: list[Disputed] = []


class SuspectedDefect(Record):
    """A disagreement between the code and a document that no result settled: listed for a person, never counted as a bug."""

    question: Text  # the held disagreement, as the specification review states it
    claims: list[Ident]  # the claims it affects
    sources: list[Source]  # the places that disagree
    reasons: list[Text]  # why its claims are not settled, one gap reason each


class Report(Record):
    audit: Ident
    revision: ObjectId
    scope: Scope
    cas: Digest
    fas: Digest
    summary: Text  # a plain statement of the outcome, including when no supported bugs were found
    results: list[ResultRow]
    findings: list[Digest]
    # the audit's rejected findings on the FAS's obligations, kept with their reasons and evidence
    rejected: list[Digest]
    gaps: list[Digest]
    # "Suspected defect, not reproduced": shown, and no part of any result or count
    suspected: list[SuspectedDefect] = []
    native: Digest | None = (
        None  # the target's own test run of this audit, when a command was given
    )
    # the cost of calls and runs that name no obligation, such as SCL and FAS calls
    unattributed: Cost
    state: ReportState
    frozen_digest: Digest | None = None  # the draft this published report freezes
    depends: list[Digest]

    @property
    def expected_depends(self) -> list[str]:
        """The digests this report rests on, in order: CAS, FAS, findings, rejected findings, gaps, replay runs, conflicts,
        guidance, the native run, then the draft."""
        replay = [digest for row in self.results for digest in row.replay]
        conflicts = [digest for row in self.results for digest in row.conflicts]
        guidance = [digest for row in self.results for digest in row.guidance]
        expected = [
            self.cas,
            self.fas,
            *self.findings,
            *self.rejected,
            *self.gaps,
            *replay,
            *conflicts,
            *guidance,
        ]
        if self.native is not None:
            expected.append(self.native)
        if self.frozen_digest is not None:
            expected.append(self.frozen_digest)
        return list(dict.fromkeys(expected))

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if self.depends != self.expected_depends:
            raise ValueError(
                "depends must list the report's digests: " + ", ".join(self.expected_depends)
            )
        if (self.state is ReportState.PUBLISHED) != (self.frozen_digest is not None):
            raise ValueError("a published report names the draft it freezes; a draft names none")
        return self


class Proposal(Record):
    """One Implementation Verification Loop round's check proposals for a batch of obligations: the checks that qualified
    and were stored, and the notes that the next round refines from. Its obligations are the ones it asked about."""

    round: int = Field(ge=1)
    obligations: list[Digest] = Field(min_length=1)  # digests of the Obligation records asked about
    checks: list[Digest] = []  # digests of the qualified Check records this round stored
    blocked: dict[
        str, CheckKind
    ] = {}  # obligation ref -> the missing checker, for a check this round could not run
    notes: str = ""  # the problems the next round refines from; empty when nothing needs refining
    depends: list[Digest]

    @model_validator(mode="after")
    def _depends(self) -> Self:
        _unique(self.obligations, "proposal obligation")
        _unique(self.checks, "proposal check")
        if self.depends != [*self.obligations, *self.checks]:
            raise ValueError("depends must list the obligation digests, then the check digests")
        return self


class Handoff(Record):
    """What SCL hands to IVL: the approved CAS and the FAS derived from it, with the pinned inputs and the open items.

    The coverage map is not repeated here: it is the coverage of the CAS version named by cas, which is reachable through
    that digest. Unresolved held intent items are Gap records, so the open items are in gaps as well as in held.
    """

    audit: Ident
    revision: ObjectId
    scope: Scope  # the audit's scope, as approved with the CAS
    inventory: Digest  # the pinned Inventory record
    cas: Digest  # the approved CAS version
    fas: Digest  # the qualified FAS version derived from it
    tool: ToolIdentity
    unresolved: list[RelPath] = []  # inventory paths whose coverage is unresolved
    held: list[HeldIntent] = []
    gaps: list[Digest] = []  # Gap records: claims that no obligation covers, with the reason
    depends: list[Digest]

    @model_validator(mode="after")
    def _depends(self) -> Self:
        if self.depends != [self.inventory, self.cas, self.fas, *self.gaps]:
            raise ValueError("depends must list the inventory, CAS, FAS and gap digests, in order")
        return self


class Head(Record):
    audit: Digest
    cas: Digest | None = None
    fas: Digest | None = None
    report: Digest | None = None
    approved_cas: Digest | None = (
        None  # the CAS version the human approved, which the FAS derives from
    )


class AgentAnswer(Record):
    """One settled model answer. A resumed step replays it from the journal instead of paying for the call again."""

    role: Literal["generator", "discriminator"]
    task: Text
    prompt: Digest  # digest of the prompt text that was sent
    model: Text
    cost: float = Field(ge=0)  # dollars
    answer: str  # the answer's JSON text, as the model returned it


class Event(Record):
    at: AwareDatetime
    kind: Annotated[str, StringConstraints(pattern=r"^[a-z][a-z0-9._-]{0,63}$")]
    record: Annotated[str, StringConstraints(pattern=r"^([0-9a-f]{64})?$")] = ""  # empty when none
    note: str = ""


class ChatLink(Record):
    digest: Digest  # a record the reply names; the engine drops names that are not stored
    kind: Text
    label: Text


class ChatTurn(Record):
    """One message of an audit's chat. A reply may propose CAS edits against the head it was read at; nothing applies them."""

    role: Literal["human", "assistant"]
    text: Text
    links: list[ChatLink] = []
    proposed_base: Digest | None = None  # the head CAS the proposed edits were validated against
    proposed_edits: list[dict[str, JsonValue]] = []
    depends: list[Digest] = []  # the linked records, then the proposal's base

    @model_validator(mode="after")
    def _consistent(self) -> Self:
        if (self.proposed_base is None) != (not self.proposed_edits):
            raise ValueError("proposed edits name the CAS they were validated against")
        expected = [
            *(link.digest for link in self.links),
            *([self.proposed_base] if self.proposed_base else []),
        ]
        if self.depends != list(dict.fromkeys(expected)):
            raise ValueError("depends must list the linked records, then the proposal's base")
        return self
