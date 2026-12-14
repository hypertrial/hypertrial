"""DockerWorker and runner configuration checks that run without a Docker engine.

The engine calls are stubbed here; real containers are covered by the docker-marked
test_runner_container.py.
"""

import hashlib
import os
import sys
from pathlib import Path

import pytest
from fakes import PINNED_IMAGE
from helpers import commit, git

from hypertrial import colima, image, image_templates
from hypertrial import worker_docker as worker_docker_module
from hypertrial.runtime import Cancellable
from hypertrial.worker_docker import DockerWorker
from hypertrial.worker_docker import runner_unshared as real_runner_unshared

LIMITS = {"cpus": 4, "memory_mib": 6144, "pids": 512, "work_mib": 3072, "tmp_mib": 1024}
PROFILE = {
    "runner": "docker",
    "context": colima.CONTEXT,
    "image_id": PINNED_IMAGE,
    "limits": LIMITS,
}
DIGEST = "sha256:" + "0" * 64


@pytest.fixture
def repo(tmp_path):
    path = tmp_path / "repo"
    path.mkdir()
    git(path, "init", "-q")
    (path / "tracked.txt").write_text("tracked\n")
    commit(path)
    return path


def test_run_refuses_an_image_whose_id_differs_from_the_pinned_one(repo, monkeypatch):
    rev = git(repo, "rev-parse", "HEAD")
    monkeypatch.setattr(
        worker_docker_module,
        "inspect_image",
        lambda context, ref: {"image_id": "sha256:" + "f" * 64},
    )
    result = DockerWorker(PROFILE).run(repo, rev, ["true"])
    assert result == {
        "status": "incomplete",
        "reason": "runner image ID differs from the pinned image",
    }


@pytest.mark.parametrize(
    ("text", "valid"),
    [
        (f"FROM alpine@{DIGEST}\nRUN true\n", True),
        (f"FROM --platform=linux/arm64 alpine@{DIGEST} AS base\nFROM base AS final\n", True),
        ("FROM alpine:3.20\n", False),
        ("FROM alpine\n", False),
        ("FROM base AS final\n", False),
        ("RUN true\n", False),
        ("FROM a b c d\n", False),
        (f"FROM alpine@{DIGEST}\n" + "# " + "x" * 70_000 + "\n", False),
    ],
)
def test_dockerfile_must_pin_every_from(text, valid):
    if valid:
        image.validate_dockerfile(text.encode())
    else:
        with pytest.raises(ValueError):
            image.validate_dockerfile(text.encode())


def test_dockerfile_must_be_utf8():
    with pytest.raises(ValueError, match="UTF-8"):
        image.validate_dockerfile(b"\xff\xfe FROM x")


def test_cancel_removes_only_this_workers_labelled_containers(monkeypatch):
    worker = DockerWorker(PROFILE)
    listed = [["c1", "c2"], []]
    calls = []

    def fake_docker(context, *args, timeout=30, **_):
        calls.append(args)
        if args[0] == "ps":
            return 0, " ".join(listed.pop(0)).encode(), b""
        return 0, b"", b""

    monkeypatch.setattr(worker_docker_module, "docker", fake_docker)
    worker.cancel_all()
    assert calls[0][0] == "ps" and f"label=org.hypertrial.worker={worker._instance}" in calls[0]
    assert calls[1] == ("rm", "-f", "-v", "c1", "c2")


def test_cancel_raises_when_containers_remain(monkeypatch):
    def fake_docker(context, *args, timeout=30, **_):
        return 0, b"c1", b""

    monkeypatch.setattr(worker_docker_module, "docker", fake_docker)
    with pytest.raises(RuntimeError, match="shutdown could not be confirmed"):
        DockerWorker(PROFILE).cancel_all()


def test_the_python_template_installs_the_full_python3_the_worker_runs():
    (install,) = [line for line in image_templates.PYTHON.splitlines() if "apt-get install" in line]
    packages = install.replace("\\", " ").split()
    assert "python3" in packages and "python3-minimal" not in packages


@pytest.mark.parametrize(
    "project, template",
    [
        ((), image_templates.PYTHON_FLAT),
        (("pyproject.toml",), image_templates.PYTHON),
        (("uv.lock",), image_templates.PYTHON),
        (("pyproject.toml", "uv.lock"), image_templates.PYTHON),
    ],
)
def test_the_built_in_template_follows_the_project_files_the_commit_has(
    repo, monkeypatch, project, template
):
    (repo / "waiting_queue.py").write_text("", encoding="utf-8")
    for name in project:
        (repo / name).write_text("", encoding="utf-8")
    rev = commit(repo)
    built = []

    def stop_after_recording(context_tar, dockerfile, digest):
        built.append((dockerfile, digest))
        raise ValueError("stopped before the probe")

    monkeypatch.setattr(image, "_docker_build", stop_after_recording)
    with pytest.raises(ValueError, match="stopped before the probe"):
        image.build(repo, rev)
    ((dockerfile, digest),) = built
    assert dockerfile == image.TEMPLATE_DOCKERFILE
    assert digest == hashlib.sha256(template.encode()).hexdigest()


