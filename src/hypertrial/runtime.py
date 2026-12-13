"""Bounded process, Git and source-tree helpers shared by the runner, the worker and the image builds."""

import os
import re
import selectors
import signal
import subprocess
import threading
import time
from pathlib import Path, PurePosixPath
from typing import Any

from . import gitio, process

OUTPUT_LIMIT = 1_000_000


def _run(
    argv: list[str],
    *,
    cwd: Path | None = None,
    timeout: int = 30,
    env: dict[str, str] | None = None,
) -> str:
    code, out, err = process.run(argv, output_limit=OUTPUT_LIMIT, timeout=timeout, cwd=cwd, env=env)
    if code:
        raise RuntimeError(f"{argv[0]} failed ({code}): {err.decode('utf-8', 'replace')[:2000]}")
    return out.decode("utf-8", "strict")


def _check_repository_filters(repo: Path, env: dict[str, str]) -> None:
    # A repository-local clean/smudge or process filter executes host code during
    # checkout and may also run while Git inspects the working tree.
    code, out, _ = process.run(
        [
            "git",
            "--no-replace-objects",
            "-C",
            str(repo),
            "config",
            "--local",
            "--includes",
            "--name-only",
            "--get-regexp",
            r"^filter\.",
        ],
        output_limit=65536,
        timeout=15,
        env=env,
    )
    if code == 0 and out.strip():
        raise ValueError("repository-local Git filters are not allowed for autonomous work")
    if code not in (0, 1):
        raise ValueError("cannot verify repository-local Git filters")


class GitCommandError(RuntimeError):
    """A bounded Git command failed."""


def git(repo: Path, *args: str) -> str:
    """Execute bounded Git with caller Git environment and repository hooks disabled."""
    env = gitio.git_env()
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_LFS_SKIP_SMUDGE"] = "1"
    env["GIT_ALLOW_PROTOCOL"] = "ssh"
    _check_repository_filters(repo, env)
    try:
        return _run(
            [
                "git",
                "--no-replace-objects",
                "-c",
                "core.hooksPath=/dev/null",
                "-C",
                str(repo),
                *args,
            ],
            timeout=60,
            env=env,
        ).strip()
    except RuntimeError as exc:
        raise GitCommandError(str(exc)) from exc


def redact(text: str) -> str:
    """The text with the value of each secret-looking key (a token, password or API key) hidden."""
    return re.sub(
        r"(?i)(api[_-]?key|authorization|token|password)([\s:=]+)[^\s,}]+", r"\1\2[redacted]", text
    )


class CommandFailed(RuntimeError):
    def __init__(self, message: str, code: int, stdout: str, stderr: str) -> None:
        super().__init__(message)
        self.code = code
        self.stdout = stdout
        self.stderr = stderr


