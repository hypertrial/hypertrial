"""The audit scope of one workspace: the approved manifest, its seeded FAS and spec.md, and the Gate A subject.

The manifest lives in STATE/workspaces/<wid>/scope.json, not in the copy. load_scope needs the copy's HEAD as its
source revision, and a commit cannot name its own hash, so the copy only carries the FAS, spec.md and workspace.json.
"""

import fcntl
import json
import os
import re
import stat
import tempfile
import uuid
from collections.abc import Iterator
from contextlib import contextmanager
from copy import deepcopy
from pathlib import Path

from . import canonical, evidence, gitio, workspace
from .audit_scope import AuditScope, load_scope
from .autonomy_config import validate_config
from .autonomy_spec_scope import AREAS, FAS_PATH, validate_specification

COMMIT = "Approve-ready audit scope"
STALE = "The copy changed since this scope was saved. Save the scope again."


def _invalid(message: str) -> workspace.WorkspaceError:
    return workspace.WorkspaceError("invalid_request", message)


def _scope_path(state: Path, wid: str) -> Path:
    # workspace.record_path refuses a malformed workspace ID before a path is built from it.
    return workspace.record_path(state, wid).with_name("scope.json")


def _pretty(value: object) -> bytes:
    # The layout of the other committed Mentat files (workspace.json, FAS).
    return (json.dumps(value, indent=2) + "\n").encode()


def _tracked(copy: Path, head: str) -> list[str]:
    """The regular files at head, the only paths load_scope accepts as components and obligation sources."""
    listing = gitio.run(copy, "ls-tree", "-r", "-z", head, limit=gitio.MAX_LISTING_BYTES)
    paths = []
    for entry in listing.split(b"\0"):
        metadata, _, name = entry.partition(b"\t")
        if name and metadata.split(b" ", 1)[0] in (b"100644", b"100755"):
            paths.append(os.fsdecode(name))
    return paths


def _head_config(copy: Path, head: str) -> dict:
    return validate_config(canonical.decode_json(gitio.read_file(copy, head, workspace.CONFIG)))


def _head_fas(copy: Path, head: str) -> dict:
    return canonical.decode_json(gitio.read_file(copy, head, FAS_PATH))


def _counts(fas: dict) -> dict:
    return {
        "records": len(fas["requirements"]),
        "areas": len({r["area"] for r in fas["requirements"]}),
    }


def _load(path: Path, copy: Path, head: str, plan: list) -> AuditScope:
    return load_scope(path, source=head, paths=_tracked(copy, head), commands=plan)


def _candidate(wid: str, manifest: dict, head: str) -> dict:
    """The manifest as it is stored: a missing requirement_id becomes the uuid5 its FAS record uses."""
    candidate = deepcopy(manifest)
    obligations = candidate.get("obligations")
    for obligation in obligations if isinstance(obligations, list) else []:
        if (
            isinstance(obligation, dict)
            and "requirement_id" not in obligation
            and isinstance(obligation.get("id"), str)
        ):
            obligation["requirement_id"] = str(uuid.uuid5(uuid.UUID(wid), obligation["id"]))
    candidate["source_revision"] = head
    return candidate


def _seed(copy: Path, wid: str, scope: AuditScope, source_head: str) -> tuple[dict, list[str]]:
    """One record per obligation, then an uncertain placeholder for each area they leave uncovered.

    A statement must occur exactly once in its source at source_head; the errors say which do not.
    """
    records, errors = [], []
    for ob in scope.obligations:
        _, blob, data = gitio.read_file_entry(copy, source_head, ob.source)
        try:
            text = data.decode()
        except UnicodeDecodeError:
            errors.append(f"{ob.id}: {ob.source} is not UTF-8 text")
            continue
        found = [m.start() for m in re.finditer(f"(?={re.escape(ob.statement)})", text)]
        if len(found) != 1:
            errors.append(
                f"{ob.id}: the statement occurs {len(found)} times in {ob.source} at {source_head}; "
                "it must occur exactly once"
            )
            continue
        first = text.count("\n", 0, found[0]) + 1
        last = first + ob.statement.count("\n")
        records.append(
            {
                "id": ob.requirement_id,
                "area": "functional",
                "statement": ob.statement,
                "origin": "intended",
                "spec_path": scope.notes_path,
                "status": "unattempted",
                "citations": [
                    {
                        "path": ob.source,
                        "revision": source_head,
                        "source": f"lines {first}-{last}, blob {blob}",
                    }
                ],
            }
        )
    covered = {record["area"] for record in records}
    for area in AREAS:
        if area not in covered:
            records.append(
                {
                    "id": str(uuid.uuid5(uuid.UUID(wid), f"area:{area}")),
                    "area": area,
                    "statement": f"No {area} requirement is stated in the approved scope; this area is unknown.",
                    "origin": "uncertain",
                    "spec_path": scope.notes_path,
                    "status": "unattempted",
                    "citations": [],
                }
            )
    return {"schema_version": 1, "requirements": records, "claims": [], "surfaces": []}, errors


