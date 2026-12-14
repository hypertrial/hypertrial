"""The review, chat, tree and re-audit methods over the wire: their shapes and their refusal codes."""

import io
import json

import pytest
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, delta_from, git

from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.store import Store
from hypertrial.bridge import _TREE_LIMIT, Bridge, serve

BUDGET = {"dollars": 5, "wallClockSeconds": 3600, "sclRounds": 3, "ivlRounds": 5}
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


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


def init(root):
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")


@pytest.fixture
def repo(tmp_path):
    root = tmp_path / "repo"
    init(root)
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    revision = commit(root, "Add the queue")
    return root, revision


@pytest.fixture
def nested(tmp_path):
    root = tmp_path / "nested"
    init(root)
    (root / "src" / "a" / "b").mkdir(parents=True)
    (root / "README.md").write_text("readme\n")
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    (root / "src" / "a" / "b" / "deep.py").write_text("x = 1\n")
    return root, commit(root, "Nested files")


CHILD = {
    "claims": [
        *DRAFT["claims"],
        {
            "id": "c2",
            "text": "Queue entries are kept in one process.",
            "kind": "observation",
            "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
            "parent": "c1",
        },
    ],
    "coverage": [{"path": "src/queue.py", "claimIds": ["c1", "c2"]}],
}
INTENT = {
    "intent": "Arrival order survives a restart because the log is replayed in order.",
    "assumptions": ["the log is append-only"],
    "evidence": ["src/queue.py"],
}
UNCLEAR = {
    "question": "Does the queue keep arrival order across a restart?",
    "claimIds": ["c1"],
    "consequence": "Restarts would reorder the queue.",
    "material": True,
}


def bridge_with(state, answers):
    backend = FakeBackend(answers)
    return Bridge(state, audit_backend=lambda audit, spent: backend)


def audit_at_approval(state, root, answers=None, **overrides):
    """An audit drafted to the CAS approval gate, as a run leaves it."""
    bridge = bridge_with(
        state,
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            **(answers or {}),
        },
    )
    params = {
        "repo": str(root),
        "revision": "HEAD",
        "scope": {"paths": [], "note": ""},
        "model": "claude-haiku-5-5",
        "budget": BUDGET,
        **overrides,
    }
    audit_id = bridge.call("audit.create", params)["id"]
    bridge.call("audit.run", {"operationId": "run-1", "auditId": audit_id})
    for worker in list(bridge.workers.values()):
        worker.join(timeout=10)
    detail = bridge.call("audit.get", {"auditId": audit_id})
    assert detail["status"] == "awaiting_cas_approval", detail["holdReason"]
    return bridge, audit_id


def over_the_wire(state, method, params):
    """One request through serve, returning the single reply line."""
    request = json.dumps({"id": 1, "method": method, "params": params}).encode() + b"\n"
    output = io.BytesIO()
    serve(state, io.BytesIO(request), output)
    (line,) = [json.loads(text) for text in output.getvalue().splitlines() if text]
    return line


def test_repo_tree_lists_the_top_two_levels_of_the_commit_and_never_the_working_tree(nested, state):
    root, revision = nested
    (root / "untracked.txt").write_text("not committed\n")
    bridge = bridge_with(state, {})

    tree = bridge.call("repo.tree", {"repo": str(root), "revision": revision})

    assert tree["commit"] == revision
    assert tree["entries"] == [
        {"path": "README.md", "kind": "file"},
        {"path": "src", "kind": "dir"},
        {"path": "src/a", "kind": "dir"},
        {"path": "src/queue.py", "kind": "file"},
    ]


def test_repo_tree_caps_the_listing(tmp_path, state):
    root = tmp_path / "many"
    init(root)
    for index in range(_TREE_LIMIT + 10):
        (root / f"f{index:03}.txt").write_text("x\n")
    revision = commit(root, "Many files")

    tree = bridge_with(state, {}).call("repo.tree", {"repo": str(root), "revision": revision})

    assert len(tree["entries"]) == _TREE_LIMIT == 500


def test_a_decision_with_an_unknown_token_is_refused_as_invalid_request_on_the_wire(state):
    reply = over_the_wire(state, "decision.commit", {"token": "no-such-token", "requestId": "r-1"})

    assert reply["error"]["code"] == "invalid_request"


def prepared_approval(state, audit_id):
    digest = Store.open(state, audit_id).head().cas
    reply = over_the_wire(
        state, "decision.prepare", {"auditId": audit_id, "kind": "cas.approval", "digest": digest}
    )
    return reply["result"]["token"]


