"""The M9 bridge: the eleven autonomy methods, their strict params and forwarding, the autonomy.updated watcher, and the
runner.start marker clear.

No model, Docker, Codex or GitHub runs here. The runner and Codex checks pass through the S1 fakes, and no autonomy run is
spawned: the forwarding test replaces the service, and the watcher test replaces the run listing.
"""

from pathlib import Path

import pytest
import test_bridge_s1 as s1
from fakes import pinned
from test_bridge_s1 import EXAMPLES, FIXTURE, refused, running, same_shape, wait_operation

from mentat import autonomy, autonomy_run, colima, service
from mentat.bridge import _ALLOWED, METHODS, AuditWatcher, Bridge

# The S1 fixtures, bound here so that pytest finds them in this module.
fakes, home, state, repo = s1.fakes, s1.home, s1.state, s1.repo

RID = "7d2f9a4c1e8b4f3a9c6d5e4f3a2b1c0d"
SESSION = "3c9e7a1b5d2f4e6a8b0c1d2e3f4a5b6c"
AUTONOMY = sorted(method for method in METHODS if method.startswith("autonomy."))
RUN_NOTIFICATION = {"runId", "repo", "sessionId", "status", "progressBytes", "logBytes"}


def test_the_eleven_autonomy_methods_are_on_the_wire_and_in_the_fixture():
    assert len(AUTONOMY) == 11
    assert set(AUTONOMY) <= set(FIXTURE["methods"])


@pytest.mark.parametrize("name", [name for name in EXAMPLES if name.startswith("autonomy") and name.endswith("Request")])
def test_fixture_requests_use_only_the_strict_params(name):
    example = EXAMPLES[name]
    assert set(example["params"]) <= _ALLOWED[example["method"]]


def test_the_run_notification_has_the_watcher_fields():
    assert set(EXAMPLES["autonomyUpdatedNotification"]["params"]) == RUN_NOTIFICATION


@pytest.mark.parametrize("method", AUTONOMY)
def test_every_autonomy_method_refuses_unknown_params(state, method):
    error = refused(state, method, {"unknown": 1})
    assert error == {"code": "invalid_request", "message": "Unexpected method parameters"}


def test_records_revision_must_be_an_integer(state, repo):
    error = refused(state, "autonomy.records", {"repo": str(repo), "sessionId": SESSION, "resource": "claims",
                                                "revision": "57"})
    assert error == {"code": "invalid_request", "message": "revision must be an integer"}


def test_run_on_an_uninitialized_repository_is_the_documented_refusal(state, repo):
    error = refused(state, "autonomy.run", {"runId": RID, "repo": str(repo), "backend": "codex"})
    assert error == EXAMPLES["autonomyNotInitializedError"]["error"]


def test_a_runner_refusal_from_init_keeps_its_next_action(state, repo, monkeypatch):
    def not_running(repo):
        raise colima.RunnerError("Runner not running: mentat runner start", "start_runner")

    monkeypatch.setattr(service, "initialize", not_running)
    error = refused(state, "autonomy.init", {"repo": str(repo)})
    assert error == {"code": "invalid_request", "message": "Runner not running: mentat runner start",
                     "next": "start_runner"}


def test_init_and_list_return_the_documented_shapes(state, repo, monkeypatch):
    default = autonomy.default_config
    monkeypatch.setattr(autonomy, "default_config", lambda root: pinned(default(root)))
    bridge = Bridge(state)
    assert same_shape(bridge.call("autonomy.list", {"repo": str(repo)}), {**EXAMPLES["autonomyList"], "policy": None})
    initialized = bridge.call("autonomy.init", {"repo": str(repo)})
    assert same_shape(initialized, EXAMPLES["autonomyInitialized"])
    assert initialized["configCommitted"] is False
    assert (repo / ".mentat" / "workspace.json").is_file()
    assert same_shape(bridge.call("autonomy.list", {"repo": str(repo)}), EXAMPLES["autonomyList"])  # the pinned policy
    bridge.close()


def test_init_is_refused_while_a_runner_operation_runs(state, repo):
    owner = running(state, "runner-1", {"kind": "runner.start", "recreate": False})
    try:
        error = refused(state, "autonomy.init", {"repo": str(repo)})
    finally:
        owner.close()
    assert error["code"] == "conflict" and error["message"] == "Wait for the runner operation to finish"


