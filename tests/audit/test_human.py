"""The human gate on a CAS: the refusals of decision.prepare and decision.commit, the conditions checked again at commit, and
the life of a single-use token."""

import pytest
from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, git

from hypertrial import decision_store, decisions
from hypertrial.audit import engine, human
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import AuditBusy, Engine
from hypertrial.audit.human import Refused
from hypertrial.audit.records import Audit, AuditStatus, CasVersion
from hypertrial.audit.store import Store
from hypertrial.canonical import digest, json_bytes
from hypertrial.decisions import DecisionError

BUDGET = {"dollars": 5.0, "wall_clock_seconds": 3600, "scl_rounds": 3, "ivl_rounds": 5}
DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "Queue entries are returned in arrival order.",
            "kind": "observation",
            "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        }
    ],
    "coverage": [{"path": "src/queue.py", "claimIds": ["c1"]}],
}
QUALIFIED = {"verdict": "qualified", "blockingDefects": []}
EDIT = [
    {
        "op": "update_claim",
        "claim": {
            **DRAFT["claims"][0],
            "text": "Queue entries are returned in the order they arrived.",
        },
    }
]


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


@pytest.fixture
def store(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    audit = make_audit(repo=str(root), revision=commit(root), scope={"paths": []}, budget=BUDGET)
    return Store.create(tmp_path / "state", audit)


def run(store, backend):
    state = store.path.parent.parent
    engine_ = Engine(
        store,
        clock=lambda: 0.0,
        cancelled=lambda: None,
        approvals=engine.JournalApprovals(state, store.path.name),
    )
    return engine_.run(lambda audit, spent: backend)


def drafted(store):
    """A CAS qualified and awaiting its approval; returns its digest."""
    audit = run(
        store, FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    )
    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    return store.head().cas


def audit_status(store):
    return store.get(store.head().audit, Audit).status


def journal_entries(state):
    return decisions.read(state)


def test_a_second_edit_before_the_next_run_is_accepted(store):
    first = human.edit_cas(store, drafted(store), EDIT)
    second = human.edit_cas(store, first, EDIT)

    assert store.head().cas == second != first
    assert store.get(second, CasVersion).version == store.get(first, CasVersion).version + 1
    with pytest.raises(Refused):  # the superseded version is still refused
        human.edit_cas(store, first, EDIT)


def test_prepare_refuses_a_digest_that_is_no_longer_the_head(store, state):
    old = drafted(store)
    human.edit_cas(store, old, EDIT)
    run(
        store, FakeBackend({"cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    )  # the edited version is requalified

    with pytest.raises(Refused) as caught:
        human.prepare_decision(state, store, "cas.approval", old)

    assert caught.value.code == "stale"
    assert decision_store.pending_count(state) == 0  # no token was issued


def test_prepare_refuses_a_cas_version_that_is_not_qualified(store, state):
    drafted(store)
    edited = human.edit_cas(store, store.head().cas, EDIT)

    with pytest.raises(Refused, match="not qualified yet") as caught:
        human.prepare_decision(state, store, "cas.approval", edited)

    assert caught.value.code == "conflict"
    assert decision_store.pending_count(state) == 0


def test_prepare_refuses_a_stale_cas_version(store, state):
    digest_ = drafted(store)
    store.mark_stale(store.get(digest_, CasVersion).claims[0])

    with pytest.raises(Refused, match="stale") as caught:
        human.prepare_decision(state, store, "cas.approval", digest_)

    assert caught.value.code == "stale"


def test_prepare_and_commit_refuse_an_audit_that_has_moved_past_its_approval(store, state):
    digest_ = drafted(store)
    first = human.prepare_decision(state, store, "cas.approval", digest_)[0]
    second = human.prepare_decision(state, store, "cas.approval", digest_)[0]
    human.commit_decision(state, first, "approve-1")
    assert audit_status(store) is AuditStatus.DERIVING_FAS

    with pytest.raises(Refused, match="not awaiting CAS approval") as caught:
        human.prepare_decision(state, store, "cas.approval", digest_)
    assert caught.value.code == "conflict"

    with pytest.raises(Refused) as committed:
        human.commit_decision(state, second, "approve-2")
    assert committed.value.code == "conflict"
    assert [entry["requestId"] for entry in journal_entries(state)] == ["approve-1"]


def test_a_run_in_progress_refuses_a_prepare_and_a_commit_returns_its_token_to_pending(
    store, state
):
    digest_ = drafted(store)
    with engine.run_lock(store):
        with pytest.raises(AuditBusy):
            human.prepare_decision(state, store, "cas.approval", digest_)

    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest_)
    with engine.run_lock(store):
        with pytest.raises(AuditBusy):
            human.commit_decision(state, token, "approve-1")
    assert decision_store.pending_record(state, token) is not None  # the token can be used again
    assert journal_entries(state) == []

    human.commit_decision(state, token, "approve-1")
    assert [entry["requestId"] for entry in journal_entries(state)] == ["approve-1"]


def test_a_token_is_spent_by_its_commit(store, state):
    digest_ = drafted(store)
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest_)
    human.commit_decision(state, token, "approve-1")

    with pytest.raises(DecisionError) as spent:
        human.commit_decision(state, token, "approve-2")

    assert spent.value.code == "invalid_request"
    assert len(journal_entries(state)) == 1


def test_an_expired_token_is_refused_at_commit_and_journals_nothing(store, state, monkeypatch):
    digest_ = drafted(store)
    monkeypatch.setattr(decision_store, "TOKEN_SECONDS", -1)
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest_)

    with pytest.raises(DecisionError) as expired:
        human.commit_decision(state, token, "approve-1")

    assert expired.value.code == "invalid_request"
    assert journal_entries(state) == []
    assert audit_status(store) is AuditStatus.AWAITING_CAS_APPROVAL


def test_too_many_pending_approvals_refuse_a_new_prepare(store, state, monkeypatch):
    digest_ = drafted(store)
    monkeypatch.setattr(decision_store, "MAX_PENDING", 1)
    human.prepare_decision(state, store, "cas.approval", digest_)

    with pytest.raises(DecisionError, match="Too many decisions are pending") as caught:
        human.prepare_decision(state, store, "cas.approval", digest_)

    assert caught.value.code == "conflict"


@pytest.mark.parametrize("change", ["edited", "stale"])
def test_the_conditions_are_checked_again_at_commit(store, state, change):
    digest_ = drafted(store)
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest_)
    if change == "edited":
        human.edit_cas(store, digest_, EDIT)
    else:
        store.mark_stale(store.get(digest_, CasVersion).claims[0])
    status_before = audit_status(store)

    with pytest.raises(Refused) as refused:
        human.commit_decision(state, token, "approve-1")

    assert refused.value.code == "stale"
    assert journal_entries(state) == []  # nothing was journaled
    assert audit_status(store) is status_before
    assert decision_store.pending_record(state, token) is not None  # the token is pending again


