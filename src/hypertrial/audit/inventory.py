"""The inventory of a pinned revision: every tracked file, classified by path and identified by its Git blob ID.

Reads come from the revision's tree objects only, never the working tree, so an edited checkout cannot change the result.
"""

import time
from pathlib import Path, PurePosixPath

from .. import gitio, runtime
from .records import Inventory, InventoryItem, InventoryKind

# Source files other than Python. Extensions are matched case-sensitively, as Git paths are.
CODE_SUFFIXES = (
    ".py",
    ".pyi",
    ".js",
    ".jsx",
    ".mjs",
    ".cjs",
    ".ts",
    ".tsx",
    ".go",
    ".rs",
    ".java",
    ".kt",
    ".swift",
    ".c",
    ".h",
    ".cc",
    ".cpp",
    ".hpp",
    ".rb",
    ".sh",
    ".lean",
)


def classify(path: str) -> InventoryKind:
    """Classify a file by its path alone: tests first, then code by suffix (even under docs/), then docs, else other."""
    parts = PurePosixPath(path).parts
    name, directories = parts[-1], parts[:-1]
    if (
        "tests" in directories
        or directories[:1] == ("test",)  # a root-level test/ directory
        or name == "conftest.py"
        or (name.endswith(".py") and (name.startswith("test_") or name.endswith("_test.py")))
    ):
        return InventoryKind.TEST
    if name.endswith(CODE_SUFFIXES):
        return InventoryKind.CODE
    if "docs" in directories or name == "LICENSE" or name.endswith((".md", ".rst")):
        return InventoryKind.DOC
    return InventoryKind.OTHER


def _is_text(repo: Path, revision: str, path: str) -> bool:
    try:
        gitio.read_file(repo, revision, path).decode("utf-8")
    except UnicodeDecodeError:
        return False
    return True


def build(repo: Path, revision: str) -> Inventory:
    """Inventory the tree of `revision`, which must be a full commit ID in `repo`.

    The listing is checked against the tree objects, as runtime.source_tree does. A code, test or doc file is read once,
    to check that it is UTF-8 text: a file that is not is classified other, so the audit never reads it as material. Raises
    ValueError when the revision or the tree fails those checks, and on entries the runner rejects (such as
    submodules and unsafe paths).
    """
    deadline = time.monotonic() + 60
    pinned = gitio.verify_revision(repo, revision)
    roots = list(gitio.ls_tree(repo, pinned, "-z", [], deadline))
    records = list(gitio.ls_tree(repo, pinned, "-rtz", [], deadline))
    scopes = {row.split(b"\t", 1)[1] for row in roots}
    gitio.verify_listing(repo, pinned, records, scopes, roots)
    items = []
    for path, (mode, blob) in runtime.tree_entries(records).items():
        symlink = mode == 0o120000  # tree_entries reports a link as this mode
        kind = InventoryKind.OTHER if symlink else classify(path)
        if kind is not InventoryKind.OTHER and not _is_text(repo, pinned, path):
            kind = InventoryKind.OTHER
        items.append(
            InventoryItem(path=path, kind=kind, blob_digest=blob.decode("ascii"), symlink=symlink)
        )
    return Inventory(revision=pinned, items=items)
