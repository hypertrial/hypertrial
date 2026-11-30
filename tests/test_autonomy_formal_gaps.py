"""Reviewers record formal gaps instead of deferring for them, and checkpoints name what blocks a session."""

import pytest
from test_autonomy import Agent, GitHub, Worker, run
from test_autonomy import repo as repo  # noqa: F401

from mentat.autonomy import Coordinator
from mentat.autonomy_final_review import FORMAL_GAP_NOTE, blocked_by
from mentat.autonomy_state import Store

REVIEW_KINDS = ("review_verification", "review_fix", "review_final", "review_final_source")
NON_REVIEW_KINDS = ("generate_spec", "generate_verification", "investigate_defect", "review_spec")


def prompt_for(repo, tmp_path, kind):
    coordinator = Coordinator(repo, Store(tmp_path / "state/state.db"), Agent(), Worker(), GitHub())
    return coordinator._prompt({"loop": "ivl", "payload": {"kind": kind}}, {"head": "head", "base": "base"})


def job(status="succeeded", decision=None):
    outcome = None if decision is None else {"result": {"decision": decision}}
    return {"status": status, "payload": {"kind": "review_verification"}, "outcome": outcome}


def state(jobs=(), findings=(), claims=()):
    return {"jobs": list(jobs), "findings": list(findings), "claims": list(claims)}


@pytest.mark.parametrize("kind", REVIEW_KINDS)
def test_verification_and_source_reviewers_receive_formal_gap_note(repo, tmp_path, kind):
    assert FORMAL_GAP_NOTE in prompt_for(repo, tmp_path, kind)


@pytest.mark.parametrize("kind", NON_REVIEW_KINDS)
def test_generators_and_spec_review_omit_formal_gap_note(repo, tmp_path, kind):
    assert FORMAL_GAP_NOTE not in prompt_for(repo, tmp_path, kind)


@pytest.mark.parametrize("kind", REVIEW_KINDS)
def test_no_reviewer_instruction_defers_solely_for_unsupported_gap(repo, tmp_path, kind):
    assert "defer with the unsupported gap" not in prompt_for(repo, tmp_path, kind)


def test_blocked_by_names_only_unresolved_claims():
    assert blocked_by(state(jobs=[job()], claims=[{"id": "claim"}]), ["claim"], "blocked") == ["unresolved_claims"]


def test_blocked_by_names_missing_claims_as_unresolved():
    assert blocked_by(state(jobs=[job()]), [], "blocked") == ["unresolved_claims"]


def test_blocked_by_separates_deferred_review_from_unresolved_claims():
    snapshot = state(
        jobs=[job(decision="defer"), job(decision="defer")],
        findings=[{"status": "inconclusive"}],
        claims=[{"id": "claim"}],
    )
    assert blocked_by(snapshot, ["claim"], "blocked") == [
        "deferred_decisions",
        "gap_findings",
        "unresolved_claims",
    ]


def test_blocked_by_names_failed_job():
    assert blocked_by(state(jobs=[job(status="failed")], claims=[{"id": "claim"}]), [], "blocked") == ["failed_jobs"]


def test_blocked_by_is_empty_when_not_blocked():
    snapshot = state(jobs=[job(decision="accept")], claims=[{"id": "claim"}])
    assert blocked_by(snapshot, [], "completed") == []
    assert blocked_by(snapshot, ["claim"], "paused") == []


def test_session_checkpoint_records_blocked_by(repo, tmp_path):
    snapshot, _, _ = run(repo, tmp_path)
    checkpoint = [e for e in snapshot["events"] if e["kind"] == "session_checkpoint"][-1]["payload"]

    assert snapshot["session"]["status"] == "blocked"
    assert "unresolved_claims" in checkpoint["blocked_by"]
    assert checkpoint["blocked_by"] == sorted(checkpoint["blocked_by"])
