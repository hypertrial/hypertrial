"""Bare `mentat` and `mentat check`, exercised with a fake agent and worker. No network."""

import errno
import hashlib
import inspect
import json
import os
import re
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

import pytest
from fakes import FakeWorker, pinned
from typer.testing import CliRunner

from mentat import autonomy_runtime as runtime
from mentat import keychain, local_command, local_report, report_html
from mentat.autonomy_config import MODEL, default_config, validate_config
from mentat.autonomy_policy import pin_local_trial_policy, private_store
from mentat.autonomy_state import Store
from mentat.cli import app

KEY = "sk-local-fixture-0123456789"
SMALL = {"input_tokens": 1000, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 100}  # $0.0015
LARGE = {"input_tokens": 100_000, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 10_000}  # $0.15
runner = CliRunner()


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout


def new_repo(path):
    path.mkdir(parents=True)
    git(path, "init", "-q")
    git(path, "config", "user.name", "Test")
    git(path, "config", "user.email", "test@example.com")
    return path


def succeeded(usage):
    return {"status": "succeeded", "result": {"decision": "accept"}, "events": [{"type": "response.completed", "usage": usage}],
            "session_id": "resp_1", "model": MODEL, "backend": "responses"}


def failed(usage=None):
    return {"status": "failed", "error": "boom", "events": [], "session_id": None, "model": MODEL,
            "backend": "responses", "usage": usage}


class FakeAgent:
    """Stands in for ResponsesAgent; every call runs behave() and no request leaves the process."""

    def __init__(self, behave):
        self.behave = behave
        self.calls = 0
        self.cancelled = False
        self._lock = threading.Lock()

    def run(self, repo, job, output_dir, *, timeout_seconds):
        with self._lock:
            self.calls += 1
        return self.behave()

    def cancel_all(self):
        self.cancelled = True


@pytest.fixture
def home(tmp_path, monkeypatch):
    path = (tmp_path / "home").resolve()
    path.mkdir()
    monkeypatch.setenv("HOME", str(path))
    monkeypatch.delenv("XDG_STATE_HOME", raising=False)
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": True, "source": "keychain", "last4": KEY[-4:]})
    monkeypatch.setattr("mentat.autonomy.current_tool_identity", lambda: {})
    monkeypatch.setattr(local_command, "DockerWorker", FakeWorker)
    monkeypatch.setattr(local_command, "runner_ready", lambda config: None)
    monkeypatch.setattr(local_command, "runner_unshared", lambda: None)  # the test runner never probes a live runner
    monkeypatch.setattr(local_command, "default_config", lambda repo: pinned(default_config(repo)))
    return path


@pytest.fixture
def project(tmp_path, home, monkeypatch):
    repo = new_repo(tmp_path.resolve() / "project")
    (repo / "app.py").write_text("print('hi')\n")
    (repo / "Makefile").write_text("check:\n\ttrue\n")
    (repo / ".gitignore").write_text("*.log\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    monkeypatch.chdir(repo)
    return repo


def use_agent(monkeypatch, behave):
    agent = FakeAgent(behave)
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: agent)
    return agent


def call(meter):
    return meter.run(Path("."), {}, Path("."), timeout_seconds=5)


def meter_with(behave, cap):
    agent = FakeAgent(behave)
    stops = []
    meter = local_command.CostCap(agent, cap, lambda: stops.append(True), lambda: False, backend="responses")
    return meter, agent, stops


def scripted(*results):
    queue = list(results)
    return lambda: queue.pop(0)


CODEX_USAGE = {"input_tokens": 18415, "cached_input_tokens": 0, "cache_write_input_tokens": 0,
               "output_tokens": 5, "reasoning_output_tokens": 0}
CODEX_TOKENS = 18420  # input_tokens + output_tokens of CODEX_USAGE


def codex_succeeded(*usages):
    events = [{"type": "thread.started", "thread_id": "thread"}, {"type": "turn.started"}]
    events += [{"type": "turn.completed", "usage": usage} for usage in usages]
    return {"status": "succeeded", "result": {"decision": "accept"}, "events": events, "session_id": "thread",
            "model": MODEL, "backend": "codex"}


def codex_failed(error):
    return {"status": "failed", "error": error, "events": [], "session_id": None, "model": MODEL,
            "backend": "codex"}


def codex_meter_with(behave, stopping=lambda: False):
    agent = FakeAgent(behave)
    stops = []
    meter = local_command.CostCap(agent, None, lambda: stops.append(True), stopping, backend="codex")
    return meter, agent, stops


def use_codex(monkeypatch, behave):
    agent = FakeAgent(behave)
    monkeypatch.setattr(local_command, "CodexAgent", lambda: agent)
    monkeypatch.setattr(local_command, "codex_ready", lambda: None)
    return agent


# Codex metering: tokens from turn.completed events, no dollar cap, plan limits end the run

def test_codex_tokens_come_from_turn_completed_events_only():
    def behave():
        return {**codex_succeeded(CODEX_USAGE), "events": [
            {"type": "turn.started", "usage": CODEX_USAGE}, {"type": "turn.completed", "usage": CODEX_USAGE}]}
    meter, _, stops = codex_meter_with(behave)
    assert call(meter)["status"] == "succeeded"
    assert meter.report() == {"cap": None, "tokens": CODEX_TOKENS, "calls": 1, "unmetered": 0, "cancelled": 0,
                              "failed": 0, "in_flight": 0, "capped": False, "reason": None}
    assert stops == []


def test_codex_has_no_cost_cap_so_no_call_is_refused_or_counts_toward_mapping_share():
    huge = {**CODEX_USAGE, "input_tokens": 10**12}
    meter, agent, stops = codex_meter_with(lambda: codex_succeeded(huge))
    for _ in range(3):
        assert call(meter)["status"] == "succeeded"
    assert agent.calls == 3 and stops == []
    assert not meter.mapping_share_spent()


@pytest.mark.parametrize("behave", [
    lambda: {**codex_succeeded(), "events": [{"type": "turn.started"}]},
    lambda: codex_succeeded(None),
    lambda: codex_succeeded({"input_tokens": "many", "output_tokens": 1}),
])
def test_codex_succeeded_call_without_usage_is_unmetered_and_stops_the_run(behave):
    meter, _, stops = codex_meter_with(behave)
    result = call(meter)
    assert result["status"] == "failed" and result["error"] == "usage not reported"
    assert meter.report()["reason"] == "usage not reported" and meter.report()["unmetered"] == 1
    assert stops == [True]
    assert local_command._verdict("completed", meter, interrupted=False, timed_out=False)[0] == 2


def test_codex_failed_call_reports_no_tokens_and_counts_as_failed():
    meter, _, stops = codex_meter_with(lambda: codex_failed("boom"))
    call(meter)
    assert meter.report()["failed"] == 1 and meter.report()["tokens"] == 0 and stops == []


@pytest.mark.parametrize("error", [
    "You've hit your usage limit. Upgrade to Plus.",
    "Rate limit reached for this plan",
    "RATE LIMIT exceeded",
])
def test_codex_plan_limit_stops_new_calls_and_exits_three(error):
    meter, agent, stops = codex_meter_with(scripted(codex_failed(error), codex_succeeded(CODEX_USAGE)))
    assert call(meter)["status"] == "failed"
    assert stops == [True] and meter.plan_limited
    refused = call(meter)
    assert refused == {"status": "failed", "error": "ChatGPT plan usage or rate limit reached", "events": [],
                       "session_id": None, "model": MODEL, "backend": "codex"}
    assert agent.calls == 1
    assert local_command._verdict("blocked", meter, interrupted=False, timed_out=False) == (3, None)


def test_a_failure_without_a_limit_message_is_not_a_plan_limit():
    meter, _, stops = codex_meter_with(lambda: codex_failed("model exploded"))
    call(meter)
    assert not meter.plan_limited and stops == []


def test_cancelled_codex_call_is_counted_as_cancelled_not_failed():
    meter, _, _ = codex_meter_with(lambda: {**codex_failed("operation cancelled"), "cancelled": True},
                                   stopping=lambda: True)
    call(meter)
    assert meter.report()["cancelled"] == 1 and meter.report()["failed"] == 0


def test_codex_result_returned_to_the_coordinator_carries_no_secret_and_is_bounded():
    error = "Authorization: Bearer abc.def.ghi failed with key sk-abc12345 " + "detail " * 100
    meter, _, _ = codex_meter_with(lambda: codex_failed(error))
    returned = call(meter)
    assert returned["status"] == "failed" and returned["backend"] == "codex"
    assert "abc.def.ghi" not in returned["error"] and "sk-abc12345" not in returned["error"]
    assert len(returned["error"]) <= 300


def test_codex_redaction_respects_a_word_boundary():
    text = "risk-management and disk-sk-x are unchanged"
    meter, _, _ = codex_meter_with(lambda: codex_failed(text))
    assert call(meter)["error"] == text and meter.first_error == text


def test_codex_redacts_a_key_or_jwt_after_an_underscore_or_hyphen():
    secrets = ("sk-abc12345678", "eyJhbGciOiJ.eyJzdWIi.c2lnbmF0dXJl")
    meter, _, _ = codex_meter_with(lambda: codex_failed(f"KEY_{secrets[0]} and x-{secrets[1]} rejected"))
    error = call(meter)["error"]
    assert not any(secret in error for secret in secrets) and "rejected" in error


def test_codex_redacts_jwt_and_json_quoted_secrets_and_keeps_their_keys():
    error = 'token eyJhbGciOiJI.eyJzdWIiOiIx.c2lnbmF0dXJl and {"access_token": "tok_12345", "model": "gpt"}'
    meter, _, _ = codex_meter_with(lambda: codex_failed(error))
    returned = call(meter)["error"]
    assert "eyJhbGciOiJI" not in returned and "tok_12345" not in returned
    assert '"access_token": "[redacted]"' in returned and '"model": "gpt"' in returned


@pytest.mark.parametrize("error, leaked", [
    ("Authorization: [redacted] abc123opaque rejected", "abc123opaque"),  # as CodexAgent's own redaction leaves it
    ('{"access_token": "abc\\"def-tail"}', "def-tail"),
    ('{"client_secret": "s3cretvalue", "password": "hunter22"}', "s3cretvalue"),
    ('{"client_secret": "s3cretvalue", "password": "hunter22"}', "hunter22"),
])
def test_codex_redaction_covers_pre_redacted_headers_and_escaped_or_other_json_secrets(error, leaked):
    meter, _, _ = codex_meter_with(lambda: codex_failed(error))
    assert leaked not in call(meter)["error"] and leaked not in meter.first_error


def test_codex_redaction_leaves_ordinary_bearer_prose_and_json_delimiters():
    meter, _, _ = codex_meter_with(lambda: codex_failed('the bearer of this note {"msg":"Bearer abcdefgh1234"}'))
    assert call(meter)["error"] == 'the bearer of this note {"msg":"[redacted]"}'


def test_codex_plan_limit_is_detected_beyond_the_shown_length():
    meter, _, _ = codex_meter_with(lambda: codex_failed("x" * 400 + " usage limit"))
    call(meter)
    assert meter.plan_limited is True


def test_codex_failure_text_stays_out_of_the_terminal_report_and_state(project, home, tmp_path, monkeypatch, capsys):
    secrets = ("abc.def.ghi", "sk-abc12345")
    use_codex(monkeypatch, lambda: codex_failed("Authorization: Bearer abc.def.ghi and sk-abc12345 rejected"))
    state = tmp_path.resolve() / "state"
    code = local_command.run(state, cost_cap=None, seconds=1800, backend="codex")
    out, err = capsys.readouterr()
    assert code == 2, out + err
    for path in [*(project / ".mentat").iterdir(), *state.rglob("*")]:
        if path.is_file():
            content = path.read_bytes()
            assert not any(secret.encode() in content for secret in secrets), path.name
    assert not any(secret in out + err for secret in secrets)


def test_codex_failure_text_is_redacted_and_bounded_before_it_is_shown():
    secret = "sk-proj-abcdef1234567890"
    error = f"turn failed with {secret} and Bearer abc.def.ghi " + "detail " * 100
    meter, _, _ = codex_meter_with(lambda: codex_failed(error))
    call(meter)
    assert secret not in meter.first_error and "abc.def.ghi" not in meter.first_error
    assert meter.first_error.startswith("turn failed with [redacted] and [redacted]")
    assert len(meter.first_error) <= 300


# Codex end to end, with the CLI preflight and agent faked

def test_codex_run_meters_tokens_and_prints_them_instead_of_dollars(project, home, tmp_path, monkeypatch, capsys):
    agent = use_codex(monkeypatch, lambda: codex_succeeded(CODEX_USAGE))
    state = tmp_path.resolve() / "state"

    code = local_command.run(state, cost_cap=None, seconds=1800, backend="codex")

    out, err = capsys.readouterr()
    assert code == 0, out + err
    assert agent.calls > 0
    assert "Using Codex CLI with ChatGPT sign-in" in out and "OPENAI_API_KEY" not in out
    assert "Spent" not in out and f"Used {CODEX_TOKENS * agent.calls} tokens" in out
    report = json.loads((project / ".mentat" / "report.json").read_text())
    assert (report["backend"], report["model"]) == ("codex", MODEL)
    assert report["cost"]["cap"] is None and report["cost"]["tokens"] == CODEX_TOKENS * agent.calls


def test_codex_local_run_calls_the_pinned_model_at_high_effort_and_cannot_omit_it(project, home, tmp_path, monkeypatch):
    calls = []

    def execute(self, argv, **kwargs):
        calls.append(argv)
        raise RuntimeError("stopped by the test before any model answer")

    features = "\n".join(f"{f} stable true" for f in ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host"))
    monkeypatch.setattr(local_command, "codex_ready", lambda: None)
    monkeypatch.setattr(runtime, "_codex_login_mode", lambda env: "chatgpt")
    real_run = runtime._run

    def fake_run(argv, **kwargs):  # the Codex probes only; git runs for real
        if argv[0] != "codex":
            return real_run(argv, **kwargs)
        if argv[1:] == ["--version"]:
            return "codex-cli " + runtime.CODEX_VERSION
        return "--ignore-user-config --disable" if "--help" in argv else features

    monkeypatch.setattr(runtime, "_run", fake_run)
    monkeypatch.setattr(runtime.CodexAgent, "_execute", execute)
    local_command.run(tmp_path.resolve() / "state", cost_cap=None, seconds=1800, backend="codex")

    argv = calls[0]
    assert argv[argv.index("--model") + 1] == MODEL and argv.count("--model") == 1
    assert argv[argv.index("-c", argv.index("--model")) + 1] == 'model_reasoning_effort="high"'


def test_codex_plan_limit_run_exits_three_with_a_partial_report_and_a_gap(project, home, tmp_path, monkeypatch, capsys):
    use_codex(monkeypatch, lambda: codex_failed("You've hit your usage limit"))
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=None, seconds=1800, backend="codex")
    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "Stopped: ChatGPT plan usage or rate limit reached" in out
    report = json.loads((project / ".mentat" / "report.json").read_text())
    assert report["status"] == "partial" and report["stop"] == "ChatGPT plan usage or rate limit reached"
    assert {"source": "spend", "summary": "ChatGPT plan usage or rate limit reached; no further model calls were made"} in report["gaps"]


