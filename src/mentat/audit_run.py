"""Audit runs: the child that runs one audit under runner.lock, and the reads and cancel that the service calls.

The service reserves an audit, locks owner.lock and spawns `python -I -m mentat.audit_run`. The child holds owner.lock
for its whole life, so a dead child is visible as an unlocked owner.lock. Only the child writes progress.jsonl and the
terminal state of the receipt. This module must not import the journal writer (decisions, decision_store, service,
bridge or cli): an audit cannot approve anything.
"""

import argparse
import fcntl
import hashlib
import json
import os
import re
import signal
import sys
import threading
import time
from contextlib import contextmanager
from datetime import UTC, datetime
from pathlib import Path

from . import canonical, evidence, local_command, scope, workspace

AUDIT_ID = re.compile(r"[a-f0-9]{32}")
ACTIVE = frozenset({"queued", "running", "cancel_requested"})
TERMINAL = frozenset({"completed", "failed", "canceled", "interrupted"})
INTERRUPTED = "Mentat stopped before the audit finished; start a new audit"
SCOPE_CHANGED = "Scope changed after approval"
# shortcut: the journal stops at 20,000 lines to bound its size; upgrade with a rotated file if a run needs more.
_LINE_LIMIT = 20_000
_FINAL = frozenset({"usage", "exit"})
_RECEIPT = ("auditId", "workspaceId", "status", "createdAt", "startedAt", "finishedAt", "seconds", "exitCode",
            "compositionDigest", "error")
_JOB_STATUS = {"job_claimed": "running", "job_retry_limit": "failed", "source_epoch_stale": "stale"}
_TAIL_BYTES = 4096


def run_directory(state: Path, copy: str | Path, aid: str) -> Path:
    """Where local_command writes an audit's run: STATE/local/<16 hex of the copy path>/runs/audit-<aid>."""
    project = hashlib.sha256(str(Path(copy).resolve()).encode()).hexdigest()[:16]
    return Path(state).expanduser().resolve() / "local" / project / "runs" / f"audit-{aid}"


def _directory(state: Path, aid: str) -> Path:
    if not isinstance(aid, str) or AUDIT_ID.fullmatch(aid) is None:
        raise workspace.WorkspaceError("invalid_request", "auditId must be 32 lowercase hexadecimal characters")
    return Path(state).expanduser().resolve() / "audits" / aid


def _receipt(path: Path) -> dict:
    if not (path / "receipt.json").is_file():
        raise workspace.WorkspaceError("not_found", "Audit not found")
    return evidence.read_json(path / "receipt.json")


def _stamp() -> str:
    return datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


@contextmanager
def _locked(path: Path):
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def _update(path: Path, change) -> dict:
    """Apply change to the receipt under receipt.lock and write it back atomically. change returns False to write nothing."""
    with _locked(path / "receipt.lock"):
        receipt = _receipt(path)
        if change(receipt) is not False:
            evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
        return receipt


