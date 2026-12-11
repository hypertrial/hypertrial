"""Lean proof checks: every Lean step runs in a fresh hardened container of the Hypertrial Lean image.

The host drives the steps and reads the verdict from the exit codes of the parse, audit and comparator steps.
Only bounded files cross between steps; nothing a step writes can set the status.
"""

import hashlib
import io
import json
import os
import re
import shlex
import subprocess
import tarfile
import tempfile
import threading
import time
from collections.abc import Callable
from contextlib import contextmanager
from contextvars import ContextVar
from pathlib import Path
from uuid import uuid4

from . import colima
from .canonical import decode_json
from .image import DOCKERFILE_LABEL
from .image_templates import LEAN, LEAN_ARCHIVE_SHA256, LEAN_TAG, LEAN_VERSION
from .proof_lean import AUDIT_SOURCE, EXPORTER_SOURCE, PARSER_SOURCE
from .runner import docker, engine_info, inspect_image, isolation_flags, local_context
from .worker_docker import LABEL, OWNER_LABEL, source_archive

_SOURCE_LIMIT = 1_000_000
_DIAGNOSTIC_LIMIT = 1_000_000
_LOG_LIMIT = 128_000
_EXPORT_LIMIT = 64 * 1024**2
_OLEAN_LIMIT = 128 * 1024**2
_LIMITS = {"cpus": 2, "memory_mib": 3072, "pids": 128}
_CHECKER_MODULES = (
    "proof_checker.py",
    "proof_lean.py",
    "canonical.py",
    "runner.py",
    "worker_docker.py",
    "process.py",
)
_BUILD_LEAN = "Build the Lean image: runner.image.build with template lean"
_TIMED_OUT = "Protected proof checker timed out"
_INCOMPLETE = "Protected proof checker could not complete"
_CLEANUP = "Protected proof checker cleanup did not complete"
# Runs as sh -c _STEP hypertrial-step <argv>; each declared output is appended as a file name. Only the returned tar is read.
# The shell is PID 1, so kill -1 spares it; it stops anything the step left running before the exit code is written.
_STEP = 'tar -x -o -f - -C /work || exit 125; "$@" >out 2>err; s=$?; kill -KILL -1 2>/dev/null; wait; echo $s >code; tar -cf - code out err'
OPERATION_LABEL = (
    "org.hypertrial.proof_operation"  # names the proof operation whose step containers these are
)
# The proof operation running on this thread: its ID labels each step container, and its checkpoint is run before each step.
_OPERATION: ContextVar[tuple[str, Callable[[], None]] | None] = ContextVar(
    "proof_operation", default=None
)


class Cancelled(BaseException):
    """The running operation was cancelled at a checkpoint. A BaseException, so no check path records it as a verdict."""


@contextmanager
def operation_scope(operation_id, checkpoint):
    token = _OPERATION.set((operation_id, checkpoint))
    try:
        yield
    finally:
        _OPERATION.reset(token)


def checkpoint() -> None:
    """Raise Cancelled once the operation on this thread is cancelled; a no-op outside an operation."""
    current = _OPERATION.get()
    if current is not None:
        current[1]()


class _Rejected(Exception):
    """A Lean verdict that refuses the solution; its message is the detail."""


def _hash(data):
    return hashlib.sha256(data).hexdigest()


def lean_image() -> str:
    """The Lean image ID, once its tag resolves and its label names the packaged Dockerfile."""
    context = local_context()
    try:
        image_id = inspect_image(context, LEAN_TAG)["image_id"]
        code, labels, _ = docker(
            context, "image", "inspect", "--format", "{{json .Config.Labels}}", image_id, timeout=20
        )
        if not code and (json.loads(labels) or {}).get(DOCKERFILE_LABEL) == _hash(LEAN.encode()):
            return image_id
    except ValueError:
        pass
    raise colima.RunnerError(_BUILD_LEAN, "build_lean_image")


def _module_digests() -> list[str]:
    return [_hash(Path(__file__).with_name(name).read_bytes()) for name in _CHECKER_MODULES]


# Refuse to attest checker code that changed after this process imported it.
_LOADED_DIGESTS = _module_digests()