def test_a_used_decision_token_is_refused_as_invalid_request_on_the_wire(repo, state):
    root, _ = repo
    _, audit_id = audit_at_approval(state, root)
    token = prepared_approval(state, audit_id)
    first = over_the_wire(state, "decision.commit", {"token": token, "requestId": "r-1"})
    assert "result" in first, first

    reply = over_the_wire(state, "decision.commit", {"token": token, "requestId": "r-2"})

    assert reply["error"]["code"] == "invalid_request"


def test_an_expired_decision_token_is_refused_as_invalid_request_on_the_wire(
    repo, state, monkeypatch
):
    root, _ = repo
    _, audit_id = audit_at_approval(state, root)
    monkeypatch.setattr("hypertrial.decision_store.TOKEN_SECONDS", -60)
    token = prepared_approval(state, audit_id)
    monkeypatch.undo()

    reply = over_the_wire(state, "decision.commit", {"token": token, "requestId": "r-1"})

    assert reply["error"]["code"] == "invalid_request"
    assert Store.open(state, audit_id).head().approved_cas is None


def test_an_approval_of_a_digest_that_is_not_the_head_is_refused_as_stale_on_the_wire(repo, state):
    root, _ = repo
    _, audit_id = audit_at_approval(state, root)

    reply = over_the_wire(
        state,
        "decision.prepare",
        {"auditId": audit_id, "kind": "cas.approval", "digest": "f" * 64},
    )

    assert reply["error"]["code"] == "stale"


def test_a_cas_edit_that_makes_a_claim_its_own_ancestor_is_refused_with_a_plain_message(
    repo, state
):
    root, _ = repo
    bridge, audit_id = audit_at_approval(state, root, {"cas.draft": CHILD})
    head = bridge.call("audit.get", {"auditId": audit_id})["head"]["cas"]
    looped = {**CHILD["claims"][0], "parent": "c2"}  # c2 already has c1 as its parent

    reply = over_the_wire(
        state,
        "cas.edit",
        {
            "auditId": audit_id,
            "baseDigest": head,
            "edits": [{"op": "update_claim", "claim": looped}],
        },
    )

    assert reply["error"]["code"] == "invalid_request"
    assert "its own ancestor" in reply["error"]["message"]


def test_cas_get_exposes_the_assumptions_of_a_resolved_held_item(repo, state):
    root, _ = repo
    answers = {
        "cas.refine": delta_from(
            DRAFT,
            {
                **DRAFT,
                "claims": [
                    {
                        **DRAFT["claims"][0],
                        "text": "Queue entries are returned in arrival order, oldest first.",
                    }
                ],
            },
        ),
        "cas.challenge": NO_HITS,
        "cas.qualify": [
            {"verdict": "qualified", "unclearIntent": [UNCLEAR], "blockingDefects": []},
            {"verdict": "qualified", "blockingDefects": []},
        ],
        "intent.infer": INTENT,
        "intent.judge": {"verdict": "supported", "notes": ""},
    }
    bridge, audit_id = audit_at_approval(state, root, answers)
    digest = bridge.call("audit.get", {"auditId": audit_id})["head"]["cas"]

    view = bridge.call("cas.get", {"auditId": audit_id, "digest": digest})

    assert view["held"][0]["resolution"] == INTENT["intent"]
    assert view["held"][0]["assumptions"] == ["the log is append-only"]


def test_a_re_audit_shows_its_prior_audit_on_the_detail(repo, state):
    root, revision = repo
    bridge, prior_id = audit_at_approval(state, root)

    new_id = bridge.call(
        "audit.create",
        {
            "repo": str(root),
            "revision": revision,
            "scope": {"paths": [], "note": ""},
            "model": "claude-haiku-5-5",
            "budget": BUDGET,
            "priorAuditId": prior_id,
        },
    )["id"]
    detail = bridge.call("audit.get", {"auditId": new_id})

    assert detail["prior"] == {"auditId": prior_id, "revision": revision}
    assert detail["report"] is None
    assert bridge.call("audit.get", {"auditId": prior_id})["prior"] is None


def test_chat_answers_over_the_wire_and_the_thread_is_read_back(repo, state):
    root, _ = repo
    bridge, audit_id = audit_at_approval(
        state, root, {"chat.answer": {"reply": "Arrival order is the only claim."}}
    )

    sent = bridge.call("chat.send", {"auditId": audit_id, "message": "What is claimed?"})
    history = bridge.call("chat.history", {"auditId": audit_id})

    assert sent == {"reply": "Arrival order is the only claim.", "links": []}
    assert [turn["role"] for turn in history["turns"]] == ["human", "assistant"]
    assert history["turns"][0]["text"] == "What is claimed?"