def _owner_gone(path: Path) -> bool:
    """True when no process holds owner.lock, so the child that owned the audit has exited."""
    try:
        fd = os.open(path / "owner.lock", os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return True
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except BlockingIOError:
        return False
    finally:
        os.close(fd)


def _interrupt(receipt: dict):
    if receipt["status"] not in ACTIVE:
        return False
    receipt.update(status="interrupted", finishedAt=evidence.now(), error=INTERRUPTED)


def _reconcile(path: Path) -> dict:
    receipt = _receipt(path)
    if receipt["status"] in ACTIVE and _owner_gone(path):
        receipt = _update(path, _interrupt)
    return receipt


def _records(path: Path):
    """The complete lines of progress.jsonl. A line the child has not finished writing is not yet an event."""
    try:
        stream = (path / "progress.jsonl").open("rb")
    except FileNotFoundError:
        return
    with stream:
        for raw in stream:
            if not raw.endswith(b"\n"):
                return
            yield canonical.decode_json(raw, limit=None)


def _tail(path: Path) -> str:
    try:
        with (path / "run.log").open("rb") as stream:
            stream.seek(0, os.SEEK_END)
            stream.seek(max(0, stream.tell() - _TAIL_BYTES))
            return stream.read().decode("utf-8", "replace")
    except FileNotFoundError:
        return ""


def _snapshot(path: Path, receipt: dict) -> dict:
    phase, jobs, usage, exit_ = None, {}, None, None
    for event in _records(path):
        body = {key: value for key, value in event.items() if key not in ("type", "seq", "at")}
        if event["type"] == "phase":
            phase = event["name"]
        elif event["type"] == "job":
            jobs.pop(event["jobId"], None)  # moved to the end, so the 500 kept are the most recently updated
            jobs[event["jobId"]] = body
        elif event["type"] == "usage":
            usage = body
        elif event["type"] == "exit":
            exit_ = body
    snapshot = {key: receipt[key] for key in _RECEIPT if key in receipt}
    snapshot.update(phase=phase, jobs=[*jobs.values()][-500:], usage=usage, approval=receipt["approval"])
    if exit_ is not None:
        snapshot["exit"] = exit_
    if receipt["status"] in ("failed", "interrupted"):
        snapshot["logTail"] = _tail(path)
    return snapshot


def get(state: Path, aid: str) -> dict:
    """The audit snapshot. Reconciles first: an active audit whose owner.lock is free is interrupted."""
    path = _directory(state, aid)
    return _snapshot(path, _reconcile(path))


def events(state: Path, aid: str, after: int = 0, limit: int = 1000) -> dict:
    """Events with seq above after, at most limit. done is true once the audit is terminal and no event follows next."""
    if isinstance(after, bool) or not isinstance(after, int) or after < 0:
        raise workspace.WorkspaceError("invalid_request", "after must be a nonnegative integer")
    if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= 1000:
        raise workspace.WorkspaceError("invalid_request", "limit must be between 1 and 1000")
    path = _directory(state, aid)
    status = _reconcile(path)["status"]
    page, more = [], False
    for event in _records(path):
        if event["seq"] <= after:
            continue
        if len(page) == limit:
            more = True
            break
        page.append(event)
    return {"events": page, "next": page[-1]["seq"] if page else after,
            "done": status in TERMINAL and not more}


def cancel(state: Path, aid: str) -> dict:
    """Request the cancel once: SIGINT to the process group, unless a cancel is already recorded or the audit is over."""
    path = _directory(state, aid)
    _reconcile(path)
    requested, pgid = False, None

    def request(receipt: dict):
        nonlocal requested, pgid
        if receipt["status"] not in ("queued", "running") or _owner_gone(path):
            return False
        receipt.update(status="cancel_requested", cancelRequestedAt=evidence.now())
        requested, pgid = True, receipt.get("pgid")

    _update(path, request)
    if requested:
        try:
            os.close(os.open(path / "cancel", os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600))
        except FileExistsError:
            pass
        if pgid is not None:  # a queued child that has not recorded its group is stopped by its own cancel check
            try:
                os.killpg(pgid, signal.SIGINT)
            except ProcessLookupError:
                pass
    return get(state, aid)


def list(state: Path, wid: str) -> list[dict]:
    """The workspace's audit snapshots, newest first, at most 100."""
    if not workspace.record_path(state, wid).is_file():  # record_path refuses a malformed workspace ID
        raise workspace.WorkspaceError("not_found", "Workspace not found")
    found = []
    for receipt in Path(state).expanduser().resolve().glob("audits/*/receipt.json"):
        found.append((receipt.parent, _reconcile(receipt.parent)))
    found = sorted((item for item in found if item[1]["workspaceId"] == wid),
                   key=lambda item: item[1]["createdAt"], reverse=True)
    return [_snapshot(path, receipt) for path, receipt in found[:100]]


def result(state: Path, aid: str) -> dict:
    """The composition of a finished run, with each rule's statement. The service adds each rule's decision."""
    path = _directory(state, aid)
    receipt = _receipt(path)
    run = run_directory(state, receipt["copy"], aid)
    if not (run / "composition.json").is_file():
        raise workspace.WorkspaceError("invalid_request", "No results yet")
    raw = (run / "composition.json").read_bytes()
    report = canonical.decode_json(raw, limit=None)
    manifest = canonical.decode_json(
        (Path(state).expanduser().resolve() / "workspaces" / receipt["workspaceId"] / "scope.json").read_bytes(),
        limit=None)
    statements = {item["id"]: item["statement"] for item in manifest["obligations"]}
    return {
        "auditId": aid, "compositionDigest": canonical.digest(raw), "scopeDigest": report["scope_digest"],
        "sourceRevision": report["source_revision"], "checkpoint": report["checkpoint"],
        "exitCode": receipt.get("exitCode"),
        "rules": [{"obligationId": item["id"], "requirementId": item["requirement_id"],
                   "statement": statements[item["id"]], "source": item["source"], "components": item["components"],
                   "status": item["status"], "gaps": item["gaps"], "checks": item["checks"]}
                  for item in report["obligations"]],
    }


class _Journal:
    """progress.jsonl. The child is the only writer. The line at _LINE_LIMIT is a truncated marker; after it only usage and exit are written."""

    def __init__(self, path: Path) -> None:
        self._fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600)
        self._seq, self._cut = 0, False
        self._lock = threading.Lock()

    def emit(self, type_: str, **fields) -> None:
        with self._lock:
            if self._cut and type_ not in _FINAL:
                return
            if type_ not in _FINAL and self._seq + 1 >= _LINE_LIMIT:
                type_, fields, self._cut = "truncated", {}, True
            self._seq += 1
            line = {"seq": self._seq, "at": _stamp(), "type": type_, **fields}
            os.write(self._fd, json.dumps(line).encode() + b"\n")


