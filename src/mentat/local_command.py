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
import sys
import threading
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from fractions import Fraction
from pathlib import Path
from typing import Protocol

import typer

from . import gitio, keychain, local_report, local_retention, pricing
from .autonomy import Coordinator
from .autonomy_claude import MAX_TOKENS as CLAUDE_MAX_TOKENS
from .autonomy_claude import MODEL as CLAUDE_MODEL
from .autonomy_claude import ClaudeAgent, claude_status
from .autonomy_config import MODEL, default_config, validate_config
from .autonomy_policy import pin_local_trial_policy, private_directory, private_store
from .autonomy_projection import project
from .autonomy_responses import ResponsesAgent
from .autonomy_runtime import CodexAgent, GitHub, codex_ready
from .autonomy_state import Store
from .check_discovery import NO_CHECKS, discover
from .colima import RunnerError
from .project import safe_relative_path
from .worker_docker import DockerWorker, runner_ready, runner_unshared

_ERRORS = (OSError, ValueError, RuntimeError, subprocess.SubprocessError)
_CONFIG = ".mentat/workspace.json"
_SNAPSHOT_FLAGS = ("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false")
_DRAIN_SECONDS = 30
# A run directory name: no leading dot or hyphen, so "." and ".." can never name it.
_RUN_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._~-]{0,127}")
_REVISION = re.compile(r"[0-9a-f]{40}")
_MAX_FILE_BYTES = 5 * 1024 * 1024
_MAX_CAPTURE_BYTES = 256 * 1024 * 1024
_MAX_CAPTURE_ENTRIES = 16_384
_SECRET_NAMES = (".env", ".env.*", "*.pem", "*.key", "id_rsa*", "id_ed25519*", "id_ecdsa*", "id_dsa*",
                 "credentials*.json*", ".npmrc", ".pypirc", ".netrc", "*.p12", "*.pfx")
_SECRET_EXEMPT = re.compile(r"\.(example|sample|template)(\.json)?$")
_PLAN_LIMIT = "ChatGPT plan usage or rate limit reached"
# shortcut: a Codex failure counts as a plan limit when its error text says so, so other wording ends the run as an ordinary failure (exit 2); upgrade when Codex reports the limit as a structured error.
_PLAN_LIMIT_TEXT = re.compile(r"usage limit|rate limit", re.IGNORECASE)
# Codex error text is shown and stored; keys, bearer tokens and token fields are not. Only the value of a JSON field is redacted.
_CODEX_SECRET = re.compile(
    r"(?<![A-Za-z0-9])sk-[A-Za-z0-9_-]{8,}"
    r"|(?<![A-Za-z0-9])eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+"
    r"|Bearer\s+[A-Za-z0-9._~+/=-]{8,}"
    # CodexAgent has already replaced the word after "Authorization:", which leaves the credential behind it.
    r"|(?<=authorization: \[redacted\] )[A-Za-z0-9._~+/=-]+"
    r"|(?P<key>\"(?:access_token|refresh_token|id_token|api_key|authorization|token|secret|client_secret|password)\")"
    r"\s*:\s*\"(?:[^\"\\]|\\.)*\"", re.IGNORECASE)
# The files a carried reviewed FAS may overlay: its FAS and the capability specs it cites (the notes_path grammar).
_OVERLAY_PATH = re.compile(r"\.mentat/fas\.json|openspec/specs/[^/]+/spec\.md")


@dataclass(frozen=True)
class OwnerContext:
    """The owner's input to one scoped audit run, built by the parent from Mentat's journal.

    feedback maps an obligation ID to the owner's suggestions on it. answers are the campaign's intent answers,
    each {questionId, question, answer}. overlay maps a carried reviewed file to its bytes; it is written into the
    private snapshot only, so the copy's commit and its Gate A revision never change. config, when set, is the workspace
    config the run uses in place of the checkout's .mentat/workspace.json, which is then never read.
    """
    feedback: Mapping[str, tuple[str, ...]]
    answers: Sequence[Mapping[str, str]]
    overlay: Mapping[str, bytes]
    config: bytes | None = None


def _shown(text: object) -> str:
    """Codex failure text as it may be shown or stored: secrets redacted, at most 300 characters."""
    return _CODEX_SECRET.sub(lambda m: f'{m["key"]}: "[redacted]"' if m["key"] else "[redacted]", str(text))[:300]


def _git(cwd: Path, *args: str, env: dict[str, str]) -> bytes:
    done = subprocess.run(["git", "-C", str(cwd), *args], env=env, capture_output=True, timeout=120, check=False)
    if done.returncode:
        raise ValueError(f"git {args[0]} failed")  # git's stderr is never shown: it can name a host path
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


def _auth_line() -> str:
    status = keychain.status(keychain.OPENAI)
    if not status["present"]:  # the Keychain error (for example a locked login keychain) when there is one
        raise ValueError(status.get("error") or "no OpenAI API key in the macOS Keychain; run `mentat settings api-key set` or add the key in Duke Setup")
    return "Using the OpenAI API key from the macOS Keychain"


def _secret_like(name: str) -> bool:
    path = Path(name)
    base = path.name.lower()
    if path.parent.name.lower() == ".aws" and base.startswith("credentials"):
        return True
    return not _SECRET_EXEMPT.search(base) and any(fnmatch.fnmatchcase(base, pattern) for pattern in _SECRET_NAMES)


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


