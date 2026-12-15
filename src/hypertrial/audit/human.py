"""The human gates on an audit: an edit of the head CAS, the approval the FAS derivation rests on, and the review that publishes
the report.

A decision is taken in two steps. prepare checks the conditions and returns a single-use token; commit checks them again
under the audit's run lock, journals the decision once, and moves the audit on: an approval moves it to deriving its FAS,
a review completion publishes the draft report and exports it. A refusal is a Refused, which names its wire code. A
refused commit returns its token to pending, unless the journal may already hold the decision.
"""

from collections import Counter
from datetime import datetime
from pathlib import Path
from typing import Any

from .. import decision_store, decisions
from ..canonical import digest as sha256
from ..canonical import json_bytes
from . import cas, engine, export
from .ledger import ref_of
from .records import (
    Audit,
    AuditStatus,
    CasVersion,
    CoverageStatus,
    FasVersion,
    Finding,
    HoldAction,
    Inventory,
    Obligation,
    Qualification,
    QualStatus,
    Report,
    ReportState,
    ResultKind,
)
from .store import Store

APPROVAL = "cas.approval"
APPROVE = "approve"
REVIEW = "review.complete"
COMPLETE = "complete"
ACTOR = "duke_local_operator"  # the actor the bridge journals: the person who acts in Duke
# A held audit may be edited at any point it could resume from: a CAS that is not yet approved, or a CAS whose
# amendment was judged unqualified, which resuming would only ask again.
RESUMABLE_EDITS = frozenset(
    {AuditStatus.DRAFTING_CAS, AuditStatus.AWAITING_CAS_APPROVAL, AuditStatus.DERIVING_FAS}
)


class Refused(ValueError):
    """A request the audit's state does not allow. code is the wire error code."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code


def _with_status(audit: Audit, status: AuditStatus) -> Audit:
    return Audit.model_validate(
        {
            **audit.model_dump(),
            "status": status,
            "hold_reason": None,
            "hold_action": None,
            "resume_from": None,
        }
    )


def _editable(audit: Audit) -> bool:
    # Drafting with no run in progress (the caller holds the run lock) is a person's edit awaiting its check: more
    # edits may follow before the next run qualifies them together.
    if audit.status in (AuditStatus.AWAITING_CAS_APPROVAL, AuditStatus.DRAFTING_CAS):
        return True
    stopped = audit.status in (AuditStatus.HELD, AuditStatus.INTERRUPTED)
    # A hold that says the specification must change is the one a person edits; so is one from a resumable point.
    return stopped and (
        audit.resume_from in RESUMABLE_EDITS or audit.hold_action is HoldAction.EDIT_SPECIFICATION
    )


def citable(store: Store, audit: Audit) -> cas.Citable:
    """What the CAS may cite at the audit's pinned revision."""
    meter = engine.read_meter(store)
    if meter.inventory is None:
        raise ValueError("the inventory is not pinned")
    inventory = store.get(meter.inventory, Inventory)
    return cas.Citable(
        known=frozenset(item.path for item in inventory.items),
        in_scope=frozenset(item.path for item in engine.in_scope(inventory, audit.scope.paths)),
        lines=lambda path: cas.line_count(engine.pinned_text(audit, path)),
    )


def edit_cas(store: Store, base: str, raw_edits: object) -> str:
    """Apply a person's edits to the head CAS version and return the new version's digest.

    The new version is unqualified and carries no notes, so the next run qualifies it as it stands and it must be approved
    again. Refused as a conflict unless base is the head and the audit is neither running nor past its CAS approval.
    """
    with engine.run_lock(store):
        head = store.head()
        audit = store.get(head.audit, Audit)
        if head.cas is None or base != head.cas:
            raise Refused("conflict", "The CAS changed since it was read; read it again")
        if not _editable(audit):
            raise Refused(
                "conflict",
                "The specification can be edited only before its approval, while no run is in progress",
            )
        current = store.get(head.cas, CasVersion)
        try:
            content = cas.apply_edits(
                cas.load(store, current),
                cas.EDITS.validate_python(raw_edits),
                citable(store, audit),
            )
        except ValueError as exc:
            raise Refused("invalid_request", cas.reason(exc)) from exc
        digest = cas.save(
            store.put,
            content,
            version=current.version + 1,
            qualification=Qualification(),
        )
        moved = store.put(_with_status(audit, AuditStatus.DRAFTING_CAS))
        store.set_head(audit=moved, cas=digest)
        store.record_event("cas.edit", digest, f"CAS version {current.version + 1}")
    return digest


