"""Runner images: the committed .hypertrial/Dockerfile or the built-in Python template, and the Hypertrial-owned Lean and z3 images, with their builds and probes."""

import hashlib
import os
import re
import tempfile
import uuid
from pathlib import Path

from . import gitio
from .image_templates import (
    LEAN,
    LEAN_ARCHIVE_SHA256,
    LEAN_TAG,
    LEAN_VERSION,
    PYTHON,
    PYTHON_FLAT,
    Z3,
    Z3_ARCHIVE_SHA256,
    Z3_TAG,
    Z3_VERSION,
)
from .runner import docker, inspect_image, isolation_flags, local_context
from .runtime import git, source_tree
from .worker_docker import LABEL, OWNER_LABEL, source_archive

DOCKERFILE = ".hypertrial/Dockerfile"
# Where the built-in Python template is written inside the build context, when the commit has no Dockerfile.
TEMPLATE_DOCKERFILE = "hypertrial-python.Dockerfile"
PROJECT_FILES = ("pyproject.toml", "uv.lock")
MAX_DOCKERFILE = 64 * 1024
BUILD_TIMEOUT = 1800
_LOG_TAIL = 64 * 1024
_OUTPUT_LIMIT = 16 * 1024 * 1024
DOCKERFILE_LABEL = "org.hypertrial.dockerfile_sha256"
_PROBE_LIMITS = {"cpus": 1, "memory_mib": 512, "pids": 64}
# The worker runs these in every container: python3 with its stdlib, sh for the entry, tar for staging.
_PROBE = (
    'for c in python3 sh tar; do command -v "$c" >/dev/null || exit 3; done; '
    'python3 -I -S -c "import ast, base64, hashlib, json, operator" || exit 3; id -u'
)


def validate_dockerfile(data: bytes) -> None:
    """Refuse a Dockerfile unless every FROM pins a sha256 digest or names an earlier stage, and every
    COPY/ADD --from and RUN --mount from= names an earlier stage. Parser directives are refused: they can change how lines parse."""
    if len(data) > MAX_DOCKERFILE:
        raise ValueError("Dockerfile exceeds 64 KiB")
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValueError("Dockerfile must be UTF-8") from exc
    stages: set[str] = set()
    froms = 0
    for line in _logical_lines(text):
        words = line.split()
        if not words:
            continue
        instruction = words[0].upper()
        if instruction in ("COPY", "ADD"):
            for word in words[1:]:
                if word.lower().startswith("--from="):
                    if word[len("--from=") :].lower() not in stages:
                        raise ValueError("COPY and ADD --from must name an earlier stage")
            continue
        if instruction == "RUN":
            for word in words[1:]:
                if not word.startswith("--"):
                    break
                if word.lower().startswith("--mount="):
                    for option in word[len("--mount=") :].split(","):
                        key, _, value = option.partition("=")
                        if key.lower() == "from" and value.lower() not in stages:
                            raise ValueError("RUN --mount from must name an earlier stage")
            continue
        if instruction != "FROM":
            continue
        args = [word for word in words[1:] if not word.startswith("--")]
        if len(args) == 3 and args[1].upper() == "AS":
            reference, alias = args[0], args[2]
        elif len(args) == 1:
            reference, alias = args[0], None
        else:
            raise ValueError("FROM must be `FROM <image> [AS <name>]`")
        if reference.lower() not in stages and not re.fullmatch(
            r"[^\s@$]+@sha256:[0-9a-f]{64}", reference
        ):
            raise ValueError(
                "every FROM must pin an image by sha256 digest or name an earlier stage"
            )
        if alias:
            stages.add(alias.lower())
        froms += 1
    if not froms:
        raise ValueError("Dockerfile has no FROM")


