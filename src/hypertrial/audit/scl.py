"""The Specification Convergence Loop: drafts and refines the CAS, qualifies it, and derives the FAS from the approved CAS.

draft_cas and derive_fas each run one round per call, and the engine loops them. A round makes its agent calls through
ctx.ask, stores through ctx.put and counts one SCL round. A round that leaves its artifact unqualified keeps the notes on
the artifact's qualification, so the next round refines from them and no state lives outside the records and the head.
Each round's checks are made by the engine and never by an agent; a failed check becomes a note for the next refinement.
"""

from dataclasses import dataclass, field, replace
from typing import Any, Literal

from pydantic import Field, ValidationError

from .. import identity
from ..canonical import decode_json
from .agents import OUTSIDE_PREMISE, Source
from .cas import (
    BEHAVIOURAL,
    REFINE_EDITS,
    AddClaim,
    AssumptionIn,
    Citable,
    ClaimIn,
    Content,
    CoverageIn,
    MergeIn,
    UpdateClaim,
    Wire,
    apply_edits,
    assumption_wire,
    assumptions_wire,
    bind,
    claim_problems,
    claim_wire,
    claims_wire,
    coverage_wire,
    digest_of,
    ids_of,
    is_lock,
    line_count,
    load,
    reason,
    rows,
    save,
    source_problem,
)
from .engine import Context, Hold
from .engine import in_scope as items_in_scope
from .ledger import Ledger, ref_of
from .records import (
    ID,
    Basis,
    CasVersion,
    Claim,
    ClaimKind,
    Coverage,
    CoverageStatus,
    Evidence,
    FasVersion,
    Gap,
    GapLabel,
    Handoff,
    HeldIntent,
    HeldKind,
    HoldAction,
    Inventory,
    InventoryItem,
    InventoryKind,
    Objection,
    Obligation,
    Qualification,
    QualStatus,
    Ref,
    SidedSource,
    ToolIdentity,
)
from .records import AuditStatus as Status

MATERIAL_LIMIT = 400_000  # bytes of in-scope text one round reads
# New intent questions one round infers. The rest are not inferred now, so a round's cost is bounded.
MAX_NEW_QUESTIONS = 2
# Refinements confirmed objections and supported hits may send a claim or assumption back for; what comes after is held.
MAX_REFINEMENTS = 2
# Refusals by the engine's own checks that one round repairs by refining again before it ends.
MAX_REPAIRS = 1
FAS_FALLBACK = "Refine the FAS: the Discriminator found it unqualified."


def _object(properties: dict[str, Any]) -> dict[str, Any]:
    return {
        "type": "object",
        "properties": properties,
        "required": list(properties),
        "additionalProperties": False,
    }


def _array(items: dict[str, Any]) -> dict[str, Any]:
    return {"type": "array", "items": items}


def _choice(*values: str) -> dict[str, Any]:
    return {"type": "string", "enum": list(values)}


STRING = {"type": "string"}
STRINGS = _array(STRING)
LINES = {
    "type": ["array", "null"],
    "items": {"type": "integer"},
    "description": "[first, last], 1-based and inclusive; null cites the whole file",
}
CITATION = _object({"path": STRING, "lines": LINES})
SIDED_CITATION = _object(
    {
        **CITATION["properties"],
        "side": {
            **_choice("a", "b"),
            "description": "a or b: the sources that say the same thing share a letter, and each side has at least one source",
        },
    }
)
SOURCE = _object(
    {
        "path": STRING,
        "lines": LINES,
        "basis": {
            **_choice("observation", "inference", "unknown"),
            "description": "observation: the source states or shows the behaviour; inference: the claim is concluded from "
            "it; unknown: you could not tell",
        },
    }
)
EXAMPLE = _object(
    {
        "kind": {
            **_choice("accepted", "forbidden", "boundary"),
            "description": "accepted: the claim requires the result; forbidden: the claim rules the result out; boundary: "
            "an edge case the claim settles",
        },
        "start": {**STRING, "description": "the explicit starting condition"},
        "action": STRING,
        "result": {**STRING, "description": "the explicit result of the action"},
    }
)
ASSUMPTION = _object(
    {
        "id": STRING,
        "text": {**STRING, "description": "the premise, stated once"},
        "justification": {
            **STRING,
            "description": "why the premise is reasonable, given the sources",
        },
        "scope": {**STRING, "description": "where the premise applies, in words"},
        "invalidatedWhen": {**STRING, "description": "what would make the premise false, in words"},
        "dependsOn": {**STRINGS, "description": "the IDs of the assumptions this one rests on"},
    }
)
CLAIM = _object(
    {
        "id": STRING,
        "parent": {"type": ["string", "null"]},
        "text": STRING,
        "kind": _choice("observation", "inference", "unknown"),
        "sources": _array(SOURCE),
        "examples": _array(EXAMPLE),
        "dependsOn": STRINGS,
        "assumptions": {
            **STRINGS,
            "description": "the IDs of the assumptions this claim rests on, from the assumptions list",
        },
    }
)
COVERAGE = _object(
    {
        "path": STRING,
        "claimIds": {
            **STRINGS,
            "description": "the claims that map this item; none leaves it unresolved",
        },
    }
)
MERGES = _array(
    _object(
        {
            "prior": {
                **STRING,
                "description": "a claim ID of the previous version that was merged away",
            },
            "into": {**STRINGS, "description": "the claim IDs that absorb it"},
        }
    )
)
DRAFT_SCHEMA = _object(
    {
        "claims": _array(CLAIM),
        "assumptions": _array(ASSUMPTION),
        "coverage": _array(COVERAGE),
        "merges": MERGES,
    }
)
# A refinement answers with edits to the stored version, each written as JSON text in apply_edits' vocabulary, as chat edits are.
REFINE_SCHEMA = _object(
    {
        "edits": {
            **_array(STRING),
            "description": "each edit, as JSON text: one object of the editVocabulary schema, applied in order",
        }
    }
)
UNCLEAR_SCHEMA = _object(
    {
        "question": STRING,
        "claimIds": {**STRINGS, "description": "the claims the question affects"},
        "consequence": {
            **STRING,
            "description": "what would change in the audit depending on the answer",
        },
        "material": {
            "type": "boolean",
            "description": "true when the answer changes what behaviour the audit accepts or forbids",
        },
        "example": {
            "type": ["string", "null"],
            "description": "a concrete case the question turns on, or null",
        },
    }
)
DISAGREEMENT_SCHEMA = _object(
    {
        "statement": {**STRING, "description": "the contradiction, in one sentence"},
        "sources": {
            **_array(SIDED_CITATION),
            "description": "at least two places, each stating one side of the contradiction",
        },
        "claimIds": {**STRINGS, "description": "the claims the contradiction affects"},
        "consequence": {
            **STRING,
            "description": "what would change in the audit depending on which side holds",
        },
    }
)
BLOCKING_DEFECT = _object(
    {
        "ids": {
            **STRINGS,
            "description": "the IDs the defect concerns: claim or assumption IDs in a CAS review, obligation IDs in a FAS review",
        },
        "defect": {**STRING, "description": "the defect and its fix, in one sentence"},
        "confirmed": {
            "type": "boolean",
            "description": "true only when, having checked the entry again, you still find a defect that needs a fix; "
            "false when you no longer stand behind it or it needs no change",
        },
    }
)
QUALIFY_SCHEMA = _object(
    {
        "verdict": _choice("qualified", "refine"),
        "notes": STRING,
        "blockingDefects": {
            **_array(BLOCKING_DEFECT),
            "description": "each objection, confirmed or not; empty when there is none",
        },
        "unclearIntent": {
            **_array(UNCLEAR_SCHEMA),
            "description": "intent questions the claims leave open",
        },
        "disagreements": {
            **_array(DISAGREEMENT_SCHEMA),
            "description": "documentation, tests, code or earlier decisions that contradict each other",
        },
    }
)
HIT_SCHEMA = _object(
    {
        "claimId": STRING,
        "kind": {
            **_choice("weakness", "overconstraint"),
            "description": "weakness: an outcome the claim should forbid but allows; overconstraint: a valid alternative the claim excludes",
        },
        "outcome": {
            **STRING,
            "description": "the outcome as an explicit starting condition, action and result",
        },
        "question": STRING,
        "consequence": {
            **STRING,
            "description": "what would change in the audit depending on the answer",
        },
    }
)
CHALLENGE_SCHEMA = _object(
    {"hits": {**_array(HIT_SCHEMA), "description": "empty when no claim fails"}}
)
INFER_SCHEMA = _object({"intent": STRING, "assumptions": STRINGS, "evidence": STRINGS})
JUDGE_SCHEMA = _object({"verdict": _choice("supported", "insufficient"), "notes": STRING})
OBLIGATION = _object(
    {
        "id": STRING,
        "statement": STRING,
        "claimIds": STRINGS,
        "assumptions": STRINGS,
        "evidence": {
            **_choice("behavioral", "proof"),
            "description": "behavioral: observed by running; proof: established by a checked argument",
        },
        "cornerstone": {
            "type": "boolean",
            "description": "true for a reusable invariant or a claim other conclusions depend on",
        },
    }
)
FAS_SCHEMA = _object(
    {
        "obligations": _array(OBLIGATION),
        "unattached": {
            **_array(_object({"claimId": STRING, "reason": STRING})),
            "description": "claims no obligation covers, each with the reason",
        },
        "merges": MERGES,
    }
)
FAS_QUALIFY_SCHEMA = _object(
    {
        "verdict": _choice("qualified", "refine", "cas_deficiency"),
        "notes": STRING,
        "blockingDefects": {
            **_array(BLOCKING_DEFECT),
            "description": "each objection, confirmed or not; empty when there is none",
        },
        "deficiencies": {
            **_array(_object({"claimIds": STRINGS, "reason": STRING})),
            "description": "for cas_deficiency: the approved claim IDs concerned, each with the reason",
        },
    }
)
AMEND_SCHEMA = _object(
    {"claims": _array(CLAIM), "assumptions": _array(ASSUMPTION), "justification": STRING}
)
AMEND_JUDGE_SCHEMA = _object({"verdict": _choice("ready", "unqualified"), "notes": STRING})


