"""Runner and image operations on the bridge: in-progress reporting, conflicts and the `next` action."""

import fcntl
import io
import json
import subprocess
import threading
from pathlib import Path

import pytest
from typer.testing import CliRunner

from mentat import autonomy_runtime, bridge, cli, colima, service
from mentat.bridge import Bridge, serve

RUNNER_SCOPE = {"kind": "runner.start", "recreate": False}
VERIFICATION_SCOPE = {"kind": "verification", "repo": "/none", "base": "a" * 40, "revision": "b" * 40}


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def quiet_status(monkeypatch):
    """Keep system.status off the real Colima and Codex installations."""
    monkeypatch.setattr(colima, "status", lambda: {"state": "missing", "detail": "x", "next": "start_runner"})
    monkeypatch.setattr(bridge, "codex_status", lambda: {"ready": False, "next": "install_codex"})
    monkeypatch.setattr(bridge, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})
    monkeypatch.setattr(service, "secret_status", lambda _name: {"set": False, "last4": None})


def running(state, operation_id, scope):
    """A receipt left `running` with its owner lock held, as a live bridge leaves it."""
    directory = Bridge(state).state_directory() / "bridge-operations" / operation_id
    directory.mkdir(parents=True)
    scope = {**scope, "state": str(state)}
    (directory / "receipt.json").write_text(json.dumps(
        {"operationId": operation_id, "kind": scope["kind"], "scope": scope, "status": "running"}))
    owner = (directory / "owner.lock").open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    return owner


