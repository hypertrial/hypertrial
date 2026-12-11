"""The operator state directory and the durable file writes that the decision journal and bridge share."""

import errno
import fcntl
import os
import tempfile
from datetime import UTC, datetime
from pathlib import Path

from .canonical import decode_json


def now() -> str:
    return datetime.now(UTC).isoformat(timespec="seconds")


def read_json(path: Path):
    with path.open("rb") as stream:
        return decode_json(stream.read(1_000_001))


def full_sync(fd: int) -> None:
    """Flush to stable storage. macOS fsync leaves the drive cache unflushed, so F_FULLFSYNC is tried first."""
    if hasattr(fcntl, "F_FULLFSYNC"):
        try:
            fcntl.fcntl(fd, fcntl.F_FULLFSYNC)
            return
        except OSError as exc:
            if exc.errno not in (errno.EINVAL, errno.ENOTSUP):  # volumes that refuse it use fsync
                raise
    os.fsync(fd)


def sync_directory(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def durable_directory(path: Path) -> None:
    if path.exists():
        if path != path.parent:
            sync_directory(path.parent)
        return
    durable_directory(path.parent)
    try:
        path.mkdir(mode=0o700)
    except FileExistsError:
        pass
    sync_directory(path.parent)


def write_record(path: Path, data: bytes, *, sync=full_sync) -> None:
    durable_directory(path.parent)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            stream.write(data)
            stream.flush()
            sync(stream.fileno())
            temporary.replace(path)
            sync_directory(path.parent)
        finally:
            temporary.unlink(missing_ok=True)


def state_directory(path: Path, *, create: bool = True) -> Path:
    try:
        path = path.expanduser().resolve()
    except RuntimeError as exc:
        raise ValueError(f"Could not resolve Hypertrial state path: {exc}") from exc
    if create:
        durable_directory(path)
    elif not path.exists():
        return path  # a read of absent state sees nothing, and creates nothing
    stat = path.stat()
    if stat.st_uid != os.getuid() or stat.st_mode & 0o077:
        raise ValueError("Hypertrial state must be an operator-owned directory with mode 0700")
    return path
