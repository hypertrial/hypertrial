"""Cohorts: a blind folder of case copies of one approved scope, its import, and the reads of its runs.

create() validates a cohort folder, clones each case into the copies root, and writes the applied files and the case
scopes under STATE/cohorts/<cohortId>. case_subject() recomputes one case's subject and fails when its copy or a recorded
file has changed. status() and summaries() build the cohort result from cohort.json and the receipts of its audits. The
cohort folder is only read, and nothing here writes the journal.
"""

import hashlib
import os
import re
import shutil
from pathlib import Path

from . import audit_run, campaign, canonical, evidence, gitio, image, scope, workspace
from .autonomy_runtime import git

COHORT_ID = re.compile(r"[a-f0-9]{32}")
CONTROL = "control"
SLOT = re.compile(r"[a-f0-9]{8,64}")
MAX_CASES = 32
CONTROL_STOPPED = "The control did not pass, so the cohort stopped."
COPY_CHANGED = "The cohort copy changed; import the cohort again"
DEVIATION = {"kind": "source_revision_replaced",
             "detail": "Each case runs the approved scope with source_revision set to the case's commit."}
_TERMINAL = audit_run.TERMINAL | {"skipped"}


def audit_id(cohort_id: str, slot: str) -> str:
    """A slot's auditId: the first 32 hex characters of the sha256 of <cohortId>/<slot>, so a replayed start finds its receipts."""
    return hashlib.sha256(f"{cohort_id}/{slot}".encode()).hexdigest()[:32]


def _invalid(message: str) -> workspace.WorkspaceError:
    return workspace.WorkspaceError("invalid_request", message)


def _changed() -> workspace.WorkspaceError:
    return workspace.WorkspaceError("conflict", COPY_CHANGED)


def _root(state: Path, cohort_id: str) -> Path:
    if not isinstance(cohort_id, str) or COHORT_ID.fullmatch(cohort_id) is None:
        raise _invalid("cohortId must be 32 lowercase hexadecimal characters")
    return Path(state).expanduser().resolve() / "cohorts" / cohort_id


def _record(state: Path, cohort_id: str) -> dict:
    path = _root(state, cohort_id) / "cohort.json"
    if not path.is_file():
        raise workspace.WorkspaceError("not_found", "Cohort not found")
    return evidence.read_json(path)


def _slots(folder: Path) -> list[str]:
    """control, then the case slots in hex ascending order. Dot-entries are ignored; any other entry that is not a slot is
    refused without being named."""
    names = [name for name in os.listdir(folder) if not name.startswith(".")]
    if not all(name == CONTROL or SLOT.fullmatch(name) for name in names):
        raise _invalid("The cohort folder may hold only control/ and hexadecimal case folders")
    if CONTROL not in names:
        raise _invalid("The cohort folder needs a control/ folder")
    cases = sorted(name for name in names if name != CONTROL)
    if not cases:
        raise _invalid("The cohort folder needs at least one case folder")
    if len(cases) > MAX_CASES:
        raise _invalid(f"A cohort holds at most {MAX_CASES} cases")
    return [CONTROL, *cases]


def _source(state: Path, path: Path, slot: str) -> tuple[Path, str]:
    """A slot's Git root and its HEAD commit. A slot that is not a Git root with a commit is refused."""
    try:
        repo = workspace.check_source(state, path)
        return repo, image.resolve_revision(repo)
    except (RuntimeError, ValueError) as exc:
        raise _invalid(f"Case {slot} is not a Git repository with a commit") from exc


