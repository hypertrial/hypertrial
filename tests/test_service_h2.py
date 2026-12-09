"""The H2 service: the audit backend and cost cap, the queue ticket, the Keychain preflight, the audit log, the queue list and
the API key wrappers.

It builds on the S1 scope fixtures and the audit child stub. No model, Docker or Codex runs here. HOME is temporary (the
autouse fixture of test_service_s1), so the per-user queue is private to each test.
"""

import contextlib
import fcntl
import os
import subprocess

import pytest
from test_service_s1 import AID, UNKNOWN_WID, approved, child, fakes, start, wait_terminal  # noqa: F401

from mentat import evidence, keychain, runqueue, scope, service, workspace

KEY = "sk-abcdefghijklmnopqrst0001"


@pytest.mark.parametrize("backend, cost_cap, message", [
    ("nope", None, "backend must be claude, codex or responses"),
    ("codex", 1.0, "costCap is only for the claude and responses backends"),
    ("responses", 0.25, "costCap must be from 0.50 to 50 dollars"),
    ("responses", 51, "costCap must be from 0.50 to 50 dollars"),
    ("responses", True, "costCap must be from 0.50 to 50 dollars"),
])
def test_backend_and_cost_cap_are_refused_before_anything_is_written(tmp_path, backend, cost_cap, message):
    state = tmp_path / "state"
    with pytest.raises(workspace.WorkspaceError, match=message) as refused:
        service.audit_start(state, AID, UNKNOWN_WID, backend=backend, cost_cap=cost_cap,
                            runner_guard=contextlib.nullcontext)
    assert refused.value.code == "invalid_request"
    assert not state.exists()


def test_responses_preflight_needs_the_key_and_does_not_ask_codex(tmp_path, monkeypatch):
    state, wid, _, _ = approved(tmp_path)
    monkeypatch.setattr(service, "codex_status", lambda: pytest.fail("codex is not checked for responses"))
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": False, "source": None, "last4": None})
    with pytest.raises(workspace.WorkspaceError, match="Set the OpenAI API key in Setup") as missing:
        service.audit_start(state, AID, wid, backend="responses", runner_guard=contextlib.nullcontext)
    assert missing.value.code == "invalid_request"
    assert not (state / "audits").exists()

    monkeypatch.setattr(keychain, "status", lambda _item: {"present": False, "source": None, "last4": None,
                                                         "error": "unlock your login keychain"})
    with pytest.raises(workspace.WorkspaceError, match="unlock") as locked:
        service.audit_start(state, AID, wid, backend="responses", runner_guard=contextlib.nullcontext)
    assert locked.value.code == "internal"


def test_responses_stores_the_cap_and_a_replay_must_match_backend_and_cap(tmp_path, monkeypatch):
    state, wid, _, _ = approved(tmp_path)
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": True, "source": "keychain", "last4": "0001"})
    scope_digest = scope.approval_subject(state, wid)["scopeDigest"]
    service.audit_start(state, AID, wid, backend="responses", runner_guard=contextlib.nullcontext,
                        child=child(tmp_path, scope_digest))
    done = wait_terminal(state, AID)
    assert done["status"] == "completed" and done["backend"] == "responses" and done["costCap"] == 2.0

    # An omitted cap is stored as 2.00, so repeating it, or sending 2, replays the same audit.
    for cap in (None, 2):
        replay = service.audit_start(state, AID, wid, backend="responses", cost_cap=cap,
                                     runner_guard=contextlib.nullcontext)
        assert replay["auditId"] == AID
    with pytest.raises(workspace.WorkspaceError, match="already used") as other_cap:
        service.audit_start(state, AID, wid, backend="responses", cost_cap=1, runner_guard=contextlib.nullcontext)
    assert other_cap.value.code == "conflict"
    with pytest.raises(workspace.WorkspaceError, match="already used") as other_backend:
        service.audit_start(state, AID, wid, backend="codex", runner_guard=contextlib.nullcontext)
    assert other_backend.value.code == "conflict"