def _check_approval(store: Store, digest: str) -> Audit:
    """The conditions an approval rests on, checked against the head at the time."""
    head = store.head()
    audit = store.get(head.audit, Audit)
    if digest != head.cas:
        raise Refused("stale", "The digest is not the CAS version at head; read the CAS again")
    if store.get(digest, CasVersion).qualification.status is not QualStatus.QUALIFIED:
        raise Refused("conflict", "The CAS version is not qualified yet")
    if digest in store.stale():
        raise Refused("stale", "The CAS version is stale; it rests on claims that changed")
    if audit.status is not AuditStatus.AWAITING_CAS_APPROVAL:
        raise Refused("conflict", "The audit is not awaiting CAS approval")
    return audit


def _check_review(store: Store, digest: str) -> Audit:
    """The conditions a review completion rests on: the draft at head, awaiting review, with nothing it depends on stale.
    A finding of an obligation the FAS replaced is the one stale digest it may depend on: the report shows it as stale."""
    head = store.head()
    audit = store.get(head.audit, Audit)
    if digest != head.report:
        raise Refused("stale", "The digest is not the report at head; read the report again")
    report = store.get(digest, Report)
    if report.state is not ReportState.DRAFT:
        raise Refused("stale", "The report is already published")
    if audit.status is not AuditStatus.AWAITING_REVIEW:
        raise Refused("conflict", "The audit is not awaiting review")
    stale = store.stale()
    fas = store.get(report.fas, FasVersion)
    current = {ref_of(store.get(d, Obligation)) for d in fas.obligations}
    replaced = {
        name for name in report.findings if store.get(name, Finding).obligation not in current
    }
    if digest in stale or (set(report.depends) & stale) - replaced:
        raise Refused("stale", "The report rests on results that changed; verify the audit again")
    return audit


def _summary(store: Store, digest: str) -> dict[str, Any]:
    version = store.get(digest, CasVersion)
    content = cas.load(store, version)
    counts: Counter[CoverageStatus] = Counter(cover.status for cover in content.coverage.values())
    return {
        "version": version.version,
        "digest": digest,
        "claims": len(content.claims),
        "heldItems": sum(1 for item in content.held if item.resolution is None),
        "materialHeldItems": sum(
            1 for item in content.held if item.resolution is None and item.material
        ),
        "coverage": {
            "mapped": counts[CoverageStatus.MAPPED],
            "unresolved": counts[CoverageStatus.UNRESOLVED],
            "outOfScope": counts[CoverageStatus.OUT_OF_SCOPE],
        },
    }


def _review_summary(store: Store, audit: Audit, digest: str) -> dict[str, Any]:
    report = store.get(digest, Report)
    kinds = Counter(row.result for row in report.results)
    return {
        "digest": digest,
        "revision": audit.revision,
        "scope": audit.scope.model_dump(mode="json"),
        "supportedBugs": kinds[ResultKind.BUG],
        "establishedResults": kinds[ResultKind.ESTABLISHED],
        "modelResultsWithGaps": kinds[ResultKind.MODEL_RESULT_WITH_GAP],
        "gaps": len(report.gaps),
        "stale": sum(1 for row in report.results if not row.fresh),
    }