def test_codex_preflight_never_reads_the_api_key(project, home, tmp_path, monkeypatch, capsys):
    def forbidden(*args, **kwargs):
        raise AssertionError("the Codex backend must not read the API key")
    monkeypatch.setattr(local_command, "_auth_line", forbidden)
    monkeypatch.setattr(keychain, "status", forbidden)
    monkeypatch.setattr("mentat.autonomy_responses._api_key", forbidden)
    use_codex(monkeypatch, lambda: codex_succeeded(CODEX_USAGE))
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=None, seconds=1800, backend="codex")
    out, err = capsys.readouterr()
    assert code == 0, out + err
    assert KEY not in out + err


def test_codex_succeeded_call_without_usage_ends_the_run_with_exit_two(project, home, tmp_path, monkeypatch, capsys):
    use_codex(monkeypatch, lambda: codex_succeeded())
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=None, seconds=1800, backend="codex")
    out, err = capsys.readouterr()
    assert code == 2, out + err
    assert "could not be metered (usage not reported)" in err


def test_responses_report_names_its_backend_and_model(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    assert local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses") == 0
    report = json.loads((project / ".mentat" / "report.json").read_text())
    assert (report["backend"], report["model"], report["cost"]["cap"]) == ("responses", MODEL, 2.0)
    assert report["cost"]["tokens"] is None
    assert "Spent $0.00 of $2.00 cap" in capsys.readouterr().out


def test_codex_preflight_failure_is_one_line_before_any_snapshot(project, home, tmp_path, monkeypatch, capsys):
    def not_ready():
        raise RuntimeError("Codex CLI not found; install the codex command and put it on PATH")
    monkeypatch.setattr(local_command, "codex_ready", not_ready)
    state = tmp_path.resolve() / "state"

    code = local_command.run(state, cost_cap=None, seconds=1800, backend="codex")

    out, err = capsys.readouterr()
    assert code == 2 and out == ""
    assert err.strip() == "mentat: Codex CLI not found; install the codex command and put it on PATH"
    assert not (state / "local").exists()


CLAUDE_SIGNED_IN = {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"}


def test_claude_preflight_failure_is_one_line_before_any_snapshot(project, home, tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(local_command, "claude_status", lambda: {**CLAUDE_SIGNED_IN, "signedIn": False})
    state = tmp_path.resolve() / "state"

    code = local_command.run(state, cost_cap=2.0, seconds=1800, backend="claude")

    out, err = capsys.readouterr()
    assert code == 2 and out == ""
    assert err.strip() == "mentat: Sign in to Claude: run `ant auth login`"
    assert not state.exists()


def test_claude_report_names_its_backend_model_and_cap(project, home, tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(local_command, "claude_status", lambda: CLAUDE_SIGNED_IN)
    usage = {"input_tokens": 1000, "output_tokens": 100, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
    agent = FakeAgent(lambda: {**succeeded(usage), "backend": "claude", "model": "claude-haiku-5-5",
                               "events": [{"type": "message.completed", "usage": usage}]})
    efforts = []
    monkeypatch.setattr(local_command, "ClaudeAgent", lambda effort: efforts.append(effort) or agent)

    assert local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="claude") == 0
    assert efforts == ["high"]  # audits and checks run at high effort

    report = json.loads((project / ".mentat" / "report.json").read_text())
    assert (report["backend"], report["model"], report["cost"]["cap"]) == ("claude", "claude-haiku-5-5", 2.0)
    out = capsys.readouterr().out
    assert "Using Claude API with ant sign-in" in out
    assert "Spent $0.00 of $2.00 cap" in out


# Authentication source lines and key handling

def test_keychain_key_is_named_as_the_source(home):
    assert local_command._auth_line() == "Using the OpenAI API key from the macOS Keychain"


@pytest.mark.parametrize("status, text", [
    ({"present": False, "source": None, "last4": None},
     "no OpenAI API key in the macOS Keychain; run `mentat settings api-key set` or add the key in Duke Setup"),
    ({"present": False, "source": None, "last4": None, "error": "unlock your login keychain"},
     "unlock your login keychain"),
])
def test_missing_key_points_to_the_keychain_setting_without_a_value(project, home, monkeypatch, capsys, status, text):
    monkeypatch.setattr(keychain, "status", lambda _item: status)
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, backend="responses") == 2
    out, err = capsys.readouterr()
    assert out == ""
    assert err == f"mentat: {text}\n"
    assert "sk-" not in err


@pytest.mark.parametrize("reason, stop", [
    (None, None),
    ("cost cap reached", "cost cap"),
    ("ChatGPT plan usage or rate limit reached", "plan limit"),
    ("usage not reported", "failed"),
    ("usage unknown", "failed"),
    ("agent call raised", "failed"),
])
def test_cost_reason_maps_to_the_exit_stop_enum(reason, stop):
    assert local_command.exit_stop(reason) == stop


# Repository errors

def test_outside_a_repository_is_a_one_line_error(home, tmp_path, monkeypatch, capsys):
    outside = tmp_path / "outside"
    outside.mkdir()
    monkeypatch.chdir(outside)
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, backend="responses") == 2
    err = capsys.readouterr().err
    assert err.startswith("mentat: not inside a Git repository") and err.count("\n") == 1


def test_repository_without_commits_is_a_one_line_error(home, tmp_path, monkeypatch, capsys):
    empty = new_repo(tmp_path / "empty")
    monkeypatch.chdir(empty)
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, backend="responses") == 2
    assert "no commits yet" in capsys.readouterr().err


def test_missing_git_is_a_one_line_error(home, tmp_path, monkeypatch, capsys):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    monkeypatch.setenv("PATH", str(bin_dir))
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, backend="responses") == 2
    assert capsys.readouterr().err.startswith("mentat: git is not installed")


# Snapshot

def test_snapshot_copies_listed_files_and_leaves_the_user_repository_untouched(project, tmp_path):
    (project / "keep.txt").write_text("kept\n")
    (project / "gone.txt").write_text("gone\n")
    (project / "tool.sh").write_text("#!/bin/sh\n")
    os.chmod(project / "tool.sh", 0o755)
    os.symlink("app.py", project / "link")
    git(project, "add", ".")
    git(project, "commit", "-qm", "more")
    (project / "keep.txt").write_text("modified\n")
    (project / "gone.txt").unlink()
    (project / "new.txt").write_text("untracked\n")
    (project / "sub").mkdir()
    (project / "sub" / "nested.py").write_text("x = 1\n")
    (project / "debug.log").write_text("ignored\n")
    (project / "vendor").mkdir()
    git(project, "update-index", "--add", "--cacheinfo", f"160000,{git(project, 'rev-parse', 'HEAD').strip()},vendor")
    before = (
        git(project, "status", "--porcelain"), git(project, "count-objects", "-v"),
        (project / ".git" / "index").read_bytes(),
    )

    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)

    files = set(git(target, "ls-files").split())
    assert {"keep.txt", "new.txt", "sub/nested.py", "tool.sh", "link", "app.py"} <= files
    assert not files & {"gone.txt", "debug.log", "vendor"}
    assert (target / "keep.txt").read_text() == "modified\n"
    assert (target / "link").is_symlink() and os.readlink(target / "link") == "app.py"
    assert stat.S_IMODE((target / "tool.sh").stat().st_mode) & 0o111
    assert result["gaps"] == ["submodule not copied: vendor"]
    assert result["base"] == git(target, "rev-parse", "HEAD").strip()
    assert git(target, "status", "--porcelain") == ""
    assert git(target, "log", "-1", "--format=%an <%ae>") == "Mentat <mentat@localhost>\n"
    after = (
        git(project, "status", "--porcelain"), git(project, "count-objects", "-v"),
        (project / ".git" / "index").read_bytes(),
    )
    assert after == before


def _git_dir_bytes(repo):
    return {p.relative_to(repo / ".git"): p.read_bytes() for p in (repo / ".git").rglob("*") if p.is_file()}


def cite(repo, revision):
    (repo / ".mentat").mkdir(exist_ok=True)
    (repo / ".mentat" / "fas.json").write_text(json.dumps({"requirements": [
        {"id": "req", "citations": [{"path": "app.py", "revision": revision}]}]}))


def test_snapshot_commit_is_a_child_of_the_source_head(project, tmp_path):
    source_head = git(project, "rev-parse", "HEAD").strip()
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert git(target, "rev-list", "--parents", "-n", "1", "HEAD").split() == [result["base"], source_head]


def test_cited_ancestor_of_the_source_head_resolves_in_the_snapshot(project, tmp_path):
    cited = git(project, "rev-parse", "HEAD").strip()
    (project / "app.py").write_text("print('bye')\n")
    git(project, "commit", "-qam", "second")
    cite(project, cited)
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    local_command._snapshot(project, target, 1800)
    git(target, "cat-file", "-e", f"{cited}:app.py")
    assert git(target, "show", f"{cited}:app.py") == "print('hi')\n"
    git(target, "merge-base", "--is-ancestor", cited, "HEAD")


def test_checkout_without_commits_still_snapshots_as_a_root_commit(tmp_path):
    empty = new_repo(tmp_path / "empty")
    (empty / "app.py").write_text("x = 1\n")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(empty, target, 1800)
    assert git(target, "rev-list", "--parents", "-n", "1", "HEAD").split() == [result["base"]]
    assert "app.py" in git(target, "ls-files").split()


def test_snapshot_never_writes_to_the_source_repository(project, tmp_path):
    (project / "app.py").write_text("print('bye')\n")
    git(project, "commit", "-qam", "second")
    (project / "new.txt").write_text("untracked\n")
    cite(project, git(project, "rev-parse", "HEAD~1").strip())
    before = _git_dir_bytes(project)
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    local_command._snapshot(project, target, 1800)
    assert _git_dir_bytes(project) == before


def _commits(repo, count):
    """Commit app.py count times on top of the current HEAD; return every commit id, oldest first."""
    revisions = [git(repo, "rev-parse", "HEAD").strip()]
    for number in range(count):
        (repo / "app.py").write_text(f"print({number})\n")
        git(repo, "commit", "-qam", f"change {number}")
        revisions.append(git(repo, "rev-parse", "HEAD").strip())
    return revisions


def test_citation_of_head_minus_two_fetches_three_commits_and_resolves(project, tmp_path):
    revisions = _commits(project, 3)  # revisions[1] is HEAD~2
    cite(project, revisions[1])
    before = _git_dir_bytes(project)
    assert local_command._fetch_depth(project, revisions[3]) == 3
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    local_command._snapshot(project, target, 1800)
    assert _git_dir_bytes(project) == before
    assert git(target, "rev-list", "--count", "HEAD").strip() == "4"  # the snapshot commit and three fetched commits
    assert git(target, "rev-list", "--count", revisions[1]).strip() == "1"  # the cited commit is the shallow boundary
    git(target, "cat-file", "-e", f"{revisions[1]}:app.py")
    git(target, "merge-base", "--is-ancestor", revisions[1], "HEAD")
    with pytest.raises(subprocess.CalledProcessError):
        git(target, "cat-file", "-e", revisions[0])  # older than the cited depth
    assert not (target / ".git" / "FETCH_HEAD").exists()
    assert str(project).encode() not in b"".join(_git_dir_bytes(target).values())


def test_uncited_checkout_fetches_only_head(project, tmp_path):
    older = git(project, "rev-parse", "HEAD").strip()
    (project / "app.py").write_text("print('bye')\n")
    git(project, "commit", "-qam", "second")
    head = git(project, "rev-parse", "HEAD").strip()
    assert local_command._fetch_depth(project, head) == 1
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    local_command._snapshot(project, target, 1800)
    assert git(target, "rev-parse", "--is-shallow-repository").strip() == "true"
    assert git(target, "rev-list", "--count", head).strip() == "1"
    with pytest.raises(subprocess.CalledProcessError):
        git(target, "cat-file", "-e", older)
    assert not (target / ".git" / "FETCH_HEAD").exists()


@pytest.mark.parametrize("content", [b"{not json", b'{"requirements": []}', json.dumps(["a" * 40]).encode()])
def test_unparseable_or_uncited_fas_fetches_only_head(project, content):
    (project / "app.py").write_text("print('bye')\n")
    git(project, "commit", "-qam", "second")
    (project / ".mentat").mkdir()
    (project / ".mentat" / "fas.json").write_bytes(content)
    assert local_command._fetch_depth(project, git(project, "rev-parse", "HEAD").strip()) == 1


def test_citation_of_a_revision_outside_head_history_is_not_fetched(project, tmp_path):
    other = new_repo(tmp_path / "other")
    (other / "x.py").write_text("x = 1\n")
    git(other, "add", ".")
    git(other, "commit", "-qm", "elsewhere")
    foreign = git(other, "rev-parse", "HEAD").strip()
    cite(project, foreign)
    assert local_command._fetch_depth(project, git(project, "rev-parse", "HEAD").strip()) == 1


def test_paths_reached_through_a_symlinked_directory_are_not_read(project, tmp_path):
    outside = (tmp_path / "outside").resolve()
    outside.mkdir()
    (outside / "file.txt").write_text("outside the repository\n")
    (project / "dir").mkdir()
    (project / "dir" / "file.txt").write_text("inside\n")
    git(project, "add", ".")
    git(project, "commit", "-qm", "dir")
    (project / "dir" / "file.txt").unlink()
    (project / "dir").rmdir()
    os.symlink(outside, project / "dir")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert "dir/file.txt" not in git(target, "ls-files").split()
    assert os.readlink(target / "dir") == str(outside)  # the untracked link is copied, never followed
    assert result["gaps"] == ["not copied: dir/file.txt (under a symbolic link)"]


def test_dangling_workspace_config_symlink_is_refused_and_never_written_through(project, tmp_path):
    outside = (tmp_path / "outside.json").resolve()
    (project / ".mentat").mkdir()
    os.symlink(outside, project / ".mentat" / "workspace.json")
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "link")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    with pytest.raises(ValueError, match="regular file"):
        local_command._snapshot(project, target, 1800)
    assert not outside.exists()


def test_generated_config_uses_discovered_checks_and_validates(project, tmp_path):
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    config = json.loads((target / ".mentat" / "workspace.json").read_text())
    assert config["local_checks"] == [["make", "check"]] and config["worker_checks"] == []
    assert config["auto_merge"] is False and config["session_seconds"] == 1800
    assert validate_config(config) == config
    assert result["checks"] == "make check (Makefile)" and result["gaps"] == []


