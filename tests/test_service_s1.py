"""The S1 service: scope.approval and rule.decision, the workspace, scope and audit wrappers, and audit.start.

No model, Docker or Codex runs here. The image build is faked and the runner and Codex preflights are patched. The
audit child is a generated script that runs audit_child_stub.py with this scope's composition digest, so the scope
check the child makes is the real one.
"""

import contextlib
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

from mentat import (
    audit_run,
    colima,
    decision_store,
    evidence,
    image,
    scope,
    service,
    worker_docker,
    workspace,
)
from mentat.canonical import digest, json_bytes
from mentat.decisions import APPROVAL, RULE_DECISION, SCOPE_APPROVAL, DecisionError

AID = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"
OTHER = "0123456789abcdef0123456789abcdef"
UNKNOWN_WID = "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7"
ACTOR = "cli_tty"
NOTES = "openspec/specs/exchange/spec.md"
RULES = {
    "XCHG-001": "Matching follows the venue's price and sequence priority.",
    "XCHG-002": "Cancels remove only resting orders.",
}
CONTRACT = "# Exchange contract\n\n" + "".join(f"| {rule} | {text} |\n" for rule, text in RULES.items())
PLAN = [["sh", "scripts/run-suite.sh", "x001"], ["sh", "scripts/run-suite.sh", "x002"]]
SUMMARY = "Exchange coverage audit"
IMAGE = "sha256:" + "a" * 64
TARGET = {"auditId": AID, "obligationId": "XCHG-002"}


def git(repo, *args):
    identity = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"]
    return subprocess.run(["git", "-C", str(repo), *identity, *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def manifest() -> dict:
    return {
        "version": 1,
        "notes_path": NOTES,
        "components": [
            {"id": "engine", "paths": ["src/engine.rs"]},
            {"id": "book", "paths": ["src/book.rs"]},
            {"id": "contract", "paths": ["docs/contract.md"]},
        ],
        "obligations": [
            {"id": "XCHG-001", "statement": RULES["XCHG-001"], "source": "docs/contract.md",
             "components": ["engine"], "depends_on": [], "assumptions": [], "checks": [PLAN[0]]},
            {"id": "XCHG-002", "statement": RULES["XCHG-002"], "source": "docs/contract.md",
             "components": ["book"], "depends_on": [], "assumptions": [], "checks": [PLAN[1]]},
        ],
    }


@pytest.fixture(autouse=True)
def fakes(monkeypatch, tmp_path):
    """Fake the image build, and make the runner and Codex preflights pass. Tests that refuse patch them again.
    HOME is temporary, so the per-user runner queue is private to each test."""
    def fake_build(repo, rev):
        return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}

    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setattr(image, "build", fake_build)
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(service, "codex_status", lambda: {"ready": True, "detail": "ready", "next": "none"})
    monkeypatch.setattr(service, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})


def source_repo(path: Path) -> Path:
    path.mkdir()
    git(path, "init", "-q", "-b", "main")
    (path / "src").mkdir()
    (path / "src" / "engine.rs").write_text("fn engine() {}\n")
    (path / "src" / "book.rs").write_text("fn book() {}\n")
    (path / "docs").mkdir()
    (path / "docs" / "contract.md").write_text(CONTRACT)
    git(path, "add", "-A")
    git(path, "commit", "-qm", "exchange")
    return path


class PassingWorker:
    """Every check exits 0 at the revision asked for, so each obligation is predicted to pass."""

    def __init__(self, stdout: str = "ok\n"):
        self.stdout = stdout

    def run(self, repo, rev, argv, *, timeout_seconds):
        return {"status": "succeeded", "returncode": 0, "stdout": self.stdout, "stderr": "",
                "revision": rev, "tools": {"runner": "fake"}}


def dry_run(state: Path, wid: str) -> dict:
    """Run the dry run for the saved scope, so Gate A can be prepared."""
    return service.scope_dry_run(state, wid, "dry-run", worker=PassingWorker())


