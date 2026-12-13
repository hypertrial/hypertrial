"""Read-only workspace views over isolated audit fixtures."""

import json
from pathlib import Path

import pytest
from test_bridge_review_chat import audit_at_approval
from test_bridge_review_chat import repo as repo
from test_bridge_review_chat import state as state

from hypertrial.bridge import BridgeNotFound

EXAMPLES = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v3.json").read_text())[
    "examples"
]


def test_source_is_pinned_cited_and_range_bounded(repo, state):
    root, revision = repo
    bridge, audit_id = audit_at_approval(state, root)
    digest = bridge.call("audit.get", {"auditId": audit_id})["head"]["cas"]
    params = {"auditId": audit_id, "digest": digest, "path": "src/queue.py", "first": 1, "last": 2}
    (root / "src" / "queue.py").write_text("changed in the working tree\n")
    excerpt = bridge.call("source.excerpt", params)
    assert excerpt == {**EXAMPLES["sourceExcerpt"], "revision": revision}
    with pytest.raises(BridgeNotFound):
        bridge.call("source.excerpt", {**params, "path": "other.py"})
    with pytest.raises(ValueError):
        bridge.call("source.excerpt", {**params, "last": 201})


def test_history_progress_and_edit_marker(repo, state):
    root, _ = repo
    bridge, audit_id = audit_at_approval(state, root)
    detail = bridge.call("audit.get", {"auditId": audit_id})
    digest = detail["head"]["cas"]
    history = bridge.call("cas.history", {"auditId": audit_id})
    assert set(history) == set(EXAMPLES["casHistory"])
    assert {**EXAMPLES["casHistory"]["versions"][0], "digest": digest} in history["versions"]
    assert bridge.call("audit.progress", {"auditId": audit_id}) == EXAMPLES["auditProgress"]
    bridge.call("cas.edit", {"auditId": audit_id, "baseDigest": digest, "edits": []})
    assert bridge.call("audit.get", {"auditId": audit_id})["needsRecheck"] is True
    assert bridge.call("audit.list", {})["audits"][0]["needsRecheck"] is True


def test_report_pages_and_rejects_unlinked_evidence(repo, state):
    from hypertrial.audit.records import (
        CasVersion,
        Check,
        FasVersion,
        Gap,
        Obligation,
        Report,
        ResultRow,
        RunRecord,
    )
    from hypertrial.audit.store import Store

    root, revision = repo
    bridge, audit_id = audit_at_approval(state, root)
    store = Store.open(state, audit_id)
    cas_digest = store.head().cas
    claim = store.get(cas_digest, CasVersion).claims[0]
    obligation = store.put(
        Obligation(
            id="o1",
            version=1,
            statement="Queue order",
            claim_ids=["c1"],
            cornerstone=False,
            evidence="behavioral",
            depends=[claim],
        )
    )
    fas = store.put(
        FasVersion(
            version=1, cas=cas_digest, obligations=[obligation], depends=[cas_digest, obligation]
        )
    )
    gap = store.put(
        Gap(ref="o1@1", label="inconclusive", reason="No evidence", depends=[obligation])
    )
    result = ResultRow(
        obligation="o1@1",
        cornerstone=False,
        result="gap",
        evidence="behavioral",
        coverage="",
        limits="Not checked",
        applicability="implementation",
    )
    report = Report(
        audit=audit_id,
        revision=revision,
        scope={"paths": [], "note": ""},
        cas=cas_digest,
        fas=fas,
        summary="No supported bugs",
        results=[result],
        findings=[],
        gaps=[gap],
        state="draft",
        depends=[cas_digest, fas, gap],
    )
    digest = store.put(report)
    first = bridge.call("report.view", {"auditId": audit_id, "digest": digest, "limit": 1})
    assert first["total"] == 2 and first["next"] == 1
    assert first["obligations"][0]["digest"] == obligation
    second = bridge.call("report.view", {"auditId": audit_id, "digest": digest, "offset": 1})
    assert second["gaps"][0]["digest"] == gap and second["next"] is None
    with pytest.raises(BridgeNotFound):
        bridge.call("report.evidence", {"auditId": audit_id, "digest": digest, "run": "0" * 64})

    # The same example must survive a real store round trip and Duke's strict wire schemas.
    example = EXAMPLES["reportEvidence"]
    check = {**example["check"], "depends": [obligation]}
    check_digest = store.put(Check.model_validate(check))
    run = {**example["run"], "revision": revision, "check": check_digest, "depends": [check_digest]}
    run_digest = store.put(RunRecord.model_validate(run))
    params = {"auditId": audit_id, "digest": digest, "run": run_digest}
    with pytest.raises(BridgeNotFound):
        bridge.call("report.evidence", params)  # Exists in this audit, but not in this report.
    page = EXAMPLES["reportView"]
    row = {**page["results"][0], "replay": [run_digest]}
    linked = Report(
        audit=audit_id,
        revision=revision,
        scope=report.scope,
        cas=cas_digest,
        fas=fas,
        summary=page["summary"],
        results=[ResultRow.model_validate(row)],
        findings=[],
        gaps=[],
        state="draft",
        depends=[cas_digest, fas, run_digest],
    )
    linked_digest = store.put(linked)
    assert bridge.call("report.view", {"auditId": audit_id, "digest": linked_digest}) == {
        **page,
        "digest": linked_digest,
        "revision": revision,
        "cas": cas_digest,
        "fas": fas,
        "results": [row],
        "obligations": [{**page["obligations"][0], "digest": obligation, "depends": [claim]}],
    }
    assert bridge.call("report.evidence", {**params, "digest": linked_digest}) == {
        "run": run,
        "check": check,
    }


