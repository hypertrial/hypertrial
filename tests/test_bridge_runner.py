"""Runner and image operations on the bridge: in-progress reporting, conflicts and the `next` action."""

import fcntl
import io
import json
import os
import platform
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest
import typer
from typer.testing import CliRunner

from hypertrial import bridge, cli, colima, keychain, process, proof_checker
from hypertrial.audit import execute
from hypertrial.bridge import Bridge, serve
from hypertrial.state import state_directory

RUNNER_SCOPE = {"kind": "runner.start", "recreate": False}
FIXTURE = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v3.json").read_text())[
    "examples"
]


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def quiet_status(monkeypatch):
    """Keep system.status off the real Colima, Claude and Keychain installations."""
    monkeypatch.setattr(colima, "status", lambda: dict(FIXTURE["runnerStatusMissing"]))
    monkeypatch.setattr(
        bridge,
        "claude_status",
        lambda: {
            "ready": True,
            "detail": "Claude API key is set",
            "models": [{"id": "claude-haiku-5-5", "label": "Haiku 5.5"}],
        },
    )
    monkeypatch.setattr(
        bridge, "lean_status", lambda: {"state": "missing", "next": "build_lean_image"}
    )
    monkeypatch.setattr(bridge, "secret_status", lambda: {"set": False, "last4": None})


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
        raise colima.RunnerError("Runner is stopped: hypertrial runner start", "start_runner")

    monkeypatch.setattr(colima, "start", stopped)
    bridge_ = Bridge(state)
    bridge_.call("runner.start", {"operationId": "start-9"})
    bridge_.workers[(str(state), "start-9")].join(timeout=10)
    snapshot = bridge_.operation_get({"operationId": "start-9"})
    assert snapshot["status"] == "failed" and snapshot["next"] == "start_runner"
    assert snapshot["error"] == "Runner is stopped: hypertrial runner start"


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
        ("settings.setApiKey", {"key": "sk-ant-test-1234567890abcdef"}, {"hostConsent": True}),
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


SYSTEM_EXAMPLES = [
    "systemStatusWithOperations",
    "systemStatusWithApiKey",
    "systemStatusWithApiKeyError",
    "systemStatusLean",
]


def operations_for(name, state):
    """The receipts each system.status example reports as in progress, left running as a live bridge does."""
    if name == "systemStatusWithOperations":
        return [
            running(state, "start-1", RUNNER_SCOPE),
            running(
                state,
                "build-1",
                {
                    "kind": "runner.image.build",
                    "template": "python",
                    "repo": "/repo",
                    "revision": "a" * 40,
                },
            ),
        ]
    if name == "systemStatusLean":
        return [running(state, "lean-image-1", {"kind": "runner.image.build", "template": "lean"})]
    return []


@pytest.mark.parametrize("name", SYSTEM_EXAMPLES)
def test_system_status_is_exactly_its_fixture_example(state, monkeypatch, name):
    example = FIXTURE[name]
    monkeypatch.setattr(bridge, "identity", lambda: example["core"])
    monkeypatch.setattr(bridge, "claude_status", lambda: example["claude"])
    monkeypatch.setattr(colima, "status", lambda: example["runner"])
    monkeypatch.setattr(bridge, "secret_status", lambda: example["apiKey"])
    image_id = example["lean"]["imageId"]

    def lean_image():
        if image_id is None:
            raise colima.RunnerError("Lean image is missing", "build_lean_image")
        return image_id

    monkeypatch.setattr(proof_checker, "lean_image", lean_image)
    z3_image_id = example["z3"]["imageId"]

    def z3_image():
        if z3_image_id is None:
            raise colima.RunnerError("the z3 image is missing", "build_z3_image")
        return z3_image_id

    monkeypatch.setattr(execute, "z3_image", z3_image)
    owners = operations_for(name, state)
    try:
        assert Bridge(state).call("system.status", {}) == example
    finally:
        for owner in owners:
            owner.close()


def test_operation_get_matches_the_running_runner_snapshot(state, quiet_status):
    owner = running(state, "start-1", RUNNER_SCOPE)
    try:
        assert (
            Bridge(state).call("operation.get", {"operationId": "start-1"})
            == FIXTURE["runnerSnapshot"]
        )
    finally:
        owner.close()


def test_api_key_settings_answer_exactly_the_fixture_examples(state, monkeypatch):
    stored = {}
    monkeypatch.setattr(keychain, "store", lambda item, value: stored.update(value=value))
    monkeypatch.setattr(keychain, "delete", lambda item: stored.clear())
    output = io.BytesIO()
    serve(state, io.BytesIO(json.dumps(FIXTURE["apiKeySetRequest"]).encode() + b"\n"), output)
    assert json.loads(output.getvalue()) == {"id": 38, "result": FIXTURE["apiKeySet"]}
    assert Bridge(state).call("settings.clearApiKey", {}) == FIXTURE["apiKeyCleared"]


def completed(state, operation_id, status, **outcome):
    """A receipt that a bridge finished earlier, so no owner lock is held."""
    directory = state_directory(state) / "bridge-operations" / operation_id
    directory.mkdir(parents=True)
    scope = {"kind": "runner.start", "recreate": False, "state": str(state)}
    (directory / "receipt.json").write_text(
        json.dumps(
            {
                "operationId": operation_id,
                "kind": "runner.start",
                "scope": scope,
                "status": status,
                **outcome,
            }
        )
    )


