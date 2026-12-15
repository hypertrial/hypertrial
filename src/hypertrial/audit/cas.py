"""The CAS as data: a version's claims, assumptions, coverage, held intent items and merges, the camelCase wire forms the
agents and the bridge use, and the structured edits a person makes to a version.

A version is stored as its Claim and Assumption records and one CasVersion record. Content is what the loop and the edits
change; the version number and the qualification belong to the record. Content holds records, so every digest is the
record's own. The wire and the edits name assumptions by ID: `rows` turns content into ID rows, and `bind` turns ID rows
back into records, setting each assumption's version and digest.
"""

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import PurePosixPath
from typing import Annotated, Any, Literal, Protocol

from pydantic import BaseModel, ConfigDict, Field, TypeAdapter, ValidationError
from pydantic.alias_generators import to_camel

from ..canonical import digest, json_bytes
from .records import (
    Assumption,
    Basis,
    CasVersion,
    Claim,
    ClaimKind,
    Coverage,
    CoverageStatus,
    ExampleKind,
    HeldIntent,
    Objection,
    Qualification,
    Record,
    Source,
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
    assumptions: list[str] = []  # assumption IDs


class AssumptionIn(Wire):
    id: str
    text: str
    justification: str
    scope: str
    invalidated_when: str
    depends_on: list[str] = []  # assumption IDs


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


class SetAssumption(Wire):
    op: Literal["set_assumption"]
    assumption: AssumptionIn  # added, or replaces the assumption with its ID


class RemoveAssumption(Wire):
    op: Literal["remove_assumption"]
    id: str


Edit = Annotated[
    AddClaim
    | UpdateClaim
    | RemoveClaim
    | SetCoverage
    | ResolveHeld
    | SetAssumption
    | RemoveAssumption,
    Field(discriminator="op"),
]
EDITS: TypeAdapter[list[Edit]] = TypeAdapter(list[Edit])
# A refinement's edits: every kind but ResolveHeld. A held item is resolved only by a person or by the intent judgment.
RefineEdit = Annotated[
    AddClaim | UpdateClaim | RemoveClaim | SetCoverage | SetAssumption | RemoveAssumption,
    Field(discriminator="op"),
]
REFINE_EDITS: TypeAdapter[list[RefineEdit]] = TypeAdapter(list[RefineEdit])


@dataclass
class Content:
    claims: list[Claim]
    coverage: dict[str, Coverage]
    held: list[HeldIntent]
    merges: dict[str, list[str]]
    assumptions: list[Assumption] = field(default_factory=list)  # in dependency order
    disputes: dict[str, int] = field(
        default_factory=dict
    )  # refinements each ID was sent back for, by a confirmed objection or a supported hit
    objections: list[Objection] = field(
        default_factory=list
    )  # the judge's earlier confirmed objections
    judged: str | None = None  # the digest of the CasVersion the judge last read
    challenged: list[str] = field(
        default_factory=list
    )  # the digest of every claim a challenge has read


def digest_of(record: Record) -> str:
    """The digest the store gives a record: the digest of its canonical bytes."""
    return digest(json_bytes(record.model_dump(mode="json")))


def ids_of(assumptions: list[Assumption]) -> dict[str, str]:
    """Each assumption's digest mapped to its ID, for the wire and the rows."""
    return {digest_of(assumption): assumption.id for assumption in assumptions}


def load(store: Reader, version: CasVersion) -> Content:
    return Content(
        claims=[store.get(digest_, Claim) for digest_ in version.claims],
        coverage=dict(version.coverage),
        held=list(version.held),
        merges={prior: list(targets) for prior, targets in version.merges.items()},
        assumptions=[store.get(digest_, Assumption) for digest_ in version.assumptions],
        disputes=dict(version.disputes),
        objections=list(version.objections),
        judged=version.judged,
        challenged=list(version.challenged),
    )


def save(
    put: Callable[[Record], str],
    content: Content,
    *,
    version: int,
    qualification: Qualification,
    repairs: int | None = None,
) -> str:
    """Store the assumptions in dependency order, the claims that cite them, then the version that names both. Return the
    version's digest."""
    assumptions = [put(assumption) for assumption in content.assumptions]
    digests = [put(claim) for claim in content.claims]
    return put(
        CasVersion(
            version=version,
            claims=digests,
            assumptions=assumptions,
            coverage=content.coverage,
            held=content.held,
            merges=content.merges,
            disputes=content.disputes,
            objections=content.objections,
            judged=content.judged,
            challenged=content.challenged,
            qualification=qualification,
            repairs=repairs,
            depends=[*digests, *assumptions],
        )
    )


def rows(content: Content) -> tuple[list[ClaimIn], list[AssumptionIn]]:
    """The content as ID rows, which edits change and `bind` turns back into records."""
    ids = ids_of(content.assumptions)
    claims = [
        ClaimIn.model_validate(
            {
                **claim.model_dump(exclude={"assumptions", "depends"}),
                "assumptions": [ids[digest_] for digest_ in claim.assumptions],
            }
        )
        for claim in content.claims
    ]
    assumptions = [
        AssumptionIn(
            id=assumption.id,
            text=assumption.text,
            justification=assumption.justification,
            scope=assumption.scope,
            invalidated_when=assumption.invalidated_when,
            depends_on=[ids[digest_] for digest_ in assumption.depends],
        )
        for assumption in content.assumptions
    ]
    return claims, assumptions


def claim_wire(claim: Claim, ids: Mapping[str, str]) -> dict[str, Any]:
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
        "assumptions": [ids[digest_] for digest_ in claim.assumptions],
    }


