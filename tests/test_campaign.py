"""Campaigns: the stop rules, Run Again admission, the owner context and the campaign.get shape.

The receipts are written as the service writes them, the journal is written through the real writer, and the audit
results are a fake, so no test runs a model or reads a run directory.
"""

import contextlib
import fcntl
import json
import os
from pathlib import Path

import pytest

from mentat import audit_run, campaign, canonical, decision_store, decisions, evidence, workspace

FIXTURE = json.loads(Path(__file__).with_name("fixtures").joinpath("duke-bridge-v2.json").read_text())["examples"]
WID = FIXTURE["campaignOpen"]["workspaceId"]
OTHER_WID = "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7"
QA, QB = "Q-aaaaaaaaaa", "Q-bbbbbbbbbb"
SUBJECT = {"workspaceId": WID, "copy": "/work/copy", "revision": "c" * 40, "scopeDigest": "d" * 64,
           "fasDigest": "e" * 64, "workspaceDigest": "f" * 64, "imageId": "sha256:" + "a" * 64}
FAS = {"path": ".mentat/fas.json", "sha256": "1" * 64, "bytes": 10}


def audit(n: int) -> str:
    return f"{n:032x}"


@pytest.fixture
def world(tmp_path, monkeypatch):
    state = evidence.state_directory(tmp_path / "state")
    evidence.write_record(workspace.record_path(state, WID), b"{}")
    results = {}
    monkeypatch.setattr(audit_run, "result", lambda state, aid: results[aid])
    return state, results


def _append(state: Path, **fields) -> dict:
    with decision_store.locked(state):
        return decision_store.append(state, decisions.read(state), actor="cli_tty", **fields)


def approve(state: Path, n: int = 1) -> str:
    """A new scope approval for the workspace. Each n is a different scope, so a different campaign."""
    subject = {**SUBJECT, "scopeDigest": f"{n:064x}"}
    entry = _append(state, kind=decisions.SCOPE_APPROVAL, subject=subject, choice="approve", request_id=f"scope-{n}")
    return entry["subjectDigest"]


def decide(state: Path, aid: str, obligation: str, choice: str, reason: str = "") -> dict:
    subject = {"auditId": aid, "obligationId": obligation, "compositionDigest": "9" * 64}
    return _append(state, kind=decisions.RULE_DECISION, subject=subject, choice=choice, reason=reason,
                   request_id=f"rule-{aid}-{obligation}")


def answer(state: Path, aid: str, question_id: str, reason: str) -> dict:
    subject = {"auditId": aid, "questionId": question_id, "reportDigest": "8" * 64}
    return _append(state, kind=decisions.INTENT_ANSWER, subject=subject, choice="answer", reason=reason,
                   request_id=f"answer-{aid}-{question_id}")


def seed(state: Path, results: dict, aid: str, cid: str, run: int, *, status: str = "completed",
         exit_code: int | None = None, stop: str | None = None, again_of: str | None = None, rules=(), questions=(),
         wid: str = WID) -> None:
    """A campaign member as the service writes it. rules are (obligationId, status) and questions are (id, text)."""
    path = state / "audits" / aid
    path.mkdir(parents=True)
    created = f"2026-12-08T{run // 60:02d}:{run % 60:02d}:00+00:00"
    receipt = {"version": 1, "auditId": aid, "workspaceId": wid, "copy": "/unused", "seconds": 1800,
               "backend": "codex", "costCap": None, "queueSeq": run, "createdAt": created,
               "status": status, "approval": {"requestId": "scope-1", "entryDigest": "a" * 64, "subjectDigest": cid},
               "subject": SUBJECT, "campaignId": cid, "run": run, "againOf": again_of, "stop": stop}
    if exit_code is not None:
        receipt["exitCode"] = exit_code
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
    results[aid] = {"rules": [{"obligationId": o, "status": s} for o, s in rules],
                    "questions": [{"questionId": q, "question": text} for q, text in questions]}


def carry(state: Path, aid: str, checkpoint: str, version: int = 2) -> None:
    """The reviewed/ manifest that a completed run with a checkpoint leaves behind."""
    (state / "audits" / aid / "reviewed").mkdir()
    body = {"version": version, "checkpoint": checkpoint, "files": [FAS]}
    (state / "audits" / aid / "reviewed" / "manifest.json").write_bytes(canonical.json_bytes(body))