def test_repository_workspace_config_keeps_its_checks_and_takes_the_time_limit(project, tmp_path):
    custom = {**default_config(project), "session_seconds": 900, "local_checks": [["custom", "check"]]}
    (project / ".mentat").mkdir()
    (project / ".mentat" / "workspace.json").write_text(json.dumps(custom))
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "config")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert json.loads((target / ".mentat" / "workspace.json").read_text()) == {**custom, "session_seconds": 1800}
    assert result["checks"] == "repository .mentat/workspace.json"


def test_trusted_checks_pin_the_configured_checks(project, tmp_path):
    custom = {**pinned(default_config(project)), "local_checks": [["make", "check"]]}
    (project / ".mentat").mkdir()
    (project / ".mentat" / "workspace.json").write_text(json.dumps(custom))
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "config")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    base = local_command._snapshot(project, target, 1800)["base"]
    store = private_store(tmp_path.resolve() / "state", target)
    identity = {"base": base, "request_id": "local-test", "repair_paths": ()}
    with pytest.raises(ValueError, match="explicit trusted policy"):
        pin_local_trial_policy(store, target, identity)
    policy = pin_local_trial_policy(store, target, identity, trust_configured_checks=True)
    assert policy["mandatory_local_checks"] == [["make", "check"]]
    assert policy["mandatory_worker_checks"] == []


# Cost cap wrapper

def test_cost_sums_succeeded_and_failed_billed_calls():
    meter, _, stops = meter_with(scripted(succeeded(SMALL), failed(SMALL)), cap=10)
    assert call(meter)["status"] == "succeeded"
    assert call(meter)["status"] == "failed"
    report = meter.report()
    assert report == {"cap": 10, "spent": 0.003, "tokens": None, "calls": 2, "unmetered": 0, "cancelled": 0, "failed": 1,
                      "in_flight": 0, "capped": False, "reason": None, "reserve_settled": {"calls": 0, "dollars": 0.0}}
    assert stops == []


def test_cached_input_uses_the_cached_rate():
    cached = {"input_tokens": 1_000_000, "input_tokens_details": {"cached_tokens": 1_000_000}, "output_tokens": 0}
    meter, _, _ = meter_with(scripted(succeeded(cached)), cap=10)
    call(meter)
    assert meter.report()["spent"] == pytest.approx(0.05)


def test_cap_refuses_later_calls_and_stops_the_session():
    meter, agent, stops = meter_with(scripted(succeeded(LARGE)), cap=0.10)
    assert call(meter)["status"] == "succeeded"
    assert stops == [True]
    refused = call(meter)
    assert refused == {"status": "failed", "error": "cost cap reached", "events": [], "session_id": None,
                       "model": MODEL, "backend": "responses"}
    assert agent.calls == 1
    assert meter.report() == {"cap": 0.10, "spent": 0.15, "tokens": None, "calls": 1, "unmetered": 0, "cancelled": 0,
                              "failed": 0, "in_flight": 0, "capped": True, "reason": "cost cap reached",
                              "reserve_settled": {"calls": 0, "dollars": 0.0}}


def test_succeeded_call_without_usage_fails_closed():
    meter, _, stops = meter_with(scripted(succeeded(None)), cap=10)
    result = call(meter)
    assert result["status"] == "failed" and result["error"] == "usage not reported"
    # Unmetered spend fails closed, but it is not a budget stop, so it does not count as capped.
    assert meter.report()["reason"] == "usage not reported" and not meter.report()["capped"]
    assert stops == [True]


def test_malformed_usage_on_a_failed_billed_call_fails_closed():
    meter, _, stops = meter_with(scripted(failed({"input_tokens": "many"})), cap=10)
    assert call(meter)["error"] == "usage not reported"
    assert stops == [True]


def test_cancel_is_forwarded_to_the_agent():
    meter, agent, _ = meter_with(scripted(), cap=1)
    meter.cancel_all()
    assert agent.cancelled


def test_concurrent_calls_overshoot_only_by_the_worker_slots():
    def behave():
        time.sleep(0.02)
        return succeeded(SMALL)

    meter, agent, stops = meter_with(behave, cap=0.002)
    with ThreadPoolExecutor(max_workers=3) as pool:
        results = list(pool.map(lambda _: call(meter), range(8)))
    report = meter.report()
    assert report["capped"] and stops
    assert all(result["status"] in {"succeeded", "failed"} for result in results)
    assert agent.calls == report["calls"] <= 4
    assert report["spent"] == pytest.approx(report["calls"] * 0.0015)


# End-to-end runs with a fake agent

@pytest.fixture
def launches(monkeypatch):
    """Records each opener launch on a macOS-like platform; every other process and lookup runs for real."""
    state = SimpleNamespace(launched=[], xdg=True, error=None)
    real_popen, real_which = subprocess.Popen, shutil.which

    def popen(args, **kwargs):
        if args[0] in ("open", "xdg-open"):
            if state.error is not None:
                raise state.error
            state.launched.append((args, kwargs))
            return None
        return real_popen(args, **kwargs)

    def which(name, *args, **kwargs):
        if name == "xdg-open":
            return "/usr/bin/xdg-open" if state.xdg else None
        return real_which(name, *args, **kwargs)

    monkeypatch.setattr(subprocess, "Popen", popen)
    monkeypatch.setattr(shutil, "which", which)
    monkeypatch.setattr(sys, "platform", "darwin")
    return state


def test_the_report_opens_once_on_a_terminal_and_is_named_in_the_output(project, home, tmp_path, monkeypatch,
                                                                         capsys, launches):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, open_report=True, backend="responses")

    out, err = capsys.readouterr()
    assert "Report: .mentat/report.json" in out and "Report: .mentat/report.html" in out
    ((args, kwargs),) = launches.launched
    assert args == ["open", str(project / ".mentat" / "report.html")]
    assert kwargs["start_new_session"] is True and kwargs["stdin"] == subprocess.DEVNULL


def test_no_open_or_no_terminal_never_launches_the_opener(project, home, tmp_path, monkeypatch, capsys, launches):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, open_report=False, backend="responses")
    monkeypatch.setattr(sys.stdout, "isatty", lambda: False)
    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, open_report=True, backend="responses")

    assert launches.launched == []


@pytest.mark.parametrize(("platform", "env", "xdg", "opener"), [
    ("linux", {"TERM": "xterm"}, True, None),
    ("linux", {"DISPLAY": ":0"}, True, "xdg-open"),
    ("linux", {"WAYLAND_DISPLAY": "wayland-0"}, True, "xdg-open"),
    ("linux", {"DISPLAY": ":0"}, False, None),
    ("linux", {"TERM": "xterm", "DISPLAY": ":0"}, False, None),
    ("darwin", {"TERM": "xterm"}, True, "open"),
])
def test_a_browser_opens_on_a_terminal_only_with_a_desktop_opener(project, home, tmp_path, monkeypatch, capsys,
                                                                  launches, platform, env, xdg, opener):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    monkeypatch.setattr(sys, "platform", platform)
    monkeypatch.delenv("DISPLAY", raising=False)
    monkeypatch.delenv("WAYLAND_DISPLAY", raising=False)
    for name, value in env.items():
        monkeypatch.setenv(name, value)
    launches.xdg = xdg

    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, open_report=True, backend="responses")

    if opener is None:
        assert launches.launched == []
    else:
        ((args, _),) = launches.launched
        assert args[0] == opener and args[1] == str(project / ".mentat" / "report.html")


def test_a_failed_page_keeps_the_json_and_removes_the_old_page_with_one_warning(project, home, tmp_path, monkeypatch,
                                                                               capsys, launches):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    (project / ".mentat").mkdir()
    (project / ".mentat" / "report.html").write_text("old page")

    def broken(report):
        raise KeyError("/Users/example/secret")

    monkeypatch.setattr(report_html, "render", broken)
    result = runner.invoke(app, ["--state", str(tmp_path / "state"), "check", "--agent-backend", "responses"])

    assert result.exit_code == 0, result.output
    assert "Report: .mentat/report.json" in result.stdout
    assert "report.html" not in result.stdout
    assert result.stderr == "mentat: report.html not written: KeyError\n"
    assert not (project / ".mentat" / "report.html").exists()
    assert json.loads((project / ".mentat" / "report.json").read_text())["schema_version"] == 1
    assert launches.launched == []


@pytest.mark.parametrize("error", [OSError("no opener"), PermissionError(13, "denied")])
def test_an_opener_error_warns_once_on_stderr_and_keeps_the_exit_code(project, home, tmp_path, monkeypatch, capsys,
                                                                      launches, error):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    state = tmp_path.resolve() / "state"
    expected = local_command.run(state, cost_cap=2.0, seconds=1800, open_report=False, backend="responses")
    capsys.readouterr()
    launches.error = error

    code = local_command.run(state, cost_cap=2.0, seconds=1800, open_report=True, backend="responses")

    _, err = capsys.readouterr()
    assert code == expected == 0
    assert err == "mentat: could not open .mentat/report.html in a browser\n"


def test_cap_stops_the_analysis_and_leaves_a_private_record(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(LARGE))
    before = (git(project, "status", "--porcelain"), git(project, "count-objects", "-v"))
    state = tmp_path.resolve() / "state"

    code = local_command.run(state, cost_cap=0.10, seconds=1800, backend="responses")

    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "Using the OpenAI API key from the macOS Keychain" in out
    assert "Session " in out and "Spent $0.15 of $0.10 cap" in out
    assert "Stopped: cost cap reached" in out
    assert "Checks: make check (Makefile)" in out
    assert KEY not in out + err
    (run,) = (state / "local").glob("*/runs/*")
    assert re.fullmatch(r"local-\d{8}T\d{6}Z-[0-9a-f]{6}", run.name)
    for directory in (state, run, run / "repo", run / "state"):
        assert stat.S_IMODE(directory.stat().st_mode) == 0o700
    assert json.loads((run / "cost.json").read_text()) == {
        "cap": 0.10, "spent": pytest.approx(0.15), "tokens": None, "calls": 1, "unmetered": 0, "cancelled": 0,
        "failed": 0, "in_flight": 0, "capped": True,
        "reason": "cost cap reached", "reserve_settled": {"calls": 0, "dollars": 0.0}}
    assert str(run) in out
    assert (git(project, "status", "--porcelain"), git(project, "count-objects", "-v")) == before


@pytest.mark.parametrize("failed_probes", [0, 1, 2])
def test_a_blocked_session_exits_two_when_the_runner_is_lost(project, home, tmp_path, monkeypatch, capsys, failed_probes):
    class Blocked(local_command.Coordinator):
        def run(self, **kwargs):
            result = super().run(**kwargs)
            return {**result, "session": {**result["session"], "status": "blocked"}}

    probes = []

    def probe():
        probes.append(None)
        if len(probes) <= failed_probes:
            raise local_command.RunnerError("Runner not running: mentat runner start", "start_runner")

    use_agent(monkeypatch, lambda: succeeded(SMALL))
    monkeypatch.setattr(local_command, "Coordinator", Blocked)
    monkeypatch.setattr(local_command, "runner_unshared", probe)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")
    out, err = capsys.readouterr()
    lost = failed_probes == 2  # one failed probe is probed again; the session is lost only when both fail
    assert code == (2 if lost else 0), out + err
    assert ("the runner became unavailable; run again" in err) is lost
    assert "Session blocked" in out and len(probes) == (1 if failed_probes == 0 else 2)


def test_failing_agent_exits_two_with_the_first_error(project, home, tmp_path, monkeypatch, capsys):
    agent = use_agent(monkeypatch, lambda: failed(SMALL))
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")
    out, err = capsys.readouterr()
    assert code == 2, out + err
    assert "Session blocked" in out and "Spent $0.00" in out
    assert err.strip() == "mentat: no model call succeeded; first error: boom"
    assert agent.calls > 0


@pytest.mark.parametrize("session, state, timed_out, expected", [
    ("blocked", {"calls": 0}, False, 0),
    ("blocked", {"calls": 3, "succeeded": 1}, False, 0),
    ("completed", {"calls": 2, "succeeded": 2}, False, 0),
    ("blocked", {"calls": 2, "failed": 2, "succeeded": 0, "first_error": "boom"}, False, 2),
    ("paused", {"calls": 0}, False, 2),
    ("blocked", {"calls": 1, "succeeded": 1, "capped": True, "reason": "cost cap reached"}, False, 3),
    ("blocked", {"calls": 2, "failed": 2, "succeeded": 0, "first_error": "boom", "capped": True,
                 "reason": "cost cap reached"}, False, 2),
    ("blocked", {"calls": 1, "succeeded": 1}, True, 3),
    ("blocked", {"calls": 1, "succeeded": 1, "failed": 1, "unmetered": 1, "unmetered_reason": "usage unknown",
                 "reason": "usage unknown"}, True, 2),
    ("blocked", {"calls": 2, "succeeded": 1, "failed": 1, "unmetered": 1, "unmetered_reason": "usage not reported",
                 "reason": "usage not reported"}, False, 2),
])
def test_exit_code_reflects_success_stop_reason_and_precedence(session, state, timed_out, expected):
    meter = local_command.CostCap(FakeAgent(lambda: failed()), 1.0, lambda: None, lambda: False, backend="responses")
    for name, value in state.items():
        setattr(meter, name, value)
    assert local_command._verdict(session, meter, interrupted=False, timed_out=timed_out)[0] == expected
    assert local_command._verdict(session, meter, interrupted=True, timed_out=False)[0] == 130


def test_usage_unknown_fails_closed_as_an_unmetered_stop():
    meter, agent, stops = meter_with(scripted(failed() | {"usage_unknown": True}), cap=10)
    result = call(meter)
    assert result["status"] == "failed" and result["error"] == "usage unknown"
    report = meter.report()
    assert report["reason"] == "usage unknown" and not report["capped"]
    assert stops == [True]
    assert call(meter)["error"] == "usage unknown" and agent.calls == 1


def test_unexpected_agent_exception_stops_the_run_and_is_reraised():
    def boom():
        raise RuntimeError("socket exploded")

    meter, _, stops = meter_with(boom, cap=10)
    with pytest.raises(RuntimeError, match="socket exploded"):
        call(meter)
    report = meter.report()
    assert report["reason"] == "agent call raised" and not report["capped"] and report["in_flight"] == 0
    assert stops == [True]


def test_drain_waits_for_in_flight_calls_and_reports_the_rest():
    started, gate = threading.Event(), threading.Event()

    def slow():
        started.set()
        gate.wait(5)
        return succeeded(SMALL)

    meter, _, _ = meter_with(slow, cap=10)
    worker = threading.Thread(target=call, args=(meter,))
    worker.start()
    assert started.wait(5)
    meter.drain(0.01)
    assert meter.report()["in_flight"] == 1
    gate.set()
    worker.join(5)
    meter.drain(5)
    assert meter.report()["in_flight"] == 0 and meter.report()["spent"] == pytest.approx(0.0015)


