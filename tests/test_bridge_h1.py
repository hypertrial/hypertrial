"""The H1 bridge: scope.draft and scope.dryRun as runner-kind operations, scope.diff, and scope.get.running.

No model, Docker or Codex runs here. The draft agent, the dry-run worker, the image build and the runner checks are faked.
"""

import fcntl
import io
import json
import subprocess
import time
from pathlib import Path

import pytest

from mentat import colima, image, keychain, runqueue, scope_draft, worker_docker
from mentat.bridge import Bridge, BridgeConflict, serve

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
REQUIREMENT = {"area": "nonfunctional", "statement": "Each order is acknowledged within 50 milliseconds at the 99th percentile.",
               "origin": "intended"}
ACTIVE_QUEUE = "The runner queue is not empty; wait for queued work to finish before changing the runner"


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


def form(requirements=()) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": list(requirements)}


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


def decide(state, params, request_id) -> dict:
    """Prepare, then commit, one decision over the wire, as Duke does. Returns the entry."""
    (prepared,) = wire(state, ("decision.prepare", {**params, "requestId": request_id}))
    (committed,) = wire(state, ("decision.commit", {"token": prepared["result"]["token"], "requestId": request_id}))
    return committed["result"]["entry"]


def wait_until(condition, timeout: float = 60):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, "timed out"
        time.sleep(0.05)


def wait_operation(api, operation_id: str) -> dict:
    wait_until(lambda: api.call("operation.get", {"operationId": operation_id})["status"]
               not in ("running", "cancel_requested"))
    return api.call("operation.get", {"operationId": operation_id})


def test_a_runner_image_build_with_pin_pins_the_built_image(state, repo, api, monkeypatch):
    pins = []
    monkeypatch.setattr(image, "pin", lambda root, image_id: pins.append((root, image_id)))
    api.call("runner.image.build", {"operationId": "build-pin", "repo": str(repo), "pin": True})
    assert wait_operation(api, "build-pin")["status"] == "completed"
    assert pins == [(repo, IMAGE)]
    api.call("runner.image.build", {"operationId": "build-plain", "repo": str(repo)})
    assert wait_operation(api, "build-plain")["status"] == "completed"
    assert len(pins) == 1  # without pin, the image is built and not pinned


def test_a_failed_pin_still_reports_the_built_image(state, repo, api, monkeypatch):
    def refuse(root, image_id):
        raise ValueError("workspace.json must be a regular file")
    monkeypatch.setattr(image, "pin", refuse)
    api.call("runner.image.build", {"operationId": "build-refused", "repo": str(repo), "pin": True})
    operation = wait_operation(api, "build-refused")
    assert operation["status"] == "failed" and operation["error"] == "workspace.json must be a regular file"
    assert operation["result"]["imageId"] == IMAGE


def running(state, operation_id: str, params: dict):
    """A receipt left running with its owner lock held, as a live bridge leaves it. Close the returned file to end it."""
    directory = Bridge(state).state_directory() / "bridge-operations" / operation_id
    directory.mkdir(parents=True)
    scope = {**params, "state": str(state)}
    (directory / "receipt.json").write_text(json.dumps(
        {"operationId": operation_id, "kind": scope["kind"], "scope": scope, "status": "running"}))
    owner = (directory / "owner.lock").open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    return owner


class PassingWorker:
    """Records each check and passes it on the copy's HEAD. No container runs."""

    checks: list = []

    def __init__(self, profile=None):
        pass

    def run(self, repo, rev, argv, *, timeout_seconds=600):
        PassingWorker.checks.append(argv)
        return {"status": "succeeded", "returncode": 0, "stdout": "", "stderr": "", "revision": rev,
                "tools": {"fake": True}}


@pytest.fixture(autouse=True)
def home(tmp_path, monkeypatch):
    """The per-user runner queue lives under HOME, so each test has its own."""
    monkeypatch.setenv("HOME", str(tmp_path / "home"))


