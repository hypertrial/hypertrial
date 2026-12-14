import json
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


def delta_from(old, new):
    """The refine answer that turns the old draft into the new one, in apply_edits' vocabulary: an edit for each claim and
    assumption that differs, each removal after them, and each coverage path whose claims differ. Claims keep the old order
    and new ones are appended, so the new draft must list them that way."""
    edits = []
    old_claims = {claim["id"]: claim for claim in old.get("claims", [])}
    new_claims = {claim["id"] for claim in new["claims"]}
    merged = {row["prior"]: row["into"] for row in new.get("merges", [])}
    for claim in new["claims"]:
        if old_claims.get(claim["id"]) != claim:
            op = "update_claim" if claim["id"] in old_claims else "add_claim"
            edits.append({"op": op, "claim": claim})
    for cid in old_claims:
        if cid not in new_claims:
            edits.append({"op": "remove_claim", "id": cid, "mergedInto": merged.get(cid, [])})
    old_assumptions = {row["id"]: row for row in old.get("assumptions", [])}
    new_assumptions = {row["id"] for row in new.get("assumptions", [])}
    for row in new.get("assumptions", []):
        if old_assumptions.get(row["id"]) != row:
            edits.append({"op": "set_assumption", "assumption": row})
    for aid in old_assumptions:
        if aid not in new_assumptions:
            edits.append({"op": "remove_assumption", "id": aid})
    old_coverage = {row["path"]: row["claimIds"] for row in old.get("coverage", [])}
    for row in new.get("coverage", []):
        if old_coverage.get(row["path"], []) != row["claimIds"]:
            status = "mapped" if row["claimIds"] else "unresolved"
            edits.append(
                {
                    "op": "set_coverage",
                    "path": row["path"],
                    "status": status,
                    "claimIds": row["claimIds"],
                }
            )
    return {"edits": [json.dumps(edit) for edit in edits]}
