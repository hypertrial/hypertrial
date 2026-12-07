"""Test doubles shared across the suite."""

import io
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

from mentat import colima, gitio
from mentat.autonomy_config import default_config
from mentat.autonomy_policy import worker_profile
from mentat.autonomy_runtime import source_tree


class FakeWorker:
    """Stands in for DockerWorker.run: runs argv in a temporary checkout of rev on this host."""

    def __init__(self) -> None:
        self._cancelled = False
        self.expected_profile = None

    def diagnostics(self) -> dict:
        return {"status": "ready", "runner": {"state": "fake"}}

    def cancel_all(self) -> None:
        self._cancelled = True

    def run(self, repo: Path, rev: str, argv: list[str], *, timeout_seconds: int = 600) -> dict:
        if not isinstance(argv, list) or not argv or not all(isinstance(a, str) and a and "\0" not in a for a in argv):
            raise ValueError("argv must contain nonempty strings")
        if type(timeout_seconds) is not int or not 1 <= timeout_seconds <= 7200:
            raise ValueError("invalid worker timeout")
        if not re.fullmatch(r"[0-9a-f]{40,64}", rev):
            raise ValueError("worker revision must be an immutable commit hash")
        gitio.verify_revision(repo, rev)
        if self._cancelled:
            return {"status": "incomplete", "reason": "operation cancelled"}
        tools = {"runner": "fake"}
        with tempfile.TemporaryDirectory(prefix="fake-worker-") as temp:
            root = Path(temp)
            for name, (mode, data) in source_tree(repo, rev).items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                if mode == 0o120000:
                    os.symlink(data.decode(), path)
                    continue
                path.write_bytes(data)
                path.chmod(0o755 if mode & 0o111 else 0o644)
            try:
                done = subprocess.run(
                    argv, cwd=root, capture_output=True, timeout=timeout_seconds, check=False
                )
            except subprocess.TimeoutExpired:
                return {"status": "incomplete", "reason": "timed out"}
            except OSError as exc:
                return {"status": "incomplete", "reason": str(exc)}
        stdout = done.stdout.decode("utf-8", "replace")
        if done.returncode == 0:
            return {"status": "succeeded", "returncode": 0, "stdout": stdout, "stderr": "",
                    "revision": rev, "tools": tools}
        return {"status": "failed", "returncode": done.returncode, "stdout": stdout,
                "stderr": done.stderr.decode("utf-8", "replace"), "revision": rev, "tools": tools}


PINNED_IMAGE = "sha256:" + "a" * 64


def pinned(config: dict) -> dict:
    """A workspace config with the runner image pinned, as `mentat image build --pin` writes it."""
    return {**config, "runner": {**config["runner"], "image": PINNED_IMAGE}}


# The worker_profile that pin_policy stores for the pinned runner; check_policy refuses any other.
DOCKER_PROFILE = worker_profile(pinned(default_config(Path("/nonexistent"))))


def stored_policy(policy: dict) -> dict:
    """A hand-written policy as pin_policy stores it, with the pinned Docker worker profile."""
    return {**policy, "worker_profile": DOCKER_PROFILE}


FAKE_CONTEXT = "fake-runner"
FAKE_IMAGE_ID = "sha256:" + "b" * 64
FAKE_DOCKER_IMAGE = "example/test@sha256:" + "0" * 64


class FakeEngine:
    """Stands in for the Docker engine: each container's argv runs on this host inside its own root."""

    def __init__(self, root: Path) -> None:
        self.root = root
        root.mkdir(parents=True, exist_ok=True)
        self.containers = {}

    def __call__(self, context, *args, timeout=30, input_file=None, **_):
        assert context in (FAKE_CONTEXT, colima.CONTEXT), context
        if args[0] == "info":
            return 0, b"linux/arm64 29.0.0 true true true", b""
        if args[:2] == ("image", "inspect"):
            return 0, f"{FAKE_IMAGE_ID} linux/arm64 {{}}".encode(), b""
        if args[0] == "ps":  # the worker sweeps orphans at start; the fake keeps no labelled containers
            return 0, b"", b""
        if args[0] == "create":
            return self._create(args)
        if args[0] == "cp" and args[1] == "-":
            root = self.containers[args[2].split(":", 1)[0]]["root"]
            with tarfile.open(fileobj=input_file) as archive:
                archive.extractall(root, filter="tar")
            return 0, b"", b""
        if args[0] == "cp":
            name, source = args[1].split(":", 1)
            path = self.containers[name]["root"] / source.lstrip("/")
            if not path.is_file():
                return 1, b"", b"no such file"
            data = path.read_bytes()
            buffer = io.BytesIO()
            with tarfile.open(fileobj=buffer, mode="w") as tar:
                item = tarfile.TarInfo(path.name)
                item.size = len(data)
                tar.addfile(item, io.BytesIO(data))
            return 0, buffer.getvalue(), b""
        if args[0] == "start":
            return self._start(args[-1], timeout)
        if args[0] == "inspect":
            container = self.containers[args[-1]]
            state = {"Status": "exited", "ExitCode": container["code"], "OOMKilled": False, "Error": ""}
            return 0, json.dumps(state).encode(), b""
        if args[0] == "rm":
            container = self.containers.pop(args[-1], None)
            if container is None:
                return 1, b"", b"No such container"
            shutil.rmtree(container["root"], ignore_errors=True)
            return 0, b"", b""
        raise AssertionError(f"unexpected docker call: {args}")

    def _create(self, args):
        name = args[args.index("--name") + 1]
        env = dict(args[i + 1].split("=", 1) for i, arg in enumerate(args) if arg == "--env")
        entry = args.index("--entrypoint")
        root = self.root / name
        root.mkdir(parents=True)
        self.containers[name] = {
            "root": root,
            "env": env,
            "workdir": args[args.index("--workdir") + 1],
            "command": [args[entry + 1], *args[entry + 3 :]],
            "code": None,
        }
        return 0, name.encode(), b""

    def _start(self, name, timeout):
        container = self.containers[name]
        root = str(container["root"])

        def host(value):
            return value.replace("/mentat/", root + "/mentat/")

        env = {
            "PATH": os.environ["PATH"],
            "HOME": root,
            **{key: host(value) for key, value in container["env"].items() if key != "PATH"},
        }
        try:
            done = subprocess.run(
                [host(arg) for arg in container["command"]],
                cwd=host(container["workdir"]),
                env=env,
                capture_output=True,
                timeout=timeout,
                check=False,
            )
        except subprocess.TimeoutExpired as exc:
            raise ValueError("Docker command failed: timed out") from exc
        container["code"] = done.returncode
        return done.returncode, done.stdout, done.stderr
