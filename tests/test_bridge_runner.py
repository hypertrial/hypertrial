"""Runner and image operations on the bridge: in-progress reporting, conflicts and the `next` action."""

import fcntl
import io
import json
import subprocess
import threading
from pathlib import Path

import pytest
from typer.testing import CliRunner

from mentat import bridge, cli, colima
from mentat.bridge import Bridge, serve
from mentat.state import state_directory

RUNNER_SCOPE = {"kind": "runner.start", "recreate": False}
FIXTURE = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v2.json").read_text())[
    "examples"
]


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def quiet_status(monkeypatch):
    """Keep system.status off the real Colima, Claude and Keychain installations."""
    monkeypatch.setattr(
        colima, "status", lambda: {"state": "missing", "detail": "x", "next": "start_runner"}
    )
    monkeypatch.setattr(
        bridge,
        "claude_status",
        lambda: {
            "installed": True,
            "signedIn": True,
            "model": "claude-haiku-5-5",
            "detail": "Signed in to Claude",
        },
    )
    monkeypatch.setattr(
        bridge, "lean_status", lambda: {"state": "missing", "next": "build_lean_image"}
    )
    monkeypatch.setattr(bridge, "secret_status", lambda: {"set": False, "last4": None})


def assert_contains(actual, expected):
    for key, value in expected.items():
        if isinstance(value, dict):
            assert_contains(actual[key], value)
        else:
            assert actual[key] == value


def running(state, operation_id, scope):
    """A receipt left `running` with its owner lock held, as a live bridge leaves it."""
    directory = state_directory(state) / "bridge-operations" / operation_id
    directory.mkdir(parents=True)
    scope = {**scope, "state": str(state)}
    (directory / "receipt.json").write_text(
        json.dumps(
            {
                "operationId": operation_id,
                "kind": scope["kind"],
                "scope": scope,
                "status": "running",
            }
        )
    )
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
    owner = running(
        state,
        "build-1",
        {"kind": "runner.image.build", "template": "python", "repo": repo, "revision": "a" * 40},
    )
    try:
        assert Bridge(state).call("system.status", {})["operations"] == {
            "image": {"operationId": "build-1", "repo": repo}
        }
    finally:
        owner.close()


def test_system_status_omits_operations_when_nothing_runs(state, quiet_status):
    assert Bridge(state).call("system.status", {})["operations"] == {}


def test_a_crashed_operation_is_interrupted_not_in_progress(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    owner.close()  # the owning bridge is gone, so its lock is released
    assert Bridge(state).call("system.status", {})["operations"] == {}


def test_runner_changes_conflict_with_a_running_operation_and_name_it(
    state, quiet_status, tmp_path
):
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(repo),
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ],
        check=True,
    )
    head = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.strip()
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
            bridge_.call(
                "runner.image.build",
                {"operationId": "build-1", "repo": str(repo), "revision": head},
            )
        # Replaying the running operation is not a conflict with itself.
        assert bridge_.call("runner.start", {"operationId": "start-1"}) == {
            "operationId": "start-1"
        }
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
    assert set(error) == set(FIXTURE["conflictError"]["error"])


def test_colima_status_names_the_next_action(monkeypatch):
    monkeypatch.setattr(colima, "_run", lambda argv, timeout: (127, b"", b""))
    assert colima.status()["next"] == "install_colima"
    monkeypatch.setattr(colima, "_run", lambda argv, timeout: (0, b"", b""))
    missing = colima.status()
    assert missing["state"] == "missing" and missing["next"] == "start_runner"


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


def test_runner_stop_failure_is_internal_not_a_refusal(state, quiet_status, monkeypatch):
    def broken_stop():
        raise colima.RunnerError("colima stop failed", "none")

    monkeypatch.setattr(colima, "stop", broken_stop)
    output = io.BytesIO()
    serve(state, io.BytesIO(b'{"id":4,"method":"runner.stop","params":{}}\n'), output)
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "internal" and error["message"] == "colima stop failed"


def test_runner_stop_plain_value_error_is_internal(state, quiet_status, monkeypatch):
    def failed_stop():
        raise ValueError("runner containers could not be listed")

    monkeypatch.setattr(colima, "stop", failed_stop)
    output = io.BytesIO()
    serve(state, io.BytesIO(b'{"id":5,"method":"runner.stop","params":{}}\n'), output)
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert (
        error["code"] == "internal" and error["message"] == "runner containers could not be listed"
    )


def test_close_returns_while_a_runner_start_is_live(state, quiet_status):
    release = threading.Event()
    owner = running(state, "start-1", RUNNER_SCOPE)
    bridge_ = Bridge(state)
    worker = threading.Thread(target=release.wait, daemon=True)
    bridge_.workers[(str(state), "start-1")] = worker
    worker.start()
    try:
        bridge_.close()  # must return: a runner start is not cancellable
    finally:
        release.set()
        owner.close()


@pytest.mark.parametrize("argv", [["runner", "start", "--recreate"], ["runner", "stop"]])
def test_cli_runner_changes_refuse_while_a_runner_operation_runs(
    state, quiet_status, monkeypatch, argv
):
    def changed(*args, **kwargs):
        raise AssertionError("colima changed the runner while a runner operation ran")

    monkeypatch.setattr(colima, "start", changed)
    monkeypatch.setattr(colima, "stop", changed)
    owner = running(state, "start-1", RUNNER_SCOPE)
    try:
        result = CliRunner().invoke(cli.app, ["--state", str(state), *argv])
    finally:
        owner.close()
    assert result.exit_code == 2, result.output
    assert "start-1" in result.output


@pytest.mark.parametrize(
    ("method", "params", "removed"),
    [
        (
            "runner.image.build",
            {"operationId": "build-1", "repo": "/repo", "revision": "a" * 40},
            {"pin": True},
        ),
        ("runner.stop", {}, {"runner": "host"}),
        ("settings.setApiKey", {"key": "sk-test-1234567890abcdef"}, {"hostConsent": True}),
    ],
)
def test_removed_parameters_are_refused_as_invalid_requests(
    state, quiet_status, method, params, removed
):
    output = io.BytesIO()
    request = {"id": 7, "method": method, "params": {**params, **removed}}
    serve(state, io.BytesIO(json.dumps(request).encode() + b"\n"), output)
    error = json.loads(output.getvalue().splitlines()[0])["error"]
    assert error["code"] == "invalid_request" and error["message"] == "Unexpected method parameters"


def test_system_status_and_runner_snapshot_match_the_wire_fixture(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    image_owner = running(
        state,
        "build-1",
        {"kind": "runner.image.build", "template": "python", "repo": "/repo", "revision": "a" * 40},
    )
    try:
        bridge_ = Bridge(state)
        assert_contains(bridge_.call("system.status", {}), FIXTURE["systemStatusWithOperations"])
        assert_contains(
            bridge_.call("operation.get", {"operationId": "start-1"}), FIXTURE["runnerSnapshot"]
        )
    finally:
        owner.close()
        image_owner.close()