class DraftOut(Wire):
    claims: list[ClaimIn]
    assumptions: list[AssumptionIn] = []
    coverage: list[CoverageIn] = []
    merges: list[MergeIn] = []


class RefineOut(Wire):
    # Each edit is decoded and applied by _edited; a malformed one is a failed refinement, not a hold.
    edits: list[str] = []


class Unclear(Wire):
    question: str
    claim_ids: list[str] = []
    consequence: str = Field(min_length=1)
    material: bool
    example: str | None = None


class Citation(Wire):
    path: str
    lines: list[int] | None = None


class SidedCitation(Citation):
    # Required in the schema; a missing side is accepted and held, and never marks a bug.
    side: Literal["a", "b"] | None = None


class Disagreement(Wire):
    statement: str
    sources: list[SidedCitation] = []
    claim_ids: list[str] = []
    consequence: str = Field(min_length=1)


class BlockingDefect(Wire):
    ids: list[str]
    defect: str
    confirmed: bool


class QualifyOut(Wire):
    verdict: Literal["qualified", "refine"]
    notes: str = ""
    blocking_defects: list[BlockingDefect]
    unclear_intent: list[Unclear] = []
    disagreements: list[Disagreement] = []


class Hit(Wire):
    claim_id: str
    kind: Literal["weakness", "overconstraint"]
    outcome: str = Field(min_length=1)
    question: str
    consequence: str = Field(min_length=1)


class ChallengeOut(Wire):
    hits: list[Hit] = []


class InferOut(Wire):
    intent: str
    assumptions: list[str] = []
    evidence: list[str] = []


class JudgeOut(Wire):
    verdict: Literal["supported", "insufficient"]
    notes: str = ""


class ObligationOut(Wire):
    id: str
    statement: str
    claim_ids: list[str] = []
    assumptions: list[str] = []
    evidence: Evidence
    cornerstone: bool


class UnattachedOut(Wire):
    claim_id: str
    reason: str


class FasOut(Wire):
    obligations: list[ObligationOut] = []
    unattached: list[UnattachedOut] = []
    merges: list[MergeIn] = []


class DeficiencyOut(Wire):
    claim_ids: list[str] = []
    reason: str


class FasQualifyOut(Wire):
    verdict: Literal["qualified", "refine", "cas_deficiency"]
    notes: str = ""
    blocking_defects: list[BlockingDefect] = []
    deficiencies: list[DeficiencyOut] = []


class AmendOut(Wire):
    claims: list[ClaimIn] = []
    assumptions: list[AssumptionIn] = []
    justification: str


class AmendJudgeOut(Wire):
    verdict: Literal["ready", "unqualified"]
    notes: str = ""


@dataclass
class _Pinned:
    """The pinned inventory, its digest, its in-scope items, and the text of each path read so far."""

    ctx: Context
    digest: str
    inventory: Inventory
    in_scope: list[InventoryItem]
    texts: dict[str, str] = field(default_factory=dict)

    def text(self, path: str) -> str:
        """The file's text at the pinned revision. Raises ValueError for a path the inventory does not pin."""
        if path not in self.texts:
            self.texts[path] = self.ctx.source(path).text
        return self.texts[path]

    def citable(self) -> Citable:
        """What a claim may cite at this revision: every pinned path, the in-scope ones, and their line counts."""
        return Citable(
            known=frozenset(item.path for item in self.inventory.items),
            in_scope=frozenset(item.path for item in self.in_scope),
            lines=lambda path: line_count(self.text(path)),
        )


def _pinned(ctx: Context) -> _Pinned:
    if ctx.meter.inventory is None:
        raise ValueError("the inventory is not pinned")
    inventory = ctx.get(ctx.meter.inventory, Inventory)
    return _Pinned(
        ctx, ctx.meter.inventory, inventory, items_in_scope(inventory, ctx.audit.scope.paths)
    )


def _material(pinned: _Pinned) -> list[Source] | Hold:
    """The text of every in-scope file that is UTF-8 text, except a lock file, so the Generator can cite or map each one. A
    file that is not text is read by no agent. Too much text holds the audit: the scope must narrow."""
    sources: list[Source] = []
    for item in pinned.in_scope:
        if is_lock(item.path):
            continue
        try:
            sources.append(pinned.ctx.source(item.path))
        except ValueError:
            continue
    total = sum(len(source.text.encode()) for source in sources)
    if total > MATERIAL_LIMIT:
        return Hold(
            f"The in-scope text is {total // 1000} KB, over the 400 KB one round reads: start a new audit "
            "with a narrower scope",
            HoldAction.NEW_AUDIT,
        )
    return sources


def _scope_items(pinned: _Pinned) -> list[dict[str, str]]:
    return [{"path": item.path, "kind": item.kind} for item in pinned.in_scope]


LEFT_OUT_NOTE = (
    "The contents of these in-scope lock files are left out of the material, so they need no claim. A claim may cite "
    "specific lines of one, and the calls after that draft are shown those lines. A claim that cites a whole lock file is "
    "refused. A pinned version a claim relies on that the shown text cannot establish is an outside premise. "
    + OUTSIDE_PREMISE
)
# The problem a claim that vanished without a merge entry is stored with, which the next refinement recognises.
LOST_MERGE = "is not in the new version and has no merge entry"


def _left_out(pinned: _Pinned) -> dict[str, dict[str, Any]]:
    """The in-scope lock files the material leaves out, so every call that reads the material says they exist and why
    their contents are missing. No key when there are none."""
    paths = [item.path for item in pinned.in_scope if is_lock(item.path)]
    return {"leftOut": {"paths": paths, "note": LEFT_OUT_NOTE}} if paths else {}


def _coverage(
    pinned: _Pinned, rows: list[CoverageIn], ids: set[str]
) -> tuple[dict[str, Coverage], list[str]]:
    """The full coverage map: engine-set out of scope, the generated mapping for in-scope items, unresolved otherwise."""
    problems: list[str] = []
    known = {item.path for item in pinned.inventory.items}
    in_scope_paths = {item.path for item in pinned.in_scope}
    listed: dict[str, list[str]] = {}
    for row in rows:
        if row.path in listed:
            problems.append(
                f"coverage for {row.path} is listed twice; the second listing was ignored"
            )
            continue
        if row.path not in known:
            problems.append(f"coverage names {row.path}, which is not in the pinned inventory")
            continue
        unknown = [cid for cid in row.claim_ids if cid not in ids]
        if unknown:
            problems.append(
                f"coverage for {row.path} names claims that do not exist: {', '.join(unknown)}"
            )
        listed[row.path] = row.claim_ids
    coverage: dict[str, Coverage] = {}
    for item in pinned.inventory.items:
        if item.path not in in_scope_paths:
            coverage[item.path] = Coverage(status=CoverageStatus.OUT_OF_SCOPE)
            continue
        lock = is_lock(item.path)
        if item.path not in listed and not lock:
            problems.append(f"coverage for {item.path} is missing; it is set unresolved")
        mapped = list(dict.fromkeys(cid for cid in listed.get(item.path, []) if cid in ids))
        if mapped:
            coverage[item.path] = Coverage(status=CoverageStatus.MAPPED, claim_ids=mapped)
        elif not lock:  # an unmapped lock file has no entry: it is neither covered nor a gap
            coverage[item.path] = Coverage(status=CoverageStatus.UNRESOLVED)
    return coverage, problems


