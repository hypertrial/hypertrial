"""The human review that publishes the draft report: prepare and commit, the publish gate, the export, and immutability."""

import json
import stat

import pytest
from helpers import commit
from test_ivl import (
    BACKLOG,
    BACKLOG_CHECK,
    BUDGET,
    CAS_QUALIFIED,
    DRAFT,
    DROPPED,
    QUEUE_PATH,
    REJECTS,
    SHORT,
    TIE,
    Z3,
    Answering,
    FakeRunner,
    draft_now,
    drive,
    drop_obligation,
    finding_for,
    make_repo,
    move_audit,
    new_store,
    proposal,
    replace_obligation,
    run_engine,
    script,
    stored,
    worked_round,
)

from hypertrial.audit import engine, export, human
from hypertrial.audit.engine import AuditBusy
from hypertrial.audit.human import Refused
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    CasVersion,
    Finding,
    FindingState,
    Gap,
    HeldKind,
    Report,
    ReportState,
    ResultKind,
    RunRecord,
)
from hypertrial.audit.store import Store
from hypertrial.bridge import Bridge, BridgeConflict

SUMMARY_KEYS = {
    "digest",
    "revision",
    "scope",
    "supportedBugs",
    "establishedResults",
    "modelResultsWithGaps",
    "gaps",
    "stale",
}


@pytest.fixture
def repo(tmp_path):
    return make_repo(tmp_path)


def reviewable(tmp_path, root, revision, **overrides):
    store = new_store(tmp_path, root, revision)
    audit = drive(store, Answering(script(**overrides)), FakeRunner())
    assert audit.status is AuditStatus.AWAITING_REVIEW
    return store


def state_of(store):
    return store.path.parent.parent


