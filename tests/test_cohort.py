"""Cohorts: the folder grammar and the refusals of cohort.import, the applied files and case copies, the case subject, and
the status derivation of cohort.get and cohort.list.

It builds on the S1 approved workspace. No model, Docker or Codex runs here, and audit results are faked.
"""

import contextlib
import fcntl
import hashlib
import os
import shutil
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest
from test_service_s1 import approved, fakes, git  # noqa: F401

from mentat import audit_run, canonical, cohort, decisions, evidence, gitio, scope, workspace

COHORT = "5e1c2d3a4b5c6d7e8f9a0b1c2d3e4f50"
OTHER_COHORT = "0f1e2d3c4b5a69788796a5b4c3d2e1f0"
OTHER_WID = "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7"
SLOT_A, SLOT_B = "a1b2c3d4", "0123456789abcdef"
SLOTS = ["control", SLOT_B, SLOT_A]
DEVIATION = {"kind": "source_revision_replaced",
             "detail": "Each case runs the approved scope with source_revision set to the case's commit."}
RULES = {}  # auditId -> the rules that the faked audit.result returns


def walk(root: Path) -> dict:
    """Every entry under root, .git included: the sha256 of each file, and "dir" for each directory."""
    return {str(path.relative_to(root)): "dir" if path.is_dir() else hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(root.rglob("*"))}


def written(state: Path) -> dict:
    """What an import may write: STATE and the cohort copies. The workspace copy is left out, because the scope check
    reads its index through git status."""
    cohorts = workspace.copies_root(state) / "cohorts"
    return {"state": walk(state), "copies": walk(cohorts) if cohorts.exists() else {}}


def case_repo(path: Path, engine: str) -> Path:
    """A Git repository with one commit."""
    path.mkdir(parents=True)
    git(path, "init", "-q", "-b", "main")
    (path / "src").mkdir()
    (path / "src" / "engine.rs").write_text(engine)
    git(path, "add", "-A")
    git(path, "commit", "-qm", "case")
    return path


def cohort_folder(root: Path) -> Path:
    folder = root / "cohort"
    case_repo(folder / "control", "fn engine() {}\n")
    case_repo(folder / SLOT_A, "fn engine() { 1 }\n")
    case_repo(folder / SLOT_B, "fn engine() { 2 }\n")
    return folder


@pytest.fixture
def world(tmp_path):
    state, wid, _, entry = approved(tmp_path)
    return state, wid, entry, cohort_folder(tmp_path)


def imported(state, wid, entry, folder, cid=COHORT):
    return cohort.create(state, cid, wid, folder, entry)


def record_of(state, cid=COHORT) -> dict:
    return evidence.read_json(state / "cohorts" / cid / "cohort.json")


def fas_bytes(state, wid):
    subject = scope.approval_subject(state, wid)
    return gitio.read_file(Path(subject["copy"]), subject["revision"], scope.FAS_PATH)


def test_import_applies_the_approved_scope_and_records_the_deviation(world):
    state, wid, entry, folder = world
    result = imported(state, wid, entry, folder)
    record = record_of(state)
    subject = scope.approval_subject(state, wid)
    form = scope.saved_form(state, wid, entry["subjectDigest"])
    config = gitio.read_file(Path(subject["copy"]), subject["revision"], workspace.CONFIG)

    assert result["status"] == "imported"
    assert [case["slot"] for case in record["cases"]] == SLOTS
    assert record["approval"] == {"requestId": entry["requestId"], "entryDigest": entry["digest"],
                                  "subjectDigest": entry["subjectDigest"]}
    assert record["applied"]["config"] == {"path": workspace.CONFIG, "sha256": canonical.digest(config)}
    assert record["applied"]["fas"] == {"origin": "approved", "fromAudit": None, "checkpoint": None}
    assert record["applied"]["files"] == [
        {"path": scope.FAS_PATH, "sha256": canonical.digest(fas_bytes(state, wid))},
        {"path": form["manifest"]["notes_path"],
         "sha256": canonical.digest(gitio.read_file(Path(subject["copy"]), subject["revision"],
                                                    form["manifest"]["notes_path"]))},
    ]
    assert record["obligations"] == ["XCHG-001", "XCHG-002"]
    assert record["deviations"] == [DEVIATION]
    assert result == cohort.status(state, COHORT)


