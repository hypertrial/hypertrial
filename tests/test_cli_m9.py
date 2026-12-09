"""The M9 CLI: `mentat autonomy` over the service, the removed top-level commands, the headless run, and the freshness of
saved assurance as `autonomy status` reports it.

The child is the stub from test_service_m9 (no model, Docker, Codex or GitHub), and the runner and Codex checks pass.
"""

import functools
import json
import os
import subprocess
import time
from pathlib import Path

import pytest
from fakes import pinned
from test_service_m9 import commit, queued, session, stub, wait_terminal
from typer.testing import CliRunner

from mentat import autonomy, colima, keychain, service, worker_docker
from mentat.autonomy import current_tool_identity, digest, state_path
from mentat.autonomy_state import Store
from mentat.bridge import Bridge
from mentat.cli import app, selected_backend
from mentat.source_verify import source_tool_identity

runner = CliRunner()
SESSION = "3c9e7a1b5d2f4e6a8b0c1d2e3f4a5b6c"
RID = "7d2f9a4c1e8b4f3a9c6d5e4f3a2b1c0d"
CREDENTIALS = {"api_key", "token", "password", "credentials"}


def git(repo: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout.strip()


def invoke(state: Path, *args: str):
    return runner.invoke(app, ["--state", str(state), *args])


def invoke_json(state: Path, *args: str) -> dict:
    result = invoke(state, *args)
    assert result.exit_code == 0, result.output
    return json.loads(result.stdout)


def runs_on_disk(state: Path) -> list[Path]:
    return list((state / "autonomy" / "runs").glob("*/receipt.json"))


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def repo(tmp_path, monkeypatch):
    """A repository on the pinned runner, with the runner and Codex checks passing. Nothing is initialized yet."""
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(service, "codex_status", lambda: {"ready": True, "detail": "ready", "next": "none"})
    monkeypatch.setattr(service, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": True, "source": "keychain", "last4": "0001"})
    default = autonomy.default_config
    monkeypatch.setattr(autonomy, "default_config", lambda root: pinned(default(root)))
    path = tmp_path / "repo"
    path.mkdir()
    git(path, "init", "-q", "-b", "main")
    git(path, "config", "user.name", "Test")
    git(path, "config", "user.email", "test@example.invalid")
    (path / "README.md").write_text("autonomy\n")
    commit(path, "initial")
    return path


@pytest.fixture
def child(monkeypatch, tmp_path):
    """Runs take the stub child in the given mode, so a run ends without a model."""
    real = service.autonomy_start

    def use(mode: str = "complete") -> None:
        monkeypatch.setattr(service, "autonomy_start", functools.partial(real, child=stub(tmp_path, mode)))

    return use


def initialized(state: Path, repo: Path) -> None:
    """`autonomy init`, then the configuration committed, as the operator does before a run."""
    assert invoke(state, "autonomy", "init", "--repo", str(repo)).exit_code == 0
    commit(repo, "workspace configuration")


def test_top_level_commands_are_gone_and_source_verify_stays(state, repo):
    for command in ("init", "run", "resume", "status", "integration"):
        result = invoke(state, command, "--repo", str(repo))
        assert result.exit_code == 2 and "No such command" in result.output, command
    assert "source-verify" in runner.invoke(app, ["--help"]).output


def test_init_writes_the_config_only_when_missing_and_has_no_credentials(state, repo):
    config = repo / ".mentat" / "workspace.json"
    first = invoke_json(state, "autonomy", "init", "--repo", str(repo), "--json")
    assert first["configCommitted"] is False and first["policy"]["mergePolicy"] == "github-protected"
    assert not CREDENTIALS & set(json.loads(config.read_text()))
    written = config.read_bytes()
    assert invoke_json(state, "autonomy", "init", "--repo", str(repo), "--json") == first
    assert config.read_bytes() == written
    config.unlink()
    invoke_json(state, "autonomy", "init", "--repo", str(repo), "--json")
    assert config.is_file()


@pytest.mark.parametrize("args", [("status", "--json"), ("resume", "--json"), ("status", "--session", SESSION, "--json")])
def test_a_missing_session_is_incomplete_json(state, repo, args):
    result = invoke(state, "autonomy", *args, "--repo", str(repo))
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout)["status"] == "incomplete"


def test_run_refuses_a_missing_committed_config(state, repo):
    assert invoke(state, "autonomy", "init", "--repo", str(repo)).exit_code == 0
    result = invoke(state, "autonomy", "run", "--repo", str(repo), "--json")
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout)["detail"] == "Commit .mentat/workspace.json first"
    assert not runs_on_disk(state)


