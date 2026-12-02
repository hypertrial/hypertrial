"""Bare `mentat` and `mentat check`: one bounded local analysis of the current Git repository."""

import fnmatch
import hashlib
import json
import os
import re
import secrets
import shutil
import signal
import stat
import subprocess
import threading
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path

import typer

from . import gitio, pricing
from .autonomy import Coordinator
from .autonomy_cli import private_directory, private_store
from .autonomy_config import MODEL, default_config, validate_config
from .autonomy_policy import pin_local_trial_policy
from .autonomy_responses import ResponsesAgent, key_file, key_status
from .autonomy_runtime import GitHub, LocalWorker
from .check_discovery import discover

_ERRORS = (OSError, ValueError, RuntimeError, subprocess.SubprocessError)
_CONFIG = ".mentat/workspace.json"
_SNAPSHOT_FLAGS = ("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false")
_DRAIN_SECONDS = 30
_MAX_FILE_BYTES = 5 * 1024 * 1024
_SECRET_NAMES = (".env", ".env.*", "*.pem", "*.key", "id_rsa*", "id_ed25519*", "id_ecdsa*", "id_dsa*",
                 "credentials*.json*", ".npmrc", ".pypirc", ".netrc", "*.p12", "*.pfx")
_SECRET_EXEMPT = re.compile(r"\.(example|sample|template)(\.json)?$")


def _git(cwd: Path, *args: str, env: dict[str, str]) -> bytes:
    done = subprocess.run(["git", "-C", str(cwd), *args], env=env, capture_output=True, timeout=120, check=False)
    if done.returncode:
        raise ValueError(done.stderr.decode("utf-8", "replace").strip() or f"git {args[0]} failed")
    return done.stdout


def _snapshot_env() -> dict[str, str]:
    # The snapshot never reads the operator's Git configuration, hooks or identity.
    return {**gitio.git_env(), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_AUTHOR_NAME": "Mentat", "GIT_AUTHOR_EMAIL": "mentat@localhost",
            "GIT_COMMITTER_NAME": "Mentat", "GIT_COMMITTER_EMAIL": "mentat@localhost"}


def _toplevel() -> Path:
    if shutil.which("git") is None:
        raise ValueError("git is not installed; install Git, then run mentat again")
    try:
        top = _git(Path.cwd(), "rev-parse", "--show-toplevel", env=gitio.git_env()).decode().strip()
    except ValueError as exc:
        raise ValueError("not inside a Git repository; run mentat from a repository or create one with git init") from exc
    try:
        _git(Path(top), "rev-parse", "--verify", "--quiet", "HEAD", env=gitio.git_env())
    except ValueError as exc:
        raise ValueError("the repository has no commits yet; commit your files, then run mentat again") from exc
    return Path(top).resolve()


def _display(path: Path) -> str:
    home = Path.home()
    return f"~/{path.relative_to(home)}" if path.is_relative_to(home) else str(path)


def _auth_line() -> str:
    status = key_status()
    if not status["present"]:
        raise ValueError(status["error"])
    if status["source"] == "env":
        return "Using OPENAI_API_KEY from environment"
    return f"Using OPENAI_API_KEY from {_display(key_file())}"


def _secret_like(name: str) -> bool:
    path = Path(name)
    base = path.name.lower()
    if path.parent.name.lower() == ".aws" and base.startswith("credentials"):
        return True
    return not _SECRET_EXEMPT.search(base) and any(fnmatch.fnmatchcase(base, pattern) for pattern in _SECRET_NAMES)


def _same_file(path: Path, other: Path) -> bool:
    try:
        return os.path.samefile(path, other)
    except OSError:
        return False


def _symlinked_parent(source: Path, name: str) -> bool:
    current = source
    for part in Path(name).parent.parts:
        current = current / part
        if current.is_symlink():
            return True
    return False


def _private_tree(root: Path, *parts: str) -> Path:
    path = private_directory(root)
    for part in parts:
        path = private_directory(path / part)
    return path


