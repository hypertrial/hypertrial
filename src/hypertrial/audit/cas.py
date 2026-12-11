"""The CAS as data: a version's claims, coverage, held intent items and merges, the camelCase wire forms the agents and the
bridge use, and the structured edits a person makes to a version.

A version is stored as its Claim records and one CasVersion record. Content is what the loop and the edits change; the
version number and the qualification belong to the record.
"""

from collections.abc import Callable
from dataclasses import dataclass
from typing import Annotated, Any, Literal, Protocol

from pydantic import BaseModel, ConfigDict, Field, TypeAdapter
from pydantic.alias_generators import to_camel

from .records import (
    CasVersion,
    Claim,
    ClaimKind,
    Coverage,
    CoverageStatus,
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


class ClaimIn(Wire):
    id: str
    parent: str | None = None
    text: str
    kind: ClaimKind
    sources: list[SourceIn] = []
    acceptance: list[str] = []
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
            {"path": source.path, "lines": list(source.lines) if source.lines else None}
            for source in claim.sources
        ],
        "acceptance": claim.acceptance,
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


def apply_edits(content: Content, edits: list[Edit], inventory_paths: set[str]) -> Content:
    """The content after a person's edits, in order. Raises ValueError for an edit the version cannot take.

    A removed claim is taken out of coverage, held items and the claims that name it; the merge map records it when the
    edit names the claims that absorb it. The stored version then checks every remaining reference.
    """
    claims = list(content.claims)
    coverage = dict(content.coverage)
    held = list(content.held)
    merges = {prior: list(targets) for prior, targets in content.merges.items()}
    for edit in edits:
        if isinstance(edit, AddClaim):
            if any(claim.id == edit.claim.id for claim in claims):
                raise ValueError(f"claim {edit.claim.id} already exists")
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
            if edit.merged_into:
                merges[edit.id] = list(edit.merged_into)
        elif isinstance(edit, SetCoverage):
            if edit.path not in inventory_paths:
                raise ValueError(
                    f"coverage names {edit.path}, which is not in the pinned inventory"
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
    return Content(claims=claims, coverage=coverage, held=held, merges=merges)


def _without(cover: Coverage, claim_id: str) -> Coverage:
    if claim_id not in cover.claim_ids:
        return cover
    remaining = [cid for cid in cover.claim_ids if cid != claim_id]
    if cover.status is CoverageStatus.MAPPED and not remaining:
        return Coverage(status=CoverageStatus.UNRESOLVED)
    return cover.model_copy(update={"claim_ids": remaining})