def saved(tmp_path: Path) -> tuple[Path, str, Path]:
    """A workspace whose scope is saved and committed at HEAD, not yet approved."""
    state = tmp_path / "state"
    wid = workspace.create(state, source_repo(tmp_path / "src"), "rust")["workspaceId"]
    copy = Path(workspace.get(state, wid)["copy"])
    form = {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": []}
    assert scope.save(state, wid, form)["status"] == "saved"
    return state, wid, copy


def approve(state: Path, wid: str, request_id: str = "gate-a") -> dict:
    dry_run(state, wid)
    review = service.prepare(state, None, SCOPE_APPROVAL, request_id=request_id, target={"workspaceId": wid})
    return service.commit(state, review["token"], request_id, actor=ACTOR)["entry"]


def approved(tmp_path: Path) -> tuple[Path, str, Path, dict]:
    state, wid, copy = saved(tmp_path)
    return state, wid, copy, approve(state, wid)


def child(tmp_path: Path, scope_digest: str, mode: str = "complete") -> list[str]:
    """The audit child: audit_child_stub's run, with the composition digest of this scope."""
    script = tmp_path / f"child-{mode}.py"
    script.write_text(
        f"import os, sys\nos.environ['MENTAT_STUB_MODE'] = {mode!r}\n"
        f"sys.path.insert(0, {str(Path(__file__).parent)!r})\n"
        "import audit_child_stub as stub\n"
        "from mentat import audit_run, local_command\n"
        f"stub.SCOPE_DIGEST = {scope_digest!r}\n"
        "local_command.run = stub._run\n"
        "sys.exit(audit_run.main())\n"
    )
    return [sys.executable, "-I", str(script)]


def start(state: Path, wid: str, aid: str, tmp_path: Path, mode: str = "complete") -> dict:
    scope_digest = scope.approval_subject(state, wid)["scopeDigest"]
    return service.audit_start(state, aid, wid, backend="codex", runner_guard=contextlib.nullcontext,
                               child=child(tmp_path, scope_digest, mode))


def wait_terminal(state: Path, aid: str, timeout: float = 60) -> dict:
    deadline = time.monotonic() + timeout
    while True:
        snapshot = audit_run.get(state, aid)
        if snapshot["status"] in audit_run.TERMINAL:
            return snapshot
        assert time.monotonic() < deadline, "timed out waiting for the audit"
        time.sleep(0.05)


def tree(root: Path) -> list[str]:
    return sorted(str(path.relative_to(root)) for path in root.rglob("*"))


@pytest.fixture
def completed(tmp_path):
    state, wid, copy, _ = approved(tmp_path)
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    return state, wid, copy


def test_scope_approval_prepare_and_commit(tmp_path):
    state, wid, _ = saved(tmp_path)
    dry_run(state, wid)

    review = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})

    assert review["choice"] == "approve" and review["files"] == []
    assert [item["path"] for item in review["artifacts"]] == [
        "audit-scope.json", ".mentat/fas.json", ".mentat/workspace.json", NOTES, "dry-run.json"]
    assert review["subject"] == scope.approval_subject(state, wid)
    assert review["subjectDigest"] == digest(json_bytes(review["subject"]))
    stored = service.commit(state, review["token"], "gate-a", actor=ACTOR)["entry"]
    assert stored["kind"] == SCOPE_APPROVAL and stored["subjectDigest"] == review["subjectDigest"]
    assert "reason" not in stored
    assert service.get(state, "gate-a") == {"entry": stored}
    assert service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid}) == {
        "entry": stored}


def test_scope_is_approved_once_per_subject(tmp_path):
    state, wid, _ = saved(tmp_path)
    dry_run(state, wid)
    first = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})
    second = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-b", target={"workspaceId": wid})
    service.commit(state, first["token"], "gate-a", actor=ACTOR)

    with pytest.raises(DecisionError, match="Scope is already approved") as error:
        service.commit(state, second["token"], "gate-b", actor=ACTOR)
    assert error.value.code == "conflict"
    with pytest.raises(DecisionError, match="Scope is already approved"):
        service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-c", target={"workspaceId": wid})


def test_scope_approval_is_stale_after_the_copy_moves(tmp_path):
    state, wid, copy = saved(tmp_path)
    dry_run(state, wid)
    review = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})
    git(copy, "commit", "--allow-empty", "-qm", "Move HEAD")

    with pytest.raises(DecisionError) as error:
        service.commit(state, review["token"], "gate-a", actor=ACTOR)
    assert error.value.code == "stale"


