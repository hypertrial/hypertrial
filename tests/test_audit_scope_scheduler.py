import json
import subprocess
from types import SimpleNamespace

import pytest

from mentat.autonomy import Coordinator
from mentat.autonomy_state import Store


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def scoped_repo(tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.com")
    for path in ("a.py", "b.py", "other.py"):
        (repo / path).write_text(f"# {path}\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "source")
    revision = git(repo, "rev-parse", "HEAD")
    scope = SimpleNamespace(paths=("a.py", "b.py"), batches=(("a.py",), ("b.py",)),
                            digest="scope", plan_digest="plan")
    trial = {"base": revision, "request_id": "scope-test", "repair_paths": ()}
    coordinator = Coordinator(repo, Store(tmp_path / "state.db"), object(), object(), object(),
                              local_trial=trial, audit_scope=scope)
    return repo, revision, coordinator


@pytest.mark.parametrize("targets", [None, ["a.py", "b.py"]])
def test_scoped_context_defers_later_component_and_advances(tmp_path, targets):
    _, revision, coordinator = scoped_repo(tmp_path)
    coordinator.audit_scope.components = (SimpleNamespace(id="first", paths=("a.py",)),)
    coordinator.audit_scope.obligations = (
        SimpleNamespace(id="rule", source="a.py", requirement_id="requirement", statement="Rule",
                        components=("first",), dependencies=(),
                        assumptions=("explicit assumption",), checks=(("true",),)),
    )
    job = {"payload": {"kind": "generate_spec", "targetfiles": targets}}
    context, omitted, included, pending = coordinator._source_context(revision, job)
    assert "a.py" in included
    assert "b.py" not in included
    assert "other.py" not in included
    assert "b.py" in omitted
    assert pending == ["b.py"]
    assert "next audit scope batch" in context
    source = json.loads(context.split("SOURCE_CONTEXT_JSON:\n", 1)[1])
    assert source["audit_scope"]["obligations"][0]["assumptions"] == ["explicit assumption"]

    job["payload"]["targetfiles"] = pending
    _, _, included, pending = coordinator._source_context(revision, job)
    assert "b.py" in included
    assert "a.py" not in included
    assert pending == []


def test_session_bootstrap_records_scope_and_rejects_changed_pin(tmp_path):
    repo, revision, coordinator = scoped_repo(tmp_path)
    coordinator.config = {"source_checks": []}
    # Use the actual inventory representation in the bootstrap and initial jobs.
    from mentat.autonomy import inventory

    surfaces = inventory(repo, revision)
    jobs = coordinator._initial_jobs(revision, revision, surfaces)
    session = coordinator.store.new_session(
        str(repo), revision, revision, coordinator.config, 1, 61,
        bootstrap={"authority_digest": "", "tool_identity": {}, "records": [],
                   "surfaces": surfaces, "jobs": jobs, "local_trial": coordinator.local_trial,
                   "audit_scope_digest": "scope", "audit_plan_digest": "plan"},
    )
    snapshot = coordinator.store.snapshot(session)
    start = next(event["payload"] for event in snapshot["events"] if event["kind"] == "session_started")
    assert start["audit_scope_digest"] == "scope"
    assert start["audit_plan_digest"] == "plan"
    coordinator._validate_initial_jobs(snapshot)
    coordinator.audit_scope = SimpleNamespace(paths=("a.py", "b.py"), batches=(("a.py",), ("b.py",)),
                                               digest="changed", plan_digest="plan")
    with pytest.raises(ValueError, match="audit scope changed"):
        coordinator._validate_initial_jobs(snapshot)


def test_unavailable_first_component_does_not_skip_to_later_batch(tmp_path):
    repo, _, coordinator = scoped_repo(tmp_path)
    (repo / "a.py").write_text("#" * 240_001)
    git(repo, "add", "a.py")
    git(repo, "commit", "-qm", "oversized source")
    revision = git(repo, "rev-parse", "HEAD")
    job = {"payload": {"kind": "generate_spec", "targetfiles": ["a.py", "b.py"]}}
    with pytest.raises(ValueError, match="targeted source context cannot make progress"):
        coordinator._source_context(revision, job)


def test_whole_repo_selection_includes_unscoped_source_and_records_mode(tmp_path):
    from mentat.autonomy import inventory

    repo, revision, coordinator = scoped_repo(tmp_path)
    coordinator.audit_selection = "whole-repo"
    coordinator.config = {"source_checks": []}
    surfaces = inventory(repo, revision)
    jobs = coordinator._initial_jobs(revision, revision, surfaces)
    assert "targetfiles" not in jobs[0]["payload"]
    _, _, included, pending = coordinator._source_context(revision, jobs[0])
    assert "other.py" in included
    assert not pending
    session = coordinator.store.new_session(
        str(repo), revision, revision, coordinator.config, 1, 61,
        bootstrap={"authority_digest": "", "tool_identity": {}, "records": [],
                   "surfaces": surfaces, "jobs": jobs, "local_trial": coordinator.local_trial,
                   "audit_scope_digest": "scope", "audit_plan_digest": "plan", "audit_selection": "whole-repo"},
    )
    snapshot = coordinator.store.snapshot(session)
    start = next(event["payload"] for event in snapshot["events"] if event["kind"] == "session_started")
    assert start["audit_selection"] == "whole-repo"
    coordinator._validate_initial_jobs(snapshot)
    coordinator.audit_selection = "scoped"
    with pytest.raises(ValueError, match="audit selection changed"):
        coordinator._validate_initial_jobs(snapshot)


def test_generation_context_keeps_approved_contract_outside_first_component(tmp_path):
    _, revision, coordinator = scoped_repo(tmp_path)
    coordinator.audit_scope = SimpleNamespace(
        paths=("a.py", "b.py", "other.py"), batches=(("a.py",), ("b.py", "other.py")),
        digest="scope", plan_digest="plan", notes_path="openspec/specs/application/spec.md",
        components=(SimpleNamespace(id="first", paths=("a.py",)),
                    SimpleNamespace(id="second", paths=("b.py", "other.py"))),
        obligations=(SimpleNamespace(id="rule", source="other.py", requirement_id="requirement", statement="Rule",
                                     components=("first",), dependencies=(), assumptions=(), checks=(("true",),)),),
    )
    job = {"payload": {"kind": "generate_spec", "targetfiles": ["a.py", "b.py", "other.py"]}}
    context, _, included, pending = coordinator._source_context(revision, job)
    assert "other.py" in included
    assert "b.py" not in included
    assert "b.py" in pending
    source = json.loads(context.split("SOURCE_CONTEXT_JSON:\n", 1)[1])
    assert source["files"]["other.py"] == "# other.py\n"
    assert source["audit_scope"]["notes_path"] == "openspec/specs/application/spec.md"