def _open_selected(source: Path, name: str) -> int:
    """Open a selected file without following links in any path component."""
    parts = Path(name).parts
    directory = os.open(source, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for part in parts[:-1]:
            child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=directory)
            os.close(directory)
            directory = child
        # A file can become a pipe between lstat and open. Inspect the fd before reading.
        return os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
    finally:
        os.close(directory)


def _copy_listed(source: Path, target: Path, *, owner_config: bool = False) -> tuple[list[str], int, int]:
    """Copy each working-tree path Git lists, leaving the source repository untouched.

    owner_config leaves the checkout's .mentat/workspace.json out, since the owner's config replaces it.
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
    committed: set[str] = set()
    if _head(source):
        committed = {os.fsdecode(raw) for raw in
                     _git(source, "ls-tree", "-r", "-z", "--name-only", "HEAD", env=env).split(b"\0") if raw}
    untracked = [os.fsdecode(raw) for raw in
                 _git(source, "ls-files", "-z", "--others", "--exclude-standard", env=env).split(b"\0") if raw]
    if len(tracked) + len(untracked) > _MAX_CAPTURE_ENTRIES:
        raise ValueError("snapshot entry limit exceeded")
    gaps, files, size = [], 0, 0
    for name in [*tracked, *untracked]:
        path = source / name
        if owner_config and name == _CONFIG:
            continue
        if ".git" in Path(name).parts:
            gaps.append(f"not copied: {name} (Git metadata)")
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
        if size + info.st_size > _MAX_CAPTURE_BYTES:
            raise ValueError("snapshot byte limit exceeded")
        _private_tree(target, *Path(name).parent.parts)
        try:
            if stat.S_ISLNK(info.st_mode):
                content = os.readlink(path)
            else:
                fd = _open_selected(source, name)
                with os.fdopen(fd, "rb") as source_file:
                    opened = os.fstat(source_file.fileno())
                    if _identity(opened) != _identity(info):
                        raise ValueError("checkout changed during snapshot capture")
                    content = source_file.read(_MAX_FILE_BYTES + 1)
                    if len(content) != info.st_size or _identity(os.fstat(source_file.fileno())) != _identity(info):
                        raise ValueError("checkout changed during snapshot capture")
        except OSError:
            gaps.append(f"unreadable, not sent: {name}")
            continue
        destination = target / name
        if isinstance(content, str):
            os.symlink(content, destination)
        else:
            destination.write_bytes(content)
            os.chmod(destination, stat.S_IMODE(info.st_mode))
        size += info.st_size
        files += 1
    return gaps, files, size


def _identity(info: os.stat_result) -> tuple:
    return (info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def _head(source: Path) -> bytes:
    """HEAD's commit id, or b"" when the checkout has no commits yet."""
    try:
        return _git(source, "rev-parse", "--verify", "--quiet", "HEAD^{commit}", env=gitio.git_env())
    except ValueError:  # HEAD names no commit yet
        return b""


def _cited_revisions(source: Path) -> set[str]:
    """Every 40-hex string under a "revision" key of the checkout's .mentat/fas.json; none if the file is missing or unparseable."""
    path = source / ".mentat" / "fas.json"
    try:
        if (_symlinked_parent(source, ".mentat/fas.json") or path.is_symlink() or not path.is_file()
                or path.stat().st_size > _MAX_FILE_BYTES):
            return set()
        data = json.loads(path.read_bytes())
    except (OSError, ValueError, RecursionError):
        return set()
    found: set[str] = set()
    pending = [(data, False)]
    while pending:
        value, cited = pending.pop()
        if isinstance(value, dict):
            pending.extend((item, cited or key == "revision") for key, item in value.items())
        elif isinstance(value, list):
            pending.extend((item, cited) for item in value)
        elif cited and isinstance(value, str) and _REVISION.fullmatch(value):
            found.add(value)
    return found


def _fetch_depth(source: Path, head: str) -> int:
    """Commits of history to copy from HEAD: back to the deepest cited revision that is an ancestor of HEAD, else HEAD alone."""
    env = gitio.git_env()
    depth = 1
    for revision in _cited_revisions(source):
        try:
            _git(source, "merge-base", "--is-ancestor", revision, head, env=env)
        except ValueError:  # not an ancestor of HEAD, or not a commit of this repository
            continue
        depth = max(depth, 1 + int(_git(source, "rev-list", "--count", f"{revision}..{head}", env=env)))
    return depth


def _checkout_identity(source: Path) -> tuple:
    env = gitio.git_env()
    commands = (("status", "--porcelain", "-z", "--untracked-files=all"),
                ("ls-files", "-z", "-s"), ("ls-files", "-z", "--others", "--exclude-standard"))
    return (_head(source), *(_git(source, *command, env=env) for command in commands))


def _file_identities(source: Path, listing: tuple) -> dict:
    names = set()
    for entry in listing[2].split(b"\0"):
        if entry:
            names.add(os.fsdecode(entry.partition(b"\t")[2]))
    names.update(os.fsdecode(entry) for entry in listing[3].split(b"\0") if entry)
    if len(names) > _MAX_CAPTURE_ENTRIES:
        raise ValueError("snapshot entry limit exceeded")
    result = {}
    for name in names:
        path = source / name
        try:
            result[name] = _identity(path.lstat()) if not _symlinked_parent(source, name) else None
        except (FileNotFoundError, NotADirectoryError):
            result[name] = None
    return result


