"""The autonomy child and its reads: outcomes per stub mode, the timer, cancel, a moved HEAD, a SIGKILL, paging and the
journal's bytes. The child is tests/autonomy_child_stub.py, which runs autonomy_run.main with the Coordinator, Docker,
GitHub, the runner check and the session ledger replaced, so no test calls a model, Docker, Codex or GitHub. The parent
side that the service owns (reserve, enqueue, lock, spawn) is written here in small form. HOME is a temporary directory,
so the per-user queue is private to each test, and docker on PATH is a fake that records its arguments.
"""

import contextlib
import fcntl
import hashlib
import os
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest
from audit_child_stub import _commit
from audit_events import assert_ordered

from mentat import audit_run, autonomy_run, canonical, evidence, runqueue, workspace
from mentat.autonomy import Coordinator, state_path
from mentat.autonomy_run import HEAD_MOVED, UNEXPECTED
from mentat.autonomy_state import Store

STUB = Path(__file__).with_name("autonomy_child_stub.py")
RID = "7d2f9a4c1e8b4f3a9c6d5e4f3a2b1c0d"
OTHER = "0a1b2c3d4e5f60718293a4b5c6d7e8f9"
SESSION = "3c9e7a1b5d2f4e6a8b0c1d2e3f4a5b6c"
REFUSAL = "commit or preserve working-tree changes before running autonomous work"
FAKE_DOCKER = """#!/bin/sh
echo "$*" >> "{log}"
case "$*" in *" ps "*) echo abc123 ;; esac
"""


class Runs:
    """The parent side: reserved runs (queued receipt, owner.lock held, queue ticket) and their spawned stub children."""

    def __init__(self, state: Path, repo: Path, bin_dir: Path) -> None:
        self.state, self.repo, self.bin_dir, self.procs = state, repo, bin_dir, []
        self.head = _commit(repo, {"README.md": b"autonomy\n"})

    def reserve(self, rid: str, *, mode: str = "run", session: str | None = None, seconds: int = 60,
                backend: str = "codex", cost_cap: float | None = None) -> int:
        path = self.state / "autonomy" / "runs" / rid
        path.mkdir(parents=True)
        owner_path = path / "owner.lock"
        owner = os.open(owner_path, os.O_RDWR | os.O_CREAT, 0o600)
        fcntl.flock(owner, fcntl.LOCK_EX)
        seq = runqueue.enqueue("autonomy", rid, self.state, str(self.repo), owner_path)
        receipt = {"version": 1, "runId": rid, "repo": str(self.repo), "mode": mode, "sessionId": session,
                   "specSurface": None, "seconds": seconds, "backend": backend, "costCap": cost_cap,
                   "head": self.head, "createdAt": "2026-12-08T09:00:00Z", "queueSeq": seq, "status": "queued"}
        evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
        return owner

    def create(self, rid: str, stub: str, **fields) -> subprocess.Popen:
        """Reserve the run and spawn its child in the stub mode, which keeps owner.lock."""
        owner = self.reserve(rid, **fields)
        env = {"PATH": f"{self.bin_dir}{os.pathsep}/usr/bin{os.pathsep}/bin", "HOME": os.environ["HOME"],
               "MENTAT_STUB_MODE": stub, "MENTAT_STUB_GRANDCHILD": str(self.state / f"{rid}.grandchild")}
        with (self.state / "autonomy" / "runs" / rid / "run.log").open("ab") as log:
            proc = subprocess.Popen(
                [sys.executable, "-I", str(STUB), "--state", str(self.state), "--owner-fd", str(owner), rid],
                cwd=self.repo, start_new_session=True, stdin=subprocess.DEVNULL, stdout=log,
                stderr=subprocess.STDOUT, pass_fds=(owner,), env=env,
            )
        os.close(owner)  # the child keeps the lock: a flock belongs to the open file description
        self.procs.append(proc)
        return proc


