"""The worker contract: FakeWorker and DockerWorker accept the same calls and return the same shapes.

Container behaviour itself is covered by the docker-marked tests; these tests stub the engine.
"""

import io
import tarfile
from pathlib import Path

import pytest
from fakes import FakeWorker
from helpers import commit, git

from mentat import colima, worker_docker
from mentat.worker_docker import DockerWorker, runner_ready, source_archive
from mentat.worker_docker import runner_unshared as real_runner_unshared

REV = "a" * 40
PROFILE = {"runner": "docker", "context": colima.CONTEXT, "image_id": "sha256:" + "1" * 64,
           "limits": {"cpus": 4, "memory_mib": 6144, "pids": 512, "work_mib": 3072, "tmp_mib": 1024}}


@pytest.fixture
def repo(tmp_path):
    path = tmp_path / "repo"
    path.mkdir()
    git(path, "init", "-q")
    (path / "tracked.txt").write_text("tracked\n")
    commit(path)
    return path


@pytest.mark.parametrize("argv", [[], [""], ["ok", 1], ["a\0b"]])
def test_both_workers_reject_malformed_argv(argv):
    for worker in (FakeWorker(), DockerWorker(PROFILE)):
        with pytest.raises(ValueError):
            worker.run(Path("."), REV, argv)


@pytest.mark.parametrize("timeout", [0, 7201, True, "60"])
def test_both_workers_reject_bad_timeouts(timeout):
    for worker in (FakeWorker(), DockerWorker(PROFILE)):
        with pytest.raises(ValueError):
            worker.run(Path("."), REV, ["true"], timeout_seconds=timeout)


def test_both_workers_require_an_immutable_revision():
    for worker in (FakeWorker(), DockerWorker(PROFILE)):
        with pytest.raises(ValueError):
            worker.run(Path("."), "main", ["true"])


@pytest.mark.parametrize("profile", [None, {**PROFILE, "runner": "host"}, {**PROFILE, "context": "default"}])
def test_docker_worker_refuses_a_profile_that_is_not_the_pinned_runner(repo, profile):
    result = DockerWorker(profile).run(repo, commit_of(repo), ["true"])
    assert result == {"status": "incomplete", "reason": "worker profile is not the pinned Docker runner"}


def commit_of(repo):
    return git(repo, "rev-parse", "HEAD").strip()


def test_source_archive_is_ustar_with_regular_files_only():
    archive = source_archive({"a.txt": (0o644, b"a"), "bin/x": (0o755, b"x")})
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        assert [(m.name, m.mode) for m in tar.getmembers()] == [("a.txt", 0o644), ("bin/x", 0o755)]
    with pytest.raises(ValueError, match="non-regular"):
        source_archive({"link": (0o120000, b"a.txt")})
    with pytest.raises(ValueError, match="too long for the USTAR"):
        source_archive({"x" * 200: (0o644, b"a")})


def test_success_and_failure_results_have_the_same_keys_for_both_workers(repo, monkeypatch):
    rev = commit_of(repo)
    tools = {"runner": "docker"}
    monkeypatch.setattr(DockerWorker, "_tools", lambda self, profile: tools)
    codes = iter([0, 3])
    monkeypatch.setattr(DockerWorker, "_container", lambda self, profile, argv, archive, **kw: {
        "name": "c", "code": next(codes), "stdout": "out\n", "stderr": "", "abnormal": None})
    docker_ok = DockerWorker(PROFILE).run(repo, rev, ["true"])
    docker_failed = DockerWorker(PROFILE).run(repo, rev, ["false"])
    fake_ok = FakeWorker().run(repo, rev, ["true"])
    fake_failed = FakeWorker().run(repo, rev, ["false"])
    assert docker_ok["status"] == fake_ok["status"] == "succeeded"
    assert docker_failed["status"] == fake_failed["status"] == "failed"
    assert set(docker_ok) == set(fake_ok) and set(docker_failed) == set(fake_failed)