class _Progress:
    """Progress for local_command.run: phases, job events from the store every second, usage every five seconds.
    Nothing here can change the run, so failures are dropped."""

    def __init__(self, journal: _Journal, seconds: int) -> None:
        self._journal, self._seconds = journal, seconds
        self._started = time.monotonic()
        self._store = self._meter = None
        self._jobs: dict[str, dict] = {}
        self._cursor = 0
        self._stop = threading.Event()
        self._thread = None

    def phase(self, name: str) -> None:
        self._journal.emit("phase", name=name)

    def attach(self, store, meter) -> None:
        self._store, self._meter = store, meter
        self._thread = threading.Thread(target=self._watch, daemon=True)
        self._thread.start()

    def close(self) -> None:
        """Stop the watcher, then write the store events and a final usage event, so no job event follows the exit."""
        self._stop.set()
        if self._thread is not None:
            self._thread.join()
        _quietly(self._poll)
        _quietly(self._usage)

    def _watch(self) -> None:
        ticks = 0
        while not self._stop.wait(1):
            _quietly(self._poll)
            ticks += 1
            if ticks % 5 == 0:
                _quietly(self._usage)

    def _poll(self) -> None:
        if self._store is None:
            return
        session = self._store.trial_session_id()
        while session is not None:
            rows = self._store.events(session, after=self._cursor, limit=1000)
            for row in rows:
                self._cursor = row["seq"]
                self._job(row["kind"], row["payload"])
            if len(rows) < 1000:
                return

    def _job(self, kind: str, payload: dict) -> None:
        if kind == "job_enqueued":
            job = payload["payload"]
            self._jobs[payload["job_id"]] = {"jobId": payload["job_id"], "kind": job.get("kind"),
                                             "role": payload["role"], "loop": payload["loop"],
                                             "item": payload["item_id"], "attempt": 0}
            status = "queued"
        elif kind in ("job_finished", "job_lease_expired"):
            status = "retrying" if payload["status"] == "queued" else payload["status"]
        elif kind in _JOB_STATUS:
            status = _JOB_STATUS[kind]
        else:
            return
        job = self._jobs.get(payload["job_id"])
        if job is None:
            return
        if "attempt" in payload:
            job["attempt"] = payload["attempt"]
        self._journal.emit("job", **{**job, "status": status})

    def _usage(self) -> None:
        if self._meter is None:
            return
        report = self._meter.report()
        self._journal.emit("usage", tokens=report["tokens"], calls=report["calls"], failed=report["failed"],
                           elapsedSeconds=int(time.monotonic() - self._started), limitSeconds=self._seconds,
                           spent=None, cap=None)


