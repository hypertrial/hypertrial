"""M10 service: the contract review and its delta, evidence export, check, inspect and compare, and Polaris decisions on
the journal.

The quickstart repository and its verifications come from the bridge tests. A Polaris approval runs its formal checks
through a stub, so no Z3 or Lean runs here.
"""

import json
import shutil
from pathlib import Path

import pytest
from helpers import commit
from test_bridge import approve, quickstart, verify_run  # noqa: F401

from mentat import decision_store, decisions, evidence, service, spec_review, workspace
from mentat.bridge import Bridge
from mentat.project import load_project
from mentat.showcases.polaris.model_evidence import pack_digest
from mentat.showcases.polaris.spec import PACK, load_spec

ACTOR = "cli_tty"
SPEC = str((PACK / "contract.json").resolve())  # the journal stores resolved paths
RUN = "a" * 32  # a saved Polaris verification, written by hand
OLD_CLAIM, NEW_CLAIM = "Map inputs to 0 through 2", "Map inputs to 0 through 3"


def edit_contract(repo: Path, old: str, new: str) -> str:
    """Commit a change to the quickstart claim and return the new revision."""
    path = repo / ".mentat/contract.json"
    path.write_text(path.read_text().replace(old, new))
    return commit(repo, "Change the claim")


def pin_of(state: Path, run_id: str) -> dict:
    """The pinned reference the bridge holds for a saved run."""
    _, record = evidence.read_run(state, run_id)
    return {"runId": run_id, "base": record["base"], "revision": record["revision"],
            "contractDigest": record["contract_digest"]}


def commit_polaris(state: Path, kind: str, request_id: str, target: dict) -> dict:
    prepared = service.prepare(state, None, kind, request_id=request_id, target=target)
    return service.commit(state, prepared["token"], request_id, actor=ACTOR)["entry"]


@pytest.fixture
def formal(monkeypatch):
    """Stub the formal checks an approval runs, so the test chooses whether they pass."""
    def stub(status: str) -> None:
        monkeypatch.setattr("mentat.showcases.polaris.formal.run_formal",
                            lambda spec, lean_dir: [{"check": "stub", "status": status}])
    return stub


def test_spec_check_against_a_commit_reviews_the_claim_that_changed(quickstart):  # noqa: F811
    repo, state, scope, _ = quickstart
    changed = edit_contract(repo, OLD_CLAIM, NEW_CLAIM)
    project = load_project(repo, changed)
    result = service.spec_check(state, project, scope["base"])
    assert set(result) == {"repo", "base", "contract_digest", "contract", "lean_runs_on_host", "approved_files",
                           "base_files", "review", "delta"}
    summary = {key: result[key] for key in result if key != "delta"}
    assert summary == {"repo": str(repo), "base": changed, "contract_digest": project.fingerprint,
                       **spec_review.summary(project)}
    assert result["delta"] == spec_review.compare(project, summary, load_project(repo, scope["base"]))
    assert result["delta"]["against"] == scope["base"]
    assert NEW_CLAIM in result["delta"]["claims"]["clamp"]["after"]["statement"]


def test_spec_check_approved_picks_the_newest_other_approved_base(quickstart):  # noqa: F811
    repo, state, scope, _ = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    first = edit_contract(repo, OLD_CLAIM, NEW_CLAIM)
    approve(bridge, {"repo": str(repo), "base": first})
    second = edit_contract(repo, NEW_CLAIM, "Map inputs to 0 through 4")
    assert service.spec_check(state, load_project(repo, second), "approved")["delta"]["against"] == first
    assert service.spec_check(state, load_project(repo, first), "approved")["delta"]["against"] == scope["base"]
    assert service.spec_check(state, load_project(repo, scope["base"]), "approved")["delta"]["against"] == first


def test_spec_check_approved_gives_no_delta_without_another_approved_base(quickstart, tmp_path):  # noqa: F811
    repo, state, scope, _ = quickstart
    changed = edit_contract(repo, OLD_CLAIM, NEW_CLAIM)
    assert service.spec_check(tmp_path / "nothing-approved", load_project(repo, changed), "approved")["delta"] is None
    approve(Bridge(tmp_path / "only-base"), scope)
    only = service.spec_check(tmp_path / "only-base", load_project(repo, scope["base"]), "approved")
    assert only["delta"] is None


