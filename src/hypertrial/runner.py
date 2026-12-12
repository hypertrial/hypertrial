"""Docker runner helpers: one `docker` client wrapper, engine and image checks, and isolation flags."""

from __future__ import annotations

import json
import os
import platform
import re
import subprocess

from . import colima, process

_MAX_OUTPUT = 1024 * 1024
_DOCKER_PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"


def _absolute_search_path(path: str, default: str) -> str:
    # A relative entry would resolve tools from the staged candidate directory.
    return (
        os.pathsep.join(part for part in path.split(os.pathsep) if os.path.isabs(part)) or default
    )


def _process(argv, *, cwd=None, env=None, timeout=30, input_file=None, output_limit=_MAX_OUTPUT):
    return process.run(
        argv,
        cwd=cwd,
        env=env,
        timeout=timeout,
        stdin=input_file,
        output_limit=output_limit,
    )


def docker(context, *args, timeout=30, input_file=None, output_limit=_MAX_OUTPUT):
    try:
        return _process(
            ["docker", "--context", context, *args],
            timeout=timeout,
            input_file=input_file,
            output_limit=output_limit,
        )
    except (OSError, subprocess.SubprocessError, TimeoutError, RuntimeError) as exc:
        raise ValueError(f"Docker command failed: {exc}") from exc


def local_context() -> str:
    """The runner VM's Docker context, once its VM is running and unshared."""
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("Docker runner requires macOS on Apple silicon")
    state = colima.status()
    if state["state"] != "running" or state["mounts"] != "unshared":
        raise colima.RunnerError(state["detail"], state["next"])
    return colima.CONTEXT


def engine_info(context: str) -> dict:
    """The engine must be linux/arm64 and enforce memory, CPU and process limits."""
    code, output, _ = docker(
        context,
        "info",
        "--format",
        "{{.OSType}}/{{.Architecture}} {{.ServerVersion}} {{.MemoryLimit}} {{.CPUCfsQuota}} {{.PidsLimit}}",
        timeout=20,
    )
    engine = output.split()
    if code or len(engine) != 5 or engine[0] not in (b"linux/aarch64", b"linux/arm64"):
        raise ValueError("Docker engine must run Linux on arm64")
    if engine[2:] != [b"true", b"true", b"true"]:
        raise ValueError("Docker engine must enforce memory, CPU, and process limits")
    return {"platform": engine[0].decode("ascii"), "engine_version": engine[1].decode("ascii")}


def inspect_image(context: str, reference: str) -> dict:
    """Validate a local image by ID or digest: linux/arm64 and no declared volumes."""
    code, output, _ = docker(
        context,
        "image",
        "inspect",
        "--format",
        "{{.Id}} {{.Os}}/{{.Architecture}} {{json .Config}}",
        reference,
        timeout=20,
    )
    if code:
        raise ValueError(f"Docker image is unavailable: {reference}")
    try:
        image_id, image_platform, config = output.decode("ascii").rstrip("\n").split(" ", 2)
        config = json.loads(config) or {}
    except (UnicodeDecodeError, ValueError, TypeError) as exc:
        raise ValueError("Could not inspect Docker image") from exc
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", image_id):
        raise ValueError("invalid image ID")
    if image_platform != "linux/arm64":
        raise ValueError("Docker image must be linux/arm64")
    # Docker 29 omits an empty Volumes key, so a missing key means no volumes.
    if config.get("Volumes"):
        raise ValueError("Docker image must not declare volumes")
    image_path = next(
        (
            value.removeprefix("PATH=")
            for value in config.get("Env") or []
            if value.startswith("PATH=")
        ),
        _DOCKER_PATH,
    )
    return {
        "image_id": image_id,
        "platform": image_platform,
        "path": _absolute_search_path(image_path, _DOCKER_PATH),
    }


def isolation_flags(limits: dict, labels: dict[str, str]) -> list[str]:
    """Flags for containers Hypertrial runs itself (workers, proof steps, image probes): no network, no privilege, bounded resources. `docker build` does not use them and has network access."""
    memory = f"{limits['memory_mib']}m"
    flags = [
        "--network",
        "none",
        "--pull",
        "never",
        "--no-healthcheck",
        "--log-driver",
        "none",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        "65534:65534",
        "--cpus",
        str(limits["cpus"]),
        "--memory",
        memory,
        "--memory-swap",
        memory,
        "--pids-limit",
        str(limits["pids"]),
    ]
    for key, value in labels.items():
        flags += ["--label", f"{key}={value}"]
    return flags


def container_state(context: str, name: str, code: int) -> str | None:
    """Why a finished container did not exit normally with `code`, or None when it did."""
    inspect_code, output, _ = docker(context, "inspect", "--format", "{{json .State}}", name)
    state = json.loads(output) if not inspect_code else {}
    if state.get("OOMKilled"):
        return "candidate exceeded its memory limit"
    if state.get("Error"):
        return "candidate container error: " + str(state["Error"])[:200]
    if state.get("Status") != "exited" or state.get("ExitCode") != code:
        return "candidate container did not exit normally"
    return None