def test_a_runner_refusal_writes_no_run(state, repo, monkeypatch):
    initialized(state, repo)

    def not_ready(config):
        raise colima.RunnerError("Runner not running: mentat runner start", "start_runner")

    monkeypatch.setattr(worker_docker, "runner_ready", not_ready)
    result = invoke(state, "autonomy", "run", "--repo", str(repo), "--json")
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout) == {"schema_version": 2, "status": "incomplete",
                                         "detail": "Runner not running: mentat runner start",
                                         "next_action": "start_runner"}
    assert not runs_on_disk(state)


@pytest.mark.parametrize("args", [("--ui",), ("--no-ui",), ("--agent-backend", "codex"), ("--backend", "gpt")])
def test_run_and_resume_are_headless_and_refuse_unknown_options_before_work(state, repo, args):
    initialized(state, repo)
    for command in (("run",), ("resume",)):
        result = invoke(state, "autonomy", *command, "--repo", str(repo), *args)
        assert result.exit_code == 2, (command, args, result.output)
    assert not runs_on_disk(state)


def test_the_selected_backend_defaults_to_claude_and_rejects_unknown(monkeypatch):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    assert selected_backend(None) == "claude"
    monkeypatch.setenv("MENTAT_AGENT_BACKEND", "codex")
    assert selected_backend(None) == "codex" and selected_backend("responses") == "responses"
    with pytest.raises(ValueError, match="unknown agent backend"):
        selected_backend("gpt")


@pytest.mark.parametrize(("args", "backend", "cost_cap"), [
    ((), "claude", 2.0),
    (("--backend", "codex"), "codex", None),
    (("--backend", "claude", "--cost-cap", "1.5"), "claude", 1.5),
    (("--backend", "responses"), "responses", 2.0),
    (("--backend", "responses", "--cost-cap", "1.5"), "responses", 1.5),
])
def test_backend_is_selected_by_the_backend_option(state, repo, child, args, backend, cost_cap):
    initialized(state, repo)
    child("complete")
    snapshot = invoke_json(state, "autonomy", "run", "--repo", str(repo), "--json", *args)
    assert (snapshot["backend"], snapshot["costCap"]) == (backend, cost_cap)
    wait_terminal(state, snapshot["runId"])


@pytest.mark.parametrize(("mode", "code"), [("complete", 0), ("blocked", 1), ("fail", 2)])
def test_wait_exits_with_the_run_exit_code(state, repo, child, mode, code):
    initialized(state, repo)
    child(mode)
    result = invoke(state, "autonomy", "run", "--repo", str(repo), "--wait")
    assert result.exit_code == code, result.output


def test_resume_defaults_to_the_newest_session_and_list_shows_the_run(state, repo, child):
    initialized(state, repo)
    first = session(state, repo)
    newest = session(state, repo)
    child("complete")
    snapshot = invoke_json(state, "autonomy", "resume", "--repo", str(repo), "--json")
    assert snapshot["sessionId"] == newest and snapshot["mode"] == "resume"
    wait_terminal(state, snapshot["runId"])
    listed = invoke_json(state, "autonomy", "list", "--repo", str(repo), "--json")
    assert listed["initialized"] is True and listed["configCommitted"] is True
    assert [run["runId"] for run in listed["runs"]] == [snapshot["runId"]]
    assert [entry["sessionId"] for entry in listed["sessions"]] == [newest, first]


def test_cancel_and_log_work_on_a_queued_run(state, repo):
    initialized(state, repo)
    owner = queued(state, repo, RID)
    try:
        cancelled = invoke(state, "autonomy", "cancel", RID)
        assert cancelled.exit_code == 0, cancelled.output
        assert "cancel_requested" in cancelled.output
        assert invoke(state, "autonomy", "log", RID).exit_code == 0
    finally:
        os.close(owner)


