"""The Mentat-owned Lean image: its packaged Dockerfile, its build and its probe. Docker is stubbed; no engine runs."""

import hashlib
import re
import tarfile
from pathlib import Path

import pytest
from helpers import commit, git

from mentat import colima, image
from mentat.image_templates import LEAN, LEAN_ARCHIVE_SHA256, LEAN_TAG, LEAN_VERSION, TEMPLATES
from mentat.worker_docker import LABEL

IMAGE_ID = "sha256:" + "c" * 64
PROBE_OUTPUT = f"65534\nLean (version {LEAN_VERSION}, x86_64-unknown-linux-gnu, commit abc, Release)\n".encode()
SHARED_BUILD_FLAGS = ["--builder", colima.CONTEXT, "--platform", "linux/arm64", "--pull", "--provenance=false", "--sbom=false"]


@pytest.fixture
def engine(monkeypatch):
    """Record every docker call; the build writes the image ID and the run prints state['probe']."""
    calls = []
    state = {"probe": PROBE_OUTPUT, "build_code": 0, "contexts": []}

    def fake_docker(context, *args, timeout=30, input_file=None, output_limit=0):
        calls.append(args)
        if args[0] == "build":
            input_file.seek(0)
            state["contexts"].append(tarfile.open(fileobj=input_file).getnames())
            Path(args[args.index("--iidfile") + 1]).write_text(IMAGE_ID)
            return state["build_code"], b"", b"log line"
        return 0, state["probe"], b""

    monkeypatch.setattr(image, "docker", fake_docker)
    monkeypatch.setattr(image, "local_context", lambda: colima.CONTEXT)
    monkeypatch.setattr(image, "inspect_image", lambda context, reference: {"image_id": reference})
    return calls, state


def test_lean_is_a_constant_outside_the_templates():
    assert LEAN not in TEMPLATES.values()
    assert "lean" not in TEMPLATES


def test_lean_dockerfile_passes_the_validator_and_every_from_is_digest_pinned():
    image.validate_dockerfile(LEAN.encode())
    froms = [line for line in LEAN.splitlines() if line.startswith("FROM ")]
    assert len(froms) == 2
    assert all(re.search(r"@sha256:[0-9a-f]{64}( AS \w+)?$", line) for line in froms)


def test_the_only_download_is_the_official_lean_release_with_its_pinned_sha256():
    assert re.findall(r"https://[^\s;]+", LEAN) == [
        "https://github.com/leanprover/lean4/releases/download/v$LEAN_VERSION/$f.tar.zst",
    ]
    assert LEAN_ARCHIVE_SHA256 == "c8f0f8a3920e839718b1343e6781fd80a3e9b1024fbcd7078eb30f54e806b028"
    assert f"LEAN_SHA256={LEAN_ARCHIVE_SHA256}" in LEAN
    assert LEAN_TAG == "mentat-lean:4.35.0"


def test_the_runtime_stage_installs_only_git_from_debian_during_the_build():
    runtime = LEAN.split("\nFROM ")[1]
    installs = [line for line in runtime.splitlines() if "apt-get install" in line]
    assert len(installs) == 1
    assert installs[0].endswith("--no-install-recommends git \\")
    assert runtime.index("apt-get update") < runtime.index("apt-get install")
    assert runtime.index("apt-get install") < runtime.index("COPY --from=fetch")


def test_no_toolchain_manager_or_home_resolution_appears():
    for forbidden in ("elan", "$HOME", "brew"):
        assert forbidden not in LEAN


def test_build_argv_has_the_shared_flags_and_no_tag(engine):
    calls, _ = engine
    image.build_lean()
    (build,) = [args for args in calls if args[0] == "build"]
    for flag in SHARED_BUILD_FLAGS:
        assert flag in build
    assert "-t" not in build
    assert f"org.hypertrial.mentat.dockerfile_sha256={hashlib.sha256(LEAN.encode()).hexdigest()}" in build
    assert "--network" not in build


def test_the_lean_tag_is_set_after_the_probe_passes(engine):
    calls, _ = engine
    image.build_lean()
    assert [args[0] for args in calls] == ["build", "run", "tag"]
    assert calls[2] == ("tag", IMAGE_ID, LEAN_TAG)


def test_a_failed_probe_leaves_the_lean_tag_where_it_was(engine):
    calls, state = engine
    state["probe"] = b"0\n"
    with pytest.raises(ValueError, match="must run Lean 4.35.0 as user 65534"):
        image.build_lean()
    assert not any(args[0] == "tag" for args in calls)


def test_repository_build_uses_the_same_shared_flags_and_no_tag(engine, tmp_path):
    calls, state = engine
    repo = tmp_path / "repo"
    (repo / ".mentat").mkdir(parents=True)
    git(repo, "init", "-q")
    (repo / image.DOCKERFILE).write_text(TEMPLATES["python"], encoding="utf-8")
    (repo / "tracked.txt").write_text("tracked\n")
    rev = commit(repo)
    state["probe"] = b"65534\n"
    image.build(repo, rev)
    (repo_build,) = [args for args in calls if args[0] == "build"]
    assert all(flag in repo_build for flag in SHARED_BUILD_FLAGS)
    assert "-t" not in repo_build


def test_the_build_context_holds_only_the_dockerfile(engine):
    _, state = engine
    image.build_lean()
    assert state["contexts"] == [["Dockerfile"]]


def test_the_probe_runs_without_network_with_a_read_only_root_and_worker_labels(engine):
    calls, _ = engine
    image.build_lean()
    (probe,) = [args for args in calls if args[0] == "run"]
    assert probe[probe.index("--network") + 1] == "none"
    assert probe[probe.index("--pull") + 1] == "never"
    assert "--read-only" in probe
    assert probe[probe.index("--tmpfs") + 1] == "/tmp:rw,exec,nosuid,nodev,size=64m,mode=1777"
    assert probe[probe.index("--entrypoint") + 1] == "/bin/sh"
    assert "id -u; lean --version" in probe and IMAGE_ID in probe
    labels = [probe[i + 1] for i, arg in enumerate(probe) if arg == "--label"]
    assert any(label.startswith(f"{LABEL}=") for label in labels)


def test_build_lean_returns_the_image_identity(engine):
    assert image.build_lean() == {
        "imageId": IMAGE_ID,
        "version": "4.35.0",
        "archiveSha256": LEAN_ARCHIVE_SHA256,
        "dockerfileSha256": hashlib.sha256(LEAN.encode()).hexdigest(),
    }


@pytest.mark.parametrize(
    "probe",
    [
        b"0\n" + PROBE_OUTPUT.split(b"\n", 1)[1],
        b"65534\nLean (version 4.31.0, x86_64-unknown-linux-gnu, commit abc, Release)\n",
        b"65534\n",
    ],
)
def test_a_probe_with_another_uid_or_version_fails(engine, probe):
    _, state = engine
    state["probe"] = probe
    with pytest.raises(ValueError, match="must run Lean 4.35.0 as user 65534"):
        image.build_lean()


def test_a_failed_lean_build_keeps_the_cause(engine):
    _, state = engine
    state["build_code"] = 1
    with pytest.raises(ValueError, match="image build failed"):
        image.build_lean()
