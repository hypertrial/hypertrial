"""The Specification Convergence Loop: drafts and refines the CAS, qualifies it, and derives the FAS from the approved CAS.

draft_cas and derive_fas each run one round per call, and the engine loops them. A round makes its agent calls through
ctx.ask, stores through ctx.put and counts one SCL round. A round that leaves its artifact unqualified keeps the notes on
the artifact's qualification, so the next round refines from them and no state lives outside the records and the head.
Each round's checks are made by the engine and never by an agent; a failed check becomes a note for the next refinement.
"""

from dataclasses import dataclass, field
from typing import Any, Literal

from pydantic import ValidationError

from .. import identity
from .agents import Source
from .cas import (
    ClaimIn,
    Content,
    CoverageIn,
    MergeIn,
    Wire,
    claim_wire,
    coverage_wire,
    load,
    save,
)
from .engine import Context, Hold
from .records import (
    ID,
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
    Inventory,
    InventoryItem,
    InventoryKind,
    Obligation,
    Qualification,
    QualStatus,
    Ref,
    ToolIdentity,
)
from .records import AuditStatus as Status

MATERIAL_KINDS = frozenset({InventoryKind.CODE, InventoryKind.TEST, InventoryKind.DOC})
MATERIAL_LIMIT = 400_000  # bytes of in-scope text one round reads
REFINE_FALLBACK = "Refine the CAS: the Discriminator found it unqualified."
FAS_FALLBACK = "Refine the FAS: the Discriminator found it unqualified."

RULES = (
    "CAS rules: use the smallest defensible set of distinct claims for the scope, grouped under a few top-level claims "
    "(parent). Give each behaviour one canonical claim with a stable id, and link shared requirements and dependencies "
    "(dependsOn). Every claim cites sources (path and 1-based lines) and is labelled observation, inference or unknown. "
    "Do not treat current behaviour as intended behaviour without evidence of intent. Cover every item in the scope list: "
    "an item that no claim cites is unresolved."
)
TASKS = {
    "cas.draft": "Draft the Comprehensive Application Specification (CAS) for the in-scope material. "
    "If a prior approved CAS is given, update it for the current revision and report merges of claims. "
    + RULES,
    "cas.refine": "Refine the previous CAS version. Fix every note: each one is a finding the Discriminator or the checks "
    "raised, and a supported intent is an assumption the affected claims must state. Keep the ids of unchanged claims. "
    + RULES,
    "cas.qualify": "Qualify this CAS against the sources. Check that it covers the in-scope items, that every claim is "
    "sourced and labelled, and that it states no unsupported behaviour as intended. Answer qualified, or refine with notes. "
    "List each unclear intent as a question with the claim IDs it affects.",
    "intent.infer": "Infer the intended behaviour behind the question. Gather the evidence from the sources, propose the "
    "intent, and state the assumptions it rests on.",
    "intent.judge": "Judge whether the sources support the proposed intent and its assumptions. Answer supported, or "
    "insufficient when the evidence does not settle the question.",
    "fas.derive": "Derive the Formal Atomic Specification (FAS) from the approved CAS claims. Each obligation is atomic and "
    "independently assessable, names the claim IDs it rests on, states its assumptions, and gives an evidence standard "
    "(behavioral or proof) and a cornerstone flag (true for a reusable invariant or a claim other conclusions depend on). "
    "Every leaf claim that is not unknown needs an obligation, or an unattached entry that gives the reason.",
    "fas.refine": "Refine the previous FAS. Fix every note, keep the ids of unchanged obligations, and derive only from "
    "the approved CAS claims.",
    "fas.qualify": "Qualify the obligations for fidelity to the CAS claims they cite. Answer qualified, refine with notes, or "
    "cas_deficiency with the claims whose wording is wrong or incomplete and why.",
    "cas.amend": "Draft an amendment to the approved CAS that resolves the deficiency: the changed or added claims, and the "
    "justification from the sources. An implementation defect alone is not a justification. "
    + RULES,
    "cas.amendment.judge": "Judge whether the amendment is justified by the deficiency and the sources, and whether its "
    "claims qualify under the CAS rules. Answer ready or unqualified.",
}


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
CLAIM = _object(
    {
        "id": STRING,
        "parent": {"type": ["string", "null"]},
        "text": STRING,
        "kind": _choice("observation", "inference", "unknown"),
        "sources": _array(
            _object(
                {"path": STRING, "lines": {"type": ["array", "null"], "items": {"type": "integer"}}}
            )
        ),
        "acceptance": STRINGS,
        "dependsOn": STRINGS,
        "assumptions": STRINGS,
    }
)
COVERAGE = _object({"path": STRING, "claimIds": STRINGS})
MERGES = _array(_object({"prior": STRING, "into": STRINGS}))
DRAFT_SCHEMA = _object({"claims": _array(CLAIM), "coverage": _array(COVERAGE), "merges": MERGES})
QUALIFY_SCHEMA = _object(
    {
        "verdict": _choice("qualified", "refine"),
        "notes": STRING,
        "unclearIntent": _array(_object({"question": STRING, "claimIds": STRINGS})),
    }
)
INFER_SCHEMA = _object({"intent": STRING, "assumptions": STRINGS, "evidence": STRINGS})
JUDGE_SCHEMA = _object({"verdict": _choice("supported", "insufficient"), "notes": STRING})
OBLIGATION = _object(
    {
        "id": STRING,
        "statement": STRING,
        "claimIds": STRINGS,
        "assumptions": STRINGS,
        "evidence": _choice("behavioral", "proof"),
        "cornerstone": {"type": "boolean"},
    }
)
FAS_SCHEMA = _object(
    {
        "obligations": _array(OBLIGATION),
        "unattached": _array(_object({"claimId": STRING, "reason": STRING})),
        "merges": MERGES,
    }
)
FAS_QUALIFY_SCHEMA = _object(
    {
        "verdict": _choice("qualified", "refine", "cas_deficiency"),
        "notes": STRING,
        "deficiencies": _array(_object({"claimIds": STRINGS, "reason": STRING})),
    }
)
AMEND_SCHEMA = _object({"claims": _array(CLAIM), "justification": STRING})
AMEND_JUDGE_SCHEMA = _object({"verdict": _choice("ready", "unqualified"), "notes": STRING})


