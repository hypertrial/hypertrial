"""Reviewers record formal gaps instead of deferring for them, and checkpoints name what blocks a session."""

import pytest
from test_autonomy import Agent, GitHub, Worker, run
from test_autonomy import repo as repo  # noqa: F401

from mentat.autonomy import Coordinator
from mentat.autonomy_final_review import FORMAL_GAP_NOTE, blocked_by, has_gaps
from mentat.autonomy_state import STATUSES, Store

REVIEW_KINDS = ("review_verification", "review_fix", "review_final", "review_final_source")
NON_REVIEW_KINDS = (
    "generate_spec",
    "generate_verification",
    "investigate_defect",
    "review_spec",
    "adjudicate_defect",
    "adjudicate_domain",
)
NAMING_TEXT = "name each such claim in a finding; the controller records its formal gap"
EXCLUSION_TEXT = (
    "Counterexamples (status unconfirmed-counterexample), refuted claims and evidenced violations are potential "
    "defects, so defer for them."
)
FALLBACK_TEXT = (
    "if a genuinely missing method is needed, request a concrete additional executable command or defer; "
    "name only claim proof gaps in findings."
)
FINAL_SOURCE_TEXT = (
    "Other unresolved dependencies go in unresolved_dependencies and mean defer; accept or revise only when it is "
    "empty. Only named claim proof gaps are exempt."
)


def prompt_for(repo, tmp_path, kind, **payload):
    coordinator = Coordinator(repo, Store(tmp_path / "state/state.db"), Agent(), Worker(), GitHub())
    return coordinator._prompt(
        {"loop": "ivl", "payload": {"kind": kind, **payload}}, {"head": "head", "base": "base"}
    )


def job(status="succeeded", decision=None):
    outcome = None if decision is None else {"result": {"decision": decision}}
    return {"status": status, "payload": {"kind": "review_verification"}, "outcome": outcome}


def state(jobs=(), findings=(), claims=()):
    return {"jobs": list(jobs), "findings": list(findings), "claims": list(claims)}


@pytest.mark.parametrize("kind", REVIEW_KINDS)
def test_verification_and_source_reviewers_receive_formal_gap_note(repo, tmp_path, kind):
    prompt = prompt_for(repo, tmp_path, kind)
    assert FORMAL_GAP_NOTE in prompt
    assert EXCLUSION_TEXT in prompt
    assert NAMING_TEXT in prompt


def test_final_review_with_source_coverage_receives_formal_gap_note(repo, tmp_path):
    prompt = prompt_for(repo, tmp_path, "review_final", source_coverage={"batches": 1})
    assert "Aggregate the verified current source-batch inspections" in prompt
    assert FORMAL_GAP_NOTE in prompt


@pytest.mark.parametrize("kind", NON_REVIEW_KINDS)
def test_generators_spec_and_adjudication_omit_formal_gap_note(repo, tmp_path, kind):
    prompt = prompt_for(repo, tmp_path, kind)
    assert FORMAL_GAP_NOTE not in prompt
    assert EXCLUSION_TEXT not in prompt


@pytest.mark.parametrize("kind", REVIEW_KINDS)
def test_no_reviewer_instruction_defers_solely_for_unsupported_gap(repo, tmp_path, kind):
    assert "defer with the unsupported gap" not in prompt_for(repo, tmp_path, kind)


def test_fallback_keeps_defer_for_missing_methods(repo, tmp_path):
    assert FALLBACK_TEXT in prompt_for(repo, tmp_path, "review_verification")
    assert FALLBACK_TEXT in prompt_for(repo, tmp_path, "review_fix")
    assert FALLBACK_TEXT in prompt_for(repo, tmp_path, "review_final")


def test_source_review_sentence_limits_exemption_to_claim_proof_gaps(repo, tmp_path):
    assert FINAL_SOURCE_TEXT in prompt_for(repo, tmp_path, "review_final_source")


@pytest.mark.parametrize(
    ("snapshot", "unresolved"),
    [
        ({"claims": [], "findings": []}, []),
        ({"claims": [{"id": "claim"}], "findings": []}, ["claim"]),
        ({"claims": [{"id": "claim"}], "findings": [{"status": "inconclusive"}]}, []),
        ({"claims": [{"id": "claim"}], "findings": [{"status": "unsupported"}]}, []),
        ({"claims": [{"id": "claim"}], "findings": [{"status": "gap"}]}, []),
    ],
    ids=["no-claims", "unresolved-claim", "inconclusive", "unsupported", "gap"],
)
def test_has_gaps_is_true_for_each_gap_term(snapshot, unresolved):
    assert has_gaps(snapshot, unresolved) is True


def test_has_gaps_is_false_for_clean_snapshot():
    clean = state(jobs=[job(decision="accept")], findings=[{"status": "passed"}], claims=[{"id": "claim"}])
    assert has_gaps(clean, []) is False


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


def test_blocked_by_is_nonempty_only_when_status_is_blocked():
    snapshot = state(jobs=[job(status="failed")], claims=[{"id": "claim"}])
    for status in STATUSES:
        assert bool(blocked_by(snapshot, ["claim"], status)) is (status == "blocked"), status


@pytest.mark.parametrize(
    "outcome",
    [None, "text", ["list"], {"result": "defer"}, {"result": None}, {"result": ["defer"]}],
    ids=["none", "string", "list", "string-result", "null-result", "list-result"],
)
def test_malformed_outcomes_neither_raise_nor_count_as_deferrals(outcome):
    snapshot = state(jobs=[{"status": "succeeded", "payload": {}, "outcome": outcome}], claims=[{"id": "claim"}])
    assert blocked_by(snapshot, ["claim"], "blocked") == ["unresolved_claims"]


def test_session_checkpoint_records_blocked_by(repo, tmp_path):
    snapshot, _, _ = run(repo, tmp_path)
    checkpoint = [e for e in snapshot["events"] if e["kind"] == "session_checkpoint"][-1]["payload"]

    assert snapshot["session"]["status"] == "blocked"
    assert "unresolved_claims" in checkpoint["blocked_by"]
    assert checkpoint["blocked_by"] == sorted(checkpoint["blocked_by"])
