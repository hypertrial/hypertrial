"""Audit runs: the child that runs one audit in its turn at the runner queue, and the reads and cancel that the service calls.

The service reserves an audit, enqueues it, locks owner.lock and spawns `python -I -m mentat.audit_run`. The child holds
owner.lock for its whole life, so a dead child is visible as an unlocked owner.lock. Only the child writes progress.jsonl
and the terminal state of the receipt. This module must not import the journal writer (decisions, decision_store, service,
bridge or cli): an audit cannot approve anything.
"""

import argparse
import fcntl
import hashlib
import json
import os
import re
import shutil
import signal
import sys
import threading
import time
from contextlib import ExitStack, contextmanager, suppress
from datetime import UTC, datetime
from pathlib import Path

from . import canonical, evidence, gitio, local_command, reaper, runqueue, scope, workspace
from .autonomy_runtime import Cancellable
from .project import safe_relative_path

AUDIT_ID = re.compile(r"[a-f0-9]{32}")
ACTIVE = frozenset({"queued", "running", "cancel_requested"})
TERMINAL = frozenset({"completed", "failed", "canceled", "interrupted"})
INTERRUPTED = "Mentat stopped before the audit finished; start a new audit"
SCOPE_CHANGED = "Scope changed after approval"
# shortcut: the journal stops at 20,000 lines to bound its size; upgrade with a rotated file if a run needs more.
_LINE_LIMIT = 20_000
_FINAL = frozenset({"usage", "exit"})
_LOGGED = frozenset({"phase", "job", "queue"})  # the events that also get a run.log line
_LOG_BYTES = 65536
_SUMMARY = ("auditId", "workspaceId", "status", "createdAt", "startedAt", "finishedAt", "seconds", "exitCode",
            "compositionDigest", "error", "approval", "backend", "costCap", "campaignId", "run", "againOf")
_JOB_STATUS = {"job_claimed": "running", "job_retry_limit": "failed", "source_epoch_stale": "stale"}
_TAIL_BYTES = 4096
OWNER_MISMATCH = "Owner context does not match its receipt"
_SHA256 = re.compile(r"[a-f0-9]{64}")
_FAS = ".mentat/fas.json"
# A carried reviewed file: the FAS and the capability specs it cites (the notes_path grammar). local_command checks the overlay too.
_CARRIED = re.compile(r"\.mentat/fas\.json|openspec/specs/[^/]+/spec\.md")
_CARRY_FILES, _CARRY_BYTES = 32, gitio.MAX_FILE  # gitio's committed-file read refuses anything larger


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
def locked(path: Path):
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def update(path: Path, change) -> dict:
    """Apply change to the receipt under receipt.lock and write it back atomically. change returns False to write nothing."""
    with locked(path / "receipt.lock"):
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


def _interrupt(message: str):
    def change(receipt: dict):
        if receipt["status"] not in ACTIVE:
            return False
        receipt.update(status="interrupted", finishedAt=evidence.now(), error=message)

    return change


def _reconcile(path: Path, interrupted: str = INTERRUPTED) -> dict:
    receipt = _receipt(path)
    if receipt["status"] in ACTIVE and _owner_gone(path):
        receipt = update(path, _interrupt(interrupted))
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


def _size(path: Path) -> int:
    try:
        return path.stat().st_size
    except FileNotFoundError:
        return 0


def _read(path: Path, start: int, end: int) -> bytes:
    if end <= start:
        return b""
    with path.open("rb") as stream:
        stream.seek(start)
        return stream.read(end - start)


def _tail(path: Path) -> str:
    size = _size(path / "run.log")
    return _read(path / "run.log", max(0, size - _TAIL_BYTES), size).decode("utf-8", "replace")