@pytest.mark.parametrize("action, reason, match", [
    ("suggest", None, "Invalid rule decision reason"),
    ("suggest", "   ", "Invalid rule decision reason"),
    ("approve", "x" * 2001, "Invalid rule decision reason"),
    ("reject", None, "Invalid rule decision action"),
])
def test_rule_reason_and_action_rules(tmp_path, action, reason, match):
    state, _, _ = saved(tmp_path)  # refused before the audit is looked up, so no audit is needed
    with pytest.raises(ValueError, match=match):
        service.prepare(state, None, RULE_DECISION, request_id="gate-b", action=action, reason=reason, target=TARGET)


def test_rule_decision_prepare_commit_and_result(tmp_path, completed):
    state, _, _ = completed
    assert [rule["decision"] for rule in service.audit_result(state, AID)["rules"]] == [{"status": "none"}]

    review = service.prepare(state, None, RULE_DECISION, request_id="gate-b", action="approve", target=TARGET)

    assert review["artifacts"] == [] and review["files"] == []
    assert review["subject"] == {"auditId": AID, "obligationId": "XCHG-002",
                                 "compositionDigest": audit_run.result(state, AID)["compositionDigest"]}
    stored = service.commit(state, review["token"], "gate-b", actor=ACTOR)["entry"]
    assert stored["kind"] == RULE_DECISION and stored["choice"] == "approve" and stored["reason"] == ""
    decided = service.audit_result(state, AID)["rules"]
    assert [rule["decision"] for rule in decided] == [{"status": "approve", "entry": stored}]


def test_rule_is_decided_again_only_after_unresolved(tmp_path, completed):
    state, _, _ = completed

    def decide(action, request_id, reason=None):
        review = service.prepare(state, None, RULE_DECISION, request_id=request_id, action=action,
                                 reason=reason, target=TARGET)
        return service.commit(state, review["token"], request_id, actor=ACTOR)["entry"]

    assert decide("unresolved", "b-1")["choice"] == "unresolved"
    assert decide("suggest", "b-2", "Tighten the cancel rule")["reason"] == "Tighten the cancel rule"
    with pytest.raises(DecisionError, match="Rule already has a decision") as error:
        service.prepare(state, None, RULE_DECISION, request_id="b-3", action="approve", target=TARGET)
    assert error.value.code == "conflict"


def test_rule_decision_refusals(tmp_path, completed):
    state, wid, _ = completed
    with pytest.raises(workspace.WorkspaceError) as unknown:
        service.prepare(state, None, RULE_DECISION, request_id="b-1", action="approve",
                        target={"auditId": OTHER, "obligationId": "XCHG-002"})
    assert unknown.value.code == "not_found"
    with pytest.raises(workspace.WorkspaceError, match="not in this audit") as missing:
        service.prepare(state, None, RULE_DECISION, request_id="b-2", action="approve",
                        target={"auditId": AID, "obligationId": "XCHG-001"})
    assert missing.value.code == "invalid_request"

    failed = "fedcba9876543210fedcba9876543210"
    # A scope with a completed run takes only Run Again, which needs its rules decided first.
    review = service.prepare(state, None, RULE_DECISION, request_id="b-0", action="unresolved", target=TARGET)
    service.commit(state, review["token"], "b-0", actor=ACTOR)
    service.audit_start(state, failed, wid, again_of=AID, runner_guard=contextlib.nullcontext,
                        child=child(tmp_path, scope.approval_subject(state, wid)["scopeDigest"], "fail"))
    assert wait_terminal(state, failed)["status"] == "failed"
    with pytest.raises(workspace.WorkspaceError, match="not completed") as incomplete:
        service.prepare(state, None, RULE_DECISION, request_id="b-3", action="approve",
                        target={"auditId": failed, "obligationId": "XCHG-002"})
    assert incomplete.value.code == "invalid_request"


def test_scope_get_reports_the_approval_states(tmp_path):
    state, wid, copy = saved(tmp_path)
    empty = service.scope_get(state, workspace.create(state, source_repo(tmp_path / "other"), "rust")["workspaceId"])
    assert empty["status"] == "empty"
    assert empty["approval"] == {"status": "unavailable", "detail": "Save the scope before approving it"}

    needed = service.scope_get(state, wid)
    assert needed["status"] == "saved" and set(needed["approval"]) == {"status", "subject", "subjectDigest"}
    assert needed["approval"]["status"] == "needs-approval"
    assert needed["approval"]["subject"] == scope.approval_subject(state, wid)
    assert needed["approval"]["subjectDigest"] == digest(json_bytes(needed["approval"]["subject"]))
    assert "subject" not in needed and "subjectDigest" not in needed

    entry = approve(state, wid)
    approved_view = service.scope_get(state, wid)
    assert approved_view["approval"]["status"] == "approved" and approved_view["approval"]["entry"] == entry

    git(copy, "commit", "--allow-empty", "-qm", "Move HEAD")
    stale = service.scope_get(state, wid)
    assert stale["status"] == "stale" and "detail" in stale
    assert stale["approval"] == {"status": "unavailable", "detail": scope.STALE}