def _policy_sha256() -> str:
    # The step command, the Lean image and the verdict-relevant modules (their digests) all decide the outcome.
    return _hash(json.dumps([*_LOADED_DIGESTS, _STEP, LEAN]).encode())


_POLICY_SHA256 = _policy_sha256()


def checker_identity() -> dict:
    if _module_digests() != _LOADED_DIGESTS:
        raise ValueError("trusted proof checker code changed after import; restart required")
    return {
        "engine": "lean-comparator",
        "version": LEAN_VERSION,
        "image_id": lean_image(),
        "dockerfile_sha256": _hash(LEAN.encode()),
        "archive_sha256": LEAN_ARCHIVE_SHA256,
        "policy_sha256": _POLICY_SHA256,
        "limits": {
            **_LIMITS,
            "seconds": 120,
            "workspace_bytes": 384 * 1024**2,
            "diagnostic_bytes": _DIAGNOSTIC_LIMIT,
        },
        "network": "none",
        "runner": {
            "context": colima.CONTEXT,
            "engine_version": engine_info(colima.CONTEXT)["engine_version"],
        },
    }


def _removed(context, name) -> bool:
    """Remove the container by name; true only when docker then lists nothing under that name."""
    try:
        docker(context, "rm", "-f", name, timeout=20)
        code, listed, _ = docker(context, "ps", "-a", "-q", "--filter", f"name={name}", timeout=20)
        return code == 0 and not listed.strip()
    except ValueError:
        return False


def _unpack(stream, outputs):
    """The step's returned tar: exactly code, out, err and the declared outputs, each a regular file within its cap."""
    caps = {"code": 16, "out": _DIAGNOSTIC_LIMIT, "err": _DIAGNOSTIC_LIMIT, **outputs}
    files = {}
    try:
        with tarfile.open(fileobj=io.BytesIO(stream), mode="r:") as archive:
            for member in archive:
                limit = caps.get(member.name)
                if (
                    not member.isreg()
                    or limit is None
                    or member.name in files
                    or member.size > limit
                ):
                    raise ValueError("Protected proof step returned an unexpected file")
                files[member.name] = archive.extractfile(member).read()  # pyright: ignore[reportOptionalMemberAccess]  # isreg() is checked above
    except (tarfile.TarError, EOFError) as exc:
        raise ValueError("Protected proof step returned an invalid archive") from exc
    if set(files) != set(caps):
        raise ValueError(_INCOMPLETE)
    if len(files["out"]) + len(files["err"]) > _DIAGNOSTIC_LIMIT:
        raise ValueError("Protected proof step diagnostics exceeded the output limit")
    return files


def _remove_when_cancelled(check, context, name, stop):
    """Remove the step container while the operation is cancelled. A cancel can sweep before the container exists, so this repeats until the step ends."""
    while not stop.wait(0.5):
        try:
            check()
        except Cancelled:
            _removed(context, name)