@pytest.fixture
def runs(tmp_path):
    state, repo, bin_dir = tmp_path / "state", tmp_path / "repo", tmp_path / "bin"
    for directory in (state, repo, bin_dir):
        directory.mkdir()
    (bin_dir / "docker").write_text(FAKE_DOCKER.format(log=tmp_path / "docker.log"))
    (bin_dir / "docker").chmod(0o755)
    harness = Runs(state, repo, bin_dir)
    yield harness
    for proc in harness.procs:
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()


def wait_for(check, timeout: float = 60):
    deadline = time.monotonic() + timeout
    while True:
        value = check()
        if value:
            return value
        assert time.monotonic() < deadline, "timed out waiting for the run"
        time.sleep(0.05)


def terminal(state: Path, rid: str):
    value = autonomy_run.get(state, rid)
    return value if value["status"] in autonomy_run.TERMINAL else None


def grandchild(runs_: Runs, rid: str) -> int:
    return int((runs_.state / f"{rid}.grandchild").read_text())


def gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def events(state: Path, rid: str) -> list[dict]:
    return autonomy_run.events(state, rid, 0, 1000)["events"]


def exit_event(state: Path, rid: str) -> dict:
    return next(event for event in events(state, rid) if event["type"] == "exit")


@pytest.mark.parametrize("mode, status, code, session_status", [
    ("complete", "completed", 0, "completed"),
    ("blocked", "completed", 1, "blocked"),
])
def test_session_outcome_and_event_order(runs, mode, status, code, session_status):
    runs.create(RID, mode)
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["exitCode"], final["sessionStatus"], final["stop"]) == (status, code, session_status, None)
    assert final["sessionId"] == SESSION  # amended once, when the Coordinator created the session
    listed = events(runs.state, RID)
    assert_ordered(listed)
    phases = [event["name"] for event in listed if event["type"] == "phase"]
    assert phases == ["waiting_for_runner", "preflight", "session", "finished"]
    assert any(event["type"] == "job" and event["status"] == "succeeded" for event in listed)
    exit_ = exit_event(runs.state, RID)
    assert {key: exit_[key] for key in ("code", "status", "stop", "sessionStatus")} == {
        "code": code, "status": status, "stop": None, "sessionStatus": session_status}


@pytest.mark.parametrize("mode, error", [("refuse", REFUSAL), ("fail", UNEXPECTED)])
def test_refusal_and_unexpected_failure_keep_their_message(runs, mode, error):
    runs.create(RID, mode)
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["exitCode"], final["error"]) == ("failed", 2, error)
    assert final["sessionId"] is None and final["sessionStatus"] is None
    assert "next" not in final  # only a runner refusal names a next action
    assert_ordered(events(runs.state, RID))


def test_a_runner_refusal_after_queueing_keeps_its_next_action(runs):
    runs.create(RID, "runner")
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["exitCode"], final["error"], final["next"]) == (
        "failed", 2, "Runner not running: mentat runner start", "start_runner")


def test_moved_head_fails_before_any_session(runs):
    runs.create(RID, "head_moved")
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["exitCode"], final["error"]) == ("failed", 2, HEAD_MOVED)
    assert final["sessionId"] is None
    assert "session" not in [e["name"] for e in events(runs.state, RID) if e["type"] == "phase"]


def test_cancel_while_running_pauses_the_session(runs):
    runs.create(RID, "hang", seconds=60)
    wait_for(lambda: autonomy_run.get(runs.state, RID)["status"] == "running" and (runs.state / f"{RID}.grandchild").exists())
    requested = autonomy_run.cancel(runs.state, RID)
    assert requested["status"] in ("cancel_requested", "canceled")
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["exitCode"], final["stop"], final["sessionStatus"]) == (
        "canceled", 130, "interrupted", "paused")
    assert final["sessionId"] == SESSION
    assert exit_event(runs.state, RID)["code"] == 130
    assert_ordered(events(runs.state, RID))
    wait_for(lambda: gone(grandchild(runs, RID)))  # the group that the session started is ended


