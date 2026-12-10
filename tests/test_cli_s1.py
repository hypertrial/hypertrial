"""The S1 CLI: workspace, scope, audit and rule commands through mentat.service, and the deleted flags.

No model, Docker or Codex runs here. The image build is faked and the runner and Codex preflights are patched, as in
test_service_s1.py. Audits run the real audit_run.main with the stub child from audit_child_stub.py.
"""

import json
import re
from pathlib import Path

import pytest
from test_service_s1 import (
    IMAGE,
    PLAN,
    SUMMARY,
    approve,
    child,
    dry_run,
    manifest,
    source_repo,
    wait_terminal,
)
from typer.testing import CliRunner

from mentat import cli, decisions, image, scope, service, worker_docker, workspace
from mentat.cli import app

runner = CliRunner()
CHOICE_TARGET = "XCHG-002"


@pytest.fixture(autouse=True)
def fakes(monkeypatch):
    """Fake the image build and pass the runner and Codex preflights."""
    def fake_build(repo, rev):
        return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}

    monkeypatch.setattr(image, "build", fake_build)
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(service, "codex_status", lambda: {"ready": True, "detail": "ready", "next": "none"})
    monkeypatch.setattr(service, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})


@pytest.fixture
def operator(monkeypatch):
    """A terminal operator who confirms every prompt: the TTY gate and the prompt both pass."""
    monkeypatch.setattr(cli, "_require_terminal", lambda: None)
    monkeypatch.setattr(cli, "operator_confirm", lambda message: None)


def pending_tokens(state: Path) -> list[Path]:
    directory = decisions.directory(state) / "pending"
    return sorted(directory.iterdir()) if directory.exists() else []


@pytest.fixture
def stub_child(monkeypatch, tmp_path):
    """Make audit start run the stub child in the given mode, in place of mentat.audit_run."""
    real = service.audit_start

    def use(mode):
        def start(state, aid, wid, seconds=1800, *, backend, cost_cap=None, runner_guard):
            scope_digest = scope.approval_subject(state, wid)["scopeDigest"]
            return real(state, aid, wid, seconds, backend=backend, cost_cap=cost_cap, runner_guard=runner_guard,
                        child=child(tmp_path, scope_digest, mode))

        monkeypatch.setattr(service, "audit_start", start)

    return use


@pytest.fixture
def saved(tmp_path):
    """A workspace whose scope is saved at HEAD and not yet approved: (state, wid)."""
    state = tmp_path / "state"
    wid = workspace.create(state, source_repo(tmp_path / "src"), "rust")["workspaceId"]
    assert scope.save(state, wid, scope_form())["status"] == "saved"
    return state, wid


@pytest.fixture
def completed(saved, stub_child):
    """An approved workspace with one completed audit: (state, wid, aid)."""
    state, wid = saved
    approve(state, wid)
    stub_child("complete")
    result = invoke(state, "audit", "start", wid, "--wait")
    assert result.exit_code == 0, result.output
    return state, wid, service.audit_list(state, wid)[0]["auditId"]


def scope_form(**changes) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": [], **changes}


def invoke(state: Path, *args: str):
    return runner.invoke(app, ["--state", str(state), *args])


def test_workspace_create_show_and_list(tmp_path):
    state = tmp_path / "state"
    repo = source_repo(tmp_path / "src")

    created = invoke(state, "workspace", "create", str(repo), "--template", "python", "--json")

    assert created.exit_code == 0, created.output
    wid = json.loads(created.output)["workspaceId"]
    shown = json.loads(invoke(state, "workspace", "show", wid, "--json").output)
    assert shown["workspaceId"] == wid and shown["template"] == "python" and shown["clean"] is True
    listed = invoke(state, "workspace", "list")
    assert listed.exit_code == 0 and wid in listed.output and str(repo.resolve()) in listed.output
    assert wid not in invoke(state, "workspace", "list", "--repo", str(tmp_path / "elsewhere")).output
    assert f"workspaceId  {wid}\n" in invoke(state, "workspace", "show", wid).output


def test_workspace_show_reports_an_unknown_workspace(tmp_path):
    result = invoke(tmp_path / "state", "workspace", "show", "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7")

    assert result.exit_code == 2 and "Workspace not found" in result.output


