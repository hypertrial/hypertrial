"""The S1 bridge: workspace, scope and audit methods, the decision kinds over the wire, and the runner guard.

No model, Docker or Codex runs here. The image build and the runner and Codex checks are faked. Audits run the stub child
(tests/audit_child_stub.py) through the real audit_run.main; the child fixture swaps it in for mentat.audit_run.
"""

import fcntl
import io
import json
import subprocess
import sys
import time
from pathlib import Path

import pytest

from mentat import audit_run, colima, image, keychain, scope, service, worker_docker, workspace
from mentat.bridge import METHODS, Bridge, BridgeConflict, serve

FIXTURE = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v2.json").read_text())
EXAMPLES = FIXTURE["examples"]
AID = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"
UNKNOWN = "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7"
NOTES = "openspec/specs/exchange/spec.md"
RULES = {
    "XCHG-001": "Matching follows the venue's price and sequence priority.",
    "XCHG-002": "Cancels remove only resting orders.",
}
CONTRACT = "# Exchange contract\n\n" + "".join(f"| {rule} | {text} |\n" for rule, text in RULES.items())
PLAN = [["sh", "scripts/run-suite.sh", "x001"], ["sh", "scripts/run-suite.sh", "x002"]]
SUMMARY = "Exchange coverage audit"
IMAGE = "sha256:" + "a" * 64
ACTIVE = "The runner queue is not empty; wait for queued work to finish before changing the runner"


