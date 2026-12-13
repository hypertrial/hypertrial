import subprocess
import zlib
from contextlib import contextmanager
from pathlib import Path

# The examples a behavioural claim needs: one the claim requires, and one it rules out.
CLAIM_EXAMPLES = [
    {"kind": "accepted", "start": "queue holds A", "action": "dequeue", "result": "A is returned"},
    {
        "kind": "forbidden",
        "start": "queue holds A, B",
        "action": "dequeue",
        "result": "B is returned",
    },
]


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def commit(repo, message="fixture"):
    git(repo, "add", "-A")
    git(repo, "-c", "commit.gpgsign=false", "commit", "-qm", message)
    return git(repo, "rev-parse", "HEAD")


def cat_object(repo, kind, oid):
    """Return the raw content of a Git object."""
    return subprocess.run(
        ["git", "-C", str(repo), "cat-file", kind, oid], check=True, capture_output=True
    ).stdout


@contextmanager
def replaced_loose_object(repo, oid, kind, content):
    """Swap a loose object for a well-formed object with other content, under the same ID."""
    path = Path(repo) / ".git/objects" / oid[:2] / oid[2:]
    original, mode = path.read_bytes(), path.stat().st_mode
    path.chmod(0o644)
    path.write_bytes(zlib.compress(b"%s %d\0" % (kind.encode(), len(content)) + content))
    try:
        yield
    finally:
        path.chmod(0o644)
        path.write_bytes(original)
        path.chmod(mode)


# The challenge answer of a round that finds no claim failing, for tests that do not test challenges.
NO_HITS = {"hits": []}
