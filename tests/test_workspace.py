import hashlib
import json
import subprocess
from pathlib import Path

import pytest

from mentat import evidence, image, workspace
from mentat.autonomy_config import validate_config

IMAGE = "sha256:" + "a" * 64


def git(repo, *args):
    identity = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"]
    return subprocess.run(
        ["git", "-C", str(repo), *identity, *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def make_repo(path: Path) -> Path:
    path.mkdir(parents=True)
    git(path, "init", "-q", "-b", "main")
    (path / "app.py").write_text("print('hi')\n")
    (path / "pkg").mkdir()
    (path / "pkg" / "data.txt").write_text("data\n")
    git(path, "add", "-A")
    git(path, "commit", "-qm", "initial")
    return path


def tree_digest(root: Path) -> dict[str, str]:
    """Every file and directory under root, .git included, keyed by relative path."""
    entries = {}
    for path in sorted(root.rglob("*")):
        key = str(path.relative_to(root))
        entries[key] = "dir" if path.is_dir() else hashlib.sha256(path.read_bytes()).hexdigest()
    return entries


@pytest.fixture
def builds(monkeypatch):
    """Replace the Docker build with a fake that reads the committed Dockerfile and returns a fixed image ID."""
    calls = []

    def fake_build(repo, rev):
        calls.append(rev)
        digest = hashlib.sha256(image.committed_dockerfile(repo, rev)).hexdigest()
        return {"imageId": IMAGE, "dockerfileSha256": digest, "revision": rev, "logTail": "fake build"}

    monkeypatch.setattr(image, "build", fake_build)
    return calls


def test_create_copies_repo_with_two_commits_on_branch(tmp_path, builds):
    source = make_repo(tmp_path / "src")
    state = tmp_path / "state"
    head = git(source, "rev-parse", "HEAD")

    result = workspace.create(state, source, "python")

    copy = Path(result["copy"])
    assert copy == workspace.copies_root(state) / result["workspaceId"]
    assert sorted(p.name for p in copy.parent.iterdir()) == [result["workspaceId"]]
    assert git(copy, "remote") == ""
    assert git(copy, "rev-parse", "--abbrev-ref", "HEAD") == "mentat-coverage"
    subjects = git(copy, "log", "--format=%s", "mentat-coverage").splitlines()
    assert subjects == ["Pin runner image", "Mentat workspace configuration", "initial"]
    assert git(copy, "rev-parse", "mentat-coverage~2") == head
    assert git(copy, "rev-parse", "HEAD") == result["head"]
    assert git(copy, "log", "-1", "--format=%an <%ae>", "mentat-coverage~1") == "Mentat <mentat@localhost>"
    assert builds == [git(copy, "rev-parse", "mentat-coverage~1")]
    assert git(copy, "show", "HEAD~1:.mentat/Dockerfile") == image.TEMPLATES["python"].strip()
    assert git(copy, "status", "--porcelain=v1", "--untracked-files=all") == ""


def test_workspace_json_is_valid_and_pinned(tmp_path, builds):
    source = make_repo(tmp_path / "src")
    result = workspace.create(tmp_path / "state", source, "python")
    copy = Path(result["copy"])

    config = validate_config(json.loads((copy / ".mentat" / "workspace.json").read_text()))
    committed = validate_config(json.loads(git(copy, "show", "HEAD:.mentat/workspace.json")))
    assert committed == config
    assert config["base_branch"] == "mentat-coverage"
    assert config["auto_merge"] is False
    assert config["local_checks"] == config["source_checks"] == config["worker_checks"] == []
    assert config["scope"] == "Scope not yet defined"
    assert config["runner"]["image"] == IMAGE


def test_source_repository_is_byte_identical(tmp_path, builds):
    source = make_repo(tmp_path / "src")
    before = tree_digest(source)

    workspace.create(tmp_path / "state", source, "python")

    assert tree_digest(source) == before


def test_record_and_get_report_clean_and_dirty(tmp_path, builds):
    source = make_repo(tmp_path / "src")
    state = tmp_path / "state"
    result = workspace.create(state, source, "python")
    wid = result["workspaceId"]

    record_path = state / "workspaces" / wid / "record.json"
    record = json.loads(record_path.read_text())
    assert record_path.stat().st_mode & 0o777 == 0o600
    assert record["version"] == 1 and record["workspaceId"] == wid
    assert record["sourceRepo"] == str(source) and record["sourceHead"] == git(source, "rev-parse", "HEAD")
    assert record["branch"] == "mentat-coverage" and record["template"] == "python"
    assert record["imageId"] == IMAGE and record["copy"] == result["copy"]
    assert record["configCommit"] == git(Path(result["copy"]), "rev-parse", "HEAD~1")
    assert record["pinCommit"] == result["head"]

    clean = workspace.get(state, wid)
    assert clean["clean"] is True and clean["head"] == result["head"] and clean["imageId"] == IMAGE

    (Path(result["copy"]) / "scratch.txt").write_text("edit\n")
    assert workspace.get(state, wid)["clean"] is False


def test_list_filters_by_repo_newest_first(tmp_path, builds):
    state = tmp_path / "state"
    first = make_repo(tmp_path / "one")
    second = make_repo(tmp_path / "two")
    assert workspace.list(state) == []

    workspace.create(state, first, "python")
    workspace.create(state, second, "rust")
    workspace.create(state, first, "node")

    everything = workspace.list(state)
    assert len(everything) == 3
    assert [r["createdAt"] for r in everything] == sorted((r["createdAt"] for r in everything), reverse=True)
    only_first = workspace.list(state, repo=first)
    assert [r["sourceRepo"] for r in only_first] == [str(first)] * 2
    assert [r["template"] for r in workspace.list(state, repo=second)] == ["rust"]


def test_get_unknown_workspace_is_not_found(tmp_path):
    with pytest.raises(workspace.WorkspaceError) as error:
        workspace.get(tmp_path / "state", "../escape")
    assert error.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError) as error:
        workspace.get(tmp_path / "state", "00000000-0000-4000-8000-000000000000")
    assert error.value.code == "not_found"


def test_refusals_write_nothing(tmp_path, builds):
    empty = tmp_path / "empty"
    empty.mkdir()
    git(empty, "init", "-q", "-b", "main")
    state = tmp_path / "state"
    source = make_repo(tmp_path / "src")
    inside_state = make_repo(state / "src")
    contains_state = make_repo(tmp_path / "outer")
    inside_copies = make_repo(workspace.copies_root(state) / "src")
    before = tree_digest(tmp_path)

    with pytest.raises(workspace.WorkspaceError, match="no commits") as error:
        workspace.create(state, empty, "python")
    assert error.value.code == "invalid_request"
    refused = [
        (state, inside_state),
        (contains_state / "state", contains_state),
        (state, inside_copies),
    ]
    for state_path, repo in refused:
        with pytest.raises(workspace.WorkspaceError, match="inside or contain"):
            workspace.create(state_path, repo, "python")
    with pytest.raises(workspace.WorkspaceError, match="template"):
        workspace.create(state, source, "go")

    assert builds == []
    assert tree_digest(tmp_path) == before


def test_failed_build_leaves_no_copy_and_no_record(tmp_path, monkeypatch):
    def failing_build(repo, rev):
        raise ValueError("image build failed")

    monkeypatch.setattr(image, "build", failing_build)
    source = make_repo(tmp_path / "src")
    state = tmp_path / "state"
    before = tree_digest(source)

    with pytest.raises(ValueError, match="image build failed"):
        workspace.create(state, source, "python")

    copies = workspace.copies_root(state)
    assert list(copies.iterdir()) == []
    assert workspace.list(state) == []
    assert not (state / "workspaces").exists()
    assert tree_digest(source) == before


def test_record_write_failure_removes_copy(tmp_path, builds, monkeypatch):
    def failing_write(path, data, **_):
        raise OSError("disk full")

    monkeypatch.setattr(evidence, "write_record", failing_write)
    source = make_repo(tmp_path / "src")
    state = tmp_path / "state"

    with pytest.raises(OSError, match="disk full"):
        workspace.create(state, source, "python")

    assert list(workspace.copies_root(state).iterdir()) == []


def test_committed_mentat_symlink_is_refused_without_writing_outside(tmp_path, builds):
    outside = tmp_path / "outside"
    outside.mkdir()
    source = tmp_path / "src"
    source.mkdir()
    git(source, "init", "-q", "-b", "main")
    (source / ".mentat").symlink_to(outside)
    git(source, "add", "-A")
    git(source, "commit", "-qm", "link")
    state = tmp_path / "state"

    with pytest.raises(ValueError, match=".mentat must be a directory"):
        workspace.create(state, source, "python")

    assert list(outside.iterdir()) == []
    assert list(workspace.copies_root(state).iterdir()) == []
    assert builds == []


def test_check_source_returns_the_root_and_refuses_the_rest(tmp_path):
    state = tmp_path / "state"
    source = make_repo(tmp_path / "src")
    empty = tmp_path / "empty"
    empty.mkdir()
    git(empty, "init", "-q", "-b", "main")
    inside = make_repo(state / "src")
    assert workspace.check_source(state, source) == source.resolve()

    refused = [(source / "pkg", "must be the root"), (empty, "has no commits"), (inside, "inside or contain")]
    for repo, message in refused:
        with pytest.raises(workspace.WorkspaceError, match=message) as error:
            workspace.check_source(state, repo)
        assert error.value.code == "invalid_request"
