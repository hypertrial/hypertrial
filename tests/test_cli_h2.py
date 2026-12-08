"""The H2 CLI: audit start with a backend and caps, audit log, the queue, the API key, runner changes as operations, and
queue tickets for verify.

No model, Docker, Codex or real Keychain runs here. HOME is a temporary directory, so the per-user queue is private to each
test. The Keychain is a fake security binary that logs argv and stdin apart. The image build is faked.
"""

import fcntl
import json
import os
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_service_s1 import IMAGE, source_repo
from typer.testing import CliRunner

from mentat import (
    autonomy_cli,
    cli,
    image,
    keychain,
    local_command,
    reaper,
    runqueue,
    service,
    verification,
    worker_docker,
)
from mentat.autonomy_runtime import Cancellable
from mentat.bridge import Bridge
from mentat.cli import app

runner = CliRunner()
AID = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"
KEY = "sk-abcdefghijklmnopqrst0001"
QUEUE_BUSY = "The runner queue is not empty; wait for queued work to finish before changing the runner"

# A stand-in for /usr/bin/security. It reads -i commands from stdin, keeps one item in a file, and records argv and stdin.
SECURITY = '''import json, os, sys
store = os.environ["FAKE_SECURITY_STORE"]
log = os.environ["FAKE_SECURITY_LOG"]
args = sys.argv[1:]
stdin = sys.stdin.read() if args == ["-i"] else ""
with open(log, "a") as record:
    record.write(json.dumps({"argv": args, "stdin": stdin}) + "\\n")
if args == ["-i"]:
    for line in stdin.splitlines():
        words = line.split()
        if words[:1] == ["add-generic-password"]:
            open(store, "w").write(words[words.index("-w") + 1])
        elif words[:1] == ["delete-generic-password"] and os.path.exists(store):
            os.remove(store)
    sys.exit(0)
if args[:1] == ["find-generic-password"] and os.path.exists(store):
    sys.stdout.write(open(store).read() + "\\n")
    sys.exit(0)
sys.exit(44)
'''


@pytest.fixture(autouse=True)
def home(tmp_path, monkeypatch):
    """The per-user runner queue lives under HOME, so each test has its own."""
    monkeypatch.setenv("HOME", str(tmp_path / "home"))


@pytest.fixture(autouse=True)
def fakes(monkeypatch):
    """Fake the image build and pass the runner and Codex preflights."""
    def fake_build(repo, rev):
        return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}

    monkeypatch.setattr(image, "build", fake_build)
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(service, "codex_status", lambda: {"ready": True, "detail": "ready", "next": "none"})


@pytest.fixture
def held_build(monkeypatch):
    """image.build blocks until the test sets release, so a runner change stays in progress. Returns (building, release)."""
    building, release = threading.Event(), threading.Event()

    def build(repo, rev):
        building.set()
        assert release.wait(60)
        return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}

    monkeypatch.setattr(image, "build", build)
    return building, release


@pytest.fixture
def started(monkeypatch):
    """Replace service.audit_start with a recorder. Returns the list of calls."""
    calls = []

    def start(state, aid, wid, seconds=1800, *, backend, cost_cap=None, runner_guard):
        calls.append({"seconds": seconds, "backend": backend, "cost_cap": cost_cap})
        return {"auditId": aid, "workspaceId": wid, "status": "queued"}

    monkeypatch.setattr(service, "audit_start", start)
    return calls


@pytest.fixture
def keychain_fake(tmp_path, monkeypatch):
    """Point keychain at the fake security. Returns (store, log): the item's file and the call log."""
    script = tmp_path / "security.py"
    script.write_text(SECURITY)
    wrapper = tmp_path / "security"
    wrapper.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" "$@"\n')
    wrapper.chmod(0o755)
    store, log = tmp_path / "keychain-item", tmp_path / "security.log"
    monkeypatch.setenv("FAKE_SECURITY_STORE", str(store))
    monkeypatch.setenv("FAKE_SECURITY_LOG", str(log))
    monkeypatch.setattr(keychain, "SECURITY", str(wrapper))
    return store, log


