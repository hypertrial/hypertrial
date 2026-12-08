"""Evidence bundles: export of a campaign and of a cohort, the verify checks, and each named tamper.

The campaign is built through the S1 and H3 service with the stub audit child. The cohort state is written by hand in the
M8 amendment's layout, so each tamper can be placed exactly; its case receipts and run files follow the same layout. No
model, Docker or Codex runs here.
"""

import hashlib
import json
from pathlib import Path

import pytest
from test_bridge import approve, commit_decision, prepare, quickstart, verify_run  # noqa: F401
from test_service_h3 import AGAIN, run_again  # noqa: F401
from test_service_s1 import (  # noqa: F401
    ACTOR,
    AID,
    approved,
    fakes,
    start,
    wait_terminal,
)

from mentat import (
    audit_run,
    canonical,
    decisions,
    evidence,
    evidence_bundle,
    gitio,
    scope,
    service,
    workspace,
)
from mentat.bridge import Bridge
from mentat.canonical import digest, json_bytes

COHORT = "5e1c0d2a9b8f4e3d7c6b5a4938271605"
CASE = "c0ffee12"
CASE_REVISION = "ab" * 20
REQUIREMENT = "82abed55-c424-4fd7-a0d2-3962cdb773df"
REPORT = json.loads(Path(__file__).with_name("fixtures").joinpath("duke-bridge-v2.json").read_text())["examples"][
    "auditReportExample"]
TARGET = {"auditId": AID, "obligationId": "XCHG-002"}


def decide(state: Path, request_id: str, target: dict, **fields) -> dict:
    review = service.prepare(state, None, decisions.RULE_DECISION, request_id=request_id, target=target,
                             **fields)
    return service.commit(state, review["token"], request_id, actor=ACTOR)["entry"]


def bundle(state: Path, kind: str, cid: str, tmp_path: Path, name: str = "bundle") -> Path:
    return Path(evidence_bundle.export(state, kind, cid, tmp_path / name)["path"])


def statuses(report: dict) -> dict[str, str]:
    return {check["name"]: check["status"] for check in report["checks"]}


def violations(report: dict) -> set[str]:
    """The names of the checks that fail among checks 1-5, the ones the bundle status depends on."""
    return {check["name"] for check in report["checks"][:5] if check["status"] == "violation"}


def resign(path: Path) -> None:
    """Rewrite manifest.json for the files as they are, so that only the tampered file fails its own check."""
    manifest = canonical.decode_json((path / "manifest.json").read_bytes(), limit=None)
    manifest["files"] = [{"path": item.relative_to(path).as_posix(), "sha256": digest(item.read_bytes()),
                          "bytes": item.stat().st_size}
                         for item in sorted(path.rglob("*")) if item.is_file() and item != path / "manifest.json"]
    (path / "manifest.json").write_bytes(json_bytes(manifest))


@pytest.fixture
def campaign(tmp_path):
    """A completed campaign: a first run, a rule decision on it, and a Run Again that carries its reviewed FAS."""
    state, wid, _, entry = approved(tmp_path)
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    decide(state, "rule-1", TARGET, action="suggest", reason="Map src/engine.rs to this rule's requirement.")
    run_again(state, tmp_path, wid, AGAIN)
    assert wait_terminal(state, AGAIN)["status"] == "completed"
    return state, wid, entry["subjectDigest"]