def _applied(state: Path, campaign_id: str, subject: dict, form: dict) -> tuple[dict, dict[str, bytes]]:
    """The applied record for cohort.json and the bytes it names by digest: the config at the approved revision, and the
    newest reviewed FAS with its files, or else the approved FAS and its notes spec at the approved revision."""
    copy, head = Path(subject["copy"]), subject["revision"]
    config = gitio.read_file(copy, head, workspace.CONFIG)
    reviewed = campaign.newest_reviewed(state, subject["workspaceId"], campaign_id)
    if reviewed is None:
        origin = {"origin": "approved", "fromAudit": None, "checkpoint": None}
        contents = {path: gitio.read_file(copy, head, path)
                    for path in (scope.FAS_PATH, form["manifest"]["notes_path"])}
        files = [{"path": path, "sha256": canonical.digest(data)} for path, data in contents.items()]
        blobs = {item["sha256"]: contents[item["path"]] for item in files}
    else:
        origin = {"origin": "reviewed", "fromAudit": reviewed["fromAudit"], "checkpoint": reviewed["checkpoint"]}
        files = reviewed["files"]
        source = Path(state) / "audits" / reviewed["fromAudit"] / "reviewed"
        blobs = {item["sha256"]: (source / item["sha256"]).read_bytes() for item in files}
        if any(canonical.digest(blobs[item["sha256"]]) != item["sha256"] for item in files):
            raise workspace.WorkspaceError("internal", "A reviewed file does not match its digest")
    blobs[canonical.digest(config)] = config
    applied = {"config": {"path": workspace.CONFIG, "sha256": canonical.digest(config)}, "files": files, "fas": origin}
    return applied, blobs


def replay(state: Path, cohort_id: str, workspace_id: str, folder: Path) -> dict | None:
    """The stored cohort's result when one is stored under cohort_id, or None when none is. A stored cohort is returned
    only for the same workspaceId and folder, and conflicts otherwise. It is checked before the current approval, so a
    replay returns the cohort whatever the scope is now."""
    state = Path(state).expanduser().resolve()
    root = _root(state, cohort_id)
    folder = Path(folder).expanduser().resolve()
    if not (root / "cohort.json").is_file():
        return None
    stored = evidence.read_json(root / "cohort.json")
    if (stored["workspaceId"], stored["folder"]) != (workspace_id, str(folder)):
        raise workspace.WorkspaceError("conflict", "Cohort ID is already used for another cohort")
    return status(state, cohort_id)