def _quietly(action) -> None:
    try:
        action()
    except Exception:  # progress is advisory: a failed write or read must not change the audit
        pass


def _queue(receipt: dict):
    if receipt["status"] != "queued":
        return False
    receipt.update(pid=os.getpid(), pgid=os.getpgid(0))


def _start(receipt: dict):
    if receipt["status"] != "queued":
        return False
    receipt.update(status="running", startedAt=evidence.now())


def _audit(state: Path, receipt: dict, progress: _Progress) -> tuple[str, int, dict]:
    """Check the approved scope, run the audit and return its outcome as (status, exit code, receipt fields)."""
    try:
        current = scope.approval_subject(state, receipt["workspaceId"])
    except ValueError:
        current = None
    if current != receipt["subject"]:
        return "failed", 2, {"error": SCOPE_CHANGED}
    aid = receipt["auditId"]
    code = local_command.run(
        state, cost_cap=None, seconds=receipt["seconds"], backend="codex", open_report=False,
        audit_scope=state / "workspaces" / receipt["workspaceId"] / "scope.json", run_id=f"audit-{aid}",
        progress=progress,
    )
    run = run_directory(state, receipt["copy"], aid)
    if code == 130:
        return "canceled", 130, {}
    if code in (0, 3) and (run / "composition.json").is_file():
        raw = (run / "composition.json").read_bytes()
        if canonical.decode_json(raw, limit=None)["scope_digest"] == receipt["subject"]["scopeDigest"]:
            return "completed", code, {"compositionDigest": canonical.digest(raw), "runDir": str(run)}
        return "failed", 2, {"error": "Composition does not match the approved scope"}
    return "failed", 2, {"error": "The audit did not complete; see the run log"}


def _execute(state: Path, path: Path, receipt: dict, progress: _Progress) -> tuple[str, int, dict]:
    progress.phase("waiting_for_runner")
    if _update(path, _queue)["status"] != "queued":  # cancel was requested before this child reached the queue
        return "canceled", 130, {}
    with _locked(state / "runner.lock"):
        if _update(path, _start)["status"] != "running":
            return "canceled", 130, {}
        return _audit(state, receipt, progress)


def _settle(status: str, code: int, fields: dict):
    def change(receipt: dict):
        if receipt["status"] in TERMINAL:
            return False
        receipt.update(status=status, exitCode=code, finishedAt=evidence.now(), **fields)

    return change


def _stop(status: str, code: int) -> str | None:
    if status == "canceled":
        return "interrupted"
    if status == "failed":
        return "failed"
    return "time or plan limit" if code == 3 else None


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(prog="mentat.audit_run")
    parser.add_argument("--state", required=True)
    parser.add_argument("--owner-fd", type=int, required=True)
    parser.add_argument("auditId")
    args = parser.parse_args(argv)
    if AUDIT_ID.fullmatch(args.auditId) is None:
        return 2
    state = Path(args.state).expanduser().resolve()
    path = state / "audits" / args.auditId
    try:
        receipt = _receipt(path)
        os.chdir(receipt["copy"])  # local_command analyses the working directory
    except (OSError, ValueError, workspace.WorkspaceError):
        return 2
    journal = _Journal(path / "progress.jsonl")
    progress = _Progress(journal, receipt["seconds"])
    try:
        status, code, fields = _execute(state, path, receipt, progress)
    except KeyboardInterrupt:
        status, code, fields = "canceled", 130, {}
    except Exception:  # the receipt keeps the class of failure only; the run log has the detail
        status, code, fields = "failed", 2, {"error": "The audit stopped unexpectedly"}
    signal.signal(signal.SIGINT, signal.SIG_IGN)  # a late cancel must not cut the final writes
    progress.close()
    progress.phase("finished")
    journal.emit("exit", code=code, status=status, stop=_stop(status, code))
    _update(path, _settle(status, code, fields))
    os.close(args.owner_fd)
    return code


if __name__ == "__main__":
    sys.exit(main())