def assumption_wire(assumption: Assumption, ids: Mapping[str, str]) -> dict[str, Any]:
    return {
        "id": assumption.id,
        "version": assumption.version,
        "text": assumption.text,
        "justification": assumption.justification,
        "scope": assumption.scope,
        "invalidatedWhen": assumption.invalidated_when,
        "dependsOn": [ids[digest_] for digest_ in assumption.depends],
    }


def claims_wire(content: Content) -> list[dict[str, Any]]:
    ids = ids_of(content.assumptions)
    return [claim_wire(claim, ids) for claim in content.claims]


def assumptions_wire(content: Content) -> list[dict[str, Any]]:
    ids = ids_of(content.assumptions)
    return [assumption_wire(assumption, ids) for assumption in content.assumptions]


def coverage_wire(coverage: Coverage) -> dict[str, Any]:
    return {"status": coverage.status, "claimIds": coverage.claim_ids}


def held_wire(item: HeldIntent, index: int) -> dict[str, Any]:
    return {
        "index": index,  # the item's stored position, which a resolve_held edit names
        "kind": item.kind,
        "question": item.question,
        "consequence": item.consequence,
        "material": item.material,
        "example": item.example,
        "affectedClaimIds": item.affected_claim_ids,
        "resolution": item.resolution,
        # Only a supported item's assumptions are in force; a held item has none yet.
        "assumptions": item.assumptions if item.resolution is not None else [],
        "sources": [
            {"path": source.path, "lines": list(source.lines) if source.lines else None}
            for source in item.sources
        ],
    }


def reached(claims: list[Claim], claim_ids: list[str]) -> set[str]:
    """The claims named, and every claim that depends on one of them through depends_on or parent, transitively."""
    found = set(claim_ids)
    grew = True
    while grew:
        linked = {claim.id for claim in claims if {claim.parent, *claim.depends_on} & found}
        grew = not linked <= found
        found |= linked
    return found


