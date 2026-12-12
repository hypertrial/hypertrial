"""The decision journal writer and the single-use pending decision tokens.

The only writer of the journal. Every append holds the journal's lock, reads the journal from its file and checks the new
entry with the same chain rules the reader uses, so no caller's copy of the chain can be stale. Tokens are renamed to
claim them, so each one is used once. A token expires TOKEN_SECONDS after it is prepared, and no more than MAX_PENDING
may wait at once.
"""

import contextlib
import errno
import fcntl
import logging
import os
import secrets
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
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
    """Hold the directory lock that serialises pending-token changes, and any check made before an append."""
    directory = decisions.directory(state)
    durable_directory(directory)
    fd = os.open(directory / ".lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def _write_all(fd: int, data: bytes) -> None:
    view = memoryview(data)
    while view:
        view = view[os.write(fd, view) :]


def _write_entry(state: Path, fd: int, committed: int, line: bytes) -> None:
    """Write the line after the committed prefix. A write that fails is rolled back, and its outcome is unknown."""
    try:
        os.ftruncate(fd, committed)
        os.lseek(fd, committed, os.SEEK_SET)
        _write_all(fd, line)
        _sync(fd)
        sync_directory(decisions.directory(state))
    except BaseException as exc:
        with contextlib.suppress(OSError):
            os.ftruncate(fd, committed)
            _sync(fd)
        if not isinstance(exc, Exception):
            raise
        raise DecisionError("internal", UNKNOWN) from exc


def append(
    state: Path,
    *,
    kind: str,
    subject: dict,
    subject_digest: str,
    choice: str,
    request_id: str,
    actor: str,
) -> dict:
    """Append one entry and return it. The caller holds locked(state).

    The journal is read from its file under the journal's lock, so the chain head is what the file holds at that moment.
    The chain rules run over that content and the new entry before anything is written, so the writer refuses exactly
    what the reader would refuse. A torn tail is cut off; a final entry that parses without its newline blocks the write.
    """
    if subject_digest != digest(json_bytes(subject)):
        raise DecisionError("invalid_request", "subject digest mismatch")
    try:
        fd = os.open(
            decisions.directory(state) / decisions.JOURNAL,
            os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW,
            0o600,
        )
    except OSError as exc:
        raise DecisionError("internal", UNKNOWN) from exc
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        os.lseek(fd, 0, os.SEEK_SET)
        data = b"".join(iter(lambda: os.read(fd, 65536), b""))
        try:
            _, committed, chain = decisions.read_journal(data)
        except ValueError as exc:
            raise DecisionError("internal", str(exc)) from None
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
        _write_entry(state, fd, committed, line)
        return candidate
    finally:
        os.close(fd)


def _pending_path(state: Path, token: str) -> Path:
    return decisions.directory(state) / "pending" / f"{digest(token.encode())}.json"


def store_pending(state: Path, token: str, record: dict) -> None:
    write_record(_pending_path(state, token), json_bytes(record), sync=_sync)


def prepare(state: Path, record: dict) -> tuple[str, datetime]:
    """Store a pending decision under a new single-use token. Return the token and when it expires.

    Refused while MAX_PENDING decisions are pending, so an abandoned prepare cannot grow the queue without limit.
    """
    with locked(state):
        if pending_count(state) >= MAX_PENDING:
            raise DecisionError(
                "conflict", "Too many decisions are pending; commit or let one expire first"
            )
        token = secrets.token_urlsafe(32)
        expires = datetime.now(UTC) + timedelta(seconds=TOKEN_SECONDS)
        store_pending(state, token, {**record, "expiresAt": expires.isoformat()})
    return token, expires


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
    return DecisionError("invalid_request", INVALID)


def claim(state: Path, token: str) -> tuple[dict, Path]:
    """Take a pending decision once. The rename is atomic, so only one commit can win it.

    An expired token is removed and refused, as is one that was never prepared or was already claimed.
    """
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
        raise DecisionError("invalid_request", INVALID) from None
    if expires <= datetime.now(UTC):
        path.unlink(missing_ok=True)
        raise DecisionError("invalid_request", INVALID)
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
