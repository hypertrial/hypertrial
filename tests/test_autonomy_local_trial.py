import json
import subprocess

import pytest
from fakes import PINNED_IMAGE, pinned, stored_policy

from mentat import autonomy_policy
from mentat.autonomy import Coordinator
from mentat.autonomy_config import default_config
from mentat.autonomy_state import Store


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


class Adapter:
    def cancel_all(self):
        pass

    def diagnostics(self):
        return {"status": "ready"}


def setup_trial(tmp_path, monkeypatch):
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.com")
    (repo / "app.py").write_text("print('hello')\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    base = git(repo, "rev-parse", "HEAD")
    monkeypatch.setattr(autonomy_policy, "local_trial_config", lambda repo, head: pinned(default_config(repo)))
    store = Store(tmp_path / "state" / "state.db")
    identity = {"base": base, "request_id": "request-1", "repair_paths": ()}
    policy = {"schema_version": 2, "repo": str(repo.resolve()),
              "mandatory_local_checks": [], "mandatory_worker_checks": [],
              "mandatory_source_checks": [], "model": "gpt-6.1-terra",
              "reasoning_effort": "high", "auto_merge": False,
              "session_seconds": 3600, "concurrency": 3, "max_attempts": 3,
              "local_trial": {**identity, "repair_paths": []}}
    (store.path.parent / "policy.json").write_text(json.dumps(stored_policy(policy)))
    monkeypatch.setattr("mentat.autonomy.current_tool_identity", lambda: {})
    calls = []
    def execute(job, deadline):
        calls.append(job["id"])
        return {"status": "failed", "error": "test failure"}
    coordinator = Coordinator(repo, store, Adapter(), Adapter(), Adapter(), local_trial=identity)
    monkeypatch.setattr(coordinator, "_execute", execute)
    return repo, store, policy, identity, coordinator, calls


def test_source_only_no_remote_and_terminal_request_is_not_replayed(tmp_path, monkeypatch):
    repo, store, _, _, coordinator, calls = setup_trial(tmp_path, monkeypatch)
    first = coordinator.run()
    assert first["session"]["base"] == git(repo, "rev-parse", "HEAD")
    assert first["session"]["status"] == "blocked"
    assert len(calls) == 3
    before = store.snapshot()
    second = coordinator.run()
    assert second["session"]["id"] == first["session"]["id"]
    assert store.snapshot() == before
    assert len(calls) == 3
    assert not (repo / ".mentat").exists()


def test_trial_rejects_mismatch_and_ordinary_policy_downgrade(tmp_path, monkeypatch):
    repo, store, policy, identity, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    coordinator.run()
    wrong = Coordinator(repo, store, Adapter(), Adapter(), Adapter(), local_trial={**identity, "request_id": "other"})
    with pytest.raises(ValueError, match="authority"):
        wrong.run()
    policy.pop("local_trial")
    (store.path.parent / "policy.json").write_text(json.dumps(stored_policy(policy)))
    ordinary = Coordinator(repo, store, Adapter(), Adapter(), Adapter())
    with pytest.raises(ValueError, match="local trial"):
        ordinary.run()


def test_publication_stops_before_guard_or_gateway(tmp_path, monkeypatch):
    _, _, _, _, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    monkeypatch.setattr(coordinator, "_publication_guard", lambda *_: pytest.fail("publication guard invoked"))
    coordinator._publish({}, {})


def test_trial_rejects_dirty_or_changed_checkout(tmp_path, monkeypatch):
    repo, _, _, _, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    (repo / "app.py").write_text("dirty\n")
    with pytest.raises(ValueError, match="working-tree"):
        coordinator.run()
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "different")
    with pytest.raises(ValueError, match="exact clean"):
        coordinator.run()