def _summary(receipt: dict) -> dict:
    return {key: receipt[key] for key in _SUMMARY if key in receipt}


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
    snapshot = _summary(receipt)
    snapshot.update(phase=phase, jobs=[*jobs.values()][-500:], usage=usage)
    if exit_ is not None:
        snapshot["exit"] = exit_
    if receipt["status"] in ("failed", "interrupted"):
        snapshot["logTail"] = _tail(path)
    return snapshot


def snapshot(path: Path, *, interrupted: str = INTERRUPTED) -> dict:
    """The run snapshot at path. Reconciles first: an active run whose owner.lock is free is interrupted with the message
    given."""
    receipt = _reconcile(path, interrupted)
    snapshot = _snapshot(path, receipt)
    position = runqueue.position(receipt["queueSeq"]) if receipt["status"] == "queued" else None
    if position is not None:
        snapshot["queuePosition"] = position
    return snapshot


def watch_status(path: Path, *fields: str, interrupted: str = INTERRUPTED) -> dict:
    """What a watcher compares on each tick: the receipt fields named, the reconciled status and the sizes of progress.jsonl
    and run.log."""
    receipt = _reconcile(path, interrupted)
    return {**{field: receipt[field] for field in fields}, "status": receipt["status"],
            "progressBytes": _size(path / "progress.jsonl"), "logBytes": _size(path / "run.log")}


def get(state: Path, aid: str) -> dict:
    """The audit snapshot."""
    return snapshot(_directory(state, aid))


def status(state: Path, aid: str) -> dict:
    """What the bridge's watcher compares on each tick."""
    return watch_status(_directory(state, aid), "auditId", "workspaceId")


def _check_events(after, limit) -> None:
    if isinstance(after, bool) or not isinstance(after, int) or after < 0:
        raise workspace.WorkspaceError("invalid_request", "after must be a nonnegative integer")
    if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= 1000:
        raise workspace.WorkspaceError("invalid_request", "limit must be between 1 and 1000")


def read_events(path: Path, after: int = 0, limit: int = 1000, *, interrupted: str = INTERRUPTED) -> dict:
    """Events with seq above after, at most limit. done is true once the run is terminal and no event follows next."""
    _check_events(after, limit)
    status = _reconcile(path, interrupted)["status"]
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


def events(state: Path, aid: str, after: int = 0, limit: int = 1000) -> dict:
    """The audit's events. The paging arguments are checked before the auditId, as they always were."""
    _check_events(after, limit)
    return read_events(_directory(state, aid), after, limit)


def _check_log(after, limit) -> None:
    if after is not None and (isinstance(after, bool) or not isinstance(after, int) or after < 0):
        raise workspace.WorkspaceError("invalid_request", "after must be a nonnegative integer")
    if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= _LOG_BYTES:
        raise workspace.WorkspaceError("invalid_request", "limit must be between 1 and 65536")


def read_log(path: Path, after: int | None = None, limit: int = _LOG_BYTES, *, interrupted: str = INTERRUPTED) -> dict:
    """A page of run.log: the last limit bytes, or the bytes from offset after. Until the run is terminal, a page ends
    at a newline, so a line is never split. The status is read before the file, so a terminal log is whole."""
    _check_log(after, limit)
    done = _reconcile(path, interrupted)["status"] in TERMINAL
    file, size = path / "run.log", _size(path / "run.log")
    if after is not None and after > size:
        raise workspace.WorkspaceError("invalid_request", "after is past the end of the log")
    start = max(0, size - limit) if after is None else after
    text = _read(file, start, min(size, start + limit))
    if after is None and start and _read(file, start - 1, start) != b"\n":  # the window starts mid-line
        cut = text.find(b"\n")
        if cut >= 0:  # with no whole line in the window, the window is returned as it is
            start, text = start + cut + 1, text[cut + 1:]
    last = text.rfind(b"\n")
    if not done and last >= 0:  # a live log ends at a newline, so a line is not split; a terminal tail is kept whole
        text = text[:last + 1]
    following = start + len(text)
    return {"text": text.decode("utf-8", "replace"), "next": following, "size": size,
            "done": done and following == size}


