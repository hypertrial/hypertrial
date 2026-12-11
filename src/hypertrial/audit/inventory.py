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
    parts = PurePosixPath(path).parts
    name, directories = parts[-1], parts[:-1]
    if (
        "tests" in directories
        or name == "conftest.py"
        or (name.endswith(".py") and (name.startswith("test_") or name.endswith("_test.py")))
    ):
        return InventoryKind.TEST
    if "docs" in directories or name == "LICENSE" or name.endswith((".md", ".rst")):
        return InventoryKind.DOC
    if name.endswith(CODE_SUFFIXES):
        return InventoryKind.CODE
    return InventoryKind.OTHER


def build(repo: Path, revision: str) -> Inventory:
    """Inventory the tree of `revision`, which must be a full commit ID in `repo`.

    The listing is checked against the tree objects, as runtime.source_tree does, and then no blob is read. Raises
    ValueError when the revision or the tree fails those checks, and on entries the runner rejects (such as
    submodules and unsafe paths).
    """
    deadline = time.monotonic() + 60
    pinned = gitio.verify_revision(repo, revision)
    roots = list(gitio.ls_tree(repo, pinned, "-z", [], deadline))
    records = list(gitio.ls_tree(repo, pinned, "-rtz", [], deadline))
    scopes = {row.split(b"\t", 1)[1] for row in roots}
    gitio.verify_listing(repo, pinned, records, scopes, roots)
    items = [
        InventoryItem(path=path, kind=classify(path), blob_digest=blob.decode("ascii"))
        for path, (_, blob) in runtime.tree_entries(records).items()
    ]
    return Inventory(revision=pinned, items=items)