def test_in_flight_reservations_keep_concurrent_spend_within_the_cap():
    # Each call costs $0.40 and holds the $0.50 reservation while it runs, so a $1.00 cap admits two calls, not three.
    forty_cents = {"input_tokens": 400_000, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 0}
    started, gate = threading.Semaphore(0), threading.Event()

    def slow():
        started.release()
        gate.wait(5)
        return succeeded(forty_cents)

    meter, agent, stops = meter_with(slow, cap=1.0)
    results = []
    workers = [threading.Thread(target=lambda: results.append(call(meter))) for _ in range(3)]
    for worker in workers:
        worker.start()
    assert started.acquire(timeout=5) and started.acquire(timeout=5)
    assert not started.acquire(timeout=0.2)  # the third call waits for room under the cap
    gate.set()
    for worker in workers:
        worker.join(5)
    assert sorted(result["status"] for result in results) == ["failed", "succeeded", "succeeded"]
    assert agent.calls == 2 and stops == [True]
    assert meter.report() == {"cap": 1.0, "spent": 0.8, "tokens": None, "calls": 2, "unmetered": 0, "cancelled": 0,
                              "failed": 0, "in_flight": 0, "capped": True, "reason": "cost cap reached",
                              "reserve_settled": {"calls": 0, "dollars": 0.0}}


@pytest.mark.parametrize("backend, usage, admitted", [
    ("responses", SMALL, 2),  # holds $0.50 per call: two fit under $1.10
    ("claude", {"input_tokens": 1000, "output_tokens": 100}, 1),  # holds the $0.82 worst case: one fits
])
def test_call_reserve_is_the_backend_worst_case_cost(backend, usage, admitted):
    started, gate = threading.Semaphore(0), threading.Event()

    def slow():
        started.release()
        gate.wait(5)
        return {"status": "succeeded", "result": {}, "session_id": "resp_1", "model": MODEL, "backend": backend,
                "events": [{"type": "message.completed", "usage": usage}]}

    agent = FakeAgent(slow)
    meter = local_command.CostCap(agent, 1.1, lambda: None, lambda: False, backend=backend)
    results = []
    workers = [threading.Thread(target=lambda: results.append(call(meter))) for _ in range(3)]
    for worker in workers:
        worker.start()
    for _ in range(admitted):
        assert started.acquire(timeout=5)
    assert not started.acquire(timeout=0.2)  # the next call waits for room under the cap
    gate.set()
    for worker in workers:
        worker.join(5)
    assert [result["status"] for result in results] == ["succeeded"] * 3
    assert agent.calls == 3


def test_time_limit_stops_the_session_with_exit_three(project, home, tmp_path, monkeypatch, capsys):
    custom = {**pinned(default_config(project)), "session_seconds": 3600}
    (project / ".mentat").mkdir()
    (project / ".mentat" / "workspace.json").write_text(json.dumps(custom))
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "config")

    def slow():
        time.sleep(2)
        return succeeded(SMALL)

    use_agent(monkeypatch, slow)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1, backend="responses")
    out = capsys.readouterr().out
    assert code == 3, out
    assert "Session timed out" in out


def test_ctrl_c_stops_the_session_and_exits_130(project, home, tmp_path, monkeypatch, capsys):
    def interrupt():
        os.kill(os.getpid(), signal.SIGINT)
        return failed(SMALL)

    use_agent(monkeypatch, interrupt)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")
    out = capsys.readouterr().out
    assert code == 130, out
    assert "Session interrupted" in out


def test_state_inside_the_repository_is_refused_before_anything_is_created(project, home, capsys):
    code = local_command.run(project / "state", cost_cap=2.0, seconds=1800, backend="responses")
    err = capsys.readouterr().err
    assert code == 2
    assert err.startswith("mentat: --state must be outside the repository") and err.count("\n") == 1
    assert not (project / "state").exists()


def test_generated_config_time_limit_exits_three(project, home, tmp_path, monkeypatch, capsys):
    def slow():
        time.sleep(1.5)
        return succeeded(SMALL)

    use_agent(monkeypatch, slow)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1, backend="responses")
    out = capsys.readouterr().out
    assert code == 3, out
    assert "Session timed out" in out


def test_second_ctrl_c_aborts_and_restores_the_previous_handler(project, home, tmp_path, monkeypatch, capsys):
    real_signal = signal.signal
    original = signal.getsignal(signal.SIGINT)
    installed = []

    def spy(signum, handler):
        if signum == signal.SIGINT:
            installed.append(handler)
        return real_signal(signum, handler)

    def previous(signum, frame):
        pass

    def other(signum, frame):
        pass

    real_signal(signal.SIGINT, previous)
    try:
        monkeypatch.setattr(signal, "signal", spy)
        use_agent(monkeypatch, lambda: succeeded(SMALL))
        local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")
        assert signal.getsignal(signal.SIGINT) is previous
        handler = installed[0]  # the handler the run installed
        assert handler is not previous
        handler(signal.SIGINT, None)  # first press
        real_signal(signal.SIGINT, other)
        with pytest.raises(KeyboardInterrupt):
            handler(signal.SIGINT, None)  # second press
        assert signal.getsignal(signal.SIGINT) is previous
    finally:
        real_signal(signal.SIGINT, original)


def test_local_run_never_calls_gh(project, home, tmp_path, monkeypatch, capsys):
    from mentat import autonomy_runtime, process

    attempted = []

    def forbidden(*args, **kwargs):
        attempted.append("runtime helper")
        raise AssertionError("gh must not run on the local path")

    def guard(real):
        def check(argv, *args, **kwargs):
            if argv and argv[0] == "gh":
                attempted.append(list(argv))
                raise AssertionError("gh must not run on the local path")
            return real(argv, *args, **kwargs)
        return check

    monkeypatch.setattr(autonomy_runtime, "gh", forbidden)
    monkeypatch.setattr(autonomy_runtime, "_gh", forbidden)
    monkeypatch.setattr(process, "run", guard(process.run))
    monkeypatch.setattr(subprocess, "run", guard(subprocess.run))
    use_agent(monkeypatch, lambda: succeeded(LARGE))
    assert local_command.run(tmp_path.resolve() / "state", cost_cap=0.10, seconds=1800, backend="responses") == 3
    assert attempted == []
    assert "Analyzing " in capsys.readouterr().out


def test_secret_like_untracked_files_are_not_sent_and_are_reported(project, home, tmp_path, monkeypatch, capsys):
    (project / ".env").write_text("TOKEN=1\n")
    (project / ".env.example").write_text("TOKEN=\n")
    (project / "certs").mkdir()
    (project / "certs" / "server.pem").write_text("pem\n")
    (project / "credentials-prod.json").write_text("{}\n")
    use_agent(monkeypatch, lambda: failed(SMALL))
    assert local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses") == 2
    out = capsys.readouterr().out
    assert "Gap: untracked secret-like file not sent: .env\n" in out
    assert "Gap: untracked secret-like file not sent: certs/server.pem" in out
    assert "Gap: untracked secret-like file not sent: credentials-prod.json" in out
    (run,) = (tmp_path.resolve() / "state" / "local").glob("*/runs/*")
    files = set(git(run / "repo", "ls-files").split())
    assert ".env.example" in files and ".env" not in files and "certs/server.pem" not in files
    assert "Analyzing " in out


def test_tracked_secret_like_file_is_still_sent(project, tmp_path):
    (project / ".env").write_text("TOKEN=1\n")
    git(project, "add", "-f", ".env")
    git(project, "commit", "-qm", "tracked env")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert ".env" in git(target, "ls-files").split() and result["gaps"] == []


def test_untracked_secret_patterns_match_and_exempt_examples():
    secret = local_command._secret_like
    for name in (".env", ".env.local", "deploy/.env.production", "tls/server.pem", "id_rsa", "id_ed25519.pub",
                 "id_ecdsa", "id_dsa.bak", "credentials.json", "credentials-ci.json", ".npmrc", ".pypirc", ".netrc",
                 "a.p12", "a.pfx", "k.key", "ENV.KEY", ".aws/credentials", "home/.aws/credentials.bak",
                 ".env.example.local", "credentials.json.template.bak"):
        assert secret(name), name
    for name in (".env.example", ".env.sample", ".env.template", ".env.production.sample", ".env.local.example",
                 "credentials.example.json", "README.md", "credentials.txt", "keys.py", ".aws/config",
                 "aws/credentials.md"):
        assert not secret(name), name


def test_read_only_repository_config_is_rewritten_with_the_time_limit(project, tmp_path, monkeypatch):
    custom = {**default_config(project), "session_seconds": 900}
    (project / ".mentat").mkdir()
    (project / ".mentat" / "workspace.json").write_text(json.dumps(custom))
    (project / ".mentat" / "workspace.json").chmod(0o444)
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "read-only config")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    removed = []
    real_unlink = Path.unlink

    def spy(self, *args, **kwargs):  # root can write read-only files, so the removal is what is checked
        removed.append(self)
        return real_unlink(self, *args, **kwargs)

    monkeypatch.setattr(Path, "unlink", spy)
    local_command._snapshot(project, target, 1800)
    assert target / ".mentat" / "workspace.json" in removed
    assert json.loads((target / ".mentat" / "workspace.json").read_text())["session_seconds"] == 1800


def test_symlinked_mentat_directory_is_refused_and_the_outside_file_is_untouched(project, home, tmp_path, monkeypatch, capsys):
    outside = tmp_path.resolve() / "outside"
    outside.mkdir()
    config = outside / "workspace.json"
    config.write_text(json.dumps(default_config(project)))
    os.utime(config, ns=(1_000_000_000, 1_000_000_000))
    before = (config.read_bytes(), config.stat().st_mtime_ns)
    os.symlink(outside, project / ".mentat")
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "linked config dir")
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")
    assert code == 2 and "must be a real directory" in capsys.readouterr().err
    assert (config.read_bytes(), config.stat().st_mtime_ns) == before


def test_staged_but_uncommitted_secret_is_blocked(project, tmp_path):
    (project / ".env").write_text("TOKEN=1\n")
    git(project, "add", "-f", ".env")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert "untracked secret-like file not sent: .env" in result["gaps"]
    assert ".env" not in git(target, "ls-files").split()


def test_case_varied_state_inside_the_repository_is_refused(project, home, capsys):
    alias = Path(str(project).swapcase())
    if not alias.exists():
        pytest.skip("case-sensitive file system: no case-varied alias to test")
    code = local_command.run(alias / "state", cost_cap=2.0, seconds=1800, backend="responses")
    err = capsys.readouterr().err
    assert code == 2 and "--state must be outside the repository" in err
    assert not (project / "state").exists()


def test_unreadable_and_oversize_files_become_gaps(project, tmp_path):
    if os.geteuid() == 0:
        pytest.skip("root reads any file")
    locked = project / "locked.txt"
    locked.write_text("x\n")
    locked.chmod(0)
    big = project / "big.bin"
    with open(big, "wb") as stream:
        stream.truncate(5 * 1024 * 1024 + 1)
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    try:
        result = local_command._snapshot(project, target, 1800)
    finally:
        locked.chmod(0o600)
    assert "unreadable, not sent: locked.txt" in result["gaps"]
    assert "file over 5 MB not sent: big.bin" in result["gaps"]
    assert (target / "app.py").exists()


def test_unexpected_errors_print_only_the_exception_type(home, tmp_path, monkeypatch, capsys):
    def boom(*args, **kwargs):
        raise ZeroDivisionError("/private/secret path")

    monkeypatch.setattr(local_command, "_analyze", boom)
    assert local_command.run(tmp_path, cost_cap=2.0, seconds=60, backend="responses") == 2
    assert capsys.readouterr().err == "mentat: unexpected error (ZeroDivisionError)\n"


def test_partial_failures_print_one_line_and_the_run_still_exits_by_session(capsys):
    meter, _, _ = meter_with(scripted(succeeded(SMALL), failed(SMALL), succeeded(SMALL)), cap=10)
    for _ in range(3):
        call(meter)
    assert local_command._partial_line(meter) == "mentat: 1 of 3 model calls failed; first error: boom"
    assert local_command._verdict("blocked", meter, interrupted=False, timed_out=False)[0] == 0
    clean, _, _ = meter_with(scripted(succeeded(SMALL)), cap=10)
    call(clean)
    assert local_command._partial_line(clean) is None


def test_genuine_400_after_a_stop_still_counts_as_a_failure():
    error = "OpenAI request failed (400, request req_1): invalid_request_error bad input"
    meter = local_command.CostCap(FakeAgent(lambda: {**failed(), "error": error}), 10, lambda: None, lambda: True, backend="responses")
    call(meter)
    assert meter.failed == 1 and meter.cancelled == 0
    code, message = local_command._verdict("blocked", meter, interrupted=False, timed_out=True)
    assert code == 2 and "bad input" in message


def test_call_cut_by_the_time_limit_is_not_reported_as_a_model_failure(project, home, tmp_path, monkeypatch, capsys):
    def cut_short():
        time.sleep(2)
        return {**failed(), "error": "operation cancelled", "cancelled": True}

    use_agent(monkeypatch, cut_short)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1, backend="responses")
    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "Session timed out" in out
    assert "no model call succeeded" not in err and "model calls failed" not in err
    assert "1 in-flight model call(s) were cut short; their spend may not be counted" in err


def test_run_end_clock_decides_the_time_limit_not_the_drain_that_follows(project, home, tmp_path, monkeypatch, capsys):
    created = []

    class Recorder(local_command.Coordinator):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, **kwargs)
            created.append(self)

    def late_drain(self, seconds):
        created[0].clock = lambda: 1e12  # the drain that follows the run carries the clock past the deadline

    monkeypatch.setattr(local_command, "Coordinator", Recorder)
    monkeypatch.setattr(local_command.CostCap, "drain", late_drain)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=60, backend="responses")
    out, err = capsys.readouterr()
    assert "Session timed out" not in out, out + err
    assert code == 0, out + err


def test_coordinator_cancel_at_the_session_deadline_is_a_time_limit_not_a_failure(project, home, tmp_path, monkeypatch, capsys):
    class NeverFires:
        def __init__(self, *args):
            pass

        def start(self):
            pass

        def cancel(self):
            pass

    monkeypatch.setattr(local_command.threading, "Timer", NeverFires)
    holder = {}

    def wait_for_cancel():
        end = time.monotonic() + 10
        while not holder["agent"].cancelled and time.monotonic() < end:
            time.sleep(0.01)
        return {**failed(), "error": "operation cancelled", "cancelled": True}

    holder["agent"] = use_agent(monkeypatch, wait_for_cancel)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1, backend="responses")
    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "Session timed out" in out
    assert "no model call succeeded" not in err