def log(state: Path, aid: str, after: int | None = None, limit: int = _LOG_BYTES) -> dict:
    """A page of the audit's run.log. The paging arguments are checked before the auditId, as they always were."""
    _check_log(after, limit)
    return read_log(_directory(state, aid), after, limit)


def request_cancel(path: Path, *, interrupted: str = INTERRUPTED) -> None:
    """Request the cancel once. A running run gets one SIGINT to its process group; a queued one is stopped by its own poll."""
    _reconcile(path, interrupted)
    signalled = None

    def request(receipt: dict):
        nonlocal signalled
        if receipt["status"] not in ("queued", "running") or _owner_gone(path):
            return False
        if receipt["status"] == "running":  # only a running child has its own SIGINT handling
            signalled = receipt["pgid"]
        receipt.update(status="cancel_requested", cancelRequestedAt=evidence.now())

    update(path, request)
    if signalled is not None:
        try:
            os.killpg(signalled, signal.SIGINT)
        except (ProcessLookupError, PermissionError):  # macOS: a group that exited but is not yet reaped
            pass


def cancel(state: Path, aid: str) -> dict:
    """Request the audit's cancel once and return its snapshot."""
    path = _directory(state, aid)
    request_cancel(path)
    return snapshot(path)


def _reconciled(state: Path):
    """Every audit's receipt, reconciled. Reads no progress.jsonl."""
    for receipt in Path(state).expanduser().resolve().glob("audits/*/receipt.json"):
        yield _reconcile(receipt.parent)


# Defined before list: list shadows the builtin, so the annotation below must be evaluated before that name is bound.
def members(state: Path, wid: str, campaign: str) -> list[dict]:
    """Every receipt of the workspace whose campaignId is campaign, reconciled and unbounded. Reads no progress.jsonl."""
    return [receipt for receipt in _reconciled(state)
            if receipt["workspaceId"] == wid and receipt.get("campaignId") == campaign]


def active(state: Path) -> list[str]:
    """The IDs of audits that are queued, running or cancel_requested, after reconcile. Builds no snapshots."""
    return [receipt["auditId"] for receipt in _reconciled(state) if receipt["status"] in ACTIVE]


def list(state: Path, wid: str) -> list[dict]:
    """The workspace's campaign audit summaries, newest first, at most 100. Cohort audits are never listed. Summaries are
    the receipt fields; get adds progress."""
    if not workspace.record_path(state, wid).is_file():  # record_path refuses a malformed workspace ID
        raise workspace.WorkspaceError("not_found", "Workspace not found")
    found = sorted((receipt for receipt in _reconciled(state)
                    if receipt["workspaceId"] == wid and receipt.get("cohortId") is None),
                   key=lambda receipt: receipt["createdAt"], reverse=True)
    return [_summary(receipt) for receipt in found[:100]]


