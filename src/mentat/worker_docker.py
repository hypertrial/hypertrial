"""Candidate execution in the Docker runner: one fresh, read-only, network-less container per command.

The committed tree is streamed into the container on stdin, so no .git, untracked file or host
mount reaches it. Results are returned in the shapes the autonomy controller already consumes.
"""

import base64
import hashlib
import io
import json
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
from .autonomy_runtime import REPRODUCE, Cancellable, CommandFailed, source_tree
from .runner import container_state, docker, engine_info, inspect_image, isolation_flags

LABEL = "org.hypertrial.mentat.worker"
OWNER_LABEL = "org.hypertrial.mentat.owner_pid"
# Runs as /bin/sh -c ENTRY mentat-entry <name> <argv...>. Staging failures print a marker that
# names this container, so only the runner's own staging failure maps to incomplete.
ENTRY = (
    'n=$1; shift; '
    'tar -x -o -f - -C /work || { echo "MENTAT_STAGING_FAILED:$n" >&2; exit 125; }; '
    'for l in /opt/mentat/link/.[!.]* /opt/mentat/link/*; do '
    '[ -e "$l" ] || [ -L "$l" ] || continue; b=${l##*/}; '
    'if [ -e "/work/$b" ] || [ -L "/work/$b" ]; then echo "MENTAT_STAGING_FAILED:$n" >&2; exit 125; fi; '
    'ln -s "$l" "/work/$b" || { echo "MENTAT_STAGING_FAILED:$n" >&2; exit 125; }; '
    'done; '
    'cd /work && exec "$@"'
)
# Prints the interpreter and architecture; a missing python3 is reported rather than failing the probe.
_PROBE = '(python3 --version 2>&1 || echo "python3 unavailable"); uname -m'


def runner_ready(config: dict) -> None:
    """Raise RunnerError unless a runner image is pinned and the runner VM is running and unshared."""
    if not config["runner"]["image"]:
        raise colima.RunnerError("No pinned image: mentat image build --pin", "build_image")
    runner_unshared()


def runner_unshared() -> None:
    """Probe the runner VM now; raise RunnerError unless it is running with no host mounts."""
    state = colima.status()
    if state["state"] != "running" or state["mounts"] != "unshared":
        raise colima.RunnerError(state["detail"], state["next"])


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
                raise ValueError(f"candidate path is too long for the USTAR source archive: {path}") from exc
    return buffer.getvalue()


