"""The H2 bridge: strict params for the new methods, the API key over the wire, the queue methods and guard, the verification
queue position, the notify fix, and the AuditWatcher pushes.

No model, Docker or Codex runs here. HOME is temporary for each test, so the per-user queue is private to it. The Keychain
is a fake security binary. The S1 helpers and fixtures come from test_bridge_s1.
"""

import fcntl
import json
import sys
import threading
from pathlib import Path

import pytest
import test_bridge_s1 as s1
from test_bridge_s1 import AID, create_workspace, refused, running, wait_until

from mentat import audit_run, colima, keychain, runqueue, service
from mentat import bridge as bridge_module
from mentat.bridge import AuditWatcher, Bridge

QUEUE_BUSY = "The runner queue is not empty; wait for queued work to finish before changing the runner"
KEY = "sk-abcdefghijklmnopqrst0001"
REAL_STATUS = keychain.status  # captured before the S1 fakes replace it
# The S1 fixtures, bound here so that pytest finds them in this module.
api, fakes, home, repo, state = s1.api, s1.fakes, s1.home, s1.repo, s1.state


@pytest.fixture
def quiet(monkeypatch):
    """system.status without the real Colima or Codex."""
    monkeypatch.setattr(colima, "status", lambda: {"state": "missing", "detail": "x", "next": "start_runner"})
    monkeypatch.setattr(bridge_module, "codex_status", lambda: {"ready": False, "next": "install_codex"})
    monkeypatch.setattr(bridge_module, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})


@pytest.fixture
def fake_security(tmp_path, monkeypatch):
    """A stand-in for /usr/bin/security that keeps the key in one file. It reads -i commands from stdin, as the real one."""
    store = tmp_path / "keychain-item"
    script = tmp_path / "security.py"
    script.write_text(f'''import os, sys
store = {str(store)!r}
args = sys.argv[1:]
if args[:1] == ["-i"]:
    for line in sys.stdin.read().splitlines():
        words = line.split()
        if words[:1] == ["add-generic-password"]:
            open(store, "w").write(words[words.index("-w") + 1])
        elif words[:1] == ["delete-generic-password"]:
            if not os.path.exists(store):
                sys.exit(44)
            os.remove(store)
    sys.exit(0)
if args[:1] == ["find-generic-password"]:
    if not os.path.exists(store):
        sys.exit(44)
    sys.stdout.write(open(store).read() + "\\n")
    sys.exit(0)
sys.exit(1)
''')
    wrapper = tmp_path / "security"
    wrapper.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" "$@"\n')
    wrapper.chmod(0o755)
    monkeypatch.setattr(keychain, "status", REAL_STATUS)
    monkeypatch.setattr(keychain, "SECURITY", str(wrapper))
    return store


def ticket(tmp_path, state, kind="audit", ref=AID, label="/copy"):
    """A live queue ticket for state, held until the returned file is closed."""
    owner_path = tmp_path / f"owner-{ref}.lock"
    owner = owner_path.open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    runqueue.enqueue(kind, ref, Path(state).resolve(), label, owner_path)
    return owner


@pytest.mark.parametrize("method, params", [
    ("audit.log", {"auditId": AID, "limit": 1, "seconds": 60}),
    ("queue.list", {"state": "/x"}),
    ("settings.setApiKey", {"key": KEY, "requestId": "x"}),
    ("settings.clearApiKey", {"key": KEY}),
    ("system.status", {"verbose": True}),
    ("audit.start", {"auditId": AID, "workspaceId": "x", "backend": "codex", "cost_cap": 2}),
])
def test_new_and_amended_methods_refuse_unknown_keys(state, method, params):
    assert refused(state, method, params) == {"code": "invalid_request", "message": "Unexpected method parameters"}


def test_audit_start_needs_a_backend_and_codex_refuses_a_cost_cap(state, repo, api):
    wid = create_workspace(api, repo)
    assert refused(state, "audit.start", {"auditId": AID, "workspaceId": wid})["code"] == "invalid_request"
    refusal = refused(state, "audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex", "costCap": 2})
    assert refusal == {"code": "invalid_request", "message": "costCap is only for the claude and responses backends"}
    assert not (state / "audits" / AID).exists()


def test_audit_log_is_not_found_before_the_audit_exists(state):
    assert refused(state, "audit.log", {"auditId": AID}) == {"code": "not_found", "message": "Audit not found"}