def write_cohort(state: Path, tmp_path: Path, wid: str, entry: dict) -> None:
    """The cohort in the amendment's layout: a control and one case, each completed, applying the reviewed FAS of AID."""
    copy = Path(workspace.get(state, wid)["copy"])
    approved_subject = entry["subject"]
    form = scope.saved_form(state, wid, entry["subjectDigest"])
    config = gitio.read_file(copy, approved_subject["revision"], workspace.CONFIG)
    reviewed = state / "audits" / AID / "reviewed"
    reviewed_manifest = evidence.read_json(reviewed / "manifest.json")
    applied = [{"path": item["path"], "sha256": item["sha256"]} for item in reviewed_manifest["files"]]
    root = state / "cohorts" / COHORT
    (root / "files").mkdir(parents=True)
    evidence.write_record(root / "files" / digest(config), config)
    for item in applied:
        evidence.write_record(root / "files" / item["sha256"], (reviewed / item["sha256"]).read_bytes())
    fas = next(item["sha256"] for item in applied if item["path"] == scope.FAS_PATH)
    cases = []
    for slot, revision in (("control", approved_subject["revision"]), (CASE, CASE_REVISION)):
        scope_raw = json_bytes({**form["manifest"], "source_revision": revision})
        evidence.write_record(root / "cases" / slot / "scope.json", scope_raw)
        cases.append({"slot": slot, "copy": str(tmp_path / "copies" / slot), "revision": revision,
                      "scopeDigest": digest(scope_raw)})
        write_case_run(state, tmp_path, slot, revision, scope_raw, config, applied, fas, approved_subject, entry)
    cohort_record = {
        "version": 1, "cohortId": COHORT, "workspaceId": wid, "folder": str(tmp_path / "folder"),
        "createdAt": evidence.now(),
        "approval": {"requestId": entry["requestId"], "entryDigest": entry["digest"],
                     "subjectDigest": entry["subjectDigest"]},
        "applied": {"config": {"path": workspace.CONFIG, "sha256": digest(config)}, "files": applied,
                    "fas": {"origin": "reviewed", "fromAudit": AID, "checkpoint": reviewed_manifest["checkpoint"]}},
        "obligations": [item["id"] for item in form["manifest"]["obligations"]], "cases": cases,
        "deviations": [{"kind": "source_revision_replaced",
                        "detail": "Each case runs the approved scope with source_revision set to the case's commit."}],
    }
    evidence.write_record(root / "cohort.json", json_bytes(cohort_record))  # written last, as import does


def write_case_run(state, tmp_path, slot, revision, scope_raw, config, applied, fas, approved_subject, entry) -> None:
    aid = hashlib.sha256(f"{COHORT}/{slot}".encode()).hexdigest()[:32]
    copy = str(tmp_path / "copies" / slot)
    run = audit_run.run_directory(state, copy, aid)
    run.mkdir(parents=True)
    obligation = {"id": "XCHG-002", "requirement_id": REQUIREMENT, "source": "docs/contract.md",
                  "components": ["book"], "depends_on": [], "assumptions": [], "evidence_id": None,
                  "status": "pass", "gaps": [],
                  "checks": [{"command": ["sh", "scripts/run-suite.sh", "x002"], "status": "pass", "exitCode": 0,
                              "failedLine": None}]}
    composition = {"version": 1, "source_revision": revision, "snapshot_revision": "e" * 40, "checkpoint": None,
                   "scope_digest": digest(scope_raw), "check_plan_digest": "f" * 64, "selection": "scoped",
                   "obligations": [obligation]}
    (run / "audit-scope.json").write_bytes(scope_raw)
    (run / "composition.json").write_bytes(json_bytes(composition))
    (run / "report.json").write_bytes((json.dumps(REPORT, indent=2, sort_keys=True) + "\n").encode())
    context = {"version": 1, "auditId": aid, "cohortId": COHORT, "slot": slot, "suggestions": [], "answers": [],
               "carried": None, "applied": {"config": digest(config), "files": applied}}
    (state / "audits" / aid).mkdir(parents=True)
    (state / "audits" / aid / "owner-context.json").write_bytes(json_bytes(context))
    subject = {"cohortId": COHORT, "slot": slot, "copy": copy, "revision": revision,
               "scopeDigest": digest(scope_raw), "fasDigest": fas,
               "workspaceDigest": approved_subject["workspaceDigest"], "imageId": approved_subject["imageId"]}
    receipt = {"version": 1, "auditId": aid, "workspaceId": approved_subject["workspaceId"], "copy": copy,
               "seconds": 1800, "backend": "codex", "costCap": None, "createdAt": evidence.now(),
               "approval": {"requestId": entry["requestId"], "entryDigest": entry["digest"],
                            "subjectDigest": entry["subjectDigest"]},
               "subject": subject, "status": "completed", "campaignId": None, "run": None, "againOf": None,
               "cohortId": COHORT, "slot": slot, "exitCode": 0,
               "ownerContextDigest": digest(json_bytes(context)), "compositionDigest": digest(json_bytes(composition)),
               "runDir": str(run)}
    evidence.write_record(state / "audits" / aid / "receipt.json", json_bytes(receipt))
    if slot == CASE:
        decide(state, "rule-case", {"auditId": aid, "obligationId": "XCHG-002"}, action="unresolved")


