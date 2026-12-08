"""M11 service: the Lean image status and build, and proof prepare, check, get, list and the verification campaign IDs.

Proof campaigns are real: they are prepared, checked and read through proof.py's state and ledger. The Lean image and the
checker are doubles, so no Docker runs here.
"""

import hashlib
import json
import sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

import pytest
from fakes import FAKE_DOCKER_IMAGE
from helpers import git

from mentat import colima, evidence, image, proof_checker, service
from mentat.project import load_project
from mentat.workspace import WorkspaceError

IMAGE = "sha256:" + "d" * 64
OTHER_IMAGE = "sha256:" + "e" * 64
BUILD_LEAN = "Build the Lean image: mentat proof build-image"
TARGETS = ["capacity-proof", "fee-proof"]
APPROVED = b"-- approved synthetic theorem\n"


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


@pytest.fixture
def lean(monkeypatch):
    """The Lean image as a test sets it: current, missing or refused. The checks return the verdict the test sets."""
    fake = SimpleNamespace(image=IMAGE, refusal=None, verdict="accepted")

    def lean_image():
        if fake.refusal is not None:
            raise fake.refusal
        return fake.image

    def checker_identity():
        return {"engine": "lean-comparator", "version": "4.35.0", "image_id": lean_image(),
                "dockerfile_sha256": "b" * 64, "archive_sha256": "a" * 64, "policy_sha256": "c" * 64}

    def audit_approved(approved, *, theorems, allowed_imports, permitted_axioms):
        return {"status": "accepted", "detail": "synthetic audit", "identity": checker_identity(),
                "logs": {"audit.log": b"synthetic"}}

    def check_submission(approved, solution, *, theorem, allowed_imports, permitted_axioms, timeout_seconds=120):
        return {"status": fake.verdict, "detail": fake.verdict, "identity": checker_identity(),
                "source_sha256": _sha(solution), "approved_sha256": _sha(approved), "theorem": theorem,
                "logs": {"checker.txt": b"synthetic"}}

    monkeypatch.setattr(proof_checker, "lean_image", lean_image)
    monkeypatch.setattr(proof_checker, "checker_identity", checker_identity)
    monkeypatch.setattr(proof_checker, "audit_approved", audit_approved)
    monkeypatch.setattr(proof_checker, "check_submission", check_submission)
    return fake


@pytest.fixture
def approved(tmp_path, lean):
    """A repository with two lean-comparator targets, approved at its base, and its Mentat state."""
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.test")
    checks = repo / ".mentat"
    checks.mkdir()
    contract = {
        "version": 1,
        "claims": [{"id": "claim", "statement": "Synthetic claim"}],
        "formal": [
            {"id": name, "claim": "claim", "engine": "lean-comparator", "source": "proof.lean",
             "theorem": f"Proof.{name}".replace("-", "_"), "allowed_imports": ["Init"], "permitted_axioms": []}
            for name in TARGETS
        ],
        "behavior": [{"id": "behavior", "claim": "claim", "argv": [sys.executable, "{checks}/check.py"]}],
        "docker_image": FAKE_DOCKER_IMAGE,
    }
    (checks / "contract.json").write_text(json.dumps(contract))
    (checks / "proof.lean").write_bytes(APPROVED)
    (checks / "check.py").write_text("pass\n")
    (repo / "source.txt").write_text("candidate one\n")
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", "base")
    base = git(repo, "rev-parse", "HEAD")
    project = load_project(repo, base)
    state = evidence.state_directory(tmp_path / "state")
    request_id = uuid4().hex
    token = service.prepare(state, project, "contract.approval", request_id=request_id)["token"]
    service.commit(state, token, request_id, actor="cli_tty")
    return SimpleNamespace(repo=repo, base=base, state=state, tmp=tmp_path)


def _prepare(fx, out: Path, targets=None) -> dict:
    return service.proof_prepare(fx.state, fx.repo, fx.base, fx.base, str(out), targets=targets)


def _submission(root: Path, *targets: str) -> Path:
    directory = root / f"submission-{uuid4().hex}"
    for target in targets:
        (directory / target).mkdir(parents=True)
        (directory / target / "Solution.lean").write_bytes(b"-- submitted proof\n")
    return directory


