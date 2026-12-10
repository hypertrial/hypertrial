"""The M8 bridge: cohort.import, cohort.start, cohort.get, cohort.list, evidence.verify and the three evidence.export shapes.

No model, Docker or Codex runs here. The S1 helpers and fixtures come from test_bridge_s1, and the cohort folder from
test_cohort. A cohort start is refused before any child is spawned.
"""

import pytest
import test_bridge_s1 as s1
from test_bridge_s1 import (
    AID,
    EXAMPLES,
    FIXTURE,
    UNKNOWN,
    approved_workspace,
    refused,
    running,
    same_shape,
)
from test_cohort import cohort_folder

from mentat.bridge import METHODS, Bridge
from mentat.workspace import WorkspaceError

# The S1 fixtures, bound here so that pytest finds them in this module.
api, fakes, home, repo, state = s1.api, s1.fakes, s1.home, s1.repo, s1.state

COHORT = "5e1c2d3a4b5c6d7e8f9a0b1c2d3e4f50"
UNKNOWN_COHORT = "0f1e2d3c4b5a69788796a5b4c3d2e1f0"
CAMPAIGN = "c" * 64
UNEXPECTED = {"code": "invalid_request", "message": "Unexpected method parameters"}


def import_cohort(state, api, repo, tmp_path) -> dict:
    """An approved workspace and its imported cohort, as cohort.import returns it."""
    wid = approved_workspace(state, api, repo)
    return api.call("cohort.import", {"cohortId": COHORT, "workspaceId": wid, "folder": str(cohort_folder(tmp_path))})


def test_the_m8_methods_are_in_the_fixture_and_audit_compare_is_no_bridge_method(state):
    assert {"cohort.import", "cohort.start", "cohort.get", "cohort.list", "evidence.verify"} <= set(FIXTURE["methods"])
    assert {"cohort.import", "cohort.start", "cohort.get", "cohort.list", "evidence.verify"} <= set(METHODS)
    assert refused(state, "audit.compare", {}) == {"code": "unsupported", "message": "Unsupported method"}
    assert refused(state, "cohort.cancel", {"cohortId": COHORT}) == {"code": "unsupported", "message": "Unsupported method"}


@pytest.mark.parametrize("method, params", [
    ("cohort.import", {"cohortId": COHORT, "workspaceId": UNKNOWN, "folder": "/cohort", "reason": "x"}),
    ("cohort.start", {"cohortId": COHORT, "backend": "codex", "child": ["python"]}),
    ("cohort.get", {"cohortId": COHORT, "workspaceId": UNKNOWN}),
    ("cohort.list", {"workspaceId": UNKNOWN, "cohortId": COHORT}),
    ("evidence.verify", {"path": "/bundle", "out": "/out"}),
])
def test_m8_methods_refuse_unexpected_parameters(state, method, params):
    assert refused(state, method, params) == UNEXPECTED


@pytest.mark.parametrize("method, params, code, message", [
    ("cohort.get", {"cohortId": 5}, "invalid_request", "Invalid cohortId"),
    ("cohort.get", {"cohortId": COHORT.upper()}, "invalid_request",
     "cohortId must be 32 lowercase hexadecimal characters"),
    ("cohort.start", {"cohortId": "not-hex", "backend": "codex"}, "invalid_request",
     "cohortId must be 32 lowercase hexadecimal characters"),
    ("cohort.start", {"cohortId": COHORT}, "invalid_request", "backend must be claude, codex or responses"),
    ("cohort.start", {"cohortId": COHORT, "backend": "docker"}, "invalid_request",
     "backend must be claude, codex or responses"),
    ("cohort.start", {"cohortId": COHORT, "backend": "responses", "seconds": 30}, "invalid_request",
     "seconds must be an integer from 60 to 3600"),
    ("cohort.start", {"cohortId": COHORT, "backend": "responses", "seconds": True}, "invalid_request",
     "seconds must be an integer from 60 to 3600"),
    ("cohort.start", {"cohortId": COHORT, "backend": "codex", "costCap": 1.0}, "invalid_request",
     "costCap is only for the claude and responses backends"),
    ("cohort.start", {"cohortId": COHORT, "backend": "responses", "costCap": 0.1}, "invalid_request",
     "costCap must be from 0.50 to 50 dollars"),
    ("cohort.list", {"workspaceId": UNKNOWN}, "not_found", "Workspace not found"),
    ("cohort.get", {"cohortId": UNKNOWN_COHORT}, "not_found", "Cohort not found"),
    ("cohort.start", {"cohortId": UNKNOWN_COHORT, "backend": "responses"}, "not_found", "Cohort not found"),
])
def test_cohort_methods_refuse_bad_values_with_their_error_codes(state, method, params, code, message):
    assert refused(state, method, params) == {"code": code, "message": message}


