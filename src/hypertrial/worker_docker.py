"""Candidate execution in the Docker runner: one fresh, read-only, network-less container per command.

The committed tree is streamed into the container on stdin, so no .git, untracked file or host
mount reaches it. Each result is a dict whose status is succeeded, failed or incomplete.
"""

import io
import os
import re
import secrets
import subprocess
import tarfile
import tempfile
import threading
import time
import uuid
from pathlib import Path

from . import colima, gitio
from .runner import container_state, docker, engine_info, inspect_image, isolation_flags
from .runtime import Cancellable, CommandFailed, source_tree

LABEL = "org.hypertrial.worker"
OWNER_LABEL = "org.hypertrial.owner_pid"
# Runs as /bin/sh -c ENTRY hypertrial-entry <name> <argv...>. Staging failures print a marker that
# names this container, so only the runner's own staging failure maps to incomplete.
ENTRY = (
    "n=$1; shift; "
    'tar -x -o -f - -C /work || { echo "HYPERTRIAL_STAGING_FAILED:$n" >&2; exit 125; }; '
    "for l in /opt/hypertrial/link/.[!.]* /opt/hypertrial/link/*; do "
    '[ -e "$l" ] || [ -L "$l" ] || continue; b=${l##*/}; '
    'if [ -e "/work/$b" ] || [ -L "/work/$b" ]; then echo "HYPERTRIAL_STAGING_FAILED:$n" >&2; exit 125; fi; '
    'ln -s "$l" "/work/$b" || { echo "HYPERTRIAL_STAGING_FAILED:$n" >&2; exit 125; }; '
    "done; "
    'cd /work && exec "$@"'
)
# Prints the interpreter and architecture; a missing python3 is reported rather than failing the probe.
_PROBE = '(python3 --version 2>&1 || echo "python3 unavailable"); uname -m'
# Process-wide caches behind one lock: audits run in threads and each one creates its own DockerWorker.
_cache_lock = threading.Lock()
# Probe output by (context, image ID, limits), the inputs the probe container depends on.
_PROBES: dict[tuple, str] = {}
# The newest (repo, commit ID) archive only, which bounds memory.
_ARCHIVE: tuple[tuple[str, str], bytes] | None = None


def runner_unshared() -> None:
    """Probe the runner VM now; raise RunnerError unless it is running with no host mounts."""
    state = colima.status()
    if state["state"] != "running" or state["mounts"] != "unshared":
        raise colima.RunnerError(state["detail"], state["next"])


def _archive(repo: Path, rev: str) -> bytes:
    """The source archive of a verified commit ID. Run() rejects branch names, and a commit ID names fixed content."""
    global _ARCHIVE
    key = (str(repo.resolve()), rev)
    with _cache_lock:
        if _ARCHIVE is not None and _ARCHIVE[0] == key:
            return _ARCHIVE[1]
    archive = source_archive(source_tree(repo, rev))
    with _cache_lock:
        _ARCHIVE = (key, archive)
    return archive