def ranked_held(content: Content) -> list[tuple[int, HeldIntent]]:
    """The held items in the order a person reads them, each with its stored index: unresolved before resolved, material
    before not, then the most claims touched (counting the claims that depend on them), then stored order."""
    order = sorted(
        range(len(content.held)),
        key=lambda index: (
            content.held[index].resolution is not None,
            not content.held[index].material,
            -len(reached(content.claims, content.held[index].affected_claim_ids)),
            index,
        ),
    )
    return [(index, content.held[index]) for index in order]


def view(store: Store, digest_: str) -> dict[str, Any]:
    """A stored CAS version for the wire, with its claims and assumptions inlined and its approval and staleness."""
    version = store.get(digest_, CasVersion)
    content = load(store, version)
    return {
        "digest": digest_,
        "version": version.version,
        "approved": digest_ == store.head().approved_cas,
        "stale": digest_ in store.stale(),
        "qualification": {
            "status": version.qualification.status,
            "notes": version.qualification.notes,
        },
        "claims": claims_wire(content),
        "assumptions": assumptions_wire(content),
        "coverage": {path: coverage_wire(cover) for path, cover in content.coverage.items()},
        "held": [held_wire(item, index) for index, item in ranked_held(content)],
        "merges": content.merges,
    }


def _index(claims: list[ClaimIn], claim_id: str) -> int:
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


def bind(
    claims: list[ClaimIn],
    assumptions: list[AssumptionIn],
    prior: list[Assumption],
    citable: Citable,
) -> tuple[list[Claim], list[Assumption], list[str]]:
    """The records a version's ID rows stand for, with the problems that refuse them.

    Assumptions are ordered so each follows the ones it depends on, and take their digests from their content and those
    digests. An assumption keeps its version from `prior` while its content is unchanged, goes up by one when it changed,
    and starts at 1 when its ID is new. A claim takes the digests of the assumptions it cites. A row that breaks a
    record rule is dropped with a note, so the rest can still be checked.
    """
    problems: list[str] = []
    rows_by_id: dict[str, AssumptionIn] = {}
    for row in assumptions:
        if row.id in rows_by_id:
            problems.append(f"assumption {row.id} is listed twice; the second listing was dropped")
        else:
            rows_by_id[row.id] = row
    for row in rows_by_id.values():
        if row.id in row.depends_on:
            problems.append(f"assumption {row.id} depends on itself")
        for dep in row.depends_on:
            if dep != row.id and dep not in rows_by_id:
                problems.append(
                    f"assumption {row.id} depends on {dep}, which is not an assumption of this version"
                )
    # Only an assumption whose dependencies all exist can be ordered; the rest are a cycle or refused above.
    sound = [
        row
        for row in rows_by_id.values()
        if row.id not in row.depends_on and all(dep in rows_by_id for dep in row.depends_on)
    ]
    order: list[AssumptionIn] = []
    placed: set[str] = set()
    while True:
        ready = [
            row
            for row in sound
            if row.id not in placed and all(dep in placed for dep in row.depends_on)
        ]
        if not ready:
            break
        order.extend(ready)
        placed.update(row.id for row in ready)
    stuck = [row.id for row in sound if row.id not in placed]
    if stuck:
        problems.append(f"assumptions {', '.join(stuck)} depend on each other in a cycle")

    previous = {assumption.id: assumption for assumption in prior}
    previous_ids = ids_of(prior)
    digests: dict[str, str] = {}
    records: list[Assumption] = []
    for row in order:
        if any(dep not in digests for dep in row.depends_on):
            problems.append(f"assumption {row.id} depends on an assumption that was dropped")
            continue
        old = previous.get(row.id)
        content = (
            row.text,
            row.justification,
            row.scope,
            row.invalidated_when,
            list(row.depends_on),
        )
        if old is None:
            version = 1
        elif content == (
            old.text,
            old.justification,
            old.scope,
            old.invalidated_when,
            [previous_ids[digest_] for digest_ in old.depends],
        ):
            version = old.version
        else:
            version = old.version + 1
        try:
            record = Assumption(
                id=row.id,
                version=version,
                text=row.text,
                justification=row.justification,
                scope=row.scope,
                invalidated_when=row.invalidated_when,
                depends=[digests[dep] for dep in row.depends_on],
            )
        except ValidationError as exc:
            problems.append(f"assumption {row.id} was dropped: {reason(exc)}")
            continue
        digests[row.id] = digest_of(record)
        records.append(record)

    built: list[Claim] = []
    seen: set[str] = set()
    for row in claims:
        if row.id in seen:
            problems.append(f"claim {row.id} is listed twice; the second listing was dropped")
            continue
        seen.add(row.id)
        missing = [aid for aid in row.assumptions if aid not in digests]
        if missing:
            problems.append(
                f"claim {row.id} cites {', '.join(missing)}, which is not an assumption of this version"
            )
            continue
        try:
            built.append(
                Claim.model_validate(
                    {
                        **row.model_dump(exclude={"assumptions"}),
                        "assumptions": [digests[aid] for aid in row.assumptions],
                        "depends": [digests[aid] for aid in row.assumptions],
                    }
                )
            )
        except ValidationError as exc:
            problems.append(f"claim {row.id} was dropped: {reason(exc)}")

    # An assumption is used when a claim cites it, or a used assumption depends on it. Dependents come after their
    # dependencies in `records`, so walking it backwards reaches every dependent before the assumption it rests on.
    used = {digest_ for claim in built for digest_ in claim.assumptions}
    for record in reversed(records):
        if digest_of(record) in used:
            used.update(record.depends)
    for record in records:
        if digest_of(record) not in used:
            problems.append(f"assumption {record.id} is not used by any claim")

    problems += claim_problems(built, citable)
    return built, records, problems