def _logical_lines(text: str) -> list[str]:
    """Instructions as Docker reads them: comments dropped, backslash continuations joined."""
    lines: list[str] = []
    pending = ""
    for raw in text.splitlines():
        stripped = raw.strip()
        if re.match(r"#\s*(syntax|escape)\s*=", stripped, re.IGNORECASE):
            raise ValueError("Dockerfile parser directives are not allowed")
        if stripped.startswith("#") or not stripped:
            continue
        if stripped.endswith("\\"):
            pending += stripped[:-1] + " "
            continue
        lines.append(pending + stripped)
        pending = ""
    if pending:
        lines.append(pending)
    return lines


def committed_dockerfile(repo: Path, rev: str) -> bytes:
    data = gitio.read_file(repo, rev, DOCKERFILE)
    validate_dockerfile(data)
    return data


def resolve_revision(repo: Path, revision: str | None = None) -> str:
    """The full commit ID that `revision` (default HEAD) names."""
    if revision is not None and revision.startswith("-"):
        raise ValueError("Invalid revision")  # a leading dash would be read by git as an option
    return gitio.verify_revision(
        repo, git(repo, "rev-parse", "--verify", (revision or "HEAD") + "^{commit}")
    )


def _docker_build(context_tar: bytes, dockerfile: str, digest: str) -> tuple[str, str, str]:
    """Build an untagged image from a USTAR context with the flags every Hypertrial image shares; return the Docker context, image ID and log tail."""
    docker_context = local_context()
    with tempfile.TemporaryDirectory(prefix="hypertrial-image-") as temp:
        iidfile = Path(temp) / "image-id"
        with tempfile.TemporaryFile() as stdin:
            stdin.write(context_tar)
            stdin.seek(0)
            code, out, err = docker(
                docker_context,
                "build",
                "--builder",
                docker_context,
                "--platform",
                "linux/arm64",
                "--pull",
                # Without attestations the image ID is the image manifest itself, so it stays stable while the config and layers are unchanged.
                "--provenance=false",
                "--sbom=false",
                "-f",
                dockerfile,
                "--label",
                f"{DOCKERFILE_LABEL}={digest}",
                "--iidfile",
                str(iidfile),
                "-",
                input_file=stdin,
                timeout=BUILD_TIMEOUT,
                output_limit=_OUTPUT_LIMIT,
            )
        log = (out + err)[-_LOG_TAIL:].decode("utf-8", "replace")
        if code:
            # Operation errors keep only their first 1000 characters, and the cause is at the end of the log.
            raise ValueError(f"image build failed:\n{log[-900:]}")
        image_id = iidfile.read_text(encoding="ascii").strip()
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", image_id):
        raise ValueError("build did not report an image ID")
    inspect_image(docker_context, image_id)
    return docker_context, image_id, log


def build(repo: Path, rev: str) -> dict:
    """Build the committed Dockerfile, or the built-in Python template when the commit has none, with the committed
    tree as context; probe it; return its ID."""
    tree = source_tree(repo, rev)
    if DOCKERFILE in tree:
        dockerfile, name = committed_dockerfile(repo, rev), DOCKERFILE
    else:
        # A tree with neither project file is the standard library alone; with only one, the project template's error stands.
        flat = not any(project in tree for project in PROJECT_FILES)
        dockerfile, name = (PYTHON_FLAT if flat else PYTHON).encode(), TEMPLATE_DOCKERFILE
        if name in tree:
            raise ValueError(f"the template build needs the path {name} to be free")
        tree = {**tree, name: (0o644, dockerfile)}
    digest = hashlib.sha256(dockerfile).hexdigest()
    docker_context, image_id, log = _docker_build(source_archive(tree), name, digest)
    code, out, _ = docker(
        docker_context,
        # Labelled like worker containers so stop, cancel and the orphan sweep remove it if the probe times out.
        "run",
        "--rm",
        *isolation_flags(_PROBE_LIMITS, {LABEL: uuid.uuid4().hex, OWNER_LABEL: str(os.getpid())}),
        "--read-only",
        "--tmpfs",
        "/tmp:rw,exec,nosuid,nodev,size=64m,mode=1777",
        "--env",
        "HOME=/tmp",
        "--workdir",
        "/tmp",
        "--entrypoint",
        "/bin/sh",
        image_id,
        "-c",
        _PROBE,
        timeout=120,
    )
    if code or out.strip() != b"65534":
        raise ValueError(
            "runner image must provide python3 with its stdlib, sh and tar and run as user 65534"
        )
    return {"imageId": image_id, "dockerfileSha256": digest, "revision": rev, "logTail": log}