@pytest.fixture
def cohort(tmp_path):
    """A cohort in the amendment's layout, with a completed campaign run as its FAS provenance."""
    state, wid, _, entry = approved(tmp_path)
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    write_cohort(state, tmp_path, wid, entry)
    return state, COHORT


def test_a_campaign_bundle_verifies_in_a_fresh_state_directory(campaign, tmp_path):
    state, _, cid = campaign
    result = evidence_bundle.export(state, "campaign", cid, tmp_path / "bundle")
    assert set(result) == {"path", "kind", "id", "manifestDigest", "files"}
    assert (result["kind"], result["id"]) == ("campaign", cid)
    path = Path(result["path"])
    state.rename(tmp_path / "moved")  # verify reads the bundle alone, so no STATE is needed
    report = evidence_bundle.verify(path)
    assert report["status"] == "pass", report
    assert list(statuses(report).values()) == ["pass"] * 6
    assert report["counts"] == {"audits": 2, "entries": 2, "files": result["files"]}
    assert not state.exists()
    assert digest((path / "manifest.json").read_bytes()) == result["manifestDigest"]
    names = {item.relative_to(path).as_posix() for item in path.rglob("*") if item.is_file()}
    assert {f"campaigns/{cid}/campaign.json", "decisions/journal.jsonl", f"audits/{AGAIN}/reviewed/manifest.json",
            f"approvals/{cid}/form.json", f"approvals/{cid}/fas.json", f"approvals/{cid}/workspace.json"} <= names
    assert not any(name.endswith(("run.log", "progress.jsonl")) or "/repo/" in name for name in names)


def test_a_bundle_with_a_version_1_reviewed_manifest_still_verifies(campaign, tmp_path):
    state, _, cid = campaign
    manifest = state / "audits" / AGAIN / "reviewed" / "manifest.json"
    manifest.write_bytes(json_bytes({**evidence.read_json(manifest), "version": 1}))
    report = evidence_bundle.verify(bundle(state, "campaign", cid, tmp_path))
    assert report["status"] == "pass", report


def test_a_cohort_bundle_verifies_in_a_fresh_state_directory(cohort, tmp_path):
    state, cid = cohort
    result = evidence_bundle.export(state, "cohort", cid, tmp_path / "bundle")
    path = Path(result["path"])
    state.rename(tmp_path / "moved")
    report = evidence_bundle.verify(path)
    assert report["status"] == "pass", report
    assert list(statuses(report).values()) == ["pass"] * 6
    assert report["counts"]["audits"] == 3  # the control, the case and the provenance member
    assert report["checks"][5]["detail"] == "source_revision_replaced for each of 2 cases, the control included"
    names = {item.relative_to(path).as_posix() for item in path.rglob("*") if item.is_file()}
    assert any(name.startswith(f"cohorts/{cid}/files/") for name in names)
    assert f"cohorts/{cid}/cases/{CASE}/scope.json" in names and f"audits/{AID}/reviewed/manifest.json" in names
    assert f"audits/{AID}/composition.json" not in names  # provenance contributes its receipt and reviewed/ only


def test_a_partial_journal_line_is_left_out_of_the_bundle(campaign, tmp_path):
    state, _, cid = campaign
    journal = decisions.directory(state) / decisions.JOURNAL
    complete = journal.read_bytes()
    journal.write_bytes(complete + b'{"seq":')  # a write that has not finished
    path = bundle(state, "campaign", cid, tmp_path)
    assert (path / "decisions" / "journal.jsonl").read_bytes() == complete
    assert evidence_bundle.verify(path)["status"] == "pass"