def test_the_flat_template_copies_nothing_and_installs_the_full_python3():
    text = image_templates.PYTHON_FLAT
    image.validate_dockerfile(text.encode())
    assert "COPY" not in text and "uv sync" not in text
    (install,) = [line for line in text.splitlines() if "apt-get install" in line]
    assert "python3" in install.replace("\\", " ").split()


def test_image_probe_checks_the_stdlib_the_worker_imports():
    assert 'python3 -I -S -c "import ast, base64, hashlib, json, operator"' in image._PROBE


def test_image_probe_fails_when_a_required_tool_is_missing(tmp_path):
    import subprocess

    tools = tmp_path / "bin"
    tools.mkdir()
    for name in ("sh", "tar"):
        (tools / name).symlink_to(
            subprocess.run(
                ["sh", "-c", f"command -v {name}"], capture_output=True, text=True, check=True
            ).stdout.strip()
        )
    missing = subprocess.run(
        ["sh", "-c", image._PROBE], env={"PATH": str(tools)}, capture_output=True
    )
    assert missing.returncode == 3


@pytest.mark.parametrize(
    ("text", "message"),
    [
        ("FROM \\\n  alpine:3.20\n", "every FROM"),
        (f"# syntax=docker/dockerfile:1\nFROM alpine@{DIGEST}\n", "parser directives"),
        (f"# escape=`\nFROM alpine@{DIGEST}\n", "parser directives"),
        (f"FROM alpine@{DIGEST} AS base\nCOPY --from=other /x /x\n", "earlier stage"),
        (f"FROM alpine@{DIGEST}\nADD --from=alpine@{DIGEST} /x /x\n", "earlier stage"),
        (
            f"FROM alpine@{DIGEST}\nRUN --mount=type=bind,from=alpine@{DIGEST},target=/x true\n",
            "earlier stage",
        ),
        (
            f"FROM alpine@{DIGEST}\nRUN --mount=type=cache,target=/c --mount=type=bind,from=alpine:3.20 true\n",
            "earlier stage",
        ),
        (
            f"FROM alpine@{DIGEST} AS base\nRUN --mount=type=bind,FROM=other,target=/x true\n",
            "earlier stage",
        ),
        (
            f"FROM alpine@{DIGEST}\nRUN --mount=type=bind,target=/x,from=alpine \\\n  true\n",
            "earlier stage",
        ),
    ],
)
def test_dockerfile_validator_closes_the_known_bypasses(text, message):
    with pytest.raises(ValueError, match=message):
        image.validate_dockerfile(text.encode())


def test_dockerfile_validator_accepts_continued_pins_and_earlier_stage_copies():
    image.validate_dockerfile(
        f"FROM \\\n  alpine@{DIGEST} AS base\nFROM base\nCOPY --from=base /x /x\n".encode()
    )
    image.validate_dockerfile(
        f"FROM alpine@{DIGEST} AS base\nRUN --mount=type=bind,from=base,target=/x true\n".encode()
    )
    image.validate_dockerfile(f"FROM alpine@{DIGEST}\nRUN echo --mount=from=alpine\n".encode())


def test_run_reprobes_the_runner_and_stops_before_staging(repo, monkeypatch):
    monkeypatch.setattr(worker_docker_module, "runner_unshared", real_runner_unshared)
    monkeypatch.setattr(
        colima,
        "status",
        lambda: {
            "state": "drift",
            "mounts": "mounted",
            "detail": "runner drifted",
            "next": "recreate_runner",
        },
    )
    rev = git(repo, "rev-parse", "HEAD")
    result = DockerWorker(PROFILE).run(repo, rev, ["true"])
    assert result == {"status": "incomplete", "reason": "runner drifted"}


def test_cancel_still_removes_containers_when_the_kill_fails(monkeypatch):
    from hypertrial.runtime import Cancellable

    calls = []

    def failing_kill(self):
        raise OSError("kill refused")

    listed = [b"c1", b""]

    def fake_docker(context, *args, timeout=30, **_):
        calls.append(args)
        return (0, listed.pop(0), b"") if args[0] == "ps" else (0, b"", b"")

    worker = DockerWorker(PROFILE)
    monkeypatch.setattr(Cancellable, "cancel_all", failing_kill)
    monkeypatch.setattr(worker_docker_module, "docker", fake_docker)
    with pytest.raises(RuntimeError, match="kill failed"):
        worker.cancel_all()
    assert ("rm", "-f", "-v", "c1") in calls