def test_a_reused_request_id_refuses_the_commit_and_keeps_the_token_pending(store, state):
    digest_ = drafted(store)
    subject = {"auditId": store.path.name, "digest": "d" * 64}
    with decision_store.locked(state):
        decision_store.append(
            state,
            kind="review.complete",
            subject=subject,
            subject_digest=digest(json_bytes(subject)),
            choice="approve",
            request_id="approve-1",
            actor="duke_local_operator",
        )
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest_)

    with pytest.raises(DecisionError) as reused:
        human.commit_decision(state, token, "approve-1")

    assert reused.value.code == "conflict"
    assert decision_store.pending_record(state, token) is not None
    human.commit_decision(state, token, "approve-2")
    assert audit_status(store) is AuditStatus.DERIVING_FAS


def test_a_commit_finishes_an_approval_the_journal_already_holds(store, state):
    digest_ = drafted(store)
    subject = {"auditId": store.path.name, "digest": digest_}
    with decision_store.locked(state):
        decision_store.append(
            state,
            kind="cas.approval",
            subject=subject,
            subject_digest=digest(json_bytes(subject)),
            choice="approve",
            request_id="approve-1",
            actor="duke_local_operator",
        )
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest_)

    human.commit_decision(state, token, "approve-2")

    assert audit_status(store) is AuditStatus.DERIVING_FAS
    assert store.head().approved_cas == digest_
    assert [entry["requestId"] for entry in journal_entries(state)] == ["approve-1"]


def test_a_failed_status_move_returns_the_token_and_a_retry_journals_the_approval_once(
    store, state, monkeypatch
):
    digest = drafted(store)
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest)
    real_set_head = Store.set_head

    def fail_once(self, **changes):
        monkeypatch.setattr(Store, "set_head", real_set_head)
        raise OSError("disk full")

    monkeypatch.setattr(Store, "set_head", fail_once)
    with pytest.raises(OSError):
        human.commit_decision(state, token, "approve-1")
    assert [entry["kind"] for entry in journal_entries(state)] == [
        "cas.approval"
    ]  # journaled under the lock
    assert audit_status(store) is AuditStatus.AWAITING_CAS_APPROVAL

    human.commit_decision(
        state, token, "approve-2"
    )  # the token is pending again, and the journal is not written twice
    assert len(journal_entries(state)) == 1
    assert audit_status(store) is AuditStatus.DERIVING_FAS
    assert store.head().approved_cas == digest


def test_an_edit_that_breaks_a_reference_is_refused_as_an_invalid_request(store):
    digest = drafted(store)
    orphan = {**DRAFT["claims"][0], "id": "c2", "parent": "nope"}

    with pytest.raises(Refused) as refused:
        human.edit_cas(store, digest, [{"op": "add_claim", "claim": orphan}])

    assert refused.value.code == "invalid_request"
    assert "nope" in str(refused.value)
    assert store.head().cas == digest  # nothing was stored
