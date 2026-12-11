"""Probes of the real Docker runner: isolation, limits, cancellation and the source boundary."""

import subprocess
import threading
import time

import pytest

from hypertrial import colima, image
from hypertrial.runner import docker
from hypertrial.worker_docker import DockerWorker

pytestmark = pytest.mark.docker

LIMITS = {"cpus": 4, "memory_mib": 6144, "pids": 512, "work_mib": 3072, "tmp_mib": 1024}
DOCKERFILE = (
    "FROM alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412\n"
    "RUN apk add --no-cache python3\n"
    "USER 65534:65534\n"
    "COPY . /src\n"
)


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


@pytest.fixture(scope="session")
def runner_repo(tmp_path_factory):
    """A committed repository with one untracked file, and the runner image built from it."""
    repo = tmp_path_factory.mktemp("runner") / "repo"
    (repo / ".hypertrial").mkdir(parents=True)
    (repo / ".hypertrial" / "Dockerfile").write_text(DOCKERFILE)
    (repo / "tracked.txt").write_text("tracked\n")
    git(repo, "init", "-q")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "base")
    (repo / "untracked.txt").write_text("untracked\n")
    built = image.build(repo, image.resolve_revision(repo))
    return repo, image.resolve_revision(repo), built["imageId"]


def worker_for(image_id, **limits):
    profile = {
        "runner": "docker",
        "context": colima.CONTEXT,
        "image_id": image_id,
        "limits": {**LIMITS, **limits},
    }
    return DockerWorker(profile)


def containers():
    code, out, _ = docker(
        colima.CONTEXT, "ps", "-aq", "--filter", "label=org.hypertrial.worker", timeout=20
    )
    assert code == 0
    return out.decode().split()


def test_no_network(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id).run(repo, rev, ["sh", "-c", "ls /sys/class/net"])
    assert result["status"] == "succeeded" and result["stdout"].split() == ["lo"]


def test_root_is_read_only_and_work_and_tmp_are_writable(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id).run(
        repo, rev, ["sh", "-c", "touch /x 2>&1; touch /work/w && touch /tmp/t && echo writable"]
    )
    assert result["status"] == "succeeded"
    assert "Read-only file system" in result["stdout"] and "writable" in result["stdout"]


def test_runs_unprivileged_with_no_capabilities(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id).run(
        repo, rev, ["sh", "-c", "id -u; grep -E '^(CapEff|NoNewPrivs)' /proc/self/status"]
    )
    assert result["status"] == "succeeded"
    uid, cap_eff, no_new_privs = result["stdout"].splitlines()
    assert uid == "65534"
    assert int(cap_eff.split()[-1], 16) == 0
    assert no_new_privs.split()[-1] == "1"


def test_memory_limit_is_reported_as_incomplete(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id, memory_mib=128).run(
        repo, rev, ["sh", "-c", "tail /dev/zero"], timeout_seconds=120
    )
    assert (
        result["status"] == "incomplete"
        and result["reason"] == "candidate exceeded its memory limit"
    )


def test_process_limit_refuses_forks(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id, pids=32).run(
        repo, rev, ["sh", "-c", "for i in $(seq 64); do sleep 5 & done; wait"], timeout_seconds=120
    )
    assert result["status"] == "failed" and result["returncode"] != 0


def test_cancel_returns_promptly_and_leaves_no_container(runner_repo):
    repo, rev, image_id = runner_repo
    worker = worker_for(image_id)
    results = []
    thread = threading.Thread(
        target=lambda: results.append(worker.run(repo, rev, ["sleep", "600"], timeout_seconds=600))
    )
    thread.start()
    time.sleep(5)
    started = time.monotonic()
    worker.cancel_all()
    thread.join(timeout=10)
    assert not thread.is_alive() and time.monotonic() - started < 10
    assert results[0]["status"] == "incomplete"
    assert containers() == []


def test_untracked_files_and_git_metadata_are_absent(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id).run(
        repo, rev, ["sh", "-c", "test ! -e untracked.txt && test ! -e /work/.git && echo clean"]
    )
    assert result["status"] == "succeeded" and result["stdout"].strip() == "clean"


def test_image_build_never_ships_untracked_files(runner_repo):
    repo, rev, image_id = runner_repo
    result = worker_for(image_id).run(repo, rev, ["ls", "/src"])
    assert result["status"] == "succeeded" and result["stdout"].split() == ["tracked.txt"]
