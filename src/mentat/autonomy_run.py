"""Autonomy runs: the detached child that runs one autonomy session at the runner queue, and the reads and cancel that the
service calls.

The service reserves a run (a queued receipt under STATE/autonomy/runs/<runId>, owner.lock held, a queue ticket) and
spawns `python -I -m mentat.autonomy_run`. The child holds owner.lock for its whole life, so a dead child is visible as
an unlocked owner.lock. Only the child writes progress.jsonl and the receipt after queued. The progress and receipt
mechanics are audit_run's. This module must not import the journal writer (decisions, decision_store, service, bridge or
cli): an autonomy run cannot approve anything.
"""

import argparse
import os
import re
import signal
import sys
import threading
from contextlib import ExitStack
from pathlib import Path

from . import audit_run, colima, evidence, local_command, reaper, runqueue, workspace
from .autonomy import Coordinator, load_config, mark_termination_unconfirmed, state_path
from .autonomy_claude import ClaudeAgent
from .autonomy_responses import ResponsesAgent
from .autonomy_runtime import Cancellable, CodexAgent, GitHub, git
from .autonomy_state import Store
from .worker_docker import DockerWorker, runner_ready

RUN_ID = re.compile(r"[a-f0-9]{32}")
ACTIVE = audit_run.ACTIVE
TERMINAL = audit_run.TERMINAL
SETTLED = frozenset({"completed", "blocked", "invalidated"})  # session statuses that a stop does not pause
WORKER_WAIT_SECONDS = 60  # how long the child waits for the Coordinator's worker tasks before it releases the runner
_INTERNAL = ("version", "pid", "pgid", "queueSeq", "cancelRequestedAt")
_PROGRESS = ("phase", "jobs", "usage", "exit", "logTail", "queuePosition")
INTERRUPTED = "Mentat stopped before the run finished; resume the session"
HEAD_MOVED = "The repository changed after the run was queued; start again"
INVALIDATED = "The session is invalidated; start a new session"
UNMETERED = "A model call could not be metered; spend may be understated"
UNEXPECTED = "The run stopped unexpectedly"
UNCONFIRMED = "Worker termination could not be confirmed; inspect the worker before starting another run"


def directory(state: Path, rid: str) -> Path:
    if not isinstance(rid, str) or RUN_ID.fullmatch(rid) is None:
        raise workspace.WorkspaceError("invalid_request", "runId must be 32 lowercase hexadecimal characters")
    return Path(state).expanduser().resolve() / "autonomy" / "runs" / rid


def _existing(state: Path, rid: str) -> Path:
    path = directory(state, rid)
    if not (path / "receipt.json").is_file():
        raise workspace.WorkspaceError("not_found", "Run not found")
    return path


def _receipt(path: Path) -> dict:
    return evidence.read_json(path / "receipt.json")


def _summary(receipt: dict) -> dict:
    return {key: value for key, value in receipt.items() if key not in _INTERNAL}


def _receipts(state: Path):
    """Every run's receipt, reconciled. Reads no progress.jsonl."""
    for receipt in Path(state).expanduser().resolve().glob("autonomy/runs/*/receipt.json"):
        audit_run.watch_status(receipt.parent, "runId", interrupted=INTERRUPTED)  # reconciles first
        yield _receipt(receipt.parent)


def get(state: Path, rid: str) -> dict:
    """The run snapshot: the receipt summary, then the progress fields audit_run reads from progress.jsonl."""
    path = _existing(state, rid)
    progress = audit_run.snapshot(path, interrupted=INTERRUPTED)
    return {**_summary(_receipt(path)), **{key: progress[key] for key in _PROGRESS if key in progress}}


def status(state: Path, rid: str) -> dict:
    """What the bridge's watcher compares on each tick."""
    return audit_run.watch_status(_existing(state, rid), "runId", "repo", "sessionId", interrupted=INTERRUPTED)


def events(state: Path, rid: str, after: int = 0, limit: int = 1000) -> dict:
    return audit_run.read_events(_existing(state, rid), after, limit, interrupted=INTERRUPTED)