@pytest.fixture(autouse=True)
def fakes(monkeypatch):
    """Fake the image build, the runner checks and the dry-run worker. The runner itself must never be changed."""
    PassingWorker.checks = []

    def fake_build(repo, rev):
        return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}

    def no_runner_change(*args, **kwargs):
        raise AssertionError("the runner was changed")

    monkeypatch.setattr(image, "build", fake_build)
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)
    monkeypatch.setattr(worker_docker, "runner_unshared", lambda: None)
    monkeypatch.setattr(worker_docker, "DockerWorker", PassingWorker)
    monkeypatch.setattr(colima, "start", no_runner_change)
    monkeypatch.setattr(colima, "stop", no_runner_change)
    return PassingWorker.checks


@pytest.fixture
def agent(monkeypatch):
    """The draft agent, faked. It answers `answer["form"]` as the one write change, or `answer["status"]` when not succeeded."""
    answer = {"form": None, "status": "succeeded", "calls": 0}

    class Agent:
        def run(self, repo, job, output_dir, timeout_seconds):
            answer["calls"] += 1
            if answer["status"] != "succeeded":
                return {"status": answer["status"], "error": "agent stopped", "events": []}
            change = {"path": scope_draft.PATH, "operation": "write", "content": json.dumps(answer["form"])}
            return {"backend": "fake", "model": "fake", "status": "succeeded", "events": [],
                    "result": {"changes": [change]}}

    monkeypatch.setattr(scope_draft, "ClaudeAgent", Agent)
    monkeypatch.setattr(scope_draft, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})
    return answer