def _merges(rows: list[MergeIn], ids: set[str]) -> tuple[dict[str, list[str]], list[str]]:
    problems: list[str] = []
    merges: dict[str, list[str]] = {}
    for row in rows:
        if not ID.fullmatch(row.prior):
            problems.append(f"a merge names an invalid claim ID: {row.prior}")
            continue
        into = list(dict.fromkeys(cid for cid in row.into if cid in ids))
        if len(into) != len(set(row.into)):
            problems.append(f"the merge of {row.prior} names claims that do not exist")
        if into:
            merges[row.prior] = into
    return merges, problems


def _carried_merges(
    ctx: Context, current: CasVersion, ids: set[str], given: dict[str, list[str]]
) -> tuple[dict[str, list[str]], list[str]]:
    """The previous version's merges this round neither restates nor undoes, and a note for each claim it dropped
    without a merge entry."""
    gone = {ctx.get(digest, Claim).id for digest in current.claims} - ids
    carried = {
        prior: [cid for cid in targets if cid in ids]
        for prior, targets in current.merges.items()
        if prior not in ids
    }
    carried = {prior: targets for prior, targets in carried.items() if targets}
    lost = [
        f"claim {cid} {LOST_MERGE}: merge it into the claims that absorb it, or restate it"
        for cid in sorted(gone - set(carried) - set(given))
    ]
    return carried, lost


def _repairs(current: CasVersion | FasVersion | None) -> int:
    """The repairs a round has used when it starts from this version. A round ends on a refusal only after its last repair,
    so a refused version with repairs left is the middle of a round that stopped, and what comes next is its next repair."""
    used = current.repairs if current is not None else None
    return used + 1 if used is not None and used < MAX_REPAIRS else 0


def _unqualifiable(content: Content) -> list[str]:
    """A CAS with no claim mapped to an in-scope item cannot qualify."""
    if any(cover.status is CoverageStatus.MAPPED for cover in content.coverage.values()):
        return []
    return ["the CAS maps no in-scope item to a claim, so it cannot qualify"]


def _dedupe[S: (Source, SidedSource)](sources: list[S]) -> list[S]:
    """Each distinct citation once: the same path and lines is the same text."""
    return list({(source.path, source.lines): source for source in sources}.values())


def _without_both_sides(sources: list[SidedSource]) -> list[SidedSource]:
    """The sources except every place cited on both sides: a place that states both sides states neither, in any order."""
    sides: dict[tuple[str, tuple[int, int] | None], set[str | None]] = {}
    for source in sources:
        sides.setdefault((source.path, source.lines), set()).add(source.side)
    both = {place for place, seen in sides.items() if {"a", "b"} <= seen}
    return [source for source in sources if (source.path, source.lines) not in both]


def _cas_artifact(content: Content, version: int) -> dict[str, Any]:
    return {
        "version": version,
        "claims": claims_wire(content),
        "assumptions": assumptions_wire(content),
        "coverage": {path: coverage_wire(cover) for path, cover in content.coverage.items()},
    }


def _prior_cas(ctx: Context) -> dict[str, Any] | None:
    """The approved CAS of the audit this one re-audits, as the first draft's seed, or None."""
    prior = ctx.prior_store()
    if prior is None:
        return None
    approved = prior.head().approved_cas
    if approved is None:
        return None
    version = prior.get(approved, CasVersion)
    return _cas_artifact(load(prior, version), version.version)


def _set_cas(
    ctx: Context,
    content: Content,
    *,
    version: int,
    qualification: Qualification,
    repairs: int | None = None,
) -> str:
    digest = save(ctx.put, content, version=version, qualification=qualification, repairs=repairs)
    ctx.set_cas(digest)
    return digest