def test_blocked_feedback_resumes_with_original_deadline(tmp_path, monkeypatch):
    _, store, _, _, coordinator, calls = setup_trial(tmp_path, monkeypatch)
    first = coordinator.run()
    deadline = first["session"]["deadline"]
    store.integration_control(first["session"]["id"], "feedback-1", "feedback",
                              {"message": "Please clarify the scope."}, None, active=False)
    resumed = coordinator.run()
    assert resumed["session"]["id"] == first["session"]["id"]
    assert resumed["session"]["deadline"] == deadline
    assert len(calls) == 6
    assert not store.pending_feedback(first["session"]["id"])
    assert any(event["kind"] == "feedback_consumed" for event in store.snapshot()["events"])


def test_trial_policy_creator_is_atomic_and_binds_request(tmp_path, monkeypatch):
    from mentat.autonomy_policy import pin_local_trial_policy

    repo, store, _, identity, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    (store.path.parent / "policy.json").unlink()
    policy = pin_local_trial_policy(store, repo, coordinator.local_trial)
    assert policy["local_trial"]["base"] == identity["base"]
    assert policy["worker_profile"]["image_id"] == PINNED_IMAGE
    assert policy == pin_local_trial_policy(store, repo, coordinator.local_trial)
    with pytest.raises(ValueError, match="differs"):
        pin_local_trial_policy(store, repo, {**identity, "request_id": "other"})


def test_expired_feedback_never_resets_budget(tmp_path, monkeypatch):
    _, store, _, _, coordinator, calls = setup_trial(tmp_path, monkeypatch)
    first = coordinator.run()
    store.integration_control(first["session"]["id"], "feedback-1", "feedback",
                              {"message": "Clarify."}, None, active=False)
    coordinator.clock = lambda: first["session"]["deadline"]
    before = store.snapshot()
    coordinator.run()
    assert store.snapshot() == before
    assert len(calls) == 3


def test_no_repair_authority_does_not_invoke_agent(tmp_path, monkeypatch):
    _, _, _, _, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    first = coordinator.run()
    coordinator.stop.clear()
    result = Coordinator._execute(coordinator, {"payload": {"kind": "investigate_defect"}},
                                  first["session"]["deadline"])
    assert result["status"] == "succeeded"
    assert "does not authorize" in result["repair_checkpoint_gap"]


def test_repair_proposal_cannot_exceed_trusted_paths(tmp_path, monkeypatch):
    _, _, _, _, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    first = coordinator.run()
    coordinator.stop.clear()
    coordinator.local_trial["repair_paths"] = ["app.py"]
    monkeypatch.setattr(coordinator, "_repair_checkpoint", lambda _job, head: head)
    monkeypatch.setattr(coordinator, "_source_context", lambda *_: ("", set(), set(), []))
    monkeypatch.setattr(coordinator, "_prompt", lambda *_: "")
    coordinator.agents.run = lambda *_args, **_kwargs: {
        "status": "succeeded", "session_id": "agent",
        "result": {"decision": "accept", "changes": [{"path": "other.py", "operation": "write", "content": "pass\n"}]},
    }
    job = {"id": "repair", "attempt": 1, "payload": {"kind": "investigate_defect"}}
    with pytest.raises(ValueError, match="exceeds authorized paths"):
        Coordinator._execute(coordinator, job, first["session"]["deadline"])


def test_expired_live_lease_records_incomplete_without_claiming_worker_stopped(tmp_path, monkeypatch):
    _, store, _, _, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    first = coordinator.run()
    session_id = first["session"]["id"]
    deadline = first["session"]["deadline"]
    start = first["session"]["started_at"]
    store.resume_session(session_id, now=start + 1, deadline=deadline)
    store.enqueue_job(session_id, "scl", "implementer", "interrupted", "unique", {"kind": "generate_spec"})
    claimed = store.claim_job(session_id, "lost-worker", now=start + 2, lease_seconds=7200)
    coordinator.clock = lambda: start + 3
    with pytest.raises(ValueError, match="live job leases"):
        coordinator.run()
    assert store.session(session_id)["status"] == "running"
    coordinator.clock = lambda: deadline
    expired = coordinator.run()
    assert expired["session"]["status"] == "blocked"
    assert any(f["summary"].startswith("Local trial expired") for f in expired["findings"])
    assert next(job for job in expired["jobs"] if job["id"] == claimed["id"])["status"] == "running"
    before = store.snapshot()
    coordinator.run()
    assert store.snapshot() == before