def test_a_flipped_journal_byte_fails_the_journal_check(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    journal = path / "decisions" / "journal.jsonl"
    raw = bytearray(journal.read_bytes())
    at = raw.index(b'"digest":"') + len(b'"digest":"')
    raw[at] = ord("0") if raw[at] != ord("0") else ord("1")
    journal.write_bytes(bytes(raw))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"journal", "approved_scope", "gate_b"}
    assert report["counts"]["entries"] == 0
    assert all("Not checked" in check["detail"] for check in report["checks"][2:4])


def test_a_receipt_approval_naming_no_entry_fails_approved_scope(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    receipt_path = path / "audits" / AID / "receipt.json"
    receipt = evidence.read_json(receipt_path)
    receipt["approval"]["requestId"] = "gate-missing"
    receipt_path.write_bytes(json_bytes(receipt))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"approved_scope"}


def test_a_cohort_case_manifest_that_differs_beyond_source_revision_fails_approved_scope(cohort, tmp_path):
    state, cid = cohort
    path = bundle(state, "cohort", cid, tmp_path)
    scope_path = path / "cohorts" / cid / "cases" / CASE / "scope.json"
    case = evidence.read_json(scope_path)
    case["obligations"][0]["statement"] = "A statement the approval never had."
    scope_path.write_bytes(json_bytes(case))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"approved_scope"}


def test_a_rule_decision_whose_composition_digest_does_not_match_fails_gate_b(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    composition_path = path / "audits" / AID / "composition.json"
    composition = evidence.read_json(composition_path)
    composition["obligations"][0]["status"] = "pass"  # the rule decision still names the composition as it was
    composition_path.write_bytes(json_bytes(composition))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"gate_b"}


def test_a_cohort_fas_digest_that_differs_from_the_applied_fas_fails_inputs(cohort, tmp_path):
    state, cid = cohort
    path = bundle(state, "cohort", cid, tmp_path)
    receipt_path = path / "audits" / hashlib.sha256(f"{cid}/{CASE}".encode()).hexdigest()[:32] / "receipt.json"
    receipt = evidence.read_json(receipt_path)
    receipt["subject"]["fasDigest"] = "0" * 64
    receipt_path.write_bytes(json_bytes(receipt))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"inputs"}


def test_a_cohort_image_id_that_differs_from_the_approved_image_fails_inputs(cohort, tmp_path):
    state, cid = cohort
    path = bundle(state, "cohort", cid, tmp_path)
    receipt_path = path / "audits" / hashlib.sha256(f"{cid}/{CASE}".encode()).hexdigest()[:32] / "receipt.json"
    receipt = evidence.read_json(receipt_path)
    receipt["subject"]["imageId"] = "sha256:" + "0" * 64
    receipt_path.write_bytes(json_bytes(receipt))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert "inputs" in violations(report)


def case_audit_id(cid: str, slot: str) -> str:
    return hashlib.sha256(f"{cid}/{slot}".encode()).hexdigest()[:32]


def test_a_campaign_run_without_its_owner_context_fails_inputs(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    (path / "audits" / AGAIN / "owner-context.json").unlink()
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"inputs"}
    assert f"{AGAIN} has no owner context" in next(check["detail"] for check in report["checks"] if check["name"] == "inputs")


def test_a_cohort_receipt_inside_a_campaign_bundle_fails_inputs(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    receipt_path = path / "audits" / AGAIN / "receipt.json"
    receipt = evidence.read_json(receipt_path)
    receipt["cohortId"] = "0" * 32
    receipt_path.write_bytes(json_bytes(receipt))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert "inputs" in violations(report)
    assert f"{AGAIN} is a cohort audit in a campaign bundle" in next(
        check["detail"] for check in report["checks"] if check["name"] == "inputs")


def test_a_cohort_case_without_its_owner_context_fails_inputs(cohort, tmp_path):
    state, cid = cohort
    path = bundle(state, "cohort", cid, tmp_path)
    (path / "audits" / case_audit_id(cid, CASE) / "owner-context.json").unlink()
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"inputs"}


