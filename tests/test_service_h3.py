"""The H3 service: Run Again through audit_start, the owner context the audit child reads, intent.answers decisions and
their answers on audit.result, and campaign.get.

It builds on the S1 scope fixtures and the audit child stub. No model, Docker or Codex runs here.
"""

import contextlib
import json
import threading
from concurrent.futures import ThreadPoolExecutor

import pytest
from test_service_s1 import (  # noqa: F401
    ACTOR,
    AID,
    OTHER,
    TARGET,
    approve,
    approved,
    child,
    fakes,
    start,
    tree,
    wait_terminal,
)

from mentat import audit_run, canonical, evidence, keychain, scope, service, workspace
from mentat.decisions import INTENT_ANSWER, RULE_DECISION, DecisionError

AGAIN = "2a7e5d9c1f4b4e8a9c3d6b0f7e1a5c28"
FAILED = "fedcba9876543210fedcba9876543210"
QUESTION, OTHER_QUESTION = "Q-3f9a1c2b7d", "Q-7c2e9d4a1b"
NO_CHILD = ["/nonexistent"]
ANSWER_TARGET = {"auditId": AID, "questionId": QUESTION}


@pytest.fixture
def completed(tmp_path):
    """The S1 completed audit, as test_service_s1's fixture builds it."""
    state, wid, copy, _ = approved(tmp_path)
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    return state, wid, copy


def decide(state, request_id, action="unresolved", reason=None):
    review = service.prepare(state, None, RULE_DECISION, request_id=request_id, action=action, reason=reason,
                             target=TARGET)
    return service.commit(state, review["token"], request_id, actor=ACTOR)["entry"]


def answer(state, request_id, text):
    review = service.prepare(state, None, INTENT_ANSWER, request_id=request_id, reason=text, target=ANSWER_TARGET)
    return service.commit(state, review["token"], request_id, actor=ACTOR)["entry"]


def run_again(state, tmp_path, wid, aid, *, parent=AID, mode="complete", **options):
    scope_digest = scope.approval_subject(state, wid)["scopeDigest"]
    return service.audit_start(state, aid, wid, again_of=parent, runner_guard=contextlib.nullcontext,
                               child=child(tmp_path, scope_digest, mode), **options)


def approve_moved_scope(state, wid) -> str:
    """Save a different summary and approve it, which makes a new campaign the workspace's newest."""
    assert scope.save(state, wid, {**scope.current_form(state, wid), "summary": "Moved on"})["status"] == "saved"
    return approve(state, wid, "gate-b")["subjectDigest"]


def owner_context(state, aid) -> tuple[bytes, dict]:
    raw = (state / "audits" / aid / "owner-context.json").read_bytes()
    return raw, json.loads(raw)


def test_the_first_run_writes_its_owner_context_and_campaign_record(tmp_path):
    state, wid, _, entry = approved(tmp_path)
    cid = entry["subjectDigest"]
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"

    receipt = evidence.read_json(state / "audits" / AID / "receipt.json")
    raw, context = owner_context(state, AID)
    assert (receipt["campaignId"], receipt["run"], receipt["againOf"]) == (cid, 1, None)
    assert receipt["ownerContextDigest"] == canonical.digest(raw)
    assert context == {"version": 1, "auditId": AID, "campaignId": cid, "run": 1, "againOf": None,
                       "suggestions": [], "answers": [], "carried": None}
    record = evidence.read_json(state / "campaigns" / cid / "campaign.json")
    assert record["campaignId"] == cid and record["workspaceId"] == wid and record["cap"] == 3
    assert record["approval"] == {"requestId": "gate-a", "entryDigest": entry["digest"], "subjectDigest": cid}


def test_a_receipt_names_its_own_approvals_campaign_after_the_scope_moves_on(tmp_path, monkeypatch):
    state, wid, _, first = approved(tmp_path)
    first_subject = scope.approval_subject(state, wid)
    approve_moved_scope(state, wid)
    # A save-back commits a new revision, so the current subject is pinned to the first approval's subject here.
    monkeypatch.setattr(scope, "approval_subject", lambda state, wid: first_subject)

    start(state, wid, AID, tmp_path)
    wait_terminal(state, AID)  # the child checks the scope again and refuses the pinned subject; the receipt is under test
    receipt = evidence.read_json(state / "audits" / AID / "receipt.json")
    assert receipt["campaignId"] == receipt["approval"]["subjectDigest"] == first["subjectDigest"]


