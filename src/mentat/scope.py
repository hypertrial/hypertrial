"""The audit scope of one workspace: the approved form, its seeded FAS and spec.md, and the Gate A subject.

The manifest lives in STATE/workspaces/<wid>/scope.json, not in the copy. load_scope needs the copy's HEAD as its
source revision, and a commit cannot name its own hash, so the copy only carries the FAS, spec.md and workspace.json.
Owner requirements reach the subject through the FAS, but scopeDigest leaves them out, so each save's form is stored
write-once under saved/<subjectDigest>.json. The draft and the dry-run records sit beside it, in the same directory.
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
from itertools import zip_longest
from pathlib import Path

from . import canonical, evidence, gitio, workspace
from .audit_scope import AuditScope, load_scope
from .autonomy_config import validate_config
from .autonomy_spec_scope import AREAS, FAS_PATH, validate_specification

COMMIT = "Approve-ready audit scope"
STALE = "The copy changed since this scope was saved. Save the scope again."
FORM_KEYS = frozenset({"summary", "plan", "manifest", "requirements"})
MANIFEST_KEYS = frozenset({"version", "notes_path", "components", "obligations"})
COMPONENT_KEYS = frozenset({"id", "paths"})
OBLIGATION_KEYS = frozenset({"id", "statement", "source", "components", "depends_on", "assumptions", "checks"})
OBLIGATION_OPTIONAL = frozenset({"requirement_id", "witness"})
WITNESS_KEYS = frozenset({"command", "exit_code", "stdout_line"})
REQUIREMENT_KEYS = frozenset({"id", "area", "statement", "origin", "source"})
ORIGINS = ("intended", "observed", "inferred", "uncertain")
MAX_REQUIREMENTS = 64
# Duke's dry-run and change caps are derived from these (duke/packages/contracts/src/index.ts).
MAX_COMPONENTS = 64
MAX_OBLIGATIONS = 500
# The contract's label and notes_path patterns (duke/packages/contracts/src/index.ts).
LABEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,79}")
NOTES = re.compile(r"openspec/specs/[^/]+/spec\.md")


def _invalid(message: str) -> workspace.WorkspaceError:
    return workspace.WorkspaceError("invalid_request", message)


def scope_path(state: Path, wid: str) -> Path:
    # workspace.record_path refuses a malformed workspace ID before a path is built from it.
    return workspace.record_path(state, wid).with_name("scope.json")


def _wdir(state: Path, wid: str) -> Path:
    return scope_path(state, wid).parent


def _record_path(state: Path, wid: str, folder: str, digest: str) -> Path:
    # The digest names a file, so only the lowercase hex form that canonical.digest produces is accepted.
    if not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise _invalid("subject digest must be a sha256 hex digest")
    return _wdir(state, wid) / folder / f"{digest}.json"


def _read(path: Path) -> dict | None:
    return canonical.decode_json(path.read_bytes(), limit=None) if path.is_file() else None


def _pretty(value: object) -> bytes:
    # The layout of the other committed Mentat files (workspace.json, FAS).
    return (json.dumps(value, indent=2) + "\n").encode()


def tracked_files(copy: Path, head: str) -> list[str]:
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


def load(path: Path, copy: Path, head: str, plan: list) -> AuditScope:
    return load_scope(path, source=head, paths=tracked_files(copy, head), commands=plan)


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


def units(text: str) -> int:
    """The length of text in UTF-16 code units, which is how Duke's schema (JavaScript) measures a string."""
    return len(text.encode("utf-16-le", "surrogatepass")) // 2


def _text(value: object, high: int | None = None) -> bool:
    return isinstance(value, str) and value != "" and (high is None or units(value) <= high)


def _statement(value: object, high: int | None = None) -> bool:
    return isinstance(value, str) and _text(value, high) and value.strip() != "" and "\0" not in value


def _str(value: object) -> bool:
    return isinstance(value, str)


def _label(value: object) -> bool:
    return isinstance(value, str) and LABEL.fullmatch(value) is not None


def _canonical_uuid(value: object) -> bool:
    try:
        return isinstance(value, str) and str(uuid.UUID(value)) == value
    except ValueError:
        return False


def _items(value: object, check, *, low: int = 0, high: int | None = None) -> bool:
    return (
        isinstance(value, list)
        and len(value) >= low
        and (high is None or len(value) <= high)
        and all(check(item) for item in value)
    )