def result(state: Path, aid: str) -> dict:
    """The composition of a finished run, with each rule's statement. The service adds each rule's decision."""
    path = _directory(state, aid)
    receipt = _receipt(path)
    run = run_directory(state, receipt["copy"], aid)
    if not (run / "composition.json").is_file():
        raise workspace.WorkspaceError("invalid_request", "No results yet")
    raw = (run / "composition.json").read_bytes()
    report = canonical.decode_json(raw, limit=None)
    # The statements are the approved manifest the audit ran against, not the workspace's current scope.json.
    try:
        scope_raw = (run / "audit-scope.json").read_bytes()
    except FileNotFoundError:
        scope_raw = b""
    if canonical.digest(scope_raw) != report["scope_digest"]:
        raise workspace.WorkspaceError("internal", "The run's approved scope does not match its composition")
    statements = {item["id"]: item["statement"] for item in canonical.decode_json(scope_raw, limit=None)["obligations"]}
    questions = canonical.decode_json((run / "report.json").read_bytes(), limit=None)
    carried = canonical.decode_json((path / "owner-context.json").read_bytes(), limit=None)["carried"]
    return {
        "auditId": aid, "campaignId": receipt["campaignId"], "run": receipt["run"],
        # The FAS this run was given in place of the seeded one, or None. The run used it because the overlay replaced it.
        "carried": None if carried is None else {
            "fromAudit": carried["fromAudit"],
            "fasSha256": next(item["sha256"] for item in carried["files"] if item["path"] == _FAS)},
        "compositionDigest": canonical.digest(raw), "scopeDigest": report["scope_digest"],
        "sourceRevision": report["source_revision"], "checkpoint": report["checkpoint"],
        "exitCode": receipt.get("exitCode"),
        "reportDigest": canonical.digest((json.dumps(questions, indent=2, sort_keys=True) + "\n").encode()),
        # The service adds each question's answer from the campaign's intent.answers, as it adds each rule's decision.
        "questions": [{"questionId": item["id"], "question": item["question"], "source": item["source"],
                       "requirementId": item["requirement_id"]} for item in questions["questions"]],
        "rules": [{"obligationId": item["id"], "requirementId": item["requirement_id"],
                   "statement": statements[item["id"]], "source": item["source"], "components": item["components"],
                   "status": item["status"], "gaps": item["gaps"], "checks": item["checks"]}
                  for item in report["obligations"]],
    }


class Journal:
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
            if type_ in _LOGGED:
                _say(f"{line['at'][11:]} {_text(type_, fields)}")


def _text(type_: str, fields: dict) -> str:
    if type_ == "phase":
        return f"phase {fields['name']}"
    if type_ == "queue":
        return f"queue {fields['position']}"
    return f"job {fields['item']} {fields['kind']} {fields['status']} (attempt {fields['attempt']})"


def _say(text: str) -> None:
    """One line on stdout, which the service sends to run.log. A closed stream must not change the audit."""
    with suppress(OSError, ValueError):
        print(text, flush=True)


class Progress:
    """Progress for a run: phases, job events from the store every second, usage every five seconds.
    Nothing here can change the run, so failures are dropped."""

    def __init__(self, journal: Journal, seconds: int) -> None:
        self._journal, self._seconds = journal, seconds
        self._started = time.monotonic()
        self._store = self._meter = self._session = self._on_session = None
        self._seen = None  # the session on_session was last given
        self._jobs: dict[str, dict] = {}
        self._cursor = 0
        self._stop = threading.Event()
        self._thread = None

    def phase(self, name: str) -> None:
        self._journal.emit("phase", name=name)

    def queue(self, position: int) -> None:
        self._journal.emit("queue", position=position)

    def attach(self, store, meter, session=None, on_session=None) -> None:
        """Follow the store's events for session(), which returns the session ID or None; the default is the store's trial
        session. on_session(id) is called once, when the session first appears."""
        self._store, self._meter = store, meter
        self._session = store.trial_session_id if session is None else session
        self._on_session = on_session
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
        if self._store is None or self._session is None:
            return
        session = self._session()
        if session is not None and session != self._seen:
            self._seen = session
            if self._on_session is not None:
                self._on_session(session)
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
                           spent=report.get("spent"), cap=report["cap"])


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


def _carried(name: str) -> bool:
    """Whether name may be carried: a safe relative path in the carried grammar."""
    try:
        safe_relative_path(name)
    except ValueError:
        return False
    return _CARRIED.fullmatch(name) is not None