# Each edit to cohort.json, named by its field, and the check that must catch it.
COHORT_EDITS = [
    ("approval", "approved_scope", lambda record, case: record["approval"].update(entryDigest="0" * 64)),
    ("cases[].revision", "approved_scope", lambda record, case: case.update(revision="cd" * 20)),
    ("cases[].scopeDigest", "approved_scope", lambda record, case: case.update(scopeDigest="0" * 64)),
    ("obligations", "approved_scope", lambda record, case: record.update(obligations=record["obligations"][::-1])),
    ("applied.config.sha256", "inputs", lambda record, case: record["applied"]["config"].update(sha256="0" * 64)),
    ("applied.files", "inputs", lambda record, case: record["applied"]["files"][0].update(sha256="0" * 64)),
]


@pytest.mark.parametrize(("field", "check", "edit"), COHORT_EDITS, ids=[item[0] for item in COHORT_EDITS])
def test_a_cohort_json_field_that_differs_from_its_receipts_or_contexts_fails_its_check(cohort, tmp_path, field, check,
                                                                                       edit):
    state, cid = cohort
    path = bundle(state, "cohort", cid, tmp_path)
    record_path = path / "cohorts" / cid / "cohort.json"
    record = evidence.read_json(record_path)
    edit(record, next(item for item in record["cases"] if item["slot"] == CASE))
    record_path.write_bytes(json_bytes(record))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {check}


def test_an_approved_config_whose_image_differs_from_the_approved_subject_fails_approved_scope(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    config_path = next((path / "approvals").glob("*/workspace.json"))
    config = canonical.decode_json(config_path.read_bytes(), limit=None)
    config["runner"]["image"] = "sha256:" + "1" * 64
    config_path.write_bytes(json_bytes(config))
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert "approved_scope" in violations(report)
    assert "has an image that differs from its config" in next(
        check["detail"] for check in report["checks"] if check["name"] == "approved_scope")


@pytest.mark.parametrize("tamper", ["missing", "extra", "symlink"])
def test_a_missing_or_extra_file_fails_files(campaign, tmp_path, tamper):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    target = path / "audits" / AID
    if tamper == "missing":
        (target / "report.json").unlink()
    elif tamper == "extra":
        (target / "run.log").write_text("a log is never bundled\n")
    else:
        (target / "linked.json").symlink_to(target / "receipt.json")
    report = evidence_bundle.verify(path)
    files = next(check for check in report["checks"] if check["name"] == "files")
    assert files["status"] == "violation"
    assert report["status"] == "violation"
    assert violations(report) == {"files"}


def test_an_unreadable_file_fails_files_and_does_not_raise(campaign, tmp_path):
    state, _, cid = campaign
    path = bundle(state, "campaign", cid, tmp_path)
    target = path / "audits" / AID / "report.json"
    target.chmod(0)
    try:
        report = evidence_bundle.verify(path)
    finally:
        target.chmod(0o600)
    assert report["status"] == "violation"
    assert violations(report) == {"files"}
    assert f"unreadable audits/{AID}/report.json" in next(check["detail"] for check in report["checks"]
                                                          if check["name"] == "files")


def test_export_refuses_an_out_inside_state_its_copies_or_a_cohort_folder(cohort, tmp_path):
    state, cid = cohort
    copy = Path(workspace.list(state)[0]["copy"])
    folder = tmp_path / "folder"  # the cohort's source folder, which the fixture does not create
    folder.mkdir()
    for out in [state / "bundle", workspace.copies_root(state) / "bundle", copy / "bundle", folder / "bundle"]:
        with pytest.raises(workspace.WorkspaceError, match="must not be inside or contain") as refused:
            evidence_bundle.export(state, "cohort", cid, out)
        assert refused.value.code == "invalid_request"
        assert not out.exists()


def test_export_refuses_an_out_that_contains_a_cohort_folder(cohort, tmp_path):
    state, cid = cohort
    record_path = state / "cohorts" / cid / "cohort.json"
    record = evidence.read_json(record_path)
    record["folder"] = str(tmp_path / "moved" / "folder")  # the folder was moved away, so out may not hold it
    record_path.write_bytes(json_bytes(record))
    with pytest.raises(workspace.WorkspaceError, match="must not be inside or contain") as refused:
        evidence_bundle.export(state, "cohort", cid, tmp_path / "moved")
    assert refused.value.code == "invalid_request"
    assert not (tmp_path / "moved").exists()


def test_export_refuses_a_relative_or_existing_out_and_an_unknown_campaign(campaign, tmp_path):
    state, _, cid = campaign
    with pytest.raises(workspace.WorkspaceError, match="absolute") as relative:
        evidence_bundle.export(state, "campaign", cid, Path("bundle"))
    assert relative.value.code == "invalid_request"
    (tmp_path / "exists").mkdir()
    with pytest.raises(workspace.WorkspaceError, match="already exists") as existing:
        evidence_bundle.export(state, "campaign", cid, tmp_path / "exists")
    assert existing.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="Campaign not found") as unknown:
        evidence_bundle.export(state, "campaign", "0" * 64, tmp_path / "unknown")
    assert unknown.value.code == "not_found"
    assert not (tmp_path / "unknown").exists()