def test_feedback_is_recorded_and_refused_for_a_completed_session(state, repo):
    initialized(state, repo)
    active = session(state, repo)
    result = invoke(state, "autonomy", "feedback", "--repo", str(repo), "--session", active, "Check the claims")
    assert result.exit_code == 0, result.output
    assert "recorded" in result.output
    done = session(state, repo, status="completed")
    refused = invoke(state, "autonomy", "feedback", "--repo", str(repo), "--session", done, "Too late")
    assert refused.exit_code == 2 and "The session is completed; start a new session" in refused.output


def test_offset_without_resource_is_a_usage_error(state, repo):
    initialized(state, repo)
    assert invoke(state, "autonomy", "status", "--repo", str(repo), "--offset", "5").exit_code == 2


def test_source_verify_proved_counterexample_and_incomplete_exit_0_1_2(state, repo, tmp_path):
    def commit_source(source: str) -> str:
        (repo / "candidate.py").write_text(source)
        git(repo, "add", "candidate.py")
        git(repo, "commit", "-qm", "fixture")
        return git(repo, "rev-parse", "HEAD")

    revision = commit_source("def clamp(x):\n    if x < 0:\n        return 0\n    else:\n        return x\n")
    spec = tmp_path / "spec.json"
    spec.write_text(json.dumps({"inputs": {"x": "int"}, "requires": "True",
                                "ensures": "result >= 0 and ((x < 0 and result == 0) or (x >= 0 and result == x))"}))
    args = ("source-verify", "--repo", str(repo), revision, "candidate.py", "clamp", "--spec", str(spec))
    proved = invoke(state, *args)
    assert proved.exit_code == 0, proved.output
    assert json.loads(proved.stdout)["source_identity"]["revision"] == revision
    spec.write_text(json.dumps({"inputs": {"x": "int"}, "requires": "True", "ensures": "result == x"}))
    counterexample = invoke(state, *args)
    assert counterexample.exit_code == 1, counterexample.output
    assert json.loads(counterexample.stdout)["status"] == "counterexample"
    revision = commit_source("def clamp(x):\n    return abs(x)\n")
    incomplete = invoke(state, "source-verify", "--repo", str(repo), revision, "candidate.py", "clamp", "--spec", str(spec))
    assert incomplete.exit_code == 2, incomplete.output
    assert json.loads(incomplete.stdout)["status"] == "incomplete"


def test_status_json_is_the_autonomy_status_method(state, repo):
    initialized(state, repo)
    active = session(state, repo)
    status = invoke_json(state, "autonomy", "status", "--repo", str(repo), "--session", active, "--json")
    wire = Bridge(state).call("autonomy.status", {"repo": str(repo), "sessionId": active})
    # observed_at is the time of the read, so only the rest of the freshness and the other fields must match.
    assert status.pop("freshness")["status"] == wire.pop("freshness")["status"]
    assert status == wire
    page = invoke_json(state, "autonomy", "status", "--repo", str(repo), "--session", active, "--resource", "claims",
                       "--json")
    assert page["resource"] == "claims" and page["total"] == 0 and page["items"] == []


