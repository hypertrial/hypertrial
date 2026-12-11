"""Hypertrial: the Docker runner, sandbox and decision-journal plumbing for the v1 audit engine."""

import functools
import hashlib
from importlib.metadata import version
from pathlib import Path

PACKAGE = Path(__file__).resolve().parent


@functools.cache
def package_digest() -> str:
    """A digest of every Python source file in the package, in path order: the identity Duke pins."""
    files = sorted(PACKAGE.rglob("*.py"), key=lambda path: path.relative_to(PACKAGE).as_posix())
    package = hashlib.sha256()
    for path in files:
        data = path.read_bytes()
        name = path.relative_to(PACKAGE).as_posix().encode()
        package.update(name + b"\0" + str(len(data)).encode() + b"\0" + data)
    return package.hexdigest()


@functools.cache
def identity() -> dict:
    """The Hypertrial identity Duke pins: the package version and the digest of its Python sources."""
    return {"version": version("hypertrial"), "packageDigest": package_digest()}
