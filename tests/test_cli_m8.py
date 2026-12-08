"""The M8 CLI: cohort import, start --wait and get, evidence export and verify, and audit compare, through mentat.cli.

The cohort runs use the audit child stub of test_service_s1, so no model, Docker or Codex runs here.
"""

import json
import re
from pathlib import Path

import pytest
from test_cohort import cohort_folder
from test_service_s1 import approved, child, fakes  # noqa: F401
from typer.testing import CliRunner

from mentat import evidence, scope, service
from mentat.cli import app

runner = CliRunner()
pytestmark = pytest.mark.usefixtures("fakes")
NO_COHORT = "5e1c2d3a4b5c6d7e8f9a0b1c2d3e4f50"


def invoke(state: Path, *args: str):
    return runner.invoke(app, ["--state", str(state), *args])


def as_json(result, code: int = 0) -> dict:
    assert result.exit_code == code, result.output
    return json.loads(result.output)


@pytest.fixture
def imported(tmp_path):
    """An approved workspace and its cohort folder: (state, workspaceId, folder)."""
    state, wid, _, _ = approved(tmp_path)
    return state, wid, cohort_folder(tmp_path)


@pytest.fixture
def stub(monkeypatch, tmp_path):
    """Run every case of a cohort the CLI starts in the given audit child stub mode. Returns use(mode)."""
    real = service.cohort_start

    def use(mode):
        def start(state, cid, backend, seconds=None, *, cost_cap=None, runner_guard, **options):
            wid = evidence.read_json(state / "cohorts" / cid / "cohort.json")["workspaceId"]
            scope_digest = scope.approval_subject(state, wid)["scopeDigest"]
            return real(state, cid, backend, seconds, cost_cap=cost_cap, runner_guard=runner_guard,
                        child=child(tmp_path, scope_digest, mode), **options)

        monkeypatch.setattr(service, "cohort_start", start)

    return use


def import_cohort(state: Path, wid: str, folder: Path) -> str:
    return as_json(invoke(state, "cohort", "import", str(folder), "--workspace", wid, "--json"))["cohortId"]


def test_cohort_import_generates_a_new_cohort_id_and_lists_its_cases(imported):
    state, wid, folder = imported

    cohort = as_json(invoke(state, "cohort", "import", str(folder), "--workspace", wid, "--json"))

    assert re.fullmatch(r"[a-f0-9]{32}", cohort["cohortId"])
    assert (cohort["workspaceId"], cohort["status"]) == (wid, "imported")
    assert [case["slot"] for case in cohort["cases"]][0] == "control" and len(cohort["cases"]) == 3
    again = as_json(invoke(state, "cohort", "import", str(folder), "--workspace", wid, "--json"))
    assert again["cohortId"] != cohort["cohortId"]


def test_cohort_import_prints_the_cohort_id_in_text(imported):
    state, wid, folder = imported

    result = invoke(state, "cohort", "import", str(folder), "--workspace", wid)

    assert result.exit_code == 0, result.output
    assert re.search(r"^cohortId  [a-f0-9]{32}$", result.output, re.MULTILINE)


def test_cohort_start_wait_follows_each_case_and_exits_0_when_the_cohort_finishes(imported, stub):
    state, wid, folder = imported
    cid = import_cohort(state, wid, folder)
    stub("pass")

    result = invoke(state, "cohort", "start", cid, "--wait")

    assert result.exit_code == 0, result.output
    assert "status  finished" in result.output
    assert as_json(invoke(state, "cohort", "get", cid, "--json"))["status"] == "finished"


def test_cohort_start_wait_exits_1_when_the_control_stops_the_cohort(imported, stub):
    state, wid, folder = imported
    cid = import_cohort(state, wid, folder)
    stub("complete")

    result = invoke(state, "cohort", "start", cid, "--wait", "--json")

    assert result.exit_code == 1, result.output
    assert json.loads(result.output.splitlines()[-1])["status"] == "stopped"
    stopped = as_json(invoke(state, "cohort", "get", cid, "--json"))
    assert stopped["stop"]["reason"] == "control_failed"
    assert [case["status"] for case in stopped["cases"]] == ["completed", "skipped", "skipped"]


