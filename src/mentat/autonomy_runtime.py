"""Bounded runtime adapters for autonomous work.

Adapter failures are returned as incomplete evidence, never as successful verification.
"""

import contextlib
import hashlib
import json
import os
import re
import selectors
import shutil
import signal
import stat
import subprocess
import tempfile
import threading
import time
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Any

from . import (
    autonomy_git_transaction,
    autonomy_private_merge,
    autonomy_spec_scope,
    gitio,
    process,
    project,
)
from .autonomy_state import record_digest


def _execution_sources() -> tuple[bytes, ...]:
    paths = (
        Path(__file__),
        Path(autonomy_private_merge.__file__),
        Path(autonomy_git_transaction.__file__),
        Path(autonomy_spec_scope.__file__),
        *(Path(__file__).with_name(name) for name in (
            "audit_scope.py", "autonomy_audit.py", "autonomy_audit_runtime.py",
            "autonomy_state.py", "autonomy_policy.py", "autonomy_run.py", "autonomy_projection.py",
            "autonomy.py", "autonomy_final_review.py",
            "autonomy_source_corrections.py", "autonomy_review_inputs.py", "autonomy_responses.py", "autonomy_claude.py",
            "autonomy_config.py", "autonomy_snapshot.py", "autonomy_review_composition.py", "local_command.py", "local_report.py", "local_retention.py",
            "report_html.py", "check_discovery.py", "pricing.py",
            "worker_docker.py", "runner.py", "colima.py", "image.py", "image_templates.py",
        )),
    )
    return tuple(path.read_bytes() for path in paths)


# Refuse to attest code that changed after this process imported its implementation.
_LOADED_EXECUTION_SOURCES = _execution_sources()


def _execution_digest(parts: list[bytes]) -> str:
    digest = hashlib.sha256(b"mentat-execution-identity-v1\0")
    for part in parts:
        digest.update(len(part).to_bytes(8, "big"))
        digest.update(part)
    return digest.hexdigest()


def execution_identity() -> str:
    """Fingerprint the executing worker implementation."""
    sources = _execution_sources()
    if sources != _LOADED_EXECUTION_SOURCES:
        raise ValueError("trusted execution code changed after import; restart required")
    return _execution_digest(list(sources))

OUTPUT_LIMIT = 1_000_000
_MODEL = "gpt-6.1-terra"
CODEX_VERSION = "0.174.0"
_ARRAYS = ("requirements", "claims", "findings", "verification_requests", "defects", "changes")
_ITEM_FIELDS: dict[str, dict[str, dict[str, Any]]] = {
    "requirements": {"id": {"type": "string"}, "summary": {"type": "string"}},
    "claims": {"id": {"type": "string"}, "summary": {"type": "string"}},
    "findings": {"id": {"type": "string"}, "summary": {"type": "string"}, "requirement_ids": {"type": "array", "items": {"type": "string"}}, "severity": {"type": "string"}},
    "verification_requests": {"argv": {"type": "array", "minItems": 1, "items": {"type": "string", "minLength": 1}}, "claim_ids": {"type": "array", "items": {"type": "string"}}, "method": {"type": "string"}},
    "defects": {"id": {"type": "string"}, "requirement_id": {"type": "string"}, "evidence_id": {"type": "string"}, "summary": {"type": "string"}, "location": {"type": "string"}},
    "changes": {"path": {"type": "string"}, "operation": {"type": "string", "enum": ["write", "delete", "patch_fas"]}, "content": {"type": "string"}},
}
AGENT_SCHEMA: dict[str, Any] = {
    "type": "object",
    "additionalProperties": False,
    "required": ["schema_version", "decision", "summary", *_ARRAYS],
    "properties": {
        "schema_version": {"type": "integer", "const": 1},
        "decision": {"type": "string", "enum": ["accept", "revise", "defer"]},
        "summary": {"type": "string", "minLength": 1},
        **{key: {"type": "array", "items": {"type": "object", "properties": fields, "required": list(fields), "additionalProperties": False}} for key, fields in _ITEM_FIELDS.items()},
    },
}


def _run(argv: list[str], *, cwd: Path | None = None, timeout: int = 30, env: dict[str, str] | None = None) -> str:
    code, out, err = process.run(argv, output_limit=OUTPUT_LIMIT, timeout=timeout, cwd=cwd, env=env)
    if code:
        raise RuntimeError(f"{argv[0]} failed ({code}): {err.decode('utf-8', 'replace')[:2000]}")
    return out.decode("utf-8", "strict")


def _check_repository_filters(repo: Path, env: dict[str, str]) -> None:
    # A repository-local clean/smudge or process filter executes host code during
    # checkout and may also run while Git inspects the working tree.
    code, out, _ = process.run(["git", "--no-replace-objects", "-C", str(repo), "config", "--local", "--includes", "--name-only", "--get-regexp", r"^filter\."], output_limit=65536, timeout=15, env=env)
    if code == 0 and out.strip():
        raise ValueError("repository-local Git filters are not allowed for autonomous work")
    if code not in (0, 1):
        raise ValueError("cannot verify repository-local Git filters")


class GitCommandError(RuntimeError):
    """A bounded Git command failed during autonomous work."""


def git(repo: Path, *args: str) -> str:
    """Execute bounded Git with caller Git environment and repository hooks disabled."""
    env = gitio.git_env()
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_LFS_SKIP_SMUDGE"] = "1"
    env["GIT_ALLOW_PROTOCOL"] = "ssh"
    _check_repository_filters(repo, env)
    try:
        return _run(["git", "--no-replace-objects", "-c", "core.hooksPath=/dev/null", "-C", str(repo), *args], timeout=60, env=env).strip()
    except RuntimeError as exc:
        raise GitCommandError(str(exc)) from exc