def log(state: Path, rid: str, after: int | None = None, limit: int = 65536) -> dict:
    return audit_run.read_log(_existing(state, rid), after, limit, interrupted=INTERRUPTED)


def cancel(state: Path, rid: str) -> dict:
    """Request the run's cancel once and return its snapshot."""
    audit_run.request_cancel(_existing(state, rid), interrupted=INTERRUPTED)
    return get(state, rid)


def active(state: Path) -> list[str]:
    """The IDs of runs that are queued, running or cancel_requested, after reconcile."""
    return [receipt["runId"] for receipt in _receipts(state) if receipt["status"] in ACTIVE]


def runs(state: Path, repo: str) -> list[dict]:
    """The receipts for repo, newest first, at most 100."""
    found = sorted((receipt for receipt in _receipts(state) if receipt["repo"] == repo),
                   key=lambda receipt: receipt["createdAt"], reverse=True)
    return [_summary(receipt) for receipt in found[:100]]


def _queue(receipt: dict):
    if receipt["status"] != "queued":
        return False
    receipt.update(pid=os.getpid(), pgid=os.getpgid(0))


def _start(receipt: dict):
    if receipt["status"] != "queued":
        return False
    receipt.update(status="running", startedAt=evidence.now())


def _session_id(session: str):
    def change(receipt: dict):
        if receipt["sessionId"] is not None:  # set at reservation for resume; set once for run
            return False
        receipt["sessionId"] = session

    return change


def _waiting(path: Path, seq: int, progress: audit_run.Progress):
    """The cancelled() that runqueue.turn polls while the run waits: true once it is no longer queued."""
    last = None

    def cancelled() -> bool:
        nonlocal last
        if _receipt(path)["status"] != "queued":
            return True
        position = runqueue.position(seq)
        if position is not None and position != last:
            last = position
            progress.queue(position)
        return False

    return cancelled


def _pause(store: Store, session: str | None, status: str | None) -> str | None:
    """The session's status after a stop: paused, unless the Coordinator already settled it."""
    if session is None or status in SETTLED:
        return status
    store.session_status(session, "paused")
    return "paused"


def _outcome(path: Path, store: Store, session: str | None, meter: local_command.CostCap,
             timed_out: bool, idle: bool) -> tuple[str, int, dict]:
    """The run's status, exit code and receipt fields once the Coordinator has returned or was interrupted. idle is False
    when its worker tasks were still running after their wait."""
    current = store.session(session)["status"] if session is not None else None
    if not idle:
        mark_termination_unconfirmed(store)
        return "failed", 2, {"error": UNCONFIRMED, "sessionStatus": _pause(store, session, current)}
    if _receipt(path)["status"] == "cancel_requested":
        return "canceled", 130, {"stop": "interrupted", "sessionStatus": _pause(store, session, current)}
    if meter.unmetered:
        return "failed", 2, {"error": UNMETERED}
    if current == "invalidated":
        return "failed", 2, {"error": INVALIDATED, "sessionStatus": current}
    if current == "completed":
        return "completed", 0, {"sessionStatus": current}
    limit = local_command.exit_stop(meter.reason) if meter.reason is not None else ("time limit" if timed_out else None)
    if current == "blocked" and limit is None:
        return "completed", 1, {"sessionStatus": current}
    return "completed", 3, {"stop": limit or "time limit", "sessionStatus": _pause(store, session, current)}