def _copy_listed(source: Path, target: Path) -> tuple[list[str], int, int]:
    """Copy each working-tree path Git lists, leaving the source repository untouched.

    Returns the gaps, the number of files copied and their total bytes.
    """
    env = gitio.git_env()
    tracked: dict[str, None] = {}
    gitlinks: set[str] = set()
    for entry in _git(source, "ls-files", "-z", "-s", env=env).split(b"\0"):
        if entry:
            meta, _, raw = entry.partition(b"\t")
            tracked[os.fsdecode(raw)] = None
            if meta.startswith(b"160000 "):
                gitlinks.add(os.fsdecode(raw))
    committed = {os.fsdecode(raw) for raw in
                 _git(source, "ls-tree", "-r", "-z", "--name-only", "HEAD", env=env).split(b"\0") if raw}
    untracked = [os.fsdecode(raw) for raw in
                 _git(source, "ls-files", "-z", "--others", "--exclude-standard", env=env).split(b"\0") if raw]
    key = key_file()
    gaps, files, size = [], 0, 0
    for name in [*tracked, *untracked]:
        path = source / name
        if ".git" in Path(name).parts:
            gaps.append(f"not copied: {name} (Git metadata)")
            continue
        if _same_file(path, key):
            gaps.append(f"OpenAI key file not sent: {name}")
            continue
        if name not in committed and _secret_like(name):
            gaps.append(f"untracked secret-like file not sent: {name}")
            continue
        if _symlinked_parent(source, name):
            gaps.append(f"not copied: {name} (under a symbolic link)")
            continue
        try:
            info = path.lstat()
        except (FileNotFoundError, NotADirectoryError):
            if name in gitlinks:
                gaps.append(f"submodule not copied: {name}")
            continue  # tracked but deleted from the working tree
        except OSError:
            gaps.append(f"unreadable, not sent: {name}")
            continue
        if stat.S_ISDIR(info.st_mode):
            gaps.append(f"{'submodule' if name in gitlinks else 'directory'} not copied: {name}")
            continue
        if not (stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode)):
            gaps.append(f"special file not copied: {name}")
            continue
        # shortcut: files over 5 MB stay out of the analysis to bound copying; upgrade with a size budget if large sources matter.
        if stat.S_ISREG(info.st_mode) and info.st_size > _MAX_FILE_BYTES:
            gaps.append(f"file over 5 MB not sent: {name}")
            continue
        _private_tree(target, *Path(name).parent.parts)
        try:
            if stat.S_ISLNK(info.st_mode):
                os.symlink(os.readlink(path), target / name)
            else:
                shutil.copy2(path, target / name)
        except OSError:
            gaps.append(f"unreadable, not sent: {name}")
            continue
        if stat.S_ISREG(info.st_mode):
            size += info.st_size
        files += 1
    return gaps, files, size


def _snapshot(source: Path, target: Path, seconds: int) -> dict:
    """Commit a private copy of the working tree in target and return its base and check plan."""
    gaps, files, size = _copy_listed(source, target)
    mentat = target / ".mentat"
    if mentat.is_symlink() or (mentat.exists() and not mentat.is_dir()):
        raise ValueError(".mentat must be a real directory in the repository, not a link or a file")
    _git(target, "-c", "init.templateDir=", "init", "-q", env=_snapshot_env())
    path = target / _CONFIG
    if os.path.lexists(path):
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"{_CONFIG} must be a regular file")
        config = validate_config(json.loads(path.read_text()))
        checks = "repository .mentat/workspace.json"
    else:
        discovered = discover(target)
        config = default_config(target)
        config.update(local_checks=discovered["checks"], worker_checks=[], auto_merge=False)
        checks = discovered["source"]
        if discovered["gap"]:
            gaps.append(discovered["gap"])
        private_directory(target / ".mentat")
    config["session_seconds"] = seconds  # the time limit always governs the session, even for a repository config
    path.unlink(missing_ok=True)  # a read-only copy of the repository's config must not block the rewrite
    path.write_text(json.dumps(validate_config(config), indent=2) + "\n")
    _git(target, *_SNAPSHOT_FLAGS, "add", "-A", "-f", env=_snapshot_env())
    _git(target, *_SNAPSHOT_FLAGS, "commit", "-q", "--no-verify", "--allow-empty",
         "-m", "Snapshot for local Mentat analysis", env=_snapshot_env())
    base = _git(target, "rev-parse", "HEAD", env=_snapshot_env()).decode().strip()
    return {"base": base, "checks": checks, "gaps": gaps, "files": files, "bytes": size}