def source_archive(files: dict[str, tuple[int, bytes]]) -> bytes:
    """Tar the verified regular files of a committed tree as USTAR, the format the spec names."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for path, (mode, content) in sorted(files.items()):
            if mode not in (0o644, 0o755):
                raise ValueError("candidate tree contains unsupported non-regular file")
            item = tarfile.TarInfo(path)
            item.size, item.mode = len(content), mode
            try:
                archive.addfile(item, io.BytesIO(content))
            except ValueError as exc:
                raise ValueError(
                    f"candidate path is too long for the USTAR source archive: {path}"
                ) from exc
    return buffer.getvalue()


class DockerWorker(Cancellable):
    """Runs commands in containers of the pinned image, one at a time, with no network."""

    def __init__(self, expected_profile: dict | None = None) -> None:
        super().__init__()
        self.expected_profile = dict(expected_profile) if expected_profile is not None else None
        # one container at a time: two full test suites at once exhausted the 6 GiB VM
        self._guest = threading.Lock()
        self._instance = uuid.uuid4().hex
        self._runner_checked = False
        _sweep_orphans()

    def cancel_all(self) -> None:
        # Killing the docker clients does not stop their containers, so remove them by label even if a kill failed.
        kill_failure = None
        try:
            super().cancel_all()
        except OSError as exc:
            kill_failure = exc
        try:
            self._remove_workers()
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError) as exc:
            raise RuntimeError("worker container shutdown could not be confirmed") from exc
        if kill_failure is not None:
            raise RuntimeError("worker process kill failed") from kill_failure

    def _remove_workers(self) -> None:
        try:
            ids = self._listed()
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError):
            # docker cannot reach a stopped runner VM, and a stopped VM holds no worker containers
            if colima.status()["state"] in ("missing", "stopped"):
                return
            raise
        # A killed docker client can leave the daemon finishing a create it already accepted, so a container may appear
        # after the first listing; remove until the label lists nothing, within a bound.
        for _ in range(10):
            if not ids:
                return
            docker(colima.CONTEXT, "rm", "-f", "-v", *ids, timeout=60)
            time.sleep(0.5)
            ids = self._listed()
        raise RuntimeError("containers remain")

    def _listed(self) -> list[str]:
        code, out, _ = docker(
            colima.CONTEXT, "ps", "-aq", "--filter", f"label={LABEL}={self._instance}", timeout=20
        )
        if code:
            raise RuntimeError("worker containers could not be listed")
        return out.decode("ascii").split()

    def run(
        self,
        repo: Path,
        rev: str,
        argv: list[str],
        *,
        timeout_seconds: int = 600,
        tail: bool = False,
        env: dict[str, str] | None = None,
    ) -> dict:
        if (
            not isinstance(argv, list)
            or not argv
            or not all(isinstance(a, str) and a and "\0" not in a for a in argv)
        ):
            raise ValueError("argv must contain nonempty strings")
        if type(timeout_seconds) is not int or not 1 <= timeout_seconds <= 7200:
            raise ValueError("invalid worker timeout")
        if not re.fullmatch(r"[0-9a-f]{40,64}", rev):
            raise ValueError("worker revision must be an immutable commit hash")
        profile = self.expected_profile
        if (
            profile is None
            or profile.get("runner") != "docker"
            or profile.get("context") != colima.CONTEXT
        ):
            return {
                "status": "incomplete",
                "reason": "worker profile is not the pinned Docker runner",
            }
        try:
            # One full probe per worker: each run creates its own DockerWorker, so every run is re-probed.
            if not self._runner_checked:
                runner_unshared()
                self._runner_checked = True
            gitio.verify_revision(repo, rev)
            archive = _archive(repo, rev)
            with self._guest:
                with self._lock:
                    if self._cancelled:
                        raise RuntimeError("operation cancelled")
                tools = self._tools(profile)
                result = self._container(
                    profile, argv, archive, timeout_seconds=timeout_seconds, tail=tail, env=env
                )
            if result["abnormal"]:
                return {"status": "incomplete", "reason": result["abnormal"]}
            if (
                result["code"] == 125
                and f"HYPERTRIAL_STAGING_FAILED:{result['name']}" in result["stderr"].splitlines()
            ):
                return {"status": "incomplete", "reason": "candidate staging failed"}
            if result["code"] == 0:
                return {
                    "status": "succeeded",
                    "returncode": 0,
                    "stdout": result["stdout"],
                    "stderr": "",
                    "revision": rev,
                    "tools": tools,
                }
            return {
                "status": "failed",
                "returncode": result["code"],
                "stdout": result["stdout"],
                "stderr": result["stderr"],
                "revision": rev,
                "tools": tools,
            }
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError) as exc:
            return {"status": "incomplete", "reason": str(exc)}

    def _tools(self, profile: dict) -> dict:
        image = inspect_image(colima.CONTEXT, profile["image_id"])
        if image["image_id"] != profile["image_id"]:
            raise ValueError("runner image ID differs from the pinned image")
        engine = engine_info(colima.CONTEXT)
        key = (profile["context"], profile["image_id"], tuple(sorted(profile["limits"].items())))
        with _cache_lock:
            versions = _PROBES.get(key)
        if versions is None:
            probe = self._container(
                profile, ["sh", "-c", _PROBE], source_archive({}), timeout_seconds=60
            )
            if probe["code"] != 0 or probe["abnormal"] or not probe["stdout"].strip():
                raise ValueError("runner image probe failed")
            versions = probe["stdout"].strip()
            with _cache_lock:
                _PROBES[key] = versions
        return {
            "runner": "docker",
            "image_id": image["image_id"],
            "engine_version": engine["engine_version"],
            "platform": image["platform"],
            "limits": dict(profile["limits"]),
            "versions": versions,
            "selected_python_version": versions.splitlines()[0],
        }

    def _container(
        self,
        profile: dict,
        argv: list[str],
        archive: bytes,
        *,
        timeout_seconds: int,
        tail: bool = False,
        env: dict[str, str] | None = None,
    ) -> dict:
        """Create, stage and run one container, then remove it; return its exit and output."""
        limits = profile["limits"]
        name = "hypertrial-w-" + secrets.token_hex(16)
        created = False
        extra_env = [
            arg for key, value in (env or {}).items() for arg in ("--env", f"{key}={value}")
        ]
        try:
            command = [
                "create",
                "-i",
                "--name",
                name,
                *isolation_flags(limits, {LABEL: self._instance, OWNER_LABEL: str(os.getpid())}),
                "--read-only",
                "--tmpfs",
                f"/work:rw,exec,nosuid,nodev,size={limits['work_mib']}m,mode=1777",
                "--tmpfs",
                f"/tmp:rw,exec,nosuid,nodev,size={limits['tmp_mib']}m,mode=1777",
                "--env",
                "HOME=/tmp",
                "--env",
                "TMPDIR=/tmp",
                *extra_env,
                "--workdir",
                "/work",
                "--entrypoint",
                "/bin/sh",
                profile["image_id"],
                "-c",
                ENTRY,
                "hypertrial-entry",
                name,
                *argv,
            ]
            created = True
            code, _, diagnostic = docker(colima.CONTEXT, *command)
            if code:
                raise RuntimeError(
                    "container creation failed: " + diagnostic.decode(errors="replace")[:2048]
                )
            with tempfile.TemporaryFile() as stdin:
                stdin.write(archive)
                stdin.seek(0)
                try:
                    stdout = self._execute(
                        ["docker", "--context", colima.CONTEXT, "start", "-a", "-i", name],
                        stdin=stdin,
                        timeout=timeout_seconds + 15,
                        tail=tail,
                    )
                    code, stderr = 0, ""
                except CommandFailed as exc:
                    code, stdout, stderr = exc.code, exc.stdout, exc.stderr
            return {
                "name": name,
                "code": code,
                "stdout": stdout,
                "stderr": stderr,
                "abnormal": container_state(colima.CONTEXT, name, code),
            }
        finally:
            if created:
                code, _, diagnostic = docker(colima.CONTEXT, "rm", "-f", "-v", name, timeout=20)
                if code and b"No such container" not in diagnostic:
                    raise RuntimeError(f"worker container cleanup failed ({name})")


def _sweep_orphans() -> None:
    """Remove worker containers whose owner process has exited; a crashed CLI leaves them running."""
    try:
        code, out, _ = docker(
            colima.CONTEXT,
            "ps",
            "-a",
            "--filter",
            f"label={LABEL}",
            "--format",
            '{{.ID}} {{.Label "' + OWNER_LABEL + '"}}',
            timeout=20,
        )
        if code:
            return
        for line in out.decode("ascii", "replace").splitlines():
            identifier, _, owner = line.partition(" ")
            if not owner.isdigit():
                continue
            try:
                os.kill(int(owner), 0)
            except ProcessLookupError:
                docker(colima.CONTEXT, "rm", "-f", "-v", identifier, timeout=20)
            except PermissionError:
                pass  # the owner exists under another user
    except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError):
        pass  # the runner may be down; every run reports that as incomplete