@pytest.fixture
def saved_session(state, repo):
    """A session with one requirement, claim and proof, saved with the authority the controller pins. Freshness tests
    change the saved tree, policy or tool identity, and read the session through `autonomy status`."""
    (repo / "src.py").write_text("def f(x):\n    return x\n")
    git(repo, "add", "src.py")
    git(repo, "commit", "-qm", "base")
    head = git(repo, "rev-parse", "HEAD")
    identity = source_tool_identity()
    contract = {"path": "src.py", "function": "f", "inputs": {"x": "int"},
                "requires": "True", "ensures": "result == x"}
    claim = {"id": "c", "formal_contract": contract, "status": "unattempted"}
    proof_record = {
        "id": "e", "claim_id": "c", "method": "source-proof", "status": "proved", "freshness": "current",
        "precondition": "sat", "violation": "unsat", "contract_sha256": "contract",
        "contract": {key: contract[key] for key in ("inputs", "requires", "ensures")},
        "source_identity": {"revision": head, "path": "src.py", "function": "f",
                            "blob_oid": "blob", "source_sha256": "source"},
        "assumptions": ["trusted solver"], **identity,
    }
    store = Store(state_path(repo, state))
    policy = {"schema_version": 4, "mandatory_local_checks": [["check"]],
              "mandatory_worker_checks": [], "mandatory_source_checks": [], "model": "test",
              "review_rounds": 3}
    (store.path.parent / "policy.json").write_text(json.dumps(policy))

    def create(*, proof_revision=head, session_repo=repo, pin_authority=True, tool_identity=None, evidence_changes=None):
        created = store.new_session(str(session_repo), head, head,
                                    {"source_checks": [{**contract, "claim_id": "c"}]}, 1, 1000)
        store.append_event(created, "toolchain_pinned", {"identity": tool_identity or current_tool_identity()})
        if pin_authority:
            store.append_event(created, "authority_pinned", {"digest": digest(policy)})
        store.put_record(created, "requirement", {"id": "r", "area": "product", "text": "works"})
        store.put_record(created, "claim", claim)
        proof = {**proof_record, "source_identity": {**proof_record["source_identity"], "revision": proof_revision}}
        for key, value in (evidence_changes or {}).items():
            if value is None:
                proof.pop(key, None)
            else:
                proof[key] = value
        store.put_record(created, "evidence", proof)
        store.append_event(created, "fas_reviewed", {"head": "fas", "claims": {"c": digest(claim)}})
        store.append_event(created, "claim_source_scope", {"head": proof_revision, "fas_head": "fas", "evidence_id": "e"})
        return created

    def status(created):
        return invoke_json(state, "autonomy", "status", "--repo", str(repo), "--session", created, "--json")

    def records(created, resource):
        return invoke_json(state, "autonomy", "status", "--repo", str(repo), "--session", created, "--resource",
                           resource, "--json")["items"]

    return repo, store, create, status, records


def test_status_changes_when_saved_tree_changes_without_mutating_store(saved_session):
    repo, store, create, status, records = saved_session
    created = create()
    before = store.snapshot(created)
    current = status(created)
    assert current["status"] == before["session"]["status"]
    assert records(created, "claims")[0]["status"] == "established-within-scope"
    assert records(created, "claims")[0].get("freshness") != "stale"

    (repo / "src.py").write_text("def f(x):\n    return x + 1\n")
    dirty = status(created)
    assert dirty["status"] == before["session"]["status"]
    assert dirty["freshness"]["status"] in ("stale", "unknown")
    for group in ("requirements", "claims", "evidence"):
        assert records(created, group)[0]["freshness"] == "stale"
    assert records(created, "claims")[0]["status"] != "established-within-scope"
    git(repo, "add", "src.py")
    git(repo, "commit", "-qm", "changed")
    assert status(created)["status"] == before["session"]["status"]
    assert all(records(created, group)[0]["freshness"] == "stale" for group in ("requirements", "claims", "evidence"))
    assert records(created, "claims")[0]["status"] != "established-within-scope"
    assert store.snapshot(created) == before


def test_status_fails_closed_when_saved_repository_is_missing(saved_session, tmp_path):
    _, store, create, status, records = saved_session
    created = create(session_repo=tmp_path / "missing")
    before = store.snapshot(created)
    view = status(created)
    assert view["status"] == before["session"]["status"]
    assert view["freshness"]["status"] in ("stale", "unknown")
    assert all(records(created, group)[0]["freshness"] == "stale" for group in ("requirements", "claims", "evidence"))
    assert records(created, "claims")[0]["status"] != "established-within-scope"
    assert store.snapshot(created) == before


def test_candidate_proof_is_stale_for_unchanged_checkout(saved_session):
    repo, store, create, status, records = saved_session
    original = git(repo, "rev-parse", "HEAD")
    (repo / "src.py").write_text("def f(x):\n    return x + 1\n")
    git(repo, "add", "src.py")
    git(repo, "commit", "-qm", "candidate")
    candidate = git(repo, "rev-parse", "HEAD")
    git(repo, "checkout", "-q", "--detach", original)
    created = create(proof_revision=candidate)
    before = store.snapshot(created)
    view = status(created)
    assert view["status"] == before["session"]["status"]
    claim = records(created, "claims")[0]
    assert claim["status"] == "established-within-scope"
    assert claim["proof_scope"]["revision"] == candidate
    assert claim["freshness"] == "stale"
    # A candidate proof is historical evidence for that candidate, not current assurance for the checked-out revision.
    proof = records(created, "evidence")[0]
    assert proof["freshness"] == "stale" and proof["status"] == "proved"
    assert proof["source_identity"]["revision"] == candidate
    assert store.snapshot(created) == before


