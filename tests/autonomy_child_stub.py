"""A stand-in autonomy child for tests: autonomy_run.main with the Coordinator, Docker, GitHub, the runner check, the config
read and the session ledger replaced, so no test calls a model, Docker, Codex or GitHub.

Run as `python -I tests/autonomy_child_stub.py --state STATE --owner-fd N runId`, with MENTAT_STUB_MODE set to:
complete (the session completes), blocked (the session is blocked), hang (the session runs until it is stopped: a SIGINT
or the timer, and then it is paused; it also starts a grandchild process group whose pid goes to the file named by
MENTAT_STUB_GRANDCHILD, which a SIGINT kills and a SIGKILL leaves for the reaper), fail (the Coordinator raises a
RuntimeError), refuse (the Coordinator raises the ValueError a dirty working tree gives), runner (the runner preflight
raises a RunnerError with a next action) or head_moved (a commit lands while the run waits for the runner, so HEAD moves
before the preflight).
"""

import os
import signal
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path

from mentat import autonomy_run, autonomy_runtime, colima, runqueue

SESSION = "3c9e7a1b5d2f4e6a8b0c1d2e3f4a5b6c"
REFUSAL = "commit or preserve working-tree changes before running autonomous work"
JOB_EVENTS = [
    {"seq": 1, "kind": "job_enqueued", "payload": {"job_id": "job-1", "loop": "scl", "role": "reviewer",
                                                   "item_id": "XCHG-002", "input_digest": "x",
                                                   "payload": {"kind": "fas"}}},
    {"seq": 2, "kind": "job_claimed", "payload": {"job_id": "job-1", "worker_id": "w", "attempt": 1,
                                                  "lease_until": 0}},
    {"seq": 3, "kind": "job_finished", "payload": {"job_id": "job-1", "attempt": 1, "status": "succeeded",
                                                   "outcome": {}, "now": 0}},
]


class _Store:
    """The session ledger as the child reads it: the one session, its status and its job events."""

    def __init__(self, path) -> None:
        self.path, self.status = path, None

    def session(self, session_id):
        return {"id": session_id, "status": self.status}

    def session_status(self, session_id, status) -> None:
        self.status = status

    def events(self, session_id, after=0, limit=100):
        return [event for event in JOB_EVENTS if event["seq"] > after][:limit]


class _Coordinator:
    """Coordinator.run's contract: a session is created or resumed, a stop returns with the session paused."""

    def __init__(self, repo, store, agents, worker, github, *, mapping_share_spent=None) -> None:
        self.store, self.stop, self.session_id = store, threading.Event(), None

    def wait_idle(self, timeout):
        return True

    def run(self, *, resume=None, spec_surface=None):
        mode = os.environ["MENTAT_STUB_MODE"]
        if mode == "refuse":
            raise ValueError(REFUSAL)
        if mode == "fail":
            raise RuntimeError("the model host went away")
        self.session_id = resume or SESSION
        if mode == "hang":
            _hang(self)
            self.store.status = "paused"
        else:
            self.store.status = "completed" if mode == "complete" else "blocked"
        return {"session": {"id": self.session_id, "status": self.store.status}}


def _hang(coordinator: _Coordinator) -> None:
    """Run until stop is set. A SIGINT sets stop, as the Coordinator's own handler does, and returns normally."""
    grandchild = subprocess.Popen(["sleep", "60"], start_new_session=True)
    Path(os.environ["MENTAT_STUB_GRANDCHILD"]).write_text(str(grandchild.pid))
    autonomy_runtime.Cancellable.tracker(f"+{grandchild.pid}")  # the reaper hears of the group, as a real spawn reports it
    try:
        while not coordinator.stop.is_set():
            time.sleep(0.05)
    except KeyboardInterrupt:
        coordinator.stop.set()
    finally:
        os.killpg(grandchild.pid, signal.SIGKILL)
        grandchild.wait()
        autonomy_runtime.Cancellable.tracker(f"-{grandchild.pid}")


class _Worker:
    def __init__(self, expected_profile=None) -> None:
        pass


class _GitHub:
    def __init__(self) -> None:
        pass


@contextmanager
def _commit_while_queued(turn):
    """runqueue.turn, with a commit made once the run holds its ticket: HEAD moves before the preflight."""
    with turn:
        repo = Path.cwd()
        subprocess.run(["git", "-C", str(repo), "-c", "user.name=Mentat", "-c", "user.email=mentat@localhost",
                        "commit", "-q", "--allow-empty", "-m", "moved"], check=True)
        yield


def _runner_ready(config) -> None:
    if os.environ.get("MENTAT_STUB_MODE") == "runner":
        raise colima.RunnerError("Runner not running: mentat runner start", "start_runner")


def main(argv=None) -> int:
    autonomy_run.Store = _Store
    autonomy_run.Coordinator = _Coordinator
    autonomy_run.DockerWorker = _Worker
    autonomy_run.GitHub = _GitHub
    autonomy_run.runner_ready = _runner_ready
    autonomy_run.load_config = lambda repo, revision: {}
    if os.environ.get("MENTAT_STUB_MODE") == "head_moved":
        real_turn = runqueue.turn
        runqueue.turn = lambda seq, cancelled: _commit_while_queued(real_turn(seq, cancelled))
    return autonomy_run.main(argv)


if __name__ == "__main__":
    sys.exit(main())