def test_policy_drift_rejects_without_mutating_terminal_state(tmp_path, monkeypatch):
    _, store, policy, _, coordinator, _ = setup_trial(tmp_path, monkeypatch)
    coordinator.run()
    before = store.snapshot()
    policy["trust"] = "changed"
    (store.path.parent / "policy.json").write_text(json.dumps(stored_policy(policy)))
    with pytest.raises(ValueError, match="authority changed"):
        coordinator.run()
    assert store.snapshot() == before


def _valid_fas_commit(repo):
    """Commit a FAS with one uncertain requirement per area, the minimum the correction path validates."""
    import uuid

    from mentat.autonomy import FAS_PATH

    requirements = []
    for area in ("product", "functional", "nonfunctional", "architecture", "data-api", "acceptance"):
        rid = str(uuid.uuid4())
        spec = repo / f"openspec/specs/{area}/spec.md"
        spec.parent.mkdir(parents=True)
        spec.write_text(f"<!-- {rid} -->\n{area} requirement\n")
        requirements.append({"id": rid, "area": area, "origin": "uncertain", "statement": area,
                             "citations": [], "spec_path": f"openspec/specs/{area}/spec.md"})
    paths = ["app.py", FAS_PATH, *(r["spec_path"] for r in requirements)]
    surfaces = [{"path": path, "status": "gap", "requirement_ids": []} for path in paths]
    (repo / ".mentat").mkdir()
    fas = {"schema_version": 1, "requirements": requirements, "claims": [], "surfaces": surfaces}
    (repo / FAS_PATH).write_text(json.dumps(fas))
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", "valid FAS")
    return git(repo, "rev-parse", "HEAD")


def _split_review_rounds(coordinator, store, repo, base, round_number):
    """Finish one split specification review pair (accept and revise) and return the retried spec rounds."""
    generator = {"id": "generator", "item_id": "item", "loop": "scl",
                 "payload": {"kind": "generate_spec", "repair": None}}
    proposal = {"head": base, "parent": base, "inventory_head": base, "worktree": str(repo),
                "diff_digest": "digest", "author_id": "author", "root_item": "item",
                "round": round_number, "generation_kind": "generate_spec", "accepted_spec_base": base}
    coordinator._enqueue_reviewers(generator, proposal, "review_spec")
    for index, decision in ((1, "accept"), (2, "revise")):
        job = store.claim_job(coordinator.session_id, f"reviewer-{index}", now=2, lease_seconds=50)
        assert job is not None
        proposal = job["payload"]["proposal"]
        store.finish_job(job["id"], job["lease_token"], {
            "status": "succeeded", "author_id": f"reviewer-{index}", "head": proposal["head"],
            "diff_digest": proposal["diff_digest"],
            "result": {"decision": decision, "summary": "reviewed", "findings": []},
        }, now=3)
    coordinator._drain_transitions()
    snapshot = store.snapshot(coordinator.session_id)
    return sorted(j["payload"]["round"] for j in snapshot["jobs"] if j["payload"]["kind"] == "generate_spec")


def _review_session(tmp_path, monkeypatch, *, trial):
    """A session configured by a trial policy pinned with review_rounds, or by an ordinary configuration."""
    from mentat.autonomy import default_config
    from mentat.autonomy_policy import prepare_local_trial_config

    repo, store, policy, identity, _, _ = setup_trial(tmp_path, monkeypatch)
    base = _valid_fas_commit(repo)
    trial_identity = {"base": base, "request_id": identity["request_id"], "repair_paths": []}
    # Ordinary runs never carry local_trial; their policy.json may still contain review_rounds.
    policy.update(local_trial=trial_identity, review_rounds=5)
    if not trial:
        policy.pop("local_trial")
    (store.path.parent / "policy.json").write_text(json.dumps(stored_policy(policy)))
    coordinator = Coordinator(repo, store, Adapter(), Adapter(), Adapter(),
                              local_trial={**trial_identity, "repair_paths": ()} if trial else None)
    coordinator.config = (prepare_local_trial_config(repo, base, trial_identity, policy)
                          if trial else pinned(default_config(repo)))
    coordinator.session_id = store.new_session(str(repo), base, base, coordinator.config, 1, 100)
    coordinator.tool_identity = {}
    coordinator.mandatory_worker_checks = []
    return repo, store, base, coordinator