def test_cohort_start_wait_exits_2_on_an_error(tmp_path):
    result = invoke(tmp_path / "state", "cohort", "start", NO_COHORT, "--backend", "codex", "--wait")

    assert result.exit_code == 2 and "Cohort not found" in result.output


def test_cohort_get_shows_an_imported_cohort_and_exits_2_for_an_unknown_one(imported):
    state, wid, folder = imported
    cid = import_cohort(state, wid, folder)

    got = as_json(invoke(state, "cohort", "get", cid, "--json"))

    assert (got["cohortId"], got["status"], got["start"]) == (cid, "imported", None)
    assert invoke(state, "cohort", "get", NO_COHORT).exit_code == 2


@pytest.mark.parametrize("args", [
    ["--out", "OUT"],
    ["RUN", "--campaign", NO_COHORT, "--out", "OUT"],
    ["--campaign", NO_COHORT, "--cohort", NO_COHORT, "--out", "OUT"],
])
def test_evidence_export_refuses_zero_or_two_sources_and_writes_nothing(tmp_path, args):
    out = tmp_path / "bundle"

    result = invoke(tmp_path / "state", "evidence", "export",
                    *[str(out) if arg == "OUT" else arg for arg in args])

    assert result.exit_code == 2, result.output
    assert "Give exactly one of RUN_ID, --campaign or --cohort" in result.output
    assert not out.exists()


def test_evidence_export_of_a_cohort_needs_out(tmp_path):
    result = invoke(tmp_path / "state", "evidence", "export", "--cohort", NO_COHORT)

    assert result.exit_code == 2 and "--out is required with --campaign or --cohort" in result.output


def test_evidence_export_and_verify_pass_and_a_tampered_bundle_exits_1(imported, stub, tmp_path):
    state, wid, folder = imported
    cid = import_cohort(state, wid, folder)
    stub("pass")
    assert invoke(state, "cohort", "start", cid, "--wait").exit_code == 0
    bundle = tmp_path / "bundle"

    exported = invoke(state, "evidence", "export", "--cohort", cid, "--out", str(bundle))
    assert exported.exit_code == 0, exported.output
    assert f"id  {cid}" in exported.output

    fresh = tmp_path / "fresh-state"
    assert as_json(invoke(fresh, "evidence", "verify", str(bundle), "--json"))["status"] == "pass"
    assert not fresh.exists()

    with (bundle / "cohorts" / cid / "cohort.json").open("ab") as stream:
        stream.write(b" ")
    violated = invoke(fresh, "evidence", "verify", str(bundle))
    assert violated.exit_code == 1, violated.output
    assert "files  violation" in violated.output
    assert not fresh.exists()


def test_evidence_verify_of_a_directory_that_is_no_bundle_exits_1_and_creates_no_state(tmp_path):
    fresh = tmp_path / "fresh-state"

    result = invoke(fresh, "evidence", "verify", str(tmp_path))

    assert result.exit_code == 1 and "The path has no evidence bundle manifest" in result.output
    assert not fresh.exists()


def test_audit_compare_exits_0_for_matching_audits_and_1_otherwise(imported, stub):
    state, wid, folder = imported
    cid = import_cohort(state, wid, folder)
    stub("pass")
    assert invoke(state, "cohort", "start", cid, "--wait").exit_code == 0
    control, case = [item["auditId"] for item in as_json(invoke(state, "cohort", "get", cid, "--json"))["cases"]][:2]

    same = as_json(invoke(state, "audit", "compare", control, control, "--json"))
    assert same["inputs"] == {"same": True, "differences": []}

    different = invoke(state, "audit", "compare", control, case, "--json")
    assert different.exit_code == 1, different.output
    assert json.loads(different.output)["inputs"]["same"] is False

    unknown = invoke(state, "audit", "compare", control, NO_COHORT)
    assert unknown.exit_code == 1 and "violation" in unknown.output