def draft_cas(ctx: Context) -> Status | Hold:
    """One round of the CAS loop: draft or refine (or take a person's edit as it stands), check, qualify, and judge the
    unclear intents. Qualified and free of supported intents ends in awaiting approval; anything else is a refinement. A
    version the engine's checks refuse is refined again within the same round, up to MAX_REPAIRS times."""
    pinned = _pinned(ctx)
    head = ctx.head()
    current = ctx.get(head.cas, CasVersion) if head.cas is not None else None
    if current is not None and current.qualification.status is QualStatus.QUALIFIED:
        return Status.AWAITING_CAS_APPROVAL
    material = _material(pinned)
    if isinstance(material, Hold):
        return material
    last = ctx.use_round()
    repairs = _repairs(current)
    while True:
        if (
            current is not None
            and current.qualification.status is QualStatus.UNQUALIFIED
            and not current.qualification.notes
        ):
            # A person's edit or an amendment is qualified as it stands; the head is already that version.
            content = load(ctx, current)
            version = current.version
            problems = claim_problems(content.claims, pinned.citable())
        else:
            content, problems = _generate(ctx, pinned, material, current)
            version = 1 if current is None else current.version + 1
        problems += _unqualifiable(content)
        digest = _set_cas(
            ctx,
            content,
            version=version,
            qualification=Qualification(notes="\n".join(problems)),
            repairs=repairs if problems else None,
        )
        if not problems:
            break
        if repairs == MAX_REPAIRS:
            return Status.DRAFTING_CAS
        repairs += 1
        current = ctx.get(digest, CasVersion)

    sources = _with_cited(ctx, pinned, material, content.claims)
    artifact: dict[str, Any] = {
        **_cas_artifact(content, version),
        "openQuestions": [item.question for item in content.held],
        **_left_out(pinned),
    }
    if content.judged is not None:
        # The judge's memory: its own earlier objections, and the claims that differ from the CAS it last read.
        read = set(ctx.get(content.judged, CasVersion).claims)
        artifact["earlierObjections"] = [
            {"ids": row.ids, "defect": row.defect} for row in content.objections
        ]
        artifact["changedClaims"] = [
            claim.id for claim in content.claims if digest_of(claim) not in read
        ]
    qualified = ctx.ask(
        "discriminator",
        "cas.qualify",
        artifact=artifact,
        schema=QUALIFY_SCHEMA,
        sources=sources,
        parse=QualifyOut.model_validate,
    )
    claim_ids = {claim.id for claim in content.claims}
    known_ids = claim_ids | {assumption.id for assumption in content.assumptions}
    # The confirmed objections decide the verdict: a refine that confirms none qualifies, and a qualified that confirms one
    # refines. An objection is disputed, and held rather than refined, on the last round or once each ID it names has been
    # sent back MAX_REFINEMENTS times.
    objections = [
        (item, _keys(item, known_ids))
        for item in qualified.blocking_defects
        if item.confirmed and _names_defect(item)
    ]
    blocking, disputed, disputes = _split(objections, content.disputes, last)
    refines = bool(blocking)
    overruled: list[str] = []  # records a verdict the named defects overrule
    if qualified.verdict == "refine" and not refines and not objections:
        overruled.append("The Discriminator answered refine but named no blocking defect.")
    if qualified.verdict == "qualified" and refines:
        overruled.append("The Discriminator answered qualified but named a blocking defect.")
    if not refines and not content.claims:
        return Hold(
            "The specification has no claims, so it cannot be qualified",
            HoldAction.EDIT_SPECIFICATION,
        )
    unread = _unchallenged(content) if not refines else []
    hits = _challenge(ctx, pinned, content, unread, sources) if unread else []
    held = list(content.held)
    open_questions = {item.question for item in held}
    pending = [
        _Pending(
            kind=HeldKind(hit.kind),
            question=hit.question,
            consequence=hit.consequence,
            material=True,
            claim_ids=[hit.claim_id],
            example=hit.outcome,
            # A hit that names no claim of this draft is held as it stands: there is no claim to infer intent about. So is
            # one on a claim already sent back MAX_REFINEMENTS times, which is refined no further.
            judge=not last
            and hit.claim_id in claim_ids
            and disputes.get(hit.claim_id, 0) < MAX_REFINEMENTS,
        )
        for hit in hits
    ] + [
        _Pending(
            kind=HeldKind.QUESTION,
            question=item.question,
            consequence=item.consequence,
            material=item.material,
            claim_ids=item.claim_ids,
            example=(item.example or "").strip() or None,
            judge=not last,
        )
        for item in qualified.unclear_intent
    ]
    citable = pinned.citable()
    supported: list[str] = []
    hit_ids: set[str] = set()  # the claims a supported hit sends back
    dropped: list[str] = []
    asked = 0
    for item in pending:
        question = item.question.strip()
        affected = _affected(claim_ids, item.claim_ids)
        # A claim is challenged once, so a hit is a repeat only of a held hit of its kind on the same claim.
        repeated = question in open_questions and (
            item.kind is HeldKind.QUESTION
            or any(
                (row.kind, row.question, row.affected_claim_ids) == (item.kind, question, affected)
                for row in held
            )
        )
        if not question or repeated:
            continue
        open_questions.add(question)
        # Past the round's question cap, an item is held unjudged, as an insufficiently supported one is.
        if not item.judge or asked == MAX_NEW_QUESTIONS:
            held.append(
                HeldIntent(
                    kind=item.kind,
                    question=question,
                    consequence=item.consequence,
                    material=item.material,
                    example=item.example,
                    affected_claim_ids=affected,
                )
            )
            continue
        asked += 1
        ids = ids_of(content.assumptions)
        claims = [claim_wire(claim, ids) for claim in content.claims if claim.id in affected]
        inferred = ctx.ask(
            "generator",
            "intent.infer",
            artifact={"question": question, "claims": claims, **_left_out(pinned)},
            schema=INFER_SCHEMA,
            sources=sources,
            parse=InferOut.model_validate,
        )
        judged = ctx.ask(
            "discriminator",
            "intent.judge",
            artifact={
                "question": question,
                "intent": inferred.intent,
                "assumptions": inferred.assumptions,
                "claims": claims,
                **_left_out(pinned),
            },
            schema=JUDGE_SCHEMA,
            sources=sources,
            parse=JudgeOut.model_validate,
        )
        intent = inferred.intent.strip()
        premises = [text.strip() for text in inferred.assumptions if text.strip()]
        # A blank intent cannot be a resolution, so it is held unresolved whatever the verdict.
        resolved = judged.verdict == "supported" and bool(intent)
        if resolved:
            if item.kind is not HeldKind.QUESTION:
                hit_ids.update(affected)
            supported.append(
                f"Supported intent for {', '.join(affected) or 'the CAS'}: {question} "
                f"Intent: {intent}. Assumptions: {'; '.join(premises) or 'none'}."
            )
        held.append(
            HeldIntent(
                kind=item.kind,
                question=question,
                consequence=item.consequence,
                material=item.material,
                example=item.example,
                affected_claim_ids=affected,
                resolution=intent if resolved else None,
                assumptions=premises if resolved else [],
            )
        )
    for row in qualified.disagreements:
        statement = row.statement.strip()
        if not statement or statement in open_questions:
            continue
        open_questions.add(statement)
        cited = _dedupe(_without_both_sides(_citable_sources(row.sources, citable)))
        if len(cited) < 2:
            dropped.append(
                "A disagreement was dropped: fewer than two distinct sources can be cited. "
                f"{statement}"
            )
            continue
        held.append(
            HeldIntent(
                kind=HeldKind.DISAGREEMENT,
                question=statement,
                consequence=row.consequence,
                material=True,
                affected_claim_ids=_affected(claim_ids, row.claim_ids),
                sources=cited,
            )
        )
    for item, keys in disputed:
        line = _defect_line(item, known_ids)
        affected = _disputed_claims(content, keys)
        # One unresolved dispute item per set of affected claims: a further objection to them is one more line in it.
        index = next(
            (
                position
                for position, row in enumerate(held)
                if row.kind is HeldKind.DISPUTE
                and row.resolution is None
                and row.affected_claim_ids == affected
            ),
            None,
        )
        if index is None:
            held.append(
                HeldIntent(
                    kind=HeldKind.DISPUTE,
                    question=line,
                    consequence="If the objection is right, the claim is wrong, and what is derived "
                    "from it rests on an error.",
                    material=True,
                    affected_claim_ids=affected,
                )
            )
        elif line not in held[index].question.split("\n"):
            held[index] = held[index].model_copy(
                update={"question": f"{held[index].question}\n{line}"}
            )
    if qualified.verdict == "refine" and not refines and not supported and not objections:
        # Qualified on the named defects alone, so the judge's notes stay with the approver as a held item.
        held.append(
            HeldIntent(
                kind=HeldKind.QUESTION,
                question="The Discriminator answered refine but named no blocking defect: "
                + (qualified.notes.strip() or "no notes"),
                consequence="If one of these notes is a real blocking defect, the specification "
                "is not qualified and must be refined.",
                material=True,
            )
        )
    memory = list(content.objections)
    for item, _ in objections:
        entry = Objection(ids=list(item.ids), defect=item.defect)
        if entry not in memory:
            memory.append(entry)
    shaped = Content(
        claims=content.claims,
        coverage=content.coverage,
        held=held,
        merges=content.merges,
        assumptions=content.assumptions,
        # A supported hit sends its claim back, so it counts as a confirmed objection does.
        disputes=disputes | {cid: disputes.get(cid, 0) + 1 for cid in hit_ids},
        objections=memory,
        judged=digest,  # the CAS the judge read, stored just before the ask
        challenged=[*content.challenged, *(digest_of(claim) for claim in unread)],
    )
    if refines or supported:
        lines = [_defect_line(item, known_ids) for item, _ in blocking]
        # The judge's free notes may hold a retraction, so the Generator is given its confirmed objections only.
        notes = "\n".join([*overruled, *lines, *supported, *dropped])
        _set_cas(ctx, shaped, version=version, qualification=Qualification(notes=notes))
        return Status.DRAFTING_CAS
    # The approver reads the disputed objections and the unconfirmed ones that have text, each on its own line.
    notes = [
        *overruled,
        qualified.notes,
        *dropped,
        *(
            f"Disputed, held for the approver: {_defect_line(item, known_ids)}"
            for item, _ in disputed
        ),
        *(
            f"Not confirmed: {_defect_line(item, known_ids)}"
            for item in qualified.blocking_defects
            if not item.confirmed and item.defect.strip()
        ),
    ]
    _set_cas(
        ctx,
        shaped,
        version=version,
        qualification=Qualification(
            status=QualStatus.QUALIFIED,
            notes="\n".join(notes).strip(),
        ),
    )
    return Status.AWAITING_CAS_APPROVAL


@dataclass(frozen=True)
class _Pending:
    """A question about intent that the round infers and judges: an unclear intent the qualifier raised, or a hit of
    challenge. It becomes a held item, resolved when the judgment supports it."""

    kind: HeldKind
    question: str
    consequence: str
    material: bool
    claim_ids: list[str]
    example: str | None = None
    judge: bool = True  # False: held as it stands, with no inference or judgment


def _affected(claim_ids: set[str], named: list[str]) -> list[str]:
    """The named claims that exist in the CAS, once each, in the order named."""
    return [cid for cid in dict.fromkeys(named) if cid in claim_ids]


def _names_defect(item: BlockingDefect) -> bool:
    """A blocking defect counts when it names an ID or describes a defect, even if one of the two is blank."""
    return any(cid.strip() for cid in item.ids) or bool(item.defect.strip())


def _defect_line(item: BlockingDefect, known_ids: set[str]) -> str:
    """One blocking defect as a note for the refinement, with an ID the version does not have labelled as unknown."""
    named = [cid.strip() for cid in item.ids if cid.strip()]
    labels = [cid if cid in known_ids else f"{cid} (unknown ID)" for cid in named]
    return f"{', '.join(labels) or 'no ID'}: {item.defect.strip() or 'no description given'}"


def _keys(item: BlockingDefect, known_ids: set[str]) -> list[str]:
    """The known IDs an objection names, which its disputes count under, or the one key "" when it names none."""
    named = [cid for cid in dict.fromkeys(part.strip() for part in item.ids) if cid in known_ids]
    return named or [""]


def _split(
    objections: list[tuple[BlockingDefect, list[str]]], disputes: dict[str, int], last: bool
) -> tuple[
    list[tuple[BlockingDefect, list[str]]], list[tuple[BlockingDefect, list[str]]], dict[str, int]
]:
    """The objections that block, the ones disputed, and the counts after the blocking ones. An objection is disputed on the
    last round, or once every ID it names has been sent back MAX_REFINEMENTS times. Each ID a blocking one names counts a
    refinement."""
    blocking: list[tuple[BlockingDefect, list[str]]] = []
    disputed: list[tuple[BlockingDefect, list[str]]] = []
    for item, keys in objections:
        if last or all(disputes.get(key, 0) >= MAX_REFINEMENTS for key in keys):
            disputed.append((item, keys))
        else:
            blocking.append((item, keys))
    counts = dict(disputes)
    for key in {key for _, keys in blocking for key in keys}:
        counts[key] = min(counts.get(key, 0) + 1, MAX_REFINEMENTS)
    return blocking, disputed, counts