def test_completing_the_review_publishes_the_draft_and_exports_it(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    draft = store.head().report

    token, _, summary = human.prepare_decision(state, store, "review.complete", draft)
    assert set(summary) == SUMMARY_KEYS and summary["digest"] == draft
    assert summary["supportedBugs"] == 0 and summary["establishedResults"] == 3
    audit_id = human.commit_decision(state, token, "review-1")

    head = store.head()
    assert audit_id == store.get(head.audit, Audit).id
    assert store.get(head.audit, Audit).status is AuditStatus.PUBLISHED
    published = store.get(head.report, Report)
    assert published.state is ReportState.PUBLISHED and published.frozen_digest == draft
    folder = state / "reports" / audit_id
    for name in ("report.html", "report.json"):
        assert stat.S_IMODE((folder / name).stat().st_mode) == 0o600
    document = json.loads((folder / "report.json").read_text())
    published_entry = document["records"][document["report"]]
    assert published_entry["kind"] == "Report" and published_entry["record"]["state"] == "published"
    assert draft in document["records"]
    assert "<h2>Rejected findings</h2><p>None.</p>" in (folder / "report.html").read_text()

    detail = Bridge(state).call("audit.get", {"auditId": audit_id})
    assert detail["report"] == {
        "digest": head.report,
        "state": "published",
        "htmlPath": str(folder / "report.html"),
    }


def _stop_at(monkeypatch, owner, name):
    def interrupted(*args, **kwargs):
        raise OSError(f"stopped in {name}")

    monkeypatch.setattr(owner, name, interrupted)


def test_a_publish_that_stops_while_exporting_leaves_the_head_unpublished_and_commits_again(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    draft = store.head().report
    token, _, _ = human.prepare_decision(state, store, "review.complete", draft)
    _stop_at(monkeypatch, human.export, "write")

    with pytest.raises(OSError):
        human.commit_decision(state, token, "review-1")
    audit_id = store.get(store.head().audit, Audit).id
    assert store.get(store.head().audit, Audit).status is AuditStatus.AWAITING_REVIEW
    assert store.head().report == draft
    assert not (state / "reports" / audit_id / "report.json").exists()

    monkeypatch.undo()
    assert human.commit_decision(state, token, "review-1") == audit_id
    assert store.get(store.head().audit, Audit).status is AuditStatus.PUBLISHED
    assert (state / "reports" / audit_id / "report.json").exists()


def test_a_publish_killed_after_its_files_are_written_commits_again_without_a_second_publish(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    draft = store.head().report
    token, _, _ = human.prepare_decision(state, store, "review.complete", draft)
    _stop_at(monkeypatch, Store, "set_head")

    with pytest.raises(OSError):
        human.commit_decision(state, token, "review-1")
    audit_id = store.get(store.head().audit, Audit).id
    assert store.get(store.head().audit, Audit).status is AuditStatus.AWAITING_REVIEW
    assert (state / "reports" / audit_id / "report.json").exists()

    monkeypatch.undo()
    assert human.commit_decision(state, token, "review-1") == audit_id
    head = store.head()
    assert store.get(head.audit, Audit).status is AuditStatus.PUBLISHED
    assert store.get(head.report, Report).frozen_digest == draft


def test_the_export_is_self_contained_and_escapes_text_an_agent_wrote(repo, tmp_path):
    root, revision = repo

    def markup(material):
        answer = finding_for(material)
        answer["statement"] = "<script>alert(1)</script> " + answer["statement"]
        return answer

    store = reviewable(tmp_path, root, revision, **{"findings.propose": markup})
    state = state_of(store)
    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")

    page = (state / "reports" / audit_id / "report.html").read_text()
    assert "<script" not in page and "<link" not in page and "src=" not in page
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in page


def test_a_published_report_is_immutable_and_a_second_review_is_refused(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    draft = store.head().report
    token, _, _ = human.prepare_decision(state, store, "review.complete", draft)
    human.commit_decision(state, token, "review-1")
    published = store.head().report

    for digest in (draft, published):
        with pytest.raises(Refused) as refused:
            human.prepare_decision(state, store, "review.complete", digest)
        assert refused.value.code == "stale"


def test_a_stale_report_cannot_be_completed(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    store.mark_stale(store.head().fas)  # the report depends on the FAS

    with pytest.raises(Refused, match="rests on results that changed") as refused:
        human.prepare_decision(state_of(store), store, "review.complete", store.head().report)
    assert refused.value.code == "stale"


def test_a_review_completes_when_a_cas_amendment_replaced_a_corroborated_obligation(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    # The bound's checks test no other obligation, so only its own finding goes stale.
    replace_obligation(store, "queue.bound")
    assert store.stale() & set(store.get(store.head().report, Report).depends)

    token, _, _ = human.prepare_decision(
        state_of(store), store, "review.complete", store.head().report
    )
    human.commit_decision(state_of(store), token, "review-1")

    assert store.get(store.head().report, Report).state is ReportState.PUBLISHED


def test_a_replaced_obligation_re_verifies_the_obligation_that_shared_its_check(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script()), FakeRunner(defects={"d": DROPPED}))
    drop_obligation(store, "queue.rejects-when-full")  # its worked-example check also tests backlog
    move_audit(store, AuditStatus.VERIFYING)

    backend = Answering(script(**{"checks.propose": [proposal(BACKLOG_CHECK)]}))
    audit = run_engine(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    draft = store.get(store.head().report, Report)
    backlog_row = next(row for row in draft.results if row.obligation == BACKLOG)
    assert backlog_row.result is ResultKind.ESTABLISHED and backlog_row.fresh
    replaced = [d for d in draft.findings if store.get(d, Finding).obligation == REJECTS]
    assert replaced and (set(draft.depends) & store.stale()) <= set(replaced)

    token, _, _ = human.prepare_decision(
        state_of(store), store, "review.complete", store.head().report
    )
    human.commit_decision(state_of(store), token, "review-1")
    assert store.get(store.head().report, Report).state is ReportState.PUBLISHED


def test_a_stale_finding_on_a_current_obligation_still_refuses_the_review(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    finding = next(item for item in stored(store, Finding) if item.obligation == BACKLOG)
    store.mark_stale(finding.runs[0])  # the finding rests on a run that changed
    draft_now(store)

    with pytest.raises(Refused) as refused:
        human.prepare_decision(state_of(store), store, "review.complete", store.head().report)
    assert refused.value.code == "stale"


def test_a_run_in_progress_refuses_the_review(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    with engine.run_lock(store), pytest.raises(AuditBusy):
        human.prepare_decision(state_of(store), store, "review.complete", store.head().report)


def test_the_publish_gate_accepts_only_a_published_report_whose_review_is_recorded(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    approvals = engine.JournalApprovals(state, store.path.name)
    assert (
        engine.publish_refusal(store, approvals)
        == "Cannot publish: there is no published report at head"
    )

    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    human.commit_decision(state, token, "review-1")
    assert engine.publish_refusal(store, approvals) is None

    class NoReview:
        def has_approval(self, kind, digest):
            return False

    assert engine.publish_refusal(store, NoReview()) == "Cannot publish: the review is not complete"


def test_the_html_path_is_reported_only_while_the_page_exists(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")
    page = state / "reports" / audit_id / "report.html"
    assert Bridge(state).call("audit.get", {"auditId": audit_id})["report"]["htmlPath"] == str(page)

    page.unlink()

    assert "htmlPath" not in Bridge(state).call("audit.get", {"auditId": audit_id})["report"]


def test_a_published_audit_is_summarised_with_its_counts_and_its_page_and_is_not_deletable(
    repo, tmp_path
):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    state = state_of(store)
    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")
    bridge = Bridge(state)

    [summary] = bridge.call("audit.list", {})["audits"]

    assert summary["id"] == audit_id and summary["stoppedByUser"] is False
    rows = store.get(store.head().report, Report).results
    kinds = {
        "bugs": ResultKind.BUG,
        "established": ResultKind.ESTABLISHED,
        "modelResults": ResultKind.MODEL_RESULT_WITH_GAP,
        "gaps": ResultKind.GAP,
    }
    assert set(summary["counts"]) == set(kinds)
    for key, kind in kinds.items():
        assert summary["counts"][key] == sum(row.result is kind for row in rows), key
    assert summary["counts"]["established"] == 3
    assert summary["htmlPath"] == str(state / "reports" / audit_id / "report.html")
    with pytest.raises(BridgeConflict, match="published audit cannot be deleted"):
        bridge.call("audit.delete", {"auditId": audit_id})
    assert bridge.call("audit.get", {"auditId": audit_id})["id"] == audit_id


def rejected_store(tmp_path, root, revision, **answers):
    """An audit whose second reviews reject every finding in both rounds: the contradicted obligation ends as a gap, and the
    draft keeps the rejected findings with their reasons."""
    store = new_store(tmp_path, root, revision)
    reject = {"verdict": "rejected", "notes": "the witness is a test artifact"}
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "findings.corroborate": reject,
                "findings.confirm": reject,
                **answers,
            }
        )
    )
    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "deq1"}))
    assert audit.status is AuditStatus.AWAITING_REVIEW, audit.hold_reason
    return store


def test_a_smallest_reproduction_is_linked_from_the_report_and_replays(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]})),
        FakeRunner(defects={"d": DROPPED}),
    )
    (finding,) = [f for f in stored(store, Finding) if f.reduced]
    audit_id = store.get(store.head().audit, Audit).id
    bridge = Bridge(state_of(store))
    bridge.runner = FakeRunner(defects={"d": DROPPED})

    replay = bridge.call(
        "report.replay",
        {"auditId": audit_id, "digest": store.head().report, "run": finding.reduced},
    )

    assert replay["recorded"]["check"] == store.get(finding.reduced, RunRecord).check
    assert [step["id"] for step in replay["check"]["body"]["steps"]] == ["mk", "d"]
    assert (
        replay["replayed"] is not None and replay["differences"] == [] and replay["missing"] is None
    )