def _overlay(target: Path, files: Mapping[str, bytes]) -> None:
    """Write carried reviewed files into the private copy. The copy's commit comes after, so it includes them."""
    for name, content in files.items():
        if _OVERLAY_PATH.fullmatch(name) is None:
            raise ValueError(f"carried reviewed file not allowed: {name}")
        safe_relative_path(name)
        _private_tree(target, *Path(name).parent.parts)  # refuses a link in any directory of the copy
        path = target / name
        path.unlink(missing_ok=True)  # replaces a copied file or link; never writes through one
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "wb") as stream:
            stream.write(content)


def _snapshot(source: Path, target: Path, seconds: int, overlay: Mapping[str, bytes] | None = None,
              owner_config: bytes | None = None) -> dict:
    """Commit a private copy of the working tree in target, parented on the checkout's HEAD; return its base and check plan.

    overlay files replace the copied ones in the commit only; the source checkout is never written. owner_config, when
    set, is the config the copy gets in place of the checkout's .mentat/workspace.json.
    """
    before = _checkout_identity(source)
    identities = _file_identities(source, before)
    gaps, files, size = _copy_listed(source, target, owner_config=owner_config is not None)
    after = _checkout_identity(source)
    if before != after or identities != _file_identities(source, after):
        raise ValueError("checkout changed during snapshot capture")
    mentat = target / ".mentat"
    if mentat.is_symlink() or (mentat.exists() and not mentat.is_dir()):
        raise ValueError(".mentat must be a real directory in the repository, not a link or a file")
    _git(target, "-c", "init.templateDir=", "init", "-q", env=_snapshot_env())
    head = before[0].decode().strip()
    if head:  # objects are copied, never shared, so the source is never written; only the history cited resolves here
        _git(target, *_SNAPSHOT_FLAGS, "fetch", "--no-tags", "--no-write-fetch-head", "--quiet",
             f"--depth={_fetch_depth(source, head)}", str(source), head,
             env={**_snapshot_env(), "GIT_ALLOW_PROTOCOL": "file"})
        _git(target, "update-ref", "HEAD", head, env=_snapshot_env())
    path = target / _CONFIG
    if owner_config is not None:
        config = validate_config(json.loads(owner_config))
        private_directory(target / ".mentat")
        checks = "Mentat state .mentat/workspace.json"
    elif os.path.lexists(path):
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
    _overlay(target, overlay or {})
    _git(target, *_SNAPSHOT_FLAGS, "add", "-A", "-f", env=_snapshot_env())
    _git(target, *_SNAPSHOT_FLAGS, "commit", "-q", "--no-verify", "--allow-empty",
         "-m", "Snapshot for local Mentat analysis", env=_snapshot_env())
    base = _git(target, "rev-parse", "HEAD", env=_snapshot_env()).decode().strip()
    return {"base": base, "checks": checks, "gaps": gaps, "files": files, "bytes": size,
            "head": before[0].decode().strip(), "uncommitted": bool(before[1])}


def _scope_inputs(source: Path, checkout: Path, snapshot: dict) -> tuple[list[str], list[list[str]]]:
    """Use only regular committed source files that survived snapshot capture."""
    if snapshot["uncommitted"]:
        raise ValueError("a scoped Audit requires a clean committed source checkout")
    listing = _git(source, "ls-tree", "-r", "-z", snapshot["head"], env=gitio.git_env())
    paths = []
    for entry in listing.split(b"\0"):
        if not entry:
            continue
        metadata, raw_path = entry.split(b"\t", 1)
        mode = metadata.split(b" ", 1)[0]
        if mode not in (b"100644", b"100755"):
            continue
        name = os.fsdecode(raw_path)
        path = checkout / name
        if not _symlinked_parent(checkout, name) and not path.is_symlink() and path.is_file():
            paths.append(name)
    config = validate_config(json.loads((checkout / _CONFIG).read_text()))
    commands = []
    seen = set()
    for argv in [*config["local_checks"], *config["worker_checks"]]:
        key = tuple(argv)
        if key not in seen:
            seen.add(key)
            commands.append(argv)
    return paths, commands


# shortcut: the Responses request sets no max_output_tokens, so no call has a bound here and a call costing more than
# this overshoots the cap; upgrade by bounding the output in autonomy_responses and deriving this from that bound.
_RESPONSES_CALL_RESERVE_UNITS = pricing.UNITS_PER_DOLLAR // 2  # $0.50: the worst case each call holds while it is in flight
_CLAUDE_CALL_RESERVE_UNITS = pricing.claude_worst_case_units(CLAUDE_MAX_TOKENS)  # a full context and the output limit


