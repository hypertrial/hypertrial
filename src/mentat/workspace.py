"""Workspaces: a private copy of a source repository, configured for Mentat and pinned to its runner image.

The source is only read. The copy is built in `<STATE>-copies/.<wid>.partial`, renamed to `<STATE>-copies/<wid>`,
and only then gets its record at STATE/workspaces/<wid>/record.json.
"""

import json
import os
import shutil
import uuid
from pathlib import Path

from . import canonical, evidence, gitio, image, process
from .autonomy_config import default_config, validate_config
from .autonomy_runtime import GitCommandError, git
from .image_templates import TEMPLATES

BRANCH = "mentat-coverage"
CONFIG = ".mentat/workspace.json"
UNSCOPED = "Scope not yet defined"


class WorkspaceError(ValueError):
    """A refused workspace request. code is the wire error code: invalid_request or not_found."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def _state(state: Path) -> Path:
    return Path(state).expanduser().resolve()


def copies_root(state: Path) -> Path:
    """The directory of copies: a sibling of STATE, so that no copy sits under STATE."""
    state = _state(state)
    return state.with_name(state.name + "-copies")


def _overlaps(a: Path, b: Path) -> bool:
    return a.is_relative_to(b) or b.is_relative_to(a)


def _valid_wid(value: object) -> bool:
    try:
        return isinstance(value, str) and str(uuid.UUID(value)) == value
    except ValueError:
        return False


def record_path(state: Path, wid: str) -> Path:
    if not _valid_wid(wid):
        raise WorkspaceError("not_found", "Workspace not found")
    return _state(state) / "workspaces" / wid / "record.json"


def _read_record(state: Path, wid: str) -> dict:
    path = record_path(state, wid)
    if not path.is_file():
        raise WorkspaceError("not_found", "Workspace not found")
    return evidence.read_json(path)


def _clone(source: Path, copy: Path) -> None:
    """A local clone without hardlinks. Only the file transport is allowed, because autonomy_runtime.git refuses it."""
    env = {**gitio.git_env(), "GIT_ALLOW_PROTOCOL": "file", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    code, _, _ = process.run(
        ["git", "-c", "core.hooksPath=/dev/null", "-C", str(source), "clone", "--quiet", "--no-hardlinks",
         "--", str(source), str(copy)],
        output_limit=65536, timeout=300, env=env, stderr=False,
    )
    if code:
        raise ValueError("git clone failed")  # git's stderr can name host paths, so it is not shown


def git_commit(copy: Path, message: str, paths: list[str]) -> str:
    """Commit `paths` with the Mentat identity, no hooks and no signing; return the new HEAD."""
    git(copy, "add", "-f", "--", *paths)
    git(copy, "-c", "user.name=Mentat", "-c", "user.email=mentat@localhost", "-c", "commit.gpgsign=false",
        "commit", "--quiet", "--no-verify", "--allow-empty", "-m", message)
    return git(copy, "rev-parse", "--verify", "HEAD^{commit}")


def _configure(copy: Path, template: str) -> None:
    """Write .mentat/workspace.json from the source's file or the default, and the template Dockerfile unless the source has one."""
    mentat = copy / ".mentat"
    if mentat.is_symlink() or (mentat.exists() and not mentat.is_dir()):
        raise ValueError(".mentat must be a directory")
    mentat.mkdir(exist_ok=True)
    path = copy / CONFIG
    if path.is_symlink():
        raise ValueError(f"{CONFIG} must be a regular file")
    base = validate_config(canonical.decode_json(path.read_bytes())) if path.exists() else default_config(copy)
    config = validate_config({**base, "base_branch": BRANCH, "auto_merge": False, "local_checks": [],
                              "source_checks": [], "worker_checks": [], "scope": UNSCOPED})
    path.write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    if not os.path.lexists(copy / image.DOCKERFILE):
        image.init(copy, template)