def test_timer_stops_the_session_at_its_limit(runs):
    runs.create(RID, "hang", seconds=1)
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["exitCode"], final["stop"], final["sessionStatus"]) == (
        "completed", 3, "time limit", "paused")
    assert_ordered(events(runs.state, RID))


def test_cancel_of_a_queued_run_settles_without_a_session(runs):
    blocker = runs.state / "blocker.lock"
    owner = os.open(blocker, os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(owner, fcntl.LOCK_EX)
    runqueue.enqueue("verification", "blocker", runs.state, "/elsewhere", blocker)
    try:
        runs.create(RID, "complete")
        wait_for(lambda: autonomy_run.get(runs.state, RID)["status"] == "queued")
        autonomy_run.cancel(runs.state, RID)
        final = wait_for(lambda: terminal(runs.state, RID))
    finally:
        os.close(owner)
    assert (final["status"], final["exitCode"], final["stop"], final["sessionStatus"]) == (
        "canceled", 130, "interrupted", None)
    assert final["sessionId"] is None
    assert "session" not in [e["name"] for e in events(runs.state, RID) if e["type"] == "phase"]


def test_resume_keeps_the_reserved_session(runs):
    runs.create(RID, "complete", mode="resume", session=SESSION)
    final = wait_for(lambda: terminal(runs.state, RID))
    assert (final["status"], final["sessionId"]) == ("completed", SESSION)


def test_sigkill_leaves_the_run_interrupted_and_no_grandchild(runs):
    proc = runs.create(RID, "hang", seconds=60)
    wait_for(lambda: autonomy_run.get(runs.state, RID)["status"] == "running" and (runs.state / f"{RID}.grandchild").exists())
    pid = grandchild(runs, RID)
    os.killpg(proc.pid, signal.SIGKILL)  # the child leads its own group, which holds the session's grandchild
    proc.wait()
    wait_for(lambda: gone(pid))  # the reaper ends what the dead child started
    stopped = autonomy_run.get(runs.state, RID)
    assert stopped["status"] == "interrupted"
    assert stopped["error"] == "Mentat stopped before the run finished; resume the session"


@pytest.mark.parametrize("mode", ["complete", "blocked", "hang", "fail", "refuse", "head_moved"])
def test_the_decision_journal_is_never_written(runs, mode):
    journal = runs.state / "decisions" / "journal.jsonl"
    journal.parent.mkdir()
    journal.write_bytes(b'{"seq": 1, "kind": "decision"}\n')
    before = hashlib.sha256(journal.read_bytes()).hexdigest()
    runs.create(RID, mode, seconds=1 if mode == "hang" else 60)
    wait_for(lambda: terminal(runs.state, RID))
    assert hashlib.sha256(journal.read_bytes()).hexdigest() == before


def test_reads_page_filter_and_reject(runs):
    runs.create(RID, "complete")
    wait_for(lambda: terminal(runs.state, RID))
    summary = autonomy_run.runs(runs.state, str(runs.repo))
    assert [item["runId"] for item in summary] == [RID]
    assert not {"version", "pid", "pgid", "queueSeq"} & set(summary[0])
    assert autonomy_run.runs(runs.state, "/elsewhere") == []
    assert autonomy_run.active(runs.state) == []
    assert set(autonomy_run.status(runs.state, RID)) == {"runId", "repo", "sessionId", "status", "progressBytes", "logBytes"}
    page = autonomy_run.events(runs.state, RID, 0, 2)
    assert len(page["events"]) == 2 and not page["done"]
    assert autonomy_run.events(runs.state, RID, page["next"], 1000)["done"]
    assert "phase preflight" in autonomy_run.log(runs.state, RID)["text"]
    with pytest.raises(workspace.WorkspaceError) as missing:
        autonomy_run.get(runs.state, OTHER)
    assert missing.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError) as malformed:
        autonomy_run.get(runs.state, "NOT-HEX")
    assert malformed.value.code == "invalid_request"


