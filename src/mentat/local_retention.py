"""Conservative, per-project reservations for managed local snapshots."""

import fcntl
import json
import os
import re
import shutil
import stat
from contextlib import contextmanager
from pathlib import Path

from .autonomy_policy import private_directory
from .canonical import decode_json

_BUDGET = 2 * 1024**3
_RESERVATION = 640 * 1024**2


@contextmanager
def locked(cache: Path):
    fd = os.open(cache / "snapshots.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        try:
            yield
        finally:
            fcntl.flock(lock, fcntl.LOCK_UN)


def _read(path: Path, limit: int) -> dict:
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("not a regular file")
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("metadata too large")
    result = decode_json(data, limit=limit)
    if not isinstance(result, dict):
        raise ValueError("invalid metadata")
    return result


def _snapshot_id(value: object) -> bool:
    return isinstance(value, str) and re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", value) is not None


def _metadata(run: Path) -> dict | None:
    try:
        data = _read(run / "snapshot-policy.json", 4096)
        version, status, keep = data.get("version"), data.get("status"), data.get("keep")
        if type(version) is not int or version != 1 or type(keep) is not bool:
            return None
        if status == "active":
            return data
        if status in ("complete", "pruning", "pruned"):
            amount = data.get("bytes")
            if not _snapshot_id(data.get("snapshot")) or type(amount) is not int or not 0 <= amount <= _RESERVATION:
                return None
            if status == "complete" or not keep:
                return data
    except (OSError, ValueError):
        pass
    return None


def _sync(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def _write(run: Path, data: dict) -> None:
    path = run / "snapshot-policy.json"
    temporary = run / "snapshot-policy.tmp"
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w") as stream:
        json.dump(data, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temporary, path)
    _sync(run)


def size(repo: Path) -> int:
    """Count logical bytes, including Git objects, without following symbolic links."""
    total = 0
    for root, dirs, files in os.walk(repo, followlinks=False):
        for name in [*dirs, *files]:
            info = (Path(root) / name).lstat()
            if stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode):
                total += info.st_size
            if total > _RESERVATION:
                raise ValueError("snapshot reservation limit exceeded")
    return total


def _finish_prune(run: Path, data: dict) -> None:
    repo, tombstone = run / "repo", run / "repo.pruning"
    if os.path.lexists(repo):
        if os.path.lexists(tombstone) or repo.is_symlink() or not repo.is_dir():
            return
        os.replace(repo, tombstone)
        _sync(run)
    if tombstone.is_dir() and not tombstone.is_symlink():
        shutil.rmtree(tombstone)
        _sync(run)
    if not os.path.lexists(repo) and not os.path.lexists(tombstone):
        _write(run, {**data, "status": "pruned"})


def _snapshot_absent(run: Path) -> bool:
    for name in ("repo", "repo.pruning"):
        try:
            (run / name).lstat()
        except FileNotFoundError:
            continue
        except OSError:
            return False
        return False
    return True


def admit(cache: Path, request_id: str, *, keep: bool, toplevel: Path) -> Path:
    """Reserve capacity before creating a snapshot. Caller holds the project lock."""
    runs = private_directory(cache / "runs")
    latest = set()
    for path in (cache / "last-report.json", toplevel / ".mentat" / "report.json"):
        try:
            if path.parent.is_symlink():
                raise ValueError("linked report directory")
            snapshot = _read(path, 8 * 1024**2)["repo"]["snapshot"]
            if not _snapshot_id(snapshot):
                raise ValueError("invalid snapshot")
            latest.add(snapshot)
        except FileNotFoundError:
            continue
        except (OSError, ValueError, KeyError, TypeError):
            latest = set()
            break

    managed = []
    for run in sorted(runs.iterdir()):
        if not run.is_dir() or run.is_symlink():
            continue
        data = _metadata(run)
        if data and data["status"] == "pruning" and latest and data["snapshot"] not in latest:
            _finish_prune(run, data)
            data = _metadata(run)
        if data and data["status"] == "complete" and _snapshot_absent(run):
            continue
        if data and data["status"] != "pruned":
            managed.append((run, data))
        elif ((data is None and os.path.lexists(run / "snapshot-policy.json"))
              or (data is not None and any(os.path.lexists(run / name) for name in ("repo", "repo.pruning")))):
            managed.append((run, {}))  # ambiguous managed metadata remains reserved

    def charge(data: dict) -> int:
        return data["bytes"] if data.get("status") == "complete" else _RESERVATION

    used = sum(charge(data) for _, data in managed)
    for run, data in managed:
        if used + _RESERVATION <= _BUDGET:
            break
        if (data.get("status") != "complete" or data.get("keep") is not False
                or not latest or data.get("snapshot") in latest):
            continue
        if not (run / "repo").is_dir() or (run / "repo").is_symlink() or os.path.lexists(run / "repo.pruning"):
            continue
        _write(run, {**data, "status": "pruning"})
        _finish_prune(run, data)
        if (_metadata(run) or {}).get("status") == "pruned":
            used -= charge(data)
    if used + _RESERVATION > _BUDGET:
        raise ValueError("managed snapshot capacity exceeded; retain or remove snapshots manually")
    run = private_directory(runs / request_id)
    _sync(runs)
    _write(run, {"version": 1, "status": "active", "keep": keep})
    return run


def complete(run: Path, snapshot: str) -> None:
    data = _metadata(run)
    if data and data["status"] == "active":
        _write(run, {**data, "status": "complete", "snapshot": snapshot, "bytes": size(run / "repo")})