def _argv(value: object) -> bool:
    return _items(value, _text, low=1)


def _component(value: object) -> bool:
    return (
        isinstance(value, dict)
        and set(value) == COMPONENT_KEYS
        and _label(value["id"])
        and _items(value["paths"], _text, low=1)
    )


def _witness(value: object) -> bool:
    return (
        isinstance(value, dict)
        and set(value) == WITNESS_KEYS
        and _argv(value["command"])
        and type(value["exit_code"]) is int
        and 1 <= value["exit_code"] <= 125
        and _text(value["stdout_line"], 1024)
        and value["stdout_line"].strip() != ""
        and not re.search(r"[\r\n\0]", value["stdout_line"])
    )


def _obligation(value: object) -> bool:
    return (
        isinstance(value, dict)
        and OBLIGATION_KEYS <= set(value) <= OBLIGATION_KEYS | OBLIGATION_OPTIONAL
        and _label(value["id"])
        and _statement(value["statement"])
        and _text(value["source"])
        and _items(value["components"], _label)
        and _items(value["depends_on"], _label)
        and _items(value["assumptions"], _str)
        and _items(value["checks"], _argv)
        and ("requirement_id" not in value or _canonical_uuid(value["requirement_id"]))
        and ("witness" not in value or _witness(value["witness"]))
    )


def _manifest(value: object) -> bool:
    return (
        isinstance(value, dict)
        and set(value) == MANIFEST_KEYS
        and type(value["version"]) is int
        and value["version"] == 1
        and isinstance(value["notes_path"], str)
        and NOTES.fullmatch(value["notes_path"]) is not None
        and _items(value["components"], _component, high=MAX_COMPONENTS)
        and _items(value["obligations"], _obligation, high=MAX_OBLIGATIONS)
    )


def _requirement(value: object) -> bool:
    return (
        isinstance(value, dict)
        and {"area", "statement", "origin"} <= set(value) <= REQUIREMENT_KEYS
        and _str(value["area"])
        and _str(value["origin"])
        and _statement(value["statement"], 1000)
        and ("id" not in value or _canonical_uuid(value["id"]))
        and ("source" not in value or _text(value["source"], 4096))
    )


def _shape(form: object) -> None:
    """Refuse a form that Duke's scope schema would reject. These are invalid_request, not validation errors."""
    if not isinstance(form, dict) or set(form) != FORM_KEYS:
        raise _invalid("scope form must have exactly summary, plan, manifest and requirements")
    summary = form["summary"]
    if (
        not isinstance(summary, str)
        or not summary.strip()
        or units(summary) > 500
        or re.search(r"[\r\n\0]", summary)
    ):
        raise _invalid("summary must be one line of 1 to 500 characters")
    if not _items(form["plan"], _argv, low=1, high=32):
        raise _invalid("plan must be a list of 1 to 32 check commands, each a list of non-empty strings")
    if not _manifest(form["manifest"]):
        raise _invalid(
            "manifest must be an audit scope with version 1, notes_path, components and obligations, "
            "and without source_revision"
        )
    if not _items(form["requirements"], _requirement, high=MAX_REQUIREMENTS):
        raise _invalid(
            f"requirements must be a list of at most {MAX_REQUIREMENTS} requirements, each with area, "
            "statement and origin and optionally id and source"
        )


def _requirements(wid: str, requirements: list, reserved: set) -> tuple[list[dict], list[str]]:
    """Fill in each missing requirement id, then check area, origin and id distinctness."""
    normalised, errors, seen = [], [], set()
    for requirement in requirements:
        statement = requirement["statement"]
        rid = requirement["id"] if "id" in requirement else str(
            uuid.uuid5(uuid.UUID(wid), "requirement:" + statement)
        )
        item = {
            "id": rid,
            "area": requirement["area"],
            "statement": statement,
            "origin": requirement["origin"],
        }
        if "source" in requirement:
            item["source"] = requirement["source"]
        if rid in reserved:
            errors.append(f"{rid}: requirement id is an obligation's requirement_id")
        elif rid in seen:
            errors.append(f"{rid}: requirement id is used more than once")
        seen.add(rid)
        if item["area"] not in AREAS:
            errors.append(f"{rid}: area must be one of {', '.join(AREAS)}")
        if item["origin"] not in ORIGINS:
            errors.append(f"{rid}: origin must be one of {', '.join(ORIGINS)}")
        normalised.append(item)
    return normalised, errors