def git_paths(repo: Path, *args: str) -> list[str]:
    """Read NUL-delimited Git paths without quoting or trimming filename bytes."""
    env = gitio.git_env()
    env.update(
        {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_LFS_SKIP_SMUDGE": "1"}
    )
    _check_repository_filters(repo, env)
    code, raw, _ = process.run(
        ["git", "--no-replace-objects", "-c", "core.hooksPath=/dev/null", "-C", str(repo), *args],
        env=env,
        output_limit=1_000_000,
        timeout=60,
        stderr=False,
    )
    if code:
        raise ValueError("unable to enumerate Git paths")
    return [path.decode("utf-8", "strict") for path in raw.split(b"\0") if path]


def identity(repo: Path) -> dict:
    root = Path(git(repo, "rev-parse", "--show-toplevel")).resolve()
    return {"repo": str(root), "head": git(root, "rev-parse", "--verify", "HEAD^{commit}"),
            "base": git(root, "rev-parse", "--verify", "refs/remotes/origin/main^{commit}"),
            "tree": git(root, "rev-parse", "--verify", "HEAD^{tree}"),
            "dirty": bool(git(root, "status", "--porcelain=v1", "--untracked-files=all"))}


def _gh(repo: Path, *args: str) -> str:
    return _run(["gh", *args], cwd=repo, timeout=60)


def gh(repo: Path, *args: str) -> str:
    """Run a bounded GitHub CLI command for other autonomy modules."""
    return _gh(repo, *args)


def diagnostics(repo: Path, backend: str = "responses") -> dict:
    """Report the selected agent backend and its prerequisites; no network calls."""
    result: dict[str, Any] = {"backend": backend,
                              "gh": {"available": bool(shutil.which("gh"))}}
    if backend == "responses":
        from .keychain import OPENAI, status

        result["responses"] = {"model": _MODEL, "reasoning_effort": "high", "api_key": status(OPENAI)}
    else:
        result["codex"] = {"required": CODEX_VERSION, "available": bool(shutil.which("codex")), "model": _MODEL, "reasoning_effort": "high"}
        if result["codex"]["available"]:
            try:
                result["codex"]["version"] = _run(["codex", "--version"], timeout=10, env=_codex_env()).strip()
                result["codex"]["model_verified"] = False
            except (OSError, RuntimeError, TimeoutError) as exc:
                result["codex"]["error"] = str(exc)
            try:
                result["codex"]["login"] = _codex_login_mode(_codex_env())
            except (OSError, RuntimeError, TimeoutError) as exc:
                result["codex"]["login_error"] = str(exc)
    if result["gh"]["available"]:
        try:
            _gh(repo, "auth", "status")
            name = json.loads(_gh(repo, "repo", "view", "--json", "nameWithOwner"))["nameWithOwner"]
            protection = json.loads(_gh(repo, "api", f"repos/{name}/branches/main/protection"))
            result["gh"].update({"authenticated": True, "repo": name, "protection_visible": True,
                                  "strict": protection.get("required_status_checks", {}).get("strict") is True,
                                  "enforce_admins": protection.get("enforce_admins", {}).get("enabled") is True})
        except (OSError, RuntimeError, TimeoutError, ValueError, KeyError, TypeError) as exc:
            result["gh"].update({"protection_visible": False, "error": str(exc)})
    return result


def _validate_result(value: Any) -> dict:
    if not isinstance(value, dict) or set(value) != set(AGENT_SCHEMA["required"]):
        raise ValueError("invalid structured agent response fields")
    if type(value["schema_version"]) is not int or value["schema_version"] != 1:
        raise ValueError("invalid agent schema version")
    if value["decision"] not in ("accept", "revise", "defer") or not isinstance(value["summary"], str) or not value["summary"].strip():
        raise ValueError("invalid agent decision or summary")
    for key in _ARRAYS:
        if not isinstance(value[key], list):
            raise ValueError(f"invalid agent {key}")
        for item in value[key]:
            fields = _ITEM_FIELDS[key]
            if not isinstance(item, dict) or set(item) != set(fields):
                raise ValueError(f"invalid agent {key} fields")
            for field, spec in fields.items():
                part = item[field]
                if spec["type"] == "string" and not isinstance(part, str):
                    raise ValueError(f"invalid agent {key} field {field}")
                if spec["type"] == "array" and (not isinstance(part, list) or not all(isinstance(x, str) for x in part)):
                    raise ValueError(f"invalid agent {key} field {field}")
    for request in value["verification_requests"]:
        if not request["argv"] or any(not arg or "\0" in arg for arg in request["argv"]):
            raise ValueError("invalid agent verification_requests field argv")
    changes = value["changes"]
    if len(changes) > 128 or sum(len(item["content"].encode("utf-8")) for item in changes) > 300_000:
        raise ValueError("agent changes exceed limits")
    if any(item["operation"] not in {"write", "delete", "patch_fas"} or (item["operation"] == "delete" and item["content"]) for item in changes):
        raise ValueError("invalid file change operation")
    return value


def _strict_json(data: str | bytes) -> Any:
    def pairs(items: list[tuple[str, Any]]) -> dict:
        result: dict[str, Any] = {}
        for key, value in items:
            if key in result:
                raise ValueError("duplicate JSON key")
            result[key] = value
        return result

    def invalid_constant(value: str) -> None:
        raise ValueError(f"invalid JSON constant: {value}")

    try:
        return json.loads(data, object_pairs_hook=pairs, parse_constant=invalid_constant)
    except (UnicodeError, RecursionError) as exc:
        raise ValueError("invalid JSON") from exc


def _fas_key(collection: str, record: Any) -> str:
    if not isinstance(record, dict):
        raise ValueError("invalid FAS record")
    key = record.get("path" if collection == "surfaces" else "id")
    if not isinstance(key, str):
        raise ValueError("invalid FAS record key")
    if collection == "surfaces":
        project.safe_relative_path(key)
    else:
        try:
            uuid.UUID(key)
        except ValueError as exc:
            raise ValueError("invalid FAS record UUID") from exc
    return key


def _patch_fas(raw: bytes, content: str) -> str:
    if len(raw) > 1_000_000:
        raise ValueError("FAS base exceeds size limit")
    base = _strict_json(raw)
    patch = _strict_json(content)
    collections = ("requirements", "claims", "surfaces")
    if (not isinstance(base, dict) or set(base) != {"schema_version", *collections}
            or type(base["schema_version"]) is not int or base["schema_version"] != 1):
        raise ValueError("invalid FAS base")
    indexes: dict[str, dict[str, int]] = {}
    ids: set[str] = set()
    for collection in collections:
        records = base[collection]
        if not isinstance(records, list) or len(records) > 4096:
            raise ValueError("invalid FAS base inventory")
        indexes[collection] = {}
        for i, record in enumerate(records):
            key = _fas_key(collection, record)
            if key in indexes[collection] or (collection != "surfaces" and key in ids):
                raise ValueError("duplicate FAS base record")
            indexes[collection][key] = i
            if collection != "surfaces":
                ids.add(key)
    if (not isinstance(patch, dict) or set(patch) != {"schema_version", "expected_sha256", "edits"}
            or type(patch["schema_version"]) is not int or patch["schema_version"] != 1
            or not isinstance(patch["expected_sha256"], str)
            or patch["expected_sha256"] != hashlib.sha256(raw).hexdigest()
            or not isinstance(patch["edits"], list) or not 1 <= len(patch["edits"]) <= 128):
        raise ValueError("invalid or stale FAS patch")
    seen: set[tuple[str, str]] = set()
    for edit in patch["edits"]:
        if not isinstance(edit, dict) or set(edit) != {"collection", "key", "expected_digest", "record"}:
            raise ValueError("invalid FAS edit")
        collection = edit["collection"]
        key = edit["key"]
        if (not isinstance(collection, str) or collection not in collections
                or not isinstance(key, str) or _fas_key(collection, edit["record"]) != key
                or (collection, key) in seen):
            raise ValueError("invalid or duplicate FAS edit")
        seen.add((collection, key))
        index = indexes[collection].get(key)
        expected = edit["expected_digest"]
        if index is None:
            if expected is not None or (collection != "surfaces" and key in ids):
                raise ValueError("FAS insertion conflicts with existing record")
            base[collection].append(edit["record"])
            if collection != "surfaces":
                ids.add(key)
        else:
            if not isinstance(expected, str) or expected != record_digest(base[collection][index]):
                raise ValueError("stale FAS record")
            base[collection][index] = edit["record"]
    try:
        return json.dumps(base, indent=2, ensure_ascii=True, allow_nan=False) + "\n"
    except (ValueError, TypeError, RecursionError) as exc:
        raise ValueError("invalid FAS result") from exc


def apply_changes(repo: Path, changes: list[dict], *, kind: str, protected_paths: set[str] | None = None) -> list[str]:
    """Apply bounded model-proposed text files within an already pinned worktree.

    The caller must check the worktree identity, HEAD, and active session before
    invoking this function, and pass its immutable verification paths.
    """
    if not isinstance(changes, list) or len(changes) > 128:
        raise ValueError("invalid file changes")
    if kind not in {"generate_spec", "generate_verification", "investigate_defect"}:
        raise ValueError("job cannot modify files")
    protected = {p.casefold() for p in (protected_paths or set())}
    paths: set[str] = set()
    total = 0
    for change in changes:
        if not isinstance(change, dict) or set(change) != {"path", "operation", "content"} or not all(isinstance(change[k], str) for k in change):
            raise ValueError("invalid file change")
        path = project.safe_relative_path(change["path"])
        lower = path.casefold()
        parts = lower.split("/")
        if any(part in {".git", ".agents", ".codex"} for part in parts):
            raise ValueError("prohibited file path")
        if lower in paths or any(lower.startswith(p + "/") or p.startswith(lower + "/") for p in paths):
            raise ValueError("duplicate or conflicting file paths")
        paths.add(lower)
        if kind == "generate_spec":
            allowed = lower == ".mentat/fas.json" or lower.startswith("openspec/specs/")
        elif kind == "generate_verification":
            allowed = lower.startswith((".mentat/verification/", "verification/"))
        else:
            allowed = not (lower.startswith(("openspec/", ".mentat/", "verification/", "scripts/", ".github/")) or lower in {"agents.md", "contributing.md", "pyproject.toml", "uv.lock", "makefile", "package.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "tox.ini", "pytest.ini", "setup.cfg", "setup.py", "verify.py"} or parts[-1].startswith(("requirements", "conftest")))
        if not allowed or lower in protected or any(lower.startswith(p + "/") for p in protected):
            raise ValueError("file outside permitted job scope")
        if (change["operation"] not in {"write", "delete", "patch_fas"}
                or (change["operation"] == "delete" and change["content"])
                or (change["operation"] == "patch_fas" and (kind != "generate_spec" or path != ".mentat/fas.json"))):
            raise ValueError("invalid file change operation")
        total += len(change["content"].encode("utf-8"))
    if total > 300_000:
        raise ValueError("file changes exceed size limit")

    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    root_fd = os.open(repo, flags)
    def parent_fd(parts: list[str], *, create: bool) -> int | None:
        fd = os.dup(root_fd)
        try:
            for part in parts:
                try:
                    child = os.open(part, flags, dir_fd=fd)
                except FileNotFoundError:
                    if not create:
                        os.close(fd)
                        return None
                    os.mkdir(part, 0o755, dir_fd=fd)
                    child = os.open(part, flags, dir_fd=fd)
                os.close(fd)
                fd = child
            return fd
        except BaseException:
            os.close(fd)
            raise
    try:
        # Validate all existing targets and materialize patches before modifying anything.
        materialized = [dict(change) for change in changes]
        for change in materialized:
            parts = change["path"].split("/")
            fd = parent_fd(parts[:-1], create=False)
            if fd is None:
                if change["operation"] in {"delete", "patch_fas"}:
                    raise ValueError("cannot modify missing file")
                continue
            try:
                try:
                    info = os.stat(parts[-1], dir_fd=fd, follow_symlinks=False)
                except FileNotFoundError:
                    if change["operation"] in {"delete", "patch_fas"}:
                        raise ValueError("cannot modify missing file") from None
                    continue
                if not stat.S_ISREG(info.st_mode):
                    raise ValueError("file change target must be regular")
                if change["operation"] == "patch_fas":
                    file_fd = os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW, dir_fd=fd)
                    with os.fdopen(file_fd, "rb") as source:
                        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
                            raise ValueError("file change target must be regular")
                        raw = source.read(1_000_001)
                    change["content"] = _patch_fas(raw, change["content"])
                    change["operation"] = "write"
            finally:
                os.close(fd)
        if sum(len(change["content"].encode("utf-8")) for change in materialized) > 300_000:
            raise ValueError("materialized file changes exceed size limit")
        for change in materialized:
            parts = change["path"].split("/")
            fd = parent_fd(parts[:-1], create=change["operation"] == "write")
            if fd is None:
                raise ValueError("parent directory disappeared")
            try:
                if change["operation"] == "delete":
                    info = os.stat(parts[-1], dir_fd=fd, follow_symlinks=False)
                    if not stat.S_ISREG(info.st_mode):
                        raise ValueError("file change target must be regular")
                    os.unlink(parts[-1], dir_fd=fd)
                else:
                    try:
                        existing = os.stat(parts[-1], dir_fd=fd, follow_symlinks=False)
                        if not stat.S_ISREG(existing.st_mode):
                            raise ValueError("file change target must be regular")
                        mode = stat.S_IMODE(existing.st_mode) & 0o755
                    except FileNotFoundError:
                        mode = 0o644
                    temp = ".mentat-edit-" + uuid.uuid4().hex
                    temp_fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode, dir_fd=fd)
                    try:
                        with os.fdopen(temp_fd, "w", encoding="utf-8") as output:
                            output.write(change["content"])
                        os.replace(temp, parts[-1], src_dir_fd=fd, dst_dir_fd=fd)
                    finally:
                        try:
                            os.unlink(temp, dir_fd=fd)
                        except FileNotFoundError:
                            pass
            finally:
                os.close(fd)
    finally:
        os.close(root_fd)
    return [change["path"] for change in changes]


class CommandFailed(RuntimeError):
    def __init__(self, message: str, code: int, stdout: str, stderr: str) -> None:
        super().__init__(message)
        self.code = code
        self.stdout = stdout
        self.stderr = stderr


class Cancellable:
    # Set by an audit child to its reaper (reaper.py). Receives "+<pgid>" when a grandchild group starts
    # and "-<pgid>" once that group is killed.
    tracker: Callable[[str], None] | None = None

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._children: set[subprocess.Popen] = set()
        self._cancelled = False

    @staticmethod
    def _track(message: str) -> None:
        if Cancellable.tracker is not None:
            Cancellable.tracker(message)

    def cancel_all(self) -> None:
        with self._lock:
            self._cancelled = True
            for child in self._children:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def _execute(self, argv: list[str], *, cwd: Path | None = None, timeout: int, stdin: Any = None, env: dict[str, str] | None = None) -> str:
        with self._lock:
            if self._cancelled:
                raise RuntimeError("operation cancelled")
            child = subprocess.Popen(argv, cwd=cwd, env=env, stdin=stdin or subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
            self._children.add(child)
        output: dict[Any, bytearray] = {child.stdout: bytearray(), child.stderr: bytearray()}
        deadline = time.monotonic() + timeout
        try:
            self._track(f"+{child.pid}")  # inside the try: a failed record still kills the group below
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
                                raise RuntimeError("execution output exceeded limit")
            code = child.wait(timeout=max(0.01, deadline - time.monotonic()))
            if code:
                stderr = output[child.stderr].decode("utf-8", "replace")[-2000:]
                details = []
                for line in output[child.stdout].decode("utf-8", "replace").splitlines():
                    try:
                        event = json.loads(line)
                    except ValueError:
                        continue
                    if isinstance(event, dict) and event.get("type") in {"error", "turn.failed"}:
                        details.append(str(event.get("message") or event.get("error") or "agent error"))
                detail = (stderr + " " + " ".join(details))[-3000:]
                detail = re.sub(r"(?i)(api[_-]?key|authorization|token|password)([\s:=]+)[^\s,}]+", r"\1\2[redacted]", detail)
                raise CommandFailed(f"{argv[0]} failed ({code}): {detail}", code, output[child.stdout].decode("utf-8", "replace"), output[child.stderr].decode("utf-8", "replace"))
            return output[child.stdout].decode("utf-8", "strict")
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
                        # After the kill and before the reap: the unreaped leader keeps the pgid from being reused.
                        with contextlib.suppress(OSError):
                            self._track(f"-{child.pid}")
                # Reaping outside the lock: a child that will not exit must not block other calls or cancel_all.
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    pass
            finally:
                for stream in output:
                    stream.close()


def _retain_rejected_result(output_dir: Path, answer: str) -> None:
    """Privately retain bounded reviewer output rejected for proposing changes."""
    data = answer.encode("utf-8")
    if len(data) > OUTPUT_LIMIT:
        raise ValueError("agent response exceeds size limit")
    name = f"rejected-result-{hashlib.sha256(data).hexdigest()}.json"
    directory = os.open(output_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(directory)
        if info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o700:
            raise ValueError("unsafe agent output directory")
        try:
            fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=directory)
        except FileExistsError:
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
            try:
                info = os.fstat(fd)
                if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                        or stat.S_IMODE(info.st_mode) != 0o600 or info.st_size != len(data)):
                    raise ValueError("unsafe rejected result artifact")
                stored = bytearray()
                while len(stored) <= len(data):
                    chunk = os.read(fd, min(65536, len(data) + 1 - len(stored)))
                    if not chunk:
                        break
                    stored.extend(chunk)
                if stored != data:
                    raise ValueError("rejected result artifact identity conflict")
            finally:
                os.close(fd)
        else:
            with os.fdopen(fd, "wb") as stream:
                stream.write(data)
                stream.flush()
                os.fsync(stream.fileno())
    finally:
        os.close(directory)


def validate_job(job: dict, timeout_seconds: int) -> dict:
    """Return the agent payload after checking the prompt, purpose and timeout bounds."""
    payload = job.get("payload")
    if not isinstance(payload, dict) or not isinstance(payload.get("prompt"), str) or not payload["prompt"].strip() or payload.get("purpose") not in {"generator", "discriminator"}:
        raise ValueError("job requires prompt and generator or discriminator purpose")
    if type(timeout_seconds) is not int or timeout_seconds <= 0 or timeout_seconds > 7200:
        raise ValueError("invalid timeout")
    return payload


def prepare_output_dir(output_dir: Path) -> None:
    output_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    if output_dir.is_symlink() or not output_dir.is_dir():
        raise ValueError("agent output directory must be a real directory")
    os.chmod(output_dir, 0o700)


def write_private(output_dir: Path, files: dict[str, str]) -> None:
    for name, data in files.items():
        fd = os.open(output_dir / name, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            os.fchmod(stream.fileno(), 0o600)
            stream.write(data)


def accept_answer(payload: dict, answer: str, output_dir: Path) -> tuple[dict, dict]:
    """Validate a structured agent answer; reviewers may not change files and a deferral's proposed changes are discarded.

    Returns the validated result and run-level audit fields for any discarded changes.
    """
    result = _validate_result(json.loads(answer))
    if result["changes"] and payload["purpose"] != "generator":
        _retain_rejected_result(output_dir, answer)
        raise ValueError("reviewer response cannot modify files")
    if result["changes"] and result["decision"] == "defer":
        # Retained for audit; the deferral keeps its reason, summary and findings without the edits.
        _retain_rejected_result(output_dir, answer)
        audit = {"discarded_changes": [item["path"] for item in result["changes"]],
                 "rejected_result_sha256": hashlib.sha256(answer.encode("utf-8")).hexdigest()}
        return {**result, "changes": []}, audit
    return result, {}


# The Codex child must use only its own ChatGPT login, never an inherited API key.
_CODEX_SECRET_ENV = ("OPENAI_API_KEY", "CODEX_API_KEY")


def _codex_env() -> dict[str, str]:
    return {key: value for key, value in os.environ.items() if key not in _CODEX_SECRET_ENV}


def _codex_login_mode(env: dict[str, str]) -> str:
    """Return chatgpt, api key or none from `codex login status`, which is local only."""
    code, out, err = process.run(["codex", "login", "status"], output_limit=65536, timeout=10, env=env)
    if code:
        return "none"
    text = (out + err).decode("utf-8", "replace").lower()
    if "api key" in text:  # checked first: a status that names an API key is never a ChatGPT sign-in
        return "api key"
    if "chatgpt" in text and "not logged in" not in text:
        return "chatgpt"
    return "none"


_CODEX_NOT_FOUND = "Codex CLI not found; install the codex command and put it on PATH"
_CODEX_UNCHECKED = "Codex CLI could not be checked; make sure `codex login status` and `codex exec --help` run"


def _codex_isolated(help_text: str, features_text: str) -> bool:
    return ("--ignore-user-config" in help_text and "--disable" in help_text
            and all(re.search(r"^" + feature + r"\s", features_text, re.M) for feature in ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host")))


class CodexNotReady(RuntimeError):
    """A failed Codex preflight. `next` names the operator's next action (colima.NEXT_ACTIONS)."""

    def __init__(self, message: str, next_action: str) -> None:
        super().__init__(message)
        self.next = next_action


def _codex_preflight_error(exc: BaseException) -> CodexNotReady:
    # A probe's own text can carry stderr, so the local preflight shows only a fixed line.
    return CodexNotReady(_CODEX_NOT_FOUND if isinstance(exc, FileNotFoundError) else _CODEX_UNCHECKED, "install_codex")


def _codex_probe(env: dict[str, str]) -> None:
    """The one Codex check: the pinned CLI version, ChatGPT sign-in and isolation controls. Raises RuntimeError."""
    try:
        version = _run(["codex", "--version"], timeout=10, env=env).strip()
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as exc:
        raise _codex_preflight_error(exc) from exc
    found = version.removeprefix("codex-cli ").splitlines()[0] if version else "nothing"
    if found != CODEX_VERSION:
        raise CodexNotReady(f"Codex {CODEX_VERSION} required, found {found[:80]}", "install_codex")
    try:
        mode = _codex_login_mode(env)
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as exc:
        raise _codex_preflight_error(exc) from exc
    if mode != "chatgpt":
        raise CodexNotReady("Codex backend requires ChatGPT sign-in (run codex login; API keys are not used by this backend)", "sign_in_codex")
    try:
        help_text = _run(["codex", "exec", "--help"], timeout=10, env=env)
        features_text = _run(["codex", "features", "list"], timeout=10, env=env)
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as exc:
        raise _codex_preflight_error(exc) from exc
    if not _codex_isolated(help_text, features_text):
        raise CodexNotReady("Codex execution isolation controls unavailable", "install_codex")


def codex_status() -> dict:
    """The Codex preflight as data for the bridge: never raises, and names the next action."""
    env = _codex_env()
    try:
        version = _run(["codex", "--version"], timeout=10, env=env).strip()
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError):
        version = ""
    try:
        login = _codex_login_mode(env)
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError):
        login = "none"
    try:
        _codex_probe(env)
        ready, detail, next_action = True, f"Codex {CODEX_VERSION} is ready", "none"
    except RuntimeError as exc:
        ready, detail = False, str(exc)
        next_action = exc.next if isinstance(exc, CodexNotReady) else "install_codex"
    return {"required": CODEX_VERSION, "found": version.removeprefix("codex-cli ").splitlines()[0] if version else None,
            "login": login, "ready": ready, "detail": detail, "next": next_action}


def codex_ready() -> None:
    """The local preflight, run once before a local snapshot. Raises RuntimeError with one line."""
    _codex_probe(_codex_env())


class CodexAgent(Cancellable):
    def run(self, repo: Path, job: dict, output_dir: Path, *, timeout_seconds: int) -> dict:
        payload = validate_job(job, timeout_seconds)
        prepare_output_dir(output_dir)
        with tempfile.TemporaryDirectory(prefix="agent-", dir=output_dir) as directory:
            schema_path = Path(directory) / "schema.json"
            answer_path = Path(directory) / "answer.json"
            schema_path.write_text(json.dumps(AGENT_SCHEMA), encoding="utf-8")
            # Model-proposed edits are data; the controller applies them after validation.
            sandbox = "read-only"
            argv = ["codex", "--ask-for-approval", "never", "exec", "--ignore-user-config", *[flag for feature in ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host") for flag in ("--disable", feature)], "-c", "mcp_servers={}", "-c", 'web_search="disabled"', "--model", _MODEL, "-c", 'model_reasoning_effort="high"', "--sandbox", sandbox, "--json", "--output-schema", str(schema_path), "--output-last-message", str(answer_path), payload["prompt"]]
            env = _codex_env()
            try:
                _codex_probe(env)
                output = self._execute(argv, cwd=repo, timeout=timeout_seconds, env=env)
                if answer_path.stat().st_size > OUTPUT_LIMIT:
                    raise ValueError("agent response exceeds size limit")
                answer = answer_path.read_text(encoding="utf-8")
                result, audit = accept_answer(payload, answer, output_dir)
                events = [json.loads(line) for line in output.splitlines() if line.strip()]
                if not all(isinstance(event, dict) for event in events):
                    raise ValueError("invalid agent event")
                if any(event.get("item", {}).get("type") == "command_execution" for event in events if isinstance(event.get("item"), dict)):
                    raise ValueError("agent attempted command execution")
                session_id = next((event.get("thread_id") for event in events if event.get("type") == "thread.started"), None)
                for name, data in (("codex-events.jsonl", output), ("codex-result.json", json.dumps(result, sort_keys=True))):
                    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW
                    fd = os.open(output_dir / name, flags, 0o600)
                    with os.fdopen(fd, "w", encoding="utf-8") as stream:
                        os.fchmod(stream.fileno(), 0o600)
                        stream.write(data)
                event_summary = [{key: event[key] for key in ("type", "thread_id", "usage") if key in event} for event in events if event.get("type") in {"thread.started", "turn.started", "turn.completed", "turn.failed", "error"}]
                return {"status": "succeeded", "result": result, "events": event_summary, "session_id": session_id, "model": _MODEL, "backend": "codex", **audit}
            except (OSError, RuntimeError, TimeoutError, ValueError, TypeError) as exc:
                failure = {"status": "failed", "error": str(exc), "events": [], "session_id": None, "model": _MODEL, "backend": "codex"}
                if self._cancelled:
                    failure["cancelled"] = True
                return failure


REPRODUCE = r"""
import ast, base64, hashlib, json, operator, sys
D=json.loads(base64.b64decode(sys.argv[1])); source=base64.b64decode(D['source'])
assert hashlib.sha256(source).hexdigest()==D['sha256']
tree=ast.parse(source.decode()); assert len(list(ast.walk(tree))) <= 1200
matches=[x for x in tree.body if isinstance(x,ast.FunctionDef) and x.name==D['function']]
assert len(matches)==1
fn=matches[0]; a=fn.args; assert not (fn.decorator_list or getattr(fn,'type_params',[]) or a.posonlyargs or a.vararg or a.kwonlyargs or a.kwarg or a.defaults)
types=D['inputs']; witness=D['witness']; names=[x.arg for x in a.args]
assert set(names)==set(types)==set(witness) and len(names)==len(set(names)) and 'result' not in names
for n in names:
    assert types[n] in ('int','bool') and type(witness[n]) is (int if types[n]=='int' else bool)
    if type(witness[n]) is int: assert witness[n].bit_length() <= 256
ops={ast.Add:operator.add,ast.Sub:operator.sub,ast.Eq:operator.eq,ast.NotEq:operator.ne,ast.Lt:operator.lt,ast.LtE:operator.le,ast.Gt:operator.gt,ast.GtE:operator.ge}
def expression(x,env):
    if isinstance(x,ast.Expression): return expression(x.body,env)
    if isinstance(x,ast.Constant) and type(x.value) in (int,bool,str):
        if type(x.value) is int: assert x.value.bit_length() <= 256
        if type(x.value) is str: assert len(x.value) <= 4096 and all(32 <= ord(c) <= 126 and c != chr(92) for c in x.value)
        return x.value
    if isinstance(x,ast.Name): return env[x.id]
    if isinstance(x,ast.UnaryOp):
        v=expression(x.operand,env)
        if isinstance(x.op,ast.Not): assert type(v) is bool; return not v
        assert type(v) is int
        if isinstance(x.op,ast.USub): return -v
        if isinstance(x.op,ast.UAdd): return v
    if isinstance(x,ast.BinOp) and type(x.op) in (ast.Add,ast.Sub):
        l=expression(x.left,env); r=expression(x.right,env); assert type(l) is int and type(r) is int
        v=ops[type(x.op)](l,r); assert v.bit_length() <= 512; return v
    if isinstance(x,ast.BoolOp) and isinstance(x.op,(ast.And,ast.Or)):
        vals=[expression(y,env) for y in x.values]; assert all(type(v) is bool for v in vals)
        return all(vals) if isinstance(x.op,ast.And) else any(vals)
    if isinstance(x,ast.IfExp):
        test=expression(x.test,env); assert type(test) is bool
        return expression(x.body if test else x.orelse,env)
    if isinstance(x,ast.Compare):
        vals=[expression(y,env) for y in [x.left,*x.comparators]]
        for left,op,right in zip(vals,x.ops,vals[1:]):
            assert type(left) is type(right) and type(op) in ops
            if type(op) not in (ast.Eq,ast.NotEq): assert type(left) is int
            if not ops[type(op)](left,right): return False
        return True
    raise ValueError('unsupported expression')
allowed_expr=(ast.Constant,ast.Name,ast.UnaryOp,ast.BinOp,ast.BoolOp,ast.IfExp,ast.Compare)
allowed_ops=(ast.Add,ast.Sub,ast.Not,ast.USub,ast.UAdd,ast.And,ast.Or,ast.Eq,ast.NotEq,ast.Lt,ast.LtE,ast.Gt,ast.GtE)
local_names=set(names)
for stmt in fn.body:
    for node in ast.walk(stmt):
        if isinstance(node,ast.Assign):
            assert len(node.targets)==1 and isinstance(node.targets[0],ast.Name)
            local_names.add(node.targets[0].id)
for stmt in fn.body:
    for node in ast.walk(stmt):
        if isinstance(node,ast.stmt): assert isinstance(node,(ast.Assign,ast.Return,ast.If))
        if isinstance(node,ast.expr): assert isinstance(node,allowed_expr)
        if isinstance(node,ast.Name): assert node.id in local_names
        if isinstance(node,(ast.operator,ast.unaryop,ast.boolop,ast.cmpop)): assert isinstance(node,allowed_ops)
        if isinstance(node,ast.Assign): assert len(node.targets)==1 and isinstance(node.targets[0],ast.Name)
        if isinstance(node,ast.Constant):
            assert type(node.value) in (int,bool,str)
            if type(node.value) is int: assert node.value.bit_length() <= 256
            if type(node.value) is str: assert len(node.value) <= 4096 and all(32 <= ord(c) <= 126 and c != chr(92) for c in node.value)
for arg in a.args: arg.annotation=None
fn.returns=None
isolated=ast.Module(body=[fn],type_ignores=[]); ast.fix_missing_locations(isolated)
namespace={'__builtins__':{}}
exec(compile(isolated,'<verified-function>','exec',dont_inherit=True),namespace)
pre=ast.parse(D['requires'],mode='eval'); post=ast.parse(D['ensures'],mode='eval')
assert len(list(ast.walk(pre)))<=1200 and len(list(ast.walk(post)))<=1200
valid=expression(pre,witness); assert type(valid) is bool and valid
value=namespace[D['function']](**witness); assert type(value) in (int,bool,str)
out=expression(post,{**witness,'result':value}); assert type(out) is bool and out is D['expect_post']
print(json.dumps({'status':'passed','source_sha256':D['sha256'],'witness':witness,'result':value,'postcondition':out,'interpreter':sys.version,'assumptions':['The selected function is called directly; module binding and callers are outside this reproduction.']}))
"""



def reproduction_program() -> str:
    """Return the trusted isolated witness-replay program used by the worker."""
    return REPRODUCE


def source_tree(repo: Path, rev: str) -> dict[str, tuple[int, bytes]]:
    deadline = time.monotonic() + 60
    roots = list(gitio.ls_tree(repo, rev, "-z", [], deadline))
    records = list(gitio.ls_tree(repo, rev, "-rtz", [], deadline))
    scopes = {row.split(b"\t", 1)[1] for row in roots}
    gitio.verify_listing(repo, rev, records, scopes, roots)
    return gitio.read_blobs(repo, project.tree_entries(records, allow_links=True))


def _ledger(controller: Any, kind: str, payload: dict) -> None:
    # A ledger error must not change the call's result or error. The verification retry rule reads the
    # finished events; with none recorded it retries as before (see Coordinator._round_fits_session).
    with contextlib.suppress(Exception):
        controller.store.append_event(controller.session_id, kind, payload)


def timed_worker_run(controller: Any, job: dict, head: str, argv: list[str], *, timeout_seconds: int) -> dict:
    """Run one verification command on the controller's worker, ledgering its start and end events."""
    fields = {"job": job["id"], "command": argv, "head": head}
    started = time.monotonic()
    _ledger(controller, "worker_call_started", {**fields, "at": time.time()})
    status = "error"
    try:
        result = controller.worker.run(controller.repo, head, argv, timeout_seconds=timeout_seconds)
        status = result.get("status") if isinstance(result, dict) else None
        return result
    finally:
        _ledger(controller, "worker_call_finished", {**fields, "at": time.time(), "status": status, "seconds": round(time.monotonic() - started, 3)})


class GitHub:
    def __init__(self, required_checks: list[list[str]] | None = None, *, merge_policy: dict | None = None) -> None:
        self.required_checks = required_checks
        self.merge_policy = autonomy_private_merge.validate_policy(merge_policy)
        self.private_prepare: Callable[[dict], None] | None = None
        self.private_dispatch: Callable[[dict], None] | None = None
        self.private_resolve: Callable[[str, str, str], None] | None = None
        self.private_lookup: Callable[[str, str, str], dict | None] | None = None

    def reconcile(self, repo: Path, branch: str, expected_head: str, expected_base: str) -> dict:
        """Read remote PR state after an ambiguous publish or squash-merge response."""
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._/-]*", branch) or ".." in branch or branch.endswith("/") or not all(isinstance(x, str) and re.fullmatch(r"[0-9a-f]{40,64}", x) for x in (expected_head, expected_base)):
            return {"status": "incomplete", "reason": "invalid pull request identity"}
        try:
            policy = autonomy_private_merge.validate_policy(self.merge_policy)
            fields = "number,url,state,headRefName,headRefOid,baseRefName,baseRefOid,isCrossRepository,mergeCommit"
            rows = json.loads(_gh(repo, "pr", "list", *(("--repo", "https://github.com/" + policy["repository"]) if policy is not None else ()), "--state", "all", "--head", branch, "--base", "main", "--limit", "100", "--json", fields))
            if not isinstance(rows, list) or len(rows) >= 100:
                return {"status": "incomplete", "reason": "pull request search is incomplete"}
            expected_pr = None
            if policy is not None:
                if not callable(self.private_lookup) or not callable(self.private_resolve):
                    return {"status": "incomplete", "reason": "durable private merge authority unavailable"}
                saved = self.private_lookup(expected_head, expected_base, branch)
                if saved is not None:
                    expected_pr = saved["intent"]["pr_number"] if saved.get("intent") else saved.get("publication_pr_number")
            matches = [row for row in rows if isinstance(row, dict) and row.get("headRefName") == branch and (expected_pr is None or row.get("number") == expected_pr) and (row.get("headRefOid") == expected_head or policy is not None) and row.get("baseRefName") == "main" and row.get("isCrossRepository") is False]
            if not matches:
                return {"status": "not_found", "reason": "no matching PR observed; absence is not proof of no prior publish"}
            if len(matches) != 1:
                return {"status": "incomplete", "reason": "multiple matching pull requests"}
            pr = matches[0]
            if type(pr.get("number")) is not int or not isinstance(pr.get("url"), str):
                return {"status": "incomplete", "reason": "pull request identity is incomplete"}
            if policy is not None:
                def api(path: str) -> Any:
                    return json.loads(_gh(repo, "api", "--hostname", policy["host"], path))
                if not callable(self.private_lookup) or not callable(self.private_resolve):
                    return {"status": "incomplete", "reason": "durable private merge authority unavailable"}
                return autonomy_private_merge.reconcile(repo, policy, branch, pr["number"], expected_head, expected_base, git, api, self.private_lookup, self.private_resolve)
            if pr.get("state") == "OPEN":
                if pr.get("baseRefOid") != expected_base:
                    return {"status": "incomplete", "reason": "pull request base changed"}
                return {"status": "found", "state": "open", "number": pr["number"], "url": pr["url"], "head": expected_head, "base": expected_base}
            if pr.get("state") == "MERGED":
                merge_oid = (pr.get("mergeCommit") or {}).get("oid")
                if not isinstance(merge_oid, str) or not re.fullmatch(r"[0-9a-f]{40,64}", merge_oid):
                    return {"status": "incomplete", "reason": "merged commit identity unavailable"}
                name = json.loads(_gh(repo, "repo", "view", "--json", "nameWithOwner"))["nameWithOwner"]
                commit = json.loads(_gh(repo, "api", f"repos/{name}/commits/{merge_oid}"))
                parents = commit.get("parents") or []
                head_tree = git(repo, "rev-parse", "--verify", expected_head + "^{tree}")
                if len(parents) != 1 or parents[0].get("sha") != expected_base or commit.get("commit", {}).get("tree", {}).get("sha") != head_tree:
                    return {"status": "incomplete", "reason": "merged commit does not match the pinned squash inputs"}
                return {"status": "found", "state": "merged", "number": pr["number"], "url": pr["url"], "head": expected_head, "base": expected_base, "merge_commit": merge_oid}
            return {"status": "incomplete", "reason": "matching pull request is closed without merge"}
        except (OSError, RuntimeError, TimeoutError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
            return {"status": "incomplete", "reason": str(exc)}

    def publish(self, repo: Path, branch: str, title: str, body_file: Path) -> dict:
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._/-]*", branch) or branch in {"main", "master"} or ".." in branch or branch.endswith("/"):
            raise ValueError("invalid pull request branch")
        if not title.strip() or not body_file.is_file():
            raise ValueError("PR title and body file required")
        try:
            # Explicit SSH transport is required; do not allow caller Git config to install hooks.
            remote = git(repo, "remote", "get-url", "origin")
            policy = autonomy_private_merge.validate_policy(self.merge_policy)
            if policy is not None:
                def api(path: str) -> Any:
                    return json.loads(_gh(repo, "api", "--hostname", policy["host"], path))
                autonomy_private_merge.inspect_repository(repo, policy, git, api)
                remote = autonomy_private_merge.remote_url(policy)
            if not (remote.startswith("git@") or remote.startswith("ssh://")):
                raise ValueError("origin must use SSH")
            git(repo, "push", remote if policy is not None else "origin", f"HEAD:refs/heads/{branch}")
            url = _gh(repo, "pr", "create", *(("--repo", "https://github.com/" + policy["repository"]) if policy is not None else ()), "--base", "main", "--head", branch, "--title", title, "--body-file", str(body_file.resolve())).strip()
            if policy is not None and not re.fullmatch(r"https://github\.com/" + re.escape(policy["repository"]) + r"/pull/[1-9][0-9]*", url):
                return {"status": "failed", "error": "private publication identity is unconfirmed"}
            return {"status": "succeeded", "url": url}
        except (OSError, RuntimeError, TimeoutError, ValueError) as exc:
            return {"status": "failed", "error": str(exc)}

    def merge(self, repo: Path, pr_number: int, expected_head: str, expected_base: str, *, checks: list[dict], reviews: list[dict], active: bool | Callable[[], bool]) -> dict:
        is_active = active if callable(active) else lambda: active
        if not is_active():
            return {"status": "incomplete", "reason": "session is not active"}
        if type(pr_number) is not int or pr_number <= 0 or not all(re.fullmatch(r"[0-9a-f]{40,64}", x) for x in (expected_head, expected_base)):
            return {"status": "incomplete", "reason": "invalid merge identity"}
        if not self.required_checks or any(not isinstance(command, list) or not command or any(not isinstance(arg, str) or not arg for arg in command) for command in self.required_checks):
            return {"status": "incomplete", "reason": "trusted required checks are unavailable"}
        required_commands = [tuple(command) for command in self.required_checks]
        if len(set(required_commands)) != len(required_commands):
            return {"status": "incomplete", "reason": "duplicate required check"}
        try:
            policy = autonomy_private_merge.validate_policy(self.merge_policy)
            name = policy["repository"] if policy is not None else json.loads(_gh(repo, "repo", "view", "--json", "nameWithOwner"))["nameWithOwner"]
            def api(path: str) -> Any:
                args = ("--hostname", policy["host"]) if policy is not None else ()
                return json.loads(_gh(repo, "api", *args, path))
            if policy is not None:
                autonomy_private_merge.inspect_repository(repo, policy, git, api)
                required = {}
            else:
                protection = api(f"repos/{name}/branches/main/protection")
                required = protection.get("required_status_checks") or {}
                bypass = ((protection.get("required_pull_request_reviews") or {}).get("bypass_pull_request_allowances") or {})
                if required.get("strict") is not True or (protection.get("enforce_admins") or {}).get("enabled") is not True or any(bypass.get(key) for key in ("users", "teams", "apps")):
                    return {"status": "incomplete", "reason": "branch protection is not strict or permits bypass"}
            git(repo, "fetch", autonomy_private_merge.remote_url(policy) if policy is not None else "origin", "+refs/heads/main:refs/remotes/origin/main")
            if git(repo, "rev-parse", "--verify", "refs/remotes/origin/main^{commit}") != expected_base:
                return {"status": "incomplete", "reason": "base changed"}
            pr = api(f"repos/{name}/pulls/{pr_number}")
            if pr.get("state") != "open" or pr["head"]["sha"] != expected_head or pr["base"]["sha"] != expected_base or pr["base"]["ref"] != "main":
                return {"status": "incomplete", "reason": "pull request identity changed"}
            if not checks or any(check.get("head") != expected_head or check.get("base") != expected_base or check.get("status") != "passed" or not isinstance(check.get("command"), list) or not check["command"] or not isinstance(check.get("tools"), dict) or not check["tools"] or type(check.get("returncode")) is not int or check["returncode"] != 0 for check in checks):
                return {"status": "incomplete", "reason": "local check evidence is incomplete or stale"}
            commands = [tuple(check["command"]) for check in checks]
            if any(commands.count(command) != 1 for command in required_commands):
                return {"status": "incomplete", "reason": "required local checks are missing or duplicated"}
            files = api(f"repos/{name}/pulls/{pr_number}/files?per_page=100")
            if not isinstance(files, list) or len(files) >= 100 or any(not isinstance(f.get("filename"), str) for f in files):
                return {"status": "incomplete", "reason": "changed files cannot be completely verified"}
            sensitive = any(re.search(r"(^|/)(proof|checker|autonomy|source_verify|requirements|CAS)|^\.github/", f["filename"], re.I) for f in files)
            raw_diff = gitio.run(repo, "diff", "--binary", "--no-ext-diff", "--no-textconv", expected_base, expected_head, limit=16_000_000)
            digest = hashlib.sha256(raw_diff).hexdigest()
            reviewers = set()
            for review in reviews:
                reviewer = review.get("reviewer_id")
                if review.get("head") != expected_head or review.get("base") != expected_base or review.get("status") != "passed" or review.get("diff_digest") != digest or not isinstance(reviewer, str) or not reviewer or reviewer == review.get("author_id") or reviewer in reviewers or not review.get("author_id"):
                    return {"status": "incomplete", "reason": "review evidence is incomplete, stale, or not independent"}
                reviewers.add(reviewer)
            if len(reviewers) < (2 if sensitive else 1):
                return {"status": "incomplete", "reason": "not enough independent reviews"}
            if policy is not None:
                if not callable(self.private_prepare) or not callable(self.private_lookup) or not callable(self.private_dispatch) or not callable(self.private_resolve):
                    return {"status": "incomplete", "reason": "durable private merge authority unavailable"}
                return autonomy_private_merge.merge(repo, policy, pr_number, expected_head, expected_base, git, api, is_active, self.private_prepare, self.private_lookup, self.private_dispatch, self.private_resolve)
            rulesets = api(f"repos/{name}/rulesets?includes_parents=true&per_page=100")
            if not isinstance(rulesets, list) or len(rulesets) >= 100:
                return {"status": "incomplete", "reason": "repository rulesets are not fully visible"}
            for ruleset in rulesets:
                details = api(ruleset["_links"]["self"]["href"])
                if details.get("enforcement") == "active" and details.get("bypass_actors"):
                    return {"status": "incomplete", "reason": "active ruleset permits bypass"}
            check_apps = {check["context"]: check.get("app_id") for check in (required.get("checks") or [])}
            contexts = set(required.get("contexts") or []) | set(check_apps)
            if not contexts:
                return {"status": "incomplete", "reason": "branch protection has no required checks"}
            statuses = api(f"repos/{name}/commits/{expected_head}/status")
            runs = api(f"repos/{name}/commits/{expected_head}/check-runs?per_page=100")
            if runs.get("total_count", 0) > len(runs.get("check_runs", [])):
                return {"status": "incomplete", "reason": "check runs are incomplete"}
            for context in contexts:
                app_id = check_apps.get(context)
                matches = [s.get("state") == "success" for s in statuses.get("statuses", []) if s.get("context") == context and app_id in (None, -1)]
                matches += [r.get("status") == "completed" and r.get("conclusion") == "success" for r in runs.get("check_runs", []) if r.get("name") == context and r.get("head_sha") == expected_head and (app_id in (None, -1) or (r.get("app") or {}).get("id") == app_id)]
                if len(matches) != 1 or not matches[0]:
                    return {"status": "incomplete", "reason": f"required check not passing: {context}"}
            # Recheck immediately before merge; GitHub's match-head gate also fences the PR head.
            git(repo, "fetch", "origin", "+refs/heads/main:refs/remotes/origin/main")
            if git(repo, "rev-parse", "--verify", "refs/remotes/origin/main^{commit}") != expected_base:
                return {"status": "incomplete", "reason": "base changed"}
            fresh = api(f"repos/{name}/pulls/{pr_number}")
            if fresh["head"]["sha"] != expected_head or fresh["base"]["sha"] != expected_base:
                return {"status": "incomplete", "reason": "pull request identity changed"}
            if not is_active():
                return {"status": "incomplete", "reason": "session is not active"}
            _gh(repo, "pr", "merge", str(pr_number), "--match-head-commit", expected_head, "--squash", "--delete-branch")
            return {"status": "succeeded", "head": expected_head, "base": expected_base, "pr_number": pr_number}
        except (OSError, RuntimeError, TimeoutError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
            return {"status": "incomplete", "reason": str(exc)}
