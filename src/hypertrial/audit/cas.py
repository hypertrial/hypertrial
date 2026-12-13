"""The CAS as data: a version's claims, coverage, held intent items and merges, the camelCase wire forms the agents and the
bridge use, and the structured edits a person makes to a version.

A version is stored as its Claim records and one CasVersion record. Content is what the loop and the edits change; the
version number and the qualification belong to the record.
"""

from collections.abc import Callable
from dataclasses import dataclass
from typing import Annotated, Any, Literal, Protocol

from pydantic import BaseModel, ConfigDict, Field, TypeAdapter, ValidationError
from pydantic.alias_generators import to_camel

from .records import (
    Basis,
    CasVersion,
    Claim,
    ClaimKind,
    Coverage,
    CoverageStatus,
    ExampleKind,
    HeldIntent,
    Qualification,
    Record,
)
from .store import Store


class Reader(Protocol):
    """Read access to stored records: a Store, or a step's Context."""

    def get[T: Record](self, record_digest: str, kind: type[T]) -> T: ...


class Wire(BaseModel):
    """A model for the camelCase wire form. It reads the wire keys, and refuses any key it does not name."""

    model_config = ConfigDict(extra="forbid", alias_generator=to_camel, populate_by_name=True)


class SourceIn(Wire):
    path: str
    lines: list[int] | None = None  # [first, last], 1-based and inclusive
    basis: Basis


class ExampleIn(Wire):
    kind: ExampleKind
    start: str
    action: str
    result: str


class ClaimIn(Wire):
    id: str
    parent: str | None = None
    text: str
    kind: ClaimKind
    sources: list[SourceIn] = []
    examples: list[ExampleIn] = []
    depends_on: list[str] = []
    assumptions: list[str] = []

    def record(self) -> Claim:
        """The stored form of this claim. Raises ValueError when the claim breaks a record rule."""
        return Claim.model_validate(self.model_dump())


class CoverageIn(Wire):
    path: str
    claim_ids: list[str] = []


class MergeIn(Wire):
    prior: str  # a claim ID of the prior version
    into: list[str] = []


class AddClaim(Wire):
    op: Literal["add_claim"]
    claim: ClaimIn


class UpdateClaim(Wire):
    op: Literal["update_claim"]
    claim: ClaimIn


class RemoveClaim(Wire):
    op: Literal["remove_claim"]
    id: str
    merged_into: list[str] = []  # the claims that absorb this one, which the merge map then records


class SetCoverage(Wire):
    op: Literal["set_coverage"]
    path: str
    status: CoverageStatus
    claim_ids: list[str] = []


class ResolveHeld(Wire):
    op: Literal["resolve_held"]
    index: int  # the position in the version's held list
    resolution: str


Edit = Annotated[
    AddClaim | UpdateClaim | RemoveClaim | SetCoverage | ResolveHeld, Field(discriminator="op")
]
EDITS: TypeAdapter[list[Edit]] = TypeAdapter(list[Edit])


@dataclass
class Content:
    claims: list[Claim]
    coverage: dict[str, Coverage]
    held: list[HeldIntent]
    merges: dict[str, list[str]]


def load(store: Reader, version: CasVersion) -> Content:
    return Content(
        claims=[store.get(digest, Claim) for digest in version.claims],
        coverage=dict(version.coverage),
        held=list(version.held),
        merges={prior: list(targets) for prior, targets in version.merges.items()},
    )


def save(
    put: Callable[[Record], str],
    content: Content,
    *,
    version: int,
    qualification: Qualification,
) -> str:
    """Store the claims, then the version that names them. Return the version's digest."""
    digests = [put(claim) for claim in content.claims]
    return put(
        CasVersion(
            version=version,
            claims=digests,
            coverage=content.coverage,
            held=content.held,
            merges=content.merges,
            qualification=qualification,
            depends=digests,
        )
    )


def claim_wire(claim: Claim) -> dict[str, Any]:
    return {
        "id": claim.id,
        "parent": claim.parent,
        "text": claim.text,
        "kind": claim.kind,
        "sources": [
            {
                "path": source.path,
                "lines": list(source.lines) if source.lines else None,
                "basis": source.basis,
            }
            for source in claim.sources
        ],
        "examples": [example.model_dump() for example in claim.examples],
        "dependsOn": claim.depends_on,
        "assumptions": claim.assumptions,
    }