def _split_verification_round(coordinator, store, base, round_number):
    """Pass protected checks for one verification round, then split the review; return retried rounds."""
    generator = {"id": "generator", "item_id": "verification", "loop": "ivl",
                 "payload": {"kind": "generate_verification", "repair": None}}
    proposal = {"head": base, "parent": base, "diff_digest": "digest", "author_id": "author",
                "prior_authors": [], "root_item": "verification", "round": round_number,
                "generation_kind": "generate_verification", "commands": [], "source_checks": [],
                "repair": None}
    coordinator._request_reviews(generator, proposal, "review_verification")
    precheck = store.claim_job(coordinator.session_id, "precheck", now=2, lease_seconds=50)
    assert precheck is not None and precheck["payload"]["kind"] == "pre_review_checks"
    key = coordinator._check_key(base, [], [], None)
    store.finish_job(precheck["id"], precheck["lease_token"], {
        "status": "succeeded",
        "evidence": {"status": "passed", "head": base, "base": base, "check_key": key, "checks": []},
    }, now=3)
    coordinator._drain_transitions()
    for index, decision in ((1, "accept"), (2, "revise")):
        job = store.claim_job(coordinator.session_id, f"reviewer-{index}", now=4, lease_seconds=50)
        assert job is not None
        reviewed = job["payload"]["proposal"]
        store.finish_job(job["id"], job["lease_token"], {
            "status": "succeeded", "author_id": f"reviewer-{index}", "head": reviewed["head"],
            "diff_digest": reviewed["diff_digest"],
            "result": {"decision": decision, "summary": "reviewed", "findings": []},
        }, now=5)
    coordinator._drain_transitions()
    jobs = store.snapshot(coordinator.session_id)["jobs"]
    return sorted(j["payload"]["round"] for j in jobs if j["payload"]["kind"] == "generate_verification")


@pytest.mark.parametrize("trial, round_number, retried", [
    (True, 2, [3]), (True, 3, [4]), (True, 4, []),
    (False, 1, [2]), (False, 2, []),
])
def test_split_verification_review_round_limit_follows_session_config(tmp_path, monkeypatch, trial, round_number, retried):
    repo, store, base, coordinator = _review_session(tmp_path, monkeypatch, trial=trial)
    assert _split_verification_round(coordinator, store, base, round_number) == retried


@pytest.mark.parametrize("trial, round_number, retried", [
    (True, 2, [3]), (True, 3, [4]), (True, 4, []),
    (False, 1, [2]), (False, 2, []),
])
def test_split_specification_review_round_limit_follows_session_config(tmp_path, monkeypatch, trial, round_number, retried):
    repo, store, base, coordinator = _review_session(tmp_path, monkeypatch, trial=trial)
    assert _split_review_rounds(coordinator, store, repo, base, round_number) == retried