def _refuse_runner(config):
    raise colima.RunnerError("runner stopped", "start_runner")


def _refuse_codex():
    return {"ready": False, "detail": "codex missing", "next": "install_codex"}


def _runner_busy():
    raise workspace.WorkspaceError("conflict", "A runner operation is in progress")


@pytest.mark.parametrize("case", [
    "unknown workspace", "scope not approved", "dirty copy", "runner not ready", "codex not ready",
    "runner operation running",
])
def test_audit_start_refusals_write_nothing(tmp_path, monkeypatch, case):
    state, wid, copy = saved(tmp_path)
    guard = contextlib.nullcontext
    if case == "unknown workspace":
        wid = UNKNOWN_WID
    elif case == "dirty copy":
        approve(state, wid)
        (copy / "stray.txt").write_text("uncommitted\n")
    elif case == "runner not ready":
        approve(state, wid)
        monkeypatch.setattr(worker_docker, "runner_ready", _refuse_runner)
    elif case == "codex not ready":
        approve(state, wid)
        monkeypatch.setattr(service, "codex_status", _refuse_codex)
    elif case == "runner operation running":
        approve(state, wid)
        guard = _runner_busy
    before = tree(state)

    with pytest.raises((workspace.WorkspaceError, colima.RunnerError)) as error:
        service.audit_start(state, AID, wid, backend="codex", runner_guard=guard, child=["/nonexistent"])

    expected = {
        "unknown workspace": ("not_found", None),
        "scope not approved": ("invalid_request", "Approve the current scope at Gate A"),
        "dirty copy": ("invalid_request", "uncommitted changes"),
        "runner not ready": (None, "start_runner"),
        "codex not ready": (None, "install_codex"),
        "runner operation running": ("conflict", None),
    }[case]
    if expected[0] is None:
        assert isinstance(error.value, colima.RunnerError) and error.value.next == expected[1]
    else:
        assert error.value.code == expected[0]
        assert expected[1] is None or expected[1] in str(error.value)
    assert tree(state) == before
    assert not (state / "audits").exists()


def test_audit_start_checks_its_parameters_first(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    before = tree(state)
    with pytest.raises(workspace.WorkspaceError, match="auditId") as bad_id:
        service.audit_start(state, "not-hex", wid, backend="codex", runner_guard=contextlib.nullcontext)
    assert bad_id.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="seconds") as bad_time:
        service.audit_start(state, AID, wid, True, backend="codex", runner_guard=contextlib.nullcontext)
    assert bad_time.value.code == "invalid_request"
    assert tree(state) == before


def test_audit_start_spawns_the_child_and_completes(tmp_path):
    state, wid, _, entry = approved(tmp_path)

    started = start(state, wid, AID, tmp_path)

    assert started["auditId"] == AID and started["workspaceId"] == wid
    assert started["status"] in ("queued", "running")
    done = wait_terminal(state, AID)
    assert done["status"] == "completed" and done["exitCode"] == 0
    stored = evidence.read_json(state / "audits" / AID / "receipt.json")
    assert stored["pid"] == stored["pgid"] and stored["pid"] > 0
    assert stored["backend"] == "codex" and stored["costCap"] is None and stored["queueSeq"] > 0
    subject = scope.approval_subject(state, wid)
    assert stored["subject"] == subject
    assert stored["approval"] == {"requestId": "gate-a", "entryDigest": entry["digest"],
                                  "subjectDigest": digest(json_bytes(subject))}
    phases = [event["name"] for event in audit_run.events(state, AID)["events"] if event["type"] == "phase"]
    assert phases == ["waiting_for_runner", "preflight", "snapshot", "session", "report", "finished"]

    replay = service.audit_start(state, AID, wid, backend="codex", runner_guard=contextlib.nullcontext)
    assert replay == done
    with pytest.raises(workspace.WorkspaceError, match="already used") as reused:
        service.audit_start(state, AID, wid, 60, backend="codex", runner_guard=contextlib.nullcontext)
    assert reused.value.code == "conflict"