# Lock files pin dependencies, not behaviour: the material leaves them out, so a claim cites only their specific lines.
LOCK_FILES = frozenset(
    {
        "uv.lock",
        "poetry.lock",
        "Pipfile.lock",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "Cargo.lock",
        "Gemfile.lock",
        "go.sum",
        "composer.lock",
    }
)


def is_lock(path: str) -> bool:
    """Whether a path is a lock file: its basename is exactly one of LOCK_FILES, in any directory."""
    return PurePosixPath(path).name in LOCK_FILES


def source_problem(source: Source, citable: Citable) -> str | None:
    """Why a source cannot be cited, as the rest of its sentence, or None when it can: its path is pinned and in scope, it
    is readable text, and its lines exist. A lock file is cited by a line range short of the whole file."""
    if source.path not in citable.known:
        return f"cites {source.path}, which is not in the pinned inventory"
    if source.path not in citable.in_scope:
        return f"cites {source.path}, which is out of scope"
    if is_lock(source.path) and not source.lines:
        return f"cites {source.path}, a lock file, without lines: cite the lines the claim rests on"
    try:
        count = citable.lines(source.path)
    except ValueError:
        return f"cites {source.path}, which is not readable text"
    if source.lines and source.lines[1] > count:
        return f"cites lines {source.lines[0]}-{source.lines[1]} of {source.path}, which has {count} lines"
    if is_lock(source.path) and source.lines == (1, count):
        return f"cites all of {source.path}, a lock file: cite only the lines the claim rests on"
    return None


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
            problem = source_problem(source, citable)
            if problem:
                problems.append(f"claim {claim.id} {problem}")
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