def run_step(image_id, argv, inputs, outputs, deadline):
    """Run argv in one fresh container that sees only `inputs`; return its exit code and the files it returned.

    `outputs` maps each file the step may return to its size cap. A timeout, a cancel or a refused reply
    removes the container by name before the step is reported incomplete. A cancel while the container
    runs raises Cancelled, so the attempt is charged and reports no verdict.
    """
    labels = {LABEL: uuid4().hex, OWNER_LABEL: str(os.getpid())}
    current = _OPERATION.get()
    if current is not None:
        current[1]()  # raises once the operation is cancelled, before any container starts
        labels[OPERATION_LABEL] = current[0]
    context = local_context()
    name = "hypertrial-proof-" + uuid4().hex
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise ValueError(_TIMED_OUT)
    script = _STEP + "".join(" " + shlex.quote(output) for output in outputs)
    with tempfile.TemporaryFile() as stdin:
        stdin.write(source_archive({path: (0o644, data) for path, data in inputs.items()}))
        stdin.seek(0)
        stop = threading.Event()
        watcher = None
        if current is not None:
            watcher = threading.Thread(
                target=_remove_when_cancelled, args=(current[1], context, name, stop), daemon=True
            )
            watcher.start()
        try:
            code, stream, _ = docker(
                context,
                "run",
                "--rm",
                "-i",
                "--name",
                name,
                *isolation_flags(_LIMITS, labels),
                "--read-only",
                "--tmpfs",
                "/work:rw,exec,nosuid,nodev,size=384m,mode=1777",
                "--tmpfs",
                "/tmp:rw,nosuid,nodev,size=128m,mode=1777",
                "--ulimit",
                "fsize=134217728",
                "--workdir",
                "/work",
                "--entrypoint",
                "/bin/sh",
                image_id,
                "-c",
                script,
                "hypertrial-step",
                *argv,
                timeout=remaining,
                input_file=stdin,
                output_limit=_OLEAN_LIMIT + _DIAGNOSTIC_LIMIT + 64 * 1024,
            )
        except ValueError as exc:
            if not _removed(context, name):
                raise ValueError(_CLEANUP) from exc
            raise ValueError(_TIMED_OUT if time.monotonic() >= deadline else _INCOMPLETE) from exc
        except BaseException:
            _removed(context, name)  # a cancel (SIGINT) must not leave the container running
            raise
        finally:
            stop.set()
            if watcher is not None:
                watcher.join()
    if current is not None:
        current[
            1
        ]()  # a cancel that arrived while the container ran: the step's result is discarded
    if code:
        raise ValueError(_INCOMPLETE)
    files = _unpack(stream, outputs)
    if not re.fullmatch(rb"[0-9]{1,3}\n?", files["code"]):
        raise ValueError(_INCOMPLETE)
    return int(files["code"]), files


def _accept(code, out, rejected, incomplete):
    """Exit 0 with status accepted passes; exit 1 with status rejected raises _Rejected; anything else is incomplete."""
    try:
        verdict = decode_json(out)
    except ValueError:
        verdict = None
    status = verdict.get("status") if isinstance(verdict, dict) else None
    if code == 1 and status == "rejected":
        raise _Rejected(rejected)
    if code or status != "accepted":
        raise ValueError(incomplete)


def _comparator_project(policy):
    return {
        "lakefile.toml": b'name = "hypertrial_proof"\nversion = "0.0.0"\n',
        "lake-manifest.json": b'{"version":"1.1.0","packagesDir":".lake/packages","packages":[],"name":"hypertrial_proof","lakeDir":".lake"}',
        "comparator.json": json.dumps(
            {
                "challenge_module": "Challenge",
                "solution_module": "Solution",
                "theorem_names": [policy["theorem"]],
                "definition_names": [],
                "permitted_axioms": policy["permitted_axioms"],
            }
        ).encode(),
    }