def _locate(
    copy: Path, source_head: str, source: str, statement: str, label: str
) -> tuple[str | None, str | None]:
    """The citation location of a statement that occurs exactly once in source at source_head, or why not."""
    try:
        _, blob, data = gitio.read_file_entry(copy, source_head, source)
    except ValueError as exc:  # a file added after source_head is missing there
        return None, f"{label}: {exc}"
    try:
        text = data.decode()
    except UnicodeDecodeError:
        return None, f"{label}: {source} is not UTF-8 text"
    found = [m.start() for m in re.finditer(f"(?={re.escape(statement)})", text)]
    if len(found) != 1:
        return None, (
            f"{label}: the statement occurs {len(found)} times in {source} at {source_head}; "
            "it must occur exactly once"
        )
    first = text.count("\n", 0, found[0]) + 1
    last = first + statement.count("\n")
    return f"lines {first}-{last}, blob {blob}", None


def _record(
    rid: str,
    area: str,
    statement: str,
    origin: str,
    spec_path: str,
    citations: list[dict],
) -> dict:
    return {
        "id": rid,
        "area": area,
        "statement": statement,
        "origin": origin,
        "spec_path": spec_path,
        "status": "unattempted",
        "citations": citations,
    }


def _seed(
    copy: Path,
    wid: str,
    obligations: tuple,
    requirements: list[dict],
    notes_path: str,
    source_head: str,
    tracked: set[str],
) -> tuple[dict, list[str]]:
    """Obligation records, then owner requirement records, then an uncertain placeholder for each uncovered area.

    A statement must occur exactly once in its source at source_head; the errors say which do not.
    """
    records, errors = [], []
    for ob in obligations:
        location, error = _locate(copy, source_head, ob.source, ob.statement, ob.id)
        if error:
            errors.append(error)
            continue
        citation = {"path": ob.source, "revision": source_head, "source": location}
        records.append(
            _record(ob.requirement_id, "functional", ob.statement, "intended", notes_path, [citation])
        )
    for requirement in requirements:
        citations = []
        if "source" in requirement:
            source = requirement["source"]
            if source not in tracked:
                errors.append(f"{requirement['id']}: {source} is not a tracked regular file at HEAD")
                continue
            location, error = _locate(
                copy, source_head, source, requirement["statement"], requirement["id"]
            )
            if error:
                errors.append(error)
                continue
            citations = [{"path": source, "revision": source_head, "source": location}]
        records.append(
            _record(
                requirement["id"],
                requirement["area"],
                requirement["statement"],
                requirement["origin"],
                notes_path,
                citations,
            )
        )
    covered = {record["area"] for record in records}
    for area in AREAS:
        if area not in covered:
            records.append(
                _record(
                    str(uuid.uuid5(uuid.UUID(wid), f"area:{area}")),
                    area,
                    f"No {area} requirement is stated in the approved scope; this area is unknown.",
                    "uncertain",
                    notes_path,
                    [],
                )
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


def _build(state: Path, wid: str, form: dict) -> tuple[dict, list[str], dict[str, bytes] | None]:
    """Normalise a form and check it against the copy's HEAD. Writes nothing.

    Returns the normalised form, the validation errors and the files a save writes (None when there are errors).
    """
    _shape(form)
    info = workspace.get(state, wid)
    copy, head, plan = Path(info["copy"]), info["head"], form["plan"]
    try:
        config = validate_config(
            {**_head_config(copy, head), "worker_checks": plan, "scope": form["summary"]}
        )
    except ValueError as exc:
        raise _invalid(str(exc)) from exc

    candidate = _candidate(wid, form["manifest"], head)
    obligations = candidate.get("obligations")
    obligations = obligations if isinstance(obligations, list) else []
    reserved = {o.get("requirement_id") for o in obligations if isinstance(o, dict)}
    requirements, errors = _requirements(wid, form["requirements"], reserved)
    normalised = {
        "summary": form["summary"],
        "plan": plan,
        "manifest": {key: value for key, value in candidate.items() if key != "source_revision"},
        "requirements": requirements,
    }
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "scope.json"
        try:
            path.write_bytes(canonical.json_bytes(candidate))
            scope = load(path, copy, head, plan)
        except ValueError as exc:
            return normalised, [*errors, str(exc)], None
    notes_path = scope.notes_path
    if notes_path is None:
        raise _invalid("manifest must name notes_path")

    fas, seed_errors = _seed(
        copy,
        wid,
        scope.obligations,
        requirements,
        notes_path,
        info["sourceHead"],
        set(tracked_files(copy, head)),
    )
    errors += seed_errors
    fas_bytes, spec = _pretty(fas), _spec(fas["requirements"])
    if not errors:
        errors = _check_specification(fas_bytes, spec, notes_path)
    if errors:
        return normalised, errors, None
    files = {workspace.CONFIG: _pretty(config), FAS_PATH: fas_bytes, notes_path: spec}
    return normalised, [], files


def validate_form(state: Path, wid: str, form: dict) -> tuple[dict, list[str]]:
    """The normalised form and its validation errors against the copy's HEAD. It never writes.

    A form with the wrong keys or parameter types raises invalid_request. The normalised form is always returned.
    """
    normalised, errors, _ = _build(state, wid, form)
    return normalised, errors


def save(state: Path, wid: str, form: dict) -> dict:
    """Validate a scope form against the copy's HEAD, then seed, commit and store it.

    A failed check returns {status: invalid} and writes nothing. A bad parameter or a dirty copy raises WorkspaceError.
    """
    with _locked(state, wid):
        return _save_locked(state, wid, form)


def _save_locked(state: Path, wid: str, form: dict) -> dict:
    info = workspace.get(state, wid)
    if not info["clean"]:
        raise _invalid("The copy has uncommitted changes; discard them before saving the scope")
    copy, head = Path(info["copy"]), info["head"]
    normalised, errors, files = _build(state, wid, form)
    if errors or files is None:
        return {"status": "invalid", "errors": errors}

    _guard(copy, head, list(files))
    changed = [name for name, data in files.items() if _current(copy, name) != data]
    for name in changed:
        _write(copy, name, files[name])
    if changed:
        head = workspace.git_commit(copy, COMMIT, changed)
    raw = canonical.json_bytes({**normalised["manifest"], "source_revision": head})
    evidence.write_record(scope_path(state, wid), raw)
    load(
        scope_path(state, wid), copy, head, form["plan"]
    )  # the stored manifest is checked again at the new HEAD
    subject = approval_subject(state, wid)
    subject_digest = canonical.digest(canonical.json_bytes(subject))
    saved = _record_path(state, wid, "saved", subject_digest)
    if not saved.exists():
        evidence.write_record(saved, canonical.json_bytes(normalised))
    return {
        "status": "saved",
        "scopeDigest": canonical.digest(raw),
        "revision": head,
        "committed": bool(changed),
        "fas": _counts(_head_fas(copy, head)),
        "subjectDigest": subject_digest,
    }


def _subject(wid: str, info: dict, raw: bytes) -> dict:
    copy, head = Path(info["copy"]), info["head"]
    return {
        "workspaceId": wid,
        "copy": info["copy"],
        "revision": head,
        "scopeDigest": canonical.digest(raw),
        "fasDigest": canonical.digest(gitio.read_file(copy, head, FAS_PATH)),
        "workspaceDigest": canonical.digest(gitio.read_file(copy, head, workspace.CONFIG)),
        "imageId": info["imageId"],
    }


def approval_subject(state: Path, wid: str) -> dict:
    """The exact Gate A subject for the saved scope. It refuses unless the scope is current, valid and pinned."""
    info = workspace.get(state, wid)
    copy, head = Path(info["copy"]), info["head"]
    path = scope_path(state, wid)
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
        load(path, copy, head, _head_config(copy, head)["worker_checks"])
    except ValueError as exc:
        raise _invalid(f"The saved scope is invalid: {exc}") from exc
    return _subject(wid, info, raw)


def saved_form(state: Path, wid: str, subject_digest: str) -> dict | None:
    """The form saved for one Gate A subject, or None when that subject was never saved."""
    return _read(_record_path(state, wid, "saved", subject_digest))


def current_form(state: Path, wid: str) -> dict | None:
    """The form saved for the current subject, or None when no scope is saved or its subject has moved on."""
    path = scope_path(state, wid)
    if not path.is_file():
        return None
    info = workspace.get(state, wid)
    subject = _subject(wid, info, path.read_bytes())
    return saved_form(state, wid, canonical.digest(canonical.json_bytes(subject)))


def draft(state: Path, wid: str) -> dict | None:
    """The stored draft record, or None when no draft exists."""
    return _read(_wdir(state, wid) / "draft.json")


def store_draft(state: Path, wid: str, record: dict) -> None:
    """Replace the workspace's one draft record."""
    evidence.write_record(_wdir(state, wid) / "draft.json", canonical.json_bytes(record))


def dry_run(state: Path, wid: str, subject_digest: str) -> dict | None:
    """The dry-run record for one Gate A subject, or None when none was run."""
    return _read(_record_path(state, wid, "dry-runs", subject_digest))


def store_dry_run(state: Path, wid: str, record: dict) -> None:
    """Store a dry-run record under its subjectDigest, replacing any earlier run for that subject."""
    path = _record_path(state, wid, "dry-runs", record["subjectDigest"])
    evidence.write_record(path, canonical.json_bytes(record))


def _keyed(item: object) -> bool:
    return isinstance(item, dict) and isinstance(item.get("id"), str)


def diff(before: dict | None, after: dict | None) -> list[dict]:
    """The Change list from one form to another, sorted by path. A side with no form is empty."""
    old, new = before or {}, after or {}
    changes: list[dict] = []

    def compare(path: str, left: object, right: object) -> None:
        if left != right:
            changes.append({"path": path, "before": left, "after": right})

    def keyed(kind: str, left_items: list, right_items: list, whole: bool) -> None:
        left = {item["id"]: item for item in left_items if _keyed(item)}
        right = {item["id"]: item for item in right_items if _keyed(item)}
        for key in left.keys() | right.keys():
            a, b = left.get(key), right.get(key)
            if a is None or b is None or whole:
                compare(f"{kind}/{key}", a, b)
                continue
            for field in sorted((a.keys() | b.keys()) - {"id"}):
                compare(f"{kind}/{key}/{field}", a.get(field), b.get(field))

    compare("summary", old.get("summary"), new.get("summary"))
    for index, (a, b) in enumerate(zip_longest(old.get("plan", []), new.get("plan", []))):
        compare(f"plan/{index}", a, b)
    old_manifest, new_manifest = old.get("manifest", {}), new.get("manifest", {})
    compare("notes_path", old_manifest.get("notes_path"), new_manifest.get("notes_path"))
    keyed(
        "components",
        old_manifest.get("components", []),
        new_manifest.get("components", []),
        whole=True,
    )
    keyed(
        "obligations",
        old_manifest.get("obligations", []),
        new_manifest.get("obligations", []),
        whole=False,
    )
    keyed("requirements", old.get("requirements", []), new.get("requirements", []), whole=False)
    return sorted(changes, key=lambda change: change["path"])


def get(state: Path, wid: str) -> dict:
    """The saved scope as scope.get reports it. The service adds approval status and changes.approved.

    subject and subjectDigest are present when approval_subject holds. Otherwise detail says why. revision is
    the HEAD the manifest was saved at. The draft, the requirements and the dry-run come from the stores beside it.
    """
    info = workspace.get(state, wid)
    copy, head = Path(info["copy"]), info["head"]
    saved = current_form(state, wid)
    stored_draft = draft(state, wid)
    extra: dict = {
        "dryRun": {"status": "none"},
        "changes": {"draft": None if stored_draft is None else diff(saved, stored_draft["form"])},
    }
    if saved is not None:
        extra["requirements"] = saved["requirements"]
    if stored_draft is not None:
        extra["draft"] = stored_draft
    path = scope_path(state, wid)
    if not path.is_file():
        return {"status": "empty", **extra}
    raw = path.read_bytes()
    stored = canonical.decode_json(raw, limit=None)
    config = _head_config(copy, head)
    result = {
        **extra,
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
    subject_digest = canonical.digest(canonical.json_bytes(subject))
    record = dry_run(state, wid, subject_digest)
    return {
        **result,
        "status": "saved",
        "subject": subject,
        "subjectDigest": subject_digest,
        "dryRun": {"status": "done", "record": record} if record else {"status": "none"},
    }