def test_operation_get_reports_a_completed_and_a_failed_runner_start(state, quiet_status):
    completed(state, "start-1", "completed", result=FIXTURE["runnerStatusRunning"])
    completed(
        state,
        "start-2",
        "failed",
        error="Runner is stopped: hypertrial runner start",
        next="start_runner",
    )
    bridge_ = Bridge(state)
    assert (
        bridge_.call("operation.get", {"operationId": "start-1"})
        == FIXTURE["runnerSnapshotCompleted"]
    )
    assert (
        bridge_.call("operation.get", {"operationId": "start-2"}) == FIXTURE["runnerSnapshotFailed"]
    )


def test_unknown_operation_is_not_found_and_names_no_path(state, quiet_status):
    with pytest.raises(bridge.BridgeNotFound, match="Unknown operation") as caught:
        Bridge(state).call("operation.get", {"operationId": "nope"})
    assert caught.value.code == "not_found" and str(state) not in str(caught.value)


def test_system_status_reuses_one_keychain_read_for_thirty_seconds(
    state, quiet_status, monkeypatch
):
    reads = []
    monkeypatch.setattr(
        bridge, "secret_status", lambda: reads.append(1) or {"set": False, "last4": None}
    )
    bridge_ = Bridge(state)
    bridge_.call("system.status", {})
    bridge_.call("system.status", {})
    assert len(reads) == 1
    bridge_.api_key = (
        bridge_.api_key[0] - 31,
        bridge_.api_key[1],
    )  # the cached read is now 31 seconds old
    bridge_.call("system.status", {})
    assert len(reads) == 2


def test_a_key_set_or_cleared_on_the_bridge_shows_on_the_next_status(
    state, quiet_status, monkeypatch
):
    current = {"set": False, "last4": None}
    monkeypatch.setattr(bridge, "secret_status", lambda: dict(current))
    monkeypatch.setattr(
        keychain, "store", lambda item, value: current.update(set=True, last4=value[-4:])
    )
    monkeypatch.setattr(keychain, "delete", lambda item: current.update(set=False, last4=None))
    bridge_ = Bridge(state)
    assert bridge_.call("system.status", {})["apiKey"] == {"set": False, "last4": None}
    bridge_.call("settings.setApiKey", {"key": "sk-ant-test-1234567890abcdef"})
    assert bridge_.call("system.status", {})["apiKey"] == {"set": True, "last4": "cdef"}
    bridge_.call("settings.clearApiKey", {})
    assert bridge_.call("system.status", {})["apiKey"] == {"set": False, "last4": None}


def test_lean_status_reports_a_host_without_apple_silicon_as_not_ready(monkeypatch):
    monkeypatch.setattr(platform, "machine", lambda: "x86_64")
    assert bridge.lean_status() == FIXTURE["leanStatusUnsupportedHost"]


def test_close_kills_a_runner_child_before_the_operation_is_marked(
    state, quiet_status, monkeypatch, tmp_path
):
    pid_file = tmp_path / "pid"
    child = f"import os, time; open({str(pid_file)!r}, 'w').write(str(os.getpid())); time.sleep(60)"

    def slow_start(recreate=False):
        code, _, _ = process.run([sys.executable, "-c", child], output_limit=1000, timeout=120)
        if code:
            raise colima.RunnerError("Runner start was stopped", "start_runner")
        return {}

    monkeypatch.setattr(colima, "start", slow_start)
    bridge_ = Bridge(state)
    bridge_.call("runner.start", {"operationId": "start-1"})
    deadline = time.monotonic() + 10
    # The child creates the file before it writes the pid, so wait for the content.
    while not (pid_file.exists() and pid_file.read_text()) and time.monotonic() < deadline:
        time.sleep(0.05)
    pid = int(pid_file.read_text())
    bridge_.close()
    with pytest.raises(ProcessLookupError):
        os.kill(pid, 0)
    receipt = json.loads(
        (state_directory(state) / "bridge-operations" / "start-1" / "receipt.json").read_text()
    )
    assert receipt["status"] == "interrupted"
    assert receipt["error"] == "Bridge closed before the operation stopped"
    assert "next" not in receipt


def test_an_invalid_api_key_answers_the_fixture_error(state):
    # No store patch: the real validation refuses the key before the Keychain is touched.
    output = io.BytesIO()
    serve(
        state,
        io.BytesIO(b'{"id":39,"method":"settings.setApiKey","params":{"key":"sk-short"}}' + b"\n"),
        output,
    )
    assert json.loads(output.getvalue()) == FIXTURE["apiKeyInvalidError"]


def test_ctrl_c_while_waiting_exits_130_and_closes_the_bridge_through_kill_all(state, monkeypatch):
    killed = []
    monkeypatch.setattr(process, "kill_all", lambda timeout=2.0: killed.append(True))
    monkeypatch.setattr(
        Bridge, "operation_start", lambda self, params, kind: {"operationId": params["operationId"]}
    )

    def interrupted(self, params):
        raise KeyboardInterrupt

    monkeypatch.setattr(Bridge, "operation_get", interrupted)

    class Ctx:
        obj = {"state": state}

    with pytest.raises(typer.Exit) as exit_:
        cli._operation(Ctx(), "runner.start", {"recreate": False})
    assert exit_.value.exit_code == 130 and killed == [True]