def test_each_method_forwards_its_params_to_the_service(state, repo, monkeypatch):
    calls = []
    names = ("autonomy_init", "autonomy_start", "autonomy_get", "autonomy_events", "autonomy_log", "autonomy_cancel",
             "autonomy_list", "autonomy_status", "autonomy_records", "autonomy_feedback")
    for name in names:
        monkeypatch.setattr(service, name, lambda *args, _name=name, **kwargs: calls.append((_name, args, kwargs)) or {})
    bridge = Bridge(state)
    root, rid, guard = str(repo), RID, bridge.audit_guard
    bridge.call("autonomy.init", {"repo": root})
    bridge.call("autonomy.run", {"runId": rid, "repo": root, "backend": "codex", "specSurface": "docs/spec.md"})
    bridge.call("autonomy.resume", {"runId": rid, "repo": root, "sessionId": SESSION, "backend": "responses",
                                    "costCap": 1.5})
    bridge.call("autonomy.get", {"runId": rid})
    bridge.call("autonomy.events", {"runId": rid})
    bridge.call("autonomy.log", {"runId": rid, "limit": 10})
    bridge.call("autonomy.cancel", {"runId": rid})
    bridge.call("autonomy.list", {"repo": root})
    bridge.call("autonomy.status", {"repo": root, "sessionId": SESSION})
    bridge.call("autonomy.records", {"repo": root, "sessionId": SESSION, "resource": "claims", "revision": 4})
    bridge.call("autonomy.feedback", {"repo": root, "sessionId": SESSION, "requestId": "req-1", "message": "Look again"})
    state_root = bridge.state_directory()
    assert calls == [
        ("autonomy_init", (state_root, Path(root), "github-protected", False), {}),
        ("autonomy_start", (state_root, rid, Path(root)),
         {"session": None, "spec_surface": "docs/spec.md", "seconds": None, "backend": "codex", "cost_cap": None,
          "runner_guard": guard}),
        ("autonomy_start", (state_root, rid, Path(root)),
         {"session": SESSION, "spec_surface": None, "seconds": None, "backend": "responses", "cost_cap": 1.5,
          "runner_guard": guard}),
        ("autonomy_get", (state_root, rid), {}),
        ("autonomy_events", (state_root, rid, 0, 1000), {}),
        ("autonomy_log", (state_root, rid, None, 10), {}),
        ("autonomy_cancel", (state_root, rid), {}),
        ("autonomy_list", (state_root, Path(root)), {}),
        ("autonomy_status", (state_root, Path(root), SESSION), {}),
        ("autonomy_records", (state_root, Path(root), SESSION, "claims", 0, 25, 4), {}),
        ("autonomy_feedback", (state_root, Path(root), SESSION, "req-1", "Look again"), {}),
    ]
    bridge.close()


@pytest.fixture
def runs(monkeypatch):
    """The run listing the watcher reads: each run's status, session and sizes, as the receipts would report them."""
    runs = {}
    monkeypatch.setattr(service, "queue_list", lambda state: {"entries": []})
    monkeypatch.setattr(autonomy_run, "active", lambda state: [rid for rid, run in runs.items()
                                                               if run["status"] in autonomy_run.ACTIVE])
    monkeypatch.setattr(autonomy_run, "status", lambda state, rid: dict(runs[rid]))
    return runs


def test_watcher_pushes_a_run_on_start_progress_and_its_end_then_reattaches(state, runs):
    pushed = []
    bridge = Bridge(state)
    watcher = AuditWatcher(bridge, pushed.append)

    def tick():
        pushed.clear()
        watcher.tick()
        return [dict(message) for message in pushed]

    def push(run):
        return {"method": "autonomy.updated", "params": dict(run)}

    run = {"runId": RID, "repo": "/repo", "sessionId": None, "status": "queued", "progressBytes": 0, "logBytes": 0}
    runs[RID] = run
    assert tick() == [push(run)]  # the start
    assert tick() == []  # nothing changed
    run.update(status="running", sessionId=SESSION)
    assert tick() == [push(run)]  # the session appears
    run["progressBytes"] = 120
    assert tick() == [push(run)]
    run["status"] = "completed"
    assert tick() == [push(run)]  # the terminal change is sent, because the run was active on the previous tick
    assert tick() == []  # and the run is not looked at again
    run["status"] = "running"
    restarted = AuditWatcher(bridge, pushed.append)
    pushed.clear()
    restarted.tick()
    assert pushed == [push(run)]  # a fresh watcher re-emits an active run, which is how a restart reattaches
    bridge.close()


def test_runner_recreate_clears_only_the_termination_markers(state, monkeypatch):
    state.mkdir(mode=0o700)  # the bridge refuses a state root that is not operator-only
    markers = [state / "workspaces" / name / "state.termination-unconfirmed" for name in ("a" * 64, "b" * 64)]
    for marker in markers:
        marker.parent.mkdir(parents=True)
        marker.write_text("")
    database = state / "workspaces" / ("a" * 64) / "state.db"
    database.write_text("")
    monkeypatch.setattr(colima, "start", lambda recreate: {"status": "started", "recreate": recreate})
    bridge = Bridge(state)
    for number, recreate in enumerate((False, True), 1):
        operation = f"runner-{number}"
        bridge.call("runner.start", {"operationId": operation, "recreate": recreate})
        assert wait_operation(_Api(bridge), operation)["status"] == "completed"
    assert not any(marker.exists() for marker in markers)
    assert database.exists()
    bridge.close()


def test_runner_start_without_recreate_keeps_the_markers(state, monkeypatch):
    state.mkdir(mode=0o700)
    marker = state / "workspaces" / ("c" * 64) / "state.termination-unconfirmed"
    marker.parent.mkdir(parents=True)
    marker.write_text("")
    monkeypatch.setattr(colima, "start", lambda recreate: {"status": "started"})
    bridge = Bridge(state)
    bridge.call("runner.start", {"operationId": "runner-1", "recreate": False})
    assert wait_operation(_Api(bridge), "runner-1")["status"] == "completed"
    assert marker.exists()
    bridge.close()


class _Api:
    """The one call wait_operation makes, over a Bridge."""

    def __init__(self, bridge) -> None:
        self.bridge = bridge

    def call(self, method, params):
        return self.bridge.call(method, params)
