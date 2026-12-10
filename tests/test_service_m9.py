"""The M9 service: autonomy init, run and resume, the reads, cancel, records paging and feedback.

The child is tests/autonomy_child_stub.py, run through a small script that sets its mode, so no test calls a model, Docker,
Codex or GitHub. HOME is temporary (the autouse fixture in conftest), so the per-user queue is private to each test.
"""

import contextlib
import fcntl
import hashlib
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

import pytest
from fakes import PINNED_IMAGE, pinned

from mentat import (
    autonomy,
    canonical,
    colima,
    decisions,
    evidence,
    keychain,
    runqueue,
    service,
    worker_docker,
    workspace,
)
from mentat.autonomy import state_path
from mentat.autonomy_policy import load_policy_path
from mentat.autonomy_state import Store

TESTS = Path(__file__).parent
RID = "7d2f9a4c1e8b4f3a9c6d5e4f3a2b1c0d"
OTHER = "0a1b2c3d4e5f60718293a4b5c6d7e8f9"
SESSION = "3c9e7a1b5d2f4e6a8b0c1d2e3f4a5b6c"
MISSING = "b" * 32
REFUSED = "commit or preserve working-tree changes before running autonomous work"


def git(repo: Path, *args: str) -> str:
    identity = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"]
    return subprocess.run(["git", "-C", str(repo), *identity, *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def commit(repo: Path, message: str = "commit") -> None:
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", message)


def stub(tmp_path: Path, mode: str = "complete") -> list[str]:
    """The autonomy child: autonomy_child_stub.main, with its mode set the way the spawned environment cannot."""
    script = tmp_path / f"autonomy-{mode}.py"
    script.write_text(
        f"import os, sys\nos.environ['MENTAT_STUB_MODE'] = {mode!r}\n"
        f"sys.path.insert(0, {str(TESTS)!r})\n"
        "import autonomy_child_stub as stub\nsys.exit(stub.main())\n"
    )
    return [sys.executable, "-I", str(script)]


def wait_terminal(state: Path, rid: str, timeout: float = 60) -> dict:
    deadline = time.monotonic() + timeout
    while True:
        snapshot = service.autonomy_get(state, rid)
        if snapshot["status"] in ("completed", "failed", "canceled", "interrupted"):
            return snapshot
        assert time.monotonic() < deadline, "timed out waiting for the autonomy run"
        time.sleep(0.05)


def environment_dump(tmp_path: Path) -> tuple[list[str], Path]:
    """A child that writes its environment to a file and exits, so a test sees what the spawn passed it."""
    out = tmp_path / "child-env.json"
    script = tmp_path / "dump-env.py"
    script.write_text(f"import json, os\nwith open({str(out)!r}, 'w') as f:\n    json.dump(dict(os.environ), f)\n")
    return [sys.executable, "-I", str(script)], out


def refused_guard():
    pytest.fail("a replay or a refusal before the guard must not enter the runner guard")


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


@pytest.fixture
def ready(tmp_path, monkeypatch):
    """A repository on the pinned runner, with the runner and Codex preflights passing. Nothing is initialized yet."""
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(service, "codex_status", lambda: {"ready": True, "detail": "ready", "next": "none"})
    monkeypatch.setattr(service, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})
    default = autonomy.default_config
    monkeypatch.setattr(autonomy, "default_config", lambda repo: pinned(default(repo)))
    state, repo = tmp_path / "state", tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main")
    (repo / "README.md").write_text("autonomy\n")
    commit(repo, "initial")
    return state, repo


def initialized(state: Path, repo: Path) -> None:
    service.autonomy_init(state, repo)
    commit(repo, "workspace configuration")


def session(state: Path, repo: Path, status: str | None = None) -> str:
    """A session written straight into the repository's Store, as the controller would create it."""
    store = Store(state_path(repo, state))
    head = git(repo, "rev-parse", "HEAD")
    sid = store.new_session(str(repo), head, head, load_policy_path(state_path(repo, state)), time.time(),
                            time.time() + 3600)
    if status is not None:
        store.session_status(sid, status)
    return sid


def queued(state: Path, repo: Path, rid: str) -> int:
    """A queued run whose owner.lock is held and whose ticket is live, as a reservation leaves it. Returns the lock."""
    path = state / "autonomy" / "runs" / rid
    path.mkdir(parents=True)
    owner_path = path / "owner.lock"
    owner = os.open(owner_path, os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(owner, fcntl.LOCK_EX)
    seq = runqueue.enqueue("autonomy", rid, state, str(repo), owner_path)
    evidence.write_record(path / "receipt.json", canonical.json_bytes({
        "version": 1, "runId": rid, "repo": str(repo), "mode": "run", "sessionId": None, "specSurface": None,
        "seconds": 3600, "backend": "codex", "costCap": None, "head": git(repo, "rev-parse", "HEAD"),
        "createdAt": "2026-12-08T09:00:00+00:00", "queueSeq": seq, "status": "queued"}))
    return owner


def test_init_writes_the_config_only_when_missing_and_replays_the_pin(ready):
    state, repo = ready
    first = service.autonomy_init(state, repo)
    assert first["configCommitted"] is False
    assert first["policy"]["mergePolicy"] == "github-protected"
    assert first["policy"]["imageId"] == PINNED_IMAGE
    config = (repo / ".mentat" / "workspace.json").read_bytes()
    commit(repo, "workspace configuration")

    again = service.autonomy_init(state, repo)
    assert again == {**first, "configCommitted": True}
    assert (repo / ".mentat" / "workspace.json").read_bytes() == config

    with pytest.raises(workspace.WorkspaceError, match="merge authority changed") as changed:
        service.autonomy_init(state, repo, "controller-private")
    assert changed.value.code == "conflict"


def test_init_refuses_a_bad_merge_policy_before_anything_is_written(ready):
    state, repo = ready
    with pytest.raises(workspace.WorkspaceError, match="mergePolicy must be") as policy:
        service.autonomy_init(state, repo, "unsafe")
    assert policy.value.code == "invalid_request"
    assert not (repo / ".mentat").exists() and not (state / "autonomy").exists()


def test_a_directory_that_is_not_a_repository_is_invalid_request(ready, tmp_path):
    state, _ = ready
    plain = tmp_path / "plain"
    plain.mkdir()
    calls = (lambda: service.autonomy_init(state, plain),
             lambda: service.autonomy_list(state, plain),
             lambda: service.autonomy_start(state, RID, plain, backend="codex", runner_guard=refused_guard),
             lambda: service.autonomy_status(state, plain, SESSION))
    for call in calls:
        with pytest.raises(workspace.WorkspaceError, match="repo must be a Git repository") as bad:
            call()
        assert bad.value.code == "invalid_request"
    assert not (state / "autonomy").exists() and not (plain / ".mentat").exists()


# Each refusal's code (None for the runner's own refusal) and its message.
REFUSALS = {
    "not initialized": ("invalid_request", "Initialize autonomy for this repository"),
    "config not committed": ("invalid_request", "Commit .mentat/workspace.json first"),
    "dirty tree": ("invalid_request", REFUSED),
    "termination marker": ("invalid_request", "Restart the Runner in Setup, then resume"),
    "seconds over the maximum": ("invalid_request", "seconds must be an integer from 60 to 7200"),
    "responses without a key": ("invalid_request", "Set the OpenAI API key in Setup"),
    "runner not ready": (None, "runner stopped"),
    "codex not ready": (None, "codex missing"),
}


@pytest.mark.parametrize("case", list(REFUSALS))
def test_run_refusals_write_nothing(ready, monkeypatch, case):
    state, repo = ready
    kwargs = {"backend": "codex"}
    if case not in ("not initialized", "config not committed"):
        initialized(state, repo)
    elif case == "config not committed":
        service.autonomy_init(state, repo)
    if case == "dirty tree":
        (repo / "stray.txt").write_text("uncommitted\n")
    if case == "termination marker":
        state_path(repo, state).with_suffix(".termination-unconfirmed").touch()
    if case == "seconds over the maximum":
        kwargs["seconds"] = 7201
    if case == "responses without a key":
        kwargs["backend"] = "responses"
        monkeypatch.setattr(keychain, "status", lambda _item: {"present": False, "source": None, "last4": None})
    if case == "runner not ready":
        def refuse(config):
            raise colima.RunnerError("runner stopped", "start_runner")
        monkeypatch.setattr(worker_docker, "runner_ready", refuse)
    if case == "codex not ready":
        monkeypatch.setattr(service, "codex_status", lambda: {"ready": False, "detail": "codex missing", "next": "install_codex"})

    code, message = REFUSALS[case]
    with pytest.raises(colima.RunnerError if code is None else workspace.WorkspaceError,
                       match=re.escape(message)) as refused:
        service.autonomy_start(state, RID, repo, runner_guard=contextlib.nullcontext, **kwargs)
    if code is not None:
        assert refused.value.code == code
    assert not (state / "autonomy" / "runs" / RID).exists()


def test_resume_refuses_a_surface_scope_before_anything_is_reserved(ready):
    state, repo = ready
    initialized(state, repo)
    with pytest.raises(workspace.WorkspaceError, match="surface scope is inferred on resume") as refused:
        service.autonomy_start(state, RID, repo, session=SESSION, spec_surface="docs/a.md", backend="codex",
                               runner_guard=refused_guard)
    assert refused.value.code == "invalid_request"
    assert not (state / "autonomy" / "runs" / RID).exists()


@pytest.mark.parametrize("surface", ["/abs/path.md", "../escape.md", "docs\\a.md", "x" * 1025])
def test_a_spec_surface_must_be_a_repo_relative_path(ready, surface):
    state, repo = ready
    initialized(state, repo)
    with pytest.raises(workspace.WorkspaceError, match="specSurface must be") as bad:
        service.autonomy_start(state, RID, repo, spec_surface=surface, backend="codex", runner_guard=contextlib.nullcontext)
    assert bad.value.code == "invalid_request"
    assert not (state / "autonomy" / "runs" / RID).exists()


def test_resume_of_an_unknown_or_finished_session_is_refused(ready, tmp_path):
    state, repo = ready
    initialized(state, repo)
    completed = session(state, repo, "completed")
    invalidated = session(state, repo, "invalidated")
    with pytest.raises(workspace.WorkspaceError, match="Session not found") as missing:
        service.autonomy_start(state, RID, repo, session=MISSING, backend="codex", runner_guard=contextlib.nullcontext)
    assert missing.value.code == "not_found"
    for sid, word in ((completed, "completed"), (invalidated, "invalidated")):
        with pytest.raises(workspace.WorkspaceError, match=f"The session is {word}; start a new session") as refused:
            service.autonomy_start(state, RID, repo, session=sid, backend="codex", runner_guard=contextlib.nullcontext)
        assert refused.value.code == "invalid_request"
    assert not (state / "autonomy" / "runs" / RID).exists()


def test_run_starts_a_child_that_completes_and_replays_without_a_second_spawn(ready, tmp_path):
    state, repo = ready
    initialized(state, repo)
    journal = decisions.directory(state) / decisions.JOURNAL
    journal.parent.mkdir(parents=True)
    journal.write_bytes(b'{"sentinel":true}\n')
    before = sha(journal)

    snapshot = service.autonomy_start(state, RID, repo, backend="codex", runner_guard=contextlib.nullcontext,
                                      child=stub(tmp_path))
    assert snapshot["runId"] == RID and snapshot["mode"] == "run" and snapshot["seconds"] == 3600
    done = wait_terminal(state, RID)
    assert (done["status"], done["exitCode"], done["sessionStatus"]) == ("completed", 0, "completed")
    assert done["sessionId"] == SESSION  # the child amends the session it created
    assert [run["runId"] for run in service.autonomy_list(state, repo)["runs"]] == [RID]
    assert service.autonomy_events(state, RID)["done"] is True
    assert "text" in service.autonomy_log(state, RID)

    replay = service.autonomy_start(state, RID, repo, backend="codex", runner_guard=refused_guard, child=stub(tmp_path))
    assert replay["status"] == "completed" and replay["sessionId"] == SESSION
    for other in ({"seconds": 120}, {"session": SESSION}):
        with pytest.raises(workspace.WorkspaceError, match="already used with other settings") as conflict:
            service.autonomy_start(state, RID, repo, backend="codex", runner_guard=refused_guard, **other)
        assert conflict.value.code == "conflict"
    assert sha(journal) == before


def test_resume_reuses_the_session_it_was_given(ready, tmp_path):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo)
    snapshot = service.autonomy_start(state, OTHER, repo, session=sid, backend="codex",
                                      runner_guard=contextlib.nullcontext, child=stub(tmp_path))
    assert snapshot["mode"] == "resume" and snapshot["sessionId"] == sid
    done = wait_terminal(state, OTHER)
    assert (done["status"], done["sessionId"]) == ("completed", sid)


def test_one_active_run_per_repository(ready):
    state, repo = ready
    initialized(state, repo)
    owner = queued(state, repo, OTHER)
    try:
        with pytest.raises(workspace.WorkspaceError, match="already active") as busy:
            service.autonomy_start(state, RID, repo, backend="codex", runner_guard=contextlib.nullcontext)
        assert busy.value.code == "conflict"
        with pytest.raises(workspace.WorkspaceError, match="already active") as init_busy:
            service.autonomy_init(state, repo)
        assert init_busy.value.code == "conflict"
        assert not (state / "autonomy" / "runs" / RID).exists()
    finally:
        os.close(owner)


def test_the_ticket_exists_before_the_spawn_and_is_pruned_when_the_spawn_fails(ready, monkeypatch):
    state, repo = ready
    initialized(state, repo)
    seen = []
    real_spawn = service._spawn

    def spawn(state, path, cwd, owner, child, env_keys):
        seen.append(runqueue.entries())
        real_spawn(state, path, cwd, owner, child, env_keys)

    monkeypatch.setattr(service, "_spawn", spawn)
    snapshot = service.autonomy_start(state, RID, repo, backend="codex", runner_guard=contextlib.nullcontext,
                                      child=["/nonexistent"])
    [[entry]] = seen
    assert (entry["kind"], entry["ref"], entry["position"], entry["running"]) == ("autonomy", RID, 1, False)
    assert snapshot["status"] == "failed" and snapshot["error"] == "The autonomy process could not be started"
    assert evidence.read_json(state / "autonomy" / "runs" / RID / "receipt.json")["queueSeq"] == entry["seq"]
    assert runqueue.entries() == []


def test_the_autonomy_child_gets_the_ssh_agent_and_no_api_keys(ready, tmp_path, monkeypatch):
    state, repo = ready
    initialized(state, repo)
    agent = tmp_path / "agent.sock"
    for key, value in {"SSH_AUTH_SOCK": str(agent), "OPENAI_API_KEY": "sk-test", "CODEX_API_KEY": "sk-codex",
                       "GITHUB_TOKEN": "ghp-test", "GH_TOKEN": "gh-test"}.items():
        monkeypatch.setenv(key, value)
    child, out = environment_dump(tmp_path)
    service.autonomy_start(state, RID, repo, backend="codex", runner_guard=contextlib.nullcontext, child=child)
    deadline = time.monotonic() + 60
    while not out.exists() or not out.read_text():
        assert time.monotonic() < deadline, "timed out waiting for the child"
        time.sleep(0.05)
    env = json.loads(out.read_text())
    assert env["SSH_AUTH_SOCK"] == str(agent) and "PATH" in env
    for key in ("OPENAI_API_KEY", "CODEX_API_KEY", "GITHUB_TOKEN", "GH_TOKEN"):
        assert key not in env


def test_the_autonomy_child_is_spawned_inside_the_runner_guard(ready, tmp_path, monkeypatch):
    state, repo = ready
    initialized(state, repo)
    held, seen = [], []

    @contextlib.contextmanager
    def guard():
        held.append(True)
        try:
            yield
        finally:
            held.pop()

    real_spawn = service._spawn

    def spawn(*args):
        seen.append(bool(held))
        real_spawn(*args)

    monkeypatch.setattr(service, "_spawn", spawn)
    service.autonomy_start(state, RID, repo, backend="codex", runner_guard=guard, child=stub(tmp_path))
    assert seen == [True]
    assert wait_terminal(state, RID)["status"] == "completed"


def test_init_run_and_feedback_never_write_the_decision_journal(ready, tmp_path):
    state, repo = ready
    journal = decisions.directory(state) / decisions.JOURNAL
    journal.parent.mkdir(parents=True)
    journal.write_bytes(b'{"sentinel":true}\n')
    before = sha(journal)
    initialized(state, repo)
    sid = session(state, repo)
    service.autonomy_start(state, RID, repo, backend="codex", runner_guard=contextlib.nullcontext, child=stub(tmp_path))
    wait_terminal(state, RID)
    service.autonomy_feedback(state, repo, sid, "feedback-1", "Check the gate again")
    assert sha(journal) == before


def test_status_and_records_read_the_session_by_its_revision(ready):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo)
    status = service.autonomy_status(state, repo, sid)
    assert status["sessionId"] == sid and status["status"] == "running"
    assert set(status["counts"]) == set(service.RESOURCES) and not any(status["counts"].values())
    assert (status["blockedBy"], status["publications"], status["merges"], status["pendingFeedback"]) == ([], [], [], 0)

    page = service.autonomy_records(state, repo, sid, "claims")
    assert page == {"resource": "claims", "offset": 0, "total": 0, "next": None, "revision": status["revision"],
                    "items": []}
    with pytest.raises(workspace.WorkspaceError, match="The session changed") as changed:
        service.autonomy_records(state, repo, sid, "claims", revision=status["revision"] + 1)
    assert changed.value.code == "conflict"
    with pytest.raises(workspace.WorkspaceError, match="resource must be one of") as bad:
        service.autonomy_records(state, repo, sid, "decisions_extra")
    assert bad.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="Session not found") as missing:
        service.autonomy_status(state, repo, MISSING)
    assert missing.value.code == "not_found"