def build_lean() -> dict:
    """Build the packaged Lean Dockerfile, which fetches only during the build; probe the image ID with no network, then tag it."""
    text = LEAN.encode()
    digest = hashlib.sha256(text).hexdigest()
    docker_context, image_id, _ = _docker_build(
        source_archive({"Dockerfile": (0o644, text)}), "Dockerfile", digest
    )
    code, out, _ = docker(
        docker_context,
        "run",
        "--rm",
        *isolation_flags(_PROBE_LIMITS, {LABEL: uuid.uuid4().hex, OWNER_LABEL: str(os.getpid())}),
        "--read-only",
        "--tmpfs",
        "/tmp:rw,exec,nosuid,nodev,size=64m,mode=1777",
        "--workdir",
        "/tmp",
        "--entrypoint",
        "/bin/sh",
        image_id,
        "-c",
        "id -u; lean --version",
        timeout=120,
    )
    lines = out.decode("utf-8", "replace").splitlines()
    if (
        code
        or len(lines) < 2
        or lines[0] != "65534"
        or not lines[1].startswith(f"Lean (version {LEAN_VERSION},")
    ):
        raise ValueError(f"Lean image must run Lean {LEAN_VERSION} as user 65534")
    # Tagged only after the probe, so a failed build never moves the tag that lean_image() reads.
    code, _, _ = docker(docker_context, "tag", image_id, LEAN_TAG, timeout=20)
    if code:
        raise ValueError("Lean image could not be tagged")
    return {
        "imageId": image_id,
        "version": LEAN_VERSION,
        "archiveSha256": LEAN_ARCHIVE_SHA256,
        "dockerfileSha256": digest,
    }


def build_z3() -> dict:
    """Build the packaged z3 Dockerfile, which fetches only during the build; probe the solver with no network, then tag it."""
    text = Z3.encode()
    digest = hashlib.sha256(text).hexdigest()
    docker_context, image_id, _ = _docker_build(
        source_archive({"Dockerfile": (0o644, text)}), "Dockerfile", digest
    )
    code, out, _ = docker(
        docker_context,
        "run",
        "--rm",
        *isolation_flags(_PROBE_LIMITS, {LABEL: uuid.uuid4().hex, OWNER_LABEL: str(os.getpid())}),
        "--read-only",
        "--tmpfs",
        "/tmp:rw,exec,nosuid,nodev,size=64m,mode=1777",
        "--workdir",
        "/tmp",
        "--entrypoint",
        "/bin/sh",
        image_id,
        "-c",
        "id -u; z3 --version",
        timeout=120,
    )
    lines = out.decode("utf-8", "replace").splitlines()
    if (
        code
        or len(lines) < 2
        or lines[0] != "65534"
        or not lines[1].startswith(f"Z3 version {Z3_VERSION} ")
    ):
        raise ValueError(f"z3 image must run z3 {Z3_VERSION} as user 65534")
    # Tagged only after the probe, so a failed build never moves the tag that z3_image() reads.
    code, _, _ = docker(docker_context, "tag", image_id, Z3_TAG, timeout=20)
    if code:
        raise ValueError("z3 image could not be tagged")
    return {
        "imageId": image_id,
        "version": Z3_VERSION,
        "archiveSha256": Z3_ARCHIVE_SHA256,
        "dockerfileSha256": digest,
    }