def test_the_export_names_the_smallest_reproduction_and_its_step_counts(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]})),
        FakeRunner(defects={"d": DROPPED}),
    )
    digest = store.head().report
    page = export.page(store, store.get(digest, Report), digest)

    (finding,) = [f for f in stored(store, Finding) if f.reduced]
    assert "Smallest reproduction run" in page and finding.reduced in page
    assert "2 of 4 steps" in page


def test_a_rejected_finding_is_kept_in_the_draft_and_survives_publication(repo, tmp_path):
    root, revision = repo
    store = rejected_store(tmp_path, root, revision)
    state = state_of(store)
    draft = store.get(store.head().report, Report)
    rejected = {digest: store.get(digest, Finding) for digest in draft.rejected}
    assert rejected and set(draft.rejected) <= set(draft.depends)
    assert all(item.state is FindingState.REJECTED for item in rejected.values())
    assert REJECTS in {item.obligation for item in rejected.values()}

    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")

    assert store.get(store.head().report, Report).rejected == draft.rejected
    document = json.loads((state / "reports" / audit_id / "report.json").read_text())
    for digest, item in rejected.items():
        assert digest in document["records"]
        assert (
            document["records"][digest]["record"]["critiques"][-1]["notes"]
            == "the witness is a test artifact"
        )
        assert all(run in document["records"] for run in item.runs)
    page = (state / "reports" / audit_id / "report.html").read_text()
    assert "<h2>Rejected findings</h2>" in page and "the witness is a test artifact" in page
    assert "blind review, assessed contradicts" in page
    view = Bridge(state).call("report.view", {"auditId": audit_id, "digest": store.head().report})
    assert [item["digest"] for item in view["rejected"]] == draft.rejected
    assert all(item["critiques"] for item in view["rejected"])


