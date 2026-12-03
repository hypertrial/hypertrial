"""Specification-driven verification of changes in Git repositories."""

# Capture source identity before any verifier submodule loads. Project loading checks the
# classified verifier files against this snapshot before binding their bytes to approvals.
import hashlib
from pathlib import Path

_SOURCE_IDENTITIES = {}
for _path in Path(__file__).parent.glob("*.py"):
    try:
        _SOURCE_IDENTITIES[_path.name] = hashlib.sha256(_path.read_bytes()).digest()
    except OSError:
        # A missing or unreadable verifier is rejected when a project is loaded.
        pass


def verifier_source_matches(filename: str, content: bytes) -> bool:
    """Check that the verifier source still matches the package startup identity."""
    return hashlib.sha256(content).digest() == _SOURCE_IDENTITIES.get(filename)