def test_list_reports_initialization_and_sessions_without_creating_a_store(ready):
    state, repo = ready
    assert service.autonomy_list(state, repo) == {"initialized": False, "configCommitted": False, "policy": None,
                                                  "policyError": None, "runs": [], "sessions": []}
    assert not state_path(repo, state).exists()
    initialized(state, repo)
    sid = session(state, repo)
    listed = service.autonomy_list(state, repo)
    assert listed["policy"]["mergePolicy"] == "github-protected"  # the policy pinned at init
    assert listed["policyError"] is None
    [entry] = listed["sessions"]
    assert entry["sessionId"] == sid and entry["status"] == "running" and entry["createdAt"].endswith("+00:00")


def test_list_reports_an_unsupported_policy_and_still_lists_the_sessions(ready):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo)
    policy_file = service._policy_path(state, repo)
    policy = json.loads(policy_file.read_text())
    policy_file.write_text(json.dumps({**policy, "schema_version": 3}))
    listed = service.autonomy_list(state, repo)
    assert listed["initialized"] is True and listed["policy"] is None
    assert "unsupported local policy" in listed["policyError"]
    assert [entry["sessionId"] for entry in listed["sessions"]] == [sid]
    policy_file.write_text(json.dumps({k: v for k, v in policy.items() if k != "auto_merge"}))
    listed = service.autonomy_list(state, repo)
    assert listed["policy"] is None and listed["policyError"] and len(listed["policyError"]) <= 1000
    assert [entry["sessionId"] for entry in listed["sessions"]] == [sid]


