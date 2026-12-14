"""Colima status parsing: each runner state, its drift rules and the `next` action Duke keys on."""

import json
import subprocess
from pathlib import Path

import pytest

from hypertrial import colima

FIXTURE = Path(__file__).parent / "fixtures/duke-bridge-v3.json"
RUNNING = [{"name": colima.PROFILE, "status": "Running"}]
DETAIL = {"cpu": 8, "memory": 16 * 2**30, "disk": 60 * 2**30, "docker_socket": "unix:///x.sock"}
# `findmnt -rn -o FSTYPE,TARGET` on the live hypertrial-runner VM with no containers.
VM_MOUNTS = [
    "ext4 /",
    "devtmpfs /dev",
    "proc /proc",
    "sysfs /sys",
    "securityfs /sys/kernel/security",
    "tmpfs /dev/shm",
    "devpts /dev/pts",
    "tmpfs /run",
    "tmpfs /run/lock",
    "cgroup2 /sys/fs/cgroup",
    "pstore /sys/fs/pstore",
    "efivarfs /sys/firmware/efi/efivars",
    "bpf /sys/fs/bpf",
    "autofs /proc/sys/fs/binfmt_misc",
    "mqueue /dev/mqueue",
    "debugfs /sys/kernel/debug",
    "tracefs /sys/kernel/tracing",
    "hugetlbfs /dev/hugepages",
    "fusectl /sys/fs/fuse/connections",
    "configfs /sys/kernel/config",
    "ext4 /boot",
    "vfat /boot/efi",
    "binfmt_misc /proc/sys/fs/binfmt_misc",
    "tmpfs /run/user/501",
    "iso9660 /mnt/lima-cidata",
    "ext4 /mnt/lima-colima-hypertrial-runner",
    "ext4 /var/lib/docker",
    "ext4 /var/lib/containerd",
    "ext4 /var/lib/rancher",
    "ext4 /var/lib/cni",
    "ext4 /var/lib/ramalama",
]
# Added by Docker while one container runs (`docker run -d --network none ...`); not host sharing.
DOCKER_RUNTIME = [
    "overlay /var/lib/docker/rootfs/overlayfs/dd567e3502ff",
    "overlay /mnt/lima-colima-hypertrial-runner/docker/rootfs/overlayfs/dd567e3502ff",
    "nsfs /run/docker/netns/33135dfa9f6a",
]


def scripted(
    monkeypatch,
    *,
    colima_installed=True,
    profiles=RUNNING,
    detail=DETAIL,
    endpoint="unix:///x.sock",
    mounts="unshared",
):
    def run(argv, timeout):
        if argv[0] in ("colima", "docker") and not colima_installed:
            return 127, b"", b"not found"
        if argv[:2] == ["colima", "list"]:
            if profiles is None:
                return 1, b"", b""
            return 0, b"".join(json.dumps(profile).encode() + b"\n" for profile in profiles), b""
        if argv[:2] == ["colima", "status"]:
            return (0, json.dumps(detail).encode(), b"") if detail is not None else (1, b"", b"")
        return 0, b"version 1\n", b""

    monkeypatch.setattr(colima, "_run", run)
    monkeypatch.setattr(colima, "_endpoint", lambda: endpoint)
    monkeypatch.setattr(colima, "_mounts", lambda: mounts)


@pytest.mark.parametrize(
    ("kwargs", "state", "next_action"),
    [
        ({}, "running", "none"),
        ({"colima_installed": False}, "error", "install_colima"),
        ({"profiles": []}, "missing", "start_runner"),
        ({"profiles": [{"name": colima.PROFILE, "status": "Stopped"}]}, "stopped", "start_runner"),
        ({"detail": None}, "error", "start_runner"),
        ({"endpoint": "unix:///other.sock"}, "drift", "recreate_runner"),
        ({"detail": {**DETAIL, "cpu": 2}}, "drift", "recreate_runner"),
        ({"mounts": "mounted"}, "drift", "recreate_runner"),
        ({"mounts": "unknown"}, "error", "start_runner"),
    ],
    ids=[
        "running",
        "no-colima",
        "missing",
        "stopped",
        "unreadable",
        "endpoint",
        "resources",
        "mounted",
        "unverified",
    ],
)
def test_status_names_the_next_action(monkeypatch, kwargs, state, next_action):
    scripted(monkeypatch, **kwargs)
    status = colima.status()
    assert status["state"] == state
    assert status["next"] == next_action
    assert next_action in colima.NEXT_ACTIONS