def test_spec_check_refuses_a_review_over_the_size_bound(quickstart, monkeypatch):  # noqa: F811
    repo, state, scope, _ = quickstart
    monkeypatch.setattr(service, "MAX_REVIEW", 1000)
    with pytest.raises(ValueError, match="Contract review exceeds the size limit"):
        service.spec_check(state, load_project(repo, scope["base"]), None)


def test_import_openspec_of_a_base_without_specs_drafts_no_claims(quickstart):  # noqa: F811
    repo, _, scope, _ = quickstart
    draft = service.spec_import_openspec(repo, scope["base"])
    assert (draft["schema_version"], draft["revision"], draft["claims"]) == (1, scope["base"], [])
    assert draft["diagnostics"] == [{"path": "openspec/specs", "line": 1, "detail": "no capability specs found"}]


@pytest.fixture
def verified(quickstart):  # noqa: F811
    repo, state, scope, revision = quickstart
    approve(Bridge(state), scope)
    return repo, state, revision, verify_run(repo, state, scope, revision)


def test_a_run_is_checked_inspected_and_exported_by_its_run_id(verified, tmp_path):
    repo, state, _, run_id = verified
    checked = service.evidence_check(state, run_id)
    assert (checked["status"], checked["run_id"]) == ("pass", run_id)
    assert Path(checked["bundle"]).is_dir() and Path(checked["manifest"]).is_file()
    inspected = service.evidence_inspect(state, run_id)
    assert set(inspected) == {"run", "claims", "environment", "omissions"}
    assert inspected["run"]["runId"] == run_id
    assert service.evidence_inspect(state, run_id, pin={"repo": str(repo), "ref": pin_of(state, run_id)}) == inspected
    with pytest.raises(ValueError, match="Run does not match pinned project reference"):
        service.evidence_inspect(state, run_id, pin={"repo": str(repo), "ref": {
            **pin_of(state, run_id), "revision": "0" * 40}})
    exported = service.evidence_export(state, run_id=run_id, out=tmp_path / "bundle")
    assert (exported["kind"], exported["id"]) == ("run", run_id)
    assert service.evidence_verify(Path(exported["path"]))["status"] == "pass"
    with pytest.raises(workspace.WorkspaceError) as unknown:
        service.evidence_export(state, run_id="f" * 32, out=tmp_path / "unknown")
    assert unknown.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError, match="Give exactly one"):
        service.evidence_export(state, run_id=run_id, campaign_id="b" * 64, out=tmp_path / "two")


def test_compare_refuses_pins_that_do_not_name_the_runs_and_a_pinned_run_that_moved(verified, monkeypatch):
    repo, state, revision, first = verified
    second = verify_run(repo, state, {"repo": str(repo), "base": pin_of(state, first)["base"]}, revision)
    pins = {"repo": str(repo), "before": pin_of(state, first), "after": pin_of(state, second)}
    comparison = service.evidence_compare(state, first, second, across_contracts=False, pins=pins)
    assert (comparison["before"]["run_id"], comparison["after"]["run_id"]) == (first, second)
    wrong = {**pins, "before": {**pins["before"], "revision": "0" * 40}}
    with pytest.raises(ValueError, match="Run does not match pinned project reference"):
        service.evidence_compare(state, first, second, across_contracts=False, pins=wrong)
    with pytest.raises(ValueError, match="Run does not match pinned project reference"):
        service.evidence_compare(state, second, first, across_contracts=False, pins=pins)
    compare_saved_runs = evidence.compare_saved_runs

    def moved(*args, **kwargs):
        result = compare_saved_runs(*args, **kwargs)
        return {**result, "before": {**result["before"], "manifest_digest": "0" * 64}}

    monkeypatch.setattr(evidence, "compare_saved_runs", moved)
    with pytest.raises(ValueError, match="Evidence changed during comparison"):
        service.evidence_compare(state, first, second, across_contracts=False, pins=pins)


