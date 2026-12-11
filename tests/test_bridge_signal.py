"""A stopped bridge process takes its runner child with it: SIGTERM runs close(), which kills the child group."""

import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

FAKE_COLIMA = """#!/bin/sh
case "$1" in
  list) exit 0 ;;
  version) echo 'colima version fake' ;;
  start) echo $$ > '{pid_file}'; exec sleep 60 ;;
esac
"""


def wait_for(predicate, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.05)
    return False


def group_gone(pgid):
    def gone():
        try:
            os.killpg(pgid, 0)
        except ProcessLookupError:
            return True
        return False

    return wait_for(gone, seconds=10)


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX process groups and signals")
def test_sigterm_stops_the_runner_child_and_the_operation(tmp_path):
    state = tmp_path / "state"
    state.mkdir(mode=0o700)
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    pid_file = tmp_path / "pid"
    colima = fake_bin / "colima"
    colima.write_text(FAKE_COLIMA.format(pid_file=pid_file))
    colima.chmod(0o755)
    env = {**os.environ, "PATH": f"{fake_bin}{os.pathsep}{os.environ['PATH']}"}
    mentat = Path(sys.executable).with_name("mentat")

    bridge = subprocess.Popen(
        [str(mentat), "--state", str(state), "bridge", "--stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        env=env,
    )
    try:
        request = {"id": 1, "method": "runner.start", "params": {"operationId": "start-1"}}
        bridge.stdin.write(json.dumps(request).encode() + b"\n")
        bridge.stdin.flush()
        assert wait_for(lambda: pid_file.exists() and pid_file.read_text().strip()), (
            "runner child never started"
        )
        child = int(pid_file.read_text())

        bridge.send_signal(signal.SIGTERM)
        bridge.wait(timeout=30)

        assert group_gone(child), "the runner child group survived the bridge"
        receipt = json.loads((state / "bridge-operations" / "start-1" / "receipt.json").read_text())
        assert receipt["status"] != "running"
    finally:
        if bridge.poll() is None:
            bridge.kill()
            bridge.wait()
        bridge.stdin.close()