def test_bare_analysis_holds_a_queue_ticket_while_it_runs(tmp_path, monkeypatch):
    state = tmp_path / "state"
    seen = []

    def run(state, **kwargs):
        seen.append([(entry["kind"], entry["running"]) for entry in runqueue.entries()])
        return 0

    monkeypatch.setattr(local_command, "run", run)
    assert invoke(state).exit_code == 0 and invoke(state, "check").exit_code == 0
    assert seen == [[("audit", True)], [("audit", True)]]
    assert runqueue.entries() == []


def test_queue_turn_runs_a_reaper_for_the_block_and_finishes_it_on_a_clean_exit(tmp_path, monkeypatch):
    events = []

    class Guard:
        def track(self, message):
            events.append(("track", message))

        def finish(self):
            events.append("finish")

    monkeypatch.setattr(reaper, "start", lambda pid: events.append(("start", pid)) or Guard())
    with autonomy_cli.queue_turn("audit", "mentat check", tmp_path, "/repo"):
        assert Cancellable.tracker is not None
        Cancellable.tracker("+7")
    assert Cancellable.tracker is None
    assert events == [("start", os.getpid()), ("track", "+7"), "finish"]


def invoke(state: Path, *args: str, **kwargs):
    return runner.invoke(app, ["--state", str(state), *args], **kwargs)


def hold(directory: Path, kind: str, ref: str, state: Path, label: str):
    """A live queue ticket, as another process would leave it: its owner lock stays flock-held until the returned file closes."""
    owner_lock = directory / f"{ref}.lock"
    owner = owner_lock.open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    runqueue.enqueue(kind, ref, state, label, owner_lock)
    return owner


def wait_until(condition, timeout: float = 60):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, "timed out"
        time.sleep(0.05)


def operation_dirs(state: Path) -> list[Path]:
    return [path for path in (state / "bridge-operations").iterdir() if path.is_dir()]


def test_audit_start_passes_the_backend_time_and_cost_cap(tmp_path, started):
    result = invoke(tmp_path / "state", "audit", "start", "w1", "--backend", "responses", "--time", "600",
                    "--cost-cap", "1", "--json")

    assert result.exit_code == 0, result.output
    assert started == [{"seconds": 600, "backend": "responses", "cost_cap": 1.0}]


def test_audit_start_uses_codex_when_no_backend_is_given(tmp_path, started):
    result = invoke(tmp_path / "state", "audit", "start", "w1", "--json")

    assert result.exit_code == 0, result.output
    assert started == [{"seconds": 1800, "backend": "codex", "cost_cap": None}]


def test_cost_cap_is_refused_with_codex(tmp_path, started):
    result = invoke(tmp_path / "state", "audit", "start", "w1", "--backend", "codex", "--cost-cap", "1")

    assert result.exit_code == 2 and "--cost-cap applies to --backend responses" in result.output
    assert started == []


def test_audit_log_prints_the_tail_once(tmp_path, monkeypatch):
    requests = []

    def log(state, aid, after=None, limit=65536):
        requests.append(after)
        return {"text": "one\n", "next": 4, "size": 4, "done": False}

    monkeypatch.setattr(service, "audit_log", log)

    result = invoke(tmp_path / "state", "audit", "log", AID)

    assert result.exit_code == 0 and result.output == "one\n"
    assert requests == [None]


def test_audit_log_follow_pages_until_the_audit_is_done(tmp_path, monkeypatch):
    pages = [{"text": "one\n", "next": 4, "size": 8, "done": False},
             {"text": "two\n", "next": 8, "size": 8, "done": True}]
    requests = []

    def log(state, aid, after=None, limit=65536):
        requests.append(after)
        return pages[len(requests) - 1]

    monkeypatch.setattr(service, "audit_log", log)
    monkeypatch.setattr(cli.time, "sleep", lambda seconds: None)

    result = invoke(tmp_path / "state", "audit", "log", AID, "--follow")

    assert result.exit_code == 0 and result.output == "one\ntwo\n"
    assert requests == [None, 4]


