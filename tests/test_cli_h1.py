"""The H1 CLI: scope draft, dry-run, show --form, diff and the approval refusal without a dry run.

No Docker or model runs here. The image build and the runner and Claude preflights are faked, the agent is a canned
answer and the worker is a fake, as in test_service_s1.py. The fakes come from the S1 service tests.
"""

import json
import subprocess

import pytest
from test_scope_draft import FakeAgent, succeeded, write
from test_service_s1 import (  # noqa: F401 - fakes is the autouse fixture the S1 service tests use
    PLAN,
    SUMMARY,
    PassingWorker,
    approve,
    fakes,
    manifest,
    source_repo,
)
from typer.testing import CliRunner

from mentat import cli, decisions, scope, scope_draft, service, worker_docker, workspace
from mentat.cli import app

runner = CliRunner()


class FailingWorker:
    """Every check exits 1 with a FAILED line, so each check is failed and no obligation is predicted to pass."""

    def run(self, repo, rev, argv, *, timeout_seconds):
        return {"status": "failed", "returncode": 1, "stdout": "FAILED engine\n", "stderr": "",
                "revision": rev, "tools": {"runner": "fake"}}


def scope_form(**changes) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": [], **changes}


def invoke(state, *args: str):
    return runner.invoke(app, ["--state", str(state), *args])


@pytest.fixture
def saved(tmp_path):
    """A workspace whose scope is saved at HEAD and not yet approved: (state, wid)."""
    state = tmp_path / "state"
    wid = workspace.create(state, source_repo(tmp_path / "src"), "rust")["workspaceId"]
    assert scope.save(state, wid, scope_form())["status"] == "saved"
    return state, wid


@pytest.fixture(autouse=True)
def claude_ready(monkeypatch):
    monkeypatch.setattr(scope_draft, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5",
                                                               "detail": "Signed in to Claude"})


@pytest.fixture
def answer(monkeypatch):
    """Set the canned agent answer the draft command gets: the CLI builds the agent itself."""
    def use(changes):
        monkeypatch.setattr(scope_draft, "ClaudeAgent", lambda: FakeAgent(succeeded(changes)))

    return use


@pytest.fixture
def worker(monkeypatch):
    """Set the fake worker the dry run gets in place of the Docker worker."""
    def use(fake):
        monkeypatch.setattr(worker_docker, "DockerWorker", lambda profile: fake)

    return use


@pytest.fixture
def operator(monkeypatch):
    monkeypatch.setattr(cli, "_require_terminal", lambda: None)
    monkeypatch.setattr(cli, "operator_confirm", lambda message: None)


def test_scope_draft_stores_a_valid_draft_and_exits_0(saved, answer):
    state, wid = saved
    answer([write(json.dumps(scope_form(summary="Exchange coverage audit, drafted")))])

    result = invoke(state, "scope", "draft", wid, "--json")

    assert result.exit_code == 0, result.output
    drafted = json.loads(result.output)
    assert drafted["workspaceId"] == wid and drafted["status"] == "valid" and drafted["errors"] == []
    assert service.scope_get(state, wid)["draft"]["status"] == "valid"


def test_scope_draft_exits_1_when_the_draft_is_invalid(saved, answer):
    state, wid = saved
    broken = manifest()
    broken["components"][0]["paths"] = ["src/missing.rs"]
    answer([write(json.dumps(scope_form(manifest=broken)))])

    result = invoke(state, "scope", "draft", wid)

    assert result.exit_code == 1, result.output
    assert "status  invalid" in result.output and "errors" in result.output


def test_scope_draft_refuses_when_claude_is_not_signed_in_and_gives_the_reason(saved, monkeypatch):
    state, wid = saved
    monkeypatch.setattr(scope_draft, "claude_status",
                        lambda: {"installed": True, "signedIn": False, "model": "claude-haiku-5-5",
                                 "detail": "Not signed in: run Sign In to Claude"})

    result = invoke(state, "scope", "draft", wid, "--json")

    assert result.exit_code == 2, result.output
    refused = json.loads(result.output)
    assert refused["status"] == "incomplete" and refused["detail"] == "Not signed in: run Sign In to Claude"
    assert "next_action" not in refused


def test_scope_dry_run_prints_check_result_exit_and_each_predicted_verdict(saved, worker):
    state, wid = saved
    worker(PassingWorker())

    result = invoke(state, "scope", "dry-run", wid)

    assert result.exit_code == 0, result.output
    lines = result.output.splitlines()
    assert lines[:3] == ["Check  pass", "Result  passed 2, failed 0, incomplete 0", "Exit  0"]
    assert lines[3:] == [
        "XCHG-001  sh scripts/run-suite.sh x001  pass",
        "XCHG-002  sh scripts/run-suite.sh x002  pass",
    ]
    assert service.scope_get(state, wid)["dryRun"]["status"] == "done"


def test_scope_dry_run_json_carries_the_counts_and_obligations(saved, worker):
    state, wid = saved
    worker(PassingWorker())

    dry = json.loads(invoke(state, "scope", "dry-run", wid, "--json").output)

    assert dry["status"] == "pass" and dry["passed"] == 2 and dry["failed"] == 0
    assert [obligation["id"] for obligation in dry["obligations"]] == ["XCHG-001", "XCHG-002"]


def witnessed_manifest() -> dict:
    """Each obligation witnessed by its own check: exit 1 with the FAILED line is a violation."""
    form = manifest()
    for obligation, command in zip(form["obligations"], PLAN, strict=True):
        obligation["witness"] = {"command": command, "exit_code": 1, "stdout_line": "FAILED engine"}
    return form