def _disputed_claims(content: Content, keys: list[str]) -> list[str]:
    """The claims a disputed objection concerns: the claims it names and those that rest directly on an assumption it
    names, in claim order."""
    resting = {digest for digest, cid in ids_of(content.assumptions).items() if cid in keys}
    return [
        claim.id
        for claim in content.claims
        if claim.id in keys or resting.intersection(claim.assumptions)
    ]


def _citable_sources(rows: list[SidedCitation], citable: Citable) -> list[SidedSource]:
    """The disagreement's sources the specification can cite at this revision: each in scope, readable, with its lines and side."""
    places: list[SidedSource] = []
    for row in rows:
        try:
            place = SidedSource.model_validate(
                {"path": row.path, "lines": row.lines, "side": row.side}
            )
        except ValidationError:
            continue
        if source_problem(place, citable) is None:
            places.append(place)
    return places


def _unchallenged(content: Content) -> list[Claim]:
    """The behavioural claims to challenge: no earlier challenge read the claim as it now stands, and no held weakness or
    overconstraint names it."""
    named = {
        cid
        for item in content.held
        if item.kind in (HeldKind.WEAKNESS, HeldKind.OVERCONSTRAINT)
        for cid in item.affected_claim_ids
    }
    read = set(content.challenged)
    return [
        claim
        for claim in content.claims
        if claim.kind in BEHAVIOURAL and claim.id not in named and digest_of(claim) not in read
    ]


def _challenge(
    ctx: Context, pinned: _Pinned, content: Content, claims: list[Claim], sources: list[Source]
) -> list[Hit]:
    """The Discriminator's challenges of these claims."""
    ids = ids_of(content.assumptions)
    answer = ctx.ask(
        "discriminator",
        "cas.challenge",
        artifact={
            "claims": [claim_wire(claim, ids) for claim in claims],
            "assumptions": assumptions_wire(content),
            **_left_out(pinned),
        },
        schema=CHALLENGE_SCHEMA,
        sources=sources,
        parse=ChallengeOut.model_validate,
    )
    challenged = {claim.id for claim in claims}
    known = {claim.id for claim in content.claims}
    # A hit on a claim the draft does not have is kept, to be held as it stands; one on a claim it was not given is dropped.
    return [hit for hit in answer.hits if hit.claim_id in challenged or hit.claim_id not in known]


def _generate(
    ctx: Context, pinned: _Pinned, material: list[Source], current: CasVersion | None
) -> tuple[Content, list[str]]:
    """The Generator's draft or refinement as content, with the problems the engine found in it. A refinement answers with
    edits to the stored version; one that does not stand is retried once, as a whole draft, in the same round."""
    if current is None:
        prior = _prior_cas(ctx)
        artifact: dict[str, Any] = {"scopeItems": _scope_items(pinned), **_left_out(pinned)}
        if prior is not None:
            artifact["prior"] = prior
        draft = ctx.ask(
            "generator",
            "cas.draft",
            artifact=artifact,
            schema=DRAFT_SCHEMA,
            sources=material,
            parse=DraftOut.model_validate,
        )
        return _bound(ctx, pinned, draft, None)
    notes = current.qualification.notes
    content = load(ctx, current)
    sources = _with_cited(ctx, pinned, material, content.claims)
    previous = {
        "scopeItems": _scope_items(pinned),
        **_left_out(pinned),
        "previous": _cas_artifact(content, current.version),
    }
    if LOST_MERGE in notes:
        # An edit cannot merge a claim that vanished in an earlier round, so the whole draft is asked for directly.
        why = "a claim vanished without a merge entry, and an edit cannot give one"
        whole_notes = notes
    else:
        edited = ctx.ask(
            "generator",
            "cas.refine",
            artifact={**previous, "editVocabulary": REFINE_EDITS.json_schema()},
            schema=REFINE_SCHEMA,
            sources=sources,
            notes=notes,
            parse=RefineOut.model_validate,
        )
        try:
            return _edited(ctx, pinned, current, edited.edits), []
        except ValueError as exc:
            why = reason(exc)
        whole_notes = f"{notes}\nThe edits did not apply: {why}"
    whole = ctx.ask(
        "generator",
        "cas.refine.whole",
        artifact=previous,
        schema=DRAFT_SCHEMA,
        sources=sources,
        notes=whole_notes,
        parse=DraftOut.model_validate,
    )
    # Journaled once the whole draft is answered, so a live audit tallies each fallback with its reason.
    ctx.event("refine.fallback", note=why)
    return _bound(ctx, pinned, whole, current)


def _edited(ctx: Context, pinned: _Pinned, current: CasVersion, texts: list[str]) -> Content:
    """The stored version with the edits applied, checked as a whole draft is. Raises ValueError with the reason the edits
    do not stand: one does not decode, apply or validate, a removed claim has no merge, a claim the edits do not name
    changed, an edited claim points to a removed one, or nothing changed at all."""
    content = load(ctx, current)
    edits = REFINE_EDITS.validate_python([decode_json(text) for text in texts])
    edited = apply_edits(content, edits, pinned.citable(), drop_unused=True)
    if edited == content:
        raise ValueError("the edits change nothing")
    _, lost = _carried_merges(ctx, current, {claim.id for claim in edited.claims}, edited.merges)
    if lost:
        raise ValueError("; ".join(lost))
    # Removing a claim also rewrites the claims that point to it. A claim whose only change is the text of an assumption it
    # cites is not refused: the edit names the assumption, and the judge is given the claim in changedClaims.
    named = {
        edit.claim.id: edit.claim for edit in edits if isinstance(edit, AddClaim | UpdateClaim)
    }
    before_ids, after_ids = ids_of(content.assumptions), ids_of(edited.assumptions)
    before = {claim.id: claim_wire(claim, before_ids) for claim in content.claims}
    for claim in edited.claims:
        given = named.get(claim.id)
        if given is None and claim_wire(claim, after_ids) != before.get(claim.id):
            raise ValueError(f"claim {claim.id} changed though no edit names it")
        if given is not None and (given.parent, given.depends_on) != (
            claim.parent,
            claim.depends_on,
        ):
            raise ValueError(f"claim {claim.id} points to a claim the edits remove")
    return edited


def _bound(
    ctx: Context, pinned: _Pinned, answer: DraftOut, current: CasVersion | None
) -> tuple[Content, list[str]]:
    """A whole draft as content: its rows bound to records, its coverage and merges checked, with the problems found."""
    prior = [] if current is None else load(ctx, current).assumptions
    claims, assumptions, problems = bind(answer.claims, answer.assumptions, prior, pinned.citable())
    ids = {claim.id for claim in claims}
    coverage, more = _coverage(pinned, answer.coverage, ids)
    merges, extra = _merges(answer.merges, ids)
    lost: list[str] = []
    if current is not None:
        carried, lost = _carried_merges(ctx, current, ids, merges)
        merges = {
            prior: list(dict.fromkeys([*carried.get(prior, []), *merges.get(prior, [])]))
            for prior in {*carried, *merges}
        }
    held = [] if current is None else list(current.held)
    kept = [
        item.model_copy(
            update={"affected_claim_ids": [cid for cid in item.affected_claim_ids if cid in ids]}
        )
        for item in held
    ]
    return Content(
        claims=claims,
        coverage=coverage,
        held=kept,
        merges=merges,
        assumptions=assumptions,
        disputes={} if current is None else dict(current.disputes),
        objections=[] if current is None else list(current.objections),
        judged=None if current is None else current.judged,
        challenged=[] if current is None else list(current.challenged),
    ), (problems + more + extra + lost)


def _assumption_texts(content: Content) -> list[dict[str, str]]:
    """The CAS assumptions a FAS round reads its claims' assumption IDs against."""
    return [
        {
            "id": row.id,
            "text": row.text,
            "scope": row.scope,
            "invalidatedWhen": row.invalidated_when,
        }
        for row in content.assumptions
    ]


def _cited(ctx: Context, claims: list[Claim]) -> list[Source]:
    """The text each claim cites, once per distinct citation."""
    return _dedupe(
        [ctx.source(source.path, source.lines) for claim in claims for source in claim.sources]
    )


def _with_cited(
    ctx: Context, pinned: _Pinned, material: list[Source], claims: list[Claim]
) -> list[Source]:
    """The material, then the cited text it leaves out. A cited range of a file the material sends whole is already in that
    text, and a citation the checks refuse is not read: a refused version is refined with its notes."""
    whole = {source.path for source in material}
    citable = pinned.citable()
    cited = [
        ctx.source(source.path, source.lines)
        for claim in claims
        for source in claim.sources
        if source.path not in whole and source_problem(source, citable) is None
    ]
    return _dedupe([*material, *cited])


