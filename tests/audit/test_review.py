"""The human review that publishes the draft report: prepare and commit, the publish gate, the export, and immutability."""

import json
import stat
from types import SimpleNamespace

import pytest
from test_ivl import Answering, FakeRunner, drive, finding_for, make_repo, new_store, script

from hypertrial.audit import engine, human
from hypertrial.audit import report as report_module
from hypertrial.audit.engine import AuditBusy
from hypertrial.audit.human import Refused
from hypertrial.audit.ledger import ref_of
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    FasVersion,
    Obligation,
    Report,
    ReportState,
    ResultKind,
)
from hypertrial.bridge import Bridge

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
    assert document["report"]["state"] == "published" and draft in document["records"]

    detail = Bridge(state).call("audit.get", {"auditId": audit_id})
    assert detail["report"] == {
        "digest": head.report,
        "state": "published",
        "htmlPath": str(folder / "report.html"),
    }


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


def test_a_re_audit_carries_a_prior_result_as_a_gap_row_that_is_not_fresh_and_not_established(
    repo, tmp_path
):
    root, revision = repo
    prior = reviewable(tmp_path, root, revision)
    prior_head = prior.head()
    fas = prior.get(prior_head.fas, FasVersion)
    obligation = prior.get(fas.obligations[0], Obligation)
    ctx = SimpleNamespace(
        audit=SimpleNamespace(revision="later-revision"), prior_store=lambda: prior
    )

    row = report_module._carried(ctx, obligation, ref_of(obligation))

    assert row.result is ResultKind.GAP and row.fresh is False
    assert "Carried over from audit" in row.limits and "later-revision" in row.limits