def test_container_cleanup_failure_is_not_reported_as_success(monkeypatch):
    def fake_docker(context, *args, timeout=30, **_):
        if args[0] == "create":
            return 0, b"", b""
        return (1, b"", b"device busy") if args[0] == "rm" else (0, b"", b"")

    monkeypatch.setattr(worker_docker_module, "docker", fake_docker)
    monkeypatch.setattr(DockerWorker, "_execute", lambda self, argv, **kwargs: "")
    monkeypatch.setattr(worker_docker_module, "container_state", lambda context, name, code: None)
    with pytest.raises(RuntimeError, match="cleanup failed"):
        DockerWorker(PROFILE)._container(PROFILE, ["true"], b"", timeout_seconds=5)


def test_image_build_omits_attestations_so_the_id_is_the_image_content(repo, monkeypatch):
    # Provenance and SBOM manifests differ between identical builds; the image ID must not depend on them.
    (repo / ".hypertrial").mkdir()
    (repo / image.DOCKERFILE).write_text(image_templates.PYTHON, encoding="utf-8")
    rev = commit(repo)
    calls = []

    def stop_after_recording(context, *args, **kwargs):
        calls.append(args)
        return 1, b"", b"stopped before the probe"

    monkeypatch.setattr(image, "docker", stop_after_recording)
    with pytest.raises(ValueError, match="image build failed"):
        image.build(repo, rev)
    (build,) = calls
    assert build[0] == "build"
    assert "--provenance=false" in build and "--sbom=false" in build


def test_worker_create_argv_is_the_isolation_contract(monkeypatch):
    calls = []

    def fake_docker(context, *args, **kwargs):
        calls.append(args)
        return 0, b"", b""

    monkeypatch.setattr(worker_docker_module, "docker", fake_docker)
    monkeypatch.setattr(DockerWorker, "_execute", lambda self, argv, **kwargs: "")
    monkeypatch.setattr(worker_docker_module, "container_state", lambda context, name, code: None)
    worker = DockerWorker(PROFILE)
    worker._container(PROFILE, ["true"], b"", timeout_seconds=5)
    (create,) = [args for args in calls if args[0] == "create"]
    name = create[create.index("--name") + 1]
    assert list(create) == [
        "create",
        "-i",
        "--name",
        name,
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
        "4",
        "--memory",
        "6144m",
        "--memory-swap",
        "6144m",
        "--pids-limit",
        "512",
        "--label",
        f"org.hypertrial.worker={worker._instance}",
        "--label",
        f"org.hypertrial.owner_pid={os.getpid()}",
        "--read-only",
        "--tmpfs",
        "/work:rw,exec,nosuid,nodev,size=3072m,mode=1777",
        "--tmpfs",
        "/tmp:rw,exec,nosuid,nodev,size=1024m,mode=1777",
        "--env",
        "HOME=/tmp",
        "--env",
        "TMPDIR=/tmp",
        "--workdir",
        "/work",
        "--entrypoint",
        "/bin/sh",
        PINNED_IMAGE,
        "-c",
        worker_docker_module.ENTRY,
        "hypertrial-entry",
        name,
        "true",
    ]


def test_image_probe_carries_the_worker_labels_so_a_timed_out_probe_is_swept(repo, monkeypatch):
    (repo / ".hypertrial").mkdir()
    (repo / image.DOCKERFILE).write_text(image_templates.PYTHON, encoding="utf-8")
    rev = commit(repo)
    calls = []

    def fake_docker(context, *args, **kwargs):
        calls.append(args)
        if args[0] == "build":
            Path(args[args.index("--iidfile") + 1]).write_text("sha256:" + "c" * 64)
            return 0, b"", b""
        return 0, b"65534\n", b""

    monkeypatch.setattr(image, "docker", fake_docker)
    monkeypatch.setattr(image, "local_context", lambda: colima.CONTEXT)
    monkeypatch.setattr(image, "inspect_image", lambda context, reference: {"image_id": reference})
    image.build(repo, rev)
    (probe,) = [args for args in calls if args[0] == "run"]
    labels = [probe[i + 1] for i, arg in enumerate(probe) if arg == "--label"]
    assert f"org.hypertrial.owner_pid={os.getpid()}" in labels
    assert any(label.startswith("org.hypertrial.worker=") for label in labels)