def test_export_refuses_a_campaign_with_an_approval_and_no_audits(tmp_path):
    state, _, _, entry = approved(tmp_path)
    with pytest.raises(workspace.WorkspaceError, match="The campaign has no audits yet") as error:
        evidence_bundle.export(state, "campaign", entry["subjectDigest"], tmp_path / "bundle")
    assert error.value.code == "invalid_request"
    assert not (tmp_path / "bundle").exists()


def test_verify_refuses_a_relative_path_and_a_directory_without_a_manifest(tmp_path):
    with pytest.raises(workspace.WorkspaceError, match="absolute") as relative:
        evidence_bundle.verify(Path("bundle"))
    assert relative.value.code == "invalid_request"
    (tmp_path / "empty").mkdir()
    with pytest.raises(workspace.WorkspaceError, match="no evidence bundle manifest") as missing:
        evidence_bundle.verify(tmp_path / "empty")
    assert missing.value.code == "invalid_request"


@pytest.fixture
def verified_run(quickstart):  # noqa: F811
    """A project verification of the quickstart repository, approved, with no acceptance."""
    repo, state, params, revision = quickstart
    approve(Bridge(state), params)
    return state, verify_run(repo, state, params, revision)


@pytest.fixture
def accepted_run(quickstart):  # noqa: F811
    """The same verification, accepted at its revision."""
    repo, state, params, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, params)
    run_id = verify_run(repo, state, params, revision)
    commit_decision(bridge, prepare(bridge, "acceptance", {**params, "runId": run_id, "revision": revision}))
    return state, run_id


def test_a_run_bundle_verifies_without_its_state(accepted_run, tmp_path):
    state, run_id = accepted_run
    result = evidence_bundle.export(state, "run", run_id, tmp_path / "bundle")
    assert set(result) == {"path", "kind", "id", "manifestDigest", "files"}
    assert (result["kind"], result["id"]) == ("run", run_id)
    path = Path(result["path"])
    state.rename(tmp_path / "moved")  # verify reads the bundle alone
    report = evidence_bundle.verify(path)
    assert report["status"] == "pass", report
    assert [check["name"] for check in report["checks"]] == [
        "files", "journal", "run", "approved_contract", "decisions"]
    assert list(statuses(report).values()) == ["pass"] * 5
    assert report["counts"] == {"audits": 0, "entries": 2, "files": result["files"]}
    assert digest((path / "manifest.json").read_bytes()) == result["manifestDigest"]
    record = evidence.read_json(path / "runs" / run_id / "manifest.json")
    names = {item.relative_to(path).as_posix() for item in path.rglob("*") if item.is_file()}
    assert names == {"manifest.json", "decisions/journal.jsonl", f"receipts/{run_id}",
                     f"runs/{run_id}/manifest.json", *(f"runs/{run_id}/{name}" for name in record["artifacts"])}
    manifest_digest = digest((path / "runs" / run_id / "manifest.json").read_bytes())
    assert (path / "receipts" / run_id).read_bytes() == manifest_digest.encode()
    assert [entry["kind"] for entry in decisions.read(path)] == [decisions.APPROVAL, decisions.ACCEPTANCE]


