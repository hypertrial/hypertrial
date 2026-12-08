"""The H3 CLI: audit again, campaign show and intent answer through mentat.service.

The argument tests fake service.audit_get and service.audit_start to see what the CLI passes. The campaign and answer
tests run the real service with the audit child stub, as test_cli_s1 does. No model, Docker or Codex runs here.
"""

import json
from pathlib import Path

import pytest
from test_service_s1 import AID, TARGET, approved, child, fakes  # noqa: F401
from typer.testing import CliRunner

from mentat import cli, decisions, scope, service
from mentat.cli import app
from mentat.workspace import WorkspaceError

runner = CliRunner()
WID = "5d2c8a1e9b7f4c3d8e6a0b1c2d3e4f5a"
CAMPAIGN = "e" * 64
QUESTION = "Q-3f9a1c2b7d"
OBLIGATION = TARGET["obligationId"]
pytestmark = pytest.mark.usefixtures("fakes")


def invoke(state: Path, *args: str):
    return runner.invoke(app, ["--state", str(state), *args])


@pytest.fixture
def operator(monkeypatch):
    """A terminal operator who confirms every prompt: the TTY gate and the prompt both pass."""
    monkeypatch.setattr(cli, "_require_terminal", lambda: None)
    monkeypatch.setattr(cli, "operator_confirm", lambda message: None)


@pytest.fixture
def stub(monkeypatch, tmp_path):
    """Run every audit the CLI starts in the given audit child stub mode. Returns use(mode)."""
    real = service.audit_start

    def use(mode):
        def start(state, aid, wid, seconds=None, *, again_of=None, runner_guard, **options):
            scope_digest = scope.approval_subject(state, wid)["scopeDigest"]
            return real(state, aid, wid, seconds, again_of=again_of, runner_guard=runner_guard,
                        child=child(tmp_path, scope_digest, mode), **options)

        monkeypatch.setattr(service, "audit_start", start)

    return use


@pytest.fixture
def completed(tmp_path, stub):
    """An approved workspace with one completed audit whose rules are undecided: (state, wid, aid)."""
    state, wid, _, _ = approved(tmp_path)
    stub("complete")
    assert invoke(state, "audit", "start", wid, "--wait").exit_code == 0
    return state, wid, service.audit_list(state, wid)[0]["auditId"]


@pytest.fixture
def started(monkeypatch):
    """Fake audit_get and audit_start. Returns the list of audit_start calls."""
    calls = []
    monkeypatch.setattr(service, "audit_get", lambda state, aid: {"auditId": aid, "workspaceId": WID})

    def start(state, aid, wid, seconds=None, *, again_of=None, runner_guard, **options):
        calls.append({"aid": aid, "wid": wid, "seconds": seconds, "again_of": again_of, "options": options})
        return {"auditId": aid, "workspaceId": wid, "againOf": again_of, "run": 2, "status": "queued"}

    monkeypatch.setattr(service, "audit_start", start)
    return calls


def test_audit_again_starts_the_next_run_from_the_parent_and_prints_its_run(tmp_path, started):
    result = invoke(tmp_path / "state", "audit", "again", AID)

    assert result.exit_code == 0, result.output
    assert started == [{"aid": started[0]["aid"], "wid": WID, "seconds": None, "again_of": AID, "options": {}}]
    assert result.output == f"auditId  {started[0]['aid']}\nRun  2 of 3\n"


def test_audit_again_passes_the_time_limit_and_prints_json(tmp_path, started):
    result = invoke(tmp_path / "state", "audit", "again", AID, "--time", "600", "--json")

    assert result.exit_code == 0, result.output
    assert started[0]["seconds"] == 600 and started[0]["options"] == {}
    assert json.loads(result.output)["auditId"] == started[0]["aid"]


@pytest.mark.parametrize("detail", [
    "Campaign finished: Three runs reached.",
    "Campaign finished: Every rule passes.",
    "Campaign finished: Two runs in a row stopped at the time limit.",
    "An audit is already active for this copy",
])
def test_audit_again_refusals_exit_2_with_the_service_message(tmp_path, monkeypatch, detail):
    monkeypatch.setattr(service, "audit_get", lambda state, aid: {"auditId": aid, "workspaceId": WID})

    def refuse(state, aid, wid, seconds=None, *, again_of=None, runner_guard, **options):
        raise WorkspaceError("conflict", detail)

    monkeypatch.setattr(service, "audit_start", refuse)

    result = invoke(tmp_path / "state", "audit", "again", AID)

    assert result.exit_code == 2 and detail in result.output


def test_audit_again_is_refused_while_a_rule_is_undecided(completed):
    state, wid, aid = completed

    result = invoke(state, "audit", "again", aid)

    assert result.exit_code == 2 and "Decide every rule of run 1 before running again." in result.output
    assert len(service.audit_list(state, wid)) == 1


def test_campaign_show_reports_runs_the_stop_rule_and_why_run_again_is_refused(completed):
    state, _, aid = completed
    campaign = service.audit_get(state, aid)["campaignId"]

    result = invoke(state, "campaign", "show", campaign)

    assert result.exit_code == 0, result.output
    assert f"Run 1  {aid}  completed  exitCode 0" in result.output
    assert "Stop  none" in result.output
    assert "Run Again  refused  Decide every rule of run 1 before running again." in result.output


