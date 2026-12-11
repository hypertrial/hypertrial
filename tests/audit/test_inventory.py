import os

import pytest
from helpers import commit, git

from hypertrial.audit import inventory
from hypertrial.audit.records import InventoryKind

FILES = {
    "src/queue.py": b"def put(item):\n    return item\n",
    "tests/test_queue.py": b"def test_put():\n    pass\n",
    "README.md": b"# Queue\n",
    "LICENSE": b"MIT\n",
    "tools/run.sh": b"echo run\n",
    "config/settings.toml": b"limit = 1\n",
}


def _repo(root):
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    for path, data in FILES.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_bytes(data)
    return commit(root)


@pytest.mark.parametrize(
    ("path", "kind"),
    [
        ("tests/test_queue.py", InventoryKind.TEST),
        ("src/pkg/tests/helper.py", InventoryKind.TEST),
        ("pkg/test_io.py", InventoryKind.TEST),
        ("pkg/io_test.py", InventoryKind.TEST),
        ("pkg/conftest.py", InventoryKind.TEST),
        ("test/helpers.py", InventoryKind.TEST),  # a root-level test/ directory
        ("src/test/helpers.py", InventoryKind.CODE),  # only a root-level test/ counts
        ("README.md", InventoryKind.DOC),
        ("notes/design.rst", InventoryKind.DOC),
        ("docs/guide.txt", InventoryKind.DOC),
        ("docs/guide.md", InventoryKind.DOC),
        ("docs/example.py", InventoryKind.CODE),  # code is code even under docs/
        ("docs/build.sh", InventoryKind.CODE),
        ("LICENSE", InventoryKind.DOC),
        ("src/queue.py", InventoryKind.CODE),
        ("src/queue.pyi", InventoryKind.CODE),
        ("tools/run.sh", InventoryKind.CODE),
        ("pkg/tester.py", InventoryKind.CODE),
        ("config/settings.toml", InventoryKind.OTHER),
        (".github/workflows/ci.yml", InventoryKind.OTHER),
        ("Makefile", InventoryKind.OTHER),
    ],
)
def test_classify_by_path(path, kind):
    assert inventory.classify(path) is kind


def test_build_inventories_the_pinned_commit_not_the_working_tree(tmp_path):
    revision = _repo(tmp_path)
    (tmp_path / "src/queue.py").write_bytes(b"def put(item):\n    return 1\n")  # uncommitted edit
    (tmp_path / "untracked.py").write_bytes(b"x = 1\n")  # not tracked, so not listed

    built = inventory.build(tmp_path, revision)

    assert built.revision == revision
    items = {item.path: item for item in built.items}
    assert set(items) == set(FILES)
    for path in FILES:
        assert items[path].blob_digest == git(tmp_path, "rev-parse", f"{revision}:{path}")
    assert items["src/queue.py"].kind is InventoryKind.CODE
    assert items["tests/test_queue.py"].kind is InventoryKind.TEST
    assert items["README.md"].kind is InventoryKind.DOC
    assert items["config/settings.toml"].kind is InventoryKind.OTHER


def test_a_symlink_is_other_whatever_its_name(tmp_path):
    _repo(tmp_path)
    os.symlink("src/queue.py", tmp_path / "alias.py")  # a link named like code
    revision = commit(tmp_path, "add a link")

    items = {item.path: item for item in inventory.build(tmp_path, revision).items}

    assert items["alias.py"].symlink is True
    assert items["alias.py"].kind is InventoryKind.OTHER
    assert items["alias.py"].blob_digest == git(tmp_path, "rev-parse", f"{revision}:alias.py")
    assert items["src/queue.py"].symlink is False
    assert items["src/queue.py"].kind is InventoryKind.CODE


def test_build_refuses_a_revision_that_is_not_a_full_commit_id(tmp_path):
    _repo(tmp_path)
    with pytest.raises(ValueError, match="full commit ID"):
        inventory.build(tmp_path, "HEAD")


def test_build_refuses_a_commit_the_repository_does_not_have(tmp_path):
    _repo(tmp_path)
    with pytest.raises(ValueError):
        inventory.build(tmp_path, "2" * 40)