@contextlib.contextmanager
def running(state: Path, aid: str):
    """Holds owner.lock as a live child does, so the audit is not reconciled to interrupted."""
    fd = os.open(state / "audits" / aid / "owner.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(fd, fcntl.LOCK_EX)
    try:
        yield
    finally:
        os.close(fd)


def refused(state: Path, cid: str, again_of: str | None) -> tuple[str, str]:
    with pytest.raises(workspace.WorkspaceError) as caught:
        campaign.admit(state, WID, cid, again_of)
    return caught.value.code, str(caught.value)


@pytest.mark.parametrize("name, runs", [
    ("campaignEmpty", []),
    ("campaignAgainBlocked", [(1, 3, None, [("XCHG-002", "violation", "suggest"), ("XCHG-005", "incomplete", None)])]),
    ("campaignStopped", [
        (1, 3, None, [("XCHG-002", "violation", "suggest"), ("XCHG-005", "incomplete", "unresolved")]),
        (2, 0, 1, [("XCHG-002", "pass", "approve"), ("XCHG-005", "incomplete", "suggest")]),
        (3, 0, 2, [("XCHG-002", "pass", "approve"), ("XCHG-005", "violation", "unresolved")]),
    ]),
])
def test_status_matches_the_fixture_examples(world, name, runs):
    state, results = world
    cid = approve(state)
    fixture_runs = FIXTURE[name]["runs"]
    for number, exit_code, parent, rules in runs:
        aid = fixture_runs[number - 1]["auditId"]
        seed(state, results, aid, cid, number, exit_code=exit_code,
             stop="time limit" if exit_code == 3 else None,
             again_of=None if parent is None else fixture_runs[parent - 1]["auditId"],
             rules=[(obligation, status) for obligation, status, _ in rules])
        for obligation, _, choice in rules:
            if choice is not None:
                reason = "Map src/engine.rs to this rule's requirement." if choice == "suggest" else ""
                decide(state, aid, obligation, choice, reason)
    assert campaign.status(state, WID, cid) == {**FIXTURE[name], "campaignId": cid}


def test_an_open_campaign_carries_its_suggestion_answer_and_reviewed_fas(world):
    state, results = world
    cid = approve(state)
    aid = FIXTURE["campaignOpen"]["runs"][0]["auditId"]
    seed(state, results, aid, cid, 1, exit_code=3, rules=[("XCHG-002", "violation"), ("XCHG-005", "incomplete")],
         questions=[(QA, "Is this intended?")])
    decide(state, aid, "XCHG-002", "suggest", "Map src/engine.rs to this rule's requirement.")
    decide(state, aid, "XCHG-005", "unresolved")
    answer(state, aid, QA, "Yes.")
    carry(state, aid, "c" * 40)
    assert campaign.status(state, WID, cid) == {**FIXTURE["campaignOpen"], "campaignId": cid}


@pytest.mark.parametrize("stops, last_passes, reason", [
    ([(0, None)], True, "all_pass"),
    ([(0, None)] * 3, True, "all_pass"),
    ([(0, None)] * 3, False, "run_cap"),
    ([(0, None), (3, "time limit"), (3, "time limit")], False, "run_cap"),
    ([(3, "time limit"), (3, "time limit")], False, "two_cutoffs"),
    ([(3, "time limit"), (0, None)], False, None),
    ([(3, "cost cap"), (3, "cost cap")], False, None),
    ([(3, "plan limit"), (3, "plan limit")], False, None),
    ([(3, "time limit"), (3, "cost cap")], False, None),
    ([(3, "time limit"), (3, "plan limit")], False, None),
])
def test_the_first_stop_rule_that_applies_is_the_one_reported(world, stops, last_passes, reason):
    state, results = world
    cid = approve(state)
    details = {"all_pass": "Every rule passes.", "run_cap": "Three runs reached.",
               "two_cutoffs": "Two runs in a row stopped at the time limit."}
    previous = None
    for number, (exit_code, stop) in enumerate(stops, start=1):
        aid = audit(number)
        passes = last_passes and number == len(stops)
        seed(state, results, aid, cid, number, exit_code=exit_code, stop=stop, again_of=previous,
             rules=[("XCHG-002", "pass" if passes else "violation")])
        decide(state, aid, "XCHG-002", "approve")
        previous = aid
    stop = campaign.status(state, WID, cid)["stop"]
    assert stop == (None if reason is None else {"reason": reason, "detail": details[reason]})


def test_membership_is_every_receipt_of_the_campaign_not_a_page_of_them(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    decide(state, audit(1), "XCHG-002", "approve")
    for number in range(2, 103):  # 101 retries that failed: members newer than the completed run
        seed(state, results, audit(number), cid, number, status="failed", again_of=audit(1))
    assert len(audit_run.members(state, WID, cid)) == 102
    assert len(campaign.status(state, WID, cid)["runs"]) == 102
    assert campaign.admit(state, WID, cid, audit(1)) == 2


def test_the_cap_still_holds_behind_more_than_100_members(world):
    state, results = world
    cid = approve(state)
    previous = None
    for number in (1, 2, 3):
        seed(state, results, audit(number), cid, number, exit_code=0, again_of=previous,
             rules=[("XCHG-002", "violation")])
        decide(state, audit(number), "XCHG-002", "approve")
        previous = audit(number)
    for number in range(4, 105):  # 101 failed retries, after the three completed runs
        seed(state, results, audit(number), cid, number, status="failed", again_of=audit(3))
    assert campaign.status(state, WID, cid)["stop"] == {"reason": "run_cap", "detail": "Three runs reached."}
    assert refused(state, cid, audit(3)) == ("conflict", "Campaign finished: Three runs reached.")


def test_two_cost_cap_stops_do_not_stop_the_campaign(world):
    state, results = world
    cid = approve(state)
    previous = None
    for number in (1, 2):
        seed(state, results, audit(number), cid, number, exit_code=3, stop="cost cap", again_of=previous,
             rules=[("XCHG-002", "violation")])
        decide(state, audit(number), "XCHG-002", "approve")
        previous = audit(number)
    assert campaign.status(state, WID, cid)["stop"] is None
    assert campaign.admit(state, WID, cid, audit(2)) == 3


def test_run_again_from_the_latest_completed_run_is_run_two(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    decide(state, audit(1), "XCHG-002", "approve")
    assert campaign.admit(state, WID, cid, audit(1)) == 2


def test_a_retry_after_a_failed_run_keeps_its_run_number(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    decide(state, audit(1), "XCHG-002", "approve")
    seed(state, results, audit(2), cid, 2, status="failed", again_of=audit(1))
    assert campaign.admit(state, WID, cid, audit(1)) == 2


def test_a_plain_start_before_any_run_is_run_one(world):
    state, _ = world
    cid = approve(state)
    assert campaign.admit(state, WID, cid, None) == 1


def test_a_new_approval_starts_a_new_campaign_with_no_carry(world):
    state, results = world
    old = approve(state, 1)
    seed(state, results, audit(1), old, 1, exit_code=0, rules=[("XCHG-002", "pass")])
    decide(state, audit(1), "XCHG-002", "approve")
    new = approve(state, 2)
    assert campaign.admit(state, WID, new, None) == 1
    assert campaign.status(state, WID, new)["runs"] == []


def test_an_unknown_run_to_run_again_from_is_not_found(world):
    state, _ = world
    cid = approve(state)
    assert refused(state, cid, "f" * 32) == ("not_found", "Audit not found")


def test_a_run_from_another_workspace_is_refused(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, wid=OTHER_WID)
    assert refused(state, cid, audit(1)) == ("invalid_request", "That audit belongs to another workspace")


def test_a_run_of_an_earlier_scope_is_refused_as_changed(world):
    state, results = world
    old = approve(state, 1)
    seed(state, results, audit(1), old, 1, exit_code=0, rules=[("XCHG-002", "pass")])
    decide(state, audit(1), "XCHG-002", "approve")
    new = approve(state, 2)
    assert refused(state, new, audit(1)) == ("conflict", "The scope changed after that run. Start a new audit.")


def test_an_active_member_refuses_run_again_and_a_plain_start(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "pass")])
    decide(state, audit(1), "XCHG-002", "approve")
    seed(state, results, audit(2), cid, 2, status="running", again_of=audit(1))
    with running(state, audit(2)):
        assert refused(state, cid, audit(1)) == ("conflict", "An audit is already active for this copy")
        assert refused(state, cid, None) == ("conflict", "An audit is already active for this copy")


def test_a_plain_start_after_results_says_to_use_run_again(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "pass")])
    decide(state, audit(1), "XCHG-002", "approve")
    assert refused(state, cid, None) == ("conflict", "This scope already has results. Use Run Again.")