class _CostCap:
    """Meters each agent call against the dollar cap; any stop is reported by its reason."""

    def __init__(self, agent: ResponsesAgent, cap: float, stop: Callable[[], object],
                 stopping: Callable[[], bool]) -> None:
        self._agent, self._cap, self._stop, self._stopping = agent, cap, stop, stopping
        self._idle = threading.Condition()
        self.spent = 0.0
        self.calls = 0
        self.succeeded = 0
        self.failed = 0
        self.cancelled = 0  # calls cut short by a stop that this run requested
        self.unmetered = 0
        self.unmetered_reason: str | None = None
        self.in_flight = 0
        self.first_error: str | None = None
        self.reason: str | None = None  # why new calls stop
        self.capped = False  # True only when the cost cap is spent

    def run(self, repo: Path, job: dict, output_dir: Path, *, timeout_seconds: int) -> dict:
        with self._idle:
            if self.reason is not None or self.spent >= self._cap:
                return _refused(self.reason or "cost cap reached")
            self.calls += 1
            self.in_flight += 1
        try:
            result = self._agent.run(repo, job, output_dir, timeout_seconds=timeout_seconds)
        except Exception:
            self._settle(0.0, "agent call raised", None)
            raise
        if result.get("usage_unknown"):
            cost, reason = 0.0, "usage unknown"
        else:
            try:
                cost, reason = _billed(result), None
            except ValueError:
                cost, reason = 0.0, "usage not reported"
        self._settle(cost, reason, result)
        return result if reason is None else _refused(reason)

    def _settle(self, cost: float, reason: str | None, result: dict | None) -> None:
        with self._idle:
            self.in_flight -= 1
            self.spent += cost
            cancelled = (reason is None and result is not None and result.get("cancelled") is True
                         and self._stopping())
            if cancelled:
                self.cancelled += 1
            elif reason is not None or result is None or result.get("status") != "succeeded":
                self.failed += 1
                if self.first_error is None:
                    self.first_error = " ".join(str((result or {}).get("error") or reason or "model call failed").split())
            else:
                self.succeeded += 1
            if reason is not None:
                self.unmetered += 1
                self.unmetered_reason = self.unmetered_reason or reason
            newly_stopped = False
            if self.reason is None and (reason is not None or self.spent >= self._cap):
                self.reason = reason or "cost cap reached"
                self.capped = self.reason == "cost cap reached"
                newly_stopped = True
            self._idle.notify_all()
        if newly_stopped:
            self._stop()

    def drain(self, seconds: float) -> None:
        """Wait up to seconds for in-flight calls, so that their spend is counted."""
        with self._idle:
            self._idle.wait_for(lambda: self.in_flight == 0, timeout=seconds)

    def cancel_all(self) -> None:
        self._stop()  # the stop is recorded first, so a call cut by this cancel is not judged a model failure
        self._agent.cancel_all()

    def report(self) -> dict:
        with self._idle:
            return {"cap": self._cap, "spent": round(self.spent, 6), "calls": self.calls,
                    "unmetered": self.unmetered, "cancelled": self.cancelled, "in_flight": self.in_flight,
                    "capped": self.capped, "reason": self.reason}


def _refused(error: str) -> dict:
    return {"status": "failed", "error": error, "events": [], "session_id": None,
            "model": MODEL, "backend": "responses"}


def _billed(result: dict) -> float:
    """Cost of every response a result reports; a succeeded call without usage raises ValueError."""
    # shortcut: a request sent and cancelled before any response is metered at $0; flagging it would turn every normal cap or timeout stop into exit 2, so upgrade only if the API reports billed cancelled requests.
    usages = [event.get("usage") for event in result.get("events", [])]
    if result.get("usage") is not None:  # a billed response whose call failed afterwards
        usages.append(result["usage"])
    return sum((pricing.cost(usage) for usage in usages), 0.0)


def _partial_line(meter: _CostCap) -> str | None:
    if meter.succeeded and meter.failed:
        return f"mentat: {meter.failed} of {meter.calls} model calls failed; first error: {meter.first_error}"
    return None


def _verdict(session: str, meter: _CostCap, *, interrupted: bool, timed_out: bool) -> tuple[int, str | None]:
    if interrupted:
        return 130, None
    if meter.unmetered:
        return 2, (f"mentat: {meter.unmetered} model call(s) could not be metered "
                   f"({meter.unmetered_reason}); spend may be understated")
    if meter.failed and not meter.succeeded:
        return 2, f"mentat: no model call succeeded; first error: {meter.first_error}"
    if meter.capped or timed_out:
        return 3, None
    return (0 if session in {"completed", "blocked"} else 2), None