def _cohort_owner_context(state: Path, path: Path, receipt: dict) -> local_command.OwnerContext | None:
    """A cohort audit's owner context: its config and applied files, read by digest from cohorts/<cid>/files. None when the
    owner context or any of those bytes does not have the digest it is named by."""
    files = state / "cohorts" / receipt["cohortId"] / "files"

    def named(digest: str) -> bytes:
        if _SHA256.fullmatch(digest) is None:
            raise ValueError(digest)
        content = (files / digest).read_bytes()
        if canonical.digest(content) != digest:
            raise ValueError(digest)
        return content

    try:
        raw = (path / "owner-context.json").read_bytes()
        if canonical.digest(raw) != receipt["ownerContextDigest"]:
            return None
        applied = canonical.decode_json(raw, limit=None)["applied"]
        overlay = {item["path"]: named(item["sha256"]) for item in applied["files"]}
        return local_command.OwnerContext(feedback={}, answers=(), overlay=overlay, config=named(applied["config"]))
    except (OSError, KeyError, TypeError, ValueError):
        return None


def _owner_context(state: Path, path: Path, receipt: dict) -> local_command.OwnerContext | None:
    """The owner context the service wrote before the spawn, with the carried files it names. None when the file or any
    carried file does not have the digest it is named by, so the run is refused before any model call."""
    if receipt.get("cohortId") is not None:
        return _cohort_owner_context(state, path, receipt)
    try:
        raw = (path / "owner-context.json").read_bytes()
        if canonical.digest(raw) != receipt["ownerContextDigest"]:
            return None
        context = canonical.decode_json(raw, limit=None)
        overlay = {}
        if context["carried"] is not None:
            source = _directory(state, context["carried"]["fromAudit"]) / "reviewed"
            if evidence.read_json(source / "manifest.json").get("version") != 2:  # a version 1 carry holds observations
                return None
            for item in context["carried"]["files"]:
                if not _carried(item["path"]) or _SHA256.fullmatch(item["sha256"]) is None:
                    return None
                content = (source / item["sha256"]).read_bytes()
                if canonical.digest(content) != item["sha256"]:
                    return None
                overlay[item["path"]] = content
        return local_command.OwnerContext(
            feedback={item["obligationId"]: (item["feedback"],) for item in context["suggestions"]},
            answers=[{"questionId": item["questionId"], "question": item["question"], "answer": item["answer"]}
                     for item in context["answers"]],
            overlay=overlay,
        )
    except (OSError, KeyError, TypeError, ValueError, workspace.WorkspaceError):
        return None


def _mapping(row: dict, ids: set[str]) -> dict:
    """A checkpoint surface as a carried row: a mapped row keeps the base requirements it names, and every other row, or a
    mapped row that names none of them, is unexamined. Observations are never carried."""
    kept = [rid for rid in row.get("requirement_ids", []) if rid in ids] if row.get("status") == "mapped" else []
    return {"path": row["path"], "status": "mapped" if kept else "unexamined", "requirement_ids": kept}


def _kept_mapping(repo: Path, base: str, checkpoint: str, row: dict, base_row: dict | None) -> dict:
    """An unexamined checkpoint row keeps the base mapping when the file's blob is identical in both revisions. Gap,
    unsupported and other statuses are kept as the checkpoint wrote them."""
    if row.get("status") != "unexamined" or base_row is None or base_row.get("status") != "mapped":
        return row
    try:
        same = (gitio.read_file_entry(repo, base, row["path"])[1]
                == gitio.read_file_entry(repo, checkpoint, row["path"])[1])
    except ValueError:  # the file is missing from the base revision
        return row
    return base_row if same else row