def test_campaign_show_json_is_the_service_result(completed):
    state, _, aid = completed
    campaign = service.audit_get(state, aid)["campaignId"]

    shown = json.loads(invoke(state, "campaign", "show", campaign, "--json").output)

    assert shown["campaignId"] == campaign and shown["cap"] == 3
    assert [run["auditId"] for run in shown["runs"]] == [aid]
    assert shown["again"]["allowed"] is False and shown["again"]["from"] == aid


def test_campaign_show_prints_an_allowed_run_again_and_a_stop(tmp_path, monkeypatch):
    stop = {"reason": "run_cap", "detail": "Three runs reached."}
    monkeypatch.setattr(service, "campaign_get", lambda state, cid: {
        "campaignId": cid, "workspaceId": WID, "cap": 3, "runs": [], "stop": stop,
        "again": {"allowed": False, "from": AID, "detail": "Campaign finished: Three runs reached."}})
    result = invoke(tmp_path / "state", "campaign", "show", CAMPAIGN)
    assert result.output == (f"Campaign  {CAMPAIGN}\nStop  run_cap  Three runs reached.\n"
                             "Run Again  refused  Campaign finished: Three runs reached.\n")

    monkeypatch.setattr(service, "campaign_get", lambda state, cid: {
        "campaignId": cid, "workspaceId": WID, "cap": 3, "runs": [], "stop": None,
        "again": {"allowed": True, "from": AID, "carries": {"suggestions": 0, "answers": 0, "fasFrom": None}}})
    result = invoke(tmp_path / "state", "campaign", "show", CAMPAIGN)
    assert result.output == f"Campaign  {CAMPAIGN}\nStop  none\nRun Again  allowed, from {AID}\n"


@pytest.mark.parametrize("campaign, message", [
    ("not-a-campaign", "campaignId must be 64 lowercase hexadecimal characters"),
    (CAMPAIGN, "Campaign not found"),
])
def test_campaign_show_refuses_a_bad_or_unknown_campaign_with_exit_2(tmp_path, campaign, message):
    result = invoke(tmp_path / "state", "campaign", "show", campaign)

    assert result.exit_code == 2 and message in result.output


def test_run_again_after_the_rules_are_decided_runs_the_next_run_of_the_campaign(completed, operator, stub):
    state, _, aid = completed
    assert invoke(state, "rule", "decide", aid, OBLIGATION, "approve").exit_code == 0
    stub("complete")

    result = invoke(state, "audit", "again", aid, "--wait")

    assert result.exit_code == 0, result.output
    second = service.audit_list(state, service.audit_get(state, aid)["workspaceId"])[0]
    assert second["run"] == 2 and second["againOf"] == aid
    campaign = service.audit_get(state, aid)["campaignId"]
    shown = json.loads(invoke(state, "campaign", "show", campaign, "--json").output)
    assert [run["run"] for run in shown["runs"]] == [1, 2]
    assert shown["again"]["detail"] == "Decide every rule of run 2 before running again."


def test_two_cutoffs_stop_the_campaign_and_run_again_is_refused_by_the_cli(tmp_path, operator, stub):
    state, wid, _, _ = approved(tmp_path)
    stub("time")
    assert invoke(state, "audit", "start", wid, "--wait").exit_code == 3
    first = service.audit_list(state, wid)[0]["auditId"]
    assert invoke(state, "rule", "decide", first, OBLIGATION, "approve").exit_code == 0
    assert invoke(state, "audit", "again", first, "--wait").exit_code == 3
    second = service.audit_list(state, wid)[0]["auditId"]

    refused = invoke(state, "audit", "again", second)

    assert refused.exit_code == 2
    assert "Campaign finished: Two runs in a row stopped at the time limit." in refused.output
    shown = invoke(state, "campaign", "show", service.audit_get(state, second)["campaignId"])
    assert "Stop  two_cutoffs  Two runs in a row stopped at the time limit." in shown.output


def test_intent_answer_needs_a_terminal_and_records_nothing(completed):
    state, _, aid = completed

    result = invoke(state, "intent", "answer", aid, QUESTION, "--answer", "Yes.")

    assert result.exit_code == 2 and "interactive terminal" in result.output
    assert [entry["kind"] for entry in decisions.read(state)] == [decisions.SCOPE_APPROVAL]


def test_intent_answer_records_the_answer_with_the_terminal_actor(completed, operator):
    state, _, aid = completed

    result = invoke(state, "intent", "answer", aid, QUESTION, "--answer", "Covered by the fill suite.")

    assert result.exit_code == 0, result.output
    assert f"Answer recorded for {QUESTION} of audit {aid}" in result.output
    entry = decisions.read(state)[-1]
    assert entry["kind"] == decisions.INTENT_ANSWER and entry["choice"] == "answer"
    assert entry["reason"] == "Covered by the fill suite." and entry["actor"] == "cli_tty"
    questions = json.loads(invoke(state, "audit", "result", aid, "--json").output)["questions"]
    answers = {item["questionId"]: item["answer"] for item in questions}
    assert answers[QUESTION]["status"] == "answered" and answers[QUESTION]["auditId"] == aid


def test_intent_answer_refuses_a_blank_answer_and_an_unknown_question(completed, operator):
    state, _, aid = completed

    blank = invoke(state, "intent", "answer", aid, QUESTION, "--answer", "   ")
    unknown = invoke(state, "intent", "answer", aid, "Q-0000000000", "--answer", "Yes.")

    assert blank.exit_code == 2 and "Invalid answer reason" in blank.output
    assert unknown.exit_code == 2 and "The question is not in this audit's report" in unknown.output
    assert [entry["kind"] for entry in decisions.read(state)] == [decisions.SCOPE_APPROVAL]