def test_run_again_carries_the_owner_context_and_an_answer_stands_across_runs(tmp_path):
    state, wid, _, entry = approved(tmp_path)
    cid = entry["subjectDigest"]
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    reason = "Map src/engine.rs to this rule's requirement."
    decide(state, "rule-1", action="suggest", reason=reason)
    answer(state, "answer-1", "Yes.")

    started = run_again(state, tmp_path, wid, AGAIN)
    assert (started["campaignId"], started["run"], started["againOf"]) == (cid, 2, AID)
    assert wait_terminal(state, AGAIN)["status"] == "completed"

    _, context = owner_context(state, AGAIN)
    assert [(item["obligationId"], item["feedback"]) for item in context["suggestions"]] == [("XCHG-002", reason)]
    assert [(item["questionId"], item["answer"], item["auditId"]) for item in context["answers"]] == [
        (QUESTION, "Yes.", AID)]
    assert context["carried"] is not None and context["carried"]["fromAudit"] == AID
    result = service.audit_result(state, AGAIN)
    assert (result["campaignId"], result["run"]) == (cid, 2)
    answers = {item["questionId"]: item["answer"] for item in result["questions"]}
    assert answers[QUESTION]["status"] == "answered" and answers[QUESTION]["auditId"] == AID
    assert answers[OTHER_QUESTION] == {"status": "none"}


def test_run_again_inherits_the_backend_cap_and_seconds_and_refusals_write_nothing(tmp_path, monkeypatch):
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": True, "source": "keychain", "last4": "0001"})
    state, wid, _, _ = approved(tmp_path)
    service.audit_start(state, AID, wid, 120, backend="responses", cost_cap=3,
                        runner_guard=contextlib.nullcontext,
                        child=child(tmp_path, scope.approval_subject(state, wid)["scopeDigest"]))
    assert wait_terminal(state, AID)["status"] == "completed"
    before = tree(state)

    with pytest.raises(workspace.WorkspaceError, match="Use Run Again") as plain:
        service.audit_start(state, AGAIN, wid, backend="responses", runner_guard=contextlib.nullcontext,
                            child=NO_CHILD)
    assert plain.value.code == "conflict"
    with pytest.raises(workspace.WorkspaceError, match="Decide every rule of run 1") as undecided:
        run_again(state, tmp_path, wid, AGAIN)
    assert undecided.value.code == "conflict"
    with pytest.raises(workspace.WorkspaceError, match="Audit not found") as unknown:
        run_again(state, tmp_path, wid, AGAIN, parent=OTHER)
    assert unknown.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError, match="takes its backend and costCap") as stated:
        run_again(state, tmp_path, wid, AGAIN, backend="codex")
    assert stated.value.code == "invalid_request"
    assert tree(state) == before

    decide(state, "rule-1")
    started = run_again(state, tmp_path, wid, AGAIN)
    assert (started["backend"], started["costCap"], started["seconds"], started["run"]) == (
        "responses", 3.0, 120, 2)
    assert wait_terminal(state, AGAIN)["status"] == "completed"


def test_an_intent_answer_is_committed_once_and_shown_on_the_question(completed):
    state, _, _ = completed
    subject = {**ANSWER_TARGET, "reportDigest": audit_run.result(state, AID)["reportDigest"]}
    review = service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason="Yes.", target=ANSWER_TARGET)
    assert review["subject"] == subject and review["choice"] == "answer"
    assert review["artifacts"] == [] and review["files"] == []
    assert review["detail"] == "Record the answer to this question of the completed audit"

    stored = service.commit(state, review["token"], "answer-1", actor=ACTOR)["entry"]
    assert (stored["kind"], stored["subject"], stored["choice"], stored["reason"]) == (
        INTENT_ANSWER, subject, "answer", "Yes.")
    assert service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason="Yes.",
                           target=ANSWER_TARGET) == {"entry": stored}
    with pytest.raises(DecisionError, match="Question already answered for this run") as again:
        service.prepare(state, None, INTENT_ANSWER, request_id="answer-2", reason="No.", target=ANSWER_TARGET)
    assert again.value.code == "conflict"

    questions = {item["questionId"]: item["answer"] for item in service.audit_result(state, AID)["questions"]}
    assert questions == {QUESTION: {"status": "answered", "entry": stored, "auditId": AID},
                         OTHER_QUESTION: {"status": "none"}}


def test_an_intent_answer_is_stale_when_the_report_changes(completed):
    state, _, copy = completed
    review = service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason="Yes.", target=ANSWER_TARGET)
    report_path = audit_run.run_directory(state, copy, AID) / "report.json"
    report = json.loads(report_path.read_bytes())
    report["questions"][0]["question"] += " Revised."
    report_path.write_bytes(canonical.json_bytes(report))

    with pytest.raises(DecisionError) as stale:
        service.commit(state, review["token"], "answer-1", actor=ACTOR)
    assert stale.value.code == "stale"
    assert service.audit_result(state, AID)["questions"][0]["answer"] == {"status": "none"}