def test_lean_status_names_the_current_image(lean):
    assert service.lean_status() == {"version": "4.35.0", "imageId": IMAGE, "next": "none"}


@pytest.mark.parametrize(("refusal", "next_action"), [
    (colima.RunnerError(BUILD_LEAN, "build_lean_image"), "build_lean_image"),
    (colima.RunnerError("Runner is stopped", "start_runner"), "start_runner"),
    (colima.RunnerError("Runner configuration differs", "recreate_runner"), "recreate_runner"),
    (colima.RunnerError("Colima is unavailable", "install_colima"), "start_runner"),
])
def test_lean_status_has_no_image_and_names_the_next_action(lean, refusal, next_action):
    lean.refusal = refusal
    assert service.lean_status() == {"version": "4.35.0", "imageId": None, "next": next_action}


def test_lean_image_build_returns_the_built_image(monkeypatch):
    built = {"imageId": IMAGE, "version": "4.35.0", "archiveSha256": "a" * 64, "dockerfileSha256": "b" * 64}
    monkeypatch.setattr(image, "build_lean", lambda: built)
    assert service.lean_image_build() == built


def test_prepare_freezes_the_targets_into_a_task_folder(approved):
    out = approved.tmp / "task"
    result = _prepare(approved, out)
    assert result == {"schema_version": 1, "status": "pass", "campaign_id": result["campaign_id"],
                      "targets": TARGETS, "task_directory": str(out)}
    assert (out / "targets" / "fee-proof" / "Solution.lean").read_bytes() == APPROVED
    assert service.proof_get(approved.state, result["campaign_id"])["taskDirectory"] == str(out)


def test_prepare_selects_only_the_named_targets(approved):
    result = _prepare(approved, approved.tmp / "task", targets=["fee-proof"])
    assert result["targets"] == ["fee-proof"]
    assert not (approved.tmp / "task" / "targets" / "capacity-proof").exists()


def test_prepare_refuses_a_relative_out_and_writes_nothing(approved):
    with pytest.raises(WorkspaceError) as refused:
        service.proof_prepare(approved.state, approved.repo, approved.base, approved.base, "task")
    assert refused.value.code == "invalid_request"
    assert not (approved.state / "proof-campaigns").exists()


def test_prepare_refuses_without_an_approval(approved, tmp_path):
    unapproved = evidence.state_directory(tmp_path / "unapproved")
    with pytest.raises(ValueError):
        service.proof_prepare(unapproved, approved.repo, approved.base, approved.base, str(tmp_path / "task"))
    assert not (tmp_path / "task").exists()


def test_prepare_with_a_missing_image_names_the_build_and_writes_nothing(approved, lean):
    lean.refusal = colima.RunnerError(BUILD_LEAN, "build_lean_image")
    with pytest.raises(colima.RunnerError) as refused:
        _prepare(approved, approved.tmp / "task")
    assert refused.value.next == "build_lean_image"
    assert not (approved.tmp / "task").exists()
    assert not (approved.state / "proof-campaigns").exists()


def test_check_returns_the_verdict_and_get_records_the_attempt(approved):
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    result = service.proof_check(approved.state, campaign, str(_submission(approved.tmp, "capacity-proof")))
    assert result["status"] == "pass"
    assert [item["id"] for item in result["targets"]] == ["capacity-proof"]
    latest = service.proof_get(approved.state, campaign)["targets"][0]["latest"]
    assert latest["status"] == "accepted"


def test_check_reports_a_violation_when_the_checker_rejects(approved, lean):
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    lean.verdict = "rejected"
    result = service.proof_check(approved.state, campaign, str(_submission(approved.tmp, "fee-proof")))
    assert result["status"] == "violation"


def test_check_refuses_a_relative_submission_and_an_unknown_campaign(approved):
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    with pytest.raises(WorkspaceError) as relative:
        service.proof_check(approved.state, campaign, "submission")
    assert relative.value.code == "invalid_request"
    with pytest.raises(WorkspaceError) as unknown:
        service.proof_check(approved.state, "0" * 32, str(_submission(approved.tmp, "fee-proof")))
    assert unknown.value.code == "not_found"
    with pytest.raises(ValueError, match="Invalid proof campaign ID"):
        service.proof_check(approved.state, "not-a-campaign", str(_submission(approved.tmp, "fee-proof")))