def test_records_page_by_offset_and_keep_each_page_under_the_bound():
    big = "x" * 300_000
    items = [{"id": "a", "statement": big}, {"id": "b", "statement": big}, {"id": "c", "statement": "small"}]
    first = service._page("claims", items, 0, 25, 7)
    assert [item["id"] for item in first["items"]] == ["a"] and first["next"] == 1 and first["total"] == 3
    assert first["revision"] == 7 and len(canonical.json_bytes(first)) <= service.PAGE_BYTES
    second = service._page("claims", items, 1, 25, 7)
    assert [item["id"] for item in second["items"]] == ["b", "c"] and second["next"] is None
    past = service._page("claims", items, 9, 25, 7)
    assert past == {"resource": "claims", "offset": 9, "total": 3, "next": None, "revision": 7, "items": []}


def test_an_item_that_alone_exceeds_the_bound_is_replaced_by_a_marker():
    items = [{"id": "huge", "statement": "x" * 600_000}, {"id": "next"}]
    page = service._page("evidence", items, 0, 25, 1)
    assert page["items"] == [{"id": "huge", "unavailable_fields": ["item"]}, {"id": "next"}]
    assert page["next"] is None


def test_feedback_is_recorded_once_per_request_id_in_the_session_ledger(ready):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo)
    recorded = service.autonomy_feedback(state, repo, sid, "feedback.1", "Check the gate")
    assert recorded["status"] == "recorded" and isinstance(recorded["seq"], int)
    assert service.autonomy_feedback(state, repo, sid, "feedback.1", "Check the gate") == recorded
    store = Store(state_path(repo, state))
    assert [item["payload"] for item in store.pending_feedback(sid)] == [{"message": "Check the gate"}]
    with pytest.raises(workspace.WorkspaceError, match="already used for another message") as conflict:
        service.autonomy_feedback(state, repo, sid, "feedback.1", "Something else")
    assert conflict.value.code == "conflict"