def test_cohort_import_and_list_return_the_fixture_shapes(state, repo, api, tmp_path):
    imported = import_cohort(state, api, repo, tmp_path)

    assert same_shape(imported, EXAMPLES["cohortImported"])
    assert (imported["cohortId"], imported["status"], imported["start"]) == (COHORT, "imported", None)
    assert api.call("cohort.get", {"cohortId": COHORT}) == imported
    assert api.call("cohort.import", {"cohortId": COHORT, "workspaceId": imported["workspaceId"],
                                      "folder": imported["folder"]}) == imported
    listed = api.call("cohort.list", {"workspaceId": imported["workspaceId"]})
    assert same_shape(listed, EXAMPLES["cohortList"])
    assert listed == {"cohorts": [{"cohortId": COHORT, "createdAt": imported["createdAt"], "status": "imported",
                                   "cases": 3}]}


def test_cohort_import_refuses_an_unexpected_entry_with_the_fixture_error(state, repo, api, tmp_path):
    wid = approved_workspace(state, api, repo)
    folder = cohort_folder(tmp_path)
    (folder / "notes").mkdir()

    assert refused(state, "cohort.import", {"cohortId": COHORT, "workspaceId": wid, "folder": str(folder)}) == (
        EXAMPLES["cohortImportFolderInvalid"]["error"])


def test_cohort_import_refuses_a_malformed_cohort_id_for_an_approved_workspace(state, repo, api, tmp_path):
    wid = approved_workspace(state, api, repo)

    assert refused(state, "cohort.import", {"cohortId": "bad", "workspaceId": wid,
                                            "folder": str(cohort_folder(tmp_path))}) == {
        "code": "invalid_request", "message": "cohortId must be 32 lowercase hexadecimal characters"}


def test_cohort_start_refuses_responses_without_a_key_and_leaves_the_cohort_imported(state, repo, api, tmp_path):
    import_cohort(state, api, repo, tmp_path)

    assert refused(state, "cohort.start", {"cohortId": COHORT, "backend": "responses"}) == {
        "code": "invalid_request", "message": "Set the OpenAI API key in Setup"}
    assert api.call("cohort.get", {"cohortId": COHORT})["status"] == "imported"


def test_cohort_start_is_refused_while_a_runner_operation_runs(state, repo, api, tmp_path):
    import_cohort(state, api, repo, tmp_path)
    owner = running(state, "runner-1", {"kind": "runner.start", "recreate": False})
    try:
        assert refused(state, "cohort.start", {"cohortId": COHORT, "backend": "codex"}) == {
            "code": "conflict", "message": "Wait for the runner operation to finish", "operationId": "runner-1"}
    finally:
        owner.close()


