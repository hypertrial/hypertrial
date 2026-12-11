"""The decision journal writer and the single-use pending decision tokens.

The only writer of the journal. Every append holds the directory lock, checks the new entry with
the same chain rules the reader uses, and rolls the journal back when the write fails. Tokens are
renamed to claim them, so each one is used once.
"""

import contextlib
import errno
import fcntl
import logging
import os
from contextlib import contextmanager
from datetime import UTC, datetime
from pathlib import Path

from . import decisions
from .canonical import digest, json_bytes
from .decisions import DecisionError
from .state import durable_directory, now, read_json, sync_directory, write_record

logger = logging.getLogger(__name__)
TOKEN_SECONDS = 300
MAX_PENDING = 256
RETRY = "Decision could not be committed and nothing was written; commit the same token again"
UNKNOWN = "Decision write outcome is unknown; read the decision journal before retrying"
CHECK = "read the decision journal for this requestId"
INVALID = "Decision token is invalid, expired, or already used"


def _sync(fd: int) -> None:
    """Flush to stable storage. macOS fsync leaves the drive cache unflushed, so F_FULLFSYNC is tried first."""
    if hasattr(fcntl, "F_FULLFSYNC"):
        try:
            fcntl.fcntl(fd, fcntl.F_FULLFSYNC)
            return
        except OSError as exc:
            if exc.errno not in (
                errno.EINVAL,
                errno.ENOTSUP,
            ):  # volumes that refuse F_FULLFSYNC use fsync
                raise
    os.fsync(fd)