QUESTION = "The README says a full queue rejects an entry, while enqueue drops it."


ADR = "docs/decisions/0001-full-queue.md"


def disagreeing(root, *, adr=None, code="b"):
    """The repository with a README that differs from the code, and the answers that hold the difference as a disagreement.

    The README takes side a and the code takes side `code`. With `adr`, a decision record that also states the requirement
    is a third source of the disagreement, on side `adr`.
    """
    (root / "README.md").write_text("A full queue rejects an entry with QueueFull.\n")
    sources = [
        {"path": "README.md", "lines": [1, 1], "side": "a"},
        {"path": QUEUE_PATH, "lines": [6, 8], "side": code},
    ]
    coverage = [*DRAFT["coverage"], {"path": "README.md", "claimIds": ["c1"]}]
    if adr is not None:
        (root / ADR).parent.mkdir(parents=True, exist_ok=True)
        (root / ADR).write_text("A full queue drops the oldest entry.\n")
        sources.append({"path": ADR, "lines": [1, 1], "side": adr})
        coverage.append({"path": ADR, "claimIds": ["c1"]})
    disagreement = {
        "statement": QUESTION,
        "sources": sources,
        "claimIds": ["c1"],
        "consequence": "Either the code or the README is wrong.",
    }
    return commit(root), {
        "cas.draft": {**DRAFT, "coverage": coverage},
        "cas.qualify": {**CAS_QUALIFIED, "disagreements": [disagreement]},
    }


@pytest.mark.parametrize("adr", [None, "a"], ids=["one-document", "documents-agree"])
def test_code_against_documents_that_agree_is_the_bug_itself_and_does_not_mark_it_disputed(
    repo, tmp_path, adr
):
    root, _ = repo
    revision, answers = disagreeing(root, adr=adr)
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script(**answers)), FakeRunner(defects={"d": DROPPED}))

    draft = store.get(store.head().report, Report)
    assert ResultKind.BUG in {row.result for row in draft.results}
    assert all(not row.disputed for row in draft.results)
    assert "Sources disagree" not in draft.summary


@pytest.mark.parametrize("code", ["a", "b"])
def test_documents_on_different_sides_mark_the_bug_whichever_side_the_code_takes(
    repo, tmp_path, code
):
    root, _ = repo
    revision, answers = disagreeing(root, adr="b", code=code)
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script(**answers)), FakeRunner(defects={"d": DROPPED}))

    draft = store.get(store.head().report, Report)
    (bug,) = [row for row in draft.results if row.result is ResultKind.BUG]
    assert [(item.question, item.claims) for item in bug.disputed] == [(QUESTION, ["c1"])]