def test_system_status_reports_a_running_runner_operation(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    try:
        assert Bridge(state).call("system.status", {})["operations"] == {"runner": "start-1"}
    finally:
        owner.close()


def test_system_status_reports_a_running_image_build_with_its_repo(state, quiet_status, tmp_path):
    repo = str(tmp_path / "repo")
    owner = running(state, "build-1", {"kind": "runner.image.build", "repo": repo, "revision": "a" * 40})
    try:
        assert Bridge(state).call("system.status", {})["operations"] == {
            "image": {"operationId": "build-1", "repo": repo}}
    finally:
        owner.close()


def test_system_status_omits_operations_when_nothing_runs(state, quiet_status):
    assert Bridge(state).call("system.status", {})["operations"] == {}


def test_a_crashed_operation_is_interrupted_not_in_progress(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    owner.close()  # the owning bridge is gone, so its lock is released
    assert Bridge(state).call("system.status", {})["operations"] == {}


def test_runner_changes_conflict_with_a_running_operation_and_name_it(state, quiet_status, tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                    "commit", "-q", "--allow-empty", "-m", "base"], check=True)
    owner = running(state, "start-1", RUNNER_SCOPE)
    try:
        bridge_ = Bridge(state)
        with pytest.raises(bridge.BridgeConflict, match="start-1") as stop:
            bridge_.call("runner.stop", {})
        assert stop.value.operation_id == "start-1" and stop.value.code == "conflict"
        with pytest.raises(bridge.BridgeConflict) as start:
            bridge_.call("runner.start", {"operationId": "start-2"})
        assert start.value.operation_id == "start-1"
        with pytest.raises(bridge.BridgeConflict):
            bridge_.call("runner.image.build", {"operationId": "build-1", "repo": str(repo)})
        # Replaying the running operation is not a conflict with itself.
        assert bridge_.call("runner.start", {"operationId": "start-1"}) == {"operationId": "start-1"}
    finally:
        owner.close()


def test_conflict_error_carries_the_operation_id_on_the_wire(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    output = io.BytesIO()
    try:
        serve(state, io.BytesIO(b'{"id":9,"method":"runner.stop","params":{}}\n'), output)
    finally:
        owner.close()
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "conflict" and error["operationId"] == "start-1"
    assert set(error) == {"code", "message", "operationId"}
    fixture = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v2.json").read_text())
    assert set(error) == set(fixture["examples"]["conflictError"]["error"])


def test_a_failed_runner_start_reports_its_next_action(state, quiet_status, monkeypatch):
    def stopped(recreate=False):
        raise colima.RunnerError("Runner is stopped: mentat runner start", "start_runner")

    monkeypatch.setattr(colima, "start", stopped)
    bridge_ = Bridge(state)
    bridge_.call("runner.start", {"operationId": "start-9"})
    bridge_.workers[(str(state), "start-9")].join(timeout=10)
    snapshot = bridge_.operation_get({"operationId": "start-9"})
    assert snapshot["status"] == "failed" and snapshot["next"] == "start_runner"
    assert snapshot["error"] == "Runner is stopped: mentat runner start"


def test_colima_status_names_the_next_action(monkeypatch):
    monkeypatch.setattr(colima, "_run", lambda argv, timeout: (127, b"", b""))
    assert colima.status()["next"] == "install_colima"
    monkeypatch.setattr(colima, "_run", lambda argv, timeout: (0, b"", b""))
    missing = colima.status()
    assert missing["state"] == "missing" and missing["next"] == "start_runner"


def test_codex_status_names_the_next_action(monkeypatch):
    def absent(argv, **kwargs):
        raise FileNotFoundError(2, "No such file or directory", "codex")

    monkeypatch.setattr(autonomy_runtime, "_run", absent)
    assert autonomy_runtime.codex_status()["next"] == "install_codex"

    def version_only(argv, **kwargs):
        return "codex-cli " + autonomy_runtime.CODEX_VERSION if argv[1:] == ["--version"] else ""

    monkeypatch.setattr(autonomy_runtime, "_run", version_only)
    monkeypatch.setattr(autonomy_runtime, "_codex_login_mode", lambda env: "api key")
    signed_out = autonomy_runtime.codex_status()
    assert signed_out["ready"] is False and signed_out["next"] == "sign_in_codex"

    def ready(argv, **kwargs):
        if argv[1:] == ["--version"]:
            return "codex-cli " + autonomy_runtime.CODEX_VERSION
        if "--help" in argv:
            return "--ignore-user-config --disable"
        return "\n".join(f"{f} stable true" for f in ("shell_tool", "unified_exec", "apps", "browser_use",
                                                       "computer_use", "multi_agent", "code_mode", "code_mode_host"))

    monkeypatch.setattr(autonomy_runtime, "_run", ready)
    monkeypatch.setattr(autonomy_runtime, "_codex_login_mode", lambda env: "chatgpt")
    final = autonomy_runtime.codex_status()
    assert final["ready"] is True and final["next"] == "none"


def test_runner_operations_cannot_be_cancelled(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    try:
        with pytest.raises(ValueError, match="cannot be cancelled"):
            Bridge(state).call("verification.cancel", {"operationId": "start-1"})
    finally:
        owner.close()


def test_system_status_does_not_snapshot_finished_operations(state, quiet_status):
    directory = Bridge(state).state_directory() / "bridge-operations" / "done-1"
    directory.mkdir(parents=True)
    scope = {"kind": "verification", "repo": "/none", "base": "a" * 40, "revision": "b" * 40,
             "state": str(state)}
    (directory / "receipt.json").write_text(json.dumps(
        {"operationId": "done-1", "kind": "verification", "scope": scope, "status": "completed",
         "runId": "c" * 32}))
    assert Bridge(state).call("system.status", {})["operations"] == {}


def test_unreadable_runner_receipt_blocks_runner_changes(state, quiet_status):
    directory = Bridge(state).state_directory() / "bridge-operations" / "garbled-1"
    directory.mkdir(parents=True)
    (directory / "receipt.json").write_text("{not json")
    with pytest.raises(bridge.BridgeConflict, match="unreadable operation receipt garbled-1; inspect or remove it") as caught:
        Bridge(state).call("runner.start", {"operationId": "start-2"})
    assert caught.value.operation_id == "garbled-1" and caught.value.code == "conflict"
    with pytest.raises(bridge.BridgeConflict, match="unreadable operation receipt garbled-1"):
        Bridge(state).ensure_no_verification(Bridge(state).state_directory())


def test_running_verification_blocks_runner_stop_and_names_it(state, quiet_status):
    owner = running(state, "verify-1", {"kind": "verification", "repo": "/none", "base": "a" * 40,
                                        "revision": "b" * 40})
    try:
        output = io.BytesIO()
        serve(state, io.BytesIO(b'{"id":3,"method":"runner.stop","params":{}}\n'), output)
    finally:
        owner.close()
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "conflict" and error["operationId"] == "verify-1"


def test_runner_stop_failure_is_internal_not_a_refusal(state, quiet_status, monkeypatch):
    def broken_stop():
        raise colima.RunnerError("colima stop failed", "none")

    monkeypatch.setattr(colima, "stop", broken_stop)
    output = io.BytesIO()
    serve(state, io.BytesIO(b'{"id":4,"method":"runner.stop","params":{}}\n'), output)
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "internal" and error["message"] == "colima stop failed"


def test_close_cancels_a_verification_past_a_live_runner_start(state, quiet_status):
    release = threading.Event()
    owners = [running(state, "start-1", RUNNER_SCOPE), running(state, "verify-1", VERIFICATION_SCOPE)]
    bridge_ = Bridge(state)
    for operation_id in ("start-1", "verify-1"):
        worker = threading.Thread(target=release.wait, daemon=True)
        bridge_.workers[(str(state), operation_id)] = worker
        worker.start()
    try:
        bridge_.close()  # must return: the runner start is not cancellable
    finally:
        release.set()
        for owner in owners:
            owner.close()
    operations = bridge_.state_directory() / "bridge-operations"
    assert (operations / "verify-1" / "cancel").exists()
    assert not (operations / "start-1" / "cancel").exists()


def test_runner_stop_plain_value_error_is_internal(state, quiet_status, monkeypatch):
    def failed_stop():
        raise ValueError("runner containers could not be listed")

    monkeypatch.setattr(colima, "stop", failed_stop)
    output = io.BytesIO()
    serve(state, io.BytesIO(b'{"id":5,"method":"runner.stop","params":{}}\n'), output)
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "internal" and error["message"] == "runner containers could not be listed"


@pytest.mark.parametrize("argv", [["runner", "start", "--recreate"], ["runner", "stop"]])
def test_cli_runner_changes_refuse_while_a_verification_runs(state, quiet_status, monkeypatch, argv):
    def changed(*args, **kwargs):
        raise AssertionError("colima changed the runner while a verification ran")

    monkeypatch.setattr(colima, "start", changed)
    monkeypatch.setattr(colima, "stop", changed)
    owner = running(state, "verify-1", VERIFICATION_SCOPE)
    try:
        result = CliRunner().invoke(cli.app, ["--state", str(state), *argv])
    finally:
        owner.close()
    assert result.exit_code == 2, result.output
    assert "Verification verify-1 is in progress" in result.output


@pytest.mark.parametrize("runner_scope", [RUNNER_SCOPE, {"kind": "runner.image.build", "repo": "/repo", "revision": "a" * 40}])
def test_verification_cannot_start_during_a_runner_operation(state, quiet_status, monkeypatch, runner_scope):
    monkeypatch.setattr(Bridge, "operation_scope",
                        lambda self, kind, params, state: (None, {"kind": kind, "state": str(state)}))
    owner = running(state, "runner-1", runner_scope)
    try:
        with pytest.raises(bridge.BridgeConflict, match="runner-1") as caught:
            Bridge(state).call("verification.start", {"operationId": "verify-2"})
    finally:
        owner.close()
    assert caught.value.operation_id == "runner-1"


@pytest.mark.parametrize("removed", [{"runner": "host"}, {"hostConsent": True}])
@pytest.mark.parametrize(("method", "params"), [
    ("verification.start", {"repo": "/none", "base": "a" * 40, "revision": "b" * 40}),
    ("decision.prepare", VERIFICATION_SCOPE),
])
def test_removed_runner_parameters_are_refused_as_invalid_requests(state, quiet_status, method, params, removed):
    output = io.BytesIO()
    request = {"id": 7, "method": method, "params": {**params, **removed}}
    serve(state, io.BytesIO(json.dumps(request).encode() + b"\n"), output)
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "invalid_request" and error["message"] == "Unexpected method parameters"


def test_system_status_and_runner_snapshot_match_the_wire_fixture(state, quiet_status, tmp_path):
    from test_bridge import assert_contains

    fixture = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v2.json").read_text())["examples"]
    owner = running(state, "start-1", RUNNER_SCOPE)
    image_owner = running(state, "build-1", {"kind": "runner.image.build", "repo": "/repo", "revision": "a" * 40})
    try:
        bridge_ = Bridge(state)
        assert_contains(bridge_.call("system.status", {}), fixture["systemStatusWithOperations"])
        assert_contains(bridge_.call("operation.get", {"operationId": "start-1"}), fixture["runnerSnapshot"])
    finally:
        owner.close()
        image_owner.close()
