"""The runner queue: FIFO across processes, dead owners pruned, cancel while waiting, one queue for every STATE.

The tests use a tmp HOME, so the queue lives under it. No test touches the runner, Docker or Keychain.
"""

import fcntl
import os
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

from mentat import runqueue


@pytest.fixture
def home(tmp_path, monkeypatch):
    path = tmp_path / "home"
    path.mkdir()
    monkeypatch.setenv("HOME", str(path))
    return path


@pytest.fixture
def owners(tmp_path):
    """Owner locks the test holds. close() simulates the holder dying."""

    class Owners:
        def __init__(self):
            self.fds = {}

        def hold(self, name: str) -> Path:
            path = tmp_path / name
            fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
            fcntl.flock(fd, fcntl.LOCK_EX)
            self.fds[path] = fd
            return path

        def close(self, path: Path) -> None:
            os.close(self.fds.pop(path))

    held = Owners()
    yield held
    for fd in held.fds.values():
        os.close(fd)


def queue_root(home: Path) -> Path:
    return home / "Library" / "Application Support" / "Hypertrial" / "queue"


def test_fifo_across_processes_spawned_in_reverse(home, owners, tmp_path):
    """Three waiters start in reverse order and still run in reservation order."""
    seqs = [runqueue.enqueue("audit", f"ref-{n}", tmp_path / "state", f"copy-{n}", owners.hold(f"o{n}.lock"))
            for n in (1, 2, 3)]
    order = tmp_path / "order.txt"
    script = textwrap.dedent("""
        import sys, time
        from mentat import runqueue
        seq = int(sys.argv[1])
        with runqueue.turn(seq, cancelled=lambda: False):
            with open(sys.argv[2], "a") as out:
                out.write(f"{seq}\\n")
            time.sleep(0.3)
    """)
    procs = [subprocess.Popen([sys.executable, "-c", script, str(seq), str(order)]) for seq in reversed(seqs)]
    for proc in procs:
        assert proc.wait(timeout=30) == 0
    assert order.read_text().split() == [str(seq) for seq in seqs]
    assert runqueue.entries() == []


def test_dead_owner_is_pruned_and_next_proceeds(home, owners, tmp_path):
    first = runqueue.enqueue("audit", "a", tmp_path, "a", owners.hold("a.lock"))
    second = runqueue.enqueue("audit", "b", tmp_path, "b", owners.hold("b.lock"))
    owners.close(tmp_path / "a.lock")  # the first holder died without releasing its ticket
    assert [entry["seq"] for entry in runqueue.entries()] == [second]
    assert runqueue.position(first) is None
    with runqueue.turn(second, cancelled=lambda: False):
        assert runqueue.entries()[0]["running"] is True


def test_cli_ticket_dies_with_its_process(home, tmp_path):
    """A CLI ticket (owner=None) is live only while the process that enqueued it lives."""
    script = "from mentat import runqueue; from pathlib import Path; print(runqueue.enqueue('verification', 'v', Path('/s'), 'repo', None))"
    seq = int(subprocess.run([sys.executable, "-c", script], check=True, capture_output=True, text=True).stdout)
    assert runqueue.entries() == []
    assert not (queue_root(home) / f"{seq:010d}.json").exists()


def test_cancel_while_waiting_raises_and_drops_ticket(home, owners, tmp_path):
    head = runqueue.enqueue("audit", "a", tmp_path, "a", owners.hold("a.lock"))
    waiting = runqueue.enqueue("audit", "b", tmp_path, "b", owners.hold("b.lock"))
    with runqueue.turn(head, cancelled=lambda: False):
        with pytest.raises(runqueue.Canceled):
            with runqueue.turn(waiting, cancelled=lambda: True):
                pass
        assert [entry["seq"] for entry in runqueue.entries()] == [head]


def test_exception_in_turn_releases_runner_and_ticket(home, owners, tmp_path):
    first = runqueue.enqueue("audit", "a", tmp_path, "a", owners.hold("a.lock"))
    second = runqueue.enqueue("audit", "b", tmp_path, "b", owners.hold("b.lock"))
    with pytest.raises(ValueError):
        with runqueue.turn(first, cancelled=lambda: False):
            raise ValueError("boom")
    assert [entry["seq"] for entry in runqueue.entries()] == [second]
    with runqueue.turn(second, cancelled=lambda: False):
        assert runqueue.entries()[0]["running"] is True


def test_turn_releases_runner_lock_even_when_the_ticket_drop_fails(home, owners, tmp_path, monkeypatch):
    seq = runqueue.enqueue("audit", "a", tmp_path, "a", owners.hold("a.lock"))

    def failing_drop(seq):
        raise OSError("drop failed")

    monkeypatch.setattr(runqueue, "_drop", failing_drop)
    with pytest.raises(OSError, match="drop failed"):
        with runqueue.turn(seq, cancelled=lambda: False):
            pass
    probe = os.open(queue_root(home) / "runner.lock", os.O_RDWR)
    try:
        fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)  # BlockingIOError here would mean the runner fd leaked
    finally:
        os.close(probe)


def test_positions_and_running_flag(home, owners, tmp_path):
    seqs = [runqueue.enqueue("audit", str(n), tmp_path, str(n), owners.hold(f"{n}.lock")) for n in (1, 2, 3)]
    assert [(entry["position"], entry["running"]) for entry in runqueue.entries()] == [(1, False), (2, False), (3, False)]
    with runqueue.turn(seqs[0], cancelled=lambda: False):
        assert [(entry["position"], entry["running"]) for entry in runqueue.entries()] == [(1, True), (2, False), (3, False)]
        assert runqueue.position(seqs[2]) == 3
    assert runqueue.position(seqs[0]) is None
    assert runqueue.position(seqs[1]) == 1


def test_two_states_share_one_queue(home, owners, tmp_path):
    cli_state, duke_state = tmp_path / "cli-state", tmp_path / "duke-state"
    first = runqueue.enqueue("audit", "a", cli_state, "copy-a", owners.hold("a.lock"))
    second = runqueue.enqueue("verification", "op-1", duke_state, "copy-b", owners.hold("b.lock"))
    assert [(entry["seq"], entry["state"]) for entry in runqueue.entries()] == [(first, str(cli_state)),
                                                                              (second, str(duke_state))]
    assert (queue_root(home) / "next").read_text() == str(second)


def test_tickets_are_private(home, owners, tmp_path):
    seq = runqueue.enqueue("audit", "a", tmp_path, "a", owners.hold("a.lock"))
    ticket = queue_root(home) / f"{seq:010d}.json"
    assert ticket.stat().st_mode & 0o777 == 0o600


def test_concurrent_processes_get_unique_seqs(home, tmp_path):
    """Five processes enqueue at once; each keeps its CLI ticket alive until released on stdin."""
    script = textwrap.dedent("""
        import sys
        from pathlib import Path
        from mentat import runqueue
        print(runqueue.enqueue("autonomy", "run", Path("/state"), "repo", None), flush=True)
        sys.stdin.read()
    """)
    procs = [subprocess.Popen([sys.executable, "-c", script], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True) for _ in range(5)]
    try:
        seqs = sorted(int(proc.stdout.readline()) for proc in procs)
        assert seqs == [1, 2, 3, 4, 5]
        assert [entry["seq"] for entry in runqueue.entries()] == seqs
    finally:
        for proc in procs:
            proc.stdin.close()
            proc.wait(timeout=30)
    assert runqueue.entries() == []