def prepare_decision(
    state: Path, store: Store, kind: str, digest: str
) -> tuple[str, datetime, dict[str, Any]]:
    """Check that the head can take the decision and store a single-use token for it.

    Return the token, when it expires, and the summary the person reviews. The run lock is held while the conditions are
    checked; commit checks them again under the lock, so a change in between refuses the commit.
    """
    if kind not in (APPROVAL, REVIEW):
        raise Refused("invalid_request", f"Unsupported decision kind: {kind}")
    with engine.run_lock(store):
        if kind == APPROVAL:
            audit = _check_approval(store, digest)
            summary = _summary(store, digest) | {
                "revision": audit.revision,
                "scope": audit.scope.model_dump(mode="json"),
                "leftOut": sorted(
                    path for path in citable(store, audit).in_scope if cas.is_lock(path)
                ),
            }
        else:
            audit = _check_review(store, digest)
            summary = _review_summary(store, audit, digest)
    token, expires = decision_store.prepare(
        state, {"auditId": audit.id, "kind": kind, "digest": digest}
    )
    return token, expires, summary


def commit_decision(state: Path, token: str, request_id: str) -> str:
    """Journal the decision a token prepared and move its audit on. Return the audit's ID.

    The journal is written once: when it already holds this decision, the commit only moves the audit. Any refusal before
    the journal is written returns the token to pending; an unknown write outcome keeps it claimed, as the journal says.
    """
    decisions.check_request_id(request_id)
    record, claimed = decision_store.claim(state, token)
    kind, digest = record["kind"], record["digest"]
    store = Store.open(state, record["auditId"])
    try:
        with engine.run_lock(store):
            review = kind == REVIEW
            audit = _check_review(store, digest) if review else _check_approval(store, digest)
            subject = {"auditId": audit.id, "digest": digest}
            with decision_store.locked(state):
                if not engine.JournalApprovals(state, audit.id).has_approval(kind, digest):
                    decision_store.append(
                        state,
                        kind=kind,
                        subject=subject,
                        subject_digest=sha256(json_bytes(subject)),
                        choice=COMPLETE if review else APPROVE,
                        request_id=request_id,
                        actor=ACTOR,
                    )
            if review:
                _publish(state, store, audit, digest)
            else:
                _approve(store, audit, digest)
    except decisions.DecisionError as exc:
        if exc.code != "internal":
            decision_store.release(claimed)
        raise
    except Exception:
        decision_store.release(claimed)
        raise
    decision_store.discard(claimed)
    return audit.id


def _publish(state: Path, store: Store, audit: Audit, draft: str) -> None:
    """Freeze the draft as the published report, export its files, then move the audit to published, under the run lock
    after the review decision is journaled. The files come before the head moves, so a published head always has its
    files; a commit that stops before the head moves is committed again, with the same decision."""
    report = store.get(draft, Report)
    published = store.put(
        Report.model_validate(
            {
                **report.model_dump(),
                "state": ReportState.PUBLISHED,
                "frozen_digest": draft,
                "depends": [*report.depends, draft],
            }
        )
    )
    export.write(state, store, audit.id, store.get(published, Report), published)
    moved = store.put(_with_status(audit, AuditStatus.PUBLISHED))
    store.set_head(audit=moved, report=published)
    store.record_event("published", published, REVIEW)
    refusal = engine.publish_refusal(store, engine.JournalApprovals(state, audit.id))
    if (
        refusal is not None
    ):  # the journal was just written, so the gate can only refuse if the store is inconsistent
        raise RuntimeError(refusal)


def _approve(store: Store, audit: Audit, digest: str) -> None:
    """Move the audit to deriving its FAS under the approved CAS digest, under the run lock with the journal check.

    Claims the previously approved CAS had and the new one drops are stale from now on. Until this approval they are in
    force, so they are not marked earlier: the approved CAS and its FAS keep their freshness while they are in force.
    """
    head = store.head()
    if head.approved_cas is not None and head.approved_cas != digest:
        kept = set(store.get(digest, CasVersion).claims)
        for old in store.get(head.approved_cas, CasVersion).claims:
            if old not in kept:
                store.mark_stale(old)
    moved = store.put(_with_status(audit, AuditStatus.DERIVING_FAS))
    store.set_head(audit=moved, approved_cas=digest)
    store.record_event("approved", digest, APPROVAL)