def test_scope_save_and_show(saved, tmp_path):
    state, wid = saved
    path = tmp_path / "form.json"
    path.write_text(json.dumps(scope_form()))

    saved_result = invoke(state, "scope", "save", wid, str(path), "--json")
    assert saved_result.exit_code == 0, saved_result.output
    assert json.loads(saved_result.output)["status"] == "saved"
    shown = json.loads(invoke(state, "scope", "show", wid, "--json").output)
    assert shown["status"] == "saved" and shown["approval"]["status"] == "needs-approval"


def test_scope_save_reports_an_invalid_scope_with_exit_1(saved, tmp_path):
    state, wid = saved
    broken = manifest()
    broken["components"][0]["paths"] = ["src/missing.rs"]
    path = tmp_path / "form.json"
    path.write_text(json.dumps(scope_form(manifest=broken)))

    result = invoke(state, "scope", "save", wid, str(path), "--json")

    assert result.exit_code == 1, result.output
    assert json.loads(result.output)["status"] == "invalid"


@pytest.mark.parametrize("form, detail", [
    (scope_form(summary=""), "summary must be one line"),
    ({"summary": SUMMARY, "plan": PLAN, "manifest": manifest()}, "FORM must be a JSON object"),
])
def test_scope_save_refuses_a_bad_form(saved, tmp_path, form, detail):
    state, wid = saved
    path = tmp_path / "form.json"
    path.write_text(json.dumps(form))

    result = invoke(state, "scope", "save", wid, str(path))

    assert result.exit_code == 2 and detail in result.output


def test_scope_approve_needs_a_terminal_and_records_nothing(saved):
    state, wid = saved

    result = invoke(state, "scope", "approve", wid)

    assert result.exit_code == 2 and "interactive terminal" in result.output
    assert decisions.read(state) == []
    assert pending_tokens(state) == []


def test_scope_approve_prints_the_review_and_records_the_terminal_actor(saved, operator):
    state, wid = saved
    dry_run(state, wid)

    result = invoke(state, "scope", "approve", wid)

    assert result.exit_code == 0, result.output
    assert "--- audit-scope.json" in result.output and "--- dry-run.json" in result.output
    assert "Scope approved" in result.output
    [entry] = decisions.read(state)
    assert entry["kind"] == decisions.SCOPE_APPROVAL and entry["actor"] == "cli_tty"
    assert json.loads(invoke(state, "scope", "show", wid, "--json").output)["approval"]["status"] == "approved"


def test_audit_start_without_wait_prints_the_snapshot(saved, stub_child):
    state, wid = saved
    approve(state, wid)
    stub_child("complete")

    started = invoke(state, "audit", "start", wid, "--json")

    assert started.exit_code == 0, started.output
    snapshot = json.loads(started.output)
    assert re.fullmatch(r"[0-9a-f]{32}", snapshot["auditId"]) and snapshot["workspaceId"] == wid
    assert snapshot["status"] in ("queued", "running", "completed")
    assert wait_terminal(state, snapshot["auditId"])["status"] == "completed"


def test_audit_start_refuses_an_unapproved_scope(saved):
    state, wid = saved

    result = invoke(state, "audit", "start", wid)

    assert result.exit_code == 2 and "Approve the current scope at Gate A" in result.output


def test_audit_start_checks_the_time_limit(saved):
    state, wid = saved

    result = invoke(state, "audit", "start", wid, "--time", "30")

    assert result.exit_code == 2 and "between 60 and 3600" in result.output


@pytest.mark.parametrize("mode, code, status", [("complete", 0, "completed"), ("plan", 3, "completed"),
                                                ("fail", 2, "failed")])
def test_audit_start_wait_exits_with_the_child_code(saved, stub_child, mode, code, status):
    state, wid = saved
    approve(state, wid)
    stub_child(mode)

    result = invoke(state, "audit", "start", wid, "--wait")

    assert result.exit_code == code, result.output
    assert '"type"' in result.output and f"status  {status}" in result.output
    assert f"exitCode  {code}" in result.output