class CostCap:
    """Meters each agent call against the dollar cap on Claude and Responses, or counts its tokens on Codex, which has no cap.
    An in-flight call holds a reservation, so settled spend plus reservations never exceeds the cap. Any stop is
    reported by its reason."""

    def __init__(self, agent: ClaudeAgent | ResponsesAgent | CodexAgent, cap: float | None, stop: Callable[[], object],
                 stopping: Callable[[], bool], backend: str = "claude") -> None:
        self._agent, self._stop, self._stopping, self.backend = agent, stop, stopping, backend
        self._codex = backend == "codex"
        self._cap = None if self._codex else cap
        self._cap_units = None if self._codex else Fraction(str(cap)) * pricing.UNITS_PER_DOLLAR
        self._idle = threading.Condition()
        self._spent_units = 0  # billing units on Responses; total tokens on Codex
        if self._cap_units is None:
            self._reserve_units = 0  # held per in-flight call: none on Codex
        elif backend == "claude":  # never clamped: the claude cap floor admits the worst case
            self._reserve_units = _CLAUDE_CALL_RESERVE_UNITS
        else:
            self._reserve_units = min(_RESPONSES_CALL_RESERVE_UNITS, self._cap_units)
        self._reserved_units = 0  # the reservations of in-flight calls, released when they settle
        self.calls = 0
        self.succeeded = 0
        self.failed = 0
        self.cancelled = 0  # calls cut short by a stop that this run requested
        self.unmetered = 0
        self.unmetered_reason: str | None = None
        self.reserve_settled_calls = 0  # calls settled at the reserve because their usage was unknown
        self.reserve_settled_units = 0  # the part of spent that those calls account for
        self.in_flight = 0
        self.first_error: str | None = None
        self.reason: str | None = None  # why new calls stop
        self.capped = False  # True only when the cost cap is spent
        self.plan_limited = False  # True when a Codex call hit the ChatGPT plan limit

    def _exhausted(self) -> bool:
        """Whether the dollar cap is spent; Codex has no cap. Called with the lock held."""
        return self._cap_units is not None and self._spent_units >= self._cap_units

    def _refused(self, error: str) -> dict:
        return {"status": "failed", "error": error, "events": [], "session_id": None,
                "model": CLAUDE_MODEL if self.backend == "claude" else MODEL, "backend": self.backend}

    def _fits(self) -> bool:
        """Whether a call's reservation fits under the cap beside settled spend and the other in-flight reservations."""
        return self._cap_units is None or self._spent_units + self._reserved_units + self._reserve_units <= self._cap_units

    def run(self, repo: Path, job: dict, output_dir: Path, *, timeout_seconds: int) -> dict:
        with self._idle:
            # A call starts only when its reservation fits. Waiting for in-flight calls to settle can make room for it.
            self._idle.wait_for(lambda: self.reason is not None or self._fits() or self.in_flight == 0)
            halted = self.reason is None and not self._fits()  # nothing in flight can free room: the cap stops the session
            if halted:
                self.reason, self.capped = "cost cap reached", True
            refusal = self.reason
            if refusal is None:
                self.calls += 1
                self.in_flight += 1
                self._reserved_units += self._reserve_units
        if halted:
            self._stop()
        if refusal is not None:
            return self._refused(refusal)
        try:
            result = self._agent.run(repo, job, output_dir, timeout_seconds=timeout_seconds)
        except Exception:
            self._settle(0, "agent call raised", None)
            raise
        unknown = bool(result.get("usage_unknown"))
        if unknown:  # billed but unreadable: settles at the worst case, so the cap still holds
            cost = self._reserve_units
            # A call cut short by our own stop ends the run as that stop; it is not an unmetered call.
            cancelled = result.get("cancelled") is True and self._stopping()
            reason = None if cancelled else "usage unknown"
        else:
            try:
                cost, reason = (_tokens(result) if self._codex else _billed(result, self.backend)), None
            except ValueError:
                cost, reason = 0, "usage not reported"
        self._settle(cost, reason, result, unknown=unknown)
        if reason is not None:
            return self._refused(reason)
        if self._codex and result.get("status") != "succeeded":  # the coordinator stores this error as a finding
            return {**result, "error": _shown(result.get("error", ""))}
        return result

    def _settle(self, cost: int | Fraction, reason: str | None, result: dict | None, *, unknown: bool = False) -> None:
        with self._idle:
            self.in_flight -= 1
            self._reserved_units -= self._reserve_units
            self._spent_units += cost
            if unknown:
                self.reserve_settled_calls += 1
                self.reserve_settled_units += cost
            cancelled = (reason is None and result is not None and result.get("cancelled") is True
                         and self._stopping())
            if cancelled:
                self.cancelled += 1
            elif reason is not None or result is None or result.get("status") != "succeeded":
                self.failed += 1
                if self.first_error is None:
                    error = " ".join(str((result or {}).get("error") or reason or "model call failed").split())
                    self.first_error = _shown(error) if self._codex else error
            else:
                self.succeeded += 1
            if reason is not None:
                self.unmetered += 1
                self.unmetered_reason = self.unmetered_reason or reason
            limited = (self._codex and reason is None and not cancelled and result is not None
                       and result.get("status") != "succeeded"
                       and _PLAN_LIMIT_TEXT.search(str(result.get("error") or "")) is not None)
            self.plan_limited = self.plan_limited or limited
            newly_stopped = False
            stop = reason or (_PLAN_LIMIT if limited else None) or ("cost cap reached" if self._exhausted() else None)
            if self.reason is None and stop is not None:
                self.reason = stop
                self.capped = stop == "cost cap reached"
                newly_stopped = True
            self._idle.notify_all()
        if newly_stopped:
            self._stop()

    def mapping_share_spent(self) -> bool:
        """Whether settled spend has reached half the cap, the share the coordinator reserves for checks and verification.
        Codex has no cap, so with no cap only the session-time share limits mapping."""
        with self._idle:
            return self._cap_units is not None and self._spent_units * 2 >= self._cap_units

    def drain(self, seconds: float) -> None:
        """Wait up to seconds for in-flight calls, so that their spend is counted."""
        with self._idle:
            self._idle.wait_for(lambda: self.in_flight == 0, timeout=seconds)

    def cancel_all(self) -> None:
        self._stop()  # the stop is recorded first, so a call cut by this cancel is not judged a model failure
        self._agent.cancel_all()

    def report(self) -> dict:
        with self._idle:
            counts = {"calls": self.calls, "unmetered": self.unmetered, "cancelled": self.cancelled,
                      "failed": self.failed, "in_flight": self.in_flight, "capped": self.capped, "reason": self.reason}
            if self._codex:
                return {"cap": None, "tokens": self._spent_units, **counts}
            # spent from calls whose usage was unknown, settled at the reserve rather than their real cost
            settled = {"calls": self.reserve_settled_calls, "dollars": round(self.reserve_settled_units / pricing.UNITS_PER_DOLLAR, 6)}
            return {"cap": self._cap, "spent": round(self._spent_units / pricing.UNITS_PER_DOLLAR, 6), "tokens": None,
                    "reserve_settled": settled, **counts}