@pytest.mark.parametrize("drift", ["changed", "deleted", "malformed", "duplicate_pin"])
def test_status_invalidates_when_saved_authority_drifts(saved_session, drift):
    _, store, create, status, records = saved_session
    created = create()
    policy = {"schema_version": 4, "mandatory_local_checks": [["check"]],
              "mandatory_worker_checks": [], "mandatory_source_checks": [], "model": "test",
              "review_rounds": 3}
    policy_path = store.path.parent / "policy.json"
    current = status(created)
    if current["freshness"]["status"] == "unknown":
        # A bounded observation can miss its deadline while the checkouts are busy.
        time.sleep(0.5)
        current = status(created)
    assert current["freshness"]["status"] == "current", current
    assert current["status"] != "invalidated"
    assert records(created, "claims")[0]["status"] == "established-within-scope"
    assert records(created, "claims")[0].get("freshness") != "stale"

    if drift == "changed":
        policy_path.write_text(json.dumps({**policy, "model": "changed"}))
    elif drift == "deleted":
        policy_path.unlink()
    elif drift == "malformed":
        policy_path.write_text("{not valid json")
    else:
        store.append_event(created, "authority_pinned", {"digest": digest(policy)})
    before = store.snapshot(created)
    view = status(created)
    assert view["status"] == before["session"]["status"]
    assert view["freshness"]["status"] in ("stale", "unknown")
    assert all(records(created, group)[0]["freshness"] == "stale" for group in ("requirements", "claims", "evidence"))
    assert records(created, "claims")[0]["status"] != "established-within-scope"
    assert store.snapshot(created) == before


def test_status_invalidates_without_an_authority_pin(saved_session):
    _, store, create, status, records = saved_session
    created = create(pin_authority=False)
    before = store.snapshot(created)
    assert not any(event["kind"] == "authority_pinned" for event in before["events"])
    view = status(created)
    assert view["status"] == before["session"]["status"]
    assert view["freshness"]["status"] in ("stale", "unknown")
    assert all(records(created, group)[0]["freshness"] == "stale" for group in ("requirements", "claims", "evidence"))
    assert records(created, "claims")[0]["status"] != "established-within-scope"
    assert store.snapshot(created) == before


@pytest.mark.parametrize("field", ["frontend_sha256", "execution_sha256"])
def test_changed_pinned_tool_identity_makes_evidence_stale(saved_session, field):
    _, store, create, status, records = saved_session
    created = create(tool_identity={**current_tool_identity(), field: "f" * 64})
    before = store.snapshot(created)
    view = status(created)
    assert view["status"] == before["session"]["status"]
    assert view["freshness"]["status"] in ("stale", "unknown")
    assert records(created, "evidence")[0]["freshness"] == "stale"
    assert store.snapshot(created) == before


def test_recorded_invalidation_remains_invalidated(saved_session):
    _, store, create, status, records = saved_session
    created = create()
    store.invalidate(created, {"head": "changed"})
    assert status(created)["status"] == "invalidated"
    assert records(created, "claims")[0]["freshness"] == "stale"


@pytest.mark.parametrize("changes", [
    {"contract": None}, {"precondition": None}, {"violation": None},
    {"source_identity": None}, {"source_identity": {"path": "src.py"}},
    {"solver_version": None}, {"assumptions": ["x" * 5000]},
], ids=["contract", "precondition", "violation", "source-identity", "revision", "tool", "redacted-assumption"])
def test_missing_proof_qualification_cannot_be_current_proved(saved_session, changes):
    _, _, create, _, records = saved_session
    result = records(create(evidence_changes=changes), "evidence")[0]
    assert result["status"] != "proved" or result["freshness"] != "current"
    assert result["unavailable_fields"] or result["status"] in ("incomplete", "inconclusive")
