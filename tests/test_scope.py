import hashlib
import json
import subprocess
import threading
import uuid
from pathlib import Path

import pytest

from mentat import image, scope, workspace
from mentat.audit_scope import load_scope
from mentat.autonomy_spec_scope import AREAS, validate_specification

IMAGE = "sha256:" + "a" * 64
OTHER_IMAGE = "sha256:" + "b" * 64
GIVEN_ID = "d98835e6-5316-4a5e-aade-0f0d7a3e0788"
NOTES = "openspec/specs/exchange/spec.md"
RULES = {
    "XCHG-001": "Matching follows the venue's price and sequence priority.",
    "XCHG-002": "Cancels remove only resting orders.",
    "XCHG-003": "Amendments keep the original order ID.",
}
CONTRACT = "# Exchange contract\n\n| Rule | Requirement |\n| --- | --- |\n" + "".join(
    f"| {rule} | {text} |\n" for rule, text in RULES.items()
)
PLAN = [["sh", "scripts/run-suite.sh", "x001"], ["sh", "scripts/run-suite.sh", "x002"]]
SUMMARY = "Exchange coverage audit"

pytestmark = pytest.mark.usefixtures("builds")


def git(repo, *args):
    identity = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
    ]
    return subprocess.run(
        ["git", "-C", str(repo), *identity, *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def tree_digest(root: Path) -> dict[str, str]:
    """Every file and directory under root, keyed by relative path; .git is skipped because git may refresh its index.

    The save lock is skipped too: every save creates it, even one that writes nothing.
    """
    entries = {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        if relative.parts[0] == ".git" or relative.name == "scope.lock":
            continue
        entries[str(relative)] = (
            "dir" if path.is_dir() else hashlib.sha256(path.read_bytes()).hexdigest()
        )
    return entries


@pytest.fixture
def builds(monkeypatch):
    def fake_build(repo, rev):
        digest = hashlib.sha256(image.committed_dockerfile(repo, rev)).hexdigest()
        return {
            "imageId": IMAGE,
            "dockerfileSha256": digest,
            "revision": rev,
            "logTail": "fake build",
        }

    monkeypatch.setattr(image, "build", fake_build)


def make_exchange(path: Path, contract: str) -> Path:
    path.mkdir(parents=True)
    git(path, "init", "-q", "-b", "main")
    (path / "src").mkdir()
    (path / "src" / "engine.rs").write_text("fn engine() {}\n")
    (path / "src" / "book.rs").write_text("fn book() {}\n")
    (path / "docs").mkdir()
    (path / "docs" / "contract.md").write_text(contract)
    git(path, "add", "-A")
    git(path, "commit", "-qm", "exchange")
    return path


def make_workspace(tmp_path: Path, contract: str = CONTRACT) -> tuple[Path, str, Path]:
    state = tmp_path / "state"
    wid = workspace.create(state, make_exchange(tmp_path / "src", contract), "rust")["workspaceId"]
    return state, wid, Path(workspace.get(state, wid)["copy"])


def manifest() -> dict:
    return {
        "version": 1,
        "notes_path": NOTES,
        "components": [
            {"id": "engine", "paths": ["src/engine.rs"]},
            {"id": "book", "paths": ["src/book.rs"]},
            {"id": "contract", "paths": ["docs/contract.md"]},
        ],
        "obligations": [
            {
                "id": "XCHG-001",
                "requirement_id": GIVEN_ID,
                "statement": RULES["XCHG-001"],
                "source": "docs/contract.md",
                "components": ["engine"],
                "depends_on": [],
                "assumptions": [],
                "checks": [PLAN[0]],
            },
            {
                "id": "XCHG-002",
                "statement": RULES["XCHG-002"],
                "source": "docs/contract.md",
                "components": ["book"],
                "depends_on": [],
                "assumptions": [],
                "checks": [PLAN[1]],
            },
        ],
    }


def scope_form(**changes) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": [], **changes}


def save(state: Path, wid: str, form: dict | None = None) -> dict:
    return scope.save(state, wid, scope_form(manifest=manifest() if form is None else form))


def test_save_seeds_and_commits_a_six_area_fas(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    head_before = git(copy, "rev-parse", "HEAD")

    result = save(state, wid)

    assert result["status"] == "saved" and result["committed"] is True
    assert result["fas"] == {"records": 7, "areas": 6}
    assert result["revision"] == git(copy, "rev-parse", "HEAD") != head_before
    assert git(copy, "log", "-1", "--format=%s") == "Approve-ready audit scope"
    fas = json.loads(git(copy, "show", "HEAD:.mentat/fas.json"))
    assert {record["area"] for record in fas["requirements"]} == set(AREAS)
    spec = git(copy, "show", f"HEAD:{NOTES}")
    assert all(record["id"] in spec for record in fas["requirements"])
    config = json.loads(git(copy, "show", "HEAD:.mentat/workspace.json"))
    assert (
        config["worker_checks"] == PLAN
        and config["scope"] == SUMMARY
        and config["runner"]["image"] == IMAGE
    )


def test_records_carry_verbatim_statement_citation_and_ids(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    source_head = workspace.get(state, wid)["sourceHead"]
    save(state, wid)

    fas = json.loads((copy / ".mentat" / "fas.json").read_text())
    records = {record["id"]: record for record in fas["requirements"]}
    blob = git(copy, "rev-parse", f"{source_head}:docs/contract.md")
    second_id = str(uuid.uuid5(uuid.UUID(wid), "XCHG-002"))
    assert records[GIVEN_ID] == {
        "id": GIVEN_ID,
        "area": "functional",
        "statement": RULES["XCHG-001"],
        "origin": "intended",
        "spec_path": NOTES,
        "status": "unattempted",
        "citations": [
            {
                "path": "docs/contract.md",
                "revision": source_head,
                "source": f"lines 5-5, blob {blob}",
            }
        ],
    }
    assert records[second_id]["statement"] == RULES["XCHG-002"]
    assert records[second_id]["citations"] == [
        {"path": "docs/contract.md", "revision": source_head, "source": f"lines 6-6, blob {blob}"}
    ]
    for area in AREAS:
        if area != "functional":
            placeholder_id = str(uuid.uuid5(uuid.UUID(wid), f"area:{area}"))
            assert records[placeholder_id] == {
                "id": placeholder_id,
                "area": area,
                "origin": "uncertain",
                "spec_path": NOTES,
                "statement": f"No {area} requirement is stated in the approved scope; this area is unknown.",
                "status": "unattempted",
                "citations": [],
            }
    assert fas["schema_version"] == 1 and fas["claims"] == [] and fas["surfaces"] == []


def test_scope_json_is_pinned_to_head_and_loads(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    result = save(state, wid)
    path = state / "workspaces" / wid / "scope.json"

    assert path.stat().st_mode & 0o777 == 0o600
    stored = json.loads(path.read_text())
    head = git(copy, "rev-parse", "HEAD")
    assert stored["source_revision"] == head == result["revision"]
    loaded = load_scope(path, source=head, paths=git(copy, "ls-files").splitlines(), commands=PLAN)
    assert loaded.digest == result["scopeDigest"]
    assert [o["requirement_id"] for o in stored["obligations"]] == [
        GIVEN_ID,
        str(uuid.uuid5(uuid.UUID(wid), "XCHG-002")),
    ]
    got = scope.get(state, wid)
    assert "source_revision" not in got["manifest"]
    assert (
        got["manifest"]["obligations"][1]["requirement_id"]
        == stored["obligations"][1]["requirement_id"]
    )


def test_identical_second_save_makes_no_commit(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    first = save(state, wid)
    commits = git(copy, "rev-list", "--count", "HEAD")

    second = save(state, wid)

    assert second["committed"] is False
    assert {key: second[key] for key in ("scopeDigest", "revision", "subjectDigest")} == {
        key: first[key] for key in ("scopeDigest", "revision", "subjectDigest")
    }
    assert git(copy, "rev-list", "--count", "HEAD") == commits


def test_statement_edit_changes_digest_and_subject(tmp_path):
    state, wid, _ = make_workspace(tmp_path, CONTRACT)
    first = save(state, wid)
    first_subject = scope.approval_subject(state, wid)
    edited = manifest()
    edited["obligations"][1]["statement"] = RULES["XCHG-003"]

    second = save(state, wid, edited)

    assert second["committed"] is True
    assert second["scopeDigest"] != first["scopeDigest"]
    assert second["subjectDigest"] != first["subjectDigest"]
    subject = scope.approval_subject(state, wid)
    assert (
        subject["revision"] != first_subject["revision"]
        and subject["scopeDigest"] != first_subject["scopeDigest"]
    )


def _not_verbatim(form):
    form["obligations"][0]["statement"] = "Matching follows the venue's price priority."


def _check_outside_plan(form):
    form["obligations"][1]["checks"] = [["sh", "scripts/other.sh"]]


def _bad_component(form):
    form["components"][0]["paths"] = ["src/missing.rs"]


DUPLICATED = CONTRACT + f"| XCHG-004 | {RULES['XCHG-001']} |\n"


@pytest.mark.parametrize(
    ("contract", "edit"),
    [
        pytest.param(CONTRACT, _not_verbatim, id="not-verbatim"),
        pytest.param(DUPLICATED, None, id="found-twice"),
        pytest.param(CONTRACT, _check_outside_plan, id="check-outside-plan"),
        pytest.param(CONTRACT, _bad_component, id="bad-component-path"),
    ],
)
def test_invalid_scope_writes_nothing(tmp_path, contract, edit):
    state, wid, copy = make_workspace(tmp_path, contract)
    form = manifest()
    if edit is not None:
        edit(form)
    before = (git(copy, "rev-parse", "HEAD"), tree_digest(state), tree_digest(copy))

    result = save(state, wid, form)

    assert result["status"] == "invalid" and result["errors"]
    assert (git(copy, "rev-parse", "HEAD"), tree_digest(state), tree_digest(copy)) == before
    assert scope.get(state, wid)["status"] == "empty"


def test_bad_parameters_are_invalid_requests(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    head = git(copy, "rev-parse", "HEAD")
    refused = [
        scope_form(summary=SUMMARY + "\nsecond line"),
        scope_form(plan=[]),
        scope_form(manifest={**manifest(), "source_revision": head}),
        scope_form(manifest={k: v for k, v in manifest().items() if k != "notes_path"}),
    ]
    for form in refused:
        with pytest.raises(workspace.WorkspaceError) as error:
            scope.save(state, wid, form)
        assert error.value.code == "invalid_request"


def test_dirty_copy_is_refused(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    (copy / "scratch.txt").write_text("edit\n")

    with pytest.raises(workspace.WorkspaceError) as error:
        save(state, wid)
    assert error.value.code == "invalid_request"


def test_approval_subject_refuses_unsaved_and_stale_scopes(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    with pytest.raises(workspace.WorkspaceError, match="Save the scope"):
        scope.approval_subject(state, wid)

    save(state, wid)
    subject = scope.approval_subject(state, wid)
    assert subject["revision"] == git(copy, "rev-parse", "HEAD")
    assert subject["imageId"] == IMAGE
    git(copy, "commit", "--allow-empty", "-qm", "Move HEAD")
    with pytest.raises(workspace.WorkspaceError, match="Save the scope again"):
        scope.approval_subject(state, wid)


def test_subject_changes_when_pin_changes(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    save(state, wid)
    first = scope.approval_subject(state, wid)

    image.pin(copy, OTHER_IMAGE)
    git(copy, "commit", "-qam", "Repin runner image")
    save(state, wid)
    second = scope.approval_subject(state, wid)

    assert second["imageId"] == OTHER_IMAGE and first["imageId"] == IMAGE
    assert second["revision"] != first["revision"] and second["scopeDigest"] != first["scopeDigest"]


def test_get_reports_empty_saved_and_stale(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    assert scope.get(state, wid)["status"] == "empty"
    saved = save(state, wid)

    got = scope.get(state, wid)

    assert got["status"] == "saved" and got["summary"] == SUMMARY and got["plan"] == PLAN
    assert got["fas"] == {"records": 7, "areas": 6}
    assert (
        got["subjectDigest"] == saved["subjectDigest"]
        and got["subject"]["revision"] == saved["revision"]
    )
    (copy / "scratch.txt").write_text("edit\n")
    stale = scope.get(state, wid)
    assert stale["status"] == "stale" and "subject" not in stale and stale["detail"]


def test_committed_seed_passes_validate_specification(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    save(state, wid)
    assert git(copy, "status", "--porcelain=v1", "--untracked-files=all") == ""

    fas = validate_specification(copy)

    assert len(fas["requirements"]) == 7
    assert {record["area"] for record in fas["requirements"]} == set(AREAS)
    spec = (copy / NOTES).read_text()
    assert all(record["id"] in spec for record in fas["requirements"])


@pytest.mark.parametrize("kind", ["symlink", "file"])
def test_spec_parent_that_is_not_a_directory_is_refused_without_writing_outside(tmp_path, kind):
    outside = tmp_path / "outside"
    outside.mkdir()
    source = make_exchange(tmp_path / "src", CONTRACT)
    if kind == "symlink":
        (source / "openspec").symlink_to(outside)
    else:
        (source / "openspec").write_text("not a directory\n")
    git(source, "add", "-A")
    git(source, "commit", "-qm", "spec parent")
    state = tmp_path / "state"
    wid = workspace.create(state, source, "rust")["workspaceId"]
    copy = Path(workspace.get(state, wid)["copy"])
    before = (git(copy, "rev-parse", "HEAD"), tree_digest(copy), tree_digest(state))

    with pytest.raises(workspace.WorkspaceError) as error:
        save(state, wid)

    assert error.value.code == "invalid_request"
    assert list(outside.iterdir()) == []
    assert (git(copy, "rev-parse", "HEAD"), tree_digest(copy), tree_digest(state)) == before


def test_concurrent_saves_end_consistent(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    commits = int(git(copy, "rev-list", "--count", "HEAD"))
    barrier = threading.Barrier(2)
    outcomes = []

    def run(summary):
        barrier.wait()
        try:
            outcomes.append(scope.save(state, wid, scope_form(summary=summary))["status"])
        except Exception as exc:  # reported by the assertion below
            outcomes.append(exc)

    # Different summaries, so each save commits and the two cannot share one commit.
    threads = [threading.Thread(target=run, args=(text,)) for text in (SUMMARY, SUMMARY + " again")]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    assert outcomes.count("saved") == 2, outcomes
    head = git(copy, "rev-parse", "HEAD")
    stored = json.loads((state / "workspaces" / wid / "scope.json").read_text())
    assert stored["source_revision"] == head
    assert git(copy, "rev-list", "--count", "HEAD") == str(commits + 2)
    assert scope.get(state, wid)["status"] == "saved"