def _carry(path: Path, repo: Path, base: str, checkpoint: str) -> bool:
    """Copy the checkpoint's file mappings, with the requirements and specs of the base revision, into reviewed/, each
    file named by its sha256, then the manifest. The FAS is rebuilt here, so claims, notes and other observations are never
    carried. The copy is staged in reviewed.partial and renamed once whole, so reviewed/ is never partial. A refusal writes
    nothing and returns False; the run's status does not change."""
    try:
        approved = canonical.decode_json(gitio.read_file(repo, base, _FAS))
        fas = canonical.decode_json(gitio.read_file(repo, checkpoint, _FAS))
        names = {item["spec_path"] for item in approved["requirements"]}
        if _FAS in names or len(names) + 1 > _CARRY_FILES or not all(_carried(name) for name in names):
            return False  # _FAS is rebuilt from the checkpoint, so a base spec may not be it
        ids = {item["id"] for item in approved["requirements"]}
        base_rows = {row["path"]: row for row in approved.get("surfaces", [])}
        reviewed = {"schema_version": 1, "requirements": approved["requirements"], "claims": [],
                    "surfaces": [_mapping(_kept_mapping(repo, base, checkpoint, row, base_rows.get(row["path"])), ids)
                                 for row in fas["surfaces"]]}
        files = {_FAS: canonical.json_bytes(reviewed),
                 **{name: gitio.read_file(repo, base, name) for name in sorted(names)}}
    except (OSError, RuntimeError, ValueError, TypeError, KeyError, AttributeError):
        return False
    if any(len(content) > _CARRY_BYTES for content in files.values()):
        return False
    entries = [{"path": name, "sha256": canonical.digest(content), "bytes": len(content)}
               for name, content in sorted(files.items())]
    staging = path / "reviewed.partial"
    try:
        staging.mkdir(mode=0o700)
        for entry in entries:
            evidence.write_record(staging / entry["sha256"], files[entry["path"]])
        evidence.write_record(staging / "manifest.json",
                              canonical.json_bytes({"version": 2, "checkpoint": checkpoint, "files": entries}))
        staging.rename(path / "reviewed")
    except OSError:
        shutil.rmtree(staging, ignore_errors=True)
        return False
    return True


def _approved_scope(state: Path, receipt: dict) -> Path:
    """The scope a run is given: the workspace's approved scope, or a cohort case's own scope.json."""
    if receipt.get("cohortId") is None:
        return state / "workspaces" / receipt["workspaceId"] / "scope.json"
    return state / "cohorts" / receipt["cohortId"] / "cases" / receipt["slot"] / "scope.json"


def _control_passed(state: Path, aid: str) -> bool:
    """Whether a cohort's control completed with every rule of its result passing. A control that is missing or unreadable
    has not passed."""
    try:
        receipt = _receipt(_directory(state, aid))
        return receipt["status"] == "completed" and all(rule["status"] == "pass"
                                                        for rule in result(state, aid)["rules"])
    except (OSError, KeyError, TypeError, ValueError, workspace.WorkspaceError):
        return False


def _audit(state: Path, path: Path, receipt: dict, progress: Progress) -> tuple[str, int, dict]:
    """Check the approved scope and the owner context, run the audit and return its outcome as (status, exit code,
    receipt fields)."""
    from . import cohort  # cohort imports this module, so it is imported here

    cohorted = receipt.get("cohortId") is not None
    try:
        current = (cohort.case_subject(state, receipt["cohortId"], receipt["slot"]) if cohorted
                   else scope.approval_subject(state, receipt["workspaceId"]))
    except (ValueError, workspace.WorkspaceError):
        current = None
    if current != receipt["subject"]:
        return "failed", 2, {"error": cohort.COPY_CHANGED if cohorted else SCOPE_CHANGED}
    owner = _owner_context(state, path, receipt)
    if owner is None:
        return "failed", 2, {"error": OWNER_MISMATCH}
    aid = receipt["auditId"]
    code = local_command.run(
        state, cost_cap=receipt["costCap"], seconds=receipt["seconds"], backend=receipt["backend"],
        audit_scope=_approved_scope(state, receipt), run_id=f"audit-{aid}", progress=progress, owner=owner,
    )
    run = run_directory(state, receipt["copy"], aid)
    if code == 130:
        return "canceled", 130, {}
    if code in (0, 3) and (run / "composition.json").is_file():
        raw = (run / "composition.json").read_bytes()
        composition = canonical.decode_json(raw, limit=None)
        if composition["scope_digest"] == receipt["subject"]["scopeDigest"]:
            fields: dict[str, object] = {"compositionDigest": canonical.digest(raw), "runDir": str(run)}
            if composition["checkpoint"] is not None:
                # shortcut: local_command.run has returned, so a retention prune in the gap loses the carry (reviewed false);
                # carry inside local_command, before its run is pruned, to close it.
                fields["reviewed"] = _carry(path, run / "repo", composition["snapshot_revision"], composition["checkpoint"])
            return "completed", code, fields
        return "failed", 2, {"error": "Composition does not match the approved scope"}
    return "failed", 2, {"error": "The audit did not complete; see the run log"}