def test_each_case_scope_is_the_approved_form_with_its_revision_byte_for_byte(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    form = scope.saved_form(state, wid, entry["subjectDigest"])
    subject = scope.approval_subject(state, wid)
    for case in record_of(state)["cases"]:
        raw = (state / "cohorts" / COHORT / "cases" / case["slot"] / "scope.json").read_bytes()
        assert raw == canonical.json_bytes({**form["manifest"], "source_revision": case["revision"]})
        assert canonical.digest(raw) == case["scopeDigest"]
    # The approved scope digest is this scope with the approved revision, so every case differs from it only there.
    assert canonical.digest(canonical.json_bytes({**form["manifest"], "source_revision": subject["revision"]})) == \
        subject["scopeDigest"]


def test_each_copy_is_a_clone_at_the_source_head_with_no_remotes_and_one_commit(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    for case in record_of(state)["cases"]:
        copy, source = Path(case["copy"]), folder / case["slot"]
        assert copy == workspace.copies_root(state) / "cohorts" / COHORT / case["slot"]
        assert git(copy, "rev-parse", "HEAD") == git(source, "rev-parse", "HEAD") == case["revision"]
        assert git(copy, "remote") == ""
        assert git(copy, "rev-list", "--all", "--count") == "1"


def test_the_cohort_folder_is_byte_identical_after_import_and_reads(world):
    state, wid, entry, folder = world
    before, journal = walk(folder), decisions.read(state)
    imported(state, wid, entry, folder)
    for slot in SLOTS:
        cohort.case_subject(state, COHORT, slot)
    cohort.status(state, COHORT)
    assert walk(folder) == before
    assert decisions.read(state) == journal


def test_a_replay_returns_the_stored_cohort_and_a_conflict_names_another_cohort(world):
    state, wid, entry, folder = world
    first = imported(state, wid, entry, folder)
    stored = (state / "cohorts" / COHORT / "cohort.json").read_bytes()
    assert imported(state, wid, entry, folder) == first
    assert cohort.create(state, COHORT, wid, folder, None) == first  # a stored cohort replays whatever the approval
    assert (state / "cohorts" / COHORT / "cohort.json").read_bytes() == stored
    with pytest.raises(workspace.WorkspaceError) as caught:
        imported(state, wid, entry, folder.parent / "elsewhere")
    assert caught.value.code == "conflict"
    with pytest.raises(workspace.WorkspaceError) as caught:
        cohort.create(state, COHORT, OTHER_WID, folder, entry)
    assert caught.value.code == "conflict"


def test_the_applied_fas_is_the_newest_reviewed_one_with_its_files(world):
    state, wid, entry, folder = world
    reviewed = b'{"schema_version": 1, "reviewed": true}\n'
    digest = canonical.digest(reviewed)
    aid = "b" * 32
    path = state / "audits" / aid
    (path / "reviewed").mkdir(parents=True)
    (path / "reviewed" / digest).write_bytes(reviewed)
    body = {"version": 2, "checkpoint": "c" * 40, "files": [{"path": scope.FAS_PATH, "sha256": digest,
                                                              "bytes": len(reviewed)}]}
    (path / "reviewed" / "manifest.json").write_bytes(canonical.json_bytes(body))
    receipt = {"version": 1, "auditId": aid, "workspaceId": wid, "campaignId": entry["subjectDigest"], "run": 1,
               "status": "completed", "createdAt": evidence.now(), "copy": "/unused"}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))

    imported(state, wid, entry, folder)
    record = record_of(state)

    assert record["applied"]["fas"] == {"origin": "reviewed", "fromAudit": aid, "checkpoint": "c" * 40}
    assert record["applied"]["files"] == [{"path": scope.FAS_PATH, "sha256": digest}]
    assert (state / "cohorts" / COHORT / "files" / digest).read_bytes() == reviewed
    assert cohort.case_subject(state, COHORT, SLOT_A)["fasDigest"] == digest


def test_a_version_1_reviewed_manifest_is_not_applied_so_the_approved_fas_is(world):
    state, wid, entry, folder = world
    aid = "b" * 32
    path = state / "audits" / aid
    (path / "reviewed").mkdir(parents=True)
    body = {"version": 1, "checkpoint": "c" * 40, "files": []}
    (path / "reviewed" / "manifest.json").write_bytes(canonical.json_bytes(body))
    receipt = {"version": 1, "auditId": aid, "workspaceId": wid, "campaignId": entry["subjectDigest"], "run": 1,
               "status": "completed", "createdAt": evidence.now(), "copy": "/unused"}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))

    imported(state, wid, entry, folder)

    assert record_of(state)["applied"]["fas"] == {"origin": "approved", "fromAudit": None, "checkpoint": None}