def test_only_the_latest_completed_run_can_be_run_again(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    decide(state, audit(1), "XCHG-002", "approve")
    seed(state, results, audit(2), cid, 2, exit_code=0, again_of=audit(1), rules=[("XCHG-002", "violation")])
    decide(state, audit(2), "XCHG-002", "approve")
    assert refused(state, cid, audit(1)) == ("conflict", "Run Again starts from the latest completed run (run 2).")


def test_undecided_rules_block_run_again_until_each_has_a_decision(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=3, rules=[("XCHG-002", "violation"), ("XCHG-005", "incomplete")])
    decide(state, audit(1), "XCHG-002", "approve")
    assert refused(state, cid, audit(1)) == ("conflict", "Decide every rule of run 1 before running again.")


def test_a_finished_campaign_refuses_a_fourth_run(world):
    state, results = world
    cid = approve(state)
    previous = None
    for number in (1, 2, 3):
        aid = audit(number)
        seed(state, results, aid, cid, number, exit_code=0, again_of=previous, rules=[("XCHG-002", "violation")])
        decide(state, aid, "XCHG-002", "approve")
        previous = aid
    assert refused(state, cid, audit(3)) == ("conflict", "Campaign finished: Three runs reached.")


def test_run_again_with_no_completed_run_is_refused(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, status="failed")
    assert refused(state, cid, audit(1)) == ("conflict", "There is no completed run to run again from.")


def test_owner_context_of_a_first_run_is_empty(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "pass")])
    assert campaign.owner_context(state, cid, audit(1)) == {
        "version": 1, "campaignId": cid, "againOf": audit(1), "suggestions": [], "answers": [], "carried": None}