def create(state: Path, cohort_id: str, workspace_id: str, folder: Path, approval_entry: dict | None) -> dict:
    """Import a cohort folder for the workspace's current approved scope, and return its cohort result.

    approval_entry is the workspace's scope.approval entry for the current subject, or None when there is none. A replay of
    a stored cohort returns it (see replay) and ignores approval_entry. A refusal writes nothing. A failed clone or write
    removes what the import wrote. The import holds STATE/cohorts/<cohortId>.lock, so a concurrent import of the same
    cohortId replays the cohort the other one stored.
    """
    state = Path(state).expanduser().resolve()
    root = _root(state, cohort_id)
    folder = Path(folder).expanduser().resolve()
    replayed = replay(state, cohort_id, workspace_id, folder)
    if replayed is not None:
        return replayed

    subject = scope.approval_subject(state, workspace_id)
    if approval_entry is None or approval_entry["subjectDigest"] != canonical.digest(canonical.json_bytes(subject)):
        raise _invalid("Approve the current scope at Gate A")
    form = scope.saved_form(state, workspace_id, approval_entry["subjectDigest"])
    if form is None:
        raise _invalid("This approval has no saved form; save and approve the scope again")
    if not folder.is_dir():
        raise _invalid("The cohort folder must be a directory")
    if any(folder.is_relative_to(path) or path.is_relative_to(folder)
           for path in (state, workspace.copies_root(state))):
        raise _invalid("The cohort folder must not be inside or contain Mentat state or its copies")
    slots = _slots(folder)
    sources = {slot: _source(state, folder / slot, slot) for slot in slots}
    applied, blobs = _applied(state, approval_entry["subjectDigest"], subject, form)

    copies = workspace.copies_root(state) / "cohorts" / cohort_id
    (state / "cohorts").mkdir(parents=True, exist_ok=True)
    with audit_run._locked(state / "cohorts" / f"{cohort_id}.lock"):
        # A concurrent import of this cohortId may have stored the cohort while this one waited for the lock.
        replayed = replay(state, cohort_id, workspace_id, folder)
        if replayed is not None:
            return replayed
        try:
            shutil.rmtree(root, ignore_errors=True)  # leftovers of an interrupted import
            shutil.rmtree(copies, ignore_errors=True)
            evidence.durable_directory(copies)
            cases, scopes = [], {}
            for slot in slots:
                repo, head = sources[slot]
                copy = copies / slot
                workspace.clone(repo, copy)
                for name in git(copy, "remote").split():
                    git(copy, "remote", "remove", name)
                revision = git(copy, "rev-parse", "--verify", "HEAD^{commit}")
                if revision != head:
                    raise ValueError("The cohort copy does not match its source")
                scopes[slot] = canonical.json_bytes({**form["manifest"], "source_revision": revision})
                cases.append({"slot": slot, "copy": str(copy), "revision": revision,
                              "scopeDigest": canonical.digest(scopes[slot])})
            for name, data in blobs.items():
                evidence.write_record(root / "files" / name, data)
            for slot, data in scopes.items():
                evidence.write_record(root / "cases" / slot / "scope.json", data)
            record = {
                "version": 1, "cohortId": cohort_id, "workspaceId": workspace_id, "folder": str(folder),
                "createdAt": evidence.now(),
                "approval": {"requestId": approval_entry["requestId"], "entryDigest": approval_entry["digest"],
                             "subjectDigest": approval_entry["subjectDigest"]},
                "applied": applied, "obligations": [item["id"] for item in form["manifest"]["obligations"]],
                "cases": cases, "deviations": [DEVIATION],
            }
            evidence.write_record(root / "cohort.json", canonical.json_bytes(record))
        except BaseException:
            shutil.rmtree(root, ignore_errors=True)
            shutil.rmtree(copies, ignore_errors=True)
            raise
    return status(state, cohort_id)


def _held(path: Path, digest: str) -> bytes:
    """The bytes at path when they hash to digest. A missing file or other content means the copy has changed."""
    try:
        data = path.read_bytes()
    except OSError as exc:
        raise _changed() from exc
    if canonical.digest(data) != digest:
        raise _changed()
    return data


def case_subject(state: Path, cohort_id: str, slot: str) -> dict:
    """The case subject of a cohort audit's receipt. It fails when the copy is dirty, when HEAD is not the recorded revision,
    or when the case scope or an applied file differs from its recorded digest."""
    state = Path(state).expanduser().resolve()
    record = _record(state, cohort_id)
    root = _root(state, cohort_id)
    case = next((item for item in record["cases"] if item["slot"] == slot), None)
    if case is None:
        raise workspace.WorkspaceError("not_found", "Case not found")
    copy = Path(case["copy"])
    try:
        clean = not git(copy, "status", "--porcelain=v1", "--untracked-files=all")
        head = git(copy, "rev-parse", "--verify", "HEAD^{commit}")
    except RuntimeError as exc:
        raise _changed() from exc
    if not clean or head != case["revision"]:
        raise _changed()
    _held(root / "cases" / slot / "scope.json", case["scopeDigest"])
    applied = record["applied"]
    for item in [applied["config"], *applied["files"]]:
        _held(root / "files" / item["sha256"], item["sha256"])
    fas = next(item for item in applied["files"] if item["path"] == scope.FAS_PATH)
    config = _held(root / "files" / applied["config"]["sha256"], applied["config"]["sha256"])
    return {"cohortId": cohort_id, "slot": slot, "copy": case["copy"], "revision": head,
            "scopeDigest": case["scopeDigest"], "fasDigest": fas["sha256"],
            "workspaceDigest": applied["config"]["sha256"],
            "imageId": canonical.decode_json(config, limit=None)["runner"]["image"]}


