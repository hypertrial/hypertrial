"""The per-audit reaper: a dead audit child's live groups and owner-labelled containers go; a clean finish does nothing."""

import os
import signal
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

import pytest

from mentat import reaper

FAKE_DOCKER = """#!/bin/sh
echo "$*" >> "$MENTAT_DOCKER_LOG"
case "$3" in ps) echo cid-1 ;; esac
"""

# The audit child of the tests: a grandchild in its own session, tracked, and then the child is SIGKILLed.
GRANDCHILD_AUDIT = """
import os, threading, time
from mentat import autonomy_runtime, reaper
handle = reaper.start(os.getpid())
autonomy_runtime.Cancellable.tracker = handle.track
agent = autonomy_runtime.Cancellable()
threading.Thread(target=agent._execute, args=(["sh", "-c", "echo $$ > grandchild.pid; exec sleep 600"],),
                 kwargs={"timeout": 600}, daemon=True).start()
print("ready", flush=True)
time.sleep(600)
"""

# Registers a group, reaps it (`-`), then dies by SIGKILL: the reaper must leave that group alone.
REAPED_AUDIT = """
import os, signal, subprocess
from mentat import reaper
handle = reaper.start(os.getpid())
group = subprocess.Popen(["sleep", "600"], start_new_session=True)
handle.track(f"+{group.pid}")
handle.track(f"-{group.pid}")
print(group.pid, flush=True)
os.kill(os.getpid(), signal.SIGKILL)
"""

# Starts a reaper and dies by SIGKILL with no groups and no finish.
OWNER_DIES_AUDIT = """
import os, signal
from mentat import reaper
handle = reaper.start(os.getpid())
os.kill(os.getpid(), signal.SIGKILL)
"""


def _alive(pid: int) -> bool:
    # A zombie has ended, whichever process is left to reap it.
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(state) and not state.startswith("Z")


def _wait_for(predicate: Callable[[], bool], seconds: float = 2.0) -> bool:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.05)
    return predicate()


@pytest.fixture
def docker_log(tmp_path, monkeypatch) -> Path:
    bindir = tmp_path / "bin"
    bindir.mkdir()
    fake = bindir / "docker"
    fake.write_text(FAKE_DOCKER)
    fake.chmod(0o755)
    log = tmp_path / "docker.log"
    monkeypatch.setenv("PATH", f"{bindir}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("MENTAT_DOCKER_LOG", str(log))
    return log


def test_sigkilled_audit_child_takes_its_grandchild_with_it(tmp_path: Path, docker_log: Path) -> None:
    parent = subprocess.Popen([sys.executable, "-I", "-c", GRANDCHILD_AUDIT], cwd=tmp_path, stdout=subprocess.PIPE, text=True)
    grandchild = 0
    try:
        assert parent.stdout is not None and parent.stdout.readline().strip() == "ready"
        pid_file = tmp_path / "grandchild.pid"
        assert _wait_for(lambda: pid_file.exists() and pid_file.read_text().strip() != "", 10)
        grandchild = int(pid_file.read_text())
        assert _alive(grandchild)
        parent.send_signal(signal.SIGKILL)
        parent.wait()
        assert _wait_for(lambda: not _alive(grandchild)), "grandchild outlived its SIGKILLed audit child"
    finally:
        parent.kill()
        parent.wait()
        if grandchild and _alive(grandchild):
            os.killpg(grandchild, signal.SIGKILL)


def test_sigkilled_owner_removes_containers_labelled_with_its_pid(docker_log: Path) -> None:
    owner = subprocess.Popen([sys.executable, "-I", "-c", OWNER_DIES_AUDIT])
    assert owner.wait() == -signal.SIGKILL
    assert _wait_for(lambda: docker_log.exists() and "rm -f -v cid-1" in docker_log.read_text())
    lines = docker_log.read_text().splitlines()
    assert f"--context colima-mentat-runner ps -aq --filter label=org.hypertrial.mentat.owner_pid={owner.pid}" in lines


def test_reaped_group_is_not_killed_when_the_owner_dies(docker_log: Path) -> None:
    owner = subprocess.Popen([sys.executable, "-I", "-c", REAPED_AUDIT], stdout=subprocess.PIPE, text=True)
    group = 0
    try:
        assert owner.stdout is not None
        group = int(owner.stdout.readline())
        assert owner.wait() == -signal.SIGKILL
        # The reaper's docker call comes after its kills, so the log means it has finished with the groups.
        assert _wait_for(lambda: docker_log.exists())
        assert _alive(group)
    finally:
        if group:
            os.kill(group, signal.SIGKILL)


def test_finish_is_idempotent_and_track_refuses_after_it() -> None:
    handle = reaper.start(os.getpid())
    handle.finish()
    with pytest.raises(OSError):
        handle.track("+1")
    handle.finish()


def test_clean_finish_kills_nothing_and_removes_no_containers(docker_log: Path) -> None:
    handle = reaper.start(os.getpid())
    untracked = subprocess.Popen(["sleep", "600"], start_new_session=True)
    try:
        handle.finish()  # waits for the reaper to exit
        assert untracked.poll() is None
        assert not docker_log.exists()
    finally:
        untracked.kill()
        untracked.wait()