def test_a_stopped_session_leaves_no_live_lease(tmp_path, monkeypatch):
    """In-process: the Coordinator pauses the session with a worker's lease still live, as a cancel does. The pause must end
    that lease, or resume_session refuses the session until the lease expires."""
    state, repo = tmp_path / "state", tmp_path / "repo"
    state.mkdir()
    repo.mkdir()
    path = state / "autonomy" / "runs" / RID
    path.mkdir(parents=True)
    receipt = {"version": 1, "runId": RID, "repo": str(repo), "mode": "run", "sessionId": None, "specSurface": None,
               "seconds": 60, "backend": "codex", "costCap": None, "head": "head", "createdAt": "2026-12-08T09:00:00Z",
               "queueSeq": 0, "status": "running"}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
    session_ids = []

    class StoppedCoordinator:
        def __init__(self, _repo, store, meter, worker, github, *, mapping_share_spent=None):
            self.store, self.session_id, self.stop = store, None, threading.Event()

        def run(self, *, resume=None, spec_surface=None):
            self.session_id = self.store.new_session(str(repo), "base", "head", {}, 1, 5000)
            session_ids.append(self.session_id)
            self.store.enqueue_job(self.session_id, "scl", "explorer", "item", "digest", {"task": "check"})
            assert self.store.claim_job(self.session_id, "worker", now=2, lease_seconds=7200) is not None
            self.store.session_status(self.session_id, "paused")

        def wait_idle(self, timeout):
            return True

    monkeypatch.setattr(autonomy_run, "Coordinator", StoppedCoordinator)
    monkeypatch.setattr(autonomy_run, "DockerWorker", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "GitHub", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "CodexAgent", lambda: None)
    progress = audit_run.Progress(audit_run.Journal(path / "progress.jsonl"), receipt["seconds"])
    try:
        autonomy_run._session(state, path, receipt, progress)
    finally:
        progress.close()
    store = Store(state_path(repo, state))
    store.resume_session(session_ids[0], now=4, deadline=7204)
    assert store.snapshot(session_ids[0])["jobs"][0]["status"] == "queued"


def test_a_claude_receipt_runs_on_the_claude_agent(tmp_path, monkeypatch):
    """The receipt's backend picks the agent: a claude run builds a ClaudeAgent and no other agent."""
    state, repo = tmp_path / "state", tmp_path / "repo"
    state.mkdir()
    repo.mkdir()
    path = state / "autonomy" / "runs" / RID
    path.mkdir(parents=True)
    receipt = {"version": 1, "runId": RID, "repo": str(repo), "mode": "run", "sessionId": None, "specSurface": None,
               "seconds": 60, "backend": "claude", "costCap": 2.0, "head": "head", "createdAt": "2026-12-08T09:00:00Z",
               "queueSeq": 0, "status": "running"}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
    built, meters = [], []

    class RecordingClaudeAgent(autonomy_run.ClaudeAgent):
        def __init__(self):
            super().__init__()
            built.append(self)

    class StoppedCoordinator:
        def __init__(self, _repo, store, meter, worker, github, *, mapping_share_spent=None):
            self.session_id, self.stop = None, threading.Event()
            meters.append(meter)

        def run(self, *, resume=None, spec_surface=None):
            return None

        def wait_idle(self, timeout):
            return True

    monkeypatch.setattr(autonomy_run, "ClaudeAgent", RecordingClaudeAgent)
    monkeypatch.setattr(autonomy_run, "ResponsesAgent", lambda: pytest.fail("a claude run builds no Responses agent"))
    monkeypatch.setattr(autonomy_run, "CodexAgent", lambda: pytest.fail("a claude run builds no Codex agent"))
    monkeypatch.setattr(autonomy_run, "Coordinator", StoppedCoordinator)
    monkeypatch.setattr(autonomy_run, "DockerWorker", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "GitHub", lambda *args, **kwargs: None)
    progress = audit_run.Progress(audit_run.Journal(path / "progress.jsonl"), receipt["seconds"])
    try:
        autonomy_run._session(state, path, receipt, progress)
    finally:
        progress.close()
    assert len(built) == 1
    assert [meter.backend for meter in meters] == ["claude"]