class DockerWorker(Cancellable):
    """Runs commands in containers of the pinned image, one at a time, with no network."""

    def __init__(self, expected_profile: dict | None = None) -> None:
        super().__init__()
        self.expected_profile = dict(expected_profile) if expected_profile is not None else None
        # one container at a time: two full test suites at once exhausted the 6 GiB VM
        self._guest = threading.Lock()
        self._instance = uuid.uuid4().hex
        self._probes: dict[str, str] = {}
        self._runner_checked = False
        _sweep_orphans()

    def diagnostics(self) -> dict:
        state = colima.status()
        if state["state"] != "running" or state["mounts"] != "unshared":
            return {"status": "incomplete", "reason": state["detail"], "runner": state}
        if self.expected_profile is None:
            return {"status": "incomplete", "reason": "no pinned image", "runner": state}
        try:
            image = inspect_image(colima.CONTEXT, self.expected_profile["image_id"])
            return {"status": "ready", "runner": state, "image_id": image["image_id"],
                    **engine_info(colima.CONTEXT)}
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError) as exc:
            return {"status": "incomplete", "reason": str(exc), "runner": state}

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

    def run(self, repo: Path, rev: str, argv: list[str], *, timeout_seconds: int = 600) -> dict:
        if not isinstance(argv, list) or not argv or not all(isinstance(a, str) and a and "\0" not in a for a in argv):
            raise ValueError("argv must contain nonempty strings")
        if type(timeout_seconds) is not int or not 1 <= timeout_seconds <= 7200:
            raise ValueError("invalid worker timeout")
        if not re.fullmatch(r"[0-9a-f]{40,64}", rev):
            raise ValueError("worker revision must be an immutable commit hash")
        profile = self.expected_profile
        if profile is None or profile.get("runner") != "docker" or profile.get("context") != colima.CONTEXT:
            return {"status": "incomplete", "reason": "worker profile is not the pinned Docker runner"}
        try:
            # One full probe per worker: each run creates its own DockerWorker, so every run is re-probed.
            if not self._runner_checked:
                runner_unshared()
                self._runner_checked = True
            gitio.verify_revision(repo, rev)
            archive = source_archive(source_tree(repo, rev))
            with self._guest:
                with self._lock:
                    if self._cancelled:
                        raise RuntimeError("operation cancelled")
                tools = self._tools(profile)
                result = self._container(profile, argv, archive, timeout_seconds=timeout_seconds)
            if result["abnormal"]:
                return {"status": "incomplete", "reason": result["abnormal"]}
            if result["code"] == 125 and f"MENTAT_STAGING_FAILED:{result['name']}" in result["stderr"].splitlines():
                return {"status": "incomplete", "reason": "candidate staging failed"}
            if result["code"] == 0:
                return {"status": "succeeded", "returncode": 0, "stdout": result["stdout"], "stderr": "",
                        "revision": rev, "tools": tools}
            return {"status": "failed", "returncode": result["code"], "stdout": result["stdout"],
                    "stderr": result["stderr"], "revision": rev, "tools": tools}
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError) as exc:
            return {"status": "incomplete", "reason": str(exc)}

    def _tools(self, profile: dict) -> dict:
        image = inspect_image(colima.CONTEXT, profile["image_id"])
        if image["image_id"] != profile["image_id"]:
            raise ValueError("runner image ID differs from the pinned image")
        engine = engine_info(colima.CONTEXT)
        if profile["image_id"] not in self._probes:
            probe = self._container(profile, ["sh", "-c", _PROBE], source_archive({}), timeout_seconds=60)
            if probe["code"] != 0 or probe["abnormal"] or not probe["stdout"].strip():
                raise ValueError("runner image probe failed")
            self._probes[profile["image_id"]] = probe["stdout"].strip()
        versions = self._probes[profile["image_id"]]
        return {"runner": "docker", "image_id": image["image_id"], "engine_version": engine["engine_version"],
                "platform": image["platform"], "limits": dict(profile["limits"]), "versions": versions,
                "selected_python_version": versions.splitlines()[0]}

    def _container(self, profile: dict, argv: list[str], archive: bytes, *, timeout_seconds: int) -> dict:
        """Create, stage and run one container, then remove it; return its exit and output."""
        limits = profile["limits"]
        name = "mentat-w-" + secrets.token_hex(16)
        created = False
        try:
            command = [
                "create", "-i", "--name", name,
                *isolation_flags(limits, {LABEL: self._instance, OWNER_LABEL: str(os.getpid())}),
                "--read-only",
                "--tmpfs", f"/work:rw,exec,nosuid,nodev,size={limits['work_mib']}m,mode=1777",
                "--tmpfs", f"/tmp:rw,exec,nosuid,nodev,size={limits['tmp_mib']}m,mode=1777",
                "--env", "HOME=/tmp", "--env", "TMPDIR=/tmp", "--workdir", "/work",
                "--entrypoint", "/bin/sh", profile["image_id"], "-c", ENTRY, "mentat-entry", name, *argv,
            ]
            created = True
            code, _, diagnostic = docker(colima.CONTEXT, *command)
            if code:
                raise RuntimeError("container creation failed: " + diagnostic.decode(errors="replace")[:2048])
            with tempfile.TemporaryFile() as stdin:
                stdin.write(archive)
                stdin.seek(0)
                try:
                    stdout = self._execute(
                        ["docker", "--context", colima.CONTEXT, "start", "-a", "-i", name],
                        stdin=stdin, timeout=timeout_seconds + 15,
                    )
                    code, stderr = 0, ""
                except CommandFailed as exc:
                    code, stdout, stderr = exc.code, exc.stdout, exc.stderr
            return {"name": name, "code": code, "stdout": stdout, "stderr": stderr,
                    "abnormal": container_state(colima.CONTEXT, name, code)}
        finally:
            if created:
                code, _, diagnostic = docker(colima.CONTEXT, "rm", "-f", "-v", name, timeout=20)
                if code and b"No such container" not in diagnostic:
                    raise RuntimeError(f"worker container cleanup failed ({name})")

    def reproduce(self, repo: Path, rev: str, evidence: dict, *, timeout_seconds: int = 600) -> dict:
        """Reproduce an original source counterexample in isolated CPython."""
        return self._replay_witness(repo, rev, evidence, repair=False, timeout_seconds=timeout_seconds)

    def verify_repair(self, repo: Path, rev: str, evidence: dict, *, timeout_seconds: int = 600) -> dict:
        """Replay the original counterexample and check the repaired postcondition."""
        return self._replay_witness(repo, rev, evidence, repair=True, timeout_seconds=timeout_seconds)

    def _replay_witness(self, repo: Path, rev: str, evidence: dict, *, repair: bool, timeout_seconds: int) -> dict:
        try:
            if evidence.get("status") != "counterexample":
                raise ValueError("source evidence is not a counterexample")
            identity = evidence["source_identity"]
            contract = evidence["contract"]
            original_rev = gitio.verify_revision(repo, identity["revision"])
            original = gitio.read_file(repo, original_rev, identity["path"])
            if hashlib.sha256(original).hexdigest() != identity["source_sha256"]:
                raise ValueError("original counterexample source hash differs")
            if not repair and original_rev != rev:
                raise ValueError("counterexample revision differs")
            gitio.verify_revision(repo, rev)
            raw = gitio.read_file(repo, rev, identity["path"])
            digest = hashlib.sha256(raw).hexdigest()
            data = {"source": base64.b64encode(raw).decode(), "sha256": digest, "function": identity["function"], "inputs": contract["inputs"], "requires": contract["requires"], "ensures": contract["ensures"], "witness": evidence["counterexample"], "expect_post": repair}
            payload = base64.b64encode(json.dumps(data, allow_nan=False).encode()).decode()
            result = self.run(repo, rev, ["python3", "-I", "-S", "-c", REPRODUCE, payload], timeout_seconds=timeout_seconds)
            if result.get("status") != "succeeded" or result.get("returncode") != 0 or not result.get("tools"):
                return {"status": "incomplete", "reason": "isolated witness replay did not complete", "worker_result": result}
            output = json.loads(result["stdout"])
            if output.get("status") != "passed" or output.get("source_sha256") != digest or output.get("witness") != evidence["counterexample"] or output.get("postcondition") is not repair:
                raise ValueError("witness replay output mismatch")
            common = {**output, "revision": rev, "evidence_id": evidence.get("id"), "inputs": evidence["counterexample"], "precondition": True, "tools": result["tools"]}
            if repair:
                return {**common, "postcondition": True, "method": "protected-runtime-repair"}
            return {**common, "violated": True, "method": "protected-runtime-reproduction"}
        except (KeyError, TypeError, ValueError, OSError) as exc:
            return {"status": "incomplete", "reason": str(exc)}


def _sweep_orphans() -> None:
    """Remove worker containers whose owner process has exited; a crashed CLI leaves them running."""
    try:
        code, out, _ = docker(
            colima.CONTEXT, "ps", "-a", "--filter", f"label={LABEL}", "--format",
            '{{.ID}} {{.Label "' + OWNER_LABEL + '"}}', timeout=20,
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