def _analyze(state: Path, cost_cap: float, seconds: int) -> int:
    toplevel = _toplevel()
    root = state.expanduser().resolve()
    if root.is_relative_to(toplevel) or any(
        ancestor.exists() and os.path.samefile(ancestor, toplevel) for ancestor in (root, *root.parents)
    ):
        raise ValueError(f"--state must be outside the repository; choose a directory outside {toplevel}")
    typer.echo(_auth_line())
    project = hashlib.sha256(str(toplevel).encode()).hexdigest()[:16]
    request_id = f"local-{datetime.now(UTC):%Y%m%dT%H%M%SZ}-{secrets.token_hex(3)}"
    root.parent.mkdir(parents=True, exist_ok=True)
    run = _private_tree(root, "local", project, "runs", request_id)
    repo = private_directory(run / "repo")
    store = private_store(run / "state", repo)
    snapshot = _snapshot(toplevel, repo, seconds)
    typer.echo(f"Analyzing {snapshot['files']} files, {snapshot['bytes']} bytes, from the working tree")
    identity = {"base": snapshot["base"], "request_id": request_id, "repair_paths": ()}
    pin_local_trial_policy(store, repo, identity, trust_configured_checks=True)
    meter = _CostCap(ResponsesAgent(), cost_cap, lambda: coordinator.stop.set(), lambda: coordinator.stop.is_set())
    coordinator = Coordinator(repo, store, meter, LocalWorker(), GitHub(), local_trial=identity)
    timed_out = threading.Event()
    interrupted = threading.Event()

    def expire() -> None:
        timed_out.set()
        coordinator.stop.set()

    def interrupt(signum: int, frame: object) -> None:
        if interrupted.is_set():  # a second Ctrl-C restores the previous handler and aborts
            signal.signal(signal.SIGINT, previous)
            raise KeyboardInterrupt
        interrupted.set()
        coordinator.stop.set()

    timer = threading.Timer(seconds, expire)
    previous = signal.signal(signal.SIGINT, interrupt)
    timer.start()
    try:
        result = coordinator.run()
        finished = coordinator.clock()  # the time limit is judged when the run ended, not after the drain
    finally:
        timer.cancel()
        signal.signal(signal.SIGINT, previous)
        try:
            meter.drain(_DRAIN_SECONDS)
        finally:
            report = meter.report()
            (run / "cost.json").write_text(json.dumps(report, sort_keys=True) + "\n")
    session = result["session"]
    deadline = store.session(session["id"])["deadline"]
    # The session deadline can end the run before the timer fires; that is still a time limit.
    late = not interrupted.is_set() and meter.reason is None and finished >= deadline
    timed = timed_out.is_set() or late
    status = "interrupted" if interrupted.is_set() else "timed out" if timed else session["status"]
    typer.echo(f"Session {status}")
    typer.echo(f"{len(result['requirements'])} requirements; {len(result['claims'])} claims; "
               f"{len(result['jobs'])} jobs")
    typer.echo(f"Spent ${report['spent']:.2f} of ${cost_cap:.2f} cap")
    if report["reason"]:
        typer.echo(f"Stopped: {report['reason']}")
    typer.echo(f"Checks: {snapshot['checks']}")
    for gap in snapshot["gaps"]:
        typer.echo(f"Gap: {gap}")
    typer.echo(f"State: {run}")
    partial = _partial_line(meter)
    if partial:
        typer.echo(partial, err=True)
    if meter.cancelled:
        typer.echo(f"mentat: {meter.cancelled} in-flight model call(s) were cut short; "
                   "their spend may not be counted", err=True)
    code, message = _verdict(session["status"], meter, interrupted=interrupted.is_set(), timed_out=timed)
    if message:
        typer.echo(message, err=True)
    return code


def run(state: Path, *, cost_cap: float, seconds: int) -> int:
    """Analyze the current repository and return the process exit code."""
    try:
        return _analyze(state, cost_cap, seconds)
    except _ERRORS as exc:
        typer.echo(f"mentat: {exc}", err=True)
        return 2
    except KeyboardInterrupt:
        typer.echo("mentat: interrupted", err=True)
        return 130
    except Exception as exc:  # the type only: a message could echo a path or a secret
        typer.echo(f"mentat: unexpected error ({type(exc).__name__})", err=True)
        return 2