def _receipt_at(tmp_path: Path, status: str) -> Path:
    path = tmp_path / "run"
    path.mkdir()
    evidence.write_record(path / "receipt.json", canonical.json_bytes({"version": 1, "runId": RID, "status": status}))
    return path


def _stored(tmp_path: Path, status: str) -> tuple[Store, str]:
    store = Store(tmp_path / "state.sqlite")
    session = store.new_session(str(tmp_path / "repo"), "base", "head", {}, 1, 5000)
    if status == "invalidated":
        store.invalidate(session, {"head": "changed"})
    elif status != "running":
        store.session_status(session, status)
    return store, session


@pytest.mark.parametrize("session_status, receipt_status, meter, timed_out, idle, expected", [
    # A stop or a limit never turns a blocked session into paused, and the limit is still the exit 3.
    ("running", "running", {"reason": "cost cap reached"}, False, True,
     ("completed", 3, {"stop": "cost cap", "sessionStatus": "paused"})),
    ("running", "running", {"reason": "ChatGPT plan usage or rate limit reached"}, False, True,
     ("completed", 3, {"stop": "plan limit", "sessionStatus": "paused"})),
    ("running", "running", {}, True, True, ("completed", 3, {"stop": "time limit", "sessionStatus": "paused"})),
    ("blocked", "running", {"reason": "cost cap reached"}, False, True,
     ("completed", 3, {"stop": "cost cap", "sessionStatus": "blocked"})),
    ("blocked", "running", {}, True, True, ("completed", 3, {"stop": "time limit", "sessionStatus": "blocked"})),
    ("blocked", "cancel_requested", {}, False, True,
     ("canceled", 130, {"stop": "interrupted", "sessionStatus": "blocked"})),
    ("blocked", "running", {}, False, True, ("completed", 1, {"sessionStatus": "blocked"})),
    ("completed", "running", {}, False, True, ("completed", 0, {"sessionStatus": "completed"})),
    ("running", "running", {"unmetered": 1}, False, True, ("failed", 2, {"error": autonomy_run.UNMETERED})),
    ("invalidated", "running", {}, False, True,
     ("failed", 2, {"error": autonomy_run.INVALIDATED, "sessionStatus": "invalidated"})),
    ("running", "running", {}, False, False,
     ("failed", 2, {"error": autonomy_run.UNCONFIRMED, "sessionStatus": "paused"})),
    ("blocked", "running", {}, False, False,
     ("failed", 2, {"error": autonomy_run.UNCONFIRMED, "sessionStatus": "blocked"})),
])
def test_outcome_by_session_status_and_stop(tmp_path, session_status, receipt_status, meter, timed_out, idle, expected):
    store, session = _stored(tmp_path, session_status)
    path = _receipt_at(tmp_path, receipt_status)
    fields = {"unmetered": 0, "reason": None, **meter}
    assert autonomy_run._outcome(path, store, session, SimpleNamespace(**fields), timed_out, idle) == expected
    if "sessionStatus" in expected[2]:
        assert store.session(session)["status"] == expected[2]["sessionStatus"]


