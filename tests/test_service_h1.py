"""The H1 service: the approved form and its changes, the dry-run gate at Gate A, and the dry-run artifact.

Helpers and the fake runner come from the S1 service tests, as the scope dry-run tests reuse the scope tests.
"""

import contextlib
import json
import uuid

import pytest
from test_service_s1 import (  # noqa: F401 - fakes is the autouse fixture the S1 service tests use
    ACTOR,
    AID,
    NOTES,
    PLAN,
    SUMMARY,
    PassingWorker,
    approve,
    approved,
    dry_run,
    fakes,
    manifest,
    saved,
)

from mentat import evidence, scope, service, workspace
from mentat.decisions import SCOPE_APPROVAL, DecisionError

REQUIREMENT = "The book must reject crossed orders."


def requirement_id(wid: str) -> str:
    return str(uuid.uuid5(uuid.UUID(wid), "requirement:" + REQUIREMENT))


def form(**changes) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": [], **changes}


def test_scope_get_reports_the_approved_form_and_no_changes_after_approval(tmp_path):
    state, wid, _ = saved(tmp_path)
    before = service.scope_get(state, wid)
    assert "approved" not in before and before["changes"]["approved"] is None

    entry = approve(state, wid)

    after = service.scope_get(state, wid)
    assert after["approved"] == {"subjectDigest": entry["subjectDigest"], "requestId": "gate-a",
                                 "form": scope.current_form(state, wid)}
    assert after["changes"]["approved"] == []


def test_an_approval_without_a_saved_form_is_corrupt_state(tmp_path, monkeypatch):
    state, wid, _, _ = approved(tmp_path)
    monkeypatch.setattr(scope, "saved_form", lambda state, wid, subject_digest: None)

    with pytest.raises(workspace.WorkspaceError, match="has no saved form") as corrupt:
        service.scope_get(state, wid)
    assert corrupt.value.code == "internal"


def test_audit_start_refuses_an_edit_made_after_approval(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    scope.save(state, wid, form(requirements=[{"area": "nonfunctional", "statement": REQUIREMENT,
                                               "origin": "intended"}]))

    with pytest.raises(workspace.WorkspaceError, match="Approve the current scope at Gate A") as refused:
        service.audit_start(state, AID, wid, backend="codex", runner_guard=contextlib.nullcontext, child=["/nonexistent"])
    assert refused.value.code == "invalid_request"
    assert not (state / "audits").exists()


def test_an_edit_after_approval_shows_in_the_approved_changes(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    rid = requirement_id(wid)

    scope.save(state, wid, form(requirements=[{"area": "nonfunctional", "statement": REQUIREMENT,
                                               "origin": "intended"}]))

    view = service.scope_get(state, wid)
    assert view["approval"]["status"] == "needs-approval"
    assert [change["path"] for change in view["changes"]["approved"]] == [f"requirements/{rid}"]
    assert view["changes"]["approved"][0]["before"] is None
    assert view["changes"]["approved"][0]["after"]["statement"] == REQUIREMENT


def test_approval_is_refused_without_a_dry_run(tmp_path):
    state, wid, _ = saved(tmp_path)

    with pytest.raises(workspace.WorkspaceError, match="Run the dry run before approving this scope") as refused:
        service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})
    assert refused.value.code == "invalid_request"


def test_a_dry_run_replaced_between_prepare_and_commit_is_stale(tmp_path):
    state, wid, _ = saved(tmp_path)
    dry_run(state, wid)
    review = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})

    service.scope_dry_run(state, wid, "dry-run-2", worker=PassingWorker(stdout="changed\n"))

    with pytest.raises(DecisionError) as stale:
        service.commit(state, review["token"], "gate-a", actor=ACTOR)
    assert stale.value.code == "stale"


def test_the_dry_run_record_is_the_review_artifact_after_the_scope_artifacts(tmp_path):
    state, wid, _ = saved(tmp_path)
    dry_run(state, wid)

    review = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})

    assert [item["path"] for item in review["artifacts"]] == [
        "audit-scope.json", ".mentat/fas.json", ".mentat/workspace.json", NOTES, "dry-run.json"]
    record = scope.dry_run(state, wid, review["subjectDigest"])
    assert json.loads(review["artifacts"][-1]["content"]) == record
    assert record["subjectDigest"] == review["subjectDigest"]


def test_scope_diff_refuses_a_missing_side(tmp_path):
    state, wid, _ = saved(tmp_path)

    with pytest.raises(workspace.WorkspaceError, match="no draft") as no_draft:
        service.scope_diff(state, wid, "draft")
    assert no_draft.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="not approved") as no_approval:
        service.scope_diff(state, wid, "approved")
    assert no_approval.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="draft or approved"):
        service.scope_diff(state, wid, "saved")


def test_scope_diff_against_the_draft_matches_the_draft_changes(tmp_path):
    state, wid, _ = saved(tmp_path)
    drafted = {**scope.current_form(state, wid), "summary": "Exchange coverage audit, drafted"}
    scope.store_draft(state, wid, {
        "version": 1, "operationId": "op-1", "workspaceId": wid, "createdAt": evidence.now(),
        "revision": service.scope_get(state, wid)["revision"], "status": "valid",
        "form": drafted, "errors": [], "agent": {"backend": "codex", "model": "fake", "tokens": 0, "seconds": 0},
    })

    diff = service.scope_diff(state, wid, "draft")

    assert diff == {"changes": [{"path": "summary", "before": SUMMARY, "after": drafted["summary"]}]}
    assert service.scope_get(state, wid)["changes"]["draft"] == diff["changes"]


def test_scope_diff_on_an_unknown_workspace_is_not_found(tmp_path):
    with pytest.raises(workspace.WorkspaceError) as exc:
        service.scope_diff(tmp_path / "state", "00000000-0000-4000-8000-000000000000", "draft")
    assert exc.value.code == "not_found"