def test_import_needs_the_current_approved_scope_with_a_saved_form(world):
    state, wid, entry, folder = world
    with pytest.raises(workspace.WorkspaceError, match="Approve the current scope at Gate A"):
        imported(state, wid, None, folder)
    assert scope.save(state, wid, {**scope.current_form(state, wid), "summary": "Moved on"})["status"] == "saved"
    with pytest.raises(workspace.WorkspaceError, match="Approve the current scope at Gate A"):
        imported(state, wid, entry, folder)
    assert scope.approval_subject(state, wid)  # the saved scope is valid; only the approval is stale
    assert not (state / "cohorts" / COHORT).exists()


def test_an_approval_with_no_saved_form_is_refused(world):
    state, wid, entry, folder = world
    scope._record_path(state, wid, "saved", entry["subjectDigest"]).unlink()
    with pytest.raises(workspace.WorkspaceError, match="no saved form"):
        imported(state, wid, entry, folder)


def _no_control(folder: Path) -> None:
    shutil.rmtree(folder / "control")


def _no_case(folder: Path) -> None:
    for slot in (SLOT_A, SLOT_B):
        shutil.rmtree(folder / slot)


def _too_many(folder: Path) -> None:
    for number in range(33):
        (folder / f"{number:08x}").mkdir()


def _plain_directory(folder: Path) -> None:
    (folder / "deadbeef").mkdir()


def _empty_repository(folder: Path) -> None:
    (folder / "deadbeef").mkdir()
    git(folder / "deadbeef", "init", "-q", "-b", "main")


def _unnamed_entry(folder: Path) -> None:
    (folder / "Notes").mkdir()


@pytest.mark.parametrize(("mutate", "message"), [
    (_no_control, "needs a control/ folder"),
    (_no_case, "needs at least one case folder"),
    (_too_many, "at most 32 cases"),
    (_plain_directory, "Case deadbeef is not a Git repository with a commit"),
    (_empty_repository, "Case deadbeef is not a Git repository with a commit"),
    (_unnamed_entry, "may hold only control/ and hexadecimal case folders"),
])
def test_a_refused_folder_writes_nothing(world, mutate, message):
    state, wid, entry, folder = world
    mutate(folder)
    before = written(state)
    with pytest.raises(workspace.WorkspaceError, match=message) as caught:
        imported(state, wid, entry, folder)
    assert caught.value.code == "invalid_request"
    assert written(state) == before
    assert "Notes" not in str(caught.value)


def test_dot_entries_are_ignored_and_a_refused_name_is_never_shown(world):
    state, wid, entry, folder = world
    (folder / ".DS_Store").write_bytes(b"finder")
    (folder / ".hidden").mkdir()
    assert imported(state, wid, entry, folder)["status"] == "imported"
    (folder / "Notes").mkdir()
    with pytest.raises(workspace.WorkspaceError) as caught:
        imported(state, COHORT.replace("5e", "5f"), entry, folder)
    assert "Notes" not in str(caught.value)


def test_a_folder_inside_or_containing_state_is_refused(world):
    state, wid, entry, folder = world
    (state / "inside").mkdir()
    before = written(state)
    for bad in (state / "inside", state.parent):
        with pytest.raises(workspace.WorkspaceError, match="must not be inside or contain"):
            imported(state, wid, entry, bad)
    assert written(state) == before


def test_a_failed_clone_removes_its_partial_copies_and_a_retry_imports(world, monkeypatch):
    state, wid, entry, folder = world
    clone, calls = workspace.clone, []

    def failing(source, copy):
        calls.append(copy)
        if len(calls) == 2:
            copy.mkdir()
            raise ValueError("git clone failed")
        clone(source, copy)

    monkeypatch.setattr(workspace, "clone", failing)
    with pytest.raises(ValueError, match="git clone failed"):
        imported(state, wid, entry, folder)
    assert not (state / "cohorts" / COHORT).exists()
    assert not (workspace.copies_root(state) / "cohorts" / COHORT).exists()

    monkeypatch.setattr(workspace, "clone", clone)
    assert imported(state, wid, entry, folder)["status"] == "imported"