def test_session_deadline_without_the_timer_is_a_time_limit_exit(project, home, tmp_path, monkeypatch, capsys):
    class NeverFires:
        def __init__(self, *args):
            pass

        def start(self):
            pass

        def cancel(self):
            pass

    monkeypatch.setattr(local_command.threading, "Timer", NeverFires)

    def slow():
        time.sleep(1.5)
        return succeeded(SMALL)

    use_agent(monkeypatch, slow)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1, backend="responses")
    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "Session timed out" in out


def test_cost_report_is_written_even_when_the_drain_is_interrupted(project, home, tmp_path, monkeypatch):
    def interrupted_drain(self, seconds):
        raise KeyboardInterrupt

    monkeypatch.setattr(local_command.CostCap, "drain", interrupted_drain)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path.resolve() / "state"
    assert local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses") == 130
    (run,) = (state / "local").glob("*/runs/*")
    assert "unmetered" in json.loads((run / "cost.json").read_text())


def test_git_metadata_components_are_skipped_as_gaps(tmp_path, monkeypatch):
    source, target = tmp_path / "src", tmp_path / "dst"
    source.mkdir()
    target.mkdir(mode=0o700)
    (source / ".git").mkdir()
    (source / ".git" / "config").write_text("[core]\n")

    def listing(cwd, *args, env):
        return b".git/config\0" if "--others" in args else b""

    monkeypatch.setattr(local_command, "_git", listing)
    gaps, files, size = local_command._copy_listed(source, target)
    assert gaps == ["not copied: .git/config (Git metadata)"] and files == 0 and size == 0
    assert not (target / ".git").exists()


def test_symlinked_parent_inside_the_repository_is_a_gap_not_an_abort(project, tmp_path):
    (project / "real").mkdir()
    (project / "real" / "file.txt").write_text("inside\n")
    (project / "dir").mkdir()
    (project / "dir" / "file.txt").write_text("tracked\n")
    git(project, "add", ".")
    git(project, "commit", "-qm", "dirs")
    (project / "dir" / "file.txt").unlink()
    (project / "dir").rmdir()
    os.symlink("real", project / "dir")
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert result["gaps"] == ["not copied: dir/file.txt (under a symbolic link)"]
    assert "real/file.txt" in git(target, "ls-files").split()


def test_missing_gitlink_and_replaced_file_are_labelled_gaps(project, tmp_path):
    git(project, "update-index", "--add", "--cacheinfo", f"160000,{git(project, 'rev-parse', 'HEAD').strip()},vendor")
    (project / "app.py").unlink()
    (project / "app.py").mkdir()
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    result = local_command._snapshot(project, target, 1800)
    assert "submodule not copied: vendor" in result["gaps"]
    assert "directory not copied: app.py" in result["gaps"]


# Command wiring

@pytest.fixture
def recorded(monkeypatch):
    calls = []

    def fake(state, *, cost_cap, seconds, open_report, backend="responses", **options):
        calls.append((state, cost_cap, seconds, open_report, backend))
        return 0

    monkeypatch.setattr(local_command, "run", fake)
    return calls


def test_bare_mentat_runs_the_analysis_with_defaults(home, recorded):
    result = runner.invoke(app, [])
    assert result.exit_code == 0, result.output
    assert recorded == [(home / ".local" / "state" / "mentat", 2.0, 1800, True, "claude")]


def test_check_alias_takes_the_same_flags(home, recorded, tmp_path):
    result = runner.invoke(app, ["--state", str(tmp_path), "check", "--cost-cap", "1.5", "--time", "600"])
    assert result.exit_code == 0, result.output
    assert recorded == [(tmp_path, 1.5, 600, True, "claude")]


def test_whole_repo_selection_is_removed_from_local_analysis():
    assert "whole_repo" not in inspect.signature(local_command.run).parameters


def test_scope_inputs_use_captured_regular_committed_files_and_effective_checks(project, tmp_path):
    (project / "large.bin").write_bytes(b"x" * (local_command._MAX_FILE_BYTES + 1))
    (project / "link").symlink_to("app.py")
    git(project, "add", "large.bin", "link")
    git(project, "commit", "-qm", "tracked secret and symlink")
    target = tmp_path / "snap"
    target.mkdir(mode=0o700)
    snapshot = local_command._snapshot(project, target, 1800)
    paths, commands = local_command._scope_inputs(project, target, snapshot)
    assert {"app.py", "Makefile"} <= set(paths)
    assert "large.bin" not in paths and "link" not in paths
    assert commands == [["make", "check"]]
    assert snapshot["head"] == git(project, "rev-parse", "HEAD").strip()


def test_scoped_audit_rejects_dirty_checkout_before_agent_calls(project, home, tmp_path, monkeypatch, capsys):
    (project / "app.py").write_text("print('changed')\n")
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: pytest.fail("model initialized"))
    code = local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=tmp_path / "scope.json", backend="responses")
    assert code == 2
    assert "clean committed source checkout" in capsys.readouterr().err


