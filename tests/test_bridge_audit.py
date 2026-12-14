"""The audit methods on the bridge, with the agents replaced by FakeBackend through the audit_backend seam."""

import fcntl
import io
import json
import threading
from pathlib import Path

import pytest
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, git

from hypertrial.audit import engine
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.records import Audit
from hypertrial.audit.store import Store
from hypertrial.bridge import _ALLOWED, Bridge, BridgeConflict, BridgeNotFound, _AuditRun, serve
from hypertrial.canonical import json_bytes
from hypertrial.state import state_directory

FIXTURE = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v3.json").read_text())[
    "examples"
]
FULL = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v3.json").read_text())
BUDGET = {"dollars": 5, "wallClockSeconds": 3600, "sclRounds": 3, "ivlRounds": 5}


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def repo(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    revision = commit(root, "Add the queue")
    git(root, "branch", "feature")
    git(root, "tag", "v1")
    git(root, "tag", "-a", "v2", "-m", "release")
    return root, revision


DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "Queue entries are ordered by arrival.",
            "kind": "observation",
            "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        }
    ],
    "coverage": [{"path": "src/queue.py", "claimIds": ["c1"]}],
}


def drafting_backend(spent=0.0):
    """Answers the CAS draft and its qualification, so a run reaches the approval gate."""
    return FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
        },
        spent=spent,
    )


def make_bridge(state, backend=None):
    backend = backend if backend is not None else FakeBackend({})
    return Bridge(state, audit_backend=lambda audit, spent: backend)


def create(bridge, root, revision="feature", **overrides):
    params = {
        "repo": str(root),
        "revision": revision,
        "scope": {"paths": [], "note": ""},
        "model": "claude-haiku-5-5",
        "budget": BUDGET,
    }
    return bridge.call("audit.create", {**params, **overrides})


def wait(bridge):
    for worker in list(bridge.workers.values()):
        worker.join(timeout=10)


def running_audit_run(state, operation_id, audit_id):
    """A receipt left running with its owner lock held, as a live bridge leaves it."""
    directory = state_directory(state) / "bridge-operations" / operation_id
    directory.mkdir(parents=True)
    scope = {"kind": "audit.run", "state": str(state_directory(state)), "auditId": audit_id}
    (directory / "receipt.json").write_text(
        json.dumps(
            {
                "operationId": operation_id,
                "kind": "audit.run",
                "scope": scope,
                "status": "running",
            }
        )
    )
    owner = (directory / "owner.lock").open("x+b")
    fcntl.flock(owner, fcntl.LOCK_EX)
    return owner


def test_repo_refs_lists_branches_tags_and_recent_commits(repo, state):
    root, revision = repo

    refs = make_bridge(state).call("repo.refs", {"repo": str(root)})

    assert refs["head"] == revision
    assert {"name": "feature", "commit": revision} in refs["branches"]
    assert {tag["name"]: tag["commit"] for tag in refs["tags"]} == {
        "v1": revision,
        "v2": revision,
    }
    assert {key: refs["recent"][0][key] for key in ("commit", "subject")} == {
        "commit": revision,
        "subject": "Add the queue",
    }
    assert set(refs["recent"][0]) == {"commit", "subject", "date"}


def test_repo_refs_refuses_a_repository_without_a_commit(tmp_path, state):
    empty = tmp_path / "empty"
    empty.mkdir()
    git(empty, "init", "-q")

    with pytest.raises(ValueError, match="Not a readable Git repository"):
        make_bridge(state).call("repo.refs", {"repo": str(empty)})


def test_audit_create_pins_the_revision_and_answers_the_fixture_summary(repo, state):
    root, revision = repo
    bridge = make_bridge(state)

    created = create(bridge, root)

    assert set(created) == set(FIXTURE["auditCreated"])
    assert created["revision"] == revision
    assert created["status"] == "drafting_cas" and created["holdReason"] is None
    assert [audit["id"] for audit in bridge.call("audit.list", {})["audits"]] == [created["id"]]


def test_audit_create_splits_the_native_command_into_an_argv(repo, state):
    root, _ = repo
    created = create(make_bridge(state), root, nativeCommand="uv run pytest 'tests/unit'")

    store = Store.open(state, created["id"])
    assert store.get(store.head().audit, Audit).native_command == [
        "uv",
        "run",
        "pytest",
        "tests/unit",
    ]