def polaris_record(digest: str, approval: dict) -> dict:
    """A saved Polaris verification record, which the acceptance reads as a whole run."""
    return {"run_id": RUN, "kind": "verification", "status": "pass", "revision": "c" * 40,
            "contract_digest": digest, "approval": approval}


def test_polaris_approval_refuses_failing_formal_checks_and_writes_nothing(tmp_path, formal):
    state = evidence.state_directory(tmp_path / "state")
    formal("violation")
    with pytest.raises(ValueError, match="Required formal checks must pass before approval"):
        service.prepare(state, None, decisions.POLARIS_APPROVAL, request_id="polaris-refused",
                        target={"spec": SPEC})
    assert decisions.read(state) == []
    assert decision_store.pending_count(state) == 0


def test_polaris_approval_then_acceptance_is_journaled_once(tmp_path, formal):
    state = evidence.state_directory(tmp_path / "state")
    formal("pass")
    spec = SPEC
    digest = pack_digest(load_spec(PACK / "contract.json"))
    approval = commit_polaris(state, decisions.POLARIS_APPROVAL, "polaris-approval-1", {"spec": spec})
    assert approval["kind"] == decisions.POLARIS_APPROVAL
    assert approval["subject"] == {"spec": spec, "contractDigest": digest} and approval["actor"] == ACTOR
    with pytest.raises(decisions.DecisionError, match="Contract is already approved") as again:
        service.prepare(state, None, decisions.POLARIS_APPROVAL, request_id="polaris-approval-2",
                        target={"spec": spec})
    assert again.value.code == "conflict"
    evidence.save_run(state, polaris_record(digest, {"requestId": "polaris-approval-1",
                                                     "entryDigest": approval["digest"], "contractDigest": digest}), {})
    accepted = commit_polaris(state, decisions.POLARIS_ACCEPTANCE, "polaris-accept-1", {"spec": spec, "runId": RUN})
    assert accepted["kind"] == decisions.POLARIS_ACCEPTANCE and accepted["subject"]["approval"] == approval["digest"]
    with pytest.raises(decisions.DecisionError, match="Run is already accepted") as twice:
        service.prepare(state, None, decisions.POLARIS_ACCEPTANCE, request_id="polaris-accept-2",
                        target={"spec": spec, "runId": RUN})
    assert twice.value.code == "conflict"


def test_acceptance_of_a_run_under_an_older_approval_is_refused(tmp_path, formal):
    state = evidence.state_directory(tmp_path / "state")
    formal("pass")
    spec = SPEC
    digest = pack_digest(load_spec(PACK / "contract.json"))
    commit_polaris(state, decisions.POLARIS_APPROVAL, "polaris-approval-1", {"spec": spec})
    evidence.save_run(state, polaris_record(digest, {"requestId": "older", "entryDigest": "0" * 64,
                                                     "contractDigest": digest}), {})
    with pytest.raises(ValueError, match="Run was verified under another approval"):
        service.prepare(state, None, decisions.POLARIS_ACCEPTANCE, request_id="polaris-accept-old",
                        target={"spec": spec, "runId": RUN})
    assert [entry["kind"] for entry in decisions.read(state)] == [decisions.POLARIS_APPROVAL]


def test_polaris_approval_commit_after_the_contract_changes_is_stale(tmp_path, formal):
    state = evidence.state_directory(tmp_path / "state")
    formal("pass")
    spec = tmp_path / "contract.json"
    shutil.copy(PACK / "contract.json", spec)
    prepared = service.prepare(state, None, decisions.POLARIS_APPROVAL, request_id="polaris-stale",
                               target={"spec": str(spec)})
    contract = json.loads(spec.read_text())
    contract["assumptions"].append("A changed assumption")
    spec.write_text(json.dumps(contract))
    with pytest.raises(decisions.DecisionError, match="Reviewed scope, evidence or approval changed") as stale:
        service.commit(state, prepared["token"], "polaris-stale", actor=ACTOR)
    assert stale.value.code == "stale"
    assert decisions.read(state) == []