def test_scope_dry_run_exits_1_when_every_failure_matches_its_witness(saved, worker):
    state, wid = saved
    assert scope.save(state, wid, scope_form(manifest=witnessed_manifest()))["status"] == "saved"
    worker(FailingWorker())

    result = invoke(state, "scope", "dry-run", wid)

    assert result.exit_code == 1, result.output
    assert "Check  violation" in result.output and "failed 2" in result.output


def test_scope_dry_run_exits_2_when_a_failure_matches_no_witness(saved, worker):
    state, wid = saved
    worker(FailingWorker())

    result = invoke(state, "scope", "dry-run", wid)

    assert result.exit_code == 2, result.output
    assert "Check  incomplete" in result.output and "failed 2" in result.output


def test_show_saved_form_on_a_stale_scope_is_an_error(saved):
    state, wid = saved
    copy = workspace.get(state, wid)["copy"]
    subprocess.run(
        ["git", "-C", copy, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
         "commit", "--allow-empty", "-qm", "move HEAD"],
        check=True,
    )

    result = invoke(state, "scope", "show", wid, "--form", "saved")

    assert result.exit_code != 0
    assert "save the scope again" in result.output
    assert "KeyError" not in result.output


def test_scope_dry_run_reports_a_scope_that_moved_after_its_run_as_an_error(saved, worker, monkeypatch):
    state, wid = saved
    worker(PassingWorker())
    run = service.scope_dry_run

    def run_then_edit(state, wid, operation_id, **kwargs):
        counts = run(state, wid, operation_id, **kwargs)
        assert scope.save(state, wid, scope_form(summary="Exchange coverage audit, edited"))["status"] == "saved"
        return counts

    monkeypatch.setattr(service, "scope_dry_run", run_then_edit)

    result = invoke(state, "scope", "dry-run", wid)

    assert result.exit_code == 2, result.output
    assert "The scope changed after the dry run; run it again" in result.output
    assert "KeyError" not in result.output


def test_scope_dry_run_refuses_an_unsaved_scope_with_exit_2(tmp_path, worker):
    state = tmp_path / "state"
    wid = workspace.create(state, source_repo(tmp_path / "src"), "rust")["workspaceId"]
    worker(PassingWorker())

    result = invoke(state, "scope", "dry-run", wid)

    assert result.exit_code == 2 and "Save the scope before approving it" in result.output


def test_scope_show_form_saved_prints_a_form_that_save_accepts(saved, tmp_path):
    state, wid = saved
    printed = invoke(state, "scope", "show", wid, "--form", "saved")

    assert printed.exit_code == 0, printed.output
    form = json.loads(printed.output)
    assert set(form) == {"summary", "plan", "manifest", "requirements"} and form["summary"] == SUMMARY
    path = tmp_path / "form.json"
    path.write_text(printed.output)
    saved_again = invoke(state, "scope", "save", wid, str(path), "--json")
    assert saved_again.exit_code == 0, saved_again.output
    assert json.loads(saved_again.output)["committed"] is False


def test_scope_show_form_draft_prints_the_stored_draft_form(saved, answer):
    state, wid = saved
    drafted = scope_form(summary="Exchange coverage audit, drafted")
    answer([write(json.dumps(drafted))])
    invoke(state, "scope", "draft", wid)

    result = invoke(state, "scope", "show", wid, "--form", "draft")

    assert result.exit_code == 0, result.output
    assert json.loads(result.output) == service.scope_get(state, wid)["draft"]["form"]
    assert json.loads(result.output)["summary"] == drafted["summary"]


def test_scope_show_form_draft_without_a_draft_exits_2(saved):
    state, wid = saved

    result = invoke(state, "scope", "show", wid, "--form", "draft", "--json")

    assert result.exit_code == 2 and "There is no draft scope" in json.loads(result.output)["detail"]


def test_scope_show_form_approved_prints_the_approved_form(saved, worker):
    state, wid = saved
    worker(PassingWorker())
    approve(state, wid)

    result = invoke(state, "scope", "show", wid, "--form", "approved")

    assert result.exit_code == 0, result.output
    assert set(json.loads(result.output)) == {"summary", "plan", "manifest", "requirements"}


def test_scope_diff_against_the_draft_lists_the_changes(saved, answer):
    state, wid = saved
    answer([write(json.dumps(scope_form(summary="Exchange coverage audit, drafted")))])
    invoke(state, "scope", "draft", wid)

    result = invoke(state, "scope", "diff", wid, "--json")

    assert result.exit_code == 0, result.output
    assert json.loads(result.output) == {"changes": [
        {"path": "summary", "before": SUMMARY, "after": "Exchange coverage audit, drafted"},
    ]}


def test_scope_diff_against_approved_without_an_approval_exits_2(saved):
    state, wid = saved

    result = invoke(state, "scope", "diff", wid, "--against", "approved", "--json")

    assert result.exit_code == 2 and "The scope is not approved" in json.loads(result.output)["detail"]


def test_scope_diff_rejects_an_unknown_side(saved):
    state, wid = saved

    result = invoke(state, "scope", "diff", wid, "--against", "saved")

    assert result.exit_code == 2


def test_scope_approve_refuses_without_a_dry_run_and_records_nothing(saved, operator):
    state, wid = saved

    result = invoke(state, "scope", "approve", wid)

    assert result.exit_code == 2 and "Run the dry run before approving this scope" in result.output
    assert decisions.read(state) == []