@pytest.mark.parametrize("trial, round_number, retried", [
    (True, 3, [4]), (True, 4, []), (False, 3, []),
])
def test_failed_verification_repair_round_limit_follows_session_config(tmp_path, monkeypatch, trial, round_number, retried):
    repo, store, base, coordinator = _review_session(tmp_path, monkeypatch, trial=trial)
    repair = {"requirement": {"id": "requirement"}, "evidence": {"id": "evidence"},
              "reproduction": {"id": "reproduction"}, "commands": [["repair-check"]],
              "root_item": "repair", "round": round_number, "review_base": base}
    generator = {"id": "generator", "item_id": "verification", "loop": "ivl",
                 "payload": {"kind": "generate_verification", "repair": repair}}
    proposal = {"head": base, "parent": base, "generation_kind": "generate_verification",
                "root_item": "verification", "round": 0, "author_id": "author", "repair": repair}
    precheck = {"id": "precheck", "item_id": "precheck", "loop": "ivl", "payload": {
        "kind": "pre_review_checks",
        "review_request": {"job": generator, "proposal": proposal, "kind": "review_verification"}}}
    outcome = {"evidence": {"status": "failed", "head": base, "base": base, "check_key": "check",
                            "checks": [{"command": ["repair-check"], "status": "failed", "returncode": 1}]}}
    coordinator._advance(precheck, outcome)
    jobs = store.snapshot(coordinator.session_id)["jobs"]
    assert sorted(j["payload"]["round"] for j in jobs if j["payload"]["kind"] == "investigate_defect") == retried


def _legacy_trial(tmp_path, monkeypatch):
    """Re-pin a policy.json written before review_rounds existed; return a session on its config."""
    from mentat.autonomy_policy import pin_local_trial_policy, prepare_local_trial_config

    repo, store, _, _, _, _ = setup_trial(tmp_path, monkeypatch)
    base = _valid_fas_commit(repo)
    trial = {"base": base, "request_id": "request-1", "repair_paths": []}
    path = store.path.parent / "policy.json"
    path.unlink()
    current = pin_local_trial_policy(store, repo, trial)
    assert current["review_rounds"] == 5
    # Written to disk exactly as a policy pinned before review_rounds existed.
    legacy = {key: value for key, value in current.items() if key != "review_rounds"}
    path.write_text(json.dumps(legacy, indent=2) + "\n")
    before = path.read_bytes()
    pinned = pin_local_trial_policy(store, repo, trial)
    assert path.read_bytes() == before
    assert "review_rounds" not in pinned
    config = prepare_local_trial_config(repo, base, pinned["local_trial"], pinned)
    assert "review_rounds" not in config and config["max_attempts"] == 3
    coordinator = Coordinator(repo, store, Adapter(), Adapter(), Adapter(),
                              local_trial={**trial, "repair_paths": ()})
    coordinator.config = config
    coordinator.session_id = store.new_session(str(repo), base, base, config, 1, 100)
    coordinator.tool_identity = {}
    return store, base, coordinator


@pytest.mark.parametrize("round_number, retried", [(1, [2]), (2, [])])
def test_legacy_trial_policy_keeps_max_attempts_review_rounds(tmp_path, monkeypatch, round_number, retried):
    store, base, coordinator = _legacy_trial(tmp_path, monkeypatch)
    assert _split_verification_round(coordinator, store, base, round_number) == retried


@pytest.mark.parametrize("value, accepted", [
    (0, False), (1, True), (2, True), (3, True), (4, True), (5, True), (6, False), ("5", False), (True, False),
])
def test_trial_review_rounds_are_bounded(tmp_path, monkeypatch, value, accepted):
    from mentat.autonomy_policy import prepare_local_trial_config

    repo, _, policy, identity, _, _ = setup_trial(tmp_path, monkeypatch)
    policy["review_rounds"] = value
    if not accepted:
        with pytest.raises(ValueError, match="invalid trial resource limits"):
            prepare_local_trial_config(repo, identity["base"], policy["local_trial"], policy)
        return
    assert prepare_local_trial_config(repo, identity["base"], policy["local_trial"], policy)["review_rounds"] == value


def test_trial_review_rounds_do_not_change_job_attempts(tmp_path, monkeypatch):
    repo, store, policy, _, coordinator, calls = setup_trial(tmp_path, monkeypatch)
    policy["review_rounds"] = 5
    (store.path.parent / "policy.json").write_text(json.dumps(stored_policy(policy)))
    coordinator.run()
    assert coordinator.config["review_rounds"] == 5
    assert len(calls) == 3