def test_image_build_failure_keeps_the_end_of_the_log(repo, monkeypatch):
    # Bridge operation errors keep their first 1000 characters; the build's cause is the last log line.
    (repo / ".hypertrial").mkdir()
    (repo / image.DOCKERFILE).write_text(image_templates.PYTHON, encoding="utf-8")
    rev = commit(repo)
    monkeypatch.setattr(
        image,
        "docker",
        lambda *a, **k: (1, b"", b"#6 CACHED\n" * 5000 + b"ERROR: uv.lock not found"),
    )
    with pytest.raises(ValueError) as failed:
        image.build(repo, rev)
    assert len(str(failed.value)) < 1000 and str(failed.value).endswith("ERROR: uv.lock not found")


def test_a_verbose_stream_fails_by_default_and_keeps_its_tail_when_asked():
    argv = [sys.executable, "-c", "import sys; sys.stdout.write('a' * 3_000_000 + 'END')"]
    with pytest.raises(RuntimeError, match="exceeded limit"):
        Cancellable()._execute(argv, timeout=30)
    output = Cancellable()._execute(argv, timeout=30, tail=True)
    assert len(output) == 1_000_000 and output.endswith("END")


def test_non_utf8_output_fails_by_default_and_is_replaced_when_asked():
    argv = [sys.executable, "-c", "import sys; sys.stdout.buffer.write(b'ok \\xff done')"]
    with pytest.raises(UnicodeDecodeError):
        Cancellable()._execute(argv, timeout=30)
    assert Cancellable()._execute(argv, timeout=30, tail=True) == "ok \ufffd done"


def test_the_tail_option_reaches_the_output_read_of_the_container(monkeypatch):
    seen = {}

    def fake_execute(self, argv, **kwargs):
        seen.update(kwargs)
        return ""

    monkeypatch.setattr(worker_docker_module, "docker", lambda context, *args, **_: (0, b"", b""))
    monkeypatch.setattr(DockerWorker, "_execute", fake_execute)
    monkeypatch.setattr(worker_docker_module, "container_state", lambda context, name, code: None)
    DockerWorker(PROFILE)._container(PROFILE, ["true"], b"", timeout_seconds=5, tail=True)
    assert seen["tail"] is True


def test_the_env_option_reaches_the_container_as_env_flags(monkeypatch):
    calls = []

    def fake_docker(context, *args, **kwargs):
        calls.append(args)
        return 0, b"", b""

    monkeypatch.setattr(worker_docker_module, "docker", fake_docker)
    monkeypatch.setattr(DockerWorker, "_execute", lambda self, argv, **kwargs: "")
    monkeypatch.setattr(worker_docker_module, "container_state", lambda context, name, code: None)
    env = {"PYTHONPATH": "/work/src:/work", "UV_NO_SYNC": "1"}
    DockerWorker(PROFILE)._container(PROFILE, ["true"], b"", timeout_seconds=5, env=env)
    (create,) = [args for args in calls if args[0] == "create"]
    assert [create[i + 1] for i, arg in enumerate(create[:-1]) if arg == "--env"] == [
        "HOME=/tmp",
        "TMPDIR=/tmp",
        "PYTHONPATH=/work/src:/work",
        "UV_NO_SYNC=1",
    ]


def test_the_image_probe_runs_once_per_process(monkeypatch):
    probes = []

    def fake_container(self, profile, argv, archive, **kwargs):
        probes.append(argv)
        return {"code": 0, "abnormal": None, "stdout": "Python 3.12.0\naarch64\n"}

    monkeypatch.setattr(
        worker_docker_module,
        "inspect_image",
        lambda context, ref: {"image_id": PINNED_IMAGE, "platform": "linux/arm64"},
    )
    monkeypatch.setattr(
        worker_docker_module, "engine_info", lambda context: {"engine_version": "29"}
    )
    monkeypatch.setattr(DockerWorker, "_container", fake_container)
    first = DockerWorker(PROFILE)._tools(PROFILE)
    second = DockerWorker(PROFILE)._tools(PROFILE)
    assert len(probes) == 1
    assert first["versions"] == second["versions"] == "Python 3.12.0\naarch64"


def test_the_source_archive_is_built_once_for_a_commit(repo, monkeypatch):
    rev = git(repo, "rev-parse", "HEAD")
    builds = []
    real_source_tree = worker_docker_module.source_tree

    def counting(root, revision):
        builds.append(revision)
        return real_source_tree(root, revision)

    monkeypatch.setattr(worker_docker_module, "source_tree", counting)
    monkeypatch.setattr(DockerWorker, "_tools", lambda self, profile: {})
    monkeypatch.setattr(
        DockerWorker,
        "_container",
        lambda self, profile, argv, archive, **kwargs: {
            "name": "n",
            "code": 0,
            "stdout": "",
            "stderr": "",
            "abnormal": None,
        },
    )
    for _ in range(2):
        assert DockerWorker(PROFILE).run(repo, rev, ["true"])["status"] == "succeeded"
    assert builds == [rev]