def test_scoped_audit_rejects_wrong_source_before_agent_calls(project, home, tmp_path, monkeypatch, capsys):
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1,
        "source_revision": "0" * 40,
        "components": [{"id": "app", "paths": ["app.py"]}],
        "obligations": [{
            "id": "behavior", "source": "app.py", "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: pytest.fail("model initialized"))
    code = local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=scope_file, backend="responses")
    assert code == 2
    assert "source revision does not match" in capsys.readouterr().err


def test_contract_notes_collision_is_rejected_before_agent_calls(project, home, tmp_path, monkeypatch, capsys):
    notes = "openspec/specs/application/spec.md"
    (project / notes).parent.mkdir(parents=True)
    (project / notes).write_text("Approved contract\n")
    git(project, "add", notes)
    git(project, "commit", "-qm", "approved contract")
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1, "source_revision": git(project, "rev-parse", "HEAD").strip(), "notes_path": notes,
        "components": [{"id": "app", "paths": ["app.py", notes]}],
        "obligations": [{
            "id": "behavior", "source": notes, "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: pytest.fail("model initialized"))
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=scope_file, backend="responses") == 2
    assert "notes" in capsys.readouterr().err.lower()


@pytest.mark.parametrize("obstruction", ["file_symlink", "parent_symlink", "parent_file", "directory"])
def test_unusable_notes_destination_is_rejected_before_agent_calls(project, home, tmp_path, monkeypatch, capsys, obstruction):
    notes = "openspec/specs/application/spec.md"
    destination = project / notes
    (project / "openspec/specs").mkdir(parents=True)
    if obstruction == "parent_symlink":
        (project / "openspec/specs/application").symlink_to(project, target_is_directory=True)
    elif obstruction == "parent_file":
        (project / "openspec/specs/application").write_text("not a directory")
    else:
        destination.parent.mkdir()
        if obstruction == "file_symlink":
            destination.symlink_to(project / "app.py")
        else:
            destination.mkdir()
            (destination / "tracked").write_text("tracked file")
    git(project, "add", "openspec")
    git(project, "commit", "-qm", "obstruct notes destination")
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1, "source_revision": git(project, "rev-parse", "HEAD").strip(), "notes_path": notes,
        "components": [{"id": "app", "paths": ["app.py"]}],
        "obligations": [{
            "id": "behavior", "source": "app.py", "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: pytest.fail("model initialized"))
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=scope_file, backend="responses") == 2
    assert "notes_path" in capsys.readouterr().err


def test_scoped_audit_rejects_contract_changed_by_checkout_filter(project, home, tmp_path, monkeypatch, capsys):
    contract = project / "contract.md"
    git(project, "config", "filter.fixture.clean", "tr -d X")
    (project / ".gitattributes").write_text("contract.md filter=fixture\n")
    contract.write_bytes(b"Approved Xcontract\n")
    git(project, "add", ".gitattributes", "contract.md")
    git(project, "commit", "-qm", "add contract with checkout conversion")
    assert git(project, "status", "--porcelain") == ""
    assert contract.read_bytes() != subprocess.check_output(["git", "-C", str(project), "show", "HEAD:contract.md"])
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1, "source_revision": git(project, "rev-parse", "HEAD").strip(),
        "components": [{"id": "app", "paths": ["contract.md"]}],
        "obligations": [{
            "id": "behavior", "source": "contract.md", "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Approved contract",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: pytest.fail("model initialized"))
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=scope_file, backend="responses") == 2
    assert "differs from the pinned Git revision" in capsys.readouterr().err


def test_scoped_audit_writes_incomplete_composition_when_controller_fails(project, home, tmp_path, monkeypatch):
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1,
        "source_revision": git(project, "rev-parse", "HEAD").strip(),
        "components": [{"id": "app", "paths": ["app.py"]}],
        "obligations": [{
            "id": "behavior", "source": "app.py", "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    scopes = []

    class FailedCoordinator:
        def __init__(self, repo, store, meter, worker, github, *, audit_scope, **kwargs):
            self.stop = threading.Event()
            self.session_id = None
            scopes.append(audit_scope)

        def run(self):
            raise ValueError("controller stopped before checkpoint")

    monkeypatch.setattr(local_command, "Coordinator", FailedCoordinator)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = home / "state"
    assert local_command.run(state, cost_cap=2.0, seconds=1800, audit_scope=scope_file, backend="responses") == 2
    assert scopes[0].source == git(project, "rev-parse", "HEAD").strip()
    artifacts = list(state.rglob("composition.json"))
    assert len(artifacts) == 1
    composition = json.loads(artifacts[0].read_text())
    assert composition["source_revision"] == scopes[0].source
    assert composition["session_id"] is None
    assert composition["obligations"][0]["status"] == "incomplete"
    retained_scope = artifacts[0].parent / "audit-scope.json"
    assert retained_scope.read_bytes() == scopes[0].document
    assert stat.S_IMODE(retained_scope.stat().st_mode) == 0o600


def test_scoped_audit_passes_validated_scope_into_real_local_coordinator(project, home, tmp_path, monkeypatch):
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1,
        "source_revision": git(project, "rev-parse", "HEAD").strip(),
        "components": [{"id": "app", "paths": ["app.py"]}],
        "obligations": [{
            "id": "behavior", "source": "app.py", "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = home / "state"
    local_command.run(state, cost_cap=2.0, seconds=1800, audit_scope=scope_file, backend="responses")
    artifacts = list(state.rglob("composition.json"))
    assert len(artifacts) == 1
    result = json.loads(artifacts[0].read_text())
    assert result["session_id"] is not None
    assert result["scope_digest"] and result["check_plan_digest"]
    assert result["source_revision"] == git(project, "rev-parse", "HEAD").strip()
    assert result["obligations"][0]["status"] == "incomplete"


def test_root_flags_apply_to_bare_mentat(home, recorded):
    result = runner.invoke(app, ["--cost-cap", "3", "--time", "120"])
    assert result.exit_code == 0, result.output
    assert recorded == [(home / ".local" / "state" / "mentat", 3.0, 120, True, "claude")]


def test_no_open_turns_the_browser_off_for_bare_mentat_and_check(home, recorded, tmp_path):
    assert runner.invoke(app, ["--no-open"]).exit_code == 0
    assert runner.invoke(app, ["--state", str(tmp_path), "check", "--no-open"]).exit_code == 0
    assert recorded == [(home / ".local" / "state" / "mentat", 2.0, 1800, False, "claude"),
                        (tmp_path, 2.0, 1800, False, "claude")]


@pytest.mark.parametrize(("args", "expected"), [
    (["check"], ()),
    (["check", "--repair-path", "src/app.py", "--repair-path", "tests_extra/x.py"], ("src/app.py", "tests_extra/x.py")),
    (["--repair-path", "app.py"], ("app.py",)),
])
def test_repair_path_flags_reach_the_run_and_default_to_read_only(home, monkeypatch, args, expected):
    seen = []
    monkeypatch.setattr(local_command, "run", lambda *a, **kwargs: seen.append(kwargs["repair_paths"]) or 0)
    result = runner.invoke(app, args)
    assert result.exit_code == 0, result.output
    assert seen == [expected]


@pytest.mark.parametrize("path", ["/etc/passwd", "../outside.py", "src/../../x.py", ".git/config", ".GIT/config",
                                  "./app.py", "app.py/", "src//app.py", "src\\app.py", ""])
def test_unsafe_repair_path_is_refused_before_any_analysis(home, monkeypatch, path):
    seen = []
    monkeypatch.setattr(local_command, "run", lambda *a, **kwargs: seen.append(kwargs) or 0)
    result = runner.invoke(app, ["check", "--repair-path", path])
    assert result.exit_code == 2
    assert "Invalid value for '--repair-path': unsafe relative path" in result.output
    assert seen == []


def test_repair_path_duplicates_and_excess_are_refused_before_analysis(home, monkeypatch):
    seen = []
    monkeypatch.setattr(local_command, "run", lambda *a, **kwargs: seen.append(kwargs) or 0)
    result = runner.invoke(app, ["check", "--repair-path", "app.py", "--repair-path", "app.py"])
    assert result.exit_code == 2
    assert "each --repair-path must be given once" in result.output
    too_many = [arg for n in range(129) for arg in ("--repair-path", f"src/f{n}.py")]
    result = runner.invoke(app, ["check", *too_many])
    assert result.exit_code == 2
    assert "at most 128 --repair-path values" in result.output
    assert seen == []


def test_default_run_pins_an_empty_repair_allowlist(project, home, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    pinned = []
    pin = local_command.pin_local_trial_policy

    def capture(store, repo, identity, **options):
        policy = pin(store, repo, identity, **options)
        pinned.append(policy)
        return policy

    monkeypatch.setattr(local_command, "pin_local_trial_policy", capture)
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, backend="responses") == 0
    assert pinned[0]["local_trial"]["repair_paths"] == []
    assert "Repair paths:" not in capsys.readouterr().out


def test_repair_paths_are_refused_for_audits(home, tmp_path, capsys):
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=tmp_path / "scope.json",
                             repair_paths=("app.py",)) == 2
    assert "--repair-path applies to a local analysis, not an audit" in capsys.readouterr().err


def test_repair_paths_are_pinned_in_the_local_trial_policy(project, home, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    pinned = []
    pin = local_command.pin_local_trial_policy

    def capture(store, repo, identity, **options):
        policy = pin(store, repo, identity, **options)
        pinned.append(policy)
        return policy

    monkeypatch.setattr(local_command, "pin_local_trial_policy", capture)
    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, backend="responses",
                             repair_paths=("app.py",)) == 0
    assert pinned[0]["local_trial"]["repair_paths"] == ["app.py"]
    output = capsys.readouterr().out
    assert "Repair paths: app.py" in output
    assert "Read-only audit checks and audit defect reproduction do not run in repair mode." in output


def test_analysis_exit_code_is_the_command_exit_code(home, monkeypatch):
    monkeypatch.setattr(local_command, "run", lambda *args, **kwargs: 3)
    assert runner.invoke(app, ["check"]).exit_code == 3


@pytest.mark.parametrize("args", [
    ["--cost-cap", "3", "check"],
    ["--time", "120", "claims", "--help"],
    ["--cost-cap", "3", "spec", "--help"],
    ["--no-open", "spec", "--help"],
    ["--agent-backend", "codex", "check"],
    ["--agent-backend", "responses", "claims", "--help"],
    ["--repair-path", "app.py", "check"],
])
def test_run_flags_with_a_subcommand_are_rejected(home, recorded, args):
    result = runner.invoke(app, args)
    assert result.exit_code == 2
    assert "pass --cost-cap/--time/--no-open after `check`" in result.output
    assert recorded == []


@pytest.mark.parametrize("args", [
    ["--agent-backend", "codex", "--cost-cap", "3"],
    ["check", "--agent-backend", "codex", "--cost-cap", "3"],
    ["check", "--agent-backend", "codex", "--cost-cap", "2.0"],
])
def test_codex_refuses_an_explicit_cost_cap_before_any_analysis(home, recorded, args):
    result = runner.invoke(app, args)
    assert result.exit_code == 2
    assert "--cost-cap does not apply to --agent-backend codex" in result.output
    assert recorded == []


@pytest.mark.parametrize(("args", "env", "expected"), [
    (["--agent-backend", "codex"], None, ("codex", None)),
    (["check", "--agent-backend", "codex", "--time", "300"], None, ("codex", None)),
    ([], "codex", ("codex", None)),
    (["--agent-backend", "responses"], "codex", ("responses", 2.0)),
    (["check"], None, ("claude", 2.0)),
])
def test_agent_backend_selects_the_run_backend(home, recorded, monkeypatch, args, env, expected):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    if env:
        monkeypatch.setenv("MENTAT_AGENT_BACKEND", env)
    result = runner.invoke(app, args)
    assert result.exit_code == 0, result.output
    backend, cap = expected
    assert recorded[-1][4] == backend
    assert recorded[-1][1] == cap


def test_unknown_agent_backend_from_the_environment_fails_before_any_snapshot(project, home, tmp_path, monkeypatch):
    monkeypatch.setenv("MENTAT_AGENT_BACKEND", "gpt")
    state = tmp_path.resolve() / "state"
    result = runner.invoke(app, ["--state", str(state), "check"])
    assert result.exit_code == 2 and "unknown agent backend: gpt" in result.output
    assert not state.exists()


def test_codex_from_the_environment_refuses_an_explicit_cost_cap(home, recorded, monkeypatch):
    monkeypatch.setenv("MENTAT_AGENT_BACKEND", "codex")
    result = runner.invoke(app, ["check", "--cost-cap", "3"])
    assert result.exit_code == 2 and "--cost-cap does not apply to --agent-backend codex" in result.output
    assert recorded == []


def test_unknown_agent_backend_is_a_usage_error(home, recorded):
    result = runner.invoke(app, ["--agent-backend", "gpt"])
    assert result.exit_code == 2
    assert "unknown agent backend" in result.output
    assert recorded == []


@pytest.mark.parametrize("args", [
    ["check", "--cost-cap", "0"],
    ["check", "--cost-cap", "-1"],
    ["check", "--cost-cap", "nan"],
    ["check", "--cost-cap", "inf"],
    ["check", "--time", "59"],
    ["check", "--time", "3601"],
])
def test_invalid_run_flags_are_rejected(home, recorded, args):
    assert runner.invoke(app, args).exit_code == 2
    assert recorded == []


def test_help_and_version_still_work():
    help_result = runner.invoke(app, ["--help"])
    assert help_result.exit_code == 0
    for command in ("check", "spec", "claims", "evidence", "proof", "autonomy"):
        assert command in help_result.output
    version = runner.invoke(app, ["--version"])
    assert version.exit_code == 0 and version.output.startswith("mentat ")


# Report on every exit path

def report_of(project):
    return json.loads((project / ".mentat" / "report.json").read_text())


def crashing(monkeypatch, error):
    class Crashing:
        def __init__(self, *args, **kwargs):
            self.stop = threading.Event()
            self.session_id = None

        def run(self):
            raise error

        def clock(self):
            return 0.0

    monkeypatch.setattr(local_command, "Coordinator", Crashing)


def test_capped_run_writes_a_partial_report_without_host_paths(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(LARGE))
    state = tmp_path.resolve() / "state"

    code = local_command.run(state, cost_cap=0.10, seconds=1800, backend="responses")

    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "Report: .mentat/report.json" in out
    (run,) = (state / "local").glob("*/runs/*")
    text = (project / ".mentat" / "report.json").read_text()
    report = json.loads(text)
    assert (report["status"], report["stop"], report["schema_version"]) == ("partial", "cost cap reached", 1)
    assert report["cost"]["capped"] is True and report["repo"]["name"] == "project"
    assert json.loads((run / "report.json").read_text()) == report
    for path in (run, state, home, run / "repo", project):
        assert str(path) not in text
    assert "argv" not in text
    cache = run.parent.parent
    assert stat.S_IMODE((cache / "last-report.json").stat().st_mode) == 0o600
    assert stat.S_IMODE((run / "report.json").stat().st_mode) == 0o600
    assert git(project, "status", "--porcelain") == ""


@pytest.mark.parametrize(("error", "code", "stop"), [
    (KeyboardInterrupt(), 130, "interrupted"),
    (RuntimeError("boom"), 2, "unexpected error (RuntimeError)"),
])
def test_report_is_written_on_interrupt_and_on_unexpected_errors(project, home, tmp_path, monkeypatch, capsys,
                                                                 error, code, stop):
    crashing(monkeypatch, error)

    assert local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses") == code

    report = report_of(project)
    assert (report["status"], report["stop"]) == ("partial", stop)
    assert report["repo"]["snapshot"] and report["questions"] == [] and report["bugs"] == []


def test_projection_failure_leaves_a_partial_report(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(SMALL))

    def unavailable(raw, store_path=None):
        raise ValueError("projection unavailable")

    monkeypatch.setattr(local_command, "project", unavailable)
    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")

    report = report_of(project)
    assert (report["status"], report["stop"]) == ("partial", "projection unavailable")


def test_report_write_failure_never_changes_the_exit_code(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(LARGE))

    def denied(*args, **kwargs):
        raise PermissionError(13, "Permission denied", "/Users/example/secret")

    monkeypatch.setattr(local_report, "write", denied)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=0.10, seconds=1800, backend="responses")

    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert "mentat: report not written: PermissionError" in err
    assert "Report:" not in out and "/Users/example" not in out + err


def test_intent_answer_to_an_unknown_question_is_a_gap(project, home, tmp_path, monkeypatch, capsys):
    (project / ".mentat").mkdir()
    (project / ".mentat" / "intent.md").write_text("## Q-0123456789\nYes.\n")
    use_agent(monkeypatch, lambda: succeeded(SMALL))

    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")

    report = report_of(project)
    assert {"source": "unknown_answer", "summary": "answer to unknown question Q-0123456789"} in report["gaps"]
    assert report["answers_sent"] == []


def owner_answer(project, state):
    """Set up a last report that asks one question, and an intent.md that answers it."""
    qid = "Q-0123456789"
    cache = state / "local" / hashlib.sha256(str(project).encode()).hexdigest()[:16]
    for directory in (state, state / "local", cache):
        directory.mkdir(mode=0o700)
    (cache / "last-report.json").write_text(json.dumps({
        "questions": [{"id": qid, "question": "Is this intended? Users log in"}], "answers_sent": []}))
    (project / ".mentat").mkdir()
    (project / ".mentat" / "intent.md").write_text(f"## {qid}\nYes, email only.\n")
    return qid


def feedback_consumed(state):
    for db in state.rglob("state.db"):
        try:
            with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=1)) as link:
                return link.execute("SELECT count(*) FROM events WHERE kind = 'feedback_consumed'").fetchone()[0] > 0
        except sqlite3.Error:
            return False
    return False


def test_a_report_build_error_is_one_warning_and_keeps_the_exit_code(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(LARGE))

    def broken(*args, **kwargs):
        raise ValueError("boom")

    monkeypatch.setattr(local_report, "build", broken)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=0.10, seconds=1800, backend="responses")

    out, err = capsys.readouterr()
    assert code == 3, out + err
    assert err.count("mentat: report not written: boom") == 1
    assert "Report:" not in out


def test_an_owner_answer_is_delivered_consumed_and_recorded_as_sent(project, home, tmp_path, monkeypatch, capsys):
    state = tmp_path.resolve() / "state"
    qid = owner_answer(project, state)

    def behave():  # hold the first model call until the session has consumed the feedback
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and not feedback_consumed(state):
            time.sleep(0.05)
        return succeeded(SMALL)

    use_agent(monkeypatch, behave)
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")

    report = report_of(project)
    answer_digest = hashlib.sha256(b"yes, email only.").hexdigest()
    assert report["answers_sent"] == [{"id": qid, "digest": answer_digest}]
    assert not [gap for gap in report["gaps"] if "not delivered" in gap["summary"]]
    (db,) = state.rglob("state.db")
    with closing(sqlite3.connect(db)) as link:
        jobs = [json.loads(row[0]) for row in link.execute("SELECT payload FROM jobs")]
    assert any(job.get("kind") == "generate_spec" and "Yes, email only." in job.get("human_feedback", "")
               for job in jobs)


def test_an_owner_answer_is_a_gap_when_the_session_never_starts(project, home, tmp_path, monkeypatch, capsys):
    state = tmp_path.resolve() / "state"
    qid = owner_answer(project, state)
    crashing(monkeypatch, RuntimeError("boom"))

    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")

    report = report_of(project)
    assert report["answers_sent"] == []
    assert {"source": "answer", "summary": f"answer to {qid} was not delivered; it will be sent next run"} in report["gaps"]


def test_a_failure_while_reading_owner_answers_still_leaves_a_report(project, home, tmp_path, monkeypatch, capsys):
    def unreadable(toplevel, last):
        raise RuntimeError("unreadable")

    monkeypatch.setattr(local_report, "owner_answers", unreadable)
    code = local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, backend="responses")

    assert code == 2
    report = report_of(project)
    assert (report["status"], report["stop"]) == ("partial", "unexpected error (RuntimeError)")


def test_timeouts_and_os_errors_print_their_class_and_errno_text_never_argv_or_paths(home, tmp_path, monkeypatch,
                                                                                    capsys):
    def timed_out(*args, **kwargs):
        raise subprocess.TimeoutExpired(["git", "-C", "/secret/argv", "status"], 120)

    monkeypatch.setattr(local_command, "_analyze", timed_out)
    assert local_command.run(tmp_path, cost_cap=2.0, seconds=60, backend="responses") == 2
    assert capsys.readouterr().err == "mentat: TimeoutExpired\n"

    def denied(*args, **kwargs):
        raise OSError(errno.EACCES, "Permission denied", "/secret/path")

    monkeypatch.setattr(local_command, "_analyze", denied)
    assert local_command.run(tmp_path, cost_cap=2.0, seconds=60, backend="responses") == 2
    assert capsys.readouterr().err == "mentat: PermissionError: Permission denied\n"


def test_owner_answers_are_sent_again_in_every_run_and_each_run_records_its_own_delivery(
        project, home, tmp_path, monkeypatch, capsys):
    state = tmp_path.resolve() / "state"
    qid = local_report._question_id("R-1", "Is this intended? Users log in")
    cache = state / "local" / hashlib.sha256(str(project).encode()).hexdigest()[:16]
    for directory in (state, state / "local", cache):
        directory.mkdir(mode=0o700)
    # The previous run asked the question; each later run starts a new session, so it must send the answer again.
    (cache / "last-report.json").write_text(json.dumps({
        "questions": [{"id": qid, "question": "Is this intended? Users log in"}], "answers_sent": []}))
    (project / ".mentat").mkdir()
    (project / ".mentat" / "intent.md").write_text(f"## {qid}\nYes, email only.\n")
    projection = {"requirements": [{"id": "R-1", "area": "functional", "statement": "Users log in",
                                    "origin": "uncertain", "citations": []}]}
    monkeypatch.setattr(local_command, "project", lambda *args, **kwargs: projection)
    answer_digest = hashlib.sha256(b"yes, email only.").hexdigest()

    use_agent(monkeypatch, delivering(state, set()))
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")
    first = report_of(project)
    assert first["answers_sent"] == [{"id": qid, "digest": answer_digest}]
    first_dbs = set(state.rglob("state.db"))

    use_agent(monkeypatch, delivering(state, first_dbs))
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")

    second = report_of(project)
    assert second["answers_sent"] == [{"id": qid, "digest": answer_digest}]
    assert second["questions"][0]["answer"] == "Yes, email only."
    assert not [gap for gap in second["gaps"] if "not delivered" in gap["summary"]]
    (second_db,) = set(state.rglob("state.db")) - first_dbs
    with closing(sqlite3.connect(second_db)) as link:
        messages = [json.loads(row[0]).get("message", "") for row in
                    link.execute("SELECT payload FROM events WHERE kind = 'human_feedback'")]
        consumed = link.execute("SELECT count(*) FROM events WHERE kind = 'feedback_consumed'").fetchone()[0]
    assert consumed == 1 and any("Yes, email only." in message for message in messages)


def delivering(state, before):
    """A model call that holds until the session of the current run has consumed its feedback."""
    def behave():
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and not feedback_consumed_in(set(state.rglob("state.db")) - before):
            time.sleep(0.05)
        return succeeded(SMALL)
    return behave


def feedback_consumed_in(dbs):
    for db in dbs:
        try:
            with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=1)) as link:
                return link.execute("SELECT count(*) FROM events WHERE kind = 'feedback_consumed'").fetchone()[0] > 0
        except sqlite3.Error:
            return False
    return False


def test_a_run_that_never_starts_a_session_keeps_the_questions_so_the_next_run_still_delivers(
        project, home, tmp_path, monkeypatch, capsys):
    state = tmp_path.resolve() / "state"
    qid = local_report._question_id("R-1", "Is this intended? Users log in")
    projection = {"requirements": [{"id": "R-1", "area": "functional", "statement": "Users log in",
                                    "origin": "uncertain", "citations": []}]}
    monkeypatch.setattr(local_command, "project", lambda *args, **kwargs: projection)
    real_coordinator = local_command.Coordinator
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")  # run 1 asks the question
    assert [question["id"] for question in report_of(project)["questions"]] == [qid]

    crashing(monkeypatch, RuntimeError("boom"))  # run 2 fails before any session
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")
    assert report_of(project)["questions"] == []
    (last,) = state.rglob("last-report.json")
    assert [question["id"] for question in json.loads(last.read_text())["questions"]] == [qid]

    (project / ".mentat" / "intent.md").write_text(f"## {qid}\nYes, email only.\n")  # run 3 delivers the answer
    monkeypatch.setattr(local_command, "Coordinator", real_coordinator)
    before = set(state.rglob("state.db"))
    use_agent(monkeypatch, delivering(state, before))
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")

    third = report_of(project)
    assert third["answers_sent"] == [{"id": qid, "digest": hashlib.sha256(b"yes, email only.").hexdigest()}]
    assert third["questions"][0]["answer"] == "Yes, email only."