def test_abnormal_container_states_are_incomplete(repo, monkeypatch):
    monkeypatch.setattr(DockerWorker, "_tools", lambda self, profile: {})
    monkeypatch.setattr(DockerWorker, "_container", lambda self, profile, argv, archive, **kw: {
        "name": "c", "code": 137, "stdout": "", "stderr": "", "abnormal": "candidate exceeded its memory limit"})
    result = DockerWorker(PROFILE).run(repo, commit_of(repo), ["true"])
    assert result == {"status": "incomplete", "reason": "candidate exceeded its memory limit"}


def test_staging_failure_marker_maps_only_for_this_container(repo, monkeypatch):
    monkeypatch.setattr(DockerWorker, "_tools", lambda self, profile: {})
    monkeypatch.setattr(DockerWorker, "_container", lambda self, profile, argv, archive, **kw: {
        "name": "mine", "code": 125, "stdout": "", "abnormal": None,
        "stderr": "MENTAT_STAGING_FAILED:other\n"})
    result = DockerWorker(PROFILE).run(repo, commit_of(repo), ["true"])
    assert result["status"] == "failed" and result["returncode"] == 125


@pytest.mark.parametrize(
    ("status", "next_action"),
    [
        ({"state": "running", "mounts": "unshared", "detail": "ok", "next": "none"}, "build_image"),
        ({"state": "stopped", "mounts": "unshared", "detail": "stopped", "next": "start_runner"}, "start_runner"),
        ({"state": "drift", "mounts": "mounted", "detail": "drift", "next": "recreate_runner"}, "recreate_runner"),
    ],
)
def test_runner_preflight_names_the_next_action(monkeypatch, status, next_action):
    monkeypatch.setattr(worker_docker, "runner_unshared", real_runner_unshared)
    monkeypatch.setattr(colima, "status", lambda: status)
    config = {"runner": {"image": None if next_action == "build_image" else "sha256:x"}}
    with pytest.raises(colima.RunnerError) as caught:
        runner_ready(config)
    assert caught.value.next == next_action


def test_cancel_is_clean_when_the_runner_vm_is_stopped(monkeypatch):
    monkeypatch.setattr(worker_docker, "docker", lambda context, *args, **kwargs: (1, b"", b"Cannot connect"))
    monkeypatch.setattr(colima, "status", lambda: {"state": "stopped", "mounts": "unknown", "detail": "stopped",
                                                   "next": "start_runner"})
    DockerWorker(PROFILE).cancel_all()


def test_cancel_still_fails_when_a_running_runner_cannot_be_listed(monkeypatch):
    monkeypatch.setattr(worker_docker, "docker", lambda context, *args, **kwargs: (1, b"", b"Cannot connect"))
    monkeypatch.setattr(colima, "status", lambda: {"state": "running", "mounts": "unshared", "detail": "ok",
                                                   "next": "none"})
    with pytest.raises(RuntimeError, match="shutdown could not be confirmed"):
        DockerWorker(PROFILE).cancel_all()


def test_runner_is_probed_once_per_worker_and_again_for_each_run(repo, monkeypatch):
    probes = []

    def status():
        probes.append(1)
        return {"state": "running", "mounts": "unshared", "detail": "ok", "next": "none"}

    monkeypatch.setattr(worker_docker, "runner_unshared", real_runner_unshared)
    monkeypatch.setattr(colima, "status", status)
    monkeypatch.setattr(DockerWorker, "_tools", lambda self, profile: {})
    monkeypatch.setattr(DockerWorker, "_container", lambda self, profile, argv, archive, **kw: {
        "name": "c", "code": 0, "stdout": "", "stderr": "", "abnormal": None})
    rev = commit_of(repo)
    worker = DockerWorker(PROFILE)
    assert worker.run(repo, rev, ["true"])["status"] == worker.run(repo, rev, ["true"])["status"] == "succeeded"
    assert len(probes) == 1
    assert DockerWorker(PROFILE).run(repo, rev, ["true"])["status"] == "succeeded"
    assert len(probes) == 2