def _obligation_wire(obligation: Obligation) -> dict[str, Any]:
    return {
        "id": obligation.id,
        "version": obligation.version,
        "statement": obligation.statement,
        "claimIds": obligation.claim_ids,
        "assumptions": obligation.assumptions,
        "evidence": obligation.evidence,
        "cornerstone": obligation.cornerstone,
    }


def _ref(obligation: Obligation) -> str:
    return f"{obligation.id}@{obligation.version}"


def _id_of(ref: Ref) -> str:
    return ref.rsplit("@", 1)[0]


def _same(prior: Obligation, candidate: Obligation) -> bool:
    """Whether an obligation is unchanged in what it says, which keeps its version."""
    skip = {"version", "qualification"}
    return prior.model_dump(exclude=skip) == candidate.model_dump(exclude=skip)


def _obligations(
    answer: FasOut,
    content: Content,
    digests: dict[str, str],
    previous: list[Obligation],
    fas: FasVersion | None,
    settled: frozenset[str] = frozenset(),
) -> tuple[list[Obligation], dict[Ref, list[Ref]], dict[str, str], list[str]]:
    """Obligation records from the Generator's answer, versioned against the audit's FAS versions, with the engine's checks.

    Returns the obligations, the merge map (the previous one carried forward, then the answer's), the reasons given for
    claims with no obligation, and the problems found. An obligation in `settled` has a corroborated finding, which does
    not carry over to a changed obligation, so the answer must keep it unchanged.
    """
    problems: list[str] = []
    old = {obligation.id: obligation for obligation in previous}
    floor = fas.versions if fas is not None else {}
    records: list[Obligation] = []
    seen: set[str] = set()
    for row in answer.obligations:
        if row.id in seen:
            problems.append(f"obligation {row.id} is listed twice; the second listing was dropped")
            continue
        seen.add(row.id)
        named = list(dict.fromkeys(row.claim_ids))
        unknown = [cid for cid in named if cid not in digests]
        if unknown:
            problems.append(
                f"obligation {row.id} names claims that do not exist: {', '.join(unknown)}"
            )
        named = [cid for cid in named if cid in digests]
        if not named:
            problems.append(f"obligation {row.id} names no claim; it was dropped")
            continue
        try:
            candidate = Obligation(
                id=row.id,
                version=1,
                statement=row.statement,
                claim_ids=named,
                assumptions=row.assumptions,
                cornerstone=row.cornerstone,
                evidence=row.evidence,
                depends=[digests[cid] for cid in named],
            )
        except ValueError as exc:
            problems.append(f"obligation {row.id} was dropped: {reason(exc)}")
            continue
        prior = old.get(row.id)
        if prior is not None and _same(prior, candidate):
            records.append(prior)
        else:
            # A removed ID that returns continues from its highest version, so it never restarts at version 1.
            records.append(candidate.model_copy(update={"version": floor.get(row.id, 0) + 1}))
    for oid in sorted(settled):
        kept = next((record for record in records if record.id == oid), None)
        if kept is None or kept is not old[oid]:
            problems.append(
                f"obligation {oid} has a corroborated finding, so this FAS must keep it unchanged: a finding does not "
                "carry over to a changed obligation"
            )
    refs = {obligation.id: _ref(obligation) for obligation in records}
    merges: dict[Ref, list[Ref]] = {}
    for ref, targets in (fas.merges if fas is not None else {}).items():
        if _id_of(ref) in refs:
            continue  # the obligation came back, so its merge no longer applies
        into = list(dict.fromkeys(refs[_id_of(t)] for t in targets if _id_of(t) in refs))
        if into:
            merges[ref] = into
    for row in answer.merges:
        if row.prior not in old:
            problems.append(f"a merge names {row.prior}, which the previous FAS does not have")
            continue
        into = [refs[oid] for oid in row.into if oid in refs]
        if len(into) != len(row.into):
            problems.append(f"the merge of {row.prior} names obligations that do not exist")
        key = _ref(old[row.prior])
        if into:
            merges[key] = list(dict.fromkeys([*merges.get(key, []), *into]))
    for oid in sorted(set(old) - set(refs) - {_id_of(key) for key in merges}):
        problems.append(
            f"obligation {oid} is not in the new FAS and has no merge entry: merge it into the obligations that absorb "
            "it, or restate it"
        )
    parents = {claim.parent for claim in content.claims if claim.parent}
    covered = {cid for obligation in records for cid in obligation.claim_ids}
    reasons: dict[str, str] = {}
    for row in answer.unattached:
        if row.claim_id not in digests:
            problems.append(
                f"an unattached entry names {row.claim_id}, which is not an approved claim"
            )
        elif not row.reason.strip():
            problems.append(f"claim {row.claim_id} has no obligation and no reason")
        else:
            reasons[row.claim_id] = row.reason.strip()
    for claim in content.claims:
        if claim.kind is ClaimKind.UNKNOWN or claim.id in parents or claim.id in covered:
            continue
        if claim.id not in reasons:
            problems.append(f"claim {claim.id} has no obligation and no reason")
    return (
        records,
        merges,
        {cid: reason for cid, reason in reasons.items() if cid not in covered},
        problems,
    )


@dataclass(frozen=True)
class _Memory:
    """What a FAS version carries from the version before it: the refusal's objection, and on the same CAS the disputes, the
    disputed objections, the judge's earlier objections and the FAS version the judge last read."""

    objection: str = ""
    disputes: dict[str, int] = field(default_factory=dict)
    disputed: list[Objection] = field(default_factory=list)
    objections: list[Objection] = field(default_factory=list)
    judged: str | None = None


def _memory(fas: FasVersion | None, cas: str) -> _Memory:
    """The memory a new version carries from the version before it. A version for another CAS starts with none of it."""
    if fas is None or fas.cas != cas:
        return _Memory()
    return _Memory(
        objection=fas.objection,
        disputes=dict(fas.disputes),
        disputed=list(fas.disputed),
        objections=list(fas.objections),
        judged=fas.judged,
    )


def _carried(
    disputed: list[Objection],
    records: list[Obligation],
    merges: dict[Ref, list[Ref]],
    *,
    keep: bool = False,
) -> list[Objection]:
    """The disputed objections, following each obligation to the ones it became by the merges map. One whose obligations are
    all gone is dropped, unless `keep`: a refused version's repair may bring them back, and the judge's memory is a history. One that named none is kept."""
    live = {obligation.id for obligation in records}
    carried: list[Objection] = []
    for row in disputed:
        named: list[str] = []
        for oid in row.ids:
            if oid in live:
                named.append(oid)
                continue
            became = [
                _id_of(target)
                for key, targets in merges.items()
                if _id_of(key) == oid
                for target in targets
            ]
            named.extend(became or ([oid] if keep else []))
        entry = Objection(ids=list(dict.fromkeys(named)), defect=row.defect)
        if (named or not row.ids) and entry not in carried:
            carried.append(entry)
    return carried


def _store_fas(
    ctx: Context,
    cas: str,
    obligations: list[Obligation],
    merges: dict[Ref, list[Ref]],
    *,
    version: int,
    versions: dict[str, int],
    qualification: Qualification,
    memory: _Memory,
    repairs: int | None = None,
) -> str:
    digests = [ctx.put(obligation) for obligation in obligations]
    return ctx.put(
        FasVersion(
            version=version,
            cas=cas,
            obligations=digests,
            merges=merges,
            versions=versions,
            qualification=qualification,
            objection=memory.objection,
            disputes=memory.disputes,
            disputed=memory.disputed,
            objections=memory.objections,
            judged=memory.judged,
            repairs=repairs,
            depends=[cas, *digests],
        )
    )


def _versions(fas: FasVersion | None, obligations: list[Obligation]) -> dict[str, int]:
    """The highest version each obligation ID has reached across the audit's FAS versions, including these."""
    versions = dict(fas.versions) if fas is not None else {}
    for obligation in obligations:
        versions[obligation.id] = max(versions.get(obligation.id, 0), obligation.version)
    return versions