def _judge(image_id, approved, solution, policy, deadline):
    """Drive the steps from the host; return (status, detail, log bytes). Every step's output is data for a later step to validate."""
    logs = bytearray()
    mode = policy["mode"]
    policy_file = json.dumps(policy).encode()

    def step(argv, inputs, outputs=None):
        code, files = run_step(image_id, argv, inputs, outputs or {}, deadline)
        logs.extend((files["out"] + files["err"])[: _LOG_LIMIT - len(logs)])
        return code, files

    def parse(name, source, parse_mode):
        code, files = step(
            ["lean", "--run", "Parser.lean", name, "policy.json", parse_mode],
            {"Parser.lean": PARSER_SOURCE.encode(), name: source, "policy.json": policy_file},
        )
        _accept(
            code,
            files["out"],
            "Lean source does not satisfy the approved source policy",
            "Lean source policy could not be established",
        )

    def build(module, source):
        code, files = step(
            ["lean", "-o", module + ".olean", module + ".lean"],
            {module + ".lean": source},
            {module + ".olean": _OLEAN_LIMIT},
        )
        if code:
            raise ValueError("Lean source compilation did not complete")
        # The exporter writes its export to a file, so the export is not limited by the diagnostic budget.
        code, files = step(
            [
                "sh",
                "-c",
                f"env LEAN_PATH=/work/stage lean --run Exporter.lean {module} >{module}.ndjson",
            ],
            {
                "Exporter.lean": EXPORTER_SOURCE.encode(),
                f"stage/{module}.olean": files[module + ".olean"],
            },
            {module + ".ndjson": _EXPORT_LIMIT},
        )
        if code:
            raise ValueError("Lean source export did not complete")
        export = files[module + ".ndjson"]
        code, _ = step(
            ["leanchecker", "--silent", "--from-export", module + ".ndjson"],
            {module + ".ndjson": export},
        )
        if code:
            raise ValueError("Lean kernel export validation did not complete")
        return export

    try:
        parse("Challenge.lean", approved, "approved")
        parse("Solution.lean", solution, "approved" if mode == "approved" else "submission")
        exports = {"Challenge.ndjson": build("Challenge", approved)}
        solution_module = "Challenge"
        if mode != "approved":
            exports["Solution.ndjson"] = build("Solution", solution)
            solution_module = "Solution"
        args = [
            "lean",
            "--run",
            "Audit.lean",
            "Challenge.ndjson",
            solution_module + ".ndjson",
            "policy.json",
        ]
        if mode == "approved":
            args.append("approved")
        code, files = step(
            args, {"Audit.lean": AUDIT_SOURCE.encode(), "policy.json": policy_file, **exports}
        )
        _accept(
            code,
            files["out"],
            "Lean target, definition or axiom policy did not match",
            "Lean environment audit could not establish the policy",
        )
        if mode == "approved":
            return (
                "accepted",
                "Approved Lean declarations and theorem holes passed the environment audit",
                bytes(logs),
            )
        # Safe because the step container is the sandbox: no network, read-only root, no host mounts.
        code, _ = step(
            [
                "lake",
                "comparator",
                "--inadvisably-no-sandbox",
                "--challenge-from-export",
                "Challenge.ndjson",
                "--solution-from-export",
                "Solution.ndjson",
            ],
            {**exports, **_comparator_project(policy)},
        )
        if code:
            raise ValueError("Pinned comparator or kernel check did not complete")
        return (
            "accepted",
            "Pinned comparator and kernel accepted the frozen target proof",
            bytes(logs),
        )
    except _Rejected as exc:
        return "rejected", str(exc), bytes(logs)
    except ValueError as exc:
        return "incomplete", str(exc), bytes(logs)


def _check(approved, solution, policy, timeout_seconds):
    start = time.monotonic()
    result = {
        "status": "incomplete",
        "detail": "Protected proof checker could not complete",
        "logs": {},
        "identity": {},
        "approved_sha256": _hash(approved) if isinstance(approved, bytes) else None,
        "source_sha256": _hash(solution) if isinstance(solution, bytes) else None,
        "theorem": policy.get("theorem"),
    }
    try:
        for source in (approved, solution):
            if not isinstance(source, bytes) or len(source) > _SOURCE_LIMIT:
                raise ValueError("Proof source exceeds the source-only size limit")
            source.decode("utf-8")
        if type(timeout_seconds) is not int or not 1 <= timeout_seconds <= 120:
            raise ValueError("Proof checker timeout must be between 1 and 120 seconds")
        identity = checker_identity()
        result["identity"] = identity
        status, detail, logs = _judge(
            identity["image_id"], approved, solution, policy, start + timeout_seconds
        )
        if checker_identity() != identity:
            raise ValueError("Proof checker environment changed during checking")
        result.update(status=status, detail=detail, logs={"checker.txt": logs})
    except (OSError, ValueError, UnicodeError, subprocess.SubprocessError) as exc:
        # Source and tool output never become diagnostics on this path.
        result.update(status="incomplete", detail=str(exc), logs={})
    result["duration_seconds"] = time.monotonic() - start
    return result


def audit_approved(approved, *, theorems, allowed_imports, permitted_axioms):
    return _check(
        approved,
        approved,
        {
            "mode": "approved",
            "theorem": theorems[0] if theorems else "",
            "theorems": theorems,
            "allowed_imports": allowed_imports,
            "permitted_axioms": permitted_axioms,
        },
        120,
    )


def check_submission(
    approved, solution, *, theorem, allowed_imports, permitted_axioms, timeout_seconds=120
):
    return _check(
        approved,
        solution,
        {
            "mode": "submission",
            "theorem": theorem,
            "theorems": [],
            "allowed_imports": allowed_imports,
            "permitted_axioms": permitted_axioms,
        },
        timeout_seconds,
    )
