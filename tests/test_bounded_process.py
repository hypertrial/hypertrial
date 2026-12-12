"""Characterization of the bounded subprocess helpers (WORK-54): hypertrial.process and the runner.docker adapter."""

import json
import os
import signal
import subprocess
import sys
import threading
import time

import pytest

from hypertrial import cli, gitio, process, runner

# A grandchild that outlives its parent unless the whole process group is killed.
GRANDCHILD_SH = "sleep 60 >/dev/null 2>&1 & echo $! > '{pidfile}'; wait"


def fake(bin_dir, name, body):
    script = bin_dir / name
    script.write_text("#!/bin/sh\n" + body + "\n")
    script.chmod(0o755)
    return script


@pytest.fixture
def bin_dir(tmp_path, monkeypatch):
    path = tmp_path / "bin"
    path.mkdir()
    monkeypatch.setenv("PATH", f"{path}{os.pathsep}{os.environ['PATH']}")
    return path


def read_pid(path):
    deadline = time.monotonic() + 5
    while not path.exists() or not path.read_text().strip():
        assert time.monotonic() < deadline, "grandchild never started"
        time.sleep(0.05)
    return int(path.read_text())


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    # A zombie still answers kill(0) until its parent reaps it, but it has already exited.
    state = subprocess.run(
        ["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True
    ).stdout.strip()
    return bool(state) and not state.startswith("Z")


def gone_soon(pid, seconds=5):
    deadline = time.monotonic() + seconds
    while alive(pid):
        if time.monotonic() > deadline:
            return False
        time.sleep(0.05)
    return True


@pytest.fixture
def grandchild(tmp_path):
    """Yields a pid file path; kills any grandchild that a test leaves running."""
    pidfile = tmp_path / "grandchild.pid"
    yield pidfile
    if pidfile.exists() and pidfile.read_text().strip():
        try:
            os.kill(int(pidfile.read_text()), signal.SIGKILL)
        except (ProcessLookupError, ValueError):
            pass


# runner._process -------------------------------------------------------------


def test_process_returns_code_and_bytes_per_stream():
    code, out, err = runner._process(
        [
            sys.executable,
            "-c",
            "import sys; sys.stdout.write('o'); sys.stderr.write('e'); sys.exit(3)",
        ]
    )
    assert (code, out, err) == (3, b"o", b"e")
    assert isinstance(out, bytes) and isinstance(err, bytes)


@pytest.mark.parametrize("stream", ["stdout", "stderr"])
def test_process_caps_each_stream_by_default(stream):
    write = f"import sys; sys.{stream}.write('x' * ({1024 * 1024} + 1))"
    with pytest.raises(RuntimeError) as caught:
        runner._process([sys.executable, "-c", write])
    assert str(caught.value) == "execution output exceeded limit"


def test_process_respects_an_explicit_output_limit():
    with pytest.raises(RuntimeError, match="^execution output exceeded limit$"):
        runner._process([sys.executable, "-c", "print('x' * 200)"], output_limit=100)
    code, out, _ = runner._process([sys.executable, "-c", "print('x' * 20)"], output_limit=100)
    assert (code, out) == (0, b"x" * 20 + b"\n")


def test_process_deadline_raises_timeout_error_and_kills_group(grandchild):
    args = ["sh", "-c", GRANDCHILD_SH.format(pidfile=grandchild)]
    with pytest.raises(TimeoutError) as caught:
        runner._process(args, timeout=1)
    assert str(caught.value) == "execution timed out"
    assert gone_soon(read_pid(grandchild))


def test_process_timeout_after_both_pipes_close_raises_subprocess_timeout():
    code = "import os, time; os.close(1); os.close(2); time.sleep(60)"
    with pytest.raises(subprocess.TimeoutExpired):
        runner._process([sys.executable, "-c", code], timeout=1)


def test_process_timeout_with_stderr_still_open_raises_timeout_error():
    code = "import os, time; os.close(1); time.sleep(60)"
    with pytest.raises(TimeoutError) as caught:
        runner._process([sys.executable, "-c", code], timeout=1)
    assert str(caught.value) == "execution timed out"


def test_process_cleanup_runs_when_killpg_fails(monkeypatch):
    # Item 3: a failing killpg must not skip the child's wait or the pipe closing.
    created = []
    original = subprocess.Popen

    def recording(*args, **kwargs):
        created.append(original(*args, **kwargs))
        return created[-1]

    def fail(*args):
        raise PermissionError("denied")

    monkeypatch.setattr(process.subprocess, "Popen", recording)
    monkeypatch.setattr(process.os, "killpg", fail)
    # The child has already exited, so the failed group kill is not an error.
    assert process.run([sys.executable, "-c", "pass"], output_limit=100, timeout=10)[0] == 0
    (child,) = created
    assert child.returncode is not None
    assert child.stdout.closed and child.stderr.closed


def test_process_overflow_from_an_exited_child_reports_the_overflow(tmp_path):
    # The child has exited before the cap is noticed; on macOS killpg then reports EPERM.
    script = "import sys; sys.stdout.write('x' * 200000); sys.stdout.flush()"
    for _ in range(5):
        with pytest.raises(RuntimeError, match="^execution output exceeded limit$"):
            process.run([sys.executable, "-c", script], output_limit=100000, timeout=10)


def test_process_does_not_wait_forever_when_a_live_child_cannot_be_killed(monkeypatch):
    created = []
    original = subprocess.Popen

    def recording(*args, **kwargs):
        created.append(original(*args, **kwargs))
        return created[-1]

    def fail(*args):
        raise PermissionError("denied")

    monkeypatch.setattr(process.subprocess, "Popen", recording)
    monkeypatch.setattr(process.os, "killpg", fail)
    started = time.monotonic()
    try:
        # The group kill fails, so the child itself is killed and the timeout is what is reported.
        with pytest.raises(TimeoutError):
            process.run(
                [sys.executable, "-c", "import time; time.sleep(30)"], output_limit=100, timeout=0.5
            )
        assert created[0].returncode is not None
        assert time.monotonic() - started < 10
    finally:
        for child in created:
            child.kill()
            child.wait()


def test_process_missing_executable_raises_oserror(tmp_path):
    with pytest.raises(FileNotFoundError):
        runner._process([str(tmp_path / "missing-tool")])


def child(body, *, stdin=b"INHERITED", env=None):
    """Run `body` in a fresh interpreter whose stdin carries 'INHERITED'; it must print JSON."""
    code = "import json, os, subprocess, sys, tempfile\nfrom hypertrial import runner\n" + body
    completed = subprocess.run(
        [sys.executable, "-c", code],
        input=stdin,
        capture_output=True,
        env=env or os.environ.copy(),
        timeout=120,
    )
    assert completed.returncode == 0, completed.stderr.decode(errors="replace")
    return json.loads(completed.stdout)


def test_process_stdin_is_devnull_unless_input_file_is_given():
    payload = child(
        "import tempfile\n"
        "none = runner._process([sys.executable, '-c', 'import sys; print(repr(sys.stdin.read()))'])[1]\n"
        "with tempfile.TemporaryFile() as f:\n"
        "    f.write(b'private'); f.seek(0)\n"
        "    given = runner._process([sys.executable, '-c', 'import sys; print(repr(sys.stdin.read()))'], input_file=f)[1]\n"
        "print(json.dumps([none.decode(), given.decode()]))"
    )
    assert payload == ["''\n", "'private'\n"]


def test_process_inherits_environment_and_cwd_by_default(tmp_path, monkeypatch):
    monkeypatch.setenv("HYPERTRIAL_CHARACTERIZATION", "inherited")
    monkeypatch.chdir(tmp_path)
    code = "import os; print(os.environ['HYPERTRIAL_CHARACTERIZATION'], os.getcwd())"
    _, out, _ = runner._process([sys.executable, "-c", code])
    assert out.decode() == f"inherited {tmp_path}\n"


def test_process_explicit_env_and_cwd_are_used(tmp_path, monkeypatch):
    monkeypatch.setenv("UNDECLARED_SECRET", "sentinel")
    code = "import os; print(os.environ.get('UNDECLARED_SECRET'), os.getcwd())"
    _, out, _ = runner._process(
        [sys.executable, "-c", code], env={"PATH": os.environ["PATH"]}, cwd=tmp_path
    )
    assert out.decode() == f"None {tmp_path}\n"


# runner.docker --------------------------------------------------------------


@pytest.mark.unfaked_docker
def test_docker_adapter_calls_process_global_with_docker_argv(monkeypatch):
    calls = []

    def process(argv, **kwargs):
        calls.append((argv, kwargs))
        return 0, b"out", b"err"

    monkeypatch.setattr(runner, "_process", process)
    assert runner.docker("ctx", "info", timeout=5) == (0, b"out", b"err")
    assert calls == [
        (
            ["docker", "--context", "ctx", "info"],
            {"timeout": 5, "input_file": None, "output_limit": runner._MAX_OUTPUT},
        )
    ]


@pytest.mark.parametrize(
    "failure, detail",
    [
        (TimeoutError("execution timed out"), "execution timed out"),
        (RuntimeError("execution output exceeded limit"), "execution output exceeded limit"),
        (subprocess.SubprocessError("boom"), "boom"),
        (OSError("unavailable"), "unavailable"),
    ],
)
@pytest.mark.unfaked_docker
def test_docker_adapter_wraps_failures_as_value_error(monkeypatch, failure, detail):
    def process(argv, **kwargs):
        raise failure

    monkeypatch.setattr(runner, "_process", process)
    with pytest.raises(ValueError) as caught:
        runner.docker("ctx", "info")
    assert str(caught.value) == f"Docker command failed: {detail}"
    assert caught.value.__cause__ is failure


@pytest.mark.unfaked_docker
def test_docker_real_missing_binary_is_value_error(monkeypatch, tmp_path):
    monkeypatch.setenv("PATH", str(tmp_path))
    with pytest.raises(ValueError) as caught:
        runner.docker("ctx", "info")
    assert (
        str(caught.value) == "Docker command failed: [Errno 2] No such file or directory: 'docker'"
    )


@pytest.mark.unfaked_docker
def test_docker_real_timeout_is_value_error(bin_dir, grandchild):
    fake(bin_dir, "docker", GRANDCHILD_SH.format(pidfile=grandchild))
    with pytest.raises(ValueError) as caught:
        runner.docker("ctx", "info", timeout=1)
    assert str(caught.value) == "Docker command failed: execution timed out"
    assert gone_soon(read_pid(grandchild))


def test_kill_all_stops_a_running_child_and_refuses_new_ones(tmp_path):
    results = {}

    def call():
        results["code"] = process.run(
            [sys.executable, "-c", "import time; time.sleep(60)"], output_limit=1000, timeout=120
        )[0]

    worker = threading.Thread(target=call)
    worker.start()
    deadline = time.monotonic() + 10
    while not process._live and time.monotonic() < deadline:
        time.sleep(0.02)
    process.kill_all()
    worker.join(timeout=10)
    assert not worker.is_alive() and results["code"] != 0
    with pytest.raises(OSError, match="bridge is closing"):
        process.run([sys.executable, "-c", "pass"], output_limit=100, timeout=10)
    with pytest.raises(ValueError):
        list(gitio.ls_tree(tmp_path, "HEAD", "-r", [], time.monotonic() + 5))


class RegisteredChild:
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def test_a_stop_signal_during_spawn_stops_the_registered_child_then_exits(monkeypatch):
    child = RegisteredChild()
    seen = {}

    def popen(argv, **kwargs):
        cli._exit_on_signal(signal.SIGTERM, None)  # the signal lands while Popen runs
        return child

    def kill(target):
        seen["registered_when_killed"] = target in process._live
        seen["killed"] = target

    monkeypatch.setattr(subprocess, "Popen", popen)
    monkeypatch.setattr(process, "_kill", kill)
    previous = {signum: signal.getsignal(signum) for signum in (signal.SIGTERM, signal.SIGHUP)}
    try:
        with pytest.raises(SystemExit) as exit_:
            with process.spawn(["true"]):
                pytest.fail("a stopped child is never yielded")
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)

    assert exit_.value.code == 128 + signal.SIGTERM
    assert seen == {"registered_when_killed": True, "killed": child}
    assert child not in process._live and process._pending_stop is None
