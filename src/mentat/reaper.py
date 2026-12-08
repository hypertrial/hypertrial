"""Per-audit reaper: ends an audit's grandchildren when the audit child dies, even by SIGKILL.

The audit child keeps the write end of a pipe whose read end is the reaper's stdin, and sends:
`+<pgid>` when a grandchild group starts, `-<pgid>` once it is killed, and `done` when the audit
finishes cleanly. EOF without `done` means the audit child died: the reaper SIGKILLs every group
still registered and removes the containers labelled with the owner pid. Run as
`python -I -m mentat.reaper --owner-pid N`.
"""

import argparse
import contextlib
import os
import signal
import subprocess
import sys

from . import colima
from .runner import docker
from .worker_docker import OWNER_LABEL


def start(owner_pid: int) -> "Reaper":
    """Start a reaper for the calling audit child, whose containers carry OWNER_LABEL=owner_pid."""
    read_fd, write_fd = os.pipe()
    try:
        process = subprocess.Popen(
            [sys.executable, "-I", "-m", "mentat.reaper", "--owner-pid", str(owner_pid)],
            stdin=read_fd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
        )
    except BaseException:
        os.close(write_fd)
        raise
    finally:
        os.close(read_fd)
    return Reaper(process, write_fd)


class Reaper:
    def __init__(self, process: subprocess.Popen, fd: int) -> None:
        self._process = process
        self._fd = fd

    def track(self, message: str) -> None:
        """Send a `+<pgid>` or `-<pgid>` line. Set as `Cancellable.tracker`; raises OSError if the reaper is gone or finished."""
        if self._fd is None:
            raise OSError("the reaper has finished")
        os.write(self._fd, f"{message}\n".encode("ascii"))

    def finish(self) -> None:
        """Mark the audit as finished cleanly, so the reaper kills nothing and removes no containers."""
        if self._fd is not None:
            fd, self._fd = self._fd, None
            try:
                os.write(fd, b"done\n")
            finally:
                os.close(fd)
        self._process.wait()


def _remove_containers(owner_pid: int) -> None:
    # Best effort: a container missed here is still swept by the next DockerWorker's orphan sweep.
    try:
        _, out, _ = docker(colima.CONTEXT, "ps", "-aq", "--filter", f"label={OWNER_LABEL}={owner_pid}", timeout=20)
        ids = out.decode("ascii").split()
        if ids:
            docker(colima.CONTEXT, "rm", "-f", "-v", *ids, timeout=60)
    except ValueError:  # runner.docker wraps every failure in ValueError
        pass


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="mentat.reaper")
    parser.add_argument("--owner-pid", type=int, required=True)
    owner_pid = parser.parse_args(argv).owner_pid
    groups: set[int] = set()
    clean = False
    for raw in sys.stdin.buffer:  # ends at EOF, which the audit child's death or finish causes
        line = raw.strip()
        if line == b"done":
            clean = True
        elif line[:1] == b"+":
            groups.add(int(line[1:]))
        elif line[:1] == b"-":
            groups.discard(int(line[1:]))
    for pgid in groups:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(pgid, signal.SIGKILL)
    if not clean:
        _remove_containers(owner_pid)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