@contextmanager
def locked(state: Path):
    """Hold the journal lock; every append and every pending-token change runs under it."""
    directory = decisions.directory(state)
    durable_directory(directory)
    fd = os.open(directory / ".lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def _committed_length(fd: int) -> int:
    """Bytes through the last newline, so an unterminated tail left by a failed write is cut off."""
    end = os.fstat(fd).st_size
    while end:
        start = max(0, end - 65536)
        index = os.pread(fd, end - start, start).rfind(b"\n")
        if index != -1:
            return start + index + 1
        end = start
    return 0


def _write_all(fd: int, data: bytes) -> None:
    view = memoryview(data)
    while view:
        view = view[os.write(fd, view) :]


def append(
    state: Path,
    entries: list[dict],
    *,
    kind: str,
    subject: dict,
    subject_digest: str,
    choice: str,
    request_id: str,
    actor: str,
) -> dict:
    """Append one entry. The caller holds locked(state) and passes the entries it read.

    The chain rules run over those entries and the new one before anything is written, so the
    writer refuses exactly what the reader would refuse. Any failure after the write starts
    rolls the journal back to its prior length and is reported as internal.
    """
    if subject_digest != digest(json_bytes(subject)):
        raise DecisionError("invalid_request", "subject digest mismatch")
    chain = decisions.Chain()
    for existing in entries:
        chain.check(existing)
    body = {
        "seq": chain.count + 1,
        "prev": chain.prev,
        "at": now(),
        "kind": kind,
        "subject": subject,
        "subjectDigest": subject_digest,
        "choice": choice,
        "requestId": request_id,
        "actor": actor,
    }
    line = json_bytes({**body, "digest": digest(json_bytes(body))})
    try:
        candidate = decisions.parse(
            line
        )  # a line the reader would refuse never reaches the journal
    except ValueError as exc:
        raise DecisionError("invalid_request", str(exc)) from None
    try:
        chain.check(candidate)
    except ValueError as exc:
        raise DecisionError("conflict", str(exc)) from None
    try:
        fd = os.open(
            decisions.directory(state) / decisions.JOURNAL,
            os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW,
            0o600,
        )
    except OSError as exc:
        raise DecisionError("internal", UNKNOWN) from exc
    committed, closing = None, False
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        committed = _committed_length(fd)
        os.ftruncate(fd, committed)
        os.lseek(fd, committed, os.SEEK_SET)
        _write_all(fd, line)
        _sync(fd)
        sync_directory(decisions.directory(state))
        closing = True
        os.close(fd)
    except BaseException as exc:
        # Roll back a write that was not made durable. A failed close comes after the sync, so the entry is durable.
        if committed is not None and not closing:
            with contextlib.suppress(OSError):
                os.ftruncate(fd, committed)
                _sync(fd)
        if not closing:
            with contextlib.suppress(OSError):
                os.close(fd)
        if not isinstance(exc, Exception):
            raise
        # The line may or may not be durable; the journal says which.
        raise DecisionError("internal", UNKNOWN) from exc
    return candidate


def _pending_path(state: Path, token: str) -> Path:
    return decisions.directory(state) / "pending" / f"{digest(token.encode())}.json"


def store_pending(state: Path, token: str, record: dict) -> None:
    write_record(_pending_path(state, token), json_bytes(record), sync=_sync)


def pending_record(state: Path, token: str) -> dict | None:
    """The record of a live token still pending or being committed. Absent, expired and unreadable tokens give None."""
    path = _pending_path(state, token)
    now = datetime.now(UTC)
    for candidate in (path, path.with_suffix(".claimed")):
        try:
            record = read_json(candidate)
            if datetime.fromisoformat(record["expiresAt"]) > now:
                return record
        except (OSError, ValueError, KeyError, TypeError):
            continue
    return None


def _expires(path: Path) -> datetime:
    return datetime.fromisoformat(read_json(path)["expiresAt"])


def pending_count(state: Path) -> int:
    """Count the pending tokens that may still be committed.

    Expired claims and expired or permanently unreadable pending files are removed. A file that
    cannot be read yet is counted and left for a later sweep.
    """
    directory = decisions.directory(state) / "pending"
    if not directory.exists():
        return 0
    now, count = datetime.now(UTC), 0
    for path in directory.glob("*.claimed"):
        # A claim is removed only after its token expires, because its commit may still be writing.
        with contextlib.suppress(OSError, ValueError, KeyError, TypeError):
            if _expires(path) <= now:
                path.unlink(missing_ok=True)
    for path in directory.glob("*.json"):
        try:
            expires = _expires(path)
        except OSError:
            count += 1
            continue
        except (ValueError, KeyError, TypeError):
            expires = None
        if expires is not None and expires > now:
            count += 1
        else:
            with contextlib.suppress(OSError):
                path.unlink(missing_ok=True)
    return count


def _absent(claimed: Path) -> DecisionError:
    """A token with no pending file is being committed while its claim exists, and otherwise is unknown, used or expired."""
    if claimed.exists():
        return DecisionError("internal", f"commit in progress; {CHECK}")
    return DecisionError("stale", INVALID)


def claim(state: Path, token: str, request_id: str) -> tuple[dict, Path]:
    """Take a pending decision once. The rename is atomic, so only one commit can win it."""
    path = _pending_path(state, token)
    claimed = path.with_suffix(".claimed")
    try:
        record = read_json(path)
        expires = datetime.fromisoformat(record["expiresAt"])
    except FileNotFoundError:
        raise _absent(claimed) from None
    except OSError as exc:
        raise DecisionError("internal", RETRY) from exc
    except (ValueError, KeyError, TypeError):
        raise DecisionError("stale", INVALID) from None
    if expires <= datetime.now(UTC):
        path.unlink(missing_ok=True)
        raise DecisionError("stale", INVALID)
    if record["requestId"] != request_id:
        raise DecisionError("conflict", "requestId differs from the one given at prepare")
    try:
        os.rename(path, claimed)
    except FileNotFoundError:
        raise _absent(claimed) from None
    except OSError as exc:
        raise DecisionError("internal", RETRY) from exc
    return record, claimed


def release(claimed: Path) -> None:
    """Return a claimed token to pending after a failure that wrote nothing, so it can be committed again."""
    try:
        os.rename(claimed, claimed.with_suffix(".json"))
    except OSError as exc:  # the token's state is now unknown, so it is not reported as retryable
        raise DecisionError(
            "internal", f"the decision token could not be returned to pending; {CHECK}"
        ) from exc


def discard(claimed: Path) -> None:
    """Remove a claimed token once its commit has finished. A failure here does not change the result."""
    try:
        claimed.unlink(missing_ok=True)
    except OSError:
        logger.warning("Could not remove claimed decision token %s", claimed.name, exc_info=True)
