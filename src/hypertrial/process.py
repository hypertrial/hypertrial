"""Bounded child processes for the Docker runner, the Colima helpers and the Git listing.

Each child runs in its own session with stdin closed unless given input. A timeout kills
the whole process group, and so does the return from a call, so no group member survives it.
Every child is registered from spawn() until it is reaped. kill_all() closes the gate against
new children and kills the groups still registered, for a bridge that closes during a call.
runtime.py starts its own Popen children outside this module.
"""

import contextlib
import os
import selectors
import signal
import subprocess
import threading
import time
from collections.abc import Iterator
from contextlib import contextmanager

_live = set()  # Popen objects from spawn() until they are reaped
_live_lock = threading.Lock()
_closed = False  # set by kill_all(); no child starts while it is set
_STOP_SIGNALS = (signal.SIGTERM, signal.SIGHUP)


@contextmanager
def spawn(argv, **popen) -> Iterator[subprocess.Popen]:
    """Start a registered child in its own session and reap it on exit. Refused once closed."""
    with _live_lock:
        if _closed:
            raise OSError("bridge is closing; no new child process is started")
        # On the main thread, a stop signal must not run its handler between Popen and the registration.
        blocked = None
        if threading.current_thread() is threading.main_thread():
            blocked = signal.pthread_sigmask(signal.SIG_BLOCK, _STOP_SIGNALS)
        try:
            child = subprocess.Popen(argv, start_new_session=True, **popen)
            _live.add(child)
        finally:
            if blocked is not None:
                signal.pthread_sigmask(signal.SIG_SETMASK, blocked)
    try:
        with child:
            yield child
    finally:
        with _live_lock:
            _live.discard(child)


def run(argv, *, output_limit, timeout, cwd=None, env=None, stdin=None, stderr=True):
    """Return (returncode, stdout, stderr) as bytes, with stdout and stderr read from pipes.

    `stdin` is a rewound binary file, and DEVNULL when None. A stream longer than
    `output_limit` raises RuntimeError. Past the deadline, TimeoutError is raised, or
    subprocess.TimeoutExpired if the child outlives its closed pipes. `stderr=False`
    discards stderr without capturing it.
    """
    with spawn(
        argv,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL if stdin is None else stdin,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE if stderr else subprocess.DEVNULL,
    ) as process:
        streams = {process.stdout: bytearray()}
        if stderr:
            streams[process.stderr] = bytearray()
        deadline = time.monotonic() + timeout
        try:
            with selectors.DefaultSelector() as selector:
                for stream in streams:
                    selector.register(stream, selectors.EVENT_READ)  # pyright: ignore[reportArgumentType]  # Popen(stdout/stderr=PIPE) makes these streams non-None
                while selector.get_map():
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError("execution timed out")
                    for key, _ in selector.select(remaining):
                        chunk = os.read(key.fileobj.fileno(), 65536)  # pyright: ignore[reportAttributeAccessIssue]  # selector keys are the pipe objects registered above
                        if not chunk:
                            selector.unregister(key.fileobj)
                        else:
                            data = streams[key.fileobj]  # pyright: ignore[reportArgumentType]  # selector keys are the pipe objects registered above
                            data.extend(chunk)
                            if len(data) > output_limit:
                                raise RuntimeError("execution output exceeded limit")
                code = process.wait(timeout=max(0.01, deadline - time.monotonic()))
                return code, bytes(streams[process.stdout]), bytes(streams.get(process.stderr, b""))
        finally:
            try:
                _kill(process)
            finally:
                for stream in streams:
                    stream.close()  # pyright: ignore[reportOptionalMemberAccess]  # Popen(stdout/stderr=PIPE) makes these streams non-None


def kill_all(timeout: float = 2.0) -> None:
    """Close the gate, then SIGKILL each registered group until none is left or `timeout` passes.

    Never waits on a child or raises: run() and spawn() reap the children they started.
    """
    global _closed
    with _live_lock:
        _closed = True
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        with _live_lock:
            children = list(_live)
        if not children:
            return
        for child in children:
            with contextlib.suppress(OSError):
                os.killpg(child.pid, signal.SIGKILL)
        time.sleep(0.02)


def reopen() -> None:
    """Let children start again. Tests share one process, so each test reopens the gate first."""
    global _closed
    with _live_lock:
        _closed = False


def _kill(process):
    # Kill the whole group, which also stops descendants a finished child left running.
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    except OSError:
        # macOS reports EPERM for a group whose leader is exiting or exited but not yet
        # reaped. Kill the child itself, and never wait without a bound on this path.
        process.kill()
        process.wait(timeout=5)
        return
    process.wait()