@pytest.mark.parametrize("params", [
    {"out": "/exports/x"},
    {"runId": AID, "campaignId": CAMPAIGN, "out": "/exports/x"},
    {"campaignId": CAMPAIGN, "cohortId": COHORT, "out": "/exports/x"},
    {"campaignId": CAMPAIGN, "out": "/exports/x", "repo": "/repo"},
    {"campaignId": CAMPAIGN, "out": "/exports/x", "base": "a" * 40},
    {"cohortId": COHORT, "out": "/exports/x", "runId": AID},
    {"cohortId": COHORT, "out": "/exports/x", "repo": "/repo"},
])
def test_evidence_export_takes_exactly_one_of_three_disjoint_shapes(state, params):
    assert refused(state, "evidence.export", params) == UNEXPECTED


def test_evidence_export_checks_its_out_and_its_ids(state, tmp_path):
    exports = tmp_path / "exports"
    exports.mkdir()

    assert refused(state, "evidence.export", {"campaignId": CAMPAIGN, "out": "exports/campaign"}) == {
        "code": "invalid_request", "message": "out must be an absolute path"}
    assert refused(state, "evidence.export", {"cohortId": COHORT, "out": "exports/cohort"}) == {
        "code": "invalid_request", "message": "out must be an absolute path"}
    assert refused(state, "evidence.export", {"campaignId": 5, "out": str(exports / "c")}) == {
        "code": "invalid_request", "message": "Invalid campaignId"}
    assert refused(state, "evidence.export", {"cohortId": "not-hex", "out": str(exports / "h")}) == {
        "code": "invalid_request", "message": "cohortId must be 32 lowercase hexadecimal characters"}
    assert refused(state, "evidence.export", {"campaignId": CAMPAIGN}) == {
        "code": "invalid_request", "message": "Invalid out"}


def test_evidence_export_of_an_unknown_campaign_or_cohort_is_not_found(state, tmp_path):
    exports = tmp_path / "exports"
    exports.mkdir()

    assert refused(state, "evidence.export", {"campaignId": CAMPAIGN, "out": str(exports / "campaign")}) == {
        "code": "not_found", "message": "Campaign not found"}
    assert refused(state, "evidence.export", {"cohortId": UNKNOWN_COHORT, "out": str(exports / "cohort")}) == {
        "code": "not_found", "message": "Cohort not found"}


def test_a_cohort_bundle_exports_and_verifies_and_a_tampered_one_fails(state, repo, api, tmp_path):
    import_cohort(state, api, repo, tmp_path)
    exports = tmp_path / "exports"
    exports.mkdir()
    out = exports / "cohort"

    exported = api.call("evidence.export", {"cohortId": COHORT, "out": str(out)})
    assert same_shape(exported, EXAMPLES["evidenceExportCohortResult"])
    assert (exported["kind"], exported["id"]) == ("cohort", COHORT)

    verified = api.call("evidence.verify", {"path": str(out)})
    assert same_shape(verified, EXAMPLES["evidenceVerifyPass"])
    assert verified["status"] == "pass" and verified["counts"]["files"] == exported["files"]

    with (out / "cohorts" / COHORT / "cohort.json").open("ab") as stream:
        stream.write(b" ")
    tampered = api.call("evidence.verify", {"path": str(out)})
    assert tampered["status"] == "violation"
    assert [check["status"] for check in tampered["checks"] if check["name"] == "files"] == ["violation"]


def test_evidence_verify_reads_only_the_bundle_and_refuses_a_path_that_is_no_bundle(state, repo, api, tmp_path):
    import_cohort(state, api, repo, tmp_path)
    exports = tmp_path / "exports"
    exports.mkdir()
    out = exports / "cohort"
    api.call("evidence.export", {"cohortId": COHORT, "out": str(out)})
    fresh = Bridge(tmp_path / "fresh")

    with pytest.raises(ValueError, match="^path must be an absolute path$"):
        fresh.call("evidence.verify", {"path": "relative"})
    with pytest.raises(WorkspaceError, match="The path has no evidence bundle manifest") as no_manifest:
        fresh.call("evidence.verify", {"path": str(exports)})
    assert no_manifest.value.code == "invalid_request"
    assert fresh.call("evidence.verify", {"path": str(out)})["status"] == "pass"
    assert not (tmp_path / "fresh").exists()
