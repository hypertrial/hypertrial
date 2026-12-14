"""The dedicated Colima VM that runs Hypertrial's Docker runner: status, start and stop.

Host mounts are judged only by the VM's own mount table (findmnt), never by colima.yaml,
which reports `mounts: null` even when Colima was started with `--mount none`.
"""

import json
import os
import subprocess
import threading

from . import process

PROFILE = "hypertrial-runner"
CONTEXT = "colima-hypertrial-runner"
RESOURCES = {"cpu": 8, "memory": 16, "disk": 60}  # GiB, as passed to colima start
# The operator's next action, for Duke to key on; detail text is for people only.
NEXT_ACTIONS = (
    "install_colima",
    "start_runner",
    "recreate_runner",
    "build_image",
    "build_lean_image",
    "build_z3_image",
    "none",
)
_LABELS = ("org.hypertrial.worker",)
_OUTPUT_LIMIT = 1024 * 1024
# Allowlist of the VM's own filesystem types (checked on the live runner). Any other type is a host share
# unless Docker mounted it: a container's overlay rootfs or network namespace (checked on the live runner), or
# containerd's transient overlay for an image build (/tmp/containerd-mount*). Host shares are never overlay.
_SYSTEM_FSTYPES = (
    "autofs binfmt_misc bpf cgroup2 configfs debugfs devpts devtmpfs efivarfs ext4 fusectl hugetlbfs "
    "iso9660 mqueue proc pstore securityfs sysfs tmpfs tracefs vfat"
).split()
_MOUNT_PROBE = (
    "out=$(findmnt -rn -o FSTYPE,TARGET) || { printf unknown; exit 0; }; bad=; "
    "while read -r t m; do case $t in '' | " + "|".join(_SYSTEM_FSTYPES) + ") ;; "
    "overlay) case $m in /var/lib/docker/* | /mnt/lima-colima-hypertrial-runner/docker/* | /tmp/containerd-mount*) ;; *) bad=1 ;; esac ;; "
    "nsfs) case $m in /run/docker/netns/*) ;; *) bad=1 ;; esac ;; "
    "*) bad=1 ;; esac; done <<EOF\n$out\nEOF\n"
    'if [ -n "$bad" ]; then printf mounted; else printf unshared; fi'
)


def _run(argv: list[str], timeout: int) -> tuple[int, bytes, bytes]:
    try:
        return process.run(argv, timeout=timeout, output_limit=_OUTPUT_LIMIT)
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as exc:
        return 127, b"", str(exc).encode()


# Successful version reads only. A tool's version cannot change within one process.
_VERSIONS: dict[tuple[str, ...], str] = {}
_versions_lock = threading.Lock()


def _first_line(argv: list[str]) -> str:
    key = tuple(argv)
    with _versions_lock:
        if key in _VERSIONS:
            return _VERSIONS[key]
    code, out, _ = _run(argv, 10)
    lines = out.decode("utf-8", "replace").strip().splitlines()
    if code != 0 or not lines:
        return "unavailable"  # never cached: a tool installed later must be seen
    with _versions_lock:
        _VERSIONS[key] = lines[0]
    return lines[0]


def _mounts() -> str:
    code, out, _ = _run(["colima", "--profile", PROFILE, "ssh", "--", "sh", "-c", _MOUNT_PROBE], 15)
    value = out.decode("ascii", "replace").strip()
    return value if code == 0 and value in ("unshared", "mounted") else "unknown"


class RunnerError(ValueError):
    """A runner preflight failure. `next` names the operator's next action (see NEXT_ACTIONS)."""

    def __init__(self, message: str, next_action: str) -> None:
        super().__init__(message)
        self.next = next_action


def _state(
    detail: str,
    state: str,
    mounts: str,
    versions: dict,
    resources: dict | None = None,
    next_action: str = "none",
) -> dict:
    return {
        "state": state,
        "resources": dict(RESOURCES) if resources is None else resources,
        "mounts": mounts,
        "versions": versions,
        "detail": detail,
        "next": next_action,
    }


def _profiles() -> list[dict] | None:
    # colima list --json prints one object per line.
    code, out, _ = _run(["colima", "list", "--json"], 15)
    if code:
        return None
    try:
        return [json.loads(line) for line in out.splitlines() if line.strip()]
    except ValueError:
        return None