def test_ctrl_c_stops_following_without_cancelling(tmp_path, monkeypatch):
    cancelled = []
    monkeypatch.setattr(service, "audit_log", lambda state, aid, after=None, limit=65536:
                        {"text": "one\n", "next": 4, "size": 8, "done": False})
    monkeypatch.setattr(service, "audit_cancel", lambda state, aid: cancelled.append(aid))

    def interrupt(seconds):
        raise KeyboardInterrupt

    monkeypatch.setattr(cli.time, "sleep", interrupt)

    result = invoke(tmp_path / "state", "audit", "log", AID, "--follow")

    assert result.exit_code == 0 and result.output == "one\n"
    assert cancelled == []


def test_queue_json_lists_this_state_and_other_states(tmp_path):
    state, other = tmp_path / "state", tmp_path / "other"
    holders = tmp_path / "holders"
    holders.mkdir()
    mine = hold(holders, "audit", AID, state.resolve(), "/copy")
    foreign = hold(holders, "verification", "op-1", other.resolve(), "/elsewhere")
    try:
        listed = json.loads(invoke(state, "queue", "--json").output)
    finally:
        mine.close()
        foreign.close()

    assert [(entry["position"], entry["kind"], entry["running"], entry["local"]) for entry in listed["entries"]] == [
        (1, "audit", False, True), (2, "verification", False, False)]
    assert listed["entries"][0]["ref"] == AID and listed["entries"][0]["label"] == "/copy"
    assert "label" not in listed["entries"][1] and "ref" not in listed["entries"][1]


def test_queue_prints_one_line_per_ticket(tmp_path):
    state = tmp_path / "state"
    assert invoke(state, "queue").output == "The runner queue is empty.\n"
    holders = tmp_path / "holders"
    holders.mkdir()
    mine = hold(holders, "audit", AID, state.resolve(), "/copy")
    foreign = hold(holders, "verification", "op-1", (tmp_path / "other").resolve(), "/elsewhere")
    try:
        lines = invoke(state, "queue").output.splitlines()
    finally:
        mine.close()
        foreign.close()

    assert lines == ["1  audit  /copy  Waiting", "2  verification  Another Mentat State  Waiting"]


def test_runner_start_is_refused_while_a_ticket_is_queued(tmp_path):
    state = tmp_path / "state"
    holders = tmp_path / "holders"
    holders.mkdir()
    holder = hold(holders, "audit", AID, state.resolve(), "/copy")
    try:
        result = invoke(state, "runner", "start")
    finally:
        holder.close()

    assert result.exit_code == 2 and QUEUE_BUSY in result.output
    assert not (state / "bridge-operations").exists() or operation_dirs(state) == []


def test_workspace_create_is_an_operation_the_bridge_reads_while_it_builds(tmp_path, held_build):
    building, release = held_build
    state = tmp_path / "state"
    repo = source_repo(tmp_path / "src")
    outcome = []
    thread = threading.Thread(target=lambda: outcome.append(
        invoke(state, "workspace", "create", str(repo), "--template", "python", "--json")))
    thread.start()
    try:
        assert building.wait(60)
        [directory] = operation_dirs(state)
        bridge = Bridge(state)
        started = time.monotonic()
        snapshot = bridge.operation_get({"operationId": directory.name})
        assert time.monotonic() - started < 1
        assert snapshot["kind"] == "workspace.create" and snapshot["status"] == "running"
    finally:
        release.set()
        thread.join(60)

    assert outcome[0].exit_code == 0, outcome[0].output
    completed = bridge.operation_get({"operationId": directory.name})
    assert completed["status"] == "completed" and json.loads(outcome[0].output) == completed["result"]


def test_ctrl_c_while_a_runner_change_waits_exits_130_and_leaves_the_operation(tmp_path, held_build, monkeypatch):
    building, release = held_build
    state = tmp_path / "state"
    repo = source_repo(tmp_path / "src")
    def interrupt(seconds):
        raise KeyboardInterrupt

    monkeypatch.setattr(cli, "time", SimpleNamespace(sleep=interrupt))

    result = invoke(state, "workspace", "create", str(repo))

    assert result.exit_code == 130 and "is abandoned" in result.output
    [directory] = operation_dirs(state)
    release.set()
    wait_until(lambda: Bridge(state).operation_get({"operationId": directory.name})["status"] == "completed")