def test_api_key_is_set_reported_and_cleared_without_being_echoed(state, quiet, fake_security):
    bridge = Bridge(state)
    assert bridge.call("settings.setApiKey", {"key": KEY}) == {"set": True, "last4": "0001"}
    assert fake_security.read_text() == KEY
    assert bridge.call("system.status", {})["apiKey"] == {"set": True, "last4": "0001"}

    bad = refused(state, "settings.setApiKey", {"key": "sk-short"})
    assert bad == {"code": "invalid_request",
                   "message": "The key must be sk- followed by 20 to 200 letters, digits, - or _"}
    assert "sk-short" not in json.dumps(bad)

    assert bridge.call("settings.clearApiKey", {}) == {"set": False, "last4": None}
    assert bridge.call("settings.clearApiKey", {}) == {"set": False, "last4": None}
    assert bridge.call("system.status", {})["apiKey"] == {"set": False, "last4": None}


def test_a_keychain_failure_is_internal_and_reports_the_key_unset_with_its_error(state, quiet, fake_security, monkeypatch):
    monkeypatch.setattr(keychain, "SECURITY", "/nonexistent/security")
    assert refused(state, "settings.setApiKey", {"key": KEY})["code"] == "internal"
    assert refused(state, "settings.clearApiKey", {})["code"] == "internal"
    assert Bridge(state).call("system.status", {})["apiKey"] == {
        "set": False, "last4": None, "error": "macOS Keychain access failed (FileNotFoundError)"}


def test_watcher_skips_a_bad_audit_receipt_and_still_pushes_the_others(state, monkeypatch):
    bad, good = "b" * 32, AID
    audit = {"auditId": good, "workspaceId": "w", "status": "running", "progressBytes": 0, "logBytes": 0}

    def status(state, aid):
        if aid == bad:
            raise ValueError("receipt is unreadable")
        return dict(audit)

    monkeypatch.setattr(audit_run, "active", lambda state: [bad, good])
    monkeypatch.setattr(audit_run, "status", status)
    monkeypatch.setattr(service, "queue_list", lambda state: {"entries": []})
    pushed = []
    watcher = AuditWatcher(Bridge(state), pushed.append)
    watcher.tick()
    assert pushed == [{"method": "audit.updated", "params": audit}]
    monkeypatch.setattr(service, "queue_list", lambda state: (_ for _ in ()).throw(OSError("queue unreadable")))
    watcher.tick()  # a failing section does not raise out of the tick


def test_system_status_reads_the_keychain_once_and_settings_keep_it_current(state, quiet, fake_security, monkeypatch):
    reads = []
    real_status = keychain.status
    monkeypatch.setattr(keychain, "status", lambda item: (item is keychain.OPENAI and reads.append(1)) or real_status(item))
    bridge = Bridge(state)
    assert bridge.call("system.status", {})["apiKey"] == {"set": False, "last4": None}
    assert bridge.call("settings.setApiKey", {"key": KEY}) == {"set": True, "last4": "0001"}
    assert bridge.call("system.status", {})["apiKey"] == {"set": True, "last4": "0001"}
    assert bridge.call("settings.clearApiKey", {}) == {"set": False, "last4": None}
    assert bridge.call("system.status", {})["apiKey"] == {"set": False, "last4": None}
    assert len(reads) == 1


def test_queue_list_marks_this_state_local_and_hides_a_foreign_ticket(state, quiet, tmp_path):
    local = ticket(tmp_path, state, ref=AID, label="/copy")
    foreign = ticket(tmp_path, tmp_path / "other", kind="autonomy", ref="verify-9", label="/elsewhere")
    try:
        here, there = Bridge(state).call("queue.list", {})["entries"]
        assert set(here) == {"position", "kind", "ref", "label", "local", "running", "createdAt"}
        assert here["position"] == 1 and here["local"] is True and here["ref"] == AID and here["running"] is False
        assert there == {"position": 2, "kind": "autonomy", "running": False, "local": False}
        assert Bridge(state).call("system.status", {})["queue"] == {"length": 2}
    finally:
        local.close()
        foreign.close()
    assert Bridge(state).call("queue.list", {}) == {"entries": []}


def test_a_verification_cancelled_before_its_turn_settles_as_canceled(state, repo, tmp_path):
    blocker = ticket(tmp_path, state, ref=AID)
    bridge = Bridge(state)
    directory = bridge.state_directory() / "bridge-operations" / "verify-1"
    directory.mkdir(parents=True)
    (directory / "cancel").touch()
    owner = (directory / "owner.lock").open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    state_text = str(Path(state).resolve())
    scope = {"kind": "verification", "state": state_text, "repo": str(repo), "base": "a" * 40, "revision": "b" * 40}
    seq = runqueue.enqueue("verification", "verify-1", Path(state).resolve(), str(repo), directory / "owner.lock")
    receipt = {"operationId": "verify-1", "kind": "verification", "scope": scope, "status": "running", "queueSeq": seq}
    (directory / "receipt.json").write_text(json.dumps(receipt))
    gate = threading.Event()
    gate.set()
    bridge.notification_gates[(state_text, "verify-1")] = gate
    try:
        bridge.operation_run(directory, receipt, None, owner)
    finally:
        blocker.close()
    assert json.loads((directory / "receipt.json").read_text())["status"] == "canceled"