def status() -> dict:
    versions = {
        "colima": _first_line(["colima", "version"]),
        "docker": _first_line(["docker", "--version"]),
        "buildx": _first_line(["docker", "buildx", "version"]),
    }
    profiles = _profiles()
    if profiles is None:
        return _state(
            "Colima is unavailable: install Colima and the Docker CLI",
            "error",
            "unknown",
            versions,
            next_action="install_colima",
        )
    entry = next((item for item in profiles if item.get("name") == PROFILE), None)
    if entry is None:
        return _state(
            "Runner is not created: hypertrial runner start",
            "missing",
            "unknown",
            versions,
            next_action="start_runner",
        )
    if entry.get("status") != "Running":
        return _state(
            "Runner is stopped: hypertrial runner start",
            "stopped",
            "unknown",
            versions,
            next_action="start_runner",
        )
    code, out, _ = _run(["colima", "status", PROFILE, "--json"], 15)
    try:
        detail = json.loads(out) if code == 0 else None
    except ValueError:
        detail = None
    if not isinstance(detail, dict):
        return _state(
            "Runner status could not be read: hypertrial runner start",
            "error",
            "unknown",
            versions,
            next_action="start_runner",
        )
    # An unknown value is omitted rather than sent as null, and it is not drift (see below).
    observed = {
        "cpu": detail.get("cpu"),
        "memory": _gib(detail.get("memory")),
        "disk": _gib(detail.get("disk")),
    }
    resources = {key: value for key, value in observed.items() if isinstance(value, int)}
    endpoint = _endpoint()
    mounts = _mounts()
    if endpoint is None or _socket(endpoint) != _socket(detail.get("docker_socket")):
        return _state(
            "Docker context does not match the runner VM: hypertrial runner start --recreate",
            "drift",
            mounts,
            versions,
            resources,
            next_action="recreate_runner",
        )
    # Only a known value that differs from the pin is drift; an unknown one is not grounds to recreate.
    differs = any(resources.get(key, pinned) != pinned for key, pinned in RESOURCES.items())
    if differs or mounts == "mounted":
        return _state(
            "Runner configuration differs from the pinned resources or has host mounts: "
            "hypertrial runner start --recreate",
            "drift",
            mounts,
            versions,
            resources,
            next_action="recreate_runner",
        )
    if mounts != "unshared":
        return _state(
            "Runner host mounts could not be verified: hypertrial runner start",
            "error",
            mounts,
            versions,
            resources,
            next_action="start_runner",
        )
    return _state("Runner is running and unshared", "running", "unshared", versions, resources)


def _gib(value: object) -> int | None:
    return round(value / 2**30) if isinstance(value, int) else None


def _endpoint() -> str | None:
    code, out, _ = _run(
        [
            "docker",
            "context",
            "inspect",
            CONTEXT,
            "--format",
            '{{(index .Endpoints "docker").Host}}',
        ],
        10,
    )
    value = out.decode("utf-8", "replace").strip()
    return value if code == 0 and value.startswith("unix:///") else None


def _socket(endpoint: object) -> str | None:
    """A unix endpoint's socket path with symlinks resolved, so a home reached through a link names the same socket."""
    if not isinstance(endpoint, str) or not endpoint.startswith("unix:///"):
        return None
    return os.path.realpath(endpoint.removeprefix("unix://"))


def start(*, recreate: bool = False) -> dict:
    current = status()
    if current["state"] == "error" and current["mounts"] == "unknown" and not recreate:
        # A failed mount probe (e.g. a transient ssh error) is not drift: probe again before refusing.
        current = status()
    if current["state"] in ("drift", "error") and not recreate:
        raise RunnerError(current["detail"], current["next"])
    if recreate and current["state"] != "missing":
        _colima("delete", "--force", PROFILE)
    if current["state"] in ("missing", "drift", "error") or recreate:
        _colima(
            "start",
            PROFILE,
            "--runtime",
            "docker",
            "--vm-type",
            "vz",
            "--arch",
            "aarch64",
            "--cpu",
            str(RESOURCES["cpu"]),
            "--memory",
            str(RESOURCES["memory"]),
            "--disk",
            str(RESOURCES["disk"]),
            "--mount",
            "none",
            "--port-forwarder",
            "none",
            "--activate=false",
            timeout=1800,
        )
    elif current["state"] == "stopped":
        _colima("start", PROFILE, "--activate=false", timeout=1800)
    result = status()
    if result["state"] != "running":
        raise RunnerError(result["detail"], result["next"])
    return result


def stop() -> dict:
    current = status()
    if current["state"] in ("running", "drift", "error"):
        for label in _LABELS:
            code, out, err = _run(
                ["docker", "--context", CONTEXT, "ps", "-aq", "--filter", f"label={label}"], 30
            )
            if code:
                raise ValueError(
                    "runner containers could not be listed: "
                    + err.decode("utf-8", "replace")[-400:]
                )
            ids = out.split()
            if ids:
                code, _, err = _run(
                    ["docker", "--context", CONTEXT, "rm", "-f", "-v", *(i.decode() for i in ids)],
                    60,
                )
                if code and b"No such container" not in err:
                    raise ValueError(
                        "runner containers could not be removed: "
                        + err.decode("utf-8", "replace")[-400:]
                    )
        _colima("stop", PROFILE, timeout=300)
    elif current["state"] == "stopped":
        return current
    return status()


def _colima(*args: str, timeout: int = 120) -> bytes:
    code, out, err = _run(["colima", *args], timeout)
    if code:
        raise ValueError(f"colima {args[0]} failed: " + err.decode("utf-8", "replace")[-400:])
    return out