def test_two_places_in_one_document_on_different_sides_mark_the_bug(repo, tmp_path):
    root, _ = repo
    _, answers = disagreeing(root)
    (root / "README.md").write_text(
        "A full queue rejects an entry with QueueFull.\nA full queue drops the oldest entry.\n"
    )
    revision = commit(root)
    [disagreement] = answers["cas.qualify"]["disagreements"]
    disagreement["sources"] = [
        {"path": "README.md", "lines": [1, 1], "side": "a"},
        {"path": "README.md", "lines": [2, 2], "side": "b"},
    ]
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script(**answers)), FakeRunner(defects={"d": DROPPED}))

    draft = store.get(store.head().report, Report)
    (bug,) = [row for row in draft.results if row.result is ResultKind.BUG]
    assert [(item.question, item.claims) for item in bug.disputed] == [(QUESTION, ["c1"])]


def test_a_disagreement_whose_defect_was_reproduced_is_a_bug_and_never_a_suspected_defect(
    repo, tmp_path
):
    root, _ = repo
    revision, answers = disagreeing(root, adr="b")
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script(**answers)), FakeRunner(defects={"d": DROPPED}))

    draft = store.get(store.head().report, Report)
    assert ResultKind.BUG in {row.result for row in draft.results}
    assert draft.suspected == []
    # Its requirement is still questioned, so the bug says so and stays a bug; no other row is marked.
    (bug,) = [row for row in draft.results if row.result is ResultKind.BUG]
    assert [(item.question, item.claims) for item in bug.disputed] == [(QUESTION, ["c1"])]
    assert all(not row.disputed for row in draft.results if row is not bug)
    assert "Sources disagree, unsettled, about a requirement of 1 supported bug(s)" in draft.summary

    state = state_of(store)
    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")
    published = store.head().report
    folder = state / "reports" / audit_id
    document = json.loads((folder / "report.json").read_text())
    (row,) = [
        row for row in document["records"][published]["record"]["results"] if row["result"] == "bug"
    ]
    assert row["disputed"] == [
        {
            "question": QUESTION,
            "claims": ["c1"],
            "sources": [
                {"path": "README.md", "lines": [1, 1], "side": "a"},
                {"path": QUEUE_PATH, "lines": [6, 8], "side": "b"},
                {"path": ADR, "lines": [1, 1], "side": "b"},
            ],
        }
    ]
    page = (folder / "report.html").read_text()
    assert "<h4>Requirement disputed</h4>" in page
    assert (
        "<p>One side: <code>README.md:1-1</code></p>"
        f"<p>The other: <code>{QUEUE_PATH}:6-8</code>, <code>{ADR}:1-1</code></p>"
    ) in page
    view = Bridge(state).call("report.view", {"auditId": audit_id, "digest": published})
    shown = [item for item in view["results"] if item["result"] == "bug"]
    assert shown and shown[0]["disputed"] == row["disputed"]
    # The bug was reproduced on this revision, so it still counts once an amendment replaces its obligation.
    amended = replace_obligation(store, "queue.rejects-when-full")
    assert ResultKind.BUG not in {row.result for row in amended.results}
    assert amended.suspected == []


def test_a_source_with_no_side_is_held_and_does_not_mark_the_bug(repo, tmp_path):
    root, _ = repo
    revision, answers = disagreeing(root, adr="b")
    [disagreement] = answers["cas.qualify"]["disagreements"]
    del disagreement["sources"][0]["side"]  # the README takes no side
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script(**answers)), FakeRunner(defects={"d": DROPPED}))

    draft = store.get(store.head().report, Report)
    (bug,) = [row for row in draft.results if row.result is ResultKind.BUG]
    assert bug.disputed == []
    [held] = [
        item
        for item in store.get(store.head().cas, CasVersion).held
        if item.kind is HeldKind.DISAGREEMENT
    ]
    assert [source.side for source in held.sources] == [None, "b", "b"]


