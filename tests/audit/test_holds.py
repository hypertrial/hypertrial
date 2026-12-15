"""The hold action of each kind of stop: what a person does about it, set where the hold is made."""

import pytest
from test_ivl import (
    BUDGET,
    QUEUE_PATH,
    Answering,
    FakeRunner,
    make_repo,
    new_store,
    run_engine,
    script,
)

from hypertrial.agent_claude import NO_KEY
from hypertrial.audit import engine, human, scl
from hypertrial.audit.agents import ClaudeBackend, FakeBackend, Settled
from hypertrial.audit.engine import Engine, Incomplete
from hypertrial.audit.records import Audit, AuditStatus, HoldAction


@pytest.fixture
def repo(tmp_path):
    return make_repo(tmp_path)


def stopped_by(store, backend, fake=None, steps=None, cancelled=lambda: None):
    state = store.path.parent.parent
    engine_ = Engine(
        store,
        clock=lambda: 0.0,
        cancelled=cancelled,
        approvals=engine.JournalApprovals(state, store.path.name),
        steps={**engine.DEFAULT_STEPS, **(steps or {})},
    )
    return engine_.run(lambda audit, spent: backend)


def test_a_spent_budget_holds_for_a_raised_budget(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "dollars": 0.5})

    audit = run_engine(store, Answering(script(), cost_per_call=1.0), FakeRunner())

    assert audit.status is AuditStatus.HELD
    assert audit.hold_action is HoldAction.RAISE_BUDGET


def test_a_scope_path_the_revision_lacks_holds_for_a_new_audit(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, paths=["nope"])

    audit = run_engine(store, Answering(script()), FakeRunner())

    assert audit.hold_reason == "Scope path is not in the pinned revision: nope"
    assert audit.hold_action is HoldAction.NEW_AUDIT


def test_a_failed_step_holds_for_a_resume(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def broken(ctx):
        raise RuntimeError("boom")

    audit = stopped_by(store, Answering(script()), steps={AuditStatus.DRAFTING_CAS: broken})

    assert audit.status is AuditStatus.HELD
    assert audit.hold_action is HoldAction.RESUME


def test_a_cancelled_run_holds_for_a_resume(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    audit = stopped_by(store, Answering(script()), cancelled=lambda: "Stopped by the test")

    assert audit.hold_reason == "Stopped by the test"
    assert audit.hold_action is HoldAction.RESUME


def test_an_incomplete_audit_holds_for_a_new_audit(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    audit = stopped_by(
        store,
        Answering(script()),
        steps={AuditStatus.DRAFTING_CAS: lambda ctx: Incomplete("the scope cannot be audited")},
    )

    assert audit.status is AuditStatus.INCOMPLETE
    assert audit.hold_action is HoldAction.NEW_AUDIT


def test_too_much_in_scope_text_holds_for_a_new_audit(repo, tmp_path, monkeypatch):
    root, revision = repo
    monkeypatch.setattr(scl, "MATERIAL_LIMIT", 10)
    store = new_store(tmp_path, root, revision)

    audit = run_engine(store, Answering(script()), FakeRunner())

    assert audit.status is AuditStatus.HELD
    assert "narrower scope" in audit.hold_reason
    assert audit.hold_action is HoldAction.NEW_AUDIT


class NoKey(FakeBackend):
    def send(self, role, task, system, prompt, schema, timeout_seconds):
        return Settled("failed", 0.0, "fake", error=NO_KEY, action=HoldAction.OPEN_SETTINGS)


def test_a_missing_api_key_holds_for_the_settings_page(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    audit = run_engine(store, NoKey({}), FakeRunner())

    assert audit.hold_reason == NO_KEY
    assert audit.hold_action is HoldAction.OPEN_SETTINGS


@pytest.mark.parametrize(
    "failure", [{"error": NO_KEY}, {"error": "invalid x-api-key", "credential_rejected": True}]
)
def test_the_claude_backend_reports_a_missing_or_rejected_key_as_an_open_settings_failure(failure):
    class Cap:
        spent_dollars = 0.0

        def run(self, system, prompt, schema, *, timeout_seconds, max_tokens, effort):
            return {"status": "failed", **failure}

    settled = ClaudeBackend("claude-haiku-5-5", Cap()).send(
        "generator", "cas.draft", "s", "p", {}, 60
    )

    assert settled.status == "failed" and settled.action is HoldAction.OPEN_SETTINGS


def test_a_hold_that_asks_for_a_new_specification_accepts_a_cas_edit(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    run_engine(
        store, Answering(script()), FakeRunner()
    )  # the CAS is drafted and waits for its approval
    head = store.head()
    held = Audit.model_validate(
        {
            **store.get(head.audit, Audit).model_dump(),
            "status": AuditStatus.HELD,
            "hold_reason": "The proposed specification amendment did not qualify",
            "hold_action": HoldAction.EDIT_SPECIFICATION,
            "resume_from": AuditStatus.VERIFYING,
        }
    )
    store.set_head(audit=store.put(held))

    edits = [
        {"op": "set_coverage", "path": QUEUE_PATH, "status": "mapped", "claimIds": ["c1"]},
    ]
    with pytest.raises(ValueError):
        human.edit_cas(store, head.cas, [{"op": "remove_claim", "id": "nope"}])
    human.edit_cas(store, head.cas, edits)

    edited = store.get(store.head().audit, Audit)
    assert edited.status is AuditStatus.DRAFTING_CAS and edited.hold_action is None