def apply_edits(
    content: Content, edits: Sequence[Edit], citable: Citable, *, drop_unused: bool = False
) -> Content:
    """The content after the edits, in order. Raises ValueError with a plain reason for an edit the version cannot take;
    the result is bound and checked as a whole, so an invalid version is never returned. An assumption left unused is
    refused, or with `drop_unused` dropped.

    A removed claim is taken out of coverage, held items and the claims that name it; the merge map re-points the merges
    that named it to the claims that absorb it, or drops them. An assumption cited by a claim, or depended on by another
    assumption, cannot be removed.
    """
    claims, assumptions = rows(content)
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
            claims.append(edit.claim)
        elif isinstance(edit, UpdateClaim):
            claims[_index(claims, edit.claim.id)] = edit.claim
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
            kept = {path: _without(path, cover, edit.id) for path, cover in coverage.items()}
            coverage = {path: cover for path, cover in kept.items() if cover is not None}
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
            if in_scope and is_lock(edit.path) and edit.status is not CoverageStatus.MAPPED:
                # An unmapped lock file has no entry: it is neither covered nor a gap, as the checks define it.
                raise ValueError(
                    f"{edit.path} is a lock file: it is mapped by a claim or has no coverage entry"
                )
            if not in_scope and edit.status is not CoverageStatus.OUT_OF_SCOPE:
                raise ValueError(
                    f"{edit.path} is out of scope, so its coverage must be out of scope"
                )
            coverage[edit.path] = Coverage(status=edit.status, claim_ids=edit.claim_ids)
        elif isinstance(edit, ResolveHeld):
            if not 0 <= edit.index < len(held):
                raise ValueError(f"no held intent item at index {edit.index}")
            if held[edit.index].resolution is not None:
                raise ValueError(f"held intent item {edit.index} is already resolved")
            if not edit.resolution.strip():
                raise ValueError("a held intent item needs a resolution")
            held[edit.index] = held[edit.index].model_copy(update={"resolution": edit.resolution})
        elif isinstance(edit, SetAssumption):
            replaced = [i for i, row in enumerate(assumptions) if row.id == edit.assumption.id]
            if replaced:
                assumptions[replaced[0]] = edit.assumption
            else:
                assumptions.append(edit.assumption)
        else:  # RemoveAssumption
            if not any(row.id == edit.id for row in assumptions):
                raise ValueError(f"no assumption {edit.id} in this CAS version")
            citing = [claim.id for claim in claims if edit.id in claim.assumptions]
            if citing:
                raise ValueError(
                    f"assumption {edit.id} is cited by claim {', '.join(citing)}, so it cannot be removed"
                )
            depending = [row.id for row in assumptions if edit.id in row.depends_on]
            if depending:
                raise ValueError(
                    f"assumption {edit.id} is depended on by {', '.join(depending)}, so it cannot be removed"
                )
            assumptions = [row for row in assumptions if row.id != edit.id]
    if drop_unused:
        rests_on = {row.id: row.depends_on for row in assumptions}
        used: set[str] = set()
        reach = [aid for claim in claims for aid in claim.assumptions]
        while reach:
            aid = reach.pop()
            if aid not in used:
                used.add(aid)
                reach += rests_on.get(aid, [])
        assumptions = [row for row in assumptions if row.id in used]
    ids = {claim.id for claim in claims}
    bound_claims, bound_assumptions, problems = bind(
        claims, assumptions, content.assumptions, citable
    )
    for prior, into in merges.items():
        if not set(into) <= ids:
            problems.append(f"the merge of {prior} names claims that do not exist")
    if problems:
        raise ValueError("; ".join(problems))
    return Content(
        claims=bound_claims,
        coverage=coverage,
        held=held,
        merges=merges,
        assumptions=bound_assumptions,
        disputes=content.disputes,
        objections=content.objections,
        judged=content.judged,
        challenged=content.challenged,
    )


def _without(path: str, cover: Coverage, claim_id: str) -> Coverage | None:
    """The coverage of a path after a claim is removed. A lock file no claim maps has no entry, so it is not a gap."""
    if claim_id not in cover.claim_ids:
        return cover
    remaining = [cid for cid in cover.claim_ids if cid != claim_id]
    if cover.status is CoverageStatus.MAPPED and not remaining:
        return None if is_lock(path) else Coverage(status=CoverageStatus.UNRESOLVED)
    return cover.model_copy(update={"claim_ids": remaining})
