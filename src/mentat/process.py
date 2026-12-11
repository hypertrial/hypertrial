"""Bounded child processes for the Docker runner and the Colima helpers.

Each child runs in its own session with stdin closed unless given input. A timeout kills
the whole process group, and so does the return from a call, so no group member survives it.
kill_all() stops every child still running, for a bridge that closes during a call.
gitio.py and runtime.py start their own Popen children outside this module.
"""

import os
import selectors
import signal
import subprocess
import threading
import time

_live = set()  # Popen objects whose process group run() has not yet killed
_live_lock = threading.Lock()


def run(argv, *, output_limit, timeout, cwd=None, env=None, stdin=None, stderr=True):
    """Return (returncode, stdout, stderr) as bytes, with stdout and stderr read from pipes.

    `stdin` is a rewound binary file, and DEVNULL when None. A stream longer than
    `output_limit` raises RuntimeError. Past the deadline, TimeoutError is raised, or
    subprocess.TimeoutExpired if the child outlives its closed pipes. `stderr=False`
    discards stderr without capturing it.
    """
    process = subprocess.Popen(
        argv,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL if stdin is None else stdin,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE if stderr else subprocess.DEVNULL,
        start_new_session=True,
    )
    with _live_lock:
        _live.add(process)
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
            with _live_lock:
                _live.discard(process)
            for stream in streams:
                stream.close()  # pyright: ignore[reportOptionalMemberAccess]  # Popen(stdout/stderr=PIPE) makes these streams non-None


def kill_all() -> None:
    """Kill the process group of every child still running; each run() call then returns."""
    with _live_lock:
        children = list(_live)
    for process in children:
        _kill(process)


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