class DraftOut(Wire):
    claims: list[ClaimIn]
    coverage: list[CoverageIn] = []
    merges: list[MergeIn] = []


class Unclear(Wire):
    question: str
    claim_ids: list[str] = []


class QualifyOut(Wire):
    verdict: Literal["qualified", "refine"]
    notes: str = ""
    unclear_intent: list[Unclear] = []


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
    deficiencies: list[DeficiencyOut] = []


class AmendOut(Wire):
    claims: list[ClaimIn] = []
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


def _pinned(ctx: Context) -> _Pinned:
    if ctx.meter.inventory is None:
        raise ValueError("the inventory is not pinned")
    inventory = ctx.get(ctx.meter.inventory, Inventory)
    scope = ctx.audit.scope.paths
    in_scope = [
        item
        for item in inventory.items
        if not scope or any(item.path == p or item.path.startswith(f"{p}/") for p in scope)
    ]
    return _Pinned(ctx, ctx.meter.inventory, inventory, in_scope)


def _material(pinned: _Pinned) -> list[Source] | Hold:
    """The in-scope code, test and doc text one round reads. Too much text holds the audit: the scope must narrow."""
    sources = [
        pinned.ctx.source(item.path) for item in pinned.in_scope if item.kind in MATERIAL_KINDS
    ]
    total = sum(len(source.text.encode()) for source in sources)
    if total > MATERIAL_LIMIT:
        return Hold(
            f"The in-scope text is {total // 1000} KB, over the 400 KB one round reads: start a new audit "
            "with a narrower scope"
        )
    return sources


def _scope_items(pinned: _Pinned) -> list[dict[str, str]]:
    return [{"path": item.path, "kind": item.kind} for item in pinned.in_scope]


