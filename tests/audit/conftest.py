"""Fixtures shared by the SCL tests: a git repository pinned at its only commit, with one file (or, for the amendment
tests, one file and one document)."""

import pytest
from helpers import commit, git


@pytest.fixture
def repo(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    return root, commit(root)


@pytest.fixture
def repo_with_doc(tmp_path):
    """The conftest repository plus a document, so an amendment can cite a source that is not code."""
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    (root / "docs").mkdir()
    (root / "docs" / "queue.md").write_text("Entries leave in arrival order.\n")
    return root, commit(root)
