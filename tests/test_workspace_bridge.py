"""Read-only workspace views over isolated audit fixtures."""

import json
import time
from pathlib import Path

import pytest
from test_bridge_review_chat import CHILD, audit_at_approval
from test_bridge_review_chat import repo as repo
from test_bridge_review_chat import state as state

from hypertrial import colima
from hypertrial.bridge import BridgeConflict, BridgeNotFound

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


def gapped_report(state, root, revision):
    """A draft report whose three gaps are listed low, mid, core: core is cornerstone on c2, mid's obligation reaches c1 and c2,
    and low's obligation names only c2. The bridge, its audit ID, the store and the report digest."""
    from hypertrial.audit.records import CasVersion, Claim, FasVersion, Gap, Obligation, Report
    from hypertrial.audit.store import Store

    bridge, audit_id = audit_at_approval(state, root, {"cas.draft": CHILD})
    store = Store.open(state, audit_id)
    cas = store.head().cas
    claims = {store.get(digest, Claim).id: digest for digest in store.get(cas, CasVersion).claims}

    def obligation(name, claim, cornerstone):
        return store.put(
            Obligation(
                id=name,
                version=1,
                statement=f"{name} holds",
                claim_ids=[claim],
                cornerstone=cornerstone,
                evidence="behavioral",
                depends=[claims[claim]],
            )
        )

    low, mid = obligation("low", "c2", False), obligation("mid", "c1", False)
    core = obligation("core", "c2", True)
    fas = store.put(
        FasVersion(version=1, cas=cas, obligations=[low, mid, core], depends=[cas, low, mid, core])
    )
    gaps = [
        store.put(
            Gap(ref=f"{name}@1", label="inconclusive", reason=f"{name} is open", depends=[digest])
        )
        for name, digest in (("low", low), ("mid", mid), ("core", core))
    ]
    digest = store.put(
        Report(
            audit=audit_id,
            revision=revision,
            scope={"paths": [], "note": ""},
            cas=cas,
            fas=fas,
            summary="Three gaps.",
            results=[],
            findings=[],
            rejected=[],
            gaps=gaps,
            unattributed={},
            state="draft",
            depends=[cas, fas, *gaps],
        )
    )
    return bridge, audit_id, store, digest


def test_gaps_rank_cornerstone_first_then_by_the_claims_they_affect(repo, state):
    root, revision = repo
    bridge, audit_id, _, digest = gapped_report(state, root, revision)

    view = bridge.call("report.view", {"auditId": audit_id, "digest": digest})

    assert [(gap["ref"], gap["cornerstone"], gap["affected_claims"]) for gap in view["gaps"]] == [
        ("core@1", True, ["c2"]),
        ("mid@1", False, ["c1", "c2"]),
        ("low@1", False, ["c2"]),
    ]
    assert view["gaps"][0]["reason"] == "core is open"


def test_the_export_marks_cornerstone_gaps_and_counts_their_claims(repo, state):
    from hypertrial.audit import export
    from hypertrial.audit.records import Report

    root, revision = repo
    _, _, store, digest = gapped_report(state, root, revision)

    page = export.page(store, store.get(digest, Report), digest)

    assert page.count("Cornerstone · core@1") == 1 and "Cornerstone · mid" not in page
    assert page.index("core@1") < page.index("mid@1") < page.index("low@1")
    assert "Affected claims: 2 (c1, c2)" in page and "Affected claims: 1 (c2)" in page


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
        formal_coverage="none",
        concrete_coverage="none",
        limits=["Not checked"],
        applicability="implementation",
        cost={},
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
        rejected=[],
        gaps=[gap],
        unattributed={},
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
        rejected=[],
        gaps=[],
        unattributed=page["unattributed"],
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
        "replays": [],
    }


