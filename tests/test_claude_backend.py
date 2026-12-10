"""The claude backend's selection, sign-in preflights, sign-in start and cost meter. A fake `ant` on PATH only; no network."""

import os
import subprocess
import threading
import time
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import pytest
from test_local_command import FakeAgent
from typer.testing import CliRunner

from mentat import autonomy_claude, cli, colima, local_command, pricing, service, workspace
from mentat import bridge as bridge_module
from mentat.bridge import Bridge

SIGNED_IN = {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"}
AID = "a" * 32
RESERVE_DOLLARS = pricing.claude_worst_case_units(autonomy_claude.MAX_TOKENS) / pricing.UNITS_PER_DOLLAR
USAGE = {"input_tokens": 1000, "output_tokens": 100, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture(autouse=True)
def fresh_sign_in_state(monkeypatch):
    """No sign-in child is left running and no status check is cached between tests."""
    monkeypatch.setattr(bridge_module, "_sign_in_child", None)
    monkeypatch.setattr(autonomy_claude, "_status_cache", None)


@pytest.fixture
def quiet(monkeypatch):
    """system.status without the real Colima, Codex, ant or Keychain."""
    monkeypatch.setattr(colima, "status", lambda: {"state": "missing", "detail": "x", "next": "start_runner"})
    monkeypatch.setattr(bridge_module, "codex_status", lambda: {"ready": False, "next": "install_codex"})
    monkeypatch.setattr(bridge_module, "claude_status", lambda: SIGNED_IN)
    monkeypatch.setattr(service, "secret_status", lambda _name: {"set": False, "last4": None})


@pytest.fixture
def fake_ant_on_path(tmp_path, monkeypatch):
    """An `ant` that records its argv and environment in a file, so no real sign-in is touched."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ant = bin_dir / "ant"
    ant.write_text("#!/bin/sh\nexit 0\n")
    ant.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    return ant


def test_system_status_reports_the_claude_sign_in(state, quiet):
    status = Bridge(state).call("system.status", {})
    assert status["claude"] == SIGNED_IN


def test_claude_sign_in_starts_ant_login_detached_without_the_api_key_variables(state, fake_ant_on_path, monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-api03-fixture")
    monkeypatch.setenv("ANTHROPIC_AUTH_TOKEN", "fixture-token")
    bridge = Bridge(state)
    spawned = []

    reaped = threading.Event()

    class FakePopen:
        def __init__(self, args, **kwargs):
            spawned.append((args, kwargs))

        def wait(self):
            reaped.set()
            return 0

    monkeypatch.setattr(subprocess, "Popen", FakePopen)

    assert bridge.call("settings.claudeSignIn", {}) == {"started": True}
    assert reaped.wait(5)  # the child is waited for in the background
    [(args, kwargs)] = spawned
    assert args == [str(fake_ant_on_path), "auth", "login"]
    assert kwargs["start_new_session"] is True
    assert kwargs["stdin"] == kwargs["stdout"] == kwargs["stderr"] == subprocess.DEVNULL
    assert "ANTHROPIC_API_KEY" not in kwargs["env"] and "ANTHROPIC_AUTH_TOKEN" not in kwargs["env"]


def test_claude_sign_in_while_a_login_runs_starts_no_second_child(state, fake_ant_on_path, monkeypatch):
    release = threading.Event()
    spawned = []

    class FakePopen:
        def __init__(self, args, **kwargs):
            spawned.append(args)

        def wait(self):
            release.wait(10)
            return 0

    monkeypatch.setattr(subprocess, "Popen", FakePopen)
    bridge = Bridge(state)
    assert bridge.call("settings.claudeSignIn", {}) == {"started": True}
    assert bridge.call("settings.claudeSignIn", {}) == {"started": True}
    assert len(spawned) == 1
    release.set()
    deadline = time.monotonic() + 5
    while bridge_module._sign_in_child is not None and time.monotonic() < deadline:
        time.sleep(0.01)
    assert bridge_module._sign_in_child is None


def test_claude_sign_in_forgets_the_cached_status_so_the_next_read_is_fresh(state, fake_ant_on_path, monkeypatch):
    class FakePopen:
        def __init__(self, args, **kwargs):
            pass

        def wait(self):
            return 0

    monkeypatch.setattr(subprocess, "Popen", FakePopen)
    monkeypatch.setattr(autonomy_claude, "_status_cache", (time.monotonic(), {"stale": True}))
    assert Bridge(state).call("settings.claudeSignIn", {}) == {"started": True}
    assert autonomy_claude._status_cache is None


def test_claude_sign_in_without_ant_is_a_clear_bridge_error(state, tmp_path, monkeypatch):
    empty = tmp_path / "empty"
    empty.mkdir()
    monkeypatch.setenv("PATH", str(empty))
    monkeypatch.setattr(subprocess, "Popen", lambda *a, **k: pytest.fail("ant is missing: nothing may start"))

    with pytest.raises(ValueError, match="ant is not installed"):
        Bridge(state).call("settings.claudeSignIn", {})


def test_claude_sign_in_takes_no_parameters(state):
    with pytest.raises(ValueError, match="Unexpected method parameters"):
        Bridge(state).call("settings.claudeSignIn", {"started": True})


def test_the_agent_backend_defaults_to_claude_and_names_the_choices(monkeypatch):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    assert cli.selected_backend(None) == "claude"
    monkeypatch.setenv("MENTAT_AGENT_BACKEND", "responses")
    assert cli.selected_backend(None) == "responses"
    assert cli.selected_backend("codex") == "codex"
    with pytest.raises(ValueError, match="unknown agent backend: gpt; use claude, responses or codex"):
        cli.selected_backend("gpt")


def test_claude_takes_a_cost_cap_from_one_dollar_with_a_two_dollar_default(monkeypatch):
    assert service._limits("claude", 1800, None, 3600) == ("claude", 2.0)
    assert service._limits("claude", 1800, 1, 3600) == ("claude", 1.0)
    assert service._limits("claude", 1800, 50, 3600) == ("claude", 50.0)
    assert service._limits("responses", 1800, None, 3600) == ("responses", 2.0)
    assert service._limits("responses", 1800, 0.5, 3600) == ("responses", 0.5)


@pytest.mark.parametrize("backend, cost_cap, message", [
    ("claude", 0.99, "costCap must be from 1.00 to 50 dollars"),
    ("claude", 0.5, "costCap must be from 1.00 to 50 dollars"),
    ("claude", 50.01, "costCap must be from 1.00 to 50 dollars"),
    ("responses", 0.49, "costCap must be from 0.50 to 50 dollars"),
    ("codex", 2.0, "costCap is only for the claude and responses backends"),
    ("gpt", None, "backend must be claude, codex or responses"),
])
def test_claude_limits_refuse_what_no_run_may_take(backend, cost_cap, message):
    with pytest.raises(workspace.WorkspaceError, match=message) as caught:
        service._limits(backend, 1800, cost_cap, 3600)
    assert caught.value.code == "invalid_request"


def test_mentat_check_refuses_a_claude_cap_below_one_dollar_as_a_usage_error(tmp_path, monkeypatch):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    result = CliRunner().invoke(cli.app, ["--state", str(tmp_path / "state"), "check", "--cost-cap", "0.5"])
    assert result.exit_code == 2 and "--cost-cap must be at least 1 for --agent-backend claude" in result.output


def test_claude_preflight_refuses_without_a_sign_in_and_reads_nothing_for_other_backends(monkeypatch):
    monkeypatch.setattr(service, "claude_status", lambda: {**SIGNED_IN, "signedIn": False})
    with pytest.raises(workspace.WorkspaceError, match="Sign in to Claude in Setup") as caught:
        service._claude_preflight("claude")
    assert caught.value.code == "invalid_request"

    monkeypatch.setattr(service, "claude_status", lambda: SIGNED_IN)
    service._claude_preflight("claude")

    monkeypatch.setattr(service, "claude_status", lambda: pytest.fail("only the claude backend reads the sign-in"))
    service._claude_preflight("codex")
    service._claude_preflight("responses")


def test_audit_start_refuses_a_claude_sign_out_before_the_runner_guard(state, monkeypatch):
    monkeypatch.setattr(service, "claude_status", lambda: {**SIGNED_IN, "signedIn": False})
    monkeypatch.setattr(service.workspace, "get", lambda _state, _wid: {})
    entered = []

    @contextmanager
    def guard():
        entered.append(True)
        yield

    with pytest.raises(workspace.WorkspaceError, match="Sign in to Claude in Setup"):
        service.audit_start(state, AID, "ws-1", 1800, backend="claude", runner_guard=guard)
    assert entered == []


def claude_meter(usage):
    """A meter on the claude backend whose one call succeeds with the given usage."""
    result = {"status": "succeeded", "result": {}, "session_id": "msg_1", "backend": "claude",
              "events": [{"type": "message.completed", "usage": usage}]}
    agent: Any = FakeAgent(lambda: result)
    return local_command.CostCap(agent, 2.0, lambda: None, lambda: False, backend="claude")


@pytest.mark.parametrize("usage, dollars", [
    (USAGE, 0.00015),
    ({**USAGE, "input_tokens": 100_000, "output_tokens": 10_000}, 0.015),
    ({**USAGE, "input_tokens": 200_000, "output_tokens": 10_000}, 0.125),
])
def test_claude_usage_is_priced_at_the_claude_rates_in_the_cost_meter(usage, dollars):
    meter = claude_meter(usage)
    meter.run(Path("."), {}, Path("."), timeout_seconds=5)
    assert meter.report()["spent"] == pytest.approx(dollars, abs=1e-9)


def test_claude_usage_with_cache_tokens_fails_closed_in_the_cost_meter():
    meter = claude_meter({**USAGE, "cache_read_input_tokens": 5})
    result = meter.run(Path("."), {}, Path("."), timeout_seconds=5)
    assert result["status"] == "failed"
    assert meter.report()["unmetered"] == 1 and meter.report()["spent"] == 0


UNKNOWN = {"status": "failed", "error": "usage unknown", "events": [], "session_id": None, "model": "claude-haiku-5-5",
           "usage_unknown": True}


def meter_for(behave, backend, cap=10.0, stop=lambda: None, stopping=lambda: False):
    agent: Any = FakeAgent(behave)
    return local_command.CostCap(agent, cap, stop, stopping, backend=backend)


@pytest.mark.parametrize("backend, dollars", [("claude", RESERVE_DOLLARS), ("responses", 0.5)])
def test_a_call_with_unknown_usage_settles_at_the_backend_reserve_and_stops_the_run(backend, dollars):
    stops = []
    meter = meter_for(lambda: UNKNOWN, backend, stop=lambda: stops.append(True))
    assert meter.run(Path("."), {}, Path("."), timeout_seconds=5)["status"] == "failed"
    report = meter.report()
    assert report["spent"] == pytest.approx(dollars) and report["unmetered"] == 1 and report["reason"] == "usage unknown"
    assert report["reserve_settled"] == {"calls": 1, "dollars": pytest.approx(dollars)}
    assert stops == [True]
    refused = meter.run(Path("."), {}, Path("."), timeout_seconds=5)  # the stop refuses the next call, and names its model
    assert refused["status"] == "failed" and refused["model"] == ("claude-haiku-5-5" if backend == "claude" else "gpt-6.1-terra")


def test_claude_cap_of_one_dollar_admits_one_call_at_the_worst_case_reserve():
    assert RESERVE_DOLLARS < 1.0  # the claude cap floor
    ok = {"status": "succeeded", "result": {}, "session_id": "msg_1", "backend": "claude",
          "events": [{"type": "message.completed", "usage": USAGE}]}
    meter = meter_for(lambda: ok, "claude", cap=1.0)
    assert meter.run(Path("."), {}, Path("."), timeout_seconds=5)["status"] == "succeeded"
    assert meter.report()["calls"] == 1 and meter.report()["capped"] is False
    assert meter.report()["reserve_settled"] == {"calls": 0, "dollars": 0.0}  # a metered call settles at its usage


def test_a_call_with_unknown_usage_cut_short_by_our_own_stop_is_cancelled_not_unmetered():
    stopped = threading.Event()
    cut = {**UNKNOWN, "error": "operation cancelled", "cancelled": True}
    meter = meter_for(lambda: cut, "claude", stop=stopped.set, stopping=stopped.is_set)
    stopped.set()  # the stop came first, as cancel_all does
    assert meter.run(Path("."), {}, Path("."), timeout_seconds=5)["cancelled"] is True
    report = meter.report()
    assert report["cancelled"] == 1 and report["unmetered"] == 0 and report["reason"] is None
    assert report["spent"] == pytest.approx(RESERVE_DOLLARS)
    assert report["reserve_settled"]["calls"] == 1  # settled at the reserve, and cut short
    assert local_command._verdict("blocked", meter, interrupted=False, timed_out=True)[0] == 3  # the time limit, not exit 2
