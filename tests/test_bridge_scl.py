"""The human gate on the bridge: cas.get, cas.edit, decision.prepare and decision.commit over a drafted CAS."""

import json
from pathlib import Path

import pytest
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, git
from test_bridge_audit import create, drafting_backend, wait

from hypertrial.audit.agents import FakeBackend
from hypertrial.bridge import Bridge, BridgeNotFound
from hypertrial.decisions import read
from hypertrial.state import state_directory

FIXTURE = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v3.json").read_text())[
    "examples"
]
QUALIFIED = {"verdict": "qualified", "blockingDefects": []}
CLAIM = {
    "id": "c1",
    "text": "Queue entries are returned in arrival order.",
    "kind": "observation",
    "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
    "examples": CLAIM_EXAMPLES,
}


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
    revision = commit(root)
    git(root, "branch", "feature")  # create() audits the feature branch by default
    return root, revision


def run_audit(bridge, audit_id, operation):
    bridge.call("audit.run", {"operationId": operation, "auditId": audit_id})
    wait(bridge)
    return bridge.call("operation.get", {"operationId": operation})["result"]


def drafted(state, root):
    """An audit run to awaiting_cas_approval, with the CAS qualified and unapproved."""
    bridge = Bridge(state, audit_backend=lambda audit, spent: drafting_backend(spent))
    audit_id = create(bridge, root)["id"]
    result = run_audit(bridge, audit_id, "run-1")
    assert result["status"] == "awaiting_cas_approval", result
    return bridge, audit_id


def test_cas_get_reads_the_head_cas_as_qualified_and_unapproved(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)

    view = bridge.call("cas.get", {"auditId": audit_id})

    assert view["approved"] is False and view["stale"] is False
    assert [claim["id"] for claim in view["claims"]] == ["c1"]
    with pytest.raises(BridgeNotFound, match="Unknown CAS version"):
        bridge.call("cas.get", {"auditId": audit_id, "digest": "0" * 64})


def test_decision_prepare_refuses_any_kind_but_a_cas_approval_or_a_review(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)
    digest = bridge.call("cas.get", {"auditId": audit_id})["digest"]

    with pytest.raises(ValueError, match="Unsupported decision kind"):
        bridge.call("decision.prepare", {"auditId": audit_id, "kind": "made.up", "digest": digest})


def test_an_approval_is_journaled_once_and_moves_the_audit_to_deriving_fas(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)
    digest = bridge.call("cas.get", {"auditId": audit_id})["digest"]

    prepared = bridge.call(
        "decision.prepare", {"auditId": audit_id, "kind": "cas.approval", "digest": digest}
    )
    committed = bridge.call(
        "decision.commit", {"token": prepared["token"], "requestId": "approve-1"}
    )

    assert committed["status"] == "deriving_fas"
    assert bridge.call("cas.get", {"auditId": audit_id})["approved"] is True
    entries = read(state_directory(state))
    assert [(entry["kind"], entry["choice"]) for entry in entries] == [("cas.approval", "approve")]
    with pytest.raises(ValueError):  # the token is spent by its commit
        bridge.call("decision.commit", {"token": prepared["token"], "requestId": "approve-2"})


def test_cas_edit_refuses_a_base_that_is_not_the_head(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)

    with pytest.raises(ValueError, match="changed since"):
        bridge.call("cas.edit", {"auditId": audit_id, "baseDigest": "f" * 64, "edits": []})


def test_a_human_edit_is_requalified_before_it_can_be_approved(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)
    base = bridge.call("cas.get", {"auditId": audit_id})["digest"]
    edit = {
        "op": "update_claim",
        "claim": {**CLAIM, "text": "Queue entries are ordered by arrival."},
    }

    edited = bridge.call("cas.edit", {"auditId": audit_id, "baseDigest": base, "edits": [edit]})

    assert edited["digest"] != base and edited["approved"] is False
    with pytest.raises(ValueError):  # the edited version is not qualified yet
        bridge.call(
            "decision.prepare",
            {"auditId": audit_id, "kind": "cas.approval", "digest": edited["digest"]},
        )

    bridge = Bridge(
        state,
        audit_backend=lambda audit, spent: FakeBackend(
            {"cas.challenge": NO_HITS, "cas.qualify": QUALIFIED}
        ),
    )
    assert run_audit(bridge, audit_id, "run-2")["status"] == "awaiting_cas_approval"
    requalified = bridge.call("cas.get", {"auditId": audit_id})["digest"]
    assert (
        requalified != edited["digest"]
    )  # the qualification is stored as a new record of the same version
    prepared = bridge.call(
        "decision.prepare",
        {"auditId": audit_id, "kind": "cas.approval", "digest": requalified},
    )
    assert prepared["summary"]["digest"] == requalified


def test_the_live_wire_has_the_shapes_the_fixture_names(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)
    view = bridge.call("cas.get", {"auditId": audit_id})
    assert set(view) == set(FIXTURE["casView"])
    assert set(view["claims"][0]) == set(FIXTURE["casView"]["claims"][0])
    prepared = bridge.call(
        "decision.prepare", {"auditId": audit_id, "kind": "cas.approval", "digest": view["digest"]}
    )
    assert set(prepared) == set(FIXTURE["decisionPrepared"])
    assert set(prepared["summary"]) == set(FIXTURE["decisionPrepared"]["summary"])
    committed = bridge.call(
        "decision.commit", {"token": prepared["token"], "requestId": "approve-1"}
    )
    assert set(committed) == set(FIXTURE["decisionCommitted"])


def test_a_refused_approval_reaches_the_wire_with_its_code_and_journals_nothing(repo, state):
    root, _ = repo
    bridge, audit_id = drafted(state, root)
    digest = bridge.call("cas.get", {"auditId": audit_id})["digest"]
    prepared = bridge.call(
        "decision.prepare", {"auditId": audit_id, "kind": "cas.approval", "digest": digest}
    )
    bridge.call("cas.edit", {"auditId": audit_id, "baseDigest": digest, "edits": []})

    with pytest.raises(
        ValueError
    ) as stale:  # the token was prepared for a version that is no longer head
        bridge.call("decision.commit", {"token": prepared["token"], "requestId": "approve-1"})
    assert stale.value.code == "stale"
    assert read(state_directory(state)) == []

    with pytest.raises(ValueError) as unqualified:  # the edited version has not been requalified
        bridge.call(
            "decision.prepare",
            {
                "auditId": audit_id,
                "kind": "cas.approval",
                "digest": bridge.call("cas.get", {"auditId": audit_id})["digest"],
            },
        )
    assert unqualified.value.code == "conflict"