class Cancellable:
    """Runs child processes in their own sessions, so cancel_all can kill every one of them."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._children: set[subprocess.Popen] = set()
        self._cancelled = False

    def cancel_all(self) -> None:
        with self._lock:
            self._cancelled = True
            for child in self._children:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def _execute(
        self,
        argv: list[str],
        *,
        cwd: Path | None = None,
        timeout: int,
        stdin: Any = None,
        env: dict[str, str] | None = None,
        tail: bool = False,  # keep only the last OUTPUT_LIMIT bytes of each stream, decoded with replacement
    ) -> str:
        with self._lock:
            if self._cancelled:
                raise RuntimeError("operation cancelled")
            child = subprocess.Popen(
                argv,
                cwd=cwd,
                env=env,
                stdin=stdin or subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                start_new_session=True,
            )
            self._children.add(child)
        output: dict[Any, bytearray] = {child.stdout: bytearray(), child.stderr: bytearray()}
        deadline = time.monotonic() + timeout
        try:
            with selectors.DefaultSelector() as selector:
                for stream in output:
                    selector.register(stream, selectors.EVENT_READ)
                while selector.get_map():
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError("execution timed out")
                    for key, _ in selector.select(remaining):
                        chunk = os.read(key.fd, 65536)
                        if not chunk:
                            selector.unregister(key.fileobj)
                        else:
                            data = output[key.fileobj]
                            data.extend(chunk)
                            if len(data) > OUTPUT_LIMIT:
                                if not tail:
                                    raise RuntimeError("execution output exceeded limit")
                                if len(data) > 2 * OUTPUT_LIMIT:  # trim in bulk, not on every read
                                    del data[:-OUTPUT_LIMIT]
            if tail:
                for data in output.values():
                    del data[:-OUTPUT_LIMIT]
            code = child.wait(timeout=max(0.01, deadline - time.monotonic()))
            if code:
                stderr = output[child.stderr].decode("utf-8", "replace")[-2000:]
                detail = redact(stderr[-3000:])
                raise CommandFailed(
                    f"{argv[0]} failed ({code}): {detail}",
                    code,
                    output[child.stdout].decode("utf-8", "replace"),
                    output[child.stderr].decode("utf-8", "replace"),
                )
            return output[child.stdout].decode("utf-8", "replace" if tail else "strict")
        finally:
            try:
                with self._lock:
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    except OSError:
                        child.kill()  # macOS reports EPERM for an exited but unreaped group leader.
                    finally:
                        self._children.discard(child)
                # Reaping outside the lock: a child that will not exit must not block other calls or cancel_all.
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    pass
            finally:
                for stream in output:
                    stream.close()


def source_tree(repo: Path, rev: str) -> dict[str, tuple[int, bytes]]:
    deadline = time.monotonic() + 60
    roots = list(gitio.ls_tree(repo, rev, "-z", [], deadline))
    records = list(gitio.ls_tree(repo, rev, "-rtz", [], deadline))
    scopes = {row.split(b"\t", 1)[1] for row in roots}
    gitio.verify_listing(repo, rev, records, scopes, roots)
    return gitio.read_blobs(repo, tree_entries(records))


def _safe_relative_path(value: str) -> str:
    if (
        not value
        or len(value) > gitio.MAX_PATH
        or "\\" in value
        or any(ord(c) < 32 for c in value)
        or any(p.casefold() in ("", ".", "..", ".git") for p in value.split("/"))
        or str(PurePosixPath(value)) != value
    ):
        raise ValueError(f"unsafe relative path: {value!r}")
    return value


def _safe_git_path(raw_path: bytes) -> str:
    try:
        return _safe_relative_path(raw_path.decode("utf-8"))
    except UnicodeError as exc:
        raise ValueError("non-UTF-8 tree path") from exc


def tree_entries(records: list[bytes]) -> dict[str, tuple[int, bytes]]:
    entries = {}
    # Git lists each tree before its children and orders siblings by name.
    parents = [(b"", b"")]
    for record in records:
        meta, raw_path = record.split(b"\t", 1)
        mode, kind, oid = meta.split(b" ")
        path = _safe_git_path(raw_path)
        parent, _, name = raw_path.rpartition(b"/")
        while len(parents) > 1 and parents[-1][0] != parent:
            parents.pop()
        directory = mode == b"040000" and kind == b"tree"
        order = name + b"/" if directory else name
        if path in entries or order == parents[-1][1]:
            raise ValueError(f"duplicate Git tree path: {path}")
        if parent != parents[-1][0] or order < parents[-1][1]:
            raise ValueError(f"invalid Git tree order: {path}")
        parents[-1] = (parent, order)
        if directory:
            parents.append((raw_path, b""))
            continue
        if kind != b"blob" or mode not in (b"100644", b"100755", b"120000"):
            raise ValueError(f"unsupported Git entry: {path}")
        entries[path] = (0o120000 if mode == b"120000" else int(mode, 8) & 0o777, oid)
        if len(entries) > gitio.MAX_FILES:
            raise ValueError("too many files")
    return entries