def test_case_subject_matches_the_approved_subject_for_every_case(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    subject = scope.approval_subject(state, wid)
    for case in record_of(state)["cases"]:
        assert cohort.case_subject(state, COHORT, case["slot"]) == {
            "cohortId": COHORT, "slot": case["slot"], "copy": case["copy"], "revision": case["revision"],
            "scopeDigest": case["scopeDigest"], "fasDigest": canonical.digest(fas_bytes(state, wid)),
            "workspaceDigest": subject["workspaceDigest"], "imageId": subject["imageId"],
        }


def _config_path(state: Path) -> Path:
    digest = record_of(state)["applied"]["config"]["sha256"]
    return state / "cohorts" / COHORT / "files" / digest


def _fas_path(state: Path) -> Path:
    digest = next(item for item in record_of(state)["applied"]["files"] if item["path"] == scope.FAS_PATH)["sha256"]
    return state / "cohorts" / COHORT / "files" / digest


@pytest.mark.parametrize("change", ["untracked", "dirty", "commit", "config", "fas", "scope"])
def test_case_subject_fails_after_a_copy_or_file_change(world, change):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    case = record_of(state)["cases"][1]
    copy = Path(case["copy"])
    if change == "untracked":
        (copy / "stray.txt").write_text("x")
    elif change == "dirty":
        (copy / "src" / "engine.rs").write_text("changed\n")
    elif change == "commit":
        (copy / "src" / "engine.rs").write_text("changed\n")
        git(copy, "commit", "-qam", "change")
    elif change == "config":
        _config_path(state).write_bytes(b"{}\n")
    elif change == "fas":
        _fas_path(state).write_bytes(b"{}\n")
    else:
        (state / "cohorts" / COHORT / "cases" / case["slot"] / "scope.json").write_bytes(b"{}\n")
    with pytest.raises(workspace.WorkspaceError, match="The cohort copy changed; import the cohort again") as caught:
        cohort.case_subject(state, COHORT, case["slot"])
    assert caught.value.code == "conflict"


@pytest.fixture(autouse=True)
def rules_of(monkeypatch):
    """audit_run.result returns the rules that put() recorded for each audit."""
    RULES.clear()
    monkeypatch.setattr(audit_run, "result", lambda state, aid: {"rules": RULES[aid]})


def put(state: Path, slot: str, status: str, rules=(), **fields) -> str:
    """A cohort receipt as the audit child leaves it. rules are (obligationId, status) for a completed run."""
    aid = cohort.audit_id(COHORT, slot)
    path = state / "audits" / aid
    path.mkdir(parents=True, exist_ok=True)
    receipt = {"version": 1, "auditId": aid, "cohortId": COHORT, "slot": slot, "copy": "/unused",
               "seconds": 1800, "backend": "codex", "costCap": None, "createdAt": evidence.now(),
               "status": status, "campaignId": None, "run": None, "againOf": None, **fields}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
    RULES[aid] = [{"obligationId": obligation, "status": verdict} for obligation, verdict in rules]
    return aid


@contextlib.contextmanager
def live(state: Path, slot: str):
    """Holds the audit's owner.lock as a live child does, so an active receipt is not reconciled to interrupted."""
    fd = os.open(state / "audits" / cohort.audit_id(COHORT, slot) / "owner.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(fd, fcntl.LOCK_EX)
    try:
        yield
    finally:
        os.close(fd)


def test_a_fresh_cohort_is_imported_with_every_case_not_started(world):
    state, wid, entry, folder = world
    result = imported(state, wid, entry, folder)
    assert result["status"] == "imported"
    assert result["start"] is None and result["stop"] is None
    assert [(case["slot"], case["status"], case["auditId"]) for case in result["cases"]] == [
        (slot, "not_started", None) for slot in SLOTS]


def test_a_passing_control_with_a_running_case_is_running(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    put(state, "control", "completed", [("XCHG-001", "pass"), ("XCHG-002", "pass")], exitCode=0)
    aid = put(state, SLOT_B, "running")
    with live(state, SLOT_B):
        result = cohort.status(state, COHORT)
    assert result["status"] == "running"
    assert result["stop"] is None
    assert result["start"] == {"backend": "codex", "seconds": 1800, "costCap": None}
    assert result["cases"][1]["auditId"] == aid and result["cases"][1]["status"] == "running"
    assert result["cases"][0]["rules"] == [{"obligationId": "XCHG-001", "status": "pass"},
                                           {"obligationId": "XCHG-002", "status": "pass"}]


def test_a_control_violation_stops_the_cohort_even_while_a_case_runs(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    put(state, "control", "completed", [("XCHG-001", "incomplete"), ("XCHG-002", "violation")], exitCode=0)
    put(state, SLOT_B, "running")
    with live(state, SLOT_B):
        result = cohort.status(state, COHORT)
    assert result["status"] == "stopped"
    assert result["stop"]["reason"] == "control_failed"
    assert result["stop"]["detail"] == "The control did not pass: XCHG-001, XCHG-002."
    assert result["stop"]["rules"] == result["cases"][0]["rules"]


def test_a_control_that_did_not_complete_stops_with_its_own_detail(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    put(state, "control", "failed", error="Codex failed", exitCode=2)
    result = cohort.status(state, COHORT)
    assert result["status"] == "stopped"
    assert result["stop"] == {"reason": "control_incomplete", "detail": "The control run did not complete."}


def test_a_case_settled_by_the_control_gate_is_skipped_with_exit_code_130(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    put(state, "control", "completed", [("XCHG-001", "pass"), ("XCHG-002", "violation")], exitCode=0)
    put(state, SLOT_B, "canceled", error=cohort.CONTROL_STOPPED, exitCode=130)
    result = cohort.status(state, COHORT)
    assert result["status"] == "stopped"
    assert result["cases"][1]["status"] == "skipped"
    assert result["cases"][1]["exitCode"] == 130
    assert result["cases"][1]["rules"] == []


def test_a_passing_control_with_every_case_terminal_is_finished(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    put(state, "control", "completed", [("XCHG-001", "pass"), ("XCHG-002", "pass")], exitCode=0)
    put(state, SLOT_B, "completed", [("XCHG-001", "pass"), ("XCHG-002", "violation")], exitCode=0)
    put(state, SLOT_A, "failed", error="Model call failed", exitCode=2)
    result = cohort.status(state, COHORT)
    assert result["status"] == "finished"
    assert result["stop"] is None
    assert [case["status"] for case in result["cases"]] == ["completed", "completed", "failed"]
    assert result["cases"][1]["rules"][1] == {"obligationId": "XCHG-002", "status": "violation"}


def test_a_partly_started_cohort_is_running_until_its_replay_reserves_the_rest(world):
    state, wid, entry, folder = world
    imported(state, wid, entry, folder)
    put(state, "control", "completed", [("XCHG-001", "pass"), ("XCHG-002", "pass")], exitCode=0)
    result = cohort.status(state, COHORT)
    assert result["status"] == "running" and result["stop"] is None
    assert [case["status"] for case in result["cases"]] == ["completed", "not_started", "not_started"]


def test_concurrent_imports_of_one_cohort_return_the_same_cohort_and_keep_its_copies(world, monkeypatch):
    state, wid, entry, folder = world
    clone = workspace.clone

    def slow_clone(source, copy):
        time.sleep(0.05)  # widens the window in which an unlocked import would remove the other's copies
        clone(source, copy)

    monkeypatch.setattr(workspace, "clone", slow_clone)
    barrier = threading.Barrier(2)

    def run():
        barrier.wait()
        return imported(state, wid, entry, folder)

    with ThreadPoolExecutor(max_workers=2) as pool:
        futures = [pool.submit(run) for _ in range(2)]
        first, second = [future.result() for future in futures]

    assert first == second and first["status"] == "imported"
    assert [cohort.case_subject(state, COHORT, slot)["slot"] for slot in SLOTS] == SLOTS


def test_status_refuses_a_malformed_or_unknown_cohort(tmp_path):
    state = tmp_path / "state"
    with pytest.raises(workspace.WorkspaceError) as caught:
        cohort.status(state, "NOT-HEX")
    assert caught.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError) as caught:
        cohort.status(state, COHORT)
    assert caught.value.code == "not_found"


def test_summaries_list_the_workspace_newest_first_with_status_and_case_count(world, monkeypatch):
    state, wid, entry, folder = world
    clock = iter(f"2026-12-08T00:00:0{n}+00:00" for n in range(10))
    monkeypatch.setattr(evidence, "now", lambda: next(clock))
    imported(state, wid, entry, folder)
    second = folder.parent / "second"
    case_repo(second / "control", "fn engine() {}\n")
    case_repo(second / "0a0a0a0a", "fn engine() { 3 }\n")
    imported(state, wid, entry, second, OTHER_COHORT)

    summaries = cohort.summaries(state, wid)

    assert [item["cohortId"] for item in summaries] == [OTHER_COHORT, COHORT]
    assert summaries[0] == {"cohortId": OTHER_COHORT, "createdAt": "2026-12-08T00:00:01+00:00",
                            "status": "imported", "cases": 2}
    assert summaries[1]["cases"] == 3


def test_summaries_of_an_unknown_workspace_is_not_found(tmp_path):
    with pytest.raises(workspace.WorkspaceError) as caught:
        cohort.summaries(tmp_path / "state", OTHER_WID)
    assert caught.value.code == "not_found"