def test_snapshot_refuses_checkout_drift(project, tmp_path, monkeypatch):
    target = tmp_path / "snapshot-drift"
    target.mkdir(mode=0o700)
    copy = local_command._copy_listed

    def mutate_after_copy(source, destination, **kwargs):
        result = copy(source, destination, **kwargs)
        (source / "app.py").write_text("changed during capture\n")
        return result

    monkeypatch.setattr(local_command, "_copy_listed", mutate_after_copy)
    with pytest.raises(ValueError, match="drift|changed"):
        local_command._snapshot(project, target, 60)


def test_snapshot_refuses_selected_byte_overflow(project, tmp_path, monkeypatch):
    target = tmp_path / "snapshot-overflow"
    target.mkdir(mode=0o700)
    monkeypatch.setattr(local_command, "_MAX_CAPTURE_BYTES", 1, raising=False)
    with pytest.raises(ValueError, match="limit|capacity|exceed"):
        local_command._snapshot(project, target, 60)


def test_snapshot_source_open_is_nonblocking(project, monkeypatch):
    original_open = os.open
    flags_seen = []

    def observe_open(path, flags, *args, **kwargs):
        if path == "app.py":
            flags_seen.append(flags)
        return original_open(path, flags, *args, **kwargs)

    monkeypatch.setattr(os, "open", observe_open)
    with os.fdopen(local_command._open_selected(project, "app.py"), "rb") as source:
        assert source.read() == b"print('hi')\n"
    [flags] = flags_seen
    assert flags & os.O_NONBLOCK


def test_failed_snapshot_write_preserves_previous_report(project, tmp_path, monkeypatch, capsys):
    report_dir = project / ".mentat"
    report_dir.mkdir()
    report = report_dir / "report.json"
    report.write_text("previous report")
    state = tmp_path / "state"
    agent = use_agent(monkeypatch, lambda: succeeded(SMALL))
    original_write = Path.write_bytes

    def partial_write(path, data):
        if path.name == "app.py" and state in path.parents:
            original_write(path, data[:1])
            raise OSError(errno.ENOSPC, "No space left on device")
        return original_write(path, data)

    monkeypatch.setattr(Path, "write_bytes", partial_write)
    assert local_command.run(state, cost_cap=0.1, seconds=60, backend="responses") == 2
    assert "No space left on device" in capsys.readouterr().err
    assert agent.calls == 0
    assert report.read_text() == "previous report"
    assert list(state.glob("local/*/runs/*")) == []


def test_snapshot_retention_prunes_only_unpinned_completed_repos(project, tmp_path, monkeypatch):
    from mentat import local_retention

    cache = tmp_path / "cache"
    cache.mkdir(mode=0o700)
    monkeypatch.setattr(local_retention, "_RESERVATION", 10)
    monkeypatch.setattr(local_retention, "_BUDGET", 30)
    with local_retention.locked(cache):
        first = local_retention.admit(cache, "a", keep=False, toplevel=project)
        (first / "repo").mkdir()
        (first / "repo" / "file").write_bytes(b"x" * 9)
        (first / "state").mkdir()
        local_retention.complete(first, "a" * 40)
        pinned = local_retention.admit(cache, "b", keep=True, toplevel=project)
        (pinned / "repo").mkdir()
        (pinned / "repo" / "file").write_bytes(b"x" * 9)
        local_retention.complete(pinned, "b" * 40)
        latest = local_retention.admit(cache, "c", keep=False, toplevel=project)
        (latest / "repo").mkdir()
        (latest / "repo" / "file").write_bytes(b"x" * 9)
        local_retention.complete(latest, "c" * 40)
        report = json.dumps({"repo": {"snapshot": "c" * 40}})
        (cache / "last-report.json").write_text(report)
        (project / ".mentat").mkdir()
        (project / ".mentat" / "report.json").write_text(report)
        local_retention.admit(cache, "d", keep=False, toplevel=project)
    assert not (first / "repo").exists()
    assert (first / "state").is_dir()
    assert (pinned / "repo").is_dir()
    assert (latest / "repo").is_dir()


@pytest.mark.parametrize("status", ["complete", "pruning"])
@pytest.mark.parametrize("missing", ["snapshot", "bytes"])
def test_retention_never_prunes_with_incomplete_metadata(project, tmp_path, monkeypatch, status, missing):
    from mentat import local_retention

    cache = tmp_path / "cache"
    cache.mkdir(mode=0o700)
    monkeypatch.setattr(local_retention, "_BUDGET", local_retention._RESERVATION)
    with local_retention.locked(cache):
        run = local_retention.admit(cache, "incomplete", keep=False, toplevel=project)
        (run / "repo").mkdir()
        (run / "repo" / "file").write_text("replay material")
        (cache / "last-report.json").write_text(json.dumps({"repo": {"snapshot": "a" * 40}}))
        data = {"version": 1, "status": status, "keep": False, "snapshot": "b" * 40, "bytes": 15}
        del data[missing]
        local_retention._write(run, data)
        with pytest.raises(ValueError, match="capacity"):
            local_retention.admit(cache, "next", keep=False, toplevel=project)
    assert (run / "repo" / "file").read_text() == "replay material"


def test_snapshot_report_uses_capture_identity(project, home, tmp_path, monkeypatch):
    head = git(project, "rev-parse", "HEAD").strip()
    agent = use_agent(monkeypatch, lambda: succeeded(SMALL))
    original = local_command._snapshot

    def edit_after_capture(*args):
        result = original(*args)
        (project / "app.py").write_text("later change\n")
        return result

    monkeypatch.setattr(local_command, "_snapshot", edit_after_capture)
    local_command.run(tmp_path / "state", cost_cap=0.1, seconds=60, backend="responses")
    report = json.loads((project / ".mentat" / "report.json").read_text())
    assert agent.calls
    assert report["repo"]["head"] == head
    assert report["repo"]["uncommitted"] is False


@pytest.mark.parametrize("args", [["--keep-snapshot"], ["check", "--keep-snapshot"]])
def test_keep_snapshot_cli(home, monkeypatch, args):
    seen = []
    monkeypatch.setattr(local_command, "run", lambda *a, **kw: seen.append(kw) or 0)
    assert runner.invoke(app, args).exit_code == 0
    assert seen[0]["keep_snapshot"] is True


@pytest.mark.parametrize("latest", ["another", "same", "unknown"])
def test_retention_recovers_interrupted_prune_and_keeps_state(project, tmp_path, latest):
    from mentat import local_retention

    cache = tmp_path / "cache"
    cache.mkdir(mode=0o700)
    with local_retention.locked(cache):
        run = local_retention.admit(cache, "a", keep=False, toplevel=project)
        (run / "repo").mkdir()
        (run / "state").mkdir()
        local_retention.complete(run, "a" * 40)
        data = local_retention._metadata(run)
        local_retention._write(run, {**data, "status": "pruning"})
        os.rename(run / "repo", run / "repo.pruning")
        report = (json.dumps({"repo": {"snapshot": ("a" if latest == "same" else "b") * 40}})
                  if latest != "unknown" else "incomplete report")
        (cache / "last-report.json").write_text(report)
        local_retention.admit(cache, "b", keep=False, toplevel=project)
    assert local_retention._metadata(run)["status"] == ("pruned" if latest == "another" else "pruning")
    assert (run / "repo.pruning").exists() == (latest != "another")
    assert (run / "state").is_dir()


def test_capture_refusal_preserves_previous_report(project, home, tmp_path, monkeypatch):
    report_dir = project / ".mentat"
    report_dir.mkdir()
    report = report_dir / "report.json"
    report.write_text("previous report")
    agent = use_agent(monkeypatch, lambda: succeeded(SMALL))
    monkeypatch.setattr(local_command, "_MAX_CAPTURE_BYTES", 1)
    state = tmp_path / "state"
    assert local_command.run(state, cost_cap=0.1, seconds=60, backend="responses") == 2
    assert report.read_text() == "previous report"
    assert agent.calls == 0
    assert list(state.glob("local/*/runs/*")) == []


@pytest.mark.parametrize("status,jobs,transitions,unfinished,marker,expected,audit", [
    ("completed", [], [], False, False, True, False),
    ("blocked", [], [], False, False, False, False),
    ("paused", [], [], False, False, False, False),
    ("completed", [{"status": "queued"}], [], False, False, False, False),
    ("completed", [{"status": "running"}], [], False, False, False, False),
    ("completed", [], [object()], False, False, False, False),
    ("completed", [], [], True, False, False, False),
    ("completed", [], [], False, True, False, False),
    # An audit is never resumed: it settles whatever its status or leftover jobs; a live task or a marker holds it.
    ("blocked", [], [], False, False, True, True),
    ("completed", [], [], False, False, True, True),
    ("paused", [], [], False, False, True, True),
    ("paused", [], [], True, False, False, True),
    ("blocked", [], [], True, False, False, True),
    ("paused", [], [], False, True, False, True),
    ("blocked", [{"status": "queued"}, {"status": "running"}], [object()], False, False, True, True),
    ("blocked", [], [], False, True, False, True),
])
def test_retention_requires_terminal_settled_state(tmp_path, status, jobs, transitions, unfinished, marker, expected,
                                                   audit):
    class State:
        path = tmp_path / "state.db"

        def snapshot(self, session_id):
            return {"session": {"status": status}, "jobs": jobs}

        def pending_transitions(self, session_id):
            return transitions

        def pending_feedback(self, session_id, limit):
            return []

    if marker:
        State.path.with_suffix(".termination-unconfirmed").touch()
    coordinator = SimpleNamespace(wait_idle=lambda timeout: not unfinished)
    assert local_command._retention_settled(State(), coordinator, "session", audit=audit) is expected


@pytest.mark.parametrize("status", ["paused", "blocked"])
def test_unresolved_snapshot_remains_protected_after_new_report(project, home, tmp_path, monkeypatch, status):
    from mentat import local_retention

    class UnresolvedFirst(local_command.Coordinator):
        calls = 0

        def run(self, **kwargs):
            result = super().run(**kwargs)
            type(self).calls += 1
            if type(self).calls == 1:
                self.store.session_status(self.session_id, status)
            return result

    monkeypatch.setattr(local_command, "Coordinator", UnresolvedFirst)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path / "state"
    assert local_command.run(state, cost_cap=2, seconds=60, backend="responses") == 0
    cache = next((state / "local").iterdir())
    first = next((cache / "runs").iterdir())
    assert local_retention._metadata(first)["status"] == "active"
    assert local_command.run(state, cost_cap=2, seconds=60, backend="responses") == 0
    assert local_retention._metadata(first)["status"] == "active"
    assert (first / "repo").is_dir()
    # The first snapshot remains reserved even after it is no longer the latest report.
    monkeypatch.setattr(local_retention, "_BUDGET", local_retention._RESERVATION)
    with local_retention.locked(cache), pytest.raises(ValueError, match="capacity"):
        local_retention.admit(cache, "overflow", keep=False, toplevel=project)
    assert (first / "repo").is_dir()


def test_timed_out_snapshot_remains_reserved(project, home, tmp_path, monkeypatch):
    from mentat import local_retention

    class ExpiredTimer:
        def __init__(self, seconds, callback):
            self.callback = callback

        def start(self):
            self.callback()

        def cancel(self):
            pass

    monkeypatch.setattr(local_command.threading, "Timer", ExpiredTimer)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path / "state"
    assert local_command.run(state, cost_cap=2, seconds=60, backend="responses") == 3
    run = next(state.glob("local/*/runs/*"))
    assert local_retention._metadata(run)["status"] == "active"
    assert (run / "repo").is_dir()