@pytest.mark.parametrize("request_id, message", [
    ("has space", "ok"), ("", "ok"), ("feedback.1", "  "), ("feedback.1", "x" * 8193),
])
def test_feedback_validates_its_request_id_and_message(ready, request_id, message):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo)
    with pytest.raises(workspace.WorkspaceError) as bad:
        service.autonomy_feedback(state, repo, sid, request_id, message)
    assert bad.value.code == "invalid_request"


def test_a_replay_of_feedback_returns_its_seq_after_the_session_completes(ready):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo)
    recorded = service.autonomy_feedback(state, repo, sid, "feedback.1", "Check the gate")
    Store(state_path(repo, state)).session_status(sid, "completed")
    assert service.autonomy_feedback(state, repo, sid, "feedback.1", "Check the gate") == recorded
    with pytest.raises(workspace.WorkspaceError, match="The session is completed") as refused:
        service.autonomy_feedback(state, repo, sid, "feedback.2", "Too late")
    assert refused.value.code == "invalid_request"


def test_feedback_is_refused_for_a_completed_session(ready):
    state, repo = ready
    initialized(state, repo)
    sid = session(state, repo, "completed")
    with pytest.raises(workspace.WorkspaceError, match="The session is completed") as refused:
        service.autonomy_feedback(state, repo, sid, "feedback.1", "Too late")
    assert refused.value.code == "invalid_request"


def test_get_events_log_and_cancel_of_an_unknown_run_are_not_found(ready):
    state, repo = ready
    for call in (service.autonomy_get, service.autonomy_cancel, service.autonomy_events, service.autonomy_log):
        with pytest.raises(workspace.WorkspaceError, match="Run not found") as missing:
            call(state, OTHER)
        assert missing.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError) as bad:
        service.autonomy_get(state, "not-a-run")
    assert bad.value.code == "invalid_request"