def _spec(records: list[dict]) -> bytes:
    blocks = [
        f"<!-- mentat:requirement-id={r['id']}; area={r['area']} -->\n{r['statement']}\n"
        for r in records
    ]
    return ("# Audit scope\n\n" + "\n".join(blocks)).encode()


@contextmanager
def _locked(state: Path, wid: str) -> Iterator[None]:
    """Hold the workspace's exclusive lock, so concurrent saves cannot race on git's index or on scope.json."""
    path = workspace.record_path(state, wid).with_name("scope.lock")
    if not path.parent.is_dir():
        raise workspace.WorkspaceError("not_found", "Workspace not found")
    with path.open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def _guard(copy: Path, head: str, names: list[str]) -> None:
    """Refuse unless each target's parents are real directories, at the copy and at HEAD, and its leaf is a regular file.

    Runs before any write, so a refused save leaves nothing behind. Symlinks fail the lstat checks.
    """
    parents = set()
    for name in names:
        parts = name.split("/")
        for depth in range(1, len(parts) + 1):
            prefix = "/".join(parts[:depth])
            try:
                mode = os.lstat(copy / prefix).st_mode
            except FileNotFoundError:
                break
            leaf = depth == len(parts)
            if not (stat.S_ISREG(mode) if leaf else stat.S_ISDIR(mode)):
                kind = "regular file" if leaf else "directory"
                raise _invalid(f"{prefix} must be a {kind} inside the copy")
            if not leaf:
                parents.add(prefix)
    for prefix in parents:
        listing = gitio.run(
            copy, "ls-tree", "-z", head, "--", prefix, limit=gitio.MAX_LISTING_BYTES
        )
        for entry in listing.split(b"\0"):
            meta, _, listed = entry.partition(b"\t")
            if os.fsdecode(listed) == prefix and meta.split(b" ", 1)[0] != b"040000":
                raise _invalid(f"{prefix} must be a directory at HEAD")