def test_a_disputed_source_with_no_side_is_still_shown_in_the_export(repo, tmp_path):
    root, _ = repo
    revision, answers = disagreeing(root, adr="b")
    [disagreement] = answers["cas.qualify"]["disagreements"]
    del disagreement["sources"][1]["side"]  # the code takes no recorded side
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script(**answers)), FakeRunner(defects={"d": DROPPED}))
    state = state_of(store)
    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")

    page = (state / "reports" / audit_id / "report.html").read_text()
    assert "<p>One side: <code>README.md:1-1</code></p>" in page
    assert f"<p>Side not recorded: <code>{QUEUE_PATH}:6-8</code></p>" in page


def test_a_disagreement_no_run_settled_is_listed_in_the_report_its_export_and_the_view(
    repo, tmp_path
):
    root, _ = repo
    revision, answers = disagreeing(root)
    store = rejected_store(tmp_path, root, revision, **answers)
    state = state_of(store)
    draft = store.get(store.head().report, Report)

    (item,) = draft.suspected
    assert (item.question, item.claims) == (QUESTION, ["c1"])
    assert [(source.path, source.lines) for source in item.sources] == [
        ("README.md", (1, 1)),
        (QUEUE_PATH, (6, 8)),
    ]
    gaps = [store.get(digest, Gap) for digest in draft.gaps]
    assert item.reasons == [gap.reason for gap in gaps if gap.ref == REJECTS]
    # It is no bug, and its question stays a gap on the claim.
    assert all(row.result is not ResultKind.BUG for row in draft.results)
    assert ("c1", QUESTION) in [(gap.ref, gap.reason) for gap in gaps]

    token, _, _ = human.prepare_decision(state, store, "review.complete", store.head().report)
    audit_id = human.commit_decision(state, token, "review-1")
    published = store.head().report
    folder = state / "reports" / audit_id
    expected = {
        "question": QUESTION,
        "claims": ["c1"],
        "sources": [
            {"path": "README.md", "lines": [1, 1]},
            {"path": QUEUE_PATH, "lines": [6, 8]},
        ],
        "reasons": item.reasons,
    }
    document = json.loads((folder / "report.json").read_text())
    assert document["records"][published]["record"]["suspected"] == [expected]
    page = (folder / "report.html").read_text()
    assert "<h2>Suspected defect, not reproduced</h2>" in page and "README.md:1-1" in page
    view = Bridge(state).call("report.view", {"auditId": audit_id, "digest": published})
    assert view["suspected"] == [expected]


def test_a_stale_rejected_finding_is_left_out_of_the_draft(repo, tmp_path):
    root, revision = repo
    store = rejected_store(tmp_path, root, revision)
    kept = store.get(store.head().report, Report).rejected
    finding = store.get(kept[0], Finding)
    store.mark_stale(finding.runs[0])  # the finding rests on a run that changed

    draft = draft_now(store)

    assert kept[0] not in draft.rejected and kept[0] not in draft.depends


def test_a_published_report_keeps_the_cost_it_was_built_with_after_more_spending(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "dollars": 100.0})
    drive(store, Answering(script(), cost_per_call=1.0), FakeRunner())
    state = state_of(store)
    draft = store.head().report
    built = store.get(draft, Report)
    token, _, _ = human.prepare_decision(state, store, "review.complete", draft)
    audit_id = human.commit_decision(state, token, "review-1")

    # A call made after publication is journaled, but it is not in the report built before it.
    store.record_event(
        "agent.call",
        note=json.dumps(
            {
                "call": "later",
                "role": "generator",
                "task": "chat.answer",
                "cost": 9.0,
                "status": "succeeded",
                "obligations": [],
            }
        ),
    )

    published = store.get(store.head().report, Report)
    assert published.frozen_digest == draft
    assert [row.cost for row in published.results] == [row.cost for row in built.results]
    assert published.unattributed == built.unattributed
    assert published.unattributed.dollars < 9
    document = json.loads((state / "reports" / audit_id / "report.json").read_text())
    exported = document["records"][document["report"]]["record"]
    assert exported["unattributed"] == built.unattributed.model_dump(mode="json")
    page = (state / "reports" / audit_id / "report.html").read_text()
    assert "<h2>Cost by obligation</h2>" in page and "Not tied to an obligation" in page