def _reason(exc: ValueError) -> str:
    if isinstance(exc, ValidationError):
        first = exc.errors()[0]
        return f"{'.'.join(str(part) for part in first['loc'])}: {first['msg']}"
    return str(exc)[:200]


def _line_count(text: str) -> int:
    return text.count("\n") + (0 if not text or text.endswith("\n") else 1)


def _claim_problems(pinned: _Pinned, claims: list[Claim]) -> list[str]:
    """The engine's checks on claims: each cited path is pinned, its lines exist, and named claims are in the version."""
    problems: list[str] = []
    ids = {claim.id for claim in claims}
    for claim in claims:
        for source in claim.sources:
            try:
                count = _line_count(pinned.text(source.path))
            except ValueError:
                problems.append(
                    f"claim {claim.id} cites {source.path}, which is not in the pinned inventory"
                )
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


def _claims(pinned: _Pinned, rows: list[ClaimIn]) -> tuple[list[Claim], list[str]]:
    """Claim records from the generated rows. A row that breaks a record rule is dropped with a note."""
    problems: list[str] = []
    claims: list[Claim] = []
    for row in rows:
        if any(claim.id == row.id for claim in claims):
            problems.append(f"claim {row.id} is listed twice; the second listing was dropped")
            continue
        try:
            claims.append(row.record())
        except ValueError as exc:
            problems.append(f"claim {row.id} was dropped: {_reason(exc)}")
    return claims, problems + _claim_problems(pinned, claims)


def _coverage(
    pinned: _Pinned, rows: list[CoverageIn], ids: set[str]
) -> tuple[dict[str, Coverage], list[str]]:
    """The full coverage map: engine-set out of scope, the generated mapping for in-scope items, unresolved otherwise."""
    problems: list[str] = []
    known = {item.path for item in pinned.inventory.items}
    in_scope = {item.path for item in pinned.in_scope}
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
        if item.path not in in_scope:
            coverage[item.path] = Coverage(status=CoverageStatus.OUT_OF_SCOPE)
            continue
        if item.path not in listed:
            problems.append(f"coverage for {item.path} is missing; it is set unresolved")
        mapped = list(dict.fromkeys(cid for cid in listed.get(item.path, []) if cid in ids))
        if mapped:
            coverage[item.path] = Coverage(status=CoverageStatus.MAPPED, claim_ids=mapped)
        else:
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