def test_evidence_opens_a_conflicting_run_and_native_run_and_refuses_any_other(repo, state):
    from hypertrial.audit.records import (
        CasVersion,
        Check,
        FasVersion,
        NativeRun,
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
    example = EXAMPLES["reportEvidence"]
    check = store.put(Check.model_validate({**example["check"], "depends": [obligation]}))
    run = {**example["run"], "revision": revision, "check": check, "depends": [check]}
    conflict = store.put(RunRecord.model_validate(run))
    unlinked = store.put(RunRecord.model_validate({**run, "image": "python:3.13"}))
    native = NativeRun(
        command=["uv", "run", "pytest"],
        revision=revision,
        image="python:3.12",
        outcome="failed",
        returncode=1,
        output="1 failed",
        seconds=0.5,
    )
    native_digest = store.put(native)
    row = ResultRow(
        obligation="o1@1",
        cornerstone=False,
        result="bug",
        evidence="behavioral",
        formal_coverage="none",
        concrete_coverage="queue",
        limits=[],
        applicability="implementation",
        cost={},
        fresh=True,
        replay=[],
        conflicts=[conflict, native_digest],
    )
    report = Report(
        audit=audit_id,
        revision=revision,
        scope={"paths": [], "note": ""},
        cas=cas_digest,
        fas=fas,
        summary="One supported bug",
        results=[row],
        findings=[],
        rejected=[],
        gaps=[],
        native=native_digest,
        unattributed={},
        state="draft",
        depends=[cas_digest, fas, conflict, native_digest],
    )
    digest = store.put(report)
    params = {"auditId": audit_id, "digest": digest}
    assert bridge.call("report.evidence", {**params, "run": conflict}) == {
        "run": run,
        "check": {**example["check"], "depends": [obligation]},
        "replays": [],
    }
    assert bridge.call("report.evidence", {**params, "run": native_digest}) == {
        "native": native.model_dump(mode="json")
    }
    with pytest.raises(BridgeNotFound):
        bridge.call("report.evidence", {**params, "run": unlinked})
    with pytest.raises(BridgeNotFound):
        bridge.call("report.replay", {**params, "run": native_digest})
    with pytest.raises(BridgeNotFound):
        bridge.call(
            "report.replay", {**params, "run": conflict}
        )  # shown as a conflict, not replayed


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
            formal_coverage="none",
            concrete_coverage="none",
            limits=["gap"],
            applicability="none",
            cost={},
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
        rejected=[],
        gaps=[gap],
        unattributed={},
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
    from hypertrial.audit.records import CasVersion, Cost, FasVersion, Gap, ResultRow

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
            if kind is CasVersion:
                return SimpleNamespace(claims=[])
            if kind is FasVersion:
                return SimpleNamespace(obligations=[])
            return Gap(ref="o1@1", label="inconclusive", reason="<gap>", depends=[])

        def replays(self):
            return []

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
            formal_coverage="none",
            concrete_coverage="bounded",
            limits=["limited"],
            applicability="implementation",
            cost={},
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
        rejected=[],
        gaps=["gap"],
        suspected=[],
        unattributed=Cost(),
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


class ReplayRunner:
    """The trusted runner's seam: a trace's one step returns `value`, or the replay stops before it. `built` says whether
    the recorded image is still built; `unreachable` is why the runner is down; `delay` slows each trace run. `image` and
    `package_digest` are the environment a run reports when they differ from the recorded one's."""

    def __init__(
        self,
        value=None,
        *,
        stopped=False,
        built=True,
        unreachable=None,
        delay=0,
        image=None,
        package_digest="9" * 64,  # the recorded example's identity
    ):
        self.value, self.stopped, self.built = value, stopped, built
        self.unreachable, self.delay = unreachable, delay
        self.image, self.package_digest = image, package_digest
        self.runs, self.prepared, self.timeouts = 0, 0, []

    def prepare_image(self, repo, revision):
        self.prepared += 1
        return "sha256:" + "1" * 64

    def trace_image_built(self, image):
        if self.unreachable:
            raise colima.RunnerError(self.unreachable, "start_runner")
        return self.built

    def run_trace(self, repo, revision, image, check, *, timeout):
        self.runs += 1
        self.timeouts.append(timeout)
        time.sleep(self.delay)
        tool = {"package_version": "1.0.0", "package_digest": self.package_digest}
        base = {
            "revision": revision,
            "image": self.image or image,
            "entry_point": check.body.entry_point,
            "limits": [],
            "tool": tool,
        }
        if self.stopped:
            return {**base, "observations": [], "unattempted": ["s1"], "outcome": "stopped"}
        observation = {
            "step": "s1",
            "observation": "empty",
            "expected": {"kind": "returns", "value": None},
            "observed": {"kind": "returns", "value": self.value},
            "sha256": None,
            "matched": self.value is None,
        }
        outcome = "passed" if self.value is None else "failed"
        return {**base, "observations": [observation], "unattempted": [], "outcome": outcome}


def linked_run(state, root, revision, *, linked=True):
    """An audit at approval with a recorded trace run, linked from a report unless `linked` is False: the bridge, the
    audit ID, the report digest and the run digest."""
    from hypertrial.audit.records import (
        CasVersion,
        Check,
        FasVersion,
        Obligation,
        Report,
        ResultRow,
        RunRecord,
    )
    from hypertrial.audit.store import Store

    page = EXAMPLES["reportView"]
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
    check = {**EXAMPLES["reportEvidence"]["check"], "depends": [obligation]}
    check_digest = store.put(Check.model_validate(check))
    # The recorded run passed its one step, as the trusted runner replays it, so an unchanged replay has no difference.
    run = {
        **EXAMPLES["reportEvidence"]["run"],
        "revision": revision,
        "check": check_digest,
        "outcome": "passed",
        "unattempted": [],
    }
    run_digest = store.put(RunRecord.model_validate({**run, "depends": [check_digest]}))
    row = {**page["results"][0], "replay": [run_digest] if linked else []}
    report = Report(
        audit=audit_id,
        revision=revision,
        scope={"paths": [], "note": ""},
        cas=cas_digest,
        fas=fas,
        summary=page["summary"],
        results=[ResultRow.model_validate(row)],
        findings=[],
        rejected=[],
        gaps=[],
        unattributed={},
        state="draft",
        depends=[cas_digest, fas, *([run_digest] if linked else [])],
    )
    bridge.runner = ReplayRunner()
    return bridge, audit_id, store.put(report), run_digest


def test_replay_of_an_unchanged_trace_matches_the_recorded_run(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    params = {"auditId": audit_id, "digest": digest, "run": run_digest}

    replay = bridge.call("report.replay", params)

    evidence = bridge.call("report.evidence", params)
    assert replay["recorded"] == evidence["run"] and replay["check"] == evidence["check"]
    assert replay["replayed"]["observations"] == replay["recorded"]["observations"]
    assert replay["replayed"]["depends"] == [replay["recorded"]["check"]]
    assert replay["differences"] == [] and replay["missing"] is None
    assert bridge.runner.runs == 1


def test_replay_shows_the_observation_that_now_differs(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    bridge.runner = ReplayRunner(value="changed")

    replay = bridge.call(
        "report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest}
    )

    outcome, difference = replay["differences"]
    assert outcome["field"] == "outcome" and outcome["recorded"] == "passed"
    assert outcome["replayed"] == "failed"
    assert difference["step"] == "s1" and difference["observation"] == "empty"
    assert difference["recorded"]["observed"]["value"] is None
    assert difference["replayed"]["observed"]["value"] == "changed"
    assert difference["replayed"]["matched"] is False
    assert replay["replayed"]["outcome"] == "failed" and replay["missing"] is None


def test_replay_shows_a_step_the_replay_did_not_attempt(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    bridge.runner = ReplayRunner(stopped=True)

    replay = bridge.call(
        "report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest}
    )

    outcome, difference = replay["differences"]
    assert outcome["field"] == "outcome" and outcome["replayed"] == "stopped"
    assert difference["step"] == "s1" and difference["replayed"] is None
    assert difference["recorded"]["matched"] is True
    assert replay["replayed"]["unattempted"] == ["s1"]


def test_a_replay_whose_outcome_differs_is_a_difference_even_when_observations_match(repo, state):
    from hypertrial.audit.records import RunOutcome, RunRecord
    from hypertrial.bridge import _differences

    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    recorded = RunRecord.model_validate(
        bridge.call("report.evidence", {"auditId": audit_id, "digest": digest, "run": run_digest})[
            "run"
        ]
    )

    rows = _differences(
        recorded.model_copy(update={"outcome": RunOutcome.ERROR}),
        recorded.model_copy(update={"outcome": RunOutcome.PASSED}),
    )

    assert rows == [
        {
            "step": None,
            "observation": None,
            "field": "outcome",
            "recorded": "error",
            "replayed": "passed",
        }
    ]


def test_replay_refuses_a_run_the_report_does_not_link(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision, linked=False)

    with pytest.raises(BridgeNotFound):
        bridge.call("report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest})
    assert bridge.runner.runs == 0


def test_replay_reports_unavailable_runner_material_as_a_gap(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    bridge.runner = ReplayRunner(unreachable="The runner VM is not running")

    replay = bridge.call(
        "report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest}
    )

    assert replay["replayed"] is None and replay["differences"] == []
    assert replay["missing"] == "The runner cannot replay this check: The runner VM is not running"


def test_replay_never_builds_an_image_and_gaps_when_the_recorded_one_is_gone(repo, state):
    from hypertrial.audit import ivl

    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    bridge.runner = ReplayRunner(built=False)

    replay = bridge.call(
        "report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest}
    )

    assert replay["replayed"] is None and replay["missing"] == ivl.IMAGE_GONE
    assert bridge.runner.prepared == 0 and bridge.runner.runs == 0


def test_replay_passes_the_replay_limit_and_gaps_a_run_that_does_not_finish(
    repo, state, monkeypatch
):
    from hypertrial.audit import ivl

    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    params = {"auditId": audit_id, "digest": digest, "run": run_digest}

    bridge.call("report.replay", params)
    assert bridge.runner.timeouts == [ivl.REPLAY_SECONDS]

    monkeypatch.setattr(ivl, "REPLAY_SECONDS", 0.05)
    bridge.runner = ReplayRunner(delay=0.1)
    replay = bridge.call("report.replay", params)
    assert replay["replayed"] is None and replay["differences"] == []
    assert replay["missing"] == "The replay did not finish in 0.05 seconds"


def test_a_changed_proof_status_is_a_row_without_a_step_before_the_outcome_row():
    from hypertrial.audit.records import PROOF_OUTCOMES, ProofResult, ProofStatus, RunRecord
    from hypertrial.bridge import _differences

    def proof(status):
        return RunRecord(
            check="a" * 64,
            revision="1" * 40,
            tool={"package_version": "1.0.0", "package_digest": "a" * 64, "checker": {"e": 1}},
            outcome=PROOF_OUTCOMES[status],
            limits=[],
            proof=ProofResult(status=status, detail="detail"),
            seconds=0.0,
            depends=["a" * 64],
        )

    rows = _differences(proof(ProofStatus.VALIDATED), proof(ProofStatus.REFUTED))
    assert rows == [
        {
            "step": None,
            "observation": None,
            "field": None,
            "recorded": "validated",
            "replayed": "refuted",
        },
        {
            "step": None,
            "observation": None,
            "field": "outcome",
            "recorded": "passed",
            "replayed": "failed",
        },
    ]
    assert _differences(proof(ProofStatus.VALIDATED), proof(ProofStatus.VALIDATED)) == []


def test_replay_records_an_image_and_tool_difference_as_rows(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    params = {"auditId": audit_id, "digest": digest, "run": run_digest}
    bridge.runner = ReplayRunner(image="sha256:" + "2" * 64, package_digest="8" * 64)

    replay = bridge.call("report.replay", params)

    image, tool = replay["differences"]
    assert image["field"] == "image" and image["recorded"] == "python:3.12"
    assert image["replayed"] == "sha256:" + "2" * 64
    assert tool["field"] == "tool.package_digest" and tool["recorded"] == "9" * 64
    assert tool["replayed"] == "8" * 64
    assert bridge.call("report.evidence", params)["replays"][0]["differences"] == [image, tool]


def test_replay_is_stored_under_its_run_and_listed_newest_last(repo, state):
    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    params = {"auditId": audit_id, "digest": digest, "run": run_digest}
    bridge.runner = ReplayRunner(unreachable="The runner VM is not running")
    first = bridge.call("report.replay", params)
    bridge.runner = ReplayRunner()
    second = bridge.call("report.replay", params)

    listed = bridge.call("report.evidence", params)["replays"]

    assert [item["digest"] for item in listed] == [first["replay"], second["replay"]]
    assert listed[0]["replayed"] is None and listed[0]["unavailable"] == first["missing"]
    assert listed[1]["unavailable"] is None and listed[1]["differences"] == []


def test_a_stored_replay_is_not_evidence_for_its_check_or_obligation(repo, state):
    from hypertrial.audit.records import RunRecord
    from hypertrial.audit.store import Store

    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    params = {"auditId": audit_id, "digest": digest, "run": run_digest}
    bridge.runner = ReplayRunner(value="changed")

    replay = bridge.call("report.replay", params)

    store = Store.open(state, audit_id)
    dependents = store.dependents()
    check = store.get(run_digest, RunRecord).check
    # The ledger reads runs from the dependents of a check and findings from those of a run; a replay is neither.
    assert replay["replay"] not in dependents.get(check, [])
    assert replay["replay"] in dependents[run_digest]
    with pytest.raises(ValueError):
        store.get(replay["replay"], RunRecord)


def test_a_replay_leaves_the_published_report_digest_unchanged(repo, state):
    from hypertrial.audit.records import Report
    from hypertrial.audit.store import Store

    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)
    store = Store.open(state, audit_id)
    draft = store.get(digest, Report)
    published = Report.model_validate(
        {
            **draft.model_dump(mode="json"),
            "state": "published",
            "frozen_digest": digest,
            "depends": [*draft.depends, digest],
        }
    )
    published_digest = store.put(published)
    store.set_head(report=published_digest)

    bridge.call("report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest})

    assert store.head().report == published_digest
    assert store.put(published) == published_digest


def test_replay_is_refused_while_a_run_holds_the_audit(repo, state):
    from hypertrial.audit import engine
    from hypertrial.audit.store import Store

    root, revision = repo
    bridge, audit_id, digest, run_digest = linked_run(state, root, revision)

    with engine.run_lock(Store.open(state, audit_id)):
        with pytest.raises(BridgeConflict):
            bridge.call("report.replay", {"auditId": audit_id, "digest": digest, "run": run_digest})
    assert bridge.runner.runs == 0