def test_owner_context_takes_suggestions_from_the_parent_run_and_answers_latest_across_the_campaign(world):
    state, results = world
    cid = approve(state)
    first, second = audit(1), audit(2)
    seed(state, results, first, cid, 1, exit_code=3, rules=[("XCHG-002", "violation"), ("XCHG-005", "violation")],
         questions=[(QA, "Question A?"), (QB, "Question B?")])
    suggest_a = decide(state, first, "XCHG-002", "suggest", "Fix A")
    decide(state, first, "XCHG-005", "approve")
    answer_a = answer(state, first, QA, "first answer")
    answer(state, first, QB, "old answer")
    seed(state, results, second, cid, 2, exit_code=0, again_of=first,
         rules=[("XCHG-002", "pass"), ("XCHG-005", "violation")], questions=[(QB, "Question B?")])
    decide(state, second, "XCHG-002", "approve")
    suggest_b = decide(state, second, "XCHG-005", "suggest", "Fix B")
    answer_b = answer(state, second, QB, "new answer")

    context = campaign.owner_context(state, cid, second)
    assert context["suggestions"] == [{"obligationId": "XCHG-005", "feedback": "Fix B",
                                       "entryDigest": suggest_b["digest"]}]
    assert context["answers"] == [
        {"questionId": QA, "question": "Question A?", "answer": "first answer", "auditId": first,
         "entryDigest": answer_a["digest"]},
        {"questionId": QB, "question": "Question B?", "answer": "new answer", "auditId": second,
         "entryDigest": answer_b["digest"]},
    ]
    assert campaign.owner_context(state, cid, first)["suggestions"] == [
        {"obligationId": "XCHG-002", "feedback": "Fix A", "entryDigest": suggest_a["digest"]}]


def test_carried_fas_comes_from_the_newest_member_with_a_reviewed_manifest(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    decide(state, audit(1), "XCHG-002", "approve")
    carry(state, audit(1), "c" * 40)
    seed(state, results, audit(2), cid, 2, exit_code=0, again_of=audit(1), rules=[("XCHG-002", "violation")])
    decide(state, audit(2), "XCHG-002", "approve")
    carried = {"fromAudit": audit(1), "checkpoint": "c" * 40, "files": [{"path": FAS["path"], "sha256": FAS["sha256"]}]}
    assert campaign.owner_context(state, cid, audit(2))["carried"] == carried
    carry(state, audit(2), "b" * 40)
    assert campaign.owner_context(state, cid, audit(2))["carried"]["fromAudit"] == audit(2)


def test_newest_reviewed_is_the_carried_record_of_the_newest_member_or_none(world):
    state, results = world
    cid = approve(state)
    assert campaign.newest_reviewed(state, WID, cid) is None
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    carry(state, audit(1), "c" * 40)
    seed(state, results, audit(2), cid, 2, exit_code=0, again_of=audit(1), rules=[("XCHG-002", "violation")])
    carried = {"fromAudit": audit(1), "checkpoint": "c" * 40, "files": [{"path": FAS["path"], "sha256": FAS["sha256"]}]}
    assert campaign.newest_reviewed(state, WID, cid) == carried
    assert campaign.owner_context(state, cid, audit(2))["carried"] == carried
    carry(state, audit(2), "b" * 40)
    assert campaign.newest_reviewed(state, WID, cid)["fromAudit"] == audit(2)
    assert campaign.newest_reviewed(state, WID, approve(state, 2)) is None


def test_a_version_1_manifest_is_not_carried_so_the_older_version_2_one_is(world):
    state, results = world
    cid = approve(state)
    seed(state, results, audit(1), cid, 1, exit_code=0, rules=[("XCHG-002", "violation")])
    carry(state, audit(1), "c" * 40)
    seed(state, results, audit(2), cid, 2, exit_code=0, again_of=audit(1), rules=[("XCHG-002", "violation")])
    carry(state, audit(2), "b" * 40, version=1)
    assert campaign.newest_reviewed(state, WID, cid)["fromAudit"] == audit(1)
    assert campaign.owner_context(state, cid, audit(2))["carried"]["fromAudit"] == audit(1)