@pytest.mark.parametrize(
    ("overrides", "match"),
    [
        ({"model": "gpt-9"}, "Unsupported model"),
        ({"budget": {**BUDGET, "sclRounds": 3.0}}, "Invalid budget"),
        ({"budget": {"dollars": 5, "wallClockSeconds": 3600, "sclRounds": 3}}, "Invalid budget"),
        ({"budget": {**BUDGET, "dollars": 0}}, "greater than 0"),
        ({"scope": {"paths": [], "note": "", "extra": 1}}, "Extra inputs"),
        ({"surprise": 1}, "Unexpected method parameters"),
        ({"nativeCommand": "uv run 'tests/unit"}, "No closing quotation"),
    ],
)
def test_audit_create_refuses_bad_input(repo, state, overrides, match):
    root, _ = repo

    with pytest.raises(ValueError, match=match):
        create(make_bridge(state), root, **overrides)


def test_audit_create_names_an_unknown_prior_audit(repo, state):
    root, _ = repo

    with pytest.raises(BridgeNotFound, match="Unknown prior audit"):
        create(make_bridge(state), root, priorAuditId="aud-missing")


def test_audit_run_pins_the_inventory_and_drafts_the_cas_to_the_approval_gate(repo, state):
    root, revision = repo
    bridge = make_bridge(state, drafting_backend())
    audit_id = create(bridge, root)["id"]

    started = bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
    wait(bridge)

    assert set(started) == set(FIXTURE["auditRunStarted"])
    receipt = bridge.call("operation.get", {"operationId": "run-1"})
    assert receipt["status"] == "completed"
    assert set(receipt["result"]) == set(FIXTURE["auditCreated"])
    assert receipt["result"]["status"] == "awaiting_cas_approval"
    assert receipt["result"]["holdReason"] is None

    detail = bridge.call("audit.get", {"auditId": audit_id})
    assert set(detail) == set(FIXTURE["auditGet"])
    assert set(detail["meter"]) == set(FIXTURE["auditGet"]["meter"])
    assert detail["events"][0]["kind"] == "created"
    assert detail["budget"] == FIXTURE["auditGet"]["budget"]

    inventory = bridge.call("inventory.get", {"auditId": audit_id})
    assert inventory["revision"] == revision
    assert [(item["path"], item["kind"]) for item in inventory["items"]] == [
        ("src/queue.py", "code")
    ]
    record = bridge.call(
        "record.get", {"auditId": audit_id, "digest": detail["meter"]["inventory"]}
    )
    assert record["revision"] == revision


def test_inventory_and_records_refuse_what_is_not_pinned_or_unknown(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]

    with pytest.raises(BridgeNotFound, match="not pinned"):
        bridge.call("inventory.get", {"auditId": audit_id})
    with pytest.raises(BridgeNotFound, match="Unknown record"):
        bridge.call("record.get", {"auditId": audit_id, "digest": "a" * 64})
    with pytest.raises(BridgeNotFound, match="Unknown audit"):
        bridge.call("audit.get", {"auditId": "aud-missing"})


def test_audit_run_refuses_an_unknown_audit_before_the_operation_starts(state):
    bridge = make_bridge(state)

    with pytest.raises(BridgeNotFound, match="Unknown audit"):
        bridge.call("audit.run", {"operationId": "run-9", "auditId": "aud-missing"})
    assert not (state / "bridge-operations" / "run-9").exists()