def coverage_wire(coverage: Coverage) -> dict[str, Any]:
    return {"status": coverage.status, "claimIds": coverage.claim_ids}


def held_wire(item: HeldIntent) -> dict[str, Any]:
    return {
        "question": item.question,
        "affectedClaimIds": item.affected_claim_ids,
        "resolution": item.resolution,
        # Only a supported item's assumptions are in force; a held item has none yet.
        "assumptions": item.assumptions if item.resolution is not None else [],
    }


def view(store: Store, digest: str) -> dict[str, Any]:
    """A stored CAS version for the wire, with its claims inlined and its approval and staleness."""
    version = store.get(digest, CasVersion)
    content = load(store, version)
    return {
        "digest": digest,
        "version": version.version,
        "approved": digest == store.head().approved_cas,
        "stale": digest in store.stale(),
        "qualification": {
            "status": version.qualification.status,
            "notes": version.qualification.notes,
        },
        "claims": [claim_wire(claim) for claim in content.claims],
        "coverage": {path: coverage_wire(cover) for path, cover in content.coverage.items()},
        "held": [held_wire(item) for item in content.held],
        "merges": content.merges,
    }


def _index(claims: list[Claim], claim_id: str) -> int:
    for index, claim in enumerate(claims):
        if claim.id == claim_id:
            return index
    raise ValueError(f"no claim {claim_id} in this CAS version")


@dataclass(frozen=True)
class Citable:
    """What a claim may cite and a coverage row may name, at the pinned revision."""

    known: frozenset[str]  # every path in the pinned inventory
    in_scope: frozenset[str]
    lines: Callable[
        [str], int
    ]  # the line count of a path; raises ValueError when it has no readable text


def line_count(text: str) -> int:
    return text.count("\n") + (0 if not text or text.endswith("\n") else 1)


def reason(exc: ValueError) -> str:
    """A plain one-line reason for a refused value: the first field's message for a validation error."""
    if isinstance(exc, ValidationError):
        first = exc.errors()[0]
        return f"{'.'.join(str(part) for part in first['loc'])}: {first['msg']}"
    return str(exc)[:200]


# The claim kinds that state behaviour, so each needs an accepted and a forbidden example. An unknown claim asserts none.
BEHAVIOURAL = frozenset({ClaimKind.OBSERVATION, ClaimKind.INFERENCE})


def claim_problems(claims: list[Claim], citable: Citable) -> list[str]:
    """The checks on claims: each cited path is pinned, in scope and readable, its lines exist, named claims are in the
    version, and a behavioural claim has an accepted and a forbidden example."""
    problems: list[str] = []
    ids = {claim.id for claim in claims}
    parents = {claim.id: claim.parent for claim in claims}
    for claim in claims:
        seen = {claim.id}
        ancestor = claim.parent
        while ancestor is not None and ancestor in parents:
            if ancestor in seen:
                problems.append(f"claim {claim.id} is its own ancestor through parent links")
                break
            seen.add(ancestor)
            ancestor = parents[ancestor]
        kinds = {example.kind for example in claim.examples}
        if claim.kind in BEHAVIOURAL and not {ExampleKind.ACCEPTED, ExampleKind.FORBIDDEN} <= kinds:
            problems.append(
                f"claim {claim.id} states behaviour, so it needs an accepted and a forbidden example"
            )
    for claim in claims:
        for source in claim.sources:
            if source.path not in citable.known:
                problems.append(
                    f"claim {claim.id} cites {source.path}, which is not in the pinned inventory"
                )
                continue
            if source.path not in citable.in_scope:
                problems.append(f"claim {claim.id} cites {source.path}, which is out of scope")
                continue
            try:
                count = citable.lines(source.path)
            except ValueError:
                problems.append(f"claim {claim.id} cites {source.path}, which is not readable text")
                continue
            if source.lines and source.lines[1] > count:
                problems.append(
                    f"claim {claim.id} cites lines {source.lines[0]}-{source.lines[1]} of {source.path}, "
                    f"which has {count} lines"
                )
        named = [*([claim.parent] if claim.parent else []), *claim.depends_on]
        for other in named:
            if other not in ids:
                problems.append(
                    f"claim {claim.id} names {other}, which is not a claim of this version"
                )
    return problems