def _session(state: Path, path: Path, receipt: dict, progress: audit_run.Progress) -> tuple[str, int, dict]:
    progress.phase("session")
    repo = Path(receipt["repo"])
    store = Store(state_path(repo, state))
    agent = CodexAgent() if receipt["backend"] == "codex" else ClaudeAgent() if receipt["backend"] == "claude" else ResponsesAgent()
    meter = local_command.CostCap(agent, receipt["costCap"], lambda: coordinator.stop.set(),
                                   lambda: coordinator.stop.is_set(), receipt["backend"])
    coordinator = Coordinator(repo, store, meter, DockerWorker(), GitHub(), mapping_share_spent=meter.mapping_share_spent)
    progress.attach(store, meter, session=lambda: coordinator.session_id,
                    on_session=lambda session: audit_run.update(path, _session_id(session)))
    timed_out = threading.Event()

    def time_limit() -> None:
        timed_out.set()
        coordinator.stop.set()

    timer = threading.Timer(receipt["seconds"], time_limit)
    timer.start()
    try:
        coordinator.run(resume=receipt["sessionId"], spec_surface=receipt["specSurface"])
    except KeyboardInterrupt:  # a cancel can land outside the Coordinator's own handler; the receipt says it was a cancel
        pass
    finally:
        timer.cancel()
        try:
            idle = coordinator.wait_idle(WORKER_WAIT_SECONDS)  # the runner ticket is released only after the workers exit
        except KeyboardInterrupt:  # a stop during the wait: the workers are not confirmed to have exited
            idle = False
    # A resume's session is named by the receipt; a cancel can land before run() adopts it as coordinator.session_id.
    return _outcome(path, store, coordinator.session_id or receipt["sessionId"], meter, timed_out.is_set(), idle)


def _execute(state: Path, path: Path, receipt: dict, progress: audit_run.Progress,
             runner: ExitStack) -> tuple[str, int, dict]:
    progress.phase("waiting_for_runner")
    audit_run.update(path, _queue)  # records the pid and group; a cancel that came first is seen by the wait below
    seq = receipt["queueSeq"]
    try:
        runner.enter_context(runqueue.turn(seq, _waiting(path, seq, progress)))
    except runqueue.Canceled:
        return "canceled", 130, {"stop": "interrupted"}
    if audit_run.update(path, _start)["status"] != "running":
        return "canceled", 130, {"stop": "interrupted"}
    progress.phase("preflight")
    repo = Path(receipt["repo"])
    head = git(repo, "rev-parse", "HEAD")
    if head != receipt["head"]:  # refused before any model call
        return "failed", 2, {"error": HEAD_MOVED}
    runner_ready(load_config(repo, head))
    return _session(state, path, receipt, progress)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(prog="mentat.autonomy_run")
    parser.add_argument("--state", required=True)
    parser.add_argument("--owner-fd", type=int, required=True)
    parser.add_argument("runId")
    args = parser.parse_args(argv)
    if RUN_ID.fullmatch(args.runId) is None:
        return 2
    state = Path(args.state).expanduser().resolve()
    path = state / "autonomy" / "runs" / args.runId
    try:
        receipt = _receipt(path)
        os.chdir(receipt["repo"])
    except (OSError, ValueError):
        return 2
    guard = reaper.start(os.getpid())  # before any work: if this child dies, the reaper ends what it started
    Cancellable.tracker = guard.track
    journal = audit_run.Journal(path / "progress.jsonl")
    progress = audit_run.Progress(journal, receipt["seconds"])
    with ExitStack() as runner:  # the queue ticket is released only after the final receipt is written
        try:
            status, code, fields = _execute(state, path, receipt, progress, runner)
        except KeyboardInterrupt:  # a cancel is SIGINT, and it can land anywhere in a running session
            status, code, fields = "canceled", 130, {"stop": "interrupted"}
        except colima.RunnerError as exc:  # a runner refusal: its next names the operator's next action
            status, code, fields = "failed", 2, {"error": str(exc), "next": exc.next}
        except ValueError as exc:  # a refusal: its message names the next action
            status, code, fields = "failed", 2, {"error": str(exc)}
        except Exception:  # the receipt keeps the class of failure only; the run log has the detail
            status, code, fields = "failed", 2, {"error": UNEXPECTED}
        finally:
            signal.signal(signal.SIGINT, signal.SIG_IGN)  # a late cancel must not cut the final writes
        progress.close()
        progress.phase("finished")
        fields = {"stop": None, "sessionStatus": None, **fields}
        journal.emit("exit", code=code, status=status, stop=fields["stop"], sessionStatus=fields["sessionStatus"])
        audit_run.update(path, audit_run.settle(status, code, fields))
    guard.finish()  # a clean exit: the reaper kills nothing and removes no containers
    os.close(args.owner_fd)
    return code


if __name__ == "__main__":
    sys.exit(main())
