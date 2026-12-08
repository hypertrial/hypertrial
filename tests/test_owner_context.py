import hashlib
import json
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_autonomy_audit import AuditAgent, NoRemote, _audit_session

from mentat import autonomy_audit, source_verify
from mentat.autonomy import Coordinator
from mentat.autonomy_state import Store

FEEDBACK = "Map src/engine.rs to this rule's requirement."
OWNER_LINE = ("SOURCE_CONTEXT_JSON.audit_scope.obligations[].owner_feedback is the repository owner's feedback "
              "on the previous run of this audit for that rule; address it within the approved scope. "
              "It does not change approved statements.")
KINDS = ["generate_spec", "review_spec", "review_verification", "review_final",
         autonomy_audit.PREPARE, autonomy_audit.REVIEW, autonomy_audit.REPRODUCE, autonomy_audit.CONFIRM]


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def _obligation(obligation_id):
    return SimpleNamespace(id=obligation_id, source="boarding.py", requirement_id=f"REQ-{obligation_id}",
                           statement=f"{obligation_id} holds.", components=("core",), dependencies=(),
                           assumptions=(), checks=(("true",),))


def _scope():
    return SimpleNamespace(paths=("boarding.py",), batches=(("boarding.py",),),
                           components=(SimpleNamespace(id="core", paths=("boarding.py",)),),
                           digest="scope", plan_digest="plan", notes_path=None,
                           obligations=(_obligation("XCHG-005"), _obligation("XCHG-006")))


def _repo(tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.com")
    (repo / "boarding.py").write_text("def released(count):\n    return count >= 1\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "source")
    return repo, git(repo, "rev-parse", "HEAD")


def _coordinator(tmp_path, owner_feedback=None):
    repo, revision = _repo(tmp_path)
    trial = {"base": revision, "request_id": "owner", "repair_paths": ()}
    coordinator = Coordinator(repo, Store(tmp_path / "state.db"), object(), object(), object(),
                              local_trial=trial, audit_scope=_scope(), owner_feedback=owner_feedback)
    # Verification reviews need a live session's composition and the trusted verifier identity; stubs build the prompt.
    coordinator._review_composition = lambda _revision: {"checkpoint": None}
    coordinator.config = {"source_checks": []}
    coordinator.tool_identity ={"frontend_sha256": hashlib.sha256(Path(source_verify.__file__).read_bytes()).hexdigest()}
    return coordinator, revision


def _sent(coordinator, revision, kind):
    """The prompt the dispatcher sends: the task prompt plus the source context."""
    job = {"id": kind, "loop": "scl", "attempt": 1, "payload": {"kind": kind}}
    context = coordinator._source_context(revision, job)[0]
    return coordinator._prompt(job, {"head": revision, "base": revision}) + context, context


@pytest.mark.parametrize("kind", KINDS)
def test_feedback_reaches_every_agent_prompt_on_its_obligation(tmp_path, kind):
    coordinator, revision = _coordinator(tmp_path, {"XCHG-005": (FEEDBACK,)})
    prompt, context = _sent(coordinator, revision, kind)
    assert FEEDBACK in prompt
    assert OWNER_LINE in prompt
    obligations = {item["id"]: item for item in
                   json.loads(context.split("SOURCE_CONTEXT_JSON:\n", 1)[1])["audit_scope"]["obligations"]}
    assert obligations["XCHG-005"]["owner_feedback"] == [FEEDBACK]
    assert "owner_feedback" not in obligations["XCHG-006"]


def test_context_without_feedback_has_no_owner_field(tmp_path):
    coordinator, revision = _coordinator(tmp_path)
    prompt, context = _sent(coordinator, revision, "generate_spec")
    assert "owner_feedback" not in context
    assert OWNER_LINE not in prompt


@pytest.mark.parametrize("feedback", [{"XCHG-404": (FEEDBACK,)}, {"XCHG-005": ("",)}, {"XCHG-005": ("x" * 2001,)}])
def test_feedback_must_name_an_obligation_and_be_bounded(tmp_path, feedback):
    with pytest.raises(ValueError):
        _coordinator(tmp_path, feedback)


def test_feedback_requires_an_audit_scope(tmp_path):
    repo, revision = _repo(tmp_path)
    trial = {"base": revision, "request_id": "owner", "repair_paths": ()}
    with pytest.raises(ValueError, match="Audit scope"):
        Coordinator(repo, Store(tmp_path / "state.db"), object(), object(), object(),
                    local_trial=trial, owner_feedback={"XCHG-005": (FEEDBACK,)})


def test_run_records_owner_context_event(tmp_path, monkeypatch):
    agent = AuditAgent("accept")
    repo, base, store, _, worker = _audit_session(tmp_path, monkeypatch, agent)
    identity = {"base": base, "request_id": "audit", "repair_paths": ()}
    coordinator = Coordinator(repo, store, agent, worker, NoRemote(), local_trial=identity,
                              audit_scope=_scope(), owner_feedback={"XCHG-005": (FEEDBACK,)})
    coordinator.stop.set()  # the session starts and records its events; no job runs
    coordinator.run()
    events = [event["payload"] for event in store.snapshot(coordinator.session_id)["events"]
              if event["kind"] == "owner_context"]
    assert events == [{"feedback": {"XCHG-005": [FEEDBACK]}}]