def _redirect(merges: dict[str, list[str]], removed: str, into: list[str]) -> dict[str, list[str]]:
    """The merge map after a claim is removed: merges that named it name the claims that absorb it, or are dropped."""
    moved: dict[str, list[str]] = {}
    for prior, targets in merges.items():
        if prior == removed:
            continue
        kept = [cid for cid in targets if cid != removed]
        if removed in targets:
            kept += into
        if kept:
            moved[prior] = list(dict.fromkeys(kept))
    if into:
        moved[removed] = into
    return moved


def apply_edits(content: Content, edits: list[Edit], citable: Citable) -> Content:
    """The content after a person's edits, in order. Raises ValueError with a plain reason for an edit the version cannot
    take; the result is checked as a whole, so an invalid version is never returned.

    A removed claim is taken out of coverage, held items and the claims that name it; the merge map re-points the merges
    that named it to the claims that absorb it, or drops them.
    """
    claims = list(content.claims)
    coverage = dict(content.coverage)
    held = list(content.held)
    merges = {prior: list(targets) for prior, targets in content.merges.items()}
    for edit in edits:
        if isinstance(edit, AddClaim):
            if any(claim.id == edit.claim.id for claim in claims):
                raise ValueError(f"claim {edit.claim.id} already exists")
            if edit.claim.id in merges:
                raise ValueError(
                    f"claim {edit.claim.id} is a merged claim; its ID cannot be reused"
                )
            claims.append(edit.claim.record())
        elif isinstance(edit, UpdateClaim):
            claims[_index(claims, edit.claim.id)] = edit.claim.record()
        elif isinstance(edit, RemoveClaim):
            _index(claims, edit.id)
            claims = [claim for claim in claims if claim.id != edit.id]
            claims = [
                claim.model_copy(
                    update={
                        "parent": None if claim.parent == edit.id else claim.parent,
                        "depends_on": [dep for dep in claim.depends_on if dep != edit.id],
                    }
                )
                for claim in claims
            ]
            coverage = {path: _without(cover, edit.id) for path, cover in coverage.items()}
            held = [
                item.model_copy(
                    update={
                        "affected_claim_ids": [
                            cid for cid in item.affected_claim_ids if cid != edit.id
                        ]
                    }
                )
                for item in held
            ]
            merges = _redirect(merges, edit.id, list(edit.merged_into))
        elif isinstance(edit, SetCoverage):
            if edit.path not in citable.known:
                raise ValueError(
                    f"coverage names {edit.path}, which is not in the pinned inventory"
                )
            unknown = [cid for cid in edit.claim_ids if cid not in {claim.id for claim in claims}]
            if unknown:
                raise ValueError(
                    f"coverage of {edit.path} names claims that do not exist: {', '.join(unknown)}"
                )
            in_scope = edit.path in citable.in_scope
            if in_scope and edit.status is CoverageStatus.OUT_OF_SCOPE:
                raise ValueError(f"{edit.path} is in scope, so its coverage cannot be out of scope")
            if not in_scope and edit.status is not CoverageStatus.OUT_OF_SCOPE:
                raise ValueError(
                    f"{edit.path} is out of scope, so its coverage must be out of scope"
                )
            coverage[edit.path] = Coverage(status=edit.status, claim_ids=edit.claim_ids)
        else:  # ResolveHeld
            if not 0 <= edit.index < len(held):
                raise ValueError(f"no held intent item at index {edit.index}")
            if held[edit.index].resolution is not None:
                raise ValueError(f"held intent item {edit.index} is already resolved")
            if not edit.resolution.strip():
                raise ValueError("a held intent item needs a resolution")
            held[edit.index] = held[edit.index].model_copy(update={"resolution": edit.resolution})
    ids = {claim.id for claim in claims}
    problems = claim_problems(claims, citable)
    for prior, into in merges.items():
        if not set(into) <= ids:
            problems.append(f"the merge of {prior} names claims that do not exist")
    if problems:
        raise ValueError("; ".join(problems))
    return Content(claims=claims, coverage=coverage, held=held, merges=merges)


def _without(cover: Coverage, claim_id: str) -> Coverage:
    if claim_id not in cover.claim_ids:
        return cover
    remaining = [cid for cid in cover.claim_ids if cid != claim_id]
    if cover.status is CoverageStatus.MAPPED and not remaining:
        return Coverage(status=CoverageStatus.UNRESOLVED)
    return cover.model_copy(update={"claim_ids": remaining})