def _current(copy: Path, name: str) -> bytes | None:
    """The bytes of a copy file, or None when it is absent. Call _guard first: a symlinked parent is not refused here."""
    try:
        fd = os.open(copy / name, os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return None
    except OSError as exc:
        raise _invalid(f"{name} must be a regular file inside the copy") from exc
    with os.fdopen(fd, "rb") as stream:
        return stream.read()


def _write(copy: Path, name: str, data: bytes) -> None:
    """Write a copy file without following links. Each missing parent is made one level at a time and re-checked."""
    parts = name.split("/")
    for depth in range(1, len(parts)):
        prefix = "/".join(parts[:depth])
        try:
            (copy / prefix).mkdir()
        except FileExistsError:
            pass
        if not stat.S_ISDIR(os.lstat(copy / prefix).st_mode):
            raise _invalid(f"{prefix} must be a directory inside the copy")
    try:
        fd = os.open(copy / name, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o666)
    except OSError as exc:
        raise _invalid(f"{name} must be a regular file inside the copy") from exc
    with os.fdopen(fd, "wb") as stream:
        stream.write(data)


def _check_specification(fas: bytes, spec: bytes, notes_path: str) -> list[str]:
    """validate_specification on a temporary copy of the seed, so the repository is not touched."""
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        (root / FAS_PATH).parent.mkdir()
        (root / FAS_PATH).write_bytes(fas)
        (root / notes_path).parent.mkdir(parents=True)
        (root / notes_path).write_bytes(spec)
        try:
            validate_specification(root)
        except ValueError as exc:
            return [str(exc)]
    return []


def save(state: Path, wid: str, summary: str, plan: list, manifest: dict) -> dict:
    """Validate a scope against the copy's HEAD, then seed, commit and store it.

    A failed check returns {status: invalid} and writes nothing. A bad parameter or a dirty copy raises WorkspaceError.
    """
    if (
        not isinstance(summary, str)
        or not summary.strip()
        or len(summary) > 500
        or re.search(r"[\r\n]", summary)
    ):
        raise _invalid("summary must be one line of 1 to 500 characters")
    if not isinstance(plan, list) or not 1 <= len(plan) <= 32:
        raise _invalid("plan must be a list of 1 to 32 check commands")
    if (
        not isinstance(manifest, dict)
        or "source_revision" in manifest
        or "notes_path" not in manifest
    ):
        raise _invalid(
            "manifest must be an audit scope without source_revision and with notes_path"
        )
    with _locked(state, wid):
        return _save_locked(state, wid, summary, plan, manifest)


def _save_locked(state: Path, wid: str, summary: str, plan: list, manifest: dict) -> dict:
    info = workspace.get(state, wid)
    if not info["clean"]:
        raise _invalid("The copy has uncommitted changes; discard them before saving the scope")
    copy, head = Path(info["copy"]), info["head"]
    try:
        config = validate_config(
            {**_head_config(copy, head), "worker_checks": plan, "scope": summary}
        )
    except ValueError as exc:
        raise _invalid(str(exc)) from exc

    candidate = _candidate(wid, manifest, head)
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "scope.json"
        try:
            path.write_bytes(canonical.json_bytes(candidate))
            scope = _load(path, copy, head, plan)
        except ValueError as exc:
            return {"status": "invalid", "errors": [str(exc)]}
    if scope.notes_path is None:
        raise _invalid("manifest must name notes_path")
    notes_path = scope.notes_path

    fas, errors = _seed(copy, wid, scope, info["sourceHead"])
    if errors:
        return {"status": "invalid", "errors": errors}
    fas_bytes, spec = _pretty(fas), _spec(fas["requirements"])
    errors = _check_specification(fas_bytes, spec, notes_path)
    if errors:
        return {"status": "invalid", "errors": errors}

    files = {workspace.CONFIG: _pretty(config), FAS_PATH: fas_bytes, notes_path: spec}
    _guard(copy, head, list(files))
    changed = [name for name, data in files.items() if _current(copy, name) != data]
    for name in changed:
        _write(copy, name, files[name])
    if changed:
        head = workspace.git_commit(copy, COMMIT, changed)
    raw = canonical.json_bytes({**candidate, "source_revision": head})
    evidence.write_record(_scope_path(state, wid), raw)
    _load(
        _scope_path(state, wid), copy, head, plan
    )  # the stored manifest is checked again at the new HEAD
    subject = approval_subject(state, wid)
    return {
        "status": "saved",
        "scopeDigest": canonical.digest(raw),
        "revision": head,
        "committed": bool(changed),
        "fas": _counts(fas),
        "subjectDigest": canonical.digest(canonical.json_bytes(subject)),
    }


def approval_subject(state: Path, wid: str) -> dict:
    """The exact Gate A subject for the saved scope. It refuses unless the scope is current, valid and pinned."""
    info = workspace.get(state, wid)
    copy, head = Path(info["copy"]), info["head"]
    path = _scope_path(state, wid)
    if not path.is_file():
        raise _invalid("Save the scope before approving it")
    if not info["clean"]:
        raise _invalid("The copy has uncommitted changes; discard them and save the scope again")
    raw = path.read_bytes()
    if canonical.decode_json(raw, limit=None)["source_revision"] != head:
        raise _invalid(STALE)
    if info["imageId"] is None:
        raise _invalid("The runner image is not pinned; create the workspace again")
    try:
        _load(path, copy, head, _head_config(copy, head)["worker_checks"])
    except ValueError as exc:
        raise _invalid(f"The saved scope is invalid: {exc}") from exc
    return {
        "workspaceId": wid,
        "copy": info["copy"],
        "revision": head,
        "scopeDigest": canonical.digest(raw),
        "fasDigest": canonical.digest(gitio.read_file(copy, head, FAS_PATH)),
        "workspaceDigest": canonical.digest(gitio.read_file(copy, head, workspace.CONFIG)),
        "imageId": info["imageId"],
    }


def get(state: Path, wid: str) -> dict:
    """The saved scope as scope.get reports it. The service adds approval status from the journal.

    subject and subjectDigest are present when approval_subject holds. Otherwise detail says why. revision is
    the HEAD the manifest was saved at.
    """
    info = workspace.get(state, wid)
    copy, head = Path(info["copy"]), info["head"]
    path = _scope_path(state, wid)
    if not path.is_file():
        return {"status": "empty"}
    raw = path.read_bytes()
    stored = canonical.decode_json(raw, limit=None)
    config = _head_config(copy, head)
    result = {
        "summary": config["scope"],
        "plan": config["worker_checks"],
        "manifest": {key: value for key, value in stored.items() if key != "source_revision"},
        "scopeDigest": canonical.digest(raw),
        "revision": stored["source_revision"],
        "fas": _counts(_head_fas(copy, head)),
    }
    if not info["clean"] or stored["source_revision"] != head:
        return {**result, "status": "stale", "detail": STALE}
    try:
        subject = approval_subject(state, wid)
    except workspace.WorkspaceError as exc:
        return {**result, "status": "saved", "detail": str(exc)}
    return {
        **result,
        "status": "saved",
        "subject": subject,
        "subjectDigest": canonical.digest(canonical.json_bytes(subject)),
    }