def _derive(
    ctx: Context,
    cas: str,
    content: Content,
    digests: dict[str, str],
    cited: list[Source],
    fas: FasVersion | None,
) -> tuple[list[Obligation], dict[Ref, list[Ref]], dict[str, str], list[str], list[Ref]]:
    """One derivation of the obligations of the approved CAS: the Generator's answer, checked by the engine. A refinement of
    the same CAS keeps each settled obligation unchanged, and is given the refs it locks. Returns the obligations, their
    merges, the reasons for claims with none, the problems found, and the locked refs."""
    same_cas = fas is not None and fas.cas == cas
    previous = [ctx.get(d, Obligation) for d in fas.obligations] if fas is not None else []
    ledger = Ledger(ctx)
    settled = (
        frozenset(
            obligation.id
            for digest, obligation in zip(fas.obligations, previous, strict=True)
            if ledger.corroborated(digest, ref_of(obligation))
        )
        if fas is not None
        else frozenset()
    )
    locked = (
        [ref_of(obligation) for obligation in previous if obligation.id in settled]
        if same_cas
        else []
    )
    artifact = {
        "claims": claims_wire(content),
        "assumptions": _assumption_texts(content),
        "previous": [_obligation_wire(obligation) for obligation in previous],
        "locked": locked,
    }
    refining = fas is not None and same_cas and fas.qualification.status is QualStatus.UNQUALIFIED
    answer = ctx.ask(
        "generator",
        "fas.refine" if refining else "fas.derive",
        artifact=artifact,
        schema=FAS_SCHEMA,
        sources=cited,
        notes=fas.qualification.notes if refining and fas is not None else None,
        parse=FasOut.model_validate,
    )
    records, merges, reasons, problems = _obligations(
        answer, content, digests, previous, fas, settled if same_cas else frozenset()
    )
    if same_cas and settled:
        # A refinement of the same CAS keeps each settled obligation as it was, so its finding is not dropped.
        kept = {obligation.id: obligation for obligation in previous if obligation.id in settled}
        ids = {record.id for record in records}
        records = [kept.get(record.id, record) for record in records] + [
            obligation for oid, obligation in kept.items() if oid not in ids
        ]
        merges = {key: into for key, into in merges.items() if _id_of(key) not in settled}
    elif settled and fas is not None:
        # An amendment changed the CAS: a settled obligation it replaces leaves its finding stale, shown as such.
        for digest, obligation in zip(fas.obligations, previous, strict=True):
            if obligation.id in settled and not any(record is obligation for record in records):
                ctx.mark_stale(digest)
    return records, merges, reasons, problems, locked


def derive_fas(ctx: Context) -> Status | Hold:
    """One round of the FAS loop: derive or refine the obligations from the approved CAS, check them, and qualify them. A
    version the engine's checks refuse is repaired within the same round, up to MAX_REPAIRS times. A qualified FAS is handed
    to verification, with each disputed obligation flagged on its claims; a CAS deficiency goes to an amendment of the
    approved CAS."""
    head = ctx.head()
    if head.approved_cas is None:
        return Hold("The specification is not approved, so obligations cannot be derived")
    fas = ctx.get(head.fas, FasVersion) if head.fas is not None else None
    if (
        fas is not None
        and fas.cas == head.approved_cas
        and fas.qualification.status is QualStatus.QUALIFIED
    ):
        return Status.VERIFYING
    pinned = _pinned(ctx)
    approved = ctx.get(head.approved_cas, CasVersion)
    content = load(ctx, approved)
    digests = dict(zip((claim.id for claim in content.claims), approved.claims, strict=True))
    last = ctx.use_round()
    cited = _cited(ctx, content.claims)
    repairs = _repairs(fas if fas is not None and fas.cas == head.approved_cas else None)
    while True:
        records, merges, reasons, problems, locked = _derive(
            ctx, head.approved_cas, content, digests, cited, fas
        )
        version = 1 if fas is None else fas.version + 1
        versions = _versions(fas, records)
        memory = _memory(fas, head.approved_cas)
        if not problems:
            break
        # The Discriminator's last objection rides with each refusal, so the next refinement sees both.
        digest = _store_fas(
            ctx,
            head.approved_cas,
            records,
            merges,
            version=version,
            versions=versions,
            qualification=Qualification(notes="\n".join([*problems, memory.objection]).strip()),
            repairs=repairs,
            memory=replace(
                memory,
                disputed=_carried(memory.disputed, records, merges, keep=True),
                objections=_carried(memory.objections, records, merges, keep=True),
            ),
        )
        ctx.set_fas(digest)
        if repairs == MAX_REPAIRS:
            return Status.DERIVING_FAS
        repairs += 1
        fas = ctx.get(digest, FasVersion)

    # The judge's own objections follow a merge too, so one it restates names the obligation's current ID.
    memory = replace(
        memory,
        disputed=_carried(memory.disputed, records, merges),
        objections=_carried(memory.objections, records, merges, keep=True),
    )
    judged = memory.judged
    read = set(ctx.get(judged, FasVersion).obligations) if judged is not None else set()
    cited_ids = {cid for obligation in records for cid in obligation.claim_ids}
    cited_claims = [claim for claim in content.claims if claim.id in cited_ids]
    artifact: dict[str, Any] = {
        "obligations": [_obligation_wire(obligation) for obligation in records],
        "claims": [claim_wire(claim, ids_of(content.assumptions)) for claim in cited_claims],
        "assumptions": _assumption_texts(content),
        "unattached": [
            {
                "claimId": claim.id,
                "text": claim.text,
                "examples": [example.model_dump() for example in claim.examples],
                "reason": reasons[claim.id],
            }
            for claim in content.claims
            if claim.id in reasons
        ],
        "locked": locked,
    }
    if judged is not None:
        # The judge's memory: its own earlier objections, and the obligations new or changed since the FAS it last read.
        artifact["earlierObjections"] = [
            {"ids": row.ids, "defect": row.defect} for row in memory.objections
        ]
        artifact["changedObligations"] = [
            obligation.id for obligation in records if digest_of(obligation) not in read
        ]
    # The FAS the judge reads is stored before the ask, but it is not made the head: a run that dies after the answer
    # re-runs this round from the same state, so its calls replay.
    snapshot = _store_fas(
        ctx,
        head.approved_cas,
        records,
        merges,
        version=version,
        versions=versions,
        qualification=Qualification(),
        memory=memory,
    )
    qualified = ctx.ask(
        "discriminator",
        "fas.qualify",
        artifact=artifact,
        schema=FAS_QUALIFY_SCHEMA,
        sources=_cited(ctx, cited_claims),
        parse=FasQualifyOut.model_validate,
    )
    # A deficiency must name approved claims; one that names none, or an ID that is not approved, is a refinement.
    deficient = bool(qualified.deficiencies) and all(
        row.claim_ids and all(cid in digests for cid in row.claim_ids)
        for row in qualified.deficiencies
    )
    if qualified.verdict == "cas_deficiency" and deficient:
        amended = _amend(ctx, pinned, content, approved, cited, qualified.deficiencies)
        if isinstance(amended, Refused):
            return Hold(
                f"The proposed specification amendment did not qualify: {amended.reason}. {EDIT_NEXT}",
                HoldAction.EDIT_SPECIFICATION,
            )
        return amended

    known_ids = {obligation.id for obligation in records}
    named_ids = known_ids | set(
        digests
    )  # an objection may also name a claim left with no obligation
    locked_ids = {_id_of(ref) for ref in locked}
    confirmed = [
        item for item in qualified.blocking_defects if item.confirmed and _names_defect(item)
    ]
    # An objection that names only locked obligations is out of scope: it neither blocks nor counts, and is flagged as disputed.
    objections: list[tuple[BlockingDefect, list[str]]] = []
    settled_out: list[tuple[BlockingDefect, list[str]]] = []
    for item in confirmed:
        keys = [key for key in _keys(item, known_ids) if key not in locked_ids]
        if keys:
            objections.append((item, keys))
        else:
            settled_out.append((item, _keys(item, known_ids)))
    synthetic: BlockingDefect | None = None
    if qualified.verdict == "cas_deficiency":
        # Not deficient, so it is one confirmed objection that names no ID.
        synthetic = BlockingDefect(
            ids=[], defect=qualified.notes.strip() or FAS_FALLBACK, confirmed=True
        )
        objections.append((synthetic, [""]))
    blocking, disputed, disputes = _split(objections, memory.disputes, last)
    refines = bool(blocking)
    overruled: list[str] = []  # records a verdict the named defects overrule
    if qualified.verdict == "refine" and not objections:
        overruled.append("The Discriminator answered refine but named no blocking defect.")
    if qualified.verdict == "qualified" and refines:
        overruled.append("The Discriminator answered qualified but named a blocking defect.")
    if synthetic is not None and any(item is synthetic for item, _ in blocking):
        overruled.append(
            "A cas_deficiency must name the approved claims it concerns, so it was treated as a refinement."
        )
    entries = list(memory.objections)
    for item in confirmed:
        entry = Objection(ids=list(item.ids), defect=item.defect)
        if entry not in entries:
            entries.append(entry)
    disputed_now = list(memory.disputed)
    for item, keys in [*disputed, *settled_out]:
        entry = Objection(ids=[key for key in keys if key], defect=item.defect)
        if entry not in disputed_now:
            disputed_now.append(entry)
    shaped = replace(
        memory, disputes=disputes, disputed=disputed_now, objections=entries, judged=snapshot
    )
    if refines:
        lines = [_defect_line(item, named_ids) for item, _ in blocking]
        notes = "\n".join([*overruled, *lines])
        digest = _store_fas(
            ctx,
            head.approved_cas,
            records,
            merges,
            version=version,
            versions=versions,
            qualification=Qualification(notes=notes),
            memory=replace(shaped, objection=notes),
        )
        ctx.set_fas(digest)
        return Status.DERIVING_FAS

    # The approver reads the disputed objections and the unconfirmed ones that have text, each on its own line.
    notes = [
        *overruled,
        qualified.notes,
        *(f"Disputed: {_defect_line(item, named_ids)}" for item, _ in disputed),
        *(
            f"Not confirmed: {_defect_line(item, named_ids)}"
            for item in qualified.blocking_defects
            if not item.confirmed and item.defect.strip()
        ),
        *(
            f"Settled obligation, not in scope: {_defect_line(item, named_ids)}"
            for item, _ in settled_out
        ),
    ]
    digest = _store_fas(
        ctx,
        head.approved_cas,
        records,
        merges,
        version=version,
        versions=versions,
        qualification=Qualification(status=QualStatus.QUALIFIED, notes="\n".join(notes).strip()),
        memory=replace(shaped, objection=""),
    )
    gaps = [
        ctx.put(
            Gap(
                ref=claim_id,
                label=GapLabel.UNATTEMPTED,
                reason=reason,
                depends=[digests[claim_id]],
            )
        )
        for claim_id, reason in reasons.items()
    ]
    # An intent still held at handoff is an open question for verification: one gap on each claim it affects, since a
    # gap names exactly one claim. A dispute that names no claim is about the whole set, so it is flagged on the top-level
    # claims; another held item that names none stays on the handoff's held list alone.
    top = [claim.id for claim in content.claims if claim.parent is None]
    gaps += [
        ctx.put(
            Gap(
                ref=cid,
                label=GapLabel.INCONCLUSIVE,
                reason=item.question,
                depends=[digests[cid]],
            )
        )
        for item in content.held
        if item.resolution is None
        for cid in item.affected_claim_ids or (top if item.kind is HeldKind.DISPUTE else [])
    ]
    # A disputed obligation stays in force and is verified as normal. Its claims are flagged, not the obligation: a gap on
    # the obligation would settle it, and verification would never run it.
    by_id = {obligation.id: obligation for obligation in records}
    # One that names no obligation is about the set, so it is flagged on the top-level claims.
    flags = [
        (cid, f"Disputed obligation {_ref(by_id[oid])}", row)
        for row in disputed_now
        for oid in row.ids
        for cid in by_id[oid].claim_ids
    ] + [(cid, "Disputed obligations", row) for row in disputed_now if not row.ids for cid in top]
    gaps += [
        ctx.put(
            Gap(
                ref=cid,
                label=GapLabel.INCONCLUSIVE,
                reason=f"{what}: {row.defect.strip() or 'no description given'}",
                depends=[digests[cid]],
            )
        )
        for cid, what, row in flags
    ]
    tool = identity()
    handoff = Handoff(
        audit=ctx.audit.id,
        revision=ctx.audit.revision,
        scope=ctx.audit.scope,
        inventory=pinned.digest,
        cas=head.approved_cas,
        fas=digest,
        tool=ToolIdentity(package_version=tool["version"], package_digest=tool["packageDigest"]),
        unresolved=[
            path
            for path, cover in content.coverage.items()
            if cover.status is CoverageStatus.UNRESOLVED
        ],
        held=content.held,
        gaps=gaps,
        depends=[pinned.digest, head.approved_cas, digest, *gaps],
    )
    ctx.event("handoff", ctx.put(handoff), "handed to verification")
    ctx.set_fas(digest)
    return Status.VERIFYING