def test_audits_that_hit_the_time_limit_release_their_reservations(project, home, tmp_path, monkeypatch):
    from mentat import local_retention

    class ExpiredTimer:
        def __init__(self, seconds, callback):
            self.callback = callback

        def start(self):
            self.callback()

        def cancel(self):
            pass

    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1,
        "source_revision": git(project, "rev-parse", "HEAD").strip(),
        "components": [{"id": "app", "paths": ["app.py"]}],
        "obligations": [{
            "id": "behavior", "source": "app.py", "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    monkeypatch.setattr(local_command.threading, "Timer", ExpiredTimer)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path / "state"
    for _ in range(3):  # three reservations fill the 2 GiB budget unless audits settle
        assert local_command.run(state, cost_cap=2, seconds=60, audit_scope=scope_file, backend="responses") == 3
    cache = next((state / "local").iterdir())
    with local_retention.locked(cache):
        fourth = local_retention.admit(cache, "fourth", keep=False, toplevel=project)
    assert fourth.is_dir()


def test_exact_cost_cap_refuses_the_next_call():
    # A call starts only when its $0.50 reservation fits: 61 calls of $0.025 start (the last at $1.50 spent), not 80.
    usage = {"input_tokens": 25_000, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 0}
    meter, agent, stops = meter_with(lambda: succeeded(usage), cap=2.0)
    for _ in range(61):
        assert call(meter)["status"] == "succeeded"
    assert stops == []
    assert call(meter)["error"] == "cost cap reached"
    assert agent.calls == 61
    assert stops == [True]
    assert meter.report()["capped"] is True


def test_mapping_share_is_spent_at_half_the_cost_cap():
    usage = {"input_tokens": 25_000, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 0}  # $0.025 a call
    meter, _, stops = meter_with(lambda: succeeded(usage), cap=2.0)
    for _ in range(39):
        assert call(meter)["status"] == "succeeded"
    assert not meter.mapping_share_spent()
    assert call(meter)["status"] == "succeeded"
    assert meter.mapping_share_spent() and stops == []


def test_manually_archived_completed_snapshot_releases_capacity(project, tmp_path, monkeypatch):
    from mentat import local_retention

    cache = tmp_path / "cache"
    cache.mkdir(mode=0o700)
    monkeypatch.setattr(local_retention, "_RESERVATION", 10)
    monkeypatch.setattr(local_retention, "_BUDGET", 10)
    with local_retention.locked(cache):
        run = local_retention.admit(cache, "first", keep=False, toplevel=project)
        (run / "repo").mkdir()
        (run / "repo" / "file").write_bytes(b"x" * 10)
        (run / "state").mkdir()
        local_retention.complete(run, "a" * 40)
        os.rename(run / "repo", tmp_path / "archive")
        next_run = local_retention.admit(cache, "next", keep=False, toplevel=project)
    assert next_run.is_dir()
    assert (run / "state").is_dir()
    assert (run / "snapshot-policy.json").is_file()
    assert (tmp_path / "archive" / "file").read_bytes() == b"x" * 10


@pytest.mark.parametrize("metadata", ["active", "ambiguous"])
def test_missing_repo_keeps_active_or_ambiguous_reservation(project, tmp_path, monkeypatch, metadata):
    from mentat import local_retention

    cache = tmp_path / "cache"
    cache.mkdir(mode=0o700)
    monkeypatch.setattr(local_retention, "_RESERVATION", 10)
    monkeypatch.setattr(local_retention, "_BUDGET", 10)
    with local_retention.locked(cache):
        run = local_retention.admit(cache, "first", keep=False, toplevel=project)
        if metadata == "ambiguous":
            (run / "snapshot-policy.json").write_text("invalid")
        with pytest.raises(ValueError, match="capacity"):
            local_retention.admit(cache, "next", keep=False, toplevel=project)


@pytest.mark.parametrize("snapshot", ["tombstone", "unreadable"])
def test_completed_run_keeps_uncertain_snapshot_reservation(project, tmp_path, monkeypatch, snapshot):
    from mentat import local_retention

    cache = tmp_path / "cache"
    cache.mkdir(mode=0o700)
    monkeypatch.setattr(local_retention, "_RESERVATION", 10)
    monkeypatch.setattr(local_retention, "_BUDGET", 10)
    with local_retention.locked(cache):
        run = local_retention.admit(cache, "first", keep=True, toplevel=project)
        repo = run / "repo"
        repo.mkdir()
        (repo / "file").write_bytes(b"x" * 10)
        local_retention.complete(run, "a" * 40)
        if snapshot == "tombstone":
            repo.rename(run / "repo.pruning")
        else:
            original_lstat = Path.lstat

            def inaccessible_repo(path):
                if path == repo:
                    raise PermissionError("fixture")
                return original_lstat(path)

            monkeypatch.setattr(Path, "lstat", inaccessible_repo)
        with pytest.raises(ValueError, match="capacity"):
            local_retention.admit(cache, "next", keep=False, toplevel=project)


@pytest.mark.parametrize('first_delivered', [True, False])
@pytest.mark.parametrize('replace_cache', [False, True])
def test_omitted_question_remains_recognized_across_fresh_sessions(
        project, home, tmp_path, monkeypatch, capsys, first_delivered, replace_cache):
    state = tmp_path.resolve() / 'state'
    qid = owner_answer(project, state)
    (last_report,) = state.rglob('last-report.json')
    starting_question = json.loads(last_report.read_text())['questions'][0]
    replaced = []
    def projection(*args, **kwargs):
        if replace_cache and not replaced:
            replaced.append(True)
            last_report.write_text(json.dumps({'questions': [{'id': 'Q-9876543210',
                'question': 'Different prior question'}], 'answers_sent': []}))
        return {'requirements': []}
    monkeypatch.setattr(local_command, 'project', projection)
    digest = hashlib.sha256(b'yes, email only.').hexdigest()
    if first_delivered:
        use_agent(monkeypatch, delivering(state, set()))
        local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")
    else:
        with monkeypatch.context() as patched:
            patched.setattr(local_command.Coordinator, '_consume_feedback', lambda self: None)
            use_agent(patched, lambda: succeeded(SMALL))
            local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")
    first = report_of(project)
    assert first['questions'] == []
    assert bool(replaced) == replace_cache
    assert starting_question in json.loads(last_report.read_text())['questions']
    assert first['answers_sent'] == ([{'id': qid, 'digest': digest}] if first_delivered else [])
    if not first_delivered:
        assert {'source': 'answer', 'summary': f'answer to {qid} was not delivered; it will be sent next run'} in first['gaps']
    assert not any(gap['source'] == 'unknown_answer' for gap in first['gaps'])
    before = set(state.rglob('state.db'))
    assert before
    use_agent(monkeypatch, delivering(state, before))
    local_command.run(state, cost_cap=2.0, seconds=1800, backend="responses")
    second = report_of(project)
    assert second['questions'] == []
    assert second['answers_sent'] == [{'id': qid, 'digest': digest}]
    assert not any(gap['source'] == 'unknown_answer' for gap in second['gaps'])
    (second_db,) = set(state.rglob('state.db')) - before
    assert feedback_consumed_in({second_db})


AUDIT_RUN_ID = "audit-" + "0" * 32


class RecordingProgress:
    def __init__(self):
        self.events = []
        self.attached = []

    def phase(self, name):
        self.events.append(name)

    def attach(self, store, meter):
        self.events.append("attach")
        self.attached.append((store, meter))


def test_run_id_names_the_run_directory(project, home, tmp_path, monkeypatch):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path.resolve() / "state"
    local_command.run(state, cost_cap=2.0, seconds=1800, run_id=AUDIT_RUN_ID, backend="responses")
    assert [run.name for run in (state / "local").glob("*/runs/*")] == [AUDIT_RUN_ID]


def test_without_progress_the_run_id_is_generated_as_before(project, home, tmp_path, monkeypatch):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path.resolve() / "state"
    local_command.run(state, cost_cap=2.0, seconds=1800, progress=None, backend="responses")
    (run,) = (state / "local").glob("*/runs/*")
    assert re.fullmatch(r"local-\d{8}T\d{6}Z-[0-9a-f]{6}", run.name)


@pytest.mark.parametrize("run_id", ["", ".", "..", "../escape", "a/b", "-option", "has space", "a" * 129])
def test_unsafe_run_id_is_refused_before_anything_is_created(project, home, tmp_path, monkeypatch, capsys, run_id):
    agent = use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path.resolve() / "state"
    code = local_command.run(state, cost_cap=2.0, seconds=1800, run_id=run_id, backend="responses")
    assert code == 2
    assert "run_id must be" in capsys.readouterr().err
    assert agent.calls == 0
    assert not state.exists()


def test_existing_run_directory_is_refused_and_never_removed(project, home, tmp_path, monkeypatch, capsys):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    state = tmp_path.resolve() / "state"
    assert local_command.run(state, cost_cap=2.0, seconds=1800, run_id=AUDIT_RUN_ID, backend="responses") in (0, 3)
    (run,) = (state / "local").glob("*/runs/*")
    (run / "marker").write_text("evidence")
    capsys.readouterr()
    assert local_command.run(state, cost_cap=2.0, seconds=1800, run_id=AUDIT_RUN_ID, backend="responses") == 2
    assert "a run directory with this run_id already exists" in capsys.readouterr().err
    assert (run / "marker").read_text() == "evidence"


def test_progress_reports_phases_in_order_and_attaches_once(project, home, tmp_path, monkeypatch):
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    progress = RecordingProgress()
    local_command.run(tmp_path.resolve() / "state", cost_cap=2.0, seconds=1800, progress=progress, backend="responses")
    assert progress.events == ["preflight", "snapshot", "session", "attach", "report"]
    ((store, meter),) = progress.attached
    assert isinstance(store, Store)
    assert isinstance(meter, local_command.CostCap)


def approved_scope(project, tmp_path, source="app.py"):
    """A scope that approves one obligation, 'behavior', on source at the committed HEAD."""
    scope_file = tmp_path / "scope.json"
    scope_file.write_text(json.dumps({
        "version": 1, "source_revision": git(project, "rev-parse", "HEAD").strip(),
        "components": [{"id": "app", "paths": [source]}],
        "obligations": [{
            "id": "behavior", "source": source, "components": ["app"],
            "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00", "statement": "Preserve application behavior",
            "depends_on": [], "assumptions": [], "checks": [["make", "check"]],
        }],
    }))
    return scope_file


def test_overlay_replaces_files_in_the_snapshot_commit_and_never_the_source(project, tmp_path):
    (project / "openspec" / "specs" / "cap").mkdir(parents=True)
    (project / "openspec" / "specs" / "cap" / "spec.md").write_text("# Cap\n")
    git(project, "add", ".")
    git(project, "commit", "-qm", "spec")
    before = git(project, "rev-parse", "HEAD")

    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    overlay = {".mentat/fas.json": b'{"reviewed": true}\n', "openspec/specs/cap/spec.md": b"# Reviewed\n"}
    base = local_command._snapshot(project, target, 1800, overlay)["base"]

    assert git(target, "show", f"{base}:.mentat/fas.json") == '{"reviewed": true}\n'
    assert git(target, "show", f"{base}:openspec/specs/cap/spec.md") == "# Reviewed\n"
    assert git(project, "rev-parse", "HEAD") == before
    assert (project / "openspec" / "specs" / "cap" / "spec.md").read_text() == "# Cap\n"
    assert not (project / ".mentat").exists()


def test_owner_config_replaces_the_checkout_config_and_the_checkout_file_is_never_read(project, tmp_path):
    custom = {**default_config(project), "session_seconds": 900, "local_checks": [["custom", "check"]]}
    (project / ".mentat").mkdir()
    (project / ".mentat" / "workspace.json").write_text("{not json")  # would fail to parse if it were read
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "config")
    before = (git(project, "rev-parse", "HEAD"), git(project, "for-each-ref"), git(project, "status", "--porcelain"))
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)

    result = local_command._snapshot(project, target, 1800, owner_config=json.dumps(custom).encode())

    assert json.loads((target / ".mentat" / "workspace.json").read_text()) == {**custom, "session_seconds": 1800}
    assert result["checks"] == "Mentat state .mentat/workspace.json"
    assert (project / ".mentat" / "workspace.json").read_text() == "{not json"
    assert (git(project, "rev-parse", "HEAD"), git(project, "for-each-ref"), git(project, "status", "--porcelain")) == before


def test_owner_config_is_the_preflight_and_snapshot_config(project, home, tmp_path, monkeypatch):
    custom = {**pinned(default_config(project)), "local_checks": [["custom", "check"]]}
    (project / ".mentat").mkdir()
    (project / ".mentat" / "workspace.json").write_text("{not json")
    git(project, "add", ".mentat")
    git(project, "commit", "-qm", "config")
    preflight = []
    monkeypatch.setattr(local_command, "runner_ready", preflight.append)

    class Stopped:  # ends the run once the snapshot exists, which is what is under test
        def __init__(self, *args, **kwargs):
            raise ValueError("controller stopped before checkpoint")

    monkeypatch.setattr(local_command, "Coordinator", Stopped)
    use_agent(monkeypatch, lambda: pytest.fail("model called"))
    state = tmp_path.resolve() / "state"
    owner = local_command.OwnerContext(feedback={}, answers=(), overlay={}, config=json.dumps(custom).encode())

    assert local_command.run(state, cost_cap=2.0, seconds=1800, owner=owner, backend="responses") == 2
    assert preflight == [custom]
    (copy,) = state.rglob("workspace.json")
    assert json.loads(copy.read_text()) == {**custom, "session_seconds": 1800}


@pytest.mark.parametrize("name", ["app.py", ".mentat/workspace.json", "openspec/specs/cap/notes.md",
                                  "openspec/specs/../spec.md", "openspec/specs/cap/spec.md/extra"])
def test_overlay_paths_outside_the_reviewed_grammar_are_refused(project, tmp_path, name):
    target = tmp_path.resolve() / "snap"
    target.mkdir(mode=0o700)
    with pytest.raises(ValueError, match="not allowed|unsafe"):
        local_command._snapshot(project, target, 1800, {name: b"x"})


def test_an_overlay_that_changes_an_approved_source_fails_the_source_check(project, home, tmp_path, monkeypatch, capsys):
    (project / "openspec" / "specs" / "cap").mkdir(parents=True)
    (project / "openspec" / "specs" / "cap" / "spec.md").write_text("# Cap\n")
    git(project, "add", ".")
    git(project, "commit", "-qm", "spec")
    scope_file = approved_scope(project, tmp_path, source="openspec/specs/cap/spec.md")
    monkeypatch.setattr(local_command, "ResponsesAgent", lambda: pytest.fail("model initialized"))
    owner = local_command.OwnerContext(feedback={}, answers=(),
                                       overlay={"openspec/specs/cap/spec.md": b"# Changed\n"})

    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800, audit_scope=scope_file, owner=owner, backend="responses") == 2
    assert "differs from the pinned Git revision" in capsys.readouterr().err


def test_owner_feedback_reaches_the_coordinator_as_owner_feedback(project, home, tmp_path, monkeypatch, capsys):
    captured = []

    class Recording:
        def __init__(self, repo, store, meter, worker, github, **kwargs):
            captured.append(kwargs)
            self.stop = threading.Event()
            self.session_id = None

        def run(self):
            raise ValueError("controller stopped before checkpoint")

        def clock(self):
            return 0.0

    monkeypatch.setattr(local_command, "Coordinator", Recording)
    use_agent(monkeypatch, lambda: succeeded(SMALL))
    owner = local_command.OwnerContext(feedback={"behavior": ("Map app.py to this rule.",)}, answers=(), overlay={})

    assert local_command.run(home / "state", cost_cap=2.0, seconds=1800,
                             audit_scope=approved_scope(project, tmp_path), owner=owner, backend="responses") == 2
    assert captured[0]["owner_feedback"] == {"behavior": ("Map app.py to this rule.",)}


def test_an_audit_answers_come_from_the_journal_and_intent_md_is_never_read(project, home, tmp_path, monkeypatch, capsys):
    state = tmp_path.resolve() / "state"
    (project / ".mentat").mkdir()
    (project / ".mentat" / "intent.md").write_text("## Q-0123456789\nFile answer.\n")
    git(project, "add", ".mentat/intent.md")  # a scoped audit needs a clean, committed checkout
    git(project, "commit", "-qm", "intent")
    monkeypatch.setattr(local_report, "owner_answers", lambda *args: pytest.fail("intent.md was read"))
    entry = {"questionId": "Q-0123456789", "question": "Is this intended? Users log in",
             "answer": "Journal answer.", "auditId": "a" * 32, "entryDigest": "b" * 64}
    owner = local_command.OwnerContext(feedback={}, answers=(entry,), overlay={})
    use_agent(monkeypatch, delivering(state, set()))

    local_command.run(state, cost_cap=2.0, seconds=1800, audit_scope=approved_scope(project, tmp_path), owner=owner, backend="responses")

    (db,) = state.rglob("state.db")
    with closing(sqlite3.connect(db)) as link:
        messages = [json.loads(row[0]).get("message", "") for row in
                    link.execute("SELECT payload FROM events WHERE kind = 'human_feedback'")]
    assert any("Journal answer." in message and "from Mentat's decision journal" in message for message in messages)
    assert not any("File answer" in message for message in messages)