def test_a_verification_waiting_behind_the_queue_reports_its_position(state, repo, tmp_path):
    blocker = ticket(tmp_path, state, ref=AID)
    owner = running(state, "verify-1", {"kind": "verification", "repo": str(repo), "base": "a" * 40})
    receipt_path = Bridge(state).state_directory() / "bridge-operations" / "verify-1" / "receipt.json"
    receipt = json.loads(receipt_path.read_text())
    receipt["queueSeq"] = runqueue.enqueue("verification", "verify-1", Path(state).resolve(), str(repo),
                                           receipt_path.parent / "owner.lock")
    receipt_path.write_text(json.dumps(receipt))
    try:
        snapshot = Bridge(state).call("operation.get", {"operationId": "verify-1"})
        assert snapshot["status"] == "running" and snapshot["queuePosition"] == 2
        blocker.close()
        assert Bridge(state).call("operation.get", {"operationId": "verify-1"})["queuePosition"] == 1
        # Once its turn starts, the ticket is running and the snapshot carries no position.
        with runqueue.turn(receipt["queueSeq"], cancelled=lambda: False):
            assert "queuePosition" not in Bridge(state).call("operation.get", {"operationId": "verify-1"})
    finally:
        owner.close()


def test_a_failed_snapshot_still_notifies_the_operation_as_failed(state, monkeypatch):
    monkeypatch.setattr(colima, "start", lambda **kwargs: {"state": "running"})
    notes = []
    bridge = Bridge(state, notify=notes.append)

    def broken(params):
        raise ValueError("snapshot broke")

    bridge.operation_get = broken
    try:
        assert bridge.call("runner.start", {"operationId": "start-9"}) == {"operationId": "start-9"}
        wait_until(lambda: notes)
        assert notes == [{"operationId": "start-9", "kind": "runner.start", "status": "failed",
                          "error": "snapshot broke"}]
    finally:
        bridge.close()


@pytest.mark.parametrize("build_params", [
    lambda repo: ("runner.start", {"operationId": "start-1"}),
    lambda repo: ("runner.stop", {}),
    lambda repo: ("runner.image.build", {"operationId": "build-1", "repo": str(repo)}),
    lambda repo: ("workspace.create", {"operationId": "ws-1", "repo": str(repo), "template": "rust"}),
])
def test_a_live_ticket_refuses_runner_changes_with_no_operation_named(state, repo, tmp_path, build_params,
                                                                     monkeypatch):
    monkeypatch.setattr(colima, "stop", lambda: pytest.fail("the runner was changed"))
    method, params = build_params(repo)
    held = ticket(tmp_path, state)
    try:
        assert refused(state, method, params) == {"code": "conflict", "message": QUEUE_BUSY}
    finally:
        held.close()


def test_watcher_pushes_each_active_audit_on_its_first_tick_then_only_changes(state, monkeypatch):
    audits, queue = {}, {"entries": []}
    monkeypatch.setattr(service, "queue_list", lambda state: {"entries": list(queue["entries"])})
    monkeypatch.setattr(audit_run, "active", lambda state: [aid for aid, s in audits.items()
                                                          if s["status"] in ("queued", "running")])
    monkeypatch.setattr(audit_run, "status", lambda state, aid: dict(audits[aid]))
    pushed = []
    bridge = Bridge(state)
    watcher = AuditWatcher(bridge, pushed.append)

    def tick():
        pushed.clear()
        watcher.tick()
        return list(pushed)

    audit = {"auditId": AID, "workspaceId": "w", "status": "running", "progressBytes": 0, "logBytes": 0}
    audits[AID] = audit
    queue["entries"] = [{"position": 1, "kind": "audit", "ref": AID, "label": "/c", "local": True,
                         "running": True, "createdAt": "t"}]
    assert tick() == [{"method": "audit.updated", "params": audit}, {"method": "queue.updated", "params": queue}]
    assert tick() == []  # nothing changed
    audit["progressBytes"] = 10
    assert tick() == [{"method": "audit.updated", "params": {**audit, "progressBytes": 10}}]
    audit["status"], queue["entries"] = "completed", []
    assert tick() == [{"method": "audit.updated", "params": {**audit, "status": "completed"}},
                      {"method": "queue.updated", "params": {"entries": []}}]
    assert tick() == []  # a terminal audit is no longer active, so it is not looked at again
    bridge.close()