def _tokens(result: dict) -> int:
    """Tokens of a succeeded Codex call, summed over its turn.completed events; a call without usage raises ValueError."""
    if result.get("status") != "succeeded":
        return 0  # a failed Codex call reports no usage
    usages = [event.get("usage") for event in result.get("events", []) if event.get("type") == "turn.completed"]
    if not usages:
        raise ValueError("usage is missing or malformed")
    return sum(pricing.tokens(usage) for usage in usages)


def _billed(result: dict, backend: str) -> int:
    """Cost in billing units, priced at the backend's rates; a succeeded call without usage raises ValueError."""
    price = pricing.claude_units if backend == "claude" else pricing.units
    usages = [event.get("usage") for event in result.get("events", [])]
    if result.get("usage") is not None:  # a billed response whose call failed afterwards
        usages.append(result["usage"])
    return sum(price(usage) for usage in usages)


def exit_stop(reason: str | None) -> str | None:
    """The audit exit.stop value for a cost.json reason; None when the meter stopped nothing. Exit 130 is always an
    interrupt, and exit 3 with no reason is the time limit."""
    if reason is None:
        return None
    if reason == _PLAN_LIMIT:
        return "plan limit"
    return "cost cap" if reason == "cost cap reached" else "failed"


def _partial_line(meter: CostCap) -> str | None:
    if meter.succeeded and meter.failed:
        return f"mentat: {meter.failed} of {meter.calls} model calls failed; first error: {meter.first_error}"
    return None


def _runner_lost() -> bool:
    # shortcut: the runner is probed at most twice, after a blocked session, so a runner lost and restored mid-session is not seen, and a second probe that fails for a transient reason reads as a loss; upgrade when the worker reports runner loss per job.
    for _ in range(2):  # a failed probe is probed again, as colima.start does, before the runner is called lost
        try:
            runner_unshared()
            return False
        except RunnerError:
            pass
    return True


def _verdict(session: str, meter: CostCap, *, interrupted: bool, timed_out: bool) -> tuple[int, str | None]:
    if interrupted:
        return 130, None
    if meter.unmetered:
        return 2, (f"mentat: {meter.unmetered} model call(s) could not be metered "
                   f"({meter.unmetered_reason}); spend may be understated")
    if meter.plan_limited:
        return 3, None
    if meter.failed and not meter.succeeded:
        return 2, f"mentat: no model call succeeded; first error: {meter.first_error}"
    if meter.capped or timed_out:
        return 3, None
    return (0 if session in {"completed", "blocked"} else 2), None


def _retention_settled(store: Store, coordinator: Coordinator, session_id: str, *, audit: bool = False) -> bool:
    """Only a settled session with no remaining work may be pruned.

    A local session that is not completed keeps its snapshot so it can be resumed. An audit is never resumed (each audit
    is a new session whose results live in its run directory), so once no worker can still be running it settles,
    whatever its session status and whatever jobs, transitions or feedback it left unfinished.
    """
    try:
        if os.path.lexists(store.path.with_suffix(".termination-unconfirmed")):
            return False
        if not coordinator.wait_idle(0):
            return False
        if audit:
            return True
        current = store.snapshot(session_id)
        return (current["session"]["status"] == "completed"
                and not any(job["status"] in {"queued", "running"} for job in current["jobs"])
                and not store.pending_transitions(session_id)
                and not store.pending_feedback(session_id, limit=1))
    except Exception:
        # Unreadable state cannot prove that the workspace is safe to remove.
        return False


def _working_config(toplevel: Path, owner_config: bytes | None = None) -> dict:
    """The workspace config the snapshot will copy: the owner's when given, else the working tree's, read before any copy."""
    if owner_config is not None:
        return validate_config(json.loads(owner_config))
    path = toplevel / _CONFIG
    if not os.path.lexists(path):
        return default_config(toplevel)
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"{_CONFIG} must be a regular file")
    return validate_config(json.loads(path.read_text()))


