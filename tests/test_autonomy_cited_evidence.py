"""Reviewers receive the controller's check records for evidence IDs that proposal defects cite."""

import pytest
from test_autonomy import Agent, GitHub, Worker, git
from test_autonomy import repo as repo  # noqa: F401

from mentat.autonomy import Coordinator, default_config
from mentat.autonomy_final_review import CITED_EVIDENCE_LIMIT, cited_check_evidence
from mentat.autonomy_state import Store


def check_record(evidence_id, head, status="failed"):
    return {"id": evidence_id, "head": head, "base": "base", "status": status, "check_key": f"key-{evidence_id}",
            "checks": [{"command": ["pytest"], "status": status, "returncode": 1,
                        "worker_result": {"stdout": "", "stderr": "boom", "reason": ""}}], "source": []}


def proposal_citing(*evidence_ids):
    return {"head": "head", "result": {"defects": [{"evidence_id": value} for value in evidence_ids]}}


def ancestor(head):
    return True


def test_cited_failed_check_is_summarized_with_ancestry():
    records = [check_record("check-old", "old-head")]
    items = cited_check_evidence(records, proposal_citing("check-old"), "check-new", lambda head: head == "old-head")

    assert len(items) == 1
    assert items[0]["evidence_id"] == "check-old" and items[0]["head"] == "old-head"
    assert items[0]["status"] == "failed" and items[0]["ancestor"] is True
    assert items[0]["checks"][0]["stderr_excerpt"] == "boom"


def test_unknown_or_non_check_evidence_is_unavailable():
    records = [{"id": "plain", "head": "old-head", "status": "passed"}]
    items = cited_check_evidence(records, proposal_citing("plain", "missing"), None, ancestor)

    assert [item["status"] for item in items] == ["unavailable", "unavailable"]
    assert items[0] == {"evidence_id": "plain", "status": "unavailable",
                        "reason": "no controller check evidence with this id in this session"}


def test_current_check_is_not_repeated():
    records = [check_record("check-new", "head", status="passed")]
    assert cited_check_evidence(records, proposal_citing("check-new"), "check-new", ancestor) == []


def test_citations_are_deduplicated_in_order():
    records = [check_record("b", "h"), check_record("a", "h")]
    calls = []

    def record_ancestor(head):
        calls.append(head)
        return False

    items = cited_check_evidence(records, proposal_citing("b", "a", "b", "", None, 3), None, record_ancestor)

    assert [item["evidence_id"] for item in items] == ["b", "a"]
    assert items[0]["ancestor"] is False and len(calls) == 2


def test_citations_are_bounded_with_omitted_marker():
    ids = [f"check-{index}" for index in range(CITED_EVIDENCE_LIMIT + 2)]
    records = [check_record(value, "h") for value in ids]
    items = cited_check_evidence(records, proposal_citing(*ids), None, ancestor)

    assert len(items) == CITED_EVIDENCE_LIMIT + 1
    assert items[-1]["status"] == "omitted" and items[-1]["count"] == 2


def test_undeterminable_ancestry_is_none():
    def broken(head):
        raise RuntimeError("unknown object")

    items = cited_check_evidence([check_record("check-old", "h")], proposal_citing("check-old"), None, broken)
    assert items[0]["ancestor"] is None


@pytest.mark.parametrize("proposal", [
    None, [], {}, {"result": None}, {"result": "text"}, {"result": {"defects": "text"}},
    {"result": {"defects": [None, "check-old", {"evidence_id": 5}, {"evidence_id": ""}, {}]}},
])
def test_malformed_proposals_are_tolerated(proposal):
    assert cited_check_evidence([check_record("check-old", "h")], proposal, None, ancestor) == []


def test_enqueued_verification_review_carries_earlier_failed_check(repo, tmp_path):
    root = repo
    base = git(root, "rev-parse", "HEAD")
    (root / "src.py").write_text("def value(): return 2\n")
    git(root, "commit", "-qam", "candidate with failing generated test")
    failed_head = git(root, "rev-parse", "HEAD")
    (root / "src.py").write_text("def value(): return 3\n")
    git(root, "commit", "-qam", "repaired candidate")
    passed_head = git(root, "rev-parse", "HEAD")

    store = Store(tmp_path / "state/state.db")
    config = default_config(root)
    coordinator = Coordinator(root, store, Agent(), Worker(), GitHub())
    coordinator.config = config
    coordinator.session_id = store.new_session(str(root), base, base, config, 1, 100)
    failed = {**check_record("check-failed", failed_head), "base": base}
    passed = {**check_record("check-passed", passed_head, status="passed"), "base": base}
    store.put_record(coordinator.session_id, "evidence", failed)
    store.put_record(coordinator.session_id, "evidence", passed)
    generator = {"id": "gen", "item_id": "item", "loop": "iil", "payload": {"kind": "generate_verification"}}
    proposal = {"head": passed_head, "parent": failed_head, "diff_digest": "diff", "author_id": "author",
                "root_item": "item", "round": 1, "commands": [], "source_checks": [],
                "result": {"defects": [{"evidence_id": "check-failed"}]}}

    coordinator._enqueue_reviewers(generator, proposal, "review_verification", passed)
    job = store.claim_job(coordinator.session_id, "reviewer-1", now=2, lease_seconds=50)

    payload = job["payload"]
    assert payload["kind"] == "review_verification"
    assert payload["check_summary"]["evidence_id"] == "check-passed"
    assert [item["evidence_id"] for item in payload["cited_evidence"]] == ["check-failed"]
    assert payload["cited_evidence"][0]["head"] == failed_head
    assert payload["cited_evidence"][0]["ancestor"] is True
    # Cohort identity is computed from the same inputs the consistency check uses, so the extra key does not affect it.
    assert payload["review_cohort"] == coordinator._review_cohort(
        "review_verification", payload["proposal"], payload, "check-passed", passed["check_key"])