def test_audit_wrappers_read_the_audit(completed):
    state, wid, _ = completed
    assert service.audit_get(state, AID)["status"] == "completed"
    assert [audit["auditId"] for audit in service.audit_list(state, wid)] == [AID]
    assert service.audit_events(state, AID, 0, 1)["next"] == 1
    assert service.workspace_get(state, wid)["workspaceId"] == wid
    assert [record["workspaceId"] for record in service.workspace_list(state)] == [wid]


def test_audit_start_refuses_a_second_audit_while_one_is_active(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    start(state, wid, AID, tmp_path, mode="hang")

    with pytest.raises(workspace.WorkspaceError, match="already active for this copy") as active:
        start(state, wid, OTHER, tmp_path)
    assert active.value.code == "conflict"
    assert not (state / "audits" / OTHER).exists()
    assert service.audit_start(state, AID, wid, backend="codex", runner_guard=contextlib.nullcontext)["auditId"] == AID

    service.audit_cancel(state, AID)
    assert wait_terminal(state, AID)["status"] in ("canceled", "interrupted")
    start(state, wid, OTHER, tmp_path)
    assert wait_terminal(state, OTHER)["status"] == "completed"


def test_a_crashed_audit_no_longer_blocks_a_new_one(tmp_path):
    state, wid, _, _ = approved(tmp_path)
    start(state, wid, AID, tmp_path, mode="hang")
    os.killpg(evidence.read_json(state / "audits" / AID / "receipt.json")["pgid"], signal.SIGKILL)
    assert wait_terminal(state, AID)["status"] == "interrupted"

    start(state, wid, OTHER, tmp_path)
    assert wait_terminal(state, OTHER)["status"] == "completed"


def test_commit_returns_the_token_after_an_unexpected_revalidation_failure(tmp_path, monkeypatch):
    state, wid, _ = saved(tmp_path)
    dry_run(state, wid)
    review = service.prepare(state, None, SCOPE_APPROVAL, request_id="gate-a", target={"workspaceId": wid})
    real = scope.approval_subject

    def broken(state, wid):
        raise RuntimeError("git failed")

    monkeypatch.setattr(scope, "approval_subject", broken)
    with pytest.raises(DecisionError) as failed:
        service.commit(state, review["token"], "gate-a", actor=ACTOR)
    assert failed.value.code == "internal" and isinstance(failed.value.__cause__, RuntimeError)
    assert decision_store.pending_record(state, review["token"]) is not None

    monkeypatch.setattr(scope, "approval_subject", real)
    assert service.commit(state, review["token"], "gate-a", actor=ACTOR)["entry"]["requestId"] == "gate-a"


def test_contract_decisions_need_a_project(tmp_path):
    state, _, _ = saved(tmp_path)

    with pytest.raises(ValueError, match="needs the project"):
        service.prepare(state, None, APPROVAL, request_id="gate-c")


def test_audit_child_gets_the_codex_and_docker_settings_but_no_secrets(tmp_path, monkeypatch):
    for key, value in {"CODEX_HOME": "/codex", "XDG_CONFIG_HOME": "/xdg", "DOCKER_HOST": "unix:///docker.sock",
                       "OPENAI_API_KEY": "secret", "GITHUB_TOKEN": "secret"}.items():
        monkeypatch.setenv(key, value)
    state, wid, _, _ = approved(tmp_path)
    dump = tmp_path / "env.json"
    code = (f"import json, os; path = {str(dump)!r}\n"
            "open(path + '.part', 'w').write(json.dumps(dict(os.environ)))\nos.replace(path + '.part', path)")

    service.audit_start(state, AID, wid, backend="codex", runner_guard=contextlib.nullcontext,
                        child=[sys.executable, "-I", "-c", code])
    deadline = time.monotonic() + 60
    while not dump.exists():
        assert time.monotonic() < deadline, "the child did not run"
        time.sleep(0.05)

    env = json.loads(dump.read_text())
    assert env["CODEX_HOME"] == "/codex" and env["XDG_CONFIG_HOME"] == "/xdg"
    assert env["DOCKER_HOST"] == "unix:///docker.sock" and "PATH" in env
    assert "OPENAI_API_KEY" not in env and "GITHUB_TOKEN" not in env