def test_the_ticket_exists_before_the_spawn_and_is_pruned_when_the_spawn_fails(tmp_path, monkeypatch):
    state, wid, _, _ = approved(tmp_path)
    seen = []
    real_spawn = service._spawn

    def spawn(state, aid, copy, owner, argv, env_keys):
        seen.append(runqueue.entries())
        real_spawn(state, aid, copy, owner, argv, env_keys)

    monkeypatch.setattr(service, "_spawn", spawn)
    service.audit_start(state, AID, wid, backend="codex", runner_guard=contextlib.nullcontext,
                        child=["/nonexistent"])

    [[entry]] = seen
    assert (entry["kind"], entry["ref"], entry["position"], entry["running"]) == ("audit", AID, 1, False)
    receipt = evidence.read_json(state / "audits" / AID / "receipt.json")
    assert receipt["status"] == "failed" and receipt["queueSeq"] == entry["seq"]
    assert runqueue.entries() == []


def test_queue_list_shows_this_states_tickets_and_only_the_kind_of_others(tmp_path):
    state, other = (tmp_path / name for name in ("state", "other"))
    state.mkdir()
    other.mkdir()
    runqueue.enqueue("audit", AID, state.resolve(), "/copy", None)
    runqueue.enqueue("verification", "verify-2", other.resolve(), "/repo", None)

    entries = service.queue_list(state)["entries"]
    assert [(e["position"], e["kind"], e["local"], e["running"]) for e in entries] == [
        (1, "audit", True, False), (2, "verification", False, False)]
    assert entries[0]["ref"] == AID and entries[0]["label"] == "/copy" and "createdAt" in entries[0]
    assert set(entries[1]) == {"position", "kind", "running", "local"}


def test_ensure_queue_empty_refuses_while_a_ticket_is_live(tmp_path):
    state = tmp_path / "state"
    owner = tmp_path / "owner.lock"
    fd = os.open(owner, os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(fd, fcntl.LOCK_EX)
    runqueue.enqueue("audit", AID, state.resolve(), "/copy", owner)

    with pytest.raises(workspace.WorkspaceError, match="runner queue is not empty") as busy:
        service.ensure_queue_empty()
    assert busy.value.code == "conflict"
    os.close(fd)  # the owner is gone, so the ticket is dead and the queue is empty again
    service.ensure_queue_empty()


def test_audit_log_is_the_run_log(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    page = service.audit_log(state, AID, 0, 65536)
    assert page["done"] and page["size"] == page["next"] and "phase finished" in page["text"]
    assert service.audit_log(state, AID)["text"] == page["text"]


def test_api_key_wrappers_return_only_the_status_and_keep_the_key_off_argv(monkeypatch):
    stored = {}

    def security(args, stdin=None):
        assert KEY not in args
        if stdin and stdin.startswith("add-generic-password"):
            stored["key"] = stdin.split(" -w ")[1].strip()
        if stdin and stdin.startswith("delete-generic-password"):
            stored.pop("key", None)
        if args[:1] == ["find-generic-password"]:
            code, out = (0, stored["key"] + "\n") if "key" in stored else (44, "")
            return subprocess.CompletedProcess(args, code, out, "")
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(keychain, "_run", security)
    assert service.secret_status("openai") == {"set": False, "last4": None}
    assert service.set_secret("openai", KEY) == {"set": True, "last4": "0001"}
    assert service.secret_status("openai") == {"set": True, "last4": "0001"}
    assert service.clear_secret("openai") == {"set": False, "last4": None}
    assert service.secret_status("openai") == {"set": False, "last4": None}

    with pytest.raises(workspace.WorkspaceError, match="The key must be sk-") as bad:
        service.set_secret("openai", "sk-short")
    assert bad.value.code == "invalid_request" and "sk-short" not in str(bad.value)

    monkeypatch.setattr(keychain, "_run", lambda args, stdin=None: subprocess.CompletedProcess(args, 1, "", ""))
    with pytest.raises(workspace.WorkspaceError) as failed:
        service.set_secret("openai", KEY)
    assert failed.value.code == "internal" and KEY not in str(failed.value)
    with pytest.raises(workspace.WorkspaceError) as cleared:
        service.clear_secret("openai")
    assert cleared.value.code == "internal"