def test_export_refuses_an_unknown_run_a_tampered_run_and_a_run_that_is_not_a_project_verification(verified_run,
                                                                                                    tmp_path):
    state, run_id = verified_run
    with pytest.raises(workspace.WorkspaceError, match="Run not found") as unknown:
        evidence_bundle.export(state, "run", "0" * 32, tmp_path / "unknown")
    assert unknown.value.code == "not_found"
    manifest = state / "runs" / run_id / "manifest.json"
    original = manifest.read_bytes()
    manifest.write_bytes(original + b" ")
    with pytest.raises(workspace.WorkspaceError, match="integrity") as tampered:
        evidence_bundle.export(state, "run", run_id, tmp_path / "tampered")
    assert tampered.value.code == "invalid_request"
    manifest.write_bytes(original)
    evidence.save_run(state, {"run_id": "e" * 32, "kind": "verification", "status": "pass"}, {})
    with pytest.raises(workspace.WorkspaceError, match="Only a project verification") as other:
        evidence_bundle.export(state, "run", "e" * 32, tmp_path / "other")
    assert other.value.code == "invalid_request"
    assert not any((tmp_path / name).exists() for name in ("unknown", "tampered", "other"))


def test_a_flipped_run_artifact_fails_the_run_check(verified_run, tmp_path):
    state, run_id = verified_run
    # A passing quickstart run saves no artifacts, so one is added to the saved run as test_bridge does.
    manifest = state / "runs" / run_id / "manifest.json"
    record = evidence.read_json(manifest)
    (state / "runs" / run_id / "notes.log").write_bytes(b"original\n")
    record["artifacts"]["notes.log"] = digest(b"original\n")
    raw = json_bytes(record)
    manifest.write_bytes(raw)
    (state / "receipts" / run_id).write_bytes(digest(raw).encode())
    path = bundle(state, "run", run_id, tmp_path)
    artifact = path / "runs" / run_id / "notes.log"
    artifact.write_bytes(b"tampered\n")
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"run"}


def test_a_dropped_receipt_fails_the_run_check(verified_run, tmp_path):
    state, run_id = verified_run
    path = bundle(state, "run", run_id, tmp_path)
    (path / "receipts" / run_id).unlink()
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"run", "decisions"}  # decisions reads the receipt too


def test_a_changed_record_approval_fails_approved_contract(verified_run, tmp_path):
    state, run_id = verified_run
    path = bundle(state, "run", run_id, tmp_path)
    manifest = path / "runs" / run_id / "manifest.json"
    record = evidence.read_json(manifest)
    record["approval"]["approved_at"] = "2000-01-01T00:00:00+00:00"
    raw = json_bytes(record)
    manifest.write_bytes(raw)
    (path / "receipts" / run_id).write_bytes(digest(raw).encode())
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"approved_contract"}


def test_an_acceptance_with_another_manifest_fails_decisions(accepted_run, tmp_path):
    state, run_id = accepted_run
    path = bundle(state, "run", run_id, tmp_path)
    journal = path / "decisions" / "journal.jsonl"
    *head, last = journal.read_bytes().splitlines(keepends=True)
    entry = canonical.decode_json(last, limit=None)
    assert entry["kind"] == decisions.ACCEPTANCE
    entry["subject"]["manifest"] = "0" * 64
    entry["subjectDigest"] = digest(json_bytes(entry["subject"]))
    entry["digest"] = decisions.digest_of(entry)
    journal.write_bytes(b"".join([*head, json_bytes(entry)]))  # a valid chain whose acceptance names another manifest
    resign(path)
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"decisions"}


def test_an_extra_file_in_a_run_bundle_fails_files(verified_run, tmp_path):
    state, run_id = verified_run
    path = bundle(state, "run", run_id, tmp_path)
    (path / "notes.txt").write_text("a file the manifest does not list\n")
    report = evidence_bundle.verify(path)
    assert report["status"] == "violation"
    assert violations(report) == {"files"}