EDIT_NEXT = (
    "Editing the specification is the way forward: resuming would replay this same judgment."
)


@dataclass(frozen=True)
class Refused:
    """An amendment that did not qualify: the engine's problems with it or the Discriminator's notes."""

    reason: str


def amend(ctx: Context, deficiencies: list[DeficiencyOut]) -> Status | Refused:
    """The amendment entry for a CAS deficiency found outside SCL, such as by a verification check: the approved CAS is
    amended exactly as a deficiency found while deriving the FAS, and the same judgment applies. The caller decides what
    a refusal means."""
    pinned = _pinned(ctx)
    approved_digest = ctx.head().approved_cas
    if approved_digest is None:
        raise ValueError("the specification is not approved, so it cannot be amended")
    approved = ctx.get(approved_digest, CasVersion)
    content = load(ctx, approved)
    return _amend(ctx, pinned, content, approved, _cited(ctx, content.claims), deficiencies)


def _amend(
    ctx: Context,
    pinned: _Pinned,
    content: Content,
    approved: CasVersion,
    cited: list[Source],
    deficiencies: list[DeficiencyOut],
) -> Status | Refused:
    """A CAS deficiency: draft an amendment of the approved CAS and judge it. A ready amendment is stored unqualified and
    becomes the head last, so a crash leaves the head as it was. The approved CAS stays in force until it is approved
    again; the approval then marks the claims the amendment dropped as stale."""
    deficiency = [{"claimIds": row.claim_ids, "reason": row.reason} for row in deficiencies]
    answer = ctx.ask(
        "generator",
        "cas.amend",
        artifact={
            "claims": claims_wire(content),
            "assumptions": assumptions_wire(content),
            "deficiencies": deficiency,
        },
        schema=AMEND_SCHEMA,
        sources=cited,
        parse=AmendOut.model_validate,
    )
    claim_rows, assumption_rows = rows(content)
    claim_position = {row.id: index for index, row in enumerate(claim_rows)}
    for row in answer.claims:
        if row.id in claim_position:
            claim_rows[claim_position[row.id]] = row
        else:
            claim_rows.append(row)
    assumption_position = {row.id: index for index, row in enumerate(assumption_rows)}
    for row in answer.assumptions:
        if row.id in assumption_position:
            assumption_rows[assumption_position[row.id]] = row
        else:
            assumption_rows.append(row)
    claims, assumptions, problems = bind(
        claim_rows, assumption_rows, content.assumptions, pinned.citable()
    )
    # What an amendment changes is decided by digest: a claim re-listed unchanged is not a change, and a claim that
    # rests on a changed assumption is one, though the model did not list it.
    approved_claims, approved_assumptions = set(approved.claims), set(approved.assumptions)
    amended_claims = [claim for claim in claims if digest_of(claim) not in approved_claims]
    changed = {row.id for row in assumptions if digest_of(row) not in approved_assumptions}
    if not amended_claims and not changed:
        problems.append("it changes no claim")
    amended = Content(
        claims=claims,
        coverage=content.coverage,
        held=content.held,
        merges=content.merges,
        assumptions=assumptions,
        challenged=content.challenged,
    )
    kinds = {item.path: item.kind for item in pinned.inventory.items}
    # Code shows what the software does, not what it is meant to do: an amended claim needs a document or test source
    # with observation or inference basis, since code alone, or a source of unknown basis, cannot change approved intent.
    problems += [
        f"claim {claim.id} cites only code or sources of unknown basis, and code alone cannot change approved intent"
        for claim in amended_claims
        if not any(
            kinds.get(source.path) is not InventoryKind.CODE
            and source.basis in (Basis.OBSERVATION, Basis.INFERENCE)
            for source in claim.sources
        )
    ]
    if problems:
        return Refused("; ".join(problems))
    ids = ids_of(assumptions)
    judged = ctx.ask(
        "discriminator",
        "cas.amendment.judge",
        artifact={
            "deficiencies": deficiency,
            "amendment": {
                "claims": [claim_wire(claim, ids) for claim in amended_claims],
                "assumptions": [
                    assumption_wire(assumption, ids)
                    for assumption in assumptions
                    if assumption.id in changed
                ],
            },
        },
        schema=AMEND_JUDGE_SCHEMA,
        sources=_dedupe([*cited, *_cited(ctx, amended_claims)]),
        parse=AmendJudgeOut.model_validate,
    )
    if judged.verdict != "ready":
        return Refused(judged.notes.strip() or "the Discriminator found it unjustified")

    digest = save(ctx.put, amended, version=approved.version + 1, qualification=Qualification())
    ctx.set_cas(digest)  # the head moves last, so a crash before it re-runs the amendment cleanly
    return Status.DRAFTING_CAS