def _waiting(path: Path, seq: int, progress: Progress):
    """The cancelled() that runqueue.turn polls while the ticket waits: true once the audit is no longer queued. Each
    change of queue position is reported."""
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


def _execute(state: Path, path: Path, receipt: dict, progress: Progress, runner: ExitStack) -> tuple[str, int, dict]:
    progress.phase("waiting_for_runner")
    update(path, _queue)  # records the pid and group; a cancel that came first is seen by the wait below
    seq = receipt["queueSeq"]
    try:
        runner.enter_context(runqueue.turn(seq, _waiting(path, seq, progress)))
    except runqueue.Canceled:
        return "canceled", 130, {}
    if update(path, _start)["status"] != "running":
        return "canceled", 130, {}
    if receipt.get("cohortId") is not None:
        from . import cohort  # cohort imports this module, so it is imported here

        # The control has the lower seq, so its receipt is final by now. A case makes no model call unless it passed.
        control = cohort.audit_id(receipt["cohortId"], cohort.CONTROL)
        if receipt["slot"] != cohort.CONTROL and not _control_passed(state, control):
            return "canceled", 130, {"error": cohort.CONTROL_STOPPED}
    return _audit(state, path, receipt, progress)


def settle(status: str, code: int, fields: dict):
    def change(receipt: dict):
        if receipt["status"] in TERMINAL:
            return False
        receipt.update(status=status, exitCode=code, finishedAt=evidence.now(), **fields)

    return change


def cost_reason(run: Path) -> str | None:
    """The reason local_command's cost.json records for the run, or None when it wrote none."""
    try:
        return json.loads((run / "cost.json").read_bytes()).get("reason")
    except (OSError, ValueError):
        return None


def stop_reason(code: int, status: str, reason: str | None) -> str | None:
    """exit.stop (D16): from the cost.json reason. Exit 130 is always an interrupt; exit 3 with no reason is a timeout."""
    if code == 130:
        return "interrupted"
    if reason is not None:
        return local_command.exit_stop(reason)
    if code == 3:
        return "time limit"
    return "failed" if status == "failed" else None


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
    guard = reaper.start(os.getpid())  # before any work: if this child dies, the reaper ends what it started
    Cancellable.tracker = guard.track
    journal = Journal(path / "progress.jsonl")
    progress = Progress(journal, receipt["seconds"])
    run = run_directory(state, receipt["copy"], args.auditId)
    with ExitStack() as runner:  # the queue ticket and runner.lock are released only after the final receipt is written
        try:
            status, code, fields = _execute(state, path, receipt, progress, runner)
        except KeyboardInterrupt:  # a cancel is SIGINT, and it can land anywhere in a running audit
            status, code, fields = "canceled", 130, {}
        except Exception:  # the receipt keeps the class of failure only; the run log has the detail
            status, code, fields = "failed", 2, {"error": "The audit stopped unexpectedly"}
        finally:
            signal.signal(signal.SIGINT, signal.SIG_IGN)  # a late cancel must not cut the final writes
        progress.close()
        progress.phase("finished")
        stop = stop_reason(code, status, cost_reason(run))
        journal.emit("exit", code=code, status=status, stop=stop)
        update(path, settle(status, code, {**fields, "stop": stop}))
    guard.finish()  # a clean exit: the reaper kills nothing and removes no containers
    os.close(args.owner_fd)
    return code


if __name__ == "__main__":
    sys.exit(main())
