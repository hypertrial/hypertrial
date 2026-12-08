"""The H3 bridge: campaign.get, audit.start with againOf, and decision.prepare for intent.answers, over the wire.

No model, Docker or Codex runs here. The S1 helpers, fixtures and stub child come from test_bridge_s1.
"""

import pytest
import test_bridge_s1 as s1
from test_bridge_s1 import (
    AID,
    EXAMPLES,
    UNKNOWN,
    create_workspace,
    decide,
    dry_run,
    refused,
    same_shape,
    save_scope,
    wait_audit,
)

# The S1 fixtures, bound here so that pytest finds them in this module.
api, child, fakes, home, repo, state = s1.api, s1.child, s1.fakes, s1.home, s1.repo, s1.state

AGAIN = "5e2b9a7c1d4f4a6b8c0e3f5a7b9c1d2e"  # an audit ID that no test starts first
CAMPAIGN = "c" * 64
ANSWER = {"kind": "intent.answers", "auditId": AID, "questionId": "Q-3f9a1c2b7d", "reason": "Yes.",
          "requestId": "intent-1"}


def approve_scope(state, api, repo) -> tuple[str, str]:
    """Approve a new workspace's scope over the wire. Returns its workspaceId and its campaignId."""
    wid = create_workspace(api, repo)
    assert save_scope(api, wid)["status"] == "saved"
    dry_run(api, wid)
    _, entry = decide(state, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")
    return wid, entry["subjectDigest"]


def test_campaign_get_is_strict_and_names_malformed_and_unknown_ids(state):
    assert refused(state, "campaign.get", {"campaignId": "not-hex"}) == {
        "code": "invalid_request", "message": "campaignId must be 64 lowercase hexadecimal characters"}
    assert refused(state, "campaign.get", {"campaignId": CAMPAIGN.upper()})["code"] == "invalid_request"
    assert refused(state, "campaign.get", {"campaignId": CAMPAIGN, "auditId": AID}) == {
        "code": "invalid_request", "message": "Unexpected method parameters"}
    assert refused(state, "campaign.get", {"campaignId": CAMPAIGN}) == {
        "code": "not_found", "message": "Campaign not found"}


def test_campaign_get_of_an_approved_scope_has_no_runs_yet(state, repo, api):
    wid, campaign_id = approve_scope(state, api, repo)

    campaign = api.call("campaign.get", {"campaignId": campaign_id})
    assert same_shape(campaign, EXAMPLES["campaignEmpty"])
    assert campaign == {"campaignId": campaign_id, "workspaceId": wid, "cap": 3, "runs": [], "stop": None,
                        "again": {"allowed": False, "from": None}}


def test_run_again_inherits_the_parent_and_the_campaign_follows_it(state, repo, api, child):
    wid, campaign_id = approve_scope(state, api, repo)
    assert api.call("audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex", "seconds": 120})[
        "seconds"] == 120
    assert wait_audit(api)["status"] == "completed"
    for rule in api.call("audit.result", {"auditId": AID})["rules"]:
        decide(state, {"kind": "rule.decision", "auditId": AID, "obligationId": rule["obligationId"],
                       "action": "unresolved"}, f"rule-{rule['obligationId']}")

    # The bridge passes no seconds default, so the parent's 120 is what Run Again gets.
    again = api.call("audit.start", {"auditId": AGAIN, "workspaceId": wid, "againOf": AID})
    assert (again["backend"], again["costCap"], again["seconds"]) == ("codex", None, 120)
    assert (again["campaignId"], again["run"], again["againOf"]) == (campaign_id, 2, AID)
    assert wait_audit(api, AGAIN)["status"] == "completed"

    campaign = api.call("campaign.get", {"campaignId": campaign_id})
    assert [(run["auditId"], run["run"], run["againOf"]) for run in campaign["runs"]] == [
        (AID, 1, None), (AGAIN, 2, AID)]
    assert campaign["again"]["from"] == AGAIN
    assert refused(state, "audit.start", {"auditId": "e" * 32, "workspaceId": wid, "againOf": AID}) == {
        "code": "conflict", "message": "Run Again starts from the latest completed run (run 2)."}
    assert refused(state, "audit.start", {"auditId": "e" * 32, "workspaceId": wid, "backend": "codex"}) == {
        "code": "conflict", "message": "This scope already has results. Use Run Again."}


@pytest.mark.parametrize("params, code, message", [
    ({"againOf": AGAIN}, "not_found", "Audit not found"),
    ({"againOf": 5}, "invalid_request", "Invalid againOf"),
    ({"againOf": AGAIN, "backend": "codex"}, "invalid_request",
     "Run Again takes its backend and costCap from the audit"),
    ({"againOf": AGAIN, "costCap": 1.0}, "invalid_request",
     "Run Again takes its backend and costCap from the audit"),
    ({"againOf": AGAIN, "limit": 1}, "invalid_request", "Unexpected method parameters"),
])
def test_audit_start_with_again_of_refuses_bad_shapes(state, params, code, message):
    assert refused(state, "audit.start", {"auditId": AID, "workspaceId": UNKNOWN, **params}) == {
        "code": code, "message": message}


def test_intent_answer_params_are_strict(state):
    assert refused(state, "decision.prepare", dict(EXAMPLES["intentAnswerRequest"]["params"]))["code"] == "not_found"
    for extra in ({"action": "answer"}, {"runId": AGAIN}, {"workspaceId": UNKNOWN}, {"obligationId": "XCHG-002"}):
        assert refused(state, "decision.prepare", {**ANSWER, **extra}) == {
            "code": "invalid_request", "message": "Unexpected method parameters"}
    without_question = {key: value for key, value in ANSWER.items() if key != "questionId"}
    assert refused(state, "decision.prepare", without_question) == {
        "code": "invalid_request", "message": "Unexpected method parameters"}


@pytest.mark.parametrize("request_params, message", [
    ({key: value for key, value in ANSWER.items() if key != "reason"}, "Invalid answer reason"),
    ({**ANSWER, "reason": None}, "Invalid answer reason"),
    ({**ANSWER, "reason": "   "}, "Invalid answer reason"),
    ({**ANSWER, "reason": "x" * 2001}, "Invalid answer reason"),
    ({**ANSWER, "questionId": 7}, "Invalid questionId"),
])
def test_intent_answer_refuses_a_missing_blank_or_oversized_reason(state, request_params, message):
    assert refused(state, "decision.prepare", request_params) == {"code": "invalid_request", "message": message}


def test_intent_answer_refuses_a_question_the_completed_report_does_not_have(state, repo, api, child):
    wid, _ = approve_scope(state, api, repo)
    api.call("audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})
    assert wait_audit(api)["status"] == "completed"

    assert refused(state, "decision.prepare", {**ANSWER, "questionId": "Q-0123456789"}) == {
        "code": "invalid_request", "message": "The question is not in this audit's report"}