def test_ctrl_c_requests_a_cancel_and_keeps_waiting(tmp_path, monkeypatch):
    started, cancelled, polls = [], [], []
    monkeypatch.setattr(service, "audit_start", lambda state, aid, wid, seconds=1800, *, backend, cost_cap=None,
                        runner_guard: started.append(aid) or {"auditId": aid, "status": "running"})
    monkeypatch.setattr(service, "audit_cancel", lambda state, aid: cancelled.append(aid) or {})
    monkeypatch.setattr(service, "audit_get", lambda state, aid: {"auditId": aid, "status": "canceled",
                                                                  "exitCode": 130})

    def events(state, aid, after=0, limit=1000):
        polls.append(after)
        if len(polls) == 1:
            raise KeyboardInterrupt
        return {"events": [{"seq": 1, "type": "phase", "name": "finished"}], "next": 1, "done": True}

    monkeypatch.setattr(service, "audit_events", events)

    result = invoke(tmp_path / "state", "audit", "start", "a" * 8, "--wait")

    assert result.exit_code == 130, result.output
    assert cancelled == started and len(started) == 1
    assert polls == [0, 0]


def test_audit_status_result_and_list(completed):
    state, wid, aid = completed

    status = json.loads(invoke(state, "audit", "status", aid, "--json").output)
    assert status["status"] == "completed" and status["exitCode"] == 0
    result = json.loads(invoke(state, "audit", "result", aid, "--json").output)
    assert [rule["obligationId"] for rule in result["rules"]] == [CHOICE_TARGET]
    assert result["rules"][0]["decision"] == {"status": "none"}
    listed = invoke(state, "audit", "list", wid)
    assert listed.exit_code == 0 and f"{aid}  completed" in listed.output
    assert invoke(state, "audit", "status", aid).output.count("status  completed") == 1


def test_audit_cancel_of_a_finished_audit_is_a_no_op(completed):
    state, _, aid = completed

    result = json.loads(invoke(state, "audit", "cancel", aid, "--json").output)

    assert result["status"] == "completed"


def test_rule_decide_needs_a_terminal_and_records_nothing(completed):
    state, _, aid = completed

    result = invoke(state, "rule", "decide", aid, CHOICE_TARGET, "approve")

    assert result.exit_code == 2 and "interactive terminal" in result.output
    assert [entry["kind"] for entry in decisions.read(state)] == [decisions.SCOPE_APPROVAL]
    assert pending_tokens(state) == []


def test_rule_decide_records_the_terminal_actor(completed, operator):
    state, _, aid = completed

    result = invoke(state, "rule", "decide", aid, CHOICE_TARGET, "suggest", "--reason", "Tighten the cancel rule")

    assert result.exit_code == 0, result.output
    assert "Rule XCHG-002 of audit" in result.output
    entry = decisions.read(state)[-1]
    assert entry["kind"] == decisions.RULE_DECISION and entry["choice"] == "suggest"
    assert entry["reason"] == "Tighten the cancel rule" and entry["actor"] == "cli_tty"
    decided = json.loads(invoke(state, "audit", "result", aid, "--json").output)["rules"][0]["decision"]
    assert decided["status"] == "suggest"


def test_rule_decide_refuses_a_suggestion_without_a_reason(completed, operator):
    state, _, aid = completed

    result = invoke(state, "rule", "decide", aid, CHOICE_TARGET, "suggest")

    assert result.exit_code == 2 and "Invalid rule decision reason" in result.output


def test_rule_decide_refuses_an_obligation_outside_the_audit(completed, operator):
    state, _, aid = completed

    result = invoke(state, "rule", "decide", aid, "XCHG-001", "approve")

    assert result.exit_code == 2 and "not in this audit" in result.output


def test_runner_and_image_commands_print_the_active_audit_refusal(saved, stub_child, tmp_path):
    state, wid = saved
    approve(state, wid)
    stub_child("hang")
    aid = json.loads(invoke(state, "audit", "start", wid, "--json").output)["auditId"]
    try:
        for args in (("runner", "start"), ("image", "build", "--repo", str(tmp_path / "src"))):
            result = invoke(state, *args)
            assert result.exit_code == 2, result.output
            assert json.loads(result.output)["detail"].startswith("The runner queue is not empty")
            assert "Traceback" not in result.output
    finally:
        invoke(state, "audit", "cancel", aid)
        assert wait_terminal(state, aid)["status"] in ("canceled", "interrupted")


@pytest.mark.parametrize("args", [
    ["check", "--audit-scope", "scope.json"],
    ["check", "--whole-repo"],
    ["--audit-scope", "scope.json"],
    ["--whole-repo"],
])
def test_deleted_flags_are_rejected(tmp_path, args):
    result = runner.invoke(app, ["--state", str(tmp_path / "state"), *args])

    assert result.exit_code == 2 and "No such option" in result.output