def _rules(state: Path, aid: str) -> list[dict]:
    return [{"obligationId": rule["obligationId"], "status": rule["status"]}
            for rule in audit_run.result(state, aid)["rules"]]


def _case(state: Path, cohort_id: str, case: dict) -> tuple[dict, dict | None]:
    """One case of the cohort result, and its receipt's snapshot (None when the case has no receipt yet)."""
    entry = {"slot": case["slot"], "revision": case["revision"], "auditId": None, "status": "not_started", "rules": []}
    aid = audit_id(cohort_id, case["slot"])
    if not (state / "audits" / aid / "receipt.json").is_file():
        return entry, None
    snap = audit_run.get(state, aid)
    skipped = snap["status"] == "canceled" and snap.get("error") == CONTROL_STOPPED
    entry.update(auditId=aid, status="skipped" if skipped else snap["status"])
    for key in ("queuePosition", "phase", "exitCode"):
        if snap.get(key) is not None:
            entry[key] = snap[key]
    if snap["status"] == "completed":
        entry["rules"] = _rules(state, aid)
    return entry, snap


def _stop(control: dict, obligations: list[str]) -> dict | None:
    """Why the control stopped the cohort, or None while it has not stopped it."""
    if control["status"] not in _TERMINAL:
        return None
    if control["status"] != "completed":
        return {"reason": "control_incomplete", "detail": "The control run did not complete."}
    failing = [rule for obligation in obligations for rule in control["rules"]
               if rule["obligationId"] == obligation and rule["status"] != "pass"]
    if not failing:
        return None
    names = ", ".join(rule["obligationId"] for rule in failing)
    return {"reason": "control_failed", "detail": f"The control did not pass: {names}.", "rules": control["rules"]}


def _result(state: Path, record: dict) -> dict:
    cohort_id = record["cohortId"]
    cases, snaps = [], []
    for case in record["cases"]:
        entry, snap = _case(state, cohort_id, case)
        cases.append(entry)
        snaps.append(snap)
    stop = _stop(cases[0], record["obligations"])
    if all(case["auditId"] is None for case in cases):
        overall = "imported"
    elif stop is not None:
        overall = "stopped"
    elif all(case["status"] in _TERMINAL for case in cases):
        overall = "finished"
    else:
        overall = "running"
    control = snaps[0]
    start = None if control is None else {
        "backend": control["backend"], "seconds": control["seconds"], "costCap": control["costCap"]}
    applied = record["applied"]["fas"]
    return {"cohortId": cohort_id, "workspaceId": record["workspaceId"], "folder": record["folder"],
            "createdAt": record["createdAt"], "status": overall, "approval": record["approval"],
            "fas": {"origin": applied["origin"], "fromAudit": applied["fromAudit"]},
            "obligations": record["obligations"], "deviations": record["deviations"], "start": start,
            "cases": cases, "stop": stop}


def status(state: Path, cohort_id: str) -> dict:
    """The cohort result for cohort.get and cohort.import: each case's state and rules, and the cohort's status."""
    state = Path(state).expanduser().resolve()
    return _result(state, _record(state, cohort_id))


def summaries(state: Path, wid: str) -> list[dict]:
    """The workspace's cohorts, newest first, each with its status and its number of cases (control included)."""
    state = Path(state).expanduser().resolve()
    if not workspace.record_path(state, wid).is_file():
        raise workspace.WorkspaceError("not_found", "Workspace not found")
    records = [evidence.read_json(path) for path in (state / "cohorts").glob("*/cohort.json")]
    records = sorted((record for record in records if record["workspaceId"] == wid),
                     key=lambda record: record["createdAt"], reverse=True)
    summary = []
    for record in records:
        result = _result(state, record)
        summary.append({"cohortId": record["cohortId"], "createdAt": record["createdAt"],
                        "status": result["status"], "cases": len(record["cases"])})
    return summary