def test_running_status_reports_pinned_resources_and_unshared_mounts(monkeypatch):
    scripted(monkeypatch)
    status = colima.status()
    assert status["detail"] == "Runner is running and unshared"
    assert status["mounts"] == "unshared"
    assert status["resources"] == {"cpu": 8, "memory": 16, "disk": 60}


def test_start_refuses_an_uninstalled_colima_with_its_next_action(monkeypatch):
    scripted(monkeypatch, colima_installed=False)
    with pytest.raises(colima.RunnerError) as caught:
        colima.start()
    assert isinstance(caught.value, ValueError)
    assert caught.value.next == "install_colima"


@pytest.fixture
def vm_calls(monkeypatch):
    """Records each colima start/stop/delete call so a test can assert the VM was left alone."""
    calls = []
    monkeypatch.setattr(colima, "_colima", lambda *args, **kwargs: calls.append(args))
    return calls


def probe_results(monkeypatch, *results):
    """Each _mounts() call returns the next result; the last one repeats."""
    queue = list(results)
    monkeypatch.setattr(colima, "_mounts", lambda: queue.pop(0) if len(queue) > 1 else queue[0])


def test_start_reprobes_an_unknown_mount_probe_and_keeps_the_running_vm(monkeypatch, vm_calls):
    scripted(monkeypatch)
    probe_results(monkeypatch, "unknown", "unshared")
    assert colima.start()["state"] == "running"
    assert vm_calls == []


def test_start_refuses_with_start_runner_when_the_reprobe_is_still_unknown(monkeypatch, vm_calls):
    scripted(monkeypatch)
    probe_results(monkeypatch, "unknown", "unknown")
    with pytest.raises(colima.RunnerError) as caught:
        colima.start()
    assert caught.value.next == "start_runner"
    assert vm_calls == []


def test_start_refuses_with_recreate_when_the_reprobe_finds_host_mounts(monkeypatch, vm_calls):
    scripted(monkeypatch)
    probe_results(monkeypatch, "unknown", "mounted")
    with pytest.raises(colima.RunnerError) as caught:
        colima.start()
    assert caught.value.next == "recreate_runner"
    assert vm_calls == []


def test_start_refuses_an_unreadable_runner_without_touching_the_vm(monkeypatch, vm_calls):
    scripted(monkeypatch, detail=None)
    with pytest.raises(colima.RunnerError) as caught:
        colima.start()
    assert caught.value.next == "start_runner"
    assert vm_calls == []


def mount_probe(tmp_path, findmnt_table: str) -> str:
    """Run the probe against a fake findmnt that prints findmnt_table."""
    tools = tmp_path / "bin"
    tools.mkdir()
    table = tmp_path / "findmnt.txt"
    table.write_text(findmnt_table)
    (tools / "findmnt").write_text(f"#!/bin/sh\n/bin/cat '{table}'\n")
    (tools / "findmnt").chmod(0o755)
    result = subprocess.run(
        ["/bin/sh", "-c", colima._MOUNT_PROBE],
        env={"PATH": str(tools)},
        capture_output=True,
        text=True,
    )
    return result.stdout


@pytest.mark.parametrize(
    ("table", "expected"),
    [
        (VM_MOUNTS, "unshared"),
        (VM_MOUNTS + DOCKER_RUNTIME, "unshared"),
        (VM_MOUNTS + DOCKER_RUNTIME + ["virtiofs /Users/example /Users/example"], "mounted"),
        (VM_MOUNTS + ["fuse.sshfs /mnt/host"], "mounted"),
        (VM_MOUNTS + ["fuse.somethingnew /mnt/host"], "mounted"),
        (VM_MOUNTS + ["overlay /srv/overlay"], "mounted"),
        (VM_MOUNTS + ["nsfs /proc/1/ns/net"], "mounted"),
        ([], "unshared"),
    ],
    ids=[
        "no-containers",
        "one-container",
        "virtiofs-share",
        "sshfs",
        "unknown-fuse",
        "overlay-outside-docker",
        "nsfs-outside-docker",
        "empty",
    ],
)
def test_mount_probe_judges_host_sharing_not_docker_runtime_mounts(tmp_path, table, expected):
    assert mount_probe(tmp_path, "\n".join(table) + "\n" if table else "") == expected


@pytest.mark.parametrize(
    ("extra", "expected"),
    [
        (["overlay /tmp/containerd-mount2857381562"], "unshared"),
        (
            ["overlay /tmp/containerd-mount2857381562", "virtiofs /Users/example /Users/example"],
            "mounted",
        ),
    ],
    ids=["containerd-build-mount", "containerd-build-mount-with-host-share"],
)
def test_mount_probe_allows_containerd_build_mounts_but_not_host_shares(tmp_path, extra, expected):
    assert mount_probe(tmp_path, "\n".join(VM_MOUNTS + extra) + "\n") == expected