def check_source(state: Path, repo: Path) -> Path:
    """The resolved source repository, which must be the root of a Git repository with commits outside Mentat state.

    Raises WorkspaceError("invalid_request") for any other repo. Nothing is written.
    """
    state = _state(state)
    copies = copies_root(state)
    repo = Path(repo).expanduser().resolve()
    try:
        root = Path(git(repo, "rev-parse", "--show-toplevel")).resolve()
    except GitCommandError as exc:
        raise WorkspaceError("invalid_request", "repo must be a Git repository") from exc
    if root != repo:
        raise WorkspaceError("invalid_request", "repo must be the root of a Git repository")
    if _overlaps(repo, state) or _overlaps(repo, copies):
        raise WorkspaceError("invalid_request", "repo must not be inside or contain Mentat state or its copies")
    try:
        image.resolve_revision(repo)
    except GitCommandError as exc:
        raise WorkspaceError("invalid_request", "repo has no commits") from exc
    return repo


def create(state: Path, repo: Path, template: str) -> dict:
    """Copy `repo` into a new workspace, configure it, pin its runner image and record it.

    Refusals raise WorkspaceError before anything is written. A failed build raises ValueError and leaves no copy or record.
    """
    if template not in TEMPLATES:
        raise WorkspaceError("invalid_request", "template must be rust, python or node")
    state = _state(state)
    copies = copies_root(state)
    repo = check_source(state, repo)
    source_head = image.resolve_revision(repo)

    wid = str(uuid.uuid4())
    final = copies / wid
    partial = copies / f".{wid}.partial"
    evidence.durable_directory(copies)
    try:
        _clone(repo, partial)
        for name in git(partial, "remote").split():
            git(partial, "remote", "remove", name)
        git(partial, "checkout", "--quiet", "-B", BRANCH, source_head)
        _configure(partial, template)
        configured = git_commit(partial, "Mentat workspace configuration", [CONFIG, image.DOCKERFILE])
        built = image.build(partial, configured)
        image.pin(partial, built["imageId"])
        pinned = git_commit(partial, "Pin runner image", [CONFIG])
        partial.rename(final)
    except BaseException:
        shutil.rmtree(partial, ignore_errors=True)
        raise

    record = {
        "version": 1, "workspaceId": wid, "sourceRepo": str(repo), "sourceHead": source_head,
        "copy": str(final), "branch": BRANCH, "template": template, "createdAt": evidence.now(),
        "configCommit": configured, "pinCommit": pinned, "imageId": built["imageId"],
        "dockerfileSha256": built["dockerfileSha256"],
    }
    try:
        evidence.write_record(record_path(state, wid), canonical.json_bytes(record))
    except BaseException:
        shutil.rmtree(final, ignore_errors=True)
        raise
    return {
        "workspaceId": wid, "copy": str(final), "sourceRepo": str(repo), "sourceHead": source_head,
        "branch": BRANCH, "head": pinned, "imageId": built["imageId"],
        "dockerfileSha256": built["dockerfileSha256"], "logTail": built["logTail"],
    }


def _pinned_image(copy: Path, head: str) -> str | None:
    try:
        return canonical.decode_json(gitio.read_file(copy, head, CONFIG))["runner"]["image"]
    except (KeyError, TypeError, ValueError):
        return None


def get(state: Path, wid: str) -> dict:
    """The record plus the copy's HEAD, whether it is clean, and the runner image pinned at HEAD (None when unpinned)."""
    record = _read_record(state, wid)
    copy = Path(record["copy"])
    head = git(copy, "rev-parse", "--verify", "HEAD^{commit}")
    return {
        **record, "head": head,
        "clean": not git(copy, "status", "--porcelain=v1", "--untracked-files=all"),
        "imageId": _pinned_image(copy, head),
    }


def list(state: Path, repo: Path | None = None) -> list[dict]:
    """Workspace records, newest first; `repo` keeps only copies made from that source repository."""
    root = _state(state) / "workspaces"
    if not root.is_dir():
        return []
    source = None if repo is None else str(Path(repo).expanduser().resolve())
    records = [evidence.read_json(path) for path in root.glob("*/record.json")]
    records = [record for record in records if source is None or record["sourceRepo"] == source]
    return sorted(records, key=lambda record: record["createdAt"], reverse=True)