def test_verify_waits_behind_a_held_ticket(tmp_path, monkeypatch):
    state = tmp_path / "state"
    repo = tmp_path / "src"
    repo.mkdir()
    holders = tmp_path / "holders"
    holders.mkdir()
    calls = []
    monkeypatch.setattr(verification, "verify", lambda repo, base, rev, campaign, **kwargs:
                        calls.append(rev) or {"status": "pass", "run_id": "run"})
    holder = hold(holders, "audit", AID, state.resolve(), "/copy")
    outcome = []
    thread = threading.Thread(target=lambda: outcome.append(invoke(
        state, "verify", "--repo", str(repo), "--base", "a" * 40, "--rev", "b" * 40, "--json")))
    thread.start()
    try:
        wait_until(lambda: len(runqueue.entries()) == 2)
        assert calls == []
    finally:
        holder.close()
        thread.join(60)

    assert outcome[0].exit_code == 0, outcome[0].output
    assert calls == ["b" * 40]


def test_autonomy_run_waits_behind_a_held_ticket(tmp_path, monkeypatch):
    state = tmp_path / "state"
    repo = tmp_path / "src"
    repo.mkdir()
    holders = tmp_path / "holders"
    holders.mkdir()
    ran = []

    class FakeCoordinator:
        def __init__(self, *args):
            pass

        def run(self, resume=None):
            ran.append(resume)
            return {"session": {"status": "complete", "id": "s1"}, "jobs": [], "requirements": [], "claims": []}

    monkeypatch.setattr(autonomy_cli, "runner_ready", lambda config: None)
    monkeypatch.setattr(autonomy_cli, "load_config", lambda repo, rev: {})
    monkeypatch.setattr(autonomy_cli, "git", lambda repo, *args: "b" * 40)
    monkeypatch.setattr(autonomy_cli, "_store", lambda ctx, repo: None)
    monkeypatch.setattr(autonomy_cli, "_agent", lambda backend: None)
    monkeypatch.setattr(autonomy_cli, "Coordinator", FakeCoordinator)
    monkeypatch.setattr(autonomy_cli, "DockerWorker", lambda: None)
    monkeypatch.setattr(autonomy_cli, "GitHub", lambda: None)
    holder = hold(holders, "audit", AID, state.resolve(), "/copy")
    outcome = []
    thread = threading.Thread(target=lambda: outcome.append(invoke(state, "run", "--repo", str(repo))))
    thread.start()
    try:
        wait_until(lambda: len(runqueue.entries()) == 2)
        assert ran == []
    finally:
        holder.close()
        thread.join(60)

    assert outcome[0].exit_code == 0, outcome[0].output
    assert ran == [None] and json.loads(outcome[0].output)["session_id"] == "s1"


def test_api_key_set_reads_stdin_and_never_takes_the_key_from_argv(keychain_fake):
    store, log = keychain_fake

    result = runner.invoke(app, ["settings", "api-key", "set"], input=f"{KEY}\n")

    assert result.exit_code == 0, result.output
    assert json.loads(result.output) == {"set": True, "last4": KEY[-4:]}
    assert store.read_text() == KEY and KEY not in result.output
    calls = [json.loads(line) for line in log.read_text().splitlines()]
    assert all(KEY not in " ".join(call["argv"]) for call in calls)
    assert any(KEY in call["stdin"] for call in calls)


def test_api_key_set_refuses_a_bad_key_without_echoing_it(keychain_fake):
    store, _ = keychain_fake

    result = runner.invoke(app, ["settings", "api-key", "set"], input="sk-short\n")

    assert result.exit_code == 2 and "The key must be sk- followed by 20 to 200" in result.output
    assert "sk-short" not in result.output and not store.exists()


def test_api_key_status_and_clear(keychain_fake):
    assert json.loads(runner.invoke(app, ["settings", "api-key", "status"]).output) == {"set": False, "last4": None}
    runner.invoke(app, ["settings", "api-key", "set"], input=f"{KEY}\n")

    assert json.loads(runner.invoke(app, ["settings", "api-key", "status"]).output) == {"set": True, "last4": KEY[-4:]}
    assert json.loads(runner.invoke(app, ["settings", "api-key", "clear"]).output) == {"set": False, "last4": None}
    assert json.loads(runner.invoke(app, ["settings", "api-key", "status"]).output) == {"set": False, "last4": None}