def _cas_artifact(content: Content, version: int) -> dict[str, Any]:
    return {
        "version": version,
        "claims": [claim_wire(claim) for claim in content.claims],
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


def _set_cas(ctx: Context, content: Content, *, version: int, qualification: Qualification) -> str:
    digest = save(ctx.put, content, version=version, qualification=qualification)
    ctx.set_cas(digest)
    return digest


def draft_cas(ctx: Context) -> Status | Hold:
    """One round of the CAS loop: draft or refine (or take a person's edit as it stands), check, qualify, and judge the
    unclear intents. Qualified and free of supported intents ends in awaiting approval; anything else is a refinement."""
    pinned = _pinned(ctx)
    head = ctx.head()
    current = ctx.get(head.cas, CasVersion) if head.cas is not None else None
    if current is not None and current.qualification.status is QualStatus.QUALIFIED:
        return Status.AWAITING_CAS_APPROVAL
    material = _material(pinned)
    if isinstance(material, Hold):
        return material
    ctx.use_round()
    if (
        current is not None
        and current.qualification.status is QualStatus.UNQUALIFIED
        and not (current.qualification.notes)
    ):
        # A person's edit or an amendment is qualified as it stands; the head is already that version.
        content = load(ctx, current)
        version = current.version
        problems = _claim_problems(pinned, content.claims)
        if problems:
            _set_cas(
                ctx,
                content,
                version=version,
                qualification=Qualification(notes="\n".join(problems)),
            )
            return Status.DRAFTING_CAS
    else:
        content, problems = _generate(ctx, pinned, material, current)
        version = 1 if current is None else current.version + 1
        _set_cas(
            ctx, content, version=version, qualification=Qualification(notes="\n".join(problems))
        )
        if problems:
            return Status.DRAFTING_CAS

    qualified = ctx.ask(
        "discriminator",
        "cas.qualify",
        artifact=_cas_artifact(content, version),
        schema=QUALIFY_SCHEMA,
        sources=material,
        parse=QualifyOut.model_validate,
    )
    held = list(content.held)
    open_questions = {item.question for item in held}
    claim_ids = {claim.id for claim in content.claims}
    supported: list[str] = []
    for item in qualified.unclear_intent:
        question = item.question.strip()
        if not question or question in open_questions:
            continue
        open_questions.add(question)
        affected = [cid for cid in dict.fromkeys(item.claim_ids) if cid in claim_ids]
        claims = [claim_wire(claim) for claim in content.claims if claim.id in affected]
        inferred = ctx.ask(
            "generator",
            "intent.infer",
            artifact={"question": question, "claims": claims},
            schema=INFER_SCHEMA,
            sources=material,
            parse=InferOut.model_validate,
        )
        judged = ctx.ask(
            "discriminator",
            "intent.judge",
            artifact={"question": question, "intent": inferred.intent, "claims": claims},
            schema=JUDGE_SCHEMA,
            sources=material,
            parse=JudgeOut.model_validate,
        )
        if judged.verdict == "supported":
            assumed = "; ".join(inferred.assumptions) or "none"
            supported.append(
                f"Supported intent for {', '.join(affected) or 'the CAS'}: {question} "
                f"Intent: {inferred.intent}. Assumptions: {assumed}."
            )
        else:
            held.append(HeldIntent(question=question, affected_claim_ids=affected))
    shaped = Content(
        claims=content.claims, coverage=content.coverage, held=held, merges=content.merges
    )
    if qualified.verdict == "refine" or supported:
        reasons = [qualified.notes.strip()] if qualified.verdict == "refine" else []
        notes = "\n".join([*reasons, *supported]) or REFINE_FALLBACK
        _set_cas(ctx, shaped, version=version, qualification=Qualification(notes=notes))
        return Status.DRAFTING_CAS
    _set_cas(
        ctx,
        shaped,
        version=version,
        qualification=Qualification(status=QualStatus.QUALIFIED, notes=qualified.notes),
    )
    return Status.AWAITING_CAS_APPROVAL


def _generate(
    ctx: Context, pinned: _Pinned, material: list[Source], current: CasVersion | None
) -> tuple[Content, list[str]]:
    """The Generator's draft or refinement as content, with the problems the engine found in it."""
    if current is None:
        prior = _prior_cas(ctx)
        artifact: dict[str, Any] = {"scopeItems": _scope_items(pinned)}
        if prior is not None:
            artifact["prior"] = prior
        answer = ctx.ask(
            "generator",
            "cas.draft",
            artifact=artifact,
            schema=DRAFT_SCHEMA,
            sources=material,
            parse=DraftOut.model_validate,
        )
        held: list[HeldIntent] = []
    else:
        answer = ctx.ask(
            "generator",
            "cas.refine",
            artifact={
                "scopeItems": _scope_items(pinned),
                "previous": _cas_artifact(load(ctx, current), current.version),
            },
            schema=DRAFT_SCHEMA,
            sources=material,
            notes=current.qualification.notes,
            parse=DraftOut.model_validate,
        )
        held = list(current.held)
    claims, problems = _claims(pinned, answer.claims)
    ids = {claim.id for claim in claims}
    coverage, more = _coverage(pinned, answer.coverage, ids)
    merges, extra = _merges(answer.merges, ids)
    kept = [
        item.model_copy(
            update={"affected_claim_ids": [cid for cid in item.affected_claim_ids if cid in ids]}
        )
        for item in held
    ]
    return Content(
        claims=claims, coverage=coverage, held=kept, merges=merges
    ), problems + more + extra


def _cited(ctx: Context, claims: list[Claim]) -> list[Source]:
    """The text each claim cites, once per distinct citation."""
    seen: set[tuple[str, tuple[int, int] | None]] = set()
    cited: list[Source] = []
    for claim in claims:
        for source in claim.sources:
            key = (source.path, source.lines)
            if key not in seen:
                seen.add(key)
                cited.append(ctx.source(source.path, source.lines))
    return cited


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


def _same(prior: Obligation, candidate: Obligation) -> bool:
    """Whether an obligation is unchanged in what it says, which keeps its version."""
    skip = {"version", "qualification"}
    return prior.model_dump(exclude=skip) == candidate.model_dump(exclude=skip)


def _obligations(
    answer: FasOut,
    content: Content,
    digests: dict[str, str],
    previous: list[Obligation],
) -> tuple[list[Obligation], dict[Ref, list[Ref]], dict[str, str], list[str]]:
    """Obligation records from the Generator's answer, versioned against the previous FAS, with the engine's checks.

    Returns the obligations, the merge map, the reasons given for claims with no obligation, and the problems found.
    """
    problems: list[str] = []
    old = {obligation.id: obligation for obligation in previous}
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
            problems.append(f"obligation {row.id} was dropped: {_reason(exc)}")
            continue
        prior = old.get(row.id)
        if prior is not None and _same(prior, candidate):
            records.append(prior)
        else:
            records.append(
                candidate.model_copy(update={"version": 1 if prior is None else prior.version + 1})
            )
    refs = {obligation.id: _ref(obligation) for obligation in records}
    merges: dict[Ref, list[Ref]] = {}
    for row in answer.merges:
        if row.prior not in old:
            problems.append(f"a merge names {row.prior}, which the previous FAS does not have")
            continue
        into = [refs[oid] for oid in row.into if oid in refs]
        if len(into) != len(row.into):
            problems.append(f"the merge of {row.prior} names obligations that do not exist")
        if into:
            merges[_ref(old[row.prior])] = into
    covered = {cid for obligation in records for cid in obligation.claim_ids}
    parents = {claim.parent for claim in content.claims if claim.parent}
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


def _store_fas(
    ctx: Context,
    cas: str,
    obligations: list[Obligation],
    merges: dict[Ref, list[Ref]],
    *,
    version: int,
    qualification: Qualification,
) -> str:
    digests = [ctx.put(obligation) for obligation in obligations]
    return ctx.put(
        FasVersion(
            version=version,
            cas=cas,
            obligations=digests,
            merges=merges,
            qualification=qualification,
            depends=[cas, *digests],
        )
    )


def derive_fas(ctx: Context) -> Status | Hold:
    """One round of the FAS loop: derive or refine the obligations from the approved CAS, then qualify them. A qualified
    FAS is handed to verification; a CAS deficiency goes to an amendment of the approved CAS."""
    head = ctx.head()
    if head.approved_cas is None:
        return Hold("The CAS is not approved, so the FAS cannot be derived")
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
    ctx.use_round()
    cited = _cited(ctx, content.claims)
    previous = [ctx.get(d, Obligation) for d in fas.obligations] if fas is not None else []
    artifact = {
        "claims": [claim_wire(claim) for claim in content.claims],
        "previous": [_obligation_wire(obligation) for obligation in previous],
    }
    refining = (
        fas is not None
        and fas.cas == head.approved_cas
        and fas.qualification.status is QualStatus.UNQUALIFIED
    )
    answer = ctx.ask(
        "generator",
        "fas.refine" if refining else "fas.derive",
        artifact=artifact,
        schema=FAS_SCHEMA,
        sources=cited,
        notes=fas.qualification.notes if refining and fas is not None else None,
        parse=FasOut.model_validate,
    )
    records, merges, reasons, problems = _obligations(answer, content, digests, previous)
    version = 1 if fas is None else fas.version + 1
    if problems:
        digest = _store_fas(
            ctx,
            head.approved_cas,
            records,
            merges,
            version=version,
            qualification=Qualification(notes="\n".join(problems)),
        )
        ctx.set_fas(digest)
        return Status.DERIVING_FAS

    cited_ids = {cid for obligation in records for cid in obligation.claim_ids}
    cited_claims = [claim for claim in content.claims if claim.id in cited_ids]
    qualified = ctx.ask(
        "discriminator",
        "fas.qualify",
        artifact={
            "obligations": [_obligation_wire(obligation) for obligation in records],
            "claims": [claim_wire(claim) for claim in cited_claims],
        },
        schema=FAS_QUALIFY_SCHEMA,
        sources=_cited(ctx, cited_claims),
        parse=FasQualifyOut.model_validate,
    )
    if qualified.verdict == "cas_deficiency":
        return _amend(ctx, pinned, content, approved, cited, qualified.deficiencies)
    if qualified.verdict == "refine":
        digest = _store_fas(
            ctx,
            head.approved_cas,
            records,
            merges,
            version=version,
            qualification=Qualification(notes=qualified.notes.strip() or FAS_FALLBACK),
        )
        ctx.set_fas(digest)
        return Status.DERIVING_FAS

    digest = _store_fas(
        ctx,
        head.approved_cas,
        records,
        merges,
        version=version,
        qualification=Qualification(status=QualStatus.QUALIFIED, notes=qualified.notes),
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
    tool = identity()
    handoff = Handoff(
        audit=ctx.audit.id,
        revision=ctx.audit.revision,
        inventory=pinned.digest,
        cas=head.approved_cas,
        fas=digest,
        tool=ToolIdentity(package_version=tool["version"], digest=tool["packageDigest"]),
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


def _amend(
    ctx: Context,
    pinned: _Pinned,
    content: Content,
    approved: CasVersion,
    cited: list[Source],
    deficiencies: list[DeficiencyOut],
) -> Status | Hold:
    """A CAS deficiency: draft an amendment of the approved CAS and judge it. A ready amendment is stored as the head,
    unqualified, so the same human approval is needed again; the approved CAS stays in force until then."""
    deficiency = [{"claimIds": row.claim_ids, "reason": row.reason} for row in deficiencies]
    answer = ctx.ask(
        "generator",
        "cas.amend",
        artifact={
            "claims": [claim_wire(claim) for claim in content.claims],
            "deficiencies": deficiency,
        },
        schema=AMEND_SCHEMA,
        sources=cited,
        parse=AmendOut.model_validate,
    )
    rows = [ClaimIn.model_validate(claim.model_dump()) for claim in content.claims]
    position = {row.id: index for index, row in enumerate(rows)}
    changed = {row.id for row in answer.claims}
    for row in answer.claims:
        if row.id in position:
            rows[position[row.id]] = row
        else:
            rows.append(row)
    claims, problems = _claims(pinned, rows)
    if not answer.claims:
        problems.append("it changes no claim")
    if problems:
        return Hold(f"The proposed CAS amendment did not qualify: {'; '.join(problems)}")
    amended_claims = [claim for claim in claims if claim.id in changed]
    judged = ctx.ask(
        "discriminator",
        "cas.amendment.judge",
        artifact={
            "deficiencies": deficiency,
            "amendment": {"claims": [claim_wire(claim) for claim in amended_claims]},
        },
        schema=AMEND_JUDGE_SCHEMA,
        sources=cited,
        parse=AmendJudgeOut.model_validate,
    )
    if judged.verdict != "ready":
        reason = judged.notes.strip() or "the Discriminator found it unjustified"
        return Hold(f"The proposed CAS amendment did not qualify: {reason}")

    amended = Content(
        claims=claims, coverage=content.coverage, held=content.held, merges=content.merges
    )
    before = [
        digest
        for claim, digest in zip(content.claims, approved.claims, strict=True)
        if claim.id in changed
    ]
    digest = _set_cas(ctx, amended, version=approved.version + 1, qualification=Qualification())
    after = set(ctx.get(digest, CasVersion).claims)
    for old in before:
        if old not in after:  # the obligations and checks that rest on a replaced claim are stale
            ctx.mark_stale(old)
    return Status.DRAFTING_CAS