@pytest.fixture
def quiet_status(monkeypatch):
    """Keep system.status off the real Colima, Codex and Keychain."""
    monkeypatch.setattr(colima, "status", lambda: {"state": "missing", "detail": "x", "next": "start_runner"})
    monkeypatch.setattr("mentat.bridge.codex_status", lambda: {"ready": False, "next": "install_codex"})
    monkeypatch.setattr("mentat.bridge.claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})
    monkeypatch.setattr(keychain, "status", lambda _item: {"present": False, "source": None, "last4": None})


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


def save(api, wid: str, requirements=()) -> dict:
    return api.call("scope.save", {"workspaceId": wid, **form(requirements)})


def run_operation(api, method: str, operation_id: str, wid: str) -> dict:
    assert api.call(method, {"operationId": operation_id, "workspaceId": wid}) == {"operationId": operation_id}
    return wait_operation(api, operation_id)


@pytest.mark.parametrize("method, params", [
    ("scope.draft", {"operationId": "draft-1", "workspaceId": UNKNOWN, "revision": "a" * 40}),
    ("scope.dryRun", {"operationId": "dry-1", "workspaceId": UNKNOWN, "subjectDigest": "a" * 64}),
    ("scope.diff", {"workspaceId": UNKNOWN, "against": "draft", "operationId": "diff-1"}),
    ("scope.save", {"workspaceId": UNKNOWN, "summary": SUMMARY, "plan": PLAN, "manifest": manifest(),
                    "requirements": [], "force": True}),
])
def test_unknown_keys_are_invalid_requests(state, method, params):
    assert refused(state, method, params) == {"code": "invalid_request", "message": "Unexpected method parameters"}


@pytest.mark.parametrize("method, params, code", [
    ("scope.draft", {"workspaceId": UNKNOWN}, "invalid_request"),
    ("scope.draft", {"operationId": "draft 1", "workspaceId": UNKNOWN}, "invalid_request"),
    ("scope.draft", {"operationId": "draft-1", "workspaceId": UNKNOWN}, "not_found"),
    ("scope.dryRun", {"operationId": "dry-1"}, "invalid_request"),
    ("scope.dryRun", {"operationId": "dry-1", "workspaceId": UNKNOWN}, "not_found"),
    ("scope.diff", {"workspaceId": UNKNOWN}, "invalid_request"),
    ("scope.diff", {"workspaceId": UNKNOWN, "against": "other"}, "invalid_request"),
])
def test_scope_operation_and_diff_params_are_validated(state, method, params, code):
    assert refused(state, method, params)["code"] == code


def test_scope_save_requires_requirements_and_diff_names_the_missing_side(state, repo, api):
    wid = create_workspace(api, repo)
    missing = {"workspaceId": wid, "summary": SUMMARY, "plan": PLAN, "manifest": manifest()}
    assert refused(state, "scope.save", missing)["code"] == "invalid_request"
    assert refused(state, "scope.save", {**missing, "requirements": "none"})["code"] == "invalid_request"
    assert refused(state, "scope.diff", {"workspaceId": wid, "against": "draft"})["code"] == "invalid_request"
    assert refused(state, "scope.diff", {"workspaceId": wid, "against": "approved"})["code"] == "invalid_request"


def test_scope_draft_is_an_operation_that_replays_and_stores_the_draft(state, repo, api, agent):
    wid = create_workspace(api, repo)
    agent["form"] = form()
    head = api.call("workspace.get", {"workspaceId": wid})["head"]

    snapshot = run_operation(api, "scope.draft", "draft-1", wid)
    assert snapshot["status"] == "completed" and snapshot["kind"] == "scope.draft"
    assert same_shape(snapshot["result"], EXAMPLES["scopeDraftCompleted"]["params"]["result"])
    assert snapshot["result"] == {"workspaceId": wid, "status": "valid", "errors": [], "revision": head, "tokens": 0}

    assert api.call("scope.draft", {"operationId": "draft-1", "workspaceId": wid}) == {"operationId": "draft-1"}
    assert agent["calls"] == 1
    assert api.call("operation.get", {"operationId": "draft-1"}) == snapshot
    assert api.call("scope.get", {"workspaceId": wid})["draft"]["status"] == "valid"
    assert api.call("scope.get", {"workspaceId": wid})["running"] == {}

    save(api, wid, [REQUIREMENT])
    with pytest.raises(ValueError, match="already bound"):
        api.call("scope.draft", {"operationId": "draft-1", "workspaceId": wid})


def test_an_invalid_draft_is_stored_with_its_errors(state, repo, api, agent):
    wid = create_workspace(api, repo)
    bad = form()
    bad["manifest"]["obligations"][0]["statement"] = "Matching is not stated anywhere in the contract."
    agent["form"] = bad

    snapshot = run_operation(api, "scope.draft", "draft-2", wid)
    assert snapshot["status"] == "completed" and snapshot["result"]["status"] == "invalid"
    assert same_shape(snapshot["result"], EXAMPLES["scopeDraftInvalidCompleted"]["params"]["result"])
    assert snapshot["result"]["errors"]


def test_an_unusable_answer_fails_and_keeps_the_previous_draft(state, repo, api, agent):
    wid = create_workspace(api, repo)
    agent["form"] = form()
    assert run_operation(api, "scope.draft", "draft-1", wid)["status"] == "completed"

    agent["status"] = "failed"
    snapshot = run_operation(api, "scope.draft", "draft-2", wid)
    assert snapshot["status"] == "failed" and "next" not in snapshot
    assert snapshot["error"].startswith("The agent returned no usable draft")
    assert api.call("scope.get", {"workspaceId": wid})["draft"]["operationId"] == "draft-1"


def test_a_draft_refused_without_claude_sign_in_fails_with_its_reason(state, repo, api, agent, monkeypatch):
    wid = create_workspace(api, repo)
    monkeypatch.setattr(scope_draft, "claude_status", lambda: {
        "installed": True, "signedIn": False, "model": "claude-haiku-5-5", "detail": "Not signed in: run Sign In to Claude"})

    snapshot = run_operation(api, "scope.draft", "draft-3", wid)
    assert snapshot["status"] == "failed" and "next" not in snapshot
    assert same_shape(snapshot, EXAMPLES["scopeDraftFailed"]["params"])
    assert agent["calls"] == 0


def test_scope_dry_run_is_an_operation_that_replays_and_is_final_once_approved(state, repo, api, fakes):
    wid = create_workspace(api, repo)
    assert save(api, wid)["status"] == "saved"

    snapshot = run_operation(api, "scope.dryRun", "dry-1", wid)
    assert snapshot["status"] == "completed" and snapshot["kind"] == "scope.dryRun"
    assert same_shape(snapshot["result"], EXAMPLES["scopeDryRunCompleted"]["params"]["result"])
    assert snapshot["result"]["passed"] == len(PLAN) and snapshot["result"]["failed"] == 0
    assert snapshot["result"]["incomplete"] == 0

    checks = len(fakes)
    assert api.call("scope.dryRun", {"operationId": "dry-1", "workspaceId": wid}) == {"operationId": "dry-1"}
    assert len(fakes) == checks
    assert api.call("operation.get", {"operationId": "dry-1"}) == snapshot

    decide(state, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")
    assert refused(state, "scope.dryRun", {"operationId": "dry-2", "workspaceId": wid}) == {
        "code": "conflict", "message": "Scope is already approved; its dry run is final"}


def test_a_dry_run_on_a_stopped_runner_fails_with_its_next_action(state, repo, api, monkeypatch):
    wid = create_workspace(api, repo)
    assert save(api, wid)["status"] == "saved"

    def stopped(config):
        raise colima.RunnerError("Runner is not created: mentat runner start", "start_runner")

    monkeypatch.setattr(worker_docker, "runner_ready", stopped)
    snapshot = run_operation(api, "scope.dryRun", "dry-3", wid)
    assert snapshot["status"] == "failed" and snapshot["next"] == "start_runner"
    assert same_shape(snapshot, EXAMPLES["scopeDryRunNotReady"]["params"])


def test_a_dry_run_needs_a_saved_scope(state, repo, api):
    wid = create_workspace(api, repo)
    assert refused(state, "scope.dryRun", {"operationId": "dry-1", "workspaceId": wid})["code"] == "invalid_request"


@pytest.mark.parametrize("method, operation_id", [("scope.draft", "draft-2"), ("scope.dryRun", "dry-2")])
@pytest.mark.parametrize("kind", ["runner.start", "scope.draft", "scope.dryRun"])
def test_a_scope_operation_conflicts_with_an_active_runner_kind_operation(state, repo, api, method, operation_id, kind):
    wid = create_workspace(api, repo)
    assert save(api, wid)["status"] == "saved"
    scope = {"kind": kind, "recreate": False} if kind == "runner.start" else {"kind": kind, "workspaceId": wid}
    owner = running(state, "busy-1", scope)
    try:
        with pytest.raises(BridgeConflict, match="busy-1") as caught:
            api.call(method, {"operationId": operation_id, "workspaceId": wid})
    finally:
        owner.close()
    assert caught.value.operation_id == "busy-1" and caught.value.code == "conflict"


@pytest.mark.parametrize("method, operation_id", [("scope.draft", "draft-4"), ("scope.dryRun", "dry-4")])
def test_a_scope_operation_is_refused_while_the_queue_holds_a_ticket(state, repo, api, method, operation_id, tmp_path):
    wid = create_workspace(api, repo)
    assert save(api, wid)["status"] == "saved"
    owner = (tmp_path / "owner.lock").open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    runqueue.enqueue("audit", AID, state, str(repo), tmp_path / "owner.lock")
    try:
        assert refused(state, method, {"operationId": operation_id, "workspaceId": wid}) == {
            "code": "conflict", "message": ACTIVE_QUEUE}
    finally:
        owner.close()


@pytest.mark.parametrize("kind", ["scope.draft", "scope.dryRun"])
def test_a_running_scope_operation_refuses_audit_start_runner_stop_and_cancel(state, repo, api, kind, monkeypatch):
    wid = create_workspace(api, repo)
    owner = running(state, "scope-live", {"kind": kind, "workspaceId": wid})
    try:
        start = refused(state, "audit.start", {"auditId": AID, "workspaceId": wid, "backend": "codex"})
        stop = refused(state, "runner.stop", {})
        cancel = refused(state, "verification.cancel", {"operationId": "scope-live"})
    finally:
        owner.close()
    assert start["code"] == "conflict" and start["operationId"] == "scope-live"
    assert stop["code"] == "conflict" and stop["operationId"] == "scope-live"
    assert cancel["code"] == "invalid_request" and "cannot be cancelled" in cancel["message"]
    assert not (state / "audits" / AID).exists()


@pytest.mark.parametrize("kind", ["scope.draft", "scope.dryRun"])
def test_system_status_does_not_list_a_scope_operation(state, repo, api, kind, quiet_status):
    wid = create_workspace(api, repo)
    before = api.call("system.status", {})
    assert before["operations"] == {}
    owner = running(state, "scope-live", {"kind": kind, "workspaceId": wid})
    try:
        assert api.call("system.status", {}) == before
    finally:
        owner.close()


def test_scope_get_names_the_draft_and_dry_run_in_progress_for_its_workspace(state, repo, api):
    wid = create_workspace(api, repo, "ws-1")
    other = create_workspace(api, repo, "ws-2")
    assert api.call("scope.get", {"workspaceId": wid})["running"] == {}

    draft = running(state, "draft-live", {"kind": "scope.draft", "workspaceId": wid})
    dry_run = running(state, "dry-live", {"kind": "scope.dryRun", "workspaceId": wid})
    elsewhere = running(state, "draft-other", {"kind": "scope.draft", "workspaceId": other})
    try:
        assert api.call("scope.get", {"workspaceId": wid})["running"] == {"draft": "draft-live", "dryRun": "dry-live"}
        assert api.call("scope.get", {"workspaceId": other})["running"] == {"draft": "draft-other"}
    finally:
        for owner in (draft, dry_run, elsewhere):
            owner.close()
    assert api.call("scope.get", {"workspaceId": wid})["running"] == {}


def test_scope_diff_reports_the_draft_against_the_saved_scope(state, repo, api, agent):
    wid = create_workspace(api, repo)
    assert save(api, wid)["status"] == "saved"
    agent["form"] = form([REQUIREMENT])
    assert run_operation(api, "scope.draft", "draft-1", wid)["status"] == "completed"

    diff = api.call("scope.diff", {"workspaceId": wid, "against": "draft"})
    assert same_shape(diff, EXAMPLES["scopeDiffResult"]["result"])
    assert [change["path"].split("/")[0] for change in diff["changes"]] == ["requirements"]
    assert api.call("scope.get", {"workspaceId": wid})["changes"]["draft"] == diff["changes"]
    assert refused(state, "scope.diff", {"workspaceId": wid, "against": "approved"})["code"] == "invalid_request"


def test_scope_get_matches_the_fixture_after_a_draft_and_an_approval(state, repo, api, agent):
    wid = create_workspace(api, repo)
    assert save(api, wid, [REQUIREMENT])["status"] == "saved"
    assert run_operation(api, "scope.dryRun", "dry-1", wid)["status"] == "completed"
    agent["form"] = form([REQUIREMENT])
    assert run_operation(api, "scope.draft", "draft-1", wid)["status"] == "completed"
    decide(state, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")

    got = api.call("scope.get", {"workspaceId": wid})
    assert same_shape(got, EXAMPLES["scopeGetH1"])
    assert got["approval"]["status"] == "approved"
    assert got["changes"] == {"draft": [], "approved": []}
    assert got["running"] == {}