def test_replaced_obligation_is_resolved_and_progress_tracks_current_inputs(repo, state):
    from hypertrial.audit.records import CasVersion, FasVersion, Gap, Obligation, Report, ResultRow
    from hypertrial.audit.store import Store

    root, revision = repo
    bridge, audit_id = audit_at_approval(state, root)
    store = Store.open(state, audit_id)
    cas_digest = store.head().cas
    claim = store.get(cas_digest, CasVersion).claims[0]

    def obligation(name):
        return store.put(
            Obligation(
                id=name,
                version=1,
                statement=name,
                claim_ids=["c1"],
                cornerstone=False,
                evidence="behavioral",
                depends=[claim],
            )
        )

    current, stale, replaced = obligation("current"), obligation("stale"), obligation("replaced")
    fas = store.put(
        FasVersion(
            version=1,
            cas=cas_digest,
            obligations=[current, stale],
            depends=[cas_digest, current, stale],
        )
    )
    gap = store.put(
        Gap(ref="replaced@1", label="inconclusive", reason="Replaced", depends=[replaced])
    )

    def row(ref, fresh):
        return ResultRow(
            obligation=ref,
            cornerstone=False,
            result="gap",
            evidence="behavioral",
            coverage="none",
            limits="gap",
            applicability="none",
            fresh=fresh,
        )

    report = Report(
        audit=audit_id,
        revision=revision,
        scope={"paths": [], "note": ""},
        cas=cas_digest,
        fas=fas,
        summary="Gaps",
        results=[row("current@1", True), row("stale@1", False), row("replaced@1", False)],
        findings=[],
        gaps=[gap],
        state="draft",
        depends=[cas_digest, fas, gap],
    )
    digest = store.put(report)
    store.set_head(fas=fas, report=digest)
    view = bridge.call("report.view", {"auditId": audit_id, "digest": digest})
    assert {item["digest"] for item in view["obligations"]} == {current, stale, replaced}
    assert view["missing"] == []
    assert bridge.call("audit.progress", {"auditId": audit_id})["settled"] == 1
    # A missing historical record is surfaced instead of silently omitting the row's obligation.
    (store.path / "records" / f"{replaced}.json").unlink()
    view = bridge.call("report.view", {"auditId": audit_id, "digest": digest})
    assert replaced in view["missing"] and "obligation:replaced@1" in view["missing"]
    new_cas = store.put(store.get(cas_digest, CasVersion).model_copy(update={"version": 2}))
    store.set_head(cas=new_cas)
    progress = bridge.call("audit.progress", {"auditId": audit_id})
    assert progress["settled"] is None and progress["obligations"] is None
    store.set_head(cas=cas_digest)
    store.mark_stale(cas_digest)
    progress = bridge.call("audit.progress", {"auditId": audit_id})
    assert progress["settled"] is None and progress["obligations"] is None


def test_offline_export_summarizes_outcomes_and_escapes_evidence():
    from types import SimpleNamespace

    from hypertrial.audit.export import page
    from hypertrial.audit.records import Gap, ResultRow

    run = {
        "check": "check",
        "revision": "pinned",
        "outcome": "failed",
        "observations": [
            {"step": "other", "observation": "different", "matched": False},
            {
                "step": "one",
                "observation": "obs",
                "matched": False,
                "expected": {"kind": "returns", "value": "<expected>"},
                "observed": {"kind": "returns", "value": "<script>alert(1)</script>"},
            },
        ],
        "unattempted": ["step-two"],
        "tool": {"package_version": "test"},
    }

    class Records:
        def get(self, name, kind):
            return Gap(ref="o1@1", label="inconclusive", reason="<gap>", depends=[])

        def read_json(self, name):
            steps = [
                {"id": "other", "expect": {"obligations": ["o2@1"]}},
                {"id": "one", "expect": {"obligations": ["o1@1"]}},
            ]
            check = {"kind": "trace", "body": {"entry_point": "<trace>", "steps": steps}}
            return {"a" * 64: run, "check": check}[name]

    def row(ref, result, fresh, replay=()):
        return ResultRow(
            obligation=ref,
            cornerstone=False,
            result=result,
            evidence="behavioral",
            coverage="bounded",
            limits="limited",
            applicability="implementation",
            fresh=fresh,
            replay=list(replay),
        )

    report = SimpleNamespace(
        audit="audit",
        revision="rev",
        scope=SimpleNamespace(paths=[]),
        summary="Summary <unsafe>",
        cas="cas",
        fas="fas",
        findings=[],
        gaps=["gap"],
        results=[row("o1@1", "bug", True, ["a" * 64]), row("o2@1", "gap", False)],
    )
    document = page(Records(), report, "digest")
    assert "<strong>1</strong> Supported bugs" in document
    assert "<strong>1</strong> Historical or stale results" in document
    assert "Separate gap records" in document and "Recorded mismatches" in document
    assert (
        "Step one, observation obs" in document
        and "Step other, observation different" not in document
    )
    assert "Expected" in document and "Observed" in document and "step-two" in document
    assert "Complete run record and tool provenance" in document and "&lt;trace&gt;" in document
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in document and "<script" not in document
    assert "&lt;gap&gt;" in document and "<link" not in document and "src=" not in document
    assert "<details>" in document and "viewport" in document