@pytest.mark.parametrize("stop_during_wait", [False, True])
def test_worker_tasks_that_outlive_the_wait_are_reported_unconfirmed(tmp_path, monkeypatch, stop_during_wait):
    """A worker that outlives the wait, or a stop during the wait, is failed with a termination marker that refuses later runs."""
    state, repo = tmp_path / "state", tmp_path / "repo"
    state.mkdir()
    repo.mkdir()
    path = state / "autonomy" / "runs" / RID
    path.mkdir(parents=True)
    receipt = {"version": 1, "runId": RID, "repo": str(repo), "mode": "run", "sessionId": None, "specSurface": None,
               "seconds": 60, "backend": "codex", "costCap": None, "head": "head", "createdAt": "2026-12-08T09:00:00Z",
               "queueSeq": 0, "status": "running"}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
    waits = []

    class BusyCoordinator:
        def __init__(self, _repo, store, meter, worker, github, *, mapping_share_spent=None):
            self.store, self.session_id, self.stop = store, None, threading.Event()

        def run(self, *, resume=None, spec_surface=None):
            self.session_id = self.store.new_session(str(repo), "base", "head", {}, 1, 5000)

        def wait_idle(self, timeout):
            waits.append(timeout)  # a worker that ignores cancel is still running after the wait
            if stop_during_wait:
                raise KeyboardInterrupt  # a second stop lands during the wait
            return False

    monkeypatch.setattr(autonomy_run, "Coordinator", BusyCoordinator)
    monkeypatch.setattr(autonomy_run, "DockerWorker", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "GitHub", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "CodexAgent", lambda: None)
    progress = audit_run.Progress(audit_run.Journal(path / "progress.jsonl"), receipt["seconds"])
    try:
        outcome = autonomy_run._session(state, path, receipt, progress)
    finally:
        progress.close()
    assert waits == [autonomy_run.WORKER_WAIT_SECONDS] == [60]
    assert outcome == ("failed", 2, {"error": autonomy_run.UNCONFIRMED, "sessionStatus": "paused"})
    # The marker is the container path's: the same file, so runner.start {recreate:true} clears it and nothing else does.
    store = Store(state_path(repo, state))
    marker = state_path(repo, state).with_suffix(".termination-unconfirmed")
    assert marker.read_text().startswith("Worker or agent termination could not be confirmed")
    with pytest.raises(ValueError, match="termination is unconfirmed"):  # Resume and Start are refused by the controller
        Coordinator(repo, store, None, None, None).run(resume=SESSION)


def test_cancel_before_a_resumed_run_adopts_its_session_still_pauses_it(tmp_path, monkeypatch):
    """A cancel's SIGINT can land in Coordinator.run before it adopts the resumed session. The receipt names that session,
    so the exit must still report it as paused."""
    state, repo = tmp_path / "state", tmp_path / "repo"
    state.mkdir()
    repo.mkdir()
    path = state / "autonomy" / "runs" / RID
    path.mkdir(parents=True)
    store = Store(state_path(repo, state))
    session = store.new_session(str(repo), "base", "head", {}, 1, 5000)
    store.session_status(session, "paused")
    receipt = {"version": 1, "runId": RID, "repo": str(repo), "mode": "resume", "sessionId": session, "specSurface": None,
               "seconds": 60, "backend": "codex", "costCap": None, "head": "head", "createdAt": "2026-12-08T09:00:00Z",
               "queueSeq": 0, "status": "cancel_requested"}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))

    class InterruptedCoordinator:
        def __init__(self, _repo, store, meter, worker, github, *, mapping_share_spent=None):
            self.store, self.session_id, self.stop = store, None, threading.Event()

        def run(self, *, resume=None, spec_surface=None):
            raise KeyboardInterrupt  # the cancel lands before run() sets self.session_id

        def wait_idle(self, timeout):
            return True

    monkeypatch.setattr(autonomy_run, "Coordinator", InterruptedCoordinator)
    monkeypatch.setattr(autonomy_run, "DockerWorker", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "GitHub", lambda *args, **kwargs: None)
    monkeypatch.setattr(autonomy_run, "CodexAgent", lambda: None)
    progress = audit_run.Progress(audit_run.Journal(path / "progress.jsonl"), receipt["seconds"])
    try:
        outcome = autonomy_run._session(state, path, receipt, progress)
    finally:
        progress.close()
    assert outcome == ("canceled", 130, {"stop": "interrupted", "sessionStatus": "paused"})
    assert store.session(session)["status"] == "paused"


def test_active_lists_a_running_run(runs):
    runs.create(RID, "hang", seconds=60)
    wait_for(lambda: autonomy_run.get(runs.state, RID)["status"] == "running" and (runs.state / f"{RID}.grandchild").exists())
    assert autonomy_run.active(runs.state) == [RID]
    autonomy_run.cancel(runs.state, RID)
    wait_for(lambda: terminal(runs.state, RID))
    assert autonomy_run.active(runs.state) == []