def test_get_reports_whether_the_checker_is_current(approved, lean):
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    assert service.proof_get(approved.state, campaign)["checker"] == {
        "version": "4.35.0", "imageId": IMAGE, "current": True}
    lean.image = OTHER_IMAGE
    assert service.proof_get(approved.state, campaign)["checker"]["current"] is False


def test_get_refuses_an_unknown_campaign(approved):
    with pytest.raises(WorkspaceError) as refused:
        service.proof_get(approved.state, "0" * 32)
    assert refused.value.code == "not_found"


def test_list_names_the_open_campaigns_of_the_repository(approved):
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    expected = {"campaignId": campaign, "base": approved.base, "revision": approved.base,
                "targets": TARGETS, "status": "open"}
    assert service.proof_list(approved.state, approved.repo, approved.base, approved.base) == {"campaigns": [expected]}
    assert service.proof_list(approved.state, approved.repo) == {"campaigns": [expected]}


def test_list_shows_a_tampered_campaign_as_invalid(approved):
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    (approved.state / "proof-campaigns" / campaign / "TASK.md").write_bytes(b"changed\n")
    [listed] = service.proof_list(approved.state, approved.repo)["campaigns"]
    assert listed["status"] == "invalid"
    assert listed["detail"] == "Proof task instructions failed integrity validation"


def test_list_refuses_a_directory_that_is_not_a_repository(approved):
    plain = approved.tmp / "plain"
    plain.mkdir()
    with pytest.raises(WorkspaceError) as refused:
        service.proof_list(approved.state, plain)
    assert refused.value.code == "invalid_request"


def test_list_of_a_state_without_campaigns_is_empty(approved):
    assert service.proof_list(approved.tmp / "fresh-state", approved.repo) == {"campaigns": []}


def test_a_cancel_during_an_attempt_charges_its_120_seconds_and_starts_no_other_target(approved, monkeypatch):  # noqa: F811
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    seen = []

    def cancelled_during_the_step(approved_source, solution, **kwargs):
        seen.append(kwargs["theorem"])
        raise proof_checker.Cancelled("Verification cancellation requested")

    monkeypatch.setattr(proof_checker, "check_submission", cancelled_during_the_step)
    with pytest.raises(proof_checker.Cancelled):
        service.proof_check(approved.state, campaign, str(_submission(approved.tmp, *TARGETS)))
    assert len(seen) == 1
    summary = service.proof_get(approved.state, campaign)
    assert summary["usage"]["seconds"] == 120
    assert [item["latest"]["status"] for item in summary["targets"] if item["latest"]] == ["incomplete"]


def test_a_cancel_between_targets_starts_no_further_target(approved, monkeypatch):  # noqa: F811
    campaign = _prepare(approved, approved.tmp / "task")["campaign_id"]
    checkpoints = []

    def cancelled_after_the_first_target():
        checkpoints.append(None)
        if len(checkpoints) > 1:
            raise proof_checker.Cancelled("Verification cancellation requested")

    with proof_checker.operation_scope("check-1", cancelled_after_the_first_target):
        with pytest.raises(proof_checker.Cancelled):
            service.proof_check(approved.state, campaign, str(_submission(approved.tmp, *TARGETS)))
    summary = service.proof_get(approved.state, campaign)
    assert sum(item["rounds"] for item in summary["targets"]) == 1


def test_proof_campaign_ids_are_one_to_eight_distinct_campaigns():
    eight = [f"{number:032x}" for number in range(8)]
    assert service.proof_campaign_ids(None) is None
    assert service.proof_campaign_ids(eight[:1]) == eight[:1]
    assert service.proof_campaign_ids(eight) == eight


@pytest.mark.parametrize("value", [
    [],
    [f"{number:032x}" for number in range(9)],
    [f"{0:032x}", f"{0:032x}"],
    ["G" * 32],
    ["a" * 31],
    "a" * 32,
    [7],
])
def test_proof_campaign_ids_refuse_anything_else(value):
    with pytest.raises(WorkspaceError) as refused:
        service.proof_campaign_ids(value)
    assert refused.value.code == "invalid_request"