def test_mount_probe_is_unknown_when_findmnt_is_unavailable(tmp_path):
    result = subprocess.run(
        ["/bin/sh", "-c", colima._MOUNT_PROBE],
        env={"PATH": str(tmp_path)},
        capture_output=True,
        text=True,
    )
    assert result.stdout == "unknown"


def test_stop_reports_a_failed_container_removal(monkeypatch):
    def run(argv, timeout):
        if argv[:2] == ["colima", "list"]:
            return 0, json.dumps({"name": colima.PROFILE, "status": "Running"}).encode(), b""
        if argv[:2] == ["colima", "status"]:
            return 0, json.dumps(DETAIL).encode(), b""
        if "ps" in argv:
            return 0, b"abc\n", b""
        if "rm" in argv:
            return 1, b"", b"device busy"
        return 0, b"", b""

    monkeypatch.setattr(colima, "_run", run)
    monkeypatch.setattr(colima, "_endpoint", lambda: "unix:///x.sock")
    monkeypatch.setattr(colima, "_mounts", lambda: "unshared")
    with pytest.raises(ValueError, match="could not be removed"):
        colima.stop()


def test_a_socket_reached_through_a_linked_home_is_not_drift(monkeypatch, tmp_path):
    real = tmp_path / "real"
    (real / "hypertrial-runner").mkdir(parents=True)
    (real / "hypertrial-runner" / "docker.sock").touch()
    linked = tmp_path / "linked"
    linked.symlink_to(real, target_is_directory=True)
    scripted(
        monkeypatch,
        detail={**DETAIL, "docker_socket": f"unix://{linked}/hypertrial-runner/docker.sock"},
        endpoint=f"unix://{real}/hypertrial-runner/docker.sock",
    )
    assert colima.status()["state"] == "running"
    scripted(
        monkeypatch,
        detail={**DETAIL, "docker_socket": f"unix://{linked}/other/docker.sock"},
        endpoint=f"unix://{real}/hypertrial-runner/docker.sock",
    )
    assert colima.status()["state"] == "drift"


def test_status_matches_the_runner_examples_in_the_bridge_fixture(monkeypatch):
    examples = json.loads(FIXTURE.read_text())["examples"]
    scripted(monkeypatch, profiles=[])
    assert colima.status() == examples["runnerStatusMissing"]
    scripted(monkeypatch)
    assert colima.status() == examples["runnerStatusRunning"]


def test_an_unknown_resource_is_omitted_not_sent_as_null(monkeypatch):
    scripted(monkeypatch, detail={**DETAIL, "cpu": None})
    status = colima.status()
    assert status["resources"] == {"memory": 16, "disk": 60}
    assert status["state"] == "running" and status["next"] == "none"  # unknown is not drift


def test_no_known_resource_reports_no_resources_and_is_not_drift(monkeypatch):
    scripted(monkeypatch, detail={"docker_socket": "unix:///x.sock"})
    status = colima.status()
    assert status["resources"] == {}
    assert status["state"] == "running" and status["next"] == "none"


def test_a_known_resource_that_differs_is_drift(monkeypatch):
    scripted(monkeypatch, detail={**DETAIL, "cpu": 2})
    status = colima.status()
    assert status["state"] == "drift" and status["next"] == "recreate_runner"


VERSION_CALLS = [["colima", "version"], ["docker", "--version"], ["docker", "buildx", "version"]]


def test_tool_versions_are_read_once_while_liveness_is_read_every_call(monkeypatch):
    scripted(monkeypatch)
    real_run = colima._run
    calls = []

    def counting(argv, timeout):
        calls.append(argv)
        return real_run(argv, timeout)

    monkeypatch.setattr(colima, "_run", counting)
    assert colima.status()["state"] == "running"
    assert colima.status()["state"] == "running"
    assert [argv for argv in calls if argv in VERSION_CALLS] == VERSION_CALLS
    assert calls.count(["colima", "list", "--json"]) == 2


def test_a_vm_that_stops_between_calls_is_reported(monkeypatch):
    scripted(monkeypatch)
    assert colima.status()["state"] == "running"
    scripted(monkeypatch, profiles=[{"name": colima.PROFILE, "status": "Stopped"}])
    assert colima.status()["state"] == "stopped"