def git(repo, *args):
    identity = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"]
    return subprocess.run(["git", "-C", str(repo), *identity, *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def source_repo(path: Path) -> Path:
    path.mkdir(parents=True)
    git(path, "init", "-q", "-b", "main")
    (path / "src").mkdir()
    (path / "src" / "engine.rs").write_text("fn engine() {}\n")
    (path / "src" / "book.rs").write_text("fn book() {}\n")
    (path / "docs").mkdir()
    (path / "docs" / "contract.md").write_text(CONTRACT)
    git(path, "add", "-A")
    git(path, "commit", "-qm", "exchange")
    return path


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


def same_shape(actual, example) -> bool:
    """True when actual has every key of the fixture example, and the same JSON type where both have a value."""
    if isinstance(example, dict):
        return isinstance(actual, dict) and all(key in actual and same_shape(actual[key], example[key])
                                               for key in example)
    if isinstance(example, list):
        return isinstance(actual, list) and (not example or not actual or same_shape(actual[0], example[0]))
    return example is None or actual is None or type(actual) is type(example)


def wire(state, *requests):
    """Send requests through serve, as Duke does, and return the responses (notifications are left out)."""
    body = b"".join(json.dumps({"id": n, "method": method, "params": params}).encode() + b"\n"
                    for n, (method, params) in enumerate(requests, 1))
    output = io.BytesIO()
    serve(state, io.BytesIO(body), output)
    return [line for line in map(json.loads, output.getvalue().splitlines()) if "id" in line]


def refused(state, method, params) -> dict:
    """The error object the bridge answers for one request."""
    (response,) = wire(state, (method, params))
    return response["error"]


def decide(state, params, request_id) -> tuple[dict, dict]:
    """Prepare, then commit, one decision over the wire, as Duke does. Returns the review and the entry."""
    (prepared,) = wire(state, ("decision.prepare", {**params, "requestId": request_id}))
    review = prepared["result"]
    (committed,) = wire(state, ("decision.commit", {"token": review["token"], "requestId": request_id}))
    return review, committed["result"]["entry"]


def wait_until(condition, timeout: float = 60):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, "timed out"
        time.sleep(0.05)


def wait_operation(api, operation_id: str) -> dict:
    wait_until(lambda: api.call("operation.get", {"operationId": operation_id})["status"]
               not in ("running", "cancel_requested"))
    return api.call("operation.get", {"operationId": operation_id})


def wait_audit(api, aid: str = AID) -> dict:
    wait_until(lambda: api.call("audit.get", {"auditId": aid})["status"] in audit_run.TERMINAL)
    return api.call("audit.get", {"auditId": aid})


def running(state, operation_id: str, params: dict):
    """A receipt left running with its owner lock held, as a live bridge leaves it. Close the returned file to end it."""
    directory = Bridge(state).state_directory() / "bridge-operations" / operation_id
    directory.mkdir(parents=True)
    scope_ = {**params, "state": str(state)}
    (directory / "receipt.json").write_text(json.dumps(
        {"operationId": operation_id, "kind": scope_["kind"], "scope": scope_, "status": "running"}))
    owner = (directory / "owner.lock").open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    return owner


class PassingWorker:
    """Every dry-run check passes on the copy's HEAD. No container runs."""

    def __init__(self, profile=None):
        pass

    def run(self, repo, rev, argv, *, timeout_seconds=600):
        return {"status": "succeeded", "returncode": 0, "stdout": "", "stderr": "", "revision": rev,
                "tools": {"fake": True}}


@pytest.fixture(autouse=True)
def home(tmp_path, monkeypatch):
    """The per-user runner queue lives under HOME, so each test has its own."""
    monkeypatch.setenv("HOME", str(tmp_path / "home"))


@pytest.fixture(autouse=True)
def fakes(monkeypatch):
    """Fake the image build, and make the runner and Codex checks pass. The runner itself must never be changed."""
    builds = []

    def fake_build(repo, rev):
        builds.append(rev)
        return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}

    def no_runner_change(*args, **kwargs):
        raise AssertionError("the runner was changed")

    monkeypatch.setattr(image, "build", fake_build)
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(worker_docker, "runner_unshared", lambda: None)
    monkeypatch.setattr(worker_docker, "DockerWorker", PassingWorker)
    monkeypatch.setattr(service, "codex_status", lambda: {"ready": True, "detail": "ready", "next": "none"})
    monkeypatch.setattr(service, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": False, "source": None, "last4": None})
    monkeypatch.setattr(colima, "start", no_runner_change)
    monkeypatch.setattr(colima, "stop", no_runner_change)
    return builds


@pytest.fixture
def child(monkeypatch, tmp_path):
    """audit.start runs the stub child in place of mentat.audit_run. Set child["mode"] before the start to pick its outcome."""
    modes = {"mode": "complete"}
    real_start = service.audit_start

    def start(state, aid, wid, seconds=1800, **kwargs):
        script = tmp_path / f"child-{aid}.py"
        script.write_text(
            f"import os, sys\nos.environ['MENTAT_STUB_MODE'] = {modes['mode']!r}\n"
            f"sys.path.insert(0, {str(Path(__file__).parent)!r})\n"
            "import audit_child_stub as stub\n"
            "from mentat import audit_run, local_command\n"
            f"stub.SCOPE_DIGEST = {scope.approval_subject(state, wid)['scopeDigest']!r}\n"
            "local_command.run = stub._run\n"
            "sys.exit(audit_run.main())\n")
        return real_start(state, aid, wid, seconds, child=[sys.executable, "-I", str(script)], **kwargs)

    monkeypatch.setattr(service, "audit_start", start)
    return modes


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def repo(tmp_path):
    return source_repo(tmp_path / "src")


@pytest.fixture
def api(state):
    bridge = Bridge(state)
    yield bridge
    bridge.close()


def create_workspace(api, repo, operation_id="ws-1") -> str:
    assert api.call("workspace.create", {"operationId": operation_id, "repo": str(repo), "template": "rust"}) == {
        "operationId": operation_id}
    snapshot = wait_operation(api, operation_id)
    assert snapshot["status"] == "completed", snapshot
    return snapshot["result"]["workspaceId"]


def save_scope(api, wid: str) -> dict:
    return api.call("scope.save", {"workspaceId": wid, "summary": SUMMARY, "plan": PLAN, "manifest": manifest(),
                                   "requirements": []})


def dry_run(api, wid: str) -> dict:
    operation_id = f"dry-{wid}"
    assert api.call("scope.dryRun", {"operationId": operation_id, "workspaceId": wid}) == {"operationId": operation_id}
    snapshot = wait_operation(api, operation_id)
    assert snapshot["status"] == "completed", snapshot
    return snapshot["result"]


def approved_workspace(state, api, repo) -> str:
    wid = create_workspace(api, repo)
    assert save_scope(api, wid)["status"] == "saved"
    dry_run(api, wid)
    decide(state, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")
    return wid


def test_fixture_methods_equal_the_bridge_methods():
    assert set(FIXTURE["methods"]) == set(METHODS)


@pytest.mark.parametrize("method, params", [
    ("workspace.get", {"workspaceId": UNKNOWN, "repo": "/repo"}),
    ("workspace.list", {"workspaceId": UNKNOWN}),
    ("workspace.create", {"operationId": "ws-1", "repo": "/repo", "template": "rust", "revision": "a" * 40}),
    ("scope.save", {"workspaceId": UNKNOWN, "summary": SUMMARY, "plan": PLAN, "manifest": manifest(),
                    "requirements": [], "requestId": "x"}),
    ("audit.start", {"auditId": AID, "workspaceId": UNKNOWN, "limit": 1}),
    ("audit.events", {"auditId": AID, "seconds": 60}),
    ("audit.list", {"workspaceId": UNKNOWN, "repo": "/repo"}),
])
def test_unknown_keys_are_invalid_requests(state, method, params):
    assert refused(state, method, params) == {"code": "invalid_request", "message": "Unexpected method parameters"}


@pytest.mark.parametrize("params", [
    {"kind": "scope.approval", "workspaceId": UNKNOWN, "requestId": "r1", "action": "approve"},
    {"kind": "scope.approval", "requestId": "r1"},
    {"kind": "rule.decision", "auditId": AID, "obligationId": "XCHG-002", "requestId": "r2"},
    {"kind": "rule.decision", "auditId": AID, "obligationId": "XCHG-002", "action": "approve", "requestId": "r2",
     "workspaceId": UNKNOWN},
    {"kind": "contract.approval", "repo": "/repo", "base": "a" * 40, "workspaceId": UNKNOWN, "requestId": "r3"},
])
def test_decision_params_are_strict_per_kind(state, params):
    assert refused(state, "decision.prepare", params) == {
        "code": "invalid_request", "message": "Unexpected method parameters"}


@pytest.mark.parametrize("method, params, code", [
    ("workspace.get", {"workspaceId": UNKNOWN}, "not_found"),
    ("workspace.get", {"workspaceId": "not-a-uuid"}, "not_found"),
    ("scope.get", {"workspaceId": UNKNOWN}, "not_found"),
    ("scope.save", {"workspaceId": UNKNOWN, "summary": SUMMARY, "plan": PLAN, "manifest": manifest(),
                    "requirements": []}, "not_found"),
    ("audit.list", {"workspaceId": UNKNOWN}, "not_found"),
    ("audit.get", {"auditId": AID}, "not_found"),
    ("audit.events", {"auditId": AID}, "not_found"),
    ("audit.cancel", {"auditId": AID}, "not_found"),
    ("audit.result", {"auditId": AID}, "not_found"),
    ("decision.prepare", {"kind": "rule.decision", "auditId": AID, "obligationId": "XCHG-002",
                          "action": "approve", "requestId": "r"}, "not_found"),
    ("audit.get", {"auditId": "not-hex"}, "invalid_request"),
    ("audit.events", {"auditId": AID, "after": -1}, "invalid_request"),
    ("audit.start", {"auditId": AID, "workspaceId": UNKNOWN, "backend": "codex"}, "not_found"),
    ("audit.start", {"auditId": AID, "workspaceId": UNKNOWN, "backend": "codex", "seconds": True}, "invalid_request"),
    ("audit.start", {"auditId": AID, "workspaceId": UNKNOWN, "backend": "codex", "seconds": 30}, "invalid_request"),
    ("workspace.create", {"operationId": "ws-1", "repo": "/repo", "template": "go"}, "invalid_request"),
])
def test_unknown_and_malformed_targets_map_to_their_codes(state, method, params, code):
    assert refused(state, method, params)["code"] == code


def test_workspace_create_refuses_before_an_operation_exists(state, repo, tmp_path):
    no_commits = tmp_path / "empty"
    no_commits.mkdir()
    git(no_commits, "init", "-q", "-b", "main")
    inside = source_repo(Bridge(state).state_directory() / "repo")
    refusals = [
        ("w-empty", no_commits, "repo has no commits"),
        ("w-inside", inside, "repo must not be inside or contain Mentat state or its copies"),
        ("w-subdir", repo / "src", "repo must be the root of a Git repository"),
    ]
    for operation_id, path, message in refusals:
        error = refused(state, "workspace.create", {"operationId": operation_id, "repo": str(path), "template": "rust"})
        assert error["code"] == "invalid_request" and message in error["message"], error
        assert not (state / "bridge-operations" / operation_id).exists()


def test_workspace_create_is_an_operation_that_replays_and_notifies(state, repo, fakes):
    notes = []
    api = Bridge(state, notify=notes.append)
    request = {"operationId": "ws-1", "repo": str(repo), "template": "python"}
    assert api.call("workspace.create", request) == {"operationId": "ws-1"}
    snapshot = wait_operation(api, "ws-1")
    assert snapshot["status"] == "completed" and snapshot["kind"] == "workspace.create"
    assert same_shape(snapshot["result"], EXAMPLES["workspaceCreateCompleted"]["params"]["result"])
    wait_until(lambda: any(note.get("operationId") == "ws-1" for note in notes))
    assert notes[-1]["status"] == "completed"
    assert api.call("workspace.create", request) == {"operationId": "ws-1"}
    assert len(fakes) == 1
    with pytest.raises(ValueError, match="already bound"):
        api.call("workspace.create", {**request, "template": "rust"})

    wid = snapshot["result"]["workspaceId"]
    record = api.call("workspace.get", {"workspaceId": wid})
    assert same_shape(record, EXAMPLES["workspaceRecord"])
    assert record["clean"] and record["imageId"] == IMAGE and record["head"] == snapshot["result"]["head"]
    listed = api.call("workspace.list", {"repo": str(repo)})
    assert [item["workspaceId"] for item in listed["workspaces"]] == [wid] and listed["creating"] == []
    assert api.call("workspace.list", {"repo": str(repo.parent)}) == {"workspaces": [], "creating": []}
    api.close()


def test_workspace_list_and_system_status_name_a_creating_workspace(state, repo):
    owner = running(state, "ws-2", {"kind": "workspace.create", "repo": str(repo.resolve()), "template": "rust"})
    try:
        api = Bridge(state)
        listed = api.call("workspace.list", {"repo": str(repo)})
        operations = api.runner_operations(api.state_directory())
    finally:
        owner.close()
    assert listed == {"workspaces": [], "creating": [{"operationId": "ws-2", "repo": str(repo.resolve())}]}
    assert operations == {"image": {"operationId": "ws-2", "repo": str(repo.resolve())}}


def test_workspace_create_conflicts_with_a_running_runner_operation(state, repo):
    owner = running(state, "start-1", {"kind": "runner.start", "recreate": False})
    try:
        with pytest.raises(BridgeConflict, match="start-1") as caught:
            Bridge(state).call("workspace.create", {"operationId": "ws-5", "repo": str(repo), "template": "rust"})
    finally:
        owner.close()
    assert caught.value.operation_id == "start-1"


def test_workspace_create_fails_with_its_next_action_when_the_runner_is_down(state, repo, monkeypatch):
    def stopped():
        raise colima.RunnerError("Colima is stopped", "start_runner")

    monkeypatch.setattr(worker_docker, "runner_unshared", stopped)
    api = Bridge(state)
    api.call("workspace.create", {"operationId": "ws-3", "repo": str(repo), "template": "node"})
    snapshot = wait_operation(api, "ws-3")
    assert snapshot["status"] == "failed" and snapshot["error"] == "Colima is stopped"
    assert snapshot["next"] == "start_runner"
    assert api.call("workspace.list", {})["workspaces"] == []
    assert not workspace.copies_root(state).exists()
    api.close()


def test_scope_save_get_and_the_gate_a_decision_over_the_wire(state, repo, api):
    wid = create_workspace(api, repo)
    empty = api.call("scope.get", {"workspaceId": wid})
    assert empty["status"] == "empty" and empty["approval"]["status"] == "unavailable"

    saved = save_scope(api, wid)
    assert same_shape(saved, EXAMPLES["scopeSaved"]) and saved["committed"] and saved["fas"]["areas"] == 6
    again = save_scope(api, wid)
    assert again["scopeDigest"] == saved["scopeDigest"] and again["committed"] is False

    bad = manifest()
    bad["obligations"][0]["statement"] = "Matching is not stated anywhere in the contract."
    invalid = api.call("scope.save", {"workspaceId": wid, "summary": SUMMARY, "plan": PLAN, "manifest": bad,
                                      "requirements": []})
    assert invalid["status"] == "invalid" and same_shape(invalid, EXAMPLES["scopeInvalid"])
    assert api.call("scope.get", {"workspaceId": wid})["scopeDigest"] == saved["scopeDigest"]

    got = api.call("scope.get", {"workspaceId": wid})
    assert same_shape(got, EXAMPLES["scopeGet"]) and got["approval"]["status"] == "needs-approval"
    dry_run(api, wid)

    review, entry = decide(state, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")
    assert same_shape(review, EXAMPLES["scopeApprovalReview"]) and review["files"] == []
    assert review["choice"] == "approve" and review["subjectDigest"] == got["approval"]["subjectDigest"]
    assert same_shape(entry, EXAMPLES["scopeApprovalEntry"]) and entry["actor"] == "duke_local_operator"
    assert "reason" not in entry
    replay = wire(state, ("decision.prepare", {"kind": "scope.approval", "workspaceId": wid, "requestId": "gate-a"}))
    assert replay[0]["result"] == {"entry": entry}
    assert api.call("scope.get", {"workspaceId": wid})["approval"]["status"] == "approved"
    assert refused(state, "decision.prepare", {"kind": "scope.approval", "workspaceId": wid,
                                               "requestId": "gate-b"})["message"] == "Scope is already approved"


def test_scope_save_refuses_a_dirty_copy(state, repo, api):
    wid = create_workspace(api, repo)
    (Path(api.call("workspace.get", {"workspaceId": wid})["copy"]) / "stray.txt").write_text("uncommitted\n")
    assert refused(state, "scope.save", {"workspaceId": wid, "summary": SUMMARY, "plan": PLAN,
                                         "manifest": manifest(), "requirements": []})["code"] == "invalid_request"


def test_audit_runs_to_completion_and_its_result_takes_a_decision(state, repo, api, child):
    wid = approved_workspace(state, api, repo)

    queued = api.call("audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})
    assert queued["backend"] == "codex" and queued["costCap"] is None
    assert queued["approval"]["requestId"] == "gate-a"
    done = wait_audit(api)
    assert done["status"] == "completed" and done["exitCode"] == 0
    assert same_shape(done, EXAMPLES["auditCompletedCostCap"])
    assert api.call("audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"}) == done
    assert refused(state, "audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex", "seconds": 60})["code"] == "conflict"

    events = api.call("audit.events", {"auditId": AID})
    assert same_shape(events, EXAMPLES["auditEvents"]) and events["done"] is True
    assert [event["seq"] for event in events["events"]] == list(range(1, len(events["events"]) + 1))
    page = api.call("audit.events", {"auditId": AID, "limit": 1})
    assert page["next"] == 1 and len(page["events"]) == 1 and page["done"] is False

    summary = {k: v for k, v in done.items() if k not in {"phase", "jobs", "usage", "exit", "logTail"}}
    assert api.call("audit.list", {"workspaceId": wid}) == {"audits": [summary]}
    assert api.call("audit.cancel", {"auditId": AID}) == done

    review, entry = decide(state, {"kind": "rule.decision", "auditId": AID, "obligationId": "XCHG-002",
                                   "action": "suggest", "reason": "Add a case where a cancel races a fill."},
                           "rule-1")
    assert review["choice"] == "suggest" and review["artifacts"] == [] and review["files"] == []
    assert review["subject"] == {"auditId": AID, "obligationId": "XCHG-002",
                                 "compositionDigest": done["compositionDigest"]}
    assert same_shape(entry, EXAMPLES["ruleDecisionEntry"]) and entry["choice"] == "suggest"
    result = api.call("audit.result", {"auditId": AID})
    assert same_shape(result, EXAMPLES["auditResult"])
    assert result["rules"][0]["decision"] == {"status": "suggest", "entry": entry}
    assert refused(state, "decision.prepare", {"kind": "rule.decision", "auditId": AID,
                                               "obligationId": "XCHG-002", "action": "approve",
                                               "requestId": "rule-2"})["message"] == "Rule already has a decision"


def test_an_active_audit_refuses_runner_changes_until_it_is_over(state, repo, api, child, monkeypatch):
    wid = approved_workspace(state, api, repo)
    child["mode"] = "hang"
    api.call("audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})
    wait_until(lambda: api.call("audit.get", {"auditId": AID})["status"] == "running")

    assert refused(state, "audit.result", {"auditId": AID}) == {"code": "invalid_request", "message": "No results yet"}
    changes = [
        ("runner.start", {"operationId": "start-1"}),
        ("runner.stop", {}),
        ("runner.image.build", {"operationId": "build-1", "repo": str(repo)}),
        ("workspace.create", {"operationId": "ws-9", "repo": str(repo), "template": "rust"}),
    ]
    for method, params in changes:
        assert refused(state, method, params) == {"code": "conflict", "message": ACTIVE}
    with pytest.raises(workspace.WorkspaceError, match=ACTIVE) as queued:
        api.call("runner.stop", {})
    assert queued.value.code == "conflict"

    api.call("audit.cancel", {"auditId": AID})
    assert wait_audit(api)["status"] == "canceled"
    monkeypatch.setattr(colima, "stop", lambda: {"state": "missing"})
    assert api.call("runner.stop", {})["state"] == "missing"


@pytest.mark.parametrize("scope_params", [
    {"kind": "runner.start", "recreate": False},
    {"kind": "runner.image.build", "repo": "/repo", "revision": "a" * 40},
    {"kind": "workspace.create", "repo": "/repo", "template": "rust"},
])
def test_a_runner_operation_refuses_audit_start_and_names_it(state, repo, api, scope_params):
    wid = create_workspace(api, repo)
    owner = running(state, "op-1", scope_params)
    try:
        with pytest.raises(BridgeConflict, match="Wait for the runner operation to finish") as caught:
            api.call("audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})
    finally:
        owner.close()
    assert caught.value.operation_id == "op-1" and caught.value.code == "conflict"
    assert not (state / "audits" / AID).exists()


def test_audit_start_preflight_refusals_write_nothing(state, repo, api, monkeypatch):
    wid = create_workspace(api, repo)
    assert save_scope(api, wid)["status"] == "saved"
    refusal = refused(state, "audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})
    assert refusal == {"code": "invalid_request", "message": "Approve the current scope at Gate A"}
    dry_run(api, wid)
    decide(state, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")

    monkeypatch.setattr(service, "codex_status", lambda: {"ready": False, "detail": "codex missing",
                                                          "next": "install_codex"})
    assert refused(state, "audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})["next"] == "install_codex"
    assert not (state / "audits").exists()