def test_audit_run_conflicts_while_another_audit_run_is_in_progress(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    owner = running_audit_run(state, "run-0", audit_id)
    try:
        with pytest.raises(BridgeConflict) as conflict:
            bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
        assert conflict.value.operation_id == "run-0"
        assert conflict.value.audit_id == audit_id
    finally:
        owner.close()


def test_cancel_during_a_run_holds_it_before_it_pins_anything(repo, state):
    root, _ = repo
    started, release = threading.Event(), threading.Event()

    def blocked(audit, spent):
        started.set()
        release.wait(10)  # the run is live here, as it is while a model call is in flight
        return FakeBackend({})

    bridge = Bridge(state, audit_backend=blocked)
    audit_id = create(bridge, root)["id"]
    bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
    assert started.wait(10)

    bridge.call("audit.cancel", {"auditId": audit_id})
    release.set()
    wait(bridge)

    receipt = bridge.call("operation.get", {"operationId": "run-1"})
    assert receipt["result"]["holdReason"] == "Cancelled by the user"
    assert bridge.call("audit.get", {"auditId": audit_id})["meter"]["inventory"] is None


def test_cancelling_a_run_stops_the_calls_of_its_attached_backend():
    run = _AuditRun("aud-1")
    backend = FakeBackend({})
    run.attach(backend)

    run.cancel()

    assert run.reason is not None and backend.cancelled


def test_the_audit_methods_answer_over_the_wire(state):
    output = io.BytesIO()
    serve(
        state,
        io.BytesIO(b'{"id":1,"method":"audit.list","params":{}}\n'),
        output,
    )
    [response] = [json.loads(line) for line in output.getvalue().splitlines()]

    assert response == {"id": 1, "result": {"audits": []}}


def record_call(store, cost):
    """What ClaudeBackend journals for a settled call."""
    note = {"role": "generator", "task": "cas.draft", "model": "claude-haiku-5-5", "cost": cost}
    store.record_event("agent.call", note=json_bytes({**note, "status": "succeeded"}).decode())


def test_a_run_held_on_dollars_continues_after_set_budget_raises_the_cap(repo, state):
    root, _ = repo
    spent_seen = []

    def factory(audit, spent):
        spent_seen.append(spent)
        return drafting_backend(spent)

    bridge = Bridge(state, audit_backend=factory)
    audit_id = create(bridge, root)["id"]
    record_call(Store.open(state, audit_id), 5.0)  # a settled call that used the whole budget

    bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
    wait(bridge)
    held = bridge.call("operation.get", {"operationId": "run-1"})["result"]
    assert held["holdReason"] == "Dollar budget reached: $5.00 of $5.00 spent"
    assert spent_seen == [5.0]  # the backend starts from the journaled spend

    raised = bridge.call(
        "audit.setBudget", {"auditId": audit_id, "budget": {**BUDGET, "dollars": 10}}
    )
    assert set(raised) == set(FIXTURE["auditBudgetSet"])
    assert raised["status"] == "held"  # the hold stays until the audit is run again

    bridge.call("audit.run", {"operationId": "run-2", "auditId": audit_id})
    wait(bridge)
    resumed = bridge.call("operation.get", {"operationId": "run-2"})["result"]
    assert (
        resumed["status"] == "awaiting_cas_approval"
    )  # past the dollar cap, the draft runs to the gate
    assert bridge.call("audit.get", {"auditId": audit_id})["meter"]["inventory"] is not None


def test_set_budget_refuses_a_lower_budget_bad_values_and_a_running_audit(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]

    with pytest.raises(ValueError, match="can only be raised or kept"):
        bridge.call("audit.setBudget", {"auditId": audit_id, "budget": {**BUDGET, "dollars": 1}})
    with pytest.raises(ValueError, match="Invalid budget"):
        bridge.call("audit.setBudget", {"auditId": audit_id, "budget": {"dollars": 9}})
    with pytest.raises(BridgeNotFound, match="Unknown audit"):
        bridge.call("audit.setBudget", {"auditId": "aud-missing", "budget": BUDGET})

    owner = running_audit_run(state, "run-0", audit_id)
    try:
        with pytest.raises(BridgeConflict) as conflict:
            bridge.call(
                "audit.setBudget", {"auditId": audit_id, "budget": {**BUDGET, "dollars": 9}}
            )
        assert conflict.value.operation_id == "run-0"
    finally:
        owner.close()


def test_the_fixture_names_every_method_the_bridge_accepts():
    assert set(FULL["methods"]) == set(_ALLOWED)


@pytest.mark.parametrize("name", sorted(FULL["examples"]))
def test_every_fixture_example_is_read_as_a_json_object(name):
    assert isinstance(FULL["examples"][name], dict)


def test_the_audit_head_on_the_wire_has_the_fixture_keys(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    detail = bridge.call("audit.get", {"auditId": audit_id})
    assert set(detail["head"]) == set(FIXTURE["auditGet"]["head"])
    assert set(detail["meter"]) == set(FIXTURE["auditGet"]["meter"])


def test_cancel_without_a_live_run_is_a_conflict_with_a_plain_message(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    with pytest.raises(BridgeConflict, match="No audit run is in progress for this audit"):
        bridge.call("audit.cancel", {"auditId": audit_id})


def test_inventory_pages_are_slices_of_the_pinned_items(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
    wait(bridge)
    whole = bridge.call("inventory.get", {"auditId": audit_id})
    first = bridge.call("inventory.get", {"auditId": audit_id, "offset": 0, "limit": 1})
    assert first["total"] == whole["total"] == len(whole["items"]) >= 1
    assert first["items"] == whole["items"][:1]
    assert bridge.call("inventory.get", {"auditId": audit_id, "offset": 5000})["items"] == []
    for params in ({"offset": -1}, {"limit": 0}, {"limit": 1001}, {"offset": True}):
        with pytest.raises(ValueError):
            bridge.call("inventory.get", {"auditId": audit_id, **params})


def test_an_oversize_response_is_refused_as_too_large_on_the_wire(repo, state, monkeypatch):
    from hypertrial import bridge as bridge_module

    root, _ = repo
    bridge = make_bridge(state)
    create(bridge, root)
    create(bridge, root)
    monkeypatch.setattr(
        bridge_module, "MAX_MESSAGE", 400
    )  # the request fits; two audit summaries do not
    output = io.BytesIO()
    serve(state, io.BytesIO(b'{"id":1,"method":"audit.list","params":{}}\n'), output)
    error = json.loads(output.getvalue().splitlines()[-1])["error"]
    assert error["code"] == "too_large"


def test_audit_delete_refuses_a_live_run_and_removes_the_audit_once_the_run_is_over(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    owner = running_audit_run(state, "run-0", audit_id)
    try:
        with pytest.raises(BridgeConflict, match="is in progress") as conflict:
            bridge.call("audit.delete", {"auditId": audit_id})
        assert conflict.value.operation_id == "run-0"
        assert bridge.call("audit.get", {"auditId": audit_id})["id"] == audit_id
    finally:
        owner.close()

    assert bridge.call("audit.delete", {"auditId": audit_id}) is None
    assert bridge.call("audit.list", {}) == {"audits": []}
    with pytest.raises(BridgeNotFound, match="Unknown audit"):
        bridge.call("audit.get", {"auditId": audit_id})


def test_a_cancelled_audit_is_stopped_by_the_user_and_can_be_deleted(repo, state):
    root, _ = repo
    started, release = threading.Event(), threading.Event()

    def blocked(audit, spent):
        started.set()
        release.wait(10)
        return FakeBackend({})

    bridge = Bridge(state, audit_backend=blocked)
    audit_id = create(bridge, root)["id"]
    bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
    assert started.wait(10)
    with pytest.raises(BridgeConflict):
        bridge.call("audit.delete", {"auditId": audit_id})

    bridge.call("audit.cancel", {"auditId": audit_id})
    release.set()
    wait(bridge)

    [listed] = bridge.call("audit.list", {})["audits"]
    assert listed["status"] == "held" and listed["stoppedByUser"] is True
    bridge.call("audit.delete", {"auditId": audit_id})
    assert bridge.call("audit.list", {}) == {"audits": []}


def test_audit_delete_refuses_while_the_state_run_lock_is_held(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    with engine.run_lock(Store.open(state_directory(state), audit_id)):
        with pytest.raises(BridgeConflict, match="Another audit is running"):
            bridge.call("audit.delete", {"auditId": audit_id})
    assert bridge.call("audit.get", {"auditId": audit_id})["id"] == audit_id


def test_audit_delete_removes_the_exported_folder_too(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    audit_id = create(bridge, root)["id"]
    folder = state_directory(state) / "reports" / audit_id
    folder.mkdir(parents=True)
    (folder / "report.html").write_text("<h1>old</h1>")

    bridge.call("audit.delete", {"auditId": audit_id})

    assert not folder.exists()
    assert bridge.call("audit.list", {}) == {"audits": []}


def test_audit_delete_refuses_an_audit_that_is_the_basis_of_another(repo, state):
    root, _ = repo
    bridge = make_bridge(state)
    prior_id = create(bridge, root)["id"]
    later_id = create(bridge, root, priorAuditId=prior_id)["id"]

    with pytest.raises(BridgeConflict, match="basis of another audit"):
        bridge.call("audit.delete", {"auditId": prior_id})
    assert bridge.call("audit.get", {"auditId": prior_id})["id"] == prior_id

    bridge.call("audit.delete", {"auditId": later_id})
    bridge.call("audit.delete", {"auditId": prior_id})
    assert bridge.call("audit.list", {}) == {"audits": []}