def test_intent_answer_refusals(completed):
    state, _, _ = completed
    with pytest.raises(workspace.WorkspaceError, match="not found") as unknown:
        service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason="Yes.",
                        target={"auditId": OTHER, "questionId": QUESTION})
    assert unknown.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError, match="not in this audit") as missing:
        service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason="Yes.",
                        target={"auditId": AID, "questionId": "Q-0000000000"})
    assert missing.value.code == "invalid_request"
    for reason in (None, "  ", "x" * 2001, "no\x00pe"):
        with pytest.raises(ValueError, match="Invalid answer reason"):
            service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason=reason,
                            target=ANSWER_TARGET)
    with pytest.raises(ValueError, match="takes no runId, revision or action"):
        service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", action="answer", reason="Yes.",
                        target=ANSWER_TARGET)


def test_an_intent_answer_needs_a_completed_audit(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    start(state, wid, FAILED, tmp_path, mode="fail")
    assert wait_terminal(state, FAILED)["status"] == "failed"
    with pytest.raises(workspace.WorkspaceError, match="not completed") as incomplete:
        service.prepare(state, None, INTENT_ANSWER, request_id="answer-1", reason="Yes.",
                        target={"auditId": FAILED, "questionId": QUESTION})
    assert incomplete.value.code == "invalid_request"


def test_an_answer_stands_behind_more_than_100_later_members_of_the_campaign(completed):
    state, wid, _ = completed
    cid = service.scope_get(state, wid)["approval"]["subjectDigest"]
    for n in range(1, 102):  # cheap failed members, newer than the completed run
        aid = f"{n:032x}"
        (state / "audits" / aid).mkdir(parents=True)
        evidence.write_record(state / "audits" / aid / "receipt.json", canonical.json_bytes({
            "version": 1, "auditId": aid, "workspaceId": wid, "status": "failed", "campaignId": cid, "run": n + 1,
            "againOf": AID, "createdAt": f"2100-01-01T00:{n // 60:02d}:{n % 60:02d}+00:00"}))
    answer(state, "answer-1", "Yes.")
    questions = {item["questionId"]: item["answer"] for item in service.audit_result(state, AID)["questions"]}
    assert (questions[QUESTION]["status"], questions[QUESTION]["auditId"]) == ("answered", AID)


def test_two_run_agains_of_one_audit_admit_exactly_one(completed, tmp_path):
    state, wid, _ = completed
    decide(state, "rule-1")
    hang = child(tmp_path, scope.approval_subject(state, wid)["scopeDigest"], "hang")  # stays active until canceled
    barrier = threading.Barrier(2)

    def attempt(aid):
        barrier.wait()
        try:
            return service.audit_start(state, aid, wid, again_of=AID, runner_guard=contextlib.nullcontext, child=hang)
        except workspace.WorkspaceError as refused:
            return refused

    with ThreadPoolExecutor(max_workers=2) as pool:
        outcomes = list(pool.map(attempt, [AGAIN, OTHER]))
    admitted = [item for item in outcomes if isinstance(item, dict)]
    refused = [item for item in outcomes if isinstance(item, workspace.WorkspaceError)]
    try:
        assert len(admitted) == 1 and len(refused) == 1
        assert (admitted[0]["run"], admitted[0]["againOf"]) == (2, AID)
        assert refused[0].code == "conflict" and str(refused[0]) == "An audit is already active for this copy"
    finally:
        for snapshot in admitted:
            service.audit_cancel(state, snapshot["auditId"])
            wait_terminal(state, snapshot["auditId"])


def test_campaign_get_reports_the_campaign_of_an_approved_scope(completed):
    state, wid, _ = completed
    cid = service.scope_get(state, wid)["approval"]["subjectDigest"]

    result = service.campaign_get(state, cid)
    assert (result["campaignId"], result["workspaceId"], result["cap"]) == (cid, wid, 3)
    assert [run["auditId"] for run in result["runs"]] == [AID]
    newer = approve_moved_scope(state, wid)
    assert service.campaign_get(state, newer)["runs"] == []
    older = service.campaign_get(state, cid)
    assert (older["campaignId"], older["workspaceId"]) == (cid, wid)
    assert [run["auditId"] for run in older["runs"]] == [AID]
    with pytest.raises(workspace.WorkspaceError, match="Campaign not found") as unknown:
        service.campaign_get(state, "0" * 64)
    assert unknown.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError, match="campaignId") as malformed:
        service.campaign_get(state, "ABC")
    assert malformed.value.code == "invalid_request"