class Progress(Protocol):
    """Where a run is, for a caller that records it. Its calls never change the run."""

    def phase(self, name: str) -> None: ...

    def attach(self, store: Store, meter: CostCap) -> None: ...


def _analyze(state: Path, cost_cap: float | None, seconds: int, open_report: bool, keep_snapshot: bool = False,
             backend: str = "claude", audit_scope: Path | None = None,
             run_id: str | None = None, progress: Progress | None = None, owner: OwnerContext | None = None,
             repair_paths: tuple[str, ...] = ()) -> int:
    if progress is not None:
        progress.phase("preflight")
    toplevel = _toplevel()
    root = state.expanduser().resolve()
    if root.is_relative_to(toplevel) or any(
        ancestor.exists() and os.path.samefile(ancestor, toplevel) for ancestor in (root, *root.parents)
    ):
        raise ValueError(f"--state must be outside the repository; choose a directory outside {toplevel}")
    if run_id is not None and _RUN_ID.fullmatch(run_id) is None:
        raise ValueError("run_id must be 1 to 128 letters, digits, '.', '_', '~' or '-', starting with a letter or digit")
    if repair_paths and (owner is not None or audit_scope is not None):
        raise ValueError("--repair-path applies to a local analysis, not an audit; audits are read-only")
    if backend == "codex":  # the one check before the snapshot; the API key is neither read nor required
        try:
            codex_ready()
        except RuntimeError as exc:  # our own one-line message; _describe shows other errors by class only
            raise ValueError(str(exc)) from exc
        typer.echo("Using Codex CLI with ChatGPT sign-in")
    elif backend == "claude":  # the one check before the snapshot; the ant sign-in is the only credential
        if not claude_status()["signedIn"]:
            raise ValueError("Sign in to Claude: run `ant auth login`")
        typer.echo("Using Claude API with ant sign-in")
    else:
        typer.echo(_auth_line())
    # Before the snapshot, so a missing runner or image spends nothing on model calls. RunnerError is a ValueError.
    owner_config = None if owner is None else owner.config
    runner_ready(_working_config(toplevel, owner_config))
    project = hashlib.sha256(str(toplevel).encode()).hexdigest()[:16]
    request_id = run_id or f"local-{datetime.now(UTC):%Y%m%dT%H%M%SZ}-{secrets.token_hex(3)}"
    root.parent.mkdir(parents=True, exist_ok=True)
    cache = _private_tree(root, "local", project)
    with local_retention.locked(cache):
        if os.path.lexists(cache / "runs" / request_id):  # the failure cleanup below would remove its evidence
            raise ValueError("a run directory with this run_id already exists")
        run = local_retention.admit(cache, request_id, keep=keep_snapshot, toplevel=toplevel)
    try:
        if progress is not None:
            progress.phase("snapshot")
        repo = private_directory(run / "repo")
        store = private_store(run / "state", repo)
        snapshot = _snapshot(toplevel, repo, seconds, None if owner is None else owner.overlay, owner_config)
        local_retention.size(repo)  # refuse an oversized staged repository before any model calls
        scope = None
        if audit_scope is not None:
            from .audit_scope import load_scope

            paths, commands = _scope_inputs(toplevel, repo, snapshot)
            scope = load_scope(audit_scope, source=snapshot["head"], paths=paths, commands=commands)
            sources = sorted({item.source for item in scope.obligations})
            approved = dict(gitio.read_files(toplevel, snapshot["head"], sources))
            captured = dict(gitio.read_files(repo, snapshot["base"], sources))
            if any(not isinstance(approved.get(path), bytes) or approved[path] != captured.get(path) for path in sources):
                raise ValueError("approved obligation source differs from the pinned Git revision")
            if scope.notes_path is not None:
                target = repo
                parts = scope.notes_path.split("/")
                for index, part in enumerate(parts):
                    target = target / part
                    try:
                        mode = target.lstat().st_mode
                    except FileNotFoundError:
                        break
                    if not (stat.S_ISDIR(mode) if index < len(parts) - 1 else stat.S_ISREG(mode)):
                        raise ValueError("Audit notes_path must have real directories and a regular file")
            fd = os.open(run / "audit-scope.json", os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
            with os.fdopen(fd, "wb") as stream:
                stream.write(scope.document)
                stream.flush()
                os.fsync(stream.fileno())
    except BaseException:
        with local_retention.locked(cache):
            shutil.rmtree(run)
        raise
    typer.echo(f"Analyzing {snapshot['files']} files, {snapshot['bytes']} bytes, from the working tree")
    identity = {"base": snapshot["base"], "request_id": request_id, "repair_paths": repair_paths}
    agent = CodexAgent() if backend == "codex" else ClaudeAgent("high") if backend == "claude" else ResponsesAgent()
    meter = CostCap(agent, cost_cap, lambda: coordinator.stop.set(), lambda: coordinator.stop.is_set(), backend)
    timed_out = threading.Event()
    interrupted = threading.Event()
    done = threading.Event()
    # Defaults for a report written before the intent answers are read; the try block below fills them in.
    gaps = [("check_discovery" if gap == NO_CHECKS else "snapshot", gap) for gap in snapshot["gaps"]]
    answers: dict[str, tuple[str, str]] = {}
    messages: dict[str, str] = {}
    retained_questions: list[dict] = []
    hosts = (toplevel, root, run, repo, Path.home())
    composition_written = False

    def write_report(stop: str | None) -> tuple[bool, bool]:
        nonlocal composition_written
        if progress is not None:
            progress.phase("report")
        limit = [("spend", "ChatGPT plan usage or rate limit reached; no further model calls were made")] if meter.plan_limited else []
        with local_retention.locked(cache):
            written = _write_report(toplevel=toplevel, cache=cache, run=run, repo=repo, store=store, base=snapshot["base"],
                                    head=snapshot["head"], uncommitted=snapshot["uncommitted"],
                                    meter=meter, stop=stop, gaps=[*gaps, *limit], answers=answers, messages=messages,
                                    hosts=hosts, retained_questions=retained_questions, backend=backend,
                                    model=CLAUDE_MODEL if backend == "claude" else MODEL)
            if scope is not None:
                try:
                    from .audit_scope import write_composition

                    session_id = None
                    raw = {}
                    try:
                        session_id = store.trial_session_id()
                        if session_id is not None:
                            raw = store.integration_snapshot(session_id)
                    except Exception:  # an unavailable ledger cannot establish a composition result
                        pass
                    write_composition(run / "composition.json", scope, snapshot=raw,
                                      base=snapshot["base"], session_id=session_id, repo=repo)
                    composition_written = True
                except Exception as exc:
                    typer.echo(f"mentat: composition evidence not written: {_describe(exc)}", err=True)
            return written

    def expire() -> None:
        timed_out.set()
        coordinator.stop.set()

    def interrupt(signum: int, frame: object) -> None:
        if interrupted.is_set():  # a second Ctrl-C restores the previous handler and aborts
            signal.signal(signal.SIGINT, previous)
            raise KeyboardInterrupt
        interrupted.set()
        coordinator.stop.set()

    try:
        last, previous_gaps = local_report.previous(cache)  # read before this run's report replaces it
        if owner is None:
            answers, messages, intent_gaps = local_report.owner_answers(toplevel, last)
        else:  # an audit's answers are Mentat's journal entries; intent.md is not read
            answers, messages, intent_gaps = local_report.journal_answers(owner.answers)
        retained_questions = list({q["id"]: q for q in (last or {}).get("questions", [])
                                   if isinstance(q, dict) and isinstance(q.get("id"), str)
                                   and isinstance(q.get("question"), str) and q["id"] in answers}.values())
        gaps = [*gaps, *previous_gaps, *intent_gaps]
        pin_local_trial_policy(store, repo, identity, trust_configured_checks=True)
        coordinator = Coordinator(repo, store, meter, DockerWorker(), GitHub(), local_trial=identity,
                                  mapping_share_spent=meter.mapping_share_spent, audit_scope=scope,
                                  owner_feedback=None if owner is None else owner.feedback)
        if progress is not None:
            progress.phase("session")
            progress.attach(store, meter)
        timer = threading.Timer(seconds, expire)
        previous = signal.signal(signal.SIGINT, interrupt)
        timer.start()
        feedback = _deliver(coordinator, messages, done) if messages else None
        try:
            result = coordinator.run()
            finished = coordinator.clock()  # the time limit is judged when the run ended, not after the drain
        finally:
            timer.cancel()
            signal.signal(signal.SIGINT, previous)
            done.set()
            if feedback is not None:
                feedback.join()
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
        code, message = _verdict(session["status"], meter, interrupted=interrupted.is_set(), timed_out=timed)
        if code == 0 and session["status"] == "blocked" and _runner_lost():
            code, message = 2, "mentat: the runner became unavailable; run again"  # a failed audit, not a Run Again slot
    except BaseException as exc:  # every exit after the snapshot leaves a report; the exception still propagates
        write_report("interrupted" if isinstance(exc, KeyboardInterrupt) else f"unexpected error ({type(exc).__name__})")
        raise
    wrote, page = write_report(_stop_reason(code, session["status"], meter, interrupted=interrupted.is_set(),
                                            timed_out=timed))
    if scope is not None and not composition_written and code == 0:
        code = 2
    # An audit is never resumed, so it settles on any exit code; a local run settles only when it completed.
    if wrote and (code == 0 or scope is not None) and not meter.report()["in_flight"]:
        with local_retention.locked(cache):
            if _retention_settled(store, coordinator, session["id"], audit=scope is not None):
                local_retention.complete(run, snapshot["base"])
    typer.echo(f"Session {status}")
    typer.echo(f"{len(result['requirements'])} requirements; {len(result['claims'])} claims; "
               f"{len(result['jobs'])} jobs")
    if backend == "codex":
        typer.echo(f"Used {report['tokens']} tokens")
    else:
        typer.echo(f"Spent ${report['spent']:.2f} of ${cost_cap:.2f} cap")
    if report["reason"]:
        typer.echo(f"Stopped: {report['reason']}")
    typer.echo(f"Checks: {snapshot['checks']}")
    if repair_paths:
        typer.echo(f"Repair paths: {', '.join(repair_paths)}")
        typer.echo("Read-only audit checks and audit defect reproduction do not run in repair mode.")
    for gap in snapshot["gaps"]:
        typer.echo(f"Gap: {gap}")
    typer.echo(f"State: {run}")
    if composition_written:
        typer.echo(f"Composition evidence: {run / 'composition.json'}")
        typer.echo(f"Audit scope: {run / 'audit-scope.json'}")
    if wrote:
        typer.echo("Report: .mentat/report.json")
    if page:
        typer.echo("Report: .mentat/report.html")
        if open_report and sys.stdout.isatty():
            _open_report(toplevel / ".mentat" / "report.html")
    partial = _partial_line(meter)
    if partial:
        typer.echo(partial, err=True)
    if meter.cancelled:
        typer.echo(f"mentat: {meter.cancelled} in-flight model call(s) were cut short; "
                   "their spend may not be counted", err=True)
    if message:
        typer.echo(message, err=True)
    return code


def _open_report(path: Path) -> None:
    """Launch the platform opener without waiting for it, so no text browser can hold the terminal."""
    if sys.platform == "darwin":
        opener = "open"
    elif (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")) and shutil.which("xdg-open"):
        opener = "xdg-open"
    else:
        return
    try:
        subprocess.Popen([opener, str(path)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL, start_new_session=True)
    except OSError:
        typer.echo("mentat: could not open .mentat/report.html in a browser", err=True)


def _stop_reason(code: int, session: str, meter: CostCap, *, interrupted: bool, timed_out: bool) -> str | None:
    """Why the run did not finish cleanly, as fixed words; None when it did."""
    if code == 0:
        return None
    if interrupted:
        return "interrupted"
    if timed_out:
        return "time limit reached"
    if meter.reason:
        return meter.reason
    return "no model call succeeded" if meter.failed and not meter.succeeded else f"session {session}"


def _deliver(coordinator: Coordinator, messages: dict[str, str], done: threading.Event) -> threading.Thread:
    """Send each owner answer as feedback once the session exists; done ends the wait and the sending."""
    def send() -> None:
        while coordinator.session_id is None and not done.is_set():
            done.wait(0.05)
        for message in messages.values():
            if coordinator.session_id is None or done.is_set():
                return
            try:
                coordinator.control("feedback", {"message": message})
            except Exception:  # not recorded; the report gaps it as not delivered
                continue

    thread = threading.Thread(target=send, daemon=True)
    thread.start()
    return thread


def _write_report(*, toplevel: Path, cache: Path, run: Path, repo: Path, store: Store, base: str, meter: CostCap,
                  stop: str | None, gaps: list[tuple[str, str]], answers: dict[str, tuple[str, str]],
                  messages: dict[str, str], hosts: tuple[Path, ...], head: str, uncommitted: bool,
                  retained_questions: list[dict], backend: str, model: str) -> tuple[bool, bool]:
    """Write this run's report; returns (report.json written, report.html written). A failure prints one warning
    and never changes the exit code."""
    try:
        raw = projection = None
        try:
            session = store.trial_session_id()
            raw = store.integration_snapshot(session) if session is not None else None
            projection = project(raw, store_path=store.path) if raw is not None else None
        except Exception:  # any failure leaves a partial report, with the reason in stop
            stop = stop or "projection unavailable"
        report = local_report.build(
            raw, projection, toplevel=toplevel, head=head, uncommitted=uncommitted,
            checkout=repo, snapshot=base, stop=stop, cost=meter.report(), gaps=gaps, answers=answers,
            messages=messages, hosts=hosts, backend=backend, model=model)
        local_report.write(report, toplevel=toplevel, cache=cache, run=run, keep_questions=raw is None,
                           retained_questions=retained_questions)
        return True, True
    except local_report.PageError as exc:  # report.json is in place; only the page failed
        typer.echo(f"mentat: report.html not written: {exc}", err=True)
        return True, False
    except Exception as exc:
        typer.echo(f"mentat: report not written: {_describe(exc)}", err=True)
        return False, False


def _describe(exc: BaseException) -> str:
    """Our own ValueError messages; otherwise only the class (and errno text), never a path or argv."""
    if isinstance(exc, ValueError):
        return str(exc)
    if isinstance(exc, OSError) and exc.strerror:
        return f"{type(exc).__name__}: {exc.strerror}"
    return type(exc).__name__


def run(state: Path, *, cost_cap: float | None, seconds: int, open_report: bool = False, keep_snapshot: bool = False,
        backend: str = "claude", audit_scope: Path | None = None,
        run_id: str | None = None, progress: Progress | None = None, owner: OwnerContext | None = None,
        repair_paths: tuple[str, ...] = ()) -> int:
    """Analyze the current repository and return the process exit code. Codex runs have no cost cap.
    run_id names the run directory (default: a generated local-... id); progress records the phases.
    owner (audits only) replaces intent.md with the journal's answers, and adds the owner's feedback and overlay.
    repair_paths is the local trial's repair allowlist; empty (default) means read-only."""
    try:
        return _analyze(state, cost_cap, seconds, open_report, keep_snapshot=keep_snapshot,
                        backend=backend, audit_scope=audit_scope,
                        run_id=run_id, progress=progress, owner=owner, repair_paths=repair_paths)
    except _ERRORS as exc:  # a TimeoutExpired from git names its argv, so it is shown by class only
        typer.echo(f"mentat: {_describe(exc)}", err=True)
        return 2
    except KeyboardInterrupt:
        typer.echo("mentat: interrupted", err=True)
        return 130
    except Exception as exc:  # the type only: a message could echo a path or a secret
        typer.echo(f"mentat: unexpected error ({type(exc).__name__})", err=True)
        return 2
