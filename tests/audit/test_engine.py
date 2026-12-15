"""The audit engine through fake steps and a scripted backend: the stop conditions, resume, crash recovery and the Start node."""

import fcntl
import json
import threading
import time
from dataclasses import replace
from datetime import UTC, datetime

import pytest
from builders import audit as make_audit
from builders import claim
from helpers import commit, git

from hypertrial import decision_store
from hypertrial.audit import engine
from hypertrial.audit.agents import AgentStop, FakeBackend, Settled, Source
from hypertrial.audit.engine import (
    AuditBusy,
    Context,
    Engine,
    Hold,
    Meter,
    Request,
    Running,
    read_meter,
)
from hypertrial.audit.records import Audit, AuditStatus, Budget, HoldAction, Inventory, Scope
from hypertrial.audit.store import Store
from hypertrial.canonical import digest as digest_of
from hypertrial.canonical import json_bytes
from hypertrial.state import write_record

DRAFTING = AuditStatus.DRAFTING_CAS
WAITING = AuditStatus.AWAITING_CAS_APPROVAL
HELD = AuditStatus.HELD
BUDGET = {"dollars": 5.0, "wall_clock_seconds": 3600, "scl_rounds": 3, "ivl_rounds": 5}


class Clock:
    """A monotonic clock that a test advances; the engine reads it in seconds."""

    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now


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
    (root / "README.md").write_text("# Queue\n")
    return root, commit(root)


def make_store(state, root, revision, *, paths=(), budget=None):
    audit = make_audit(
        repo=str(root),
        revision=revision,
        scope={"paths": list(paths)},
        budget=budget or BUDGET,
    )
    return Store.create(state, audit)


@pytest.fixture
def store(state, repo):
    root, revision = repo
    return make_store(state, root, revision)


def approvals_for(store):
    """The decision journal of the state directory that holds the store."""
    return engine.JournalApprovals(store.path.parent.parent, store.path.name)


def run_engine(store, clock, *, backend=None, steps=None, cancelled=lambda: False):
    merged = {**engine.DEFAULT_STEPS, **(steps or {})}
    backend = backend or FakeBackend({})

    def make_backend(audit, spent):
        backend._spent = (
            spent  # the engine hands the backend the settled spend the run resumes from
        )
        return backend

    stop = lambda: engine.CANCELLED if cancelled() else None  # noqa: E731
    engine_ = Engine(
        store, clock=clock, cancelled=stop, approvals=approvals_for(store), steps=merged
    )
    return engine_.run(make_backend)


def _audit(store):
    return store.get(store.head().audit, Audit)


def kinds(store):
    return [event.kind for event in store.events()]


def test_start_pins_the_inventory_and_a_fake_step_rests_the_audit_at_a_waiting_status(store):
    def draft(ctx: Context):
        ctx.put(claim())
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: draft})

    assert audit.status is WAITING and audit.hold_reason is None
    assert store.get(store.head().audit, Audit) == audit
    meter = read_meter(store)
    assert meter.running is None and meter.inventory is not None
    pinned = store.get(meter.inventory, Inventory)
    assert {item.path for item in pinned.items} == {"README.md", "src/queue.py"}
    assert kinds(store) == ["created", "step", "step"]


def test_cancel_holds_the_audit_and_a_later_run_resumes_from_the_status_it_held_from(store):
    flag = {"cancelled": False}

    def draft(ctx: Context):
        ctx.put(claim(id="c1"))
        flag["cancelled"] = True  # the cancel lands during this step
        return DRAFTING

    audit = run_engine(store, Clock(), steps={DRAFTING: draft}, cancelled=lambda: flag["cancelled"])
    assert audit.status is HELD and audit.hold_reason == "Cancelled by the user"
    assert _audit(store).resume_from is DRAFTING

    def finish(ctx: Context):
        ctx.put(claim(id="c2"))
        return WAITING

    flag["cancelled"] = False
    audit = run_engine(
        store, Clock(), steps={DRAFTING: finish}, cancelled=lambda: flag["cancelled"]
    )
    assert audit.status is WAITING and audit.hold_reason is None
    meter = read_meter(store)
    assert _audit(store).resume_from is None and meter.running is None
    assert "resumed" in kinds(store)


def test_the_round_cap_holds_the_loop_once_its_rounds_are_used(state, repo):
    root, revision = repo
    store = make_store(state, root, revision, budget={**BUDGET, "scl_rounds": 2})
    calls = []

    def again(ctx: Context):
        calls.append(1)
        ctx.put(claim(id=f"c{len(calls)}"))
        ctx.use_round()
        return DRAFTING

    audit = run_engine(store, Clock(), steps={DRAFTING: again})

    assert audit.status is HELD
    assert audit.hold_reason == "Claims round limit reached: 2 rounds used"
    assert len(calls) == 2


def test_two_steps_in_a_row_that_record_nothing_new_hold_the_audit_as_no_progress(store):
    calls = []

    def idle(ctx: Context):
        calls.append(1)
        return DRAFTING

    audit = run_engine(store, Clock(), steps={DRAFTING: idle})

    assert audit.status is HELD
    assert audit.hold_reason.startswith("No progress: 2 steps in a row recorded nothing new")
    assert len(calls) == 2


def test_the_dollar_budget_holds_before_the_step_that_would_start_past_it(store):
    backend = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=2.0)

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"n": len(backend.calls)}, schema={})
        ctx.put(claim(id=f"c{len(backend.calls)}"))
        return DRAFTING

    audit = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})

    assert audit.status is HELD
    assert (
        audit.hold_reason
        == "One cas.draft call may cost up to $2.00, more than the $1.00 left of the budget: raise the budget or narrow the scope"
    )
    assert (
        len(backend.calls) == 2
    )  # the third call would not fit under the budget, so it is never sent


def test_the_wall_clock_budget_holds_once_the_run_has_used_it(state, repo):
    root, revision = repo
    store = make_store(state, root, revision, budget={**BUDGET, "wall_clock_seconds": 100})
    clock = Clock()
    calls = []

    def slow(ctx: Context):
        calls.append(1)
        clock.now += 40
        ctx.put(claim(id=f"c{len(calls)}"))
        return DRAFTING

    audit = run_engine(store, clock, steps={DRAFTING: slow})

    assert audit.status is HELD
    assert audit.hold_reason == "Wall-clock budget reached: 120 of 100 seconds used"
    assert len(calls) == 3


def test_an_agent_stop_from_a_step_holds_the_audit_with_its_reason(store):
    def draft(ctx: Context):
        raise AgentStop("The Claude API key is not set")

    audit = run_engine(store, Clock(), steps={DRAFTING: draft})

    assert audit.status is HELD and audit.hold_reason == "The Claude API key is not set"
    assert _audit(store).resume_from is DRAFTING


def test_a_hold_returned_by_a_step_keeps_its_plain_reason(store):
    def draft(ctx: Context):
        return Hold("The Discriminator found no evidence for the intent")

    audit = run_engine(store, Clock(), steps={DRAFTING: draft})

    assert audit.status is HELD
    assert audit.hold_reason == "The Discriminator found no evidence for the intent"


def test_a_scope_path_the_revision_lacks_holds_the_audit_at_start(state, repo):
    root, revision = repo
    store = make_store(state, root, revision, paths=["nope"])

    audit = run_engine(store, Clock())

    assert audit.status is HELD
    assert audit.hold_reason == "Scope path is not in the pinned revision: nope"
    assert read_meter(store).inventory is None


def test_a_scope_directory_counts_as_present_and_the_pinned_inventory_is_kept(state, repo):
    root, revision = repo
    store = make_store(state, root, revision, paths=["src"])

    audit = run_engine(store, Clock(), steps={DRAFTING: lambda ctx: Hold("stop here")})

    assert read_meter(store).inventory is not None
    assert audit.status is HELD and audit.hold_reason == "stop here"


def test_a_run_that_never_returned_is_interrupted_and_the_next_run_resumes_it(store):
    def crash(ctx: Context):
        raise Interrupted  # the run never returns, so its marker stays set

    with pytest.raises(Interrupted):
        run_engine(store, Clock(), steps={DRAFTING: crash})
    assert read_meter(store).running is not None

    def finish(ctx: Context):
        ctx.put(claim())
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: finish})

    assert audit.status is WAITING
    assert "interrupted" in kinds(store)
    assert read_meter(store).running is None


def test_spend_and_elapsed_time_persist_across_engine_instances(store):
    clock = Clock()
    flag = {"cancelled": False}

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"run": 1}, schema={})
        ctx.put(claim(id="c1"))
        clock.now += 10
        flag["cancelled"] = True
        return DRAFTING

    first = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=1.5)
    run_engine(
        store,
        clock,
        backend=first,
        steps={DRAFTING: draft},
        cancelled=lambda: flag["cancelled"],
    )
    assert read_meter(store).spent == pytest.approx(1.5)
    assert read_meter(store).elapsed == pytest.approx(10)

    def finish(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"run": 2}, schema={})
        ctx.put(claim(id="c2"))
        clock.now += 10
        return WAITING

    flag["cancelled"] = False
    second = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=1.5)
    audit = run_engine(
        store,
        clock,
        backend=second,
        steps={DRAFTING: finish},
        cancelled=lambda: flag["cancelled"],
    )

    assert audit.status is WAITING
    assert read_meter(store).spent == pytest.approx(3.0)
    assert read_meter(store).elapsed == pytest.approx(20)


def test_a_second_run_is_refused_while_another_holds_the_state_directory_lock(store):
    with (store.path.parent / engine.LOCK).open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with pytest.raises(AuditBusy, match="Another audit is running"):
            run_engine(store, Clock())


def test_create_audit_pins_a_branch_to_its_full_commit_and_stores_it(state, repo):
    root, revision = repo
    git(root, "branch", "feature")
    scope = Scope(paths=[], note="")
    budget = Budget(dollars=5.0, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5)

    audit = engine.create_audit(state, root, "feature", scope, "claude-haiku-5-5", budget)

    assert audit.revision == revision and audit.status is DRAFTING
    assert Store.open(state, audit.id).head().audit


def test_create_audit_refuses_an_unknown_revision(state, repo):
    root, _ = repo
    scope = Scope(paths=[], note="")
    budget = Budget(dollars=5.0, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5)

    with pytest.raises(ValueError, match="Unknown or ambiguous revision: nope"):
        engine.create_audit(state, root, "nope", scope, "claude-haiku-5-5", budget)


def test_create_audit_refuses_a_name_that_is_both_a_branch_and_a_tag(state, repo):
    root, _ = repo
    git(root, "branch", "release")
    git(root, "tag", "release")
    scope = Scope(paths=[], note="")
    budget = Budget(dollars=5.0, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5)

    with pytest.raises(ValueError, match="Ambiguous revision: release"):
        engine.create_audit(state, root, "release", scope, "claude-haiku-5-5", budget)


def test_create_audit_pins_the_commit_even_with_uncommitted_changes(state, repo):
    root, revision = repo
    (root / "README.md").write_text("# edited, not committed\n")
    scope = Scope(paths=[], note="")
    budget = Budget(dollars=5.0, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5)

    audit = engine.create_audit(state, root, "HEAD", scope, "claude-haiku-5-5", budget)

    assert audit.revision == revision


def record_call(store, cost):
    """What ClaudeBackend journals for a settled call."""
    note = {"role": "generator", "task": "cas.draft", "model": "claude-haiku-5-5", "cost": cost}
    store.record_event("agent.call", note=json_bytes({**note, "status": "succeeded"}).decode())


class UsageBackend(FakeBackend):
    """A FakeBackend that reports the measurements ClaudeBackend reports."""

    def send(self, *args, **kwargs):
        return replace(
            super().send(*args, **kwargs),
            effort="low",
            input_tokens=7,
            output_tokens=5,
            first_delta_seconds=0.25,
        )


def journal_one_call(store, backend):
    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={}, schema={})
        return WAITING

    run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    [note] = [json.loads(e.note) for e in store.events() if e.kind == "agent.call"]
    return note


def test_an_agent_call_journals_the_usage_its_backend_reports(store):
    note = journal_one_call(store, UsageBackend({"cas.draft": {"ok": True}}, cost_per_call=0.5))
    assert (note["input_tokens"], note["output_tokens"], note["first_delta_seconds"]) == (
        7,
        5,
        0.25,
    )
    assert note["effort"] == "low"


def test_a_call_no_caller_can_divide_is_sent_again_after_it_ran_out_of_tokens(store):
    class Limited(FakeBackend):
        def send(self, *args, **kwargs):
            return replace(super().send(*args, **kwargs), out_of_tokens=True)

    failing = Limited({"cas.draft": [AgentStop("ran out")]}, cost_per_call=0.5)
    assert journal_one_call(store, failing)["out_of_tokens"] is True
    held = store.get(store.head().audit, Audit)
    assert held.status is AuditStatus.HELD
    assert held.hold_reason == "ran out; resuming sends this call again"

    backend = FakeBackend({"cas.draft": {"ok": True}}, spent=0.5)

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={}, schema={})
        return WAITING

    run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert len(backend.calls) == 1


def test_an_agent_call_from_a_fake_backend_journals_no_usage(store):
    note = journal_one_call(store, FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=0.5))
    assert not {"effort", "input_tokens", "output_tokens", "first_delta_seconds"} & note.keys()


def test_a_journal_without_usage_keys_still_sums_spend(store):
    record_call(store, 0.25)
    assert engine.settled_spend(store, read_meter(store)) == pytest.approx(0.25)


def test_a_run_held_on_dollars_continues_after_its_budget_is_raised(store):
    backend = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=2.0)

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"n": len(backend.calls)}, schema={})
        ctx.put(claim(id=f"c{len(backend.calls)}"))
        return DRAFTING

    held = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert held.status is HELD
    assert (
        held.hold_reason
        == "One cas.draft call may cost up to $2.00, more than the $1.00 left of the budget: raise the budget or narrow the scope"
    )

    engine.set_budget(
        store, Budget(dollars=10.0, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5)
    )

    later = FakeBackend(
        {"cas.draft": {"ok": True}},
        spent=engine.settled_spend(store, read_meter(store)),
        cost_per_call=2.0,
    )

    def finish(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"n": len(backend.calls)}, schema={})
        ctx.put(claim(id="done"))
        return WAITING

    audit = run_engine(store, Clock(), backend=later, steps={DRAFTING: finish})
    assert audit.status is WAITING
    assert read_meter(store).spent == pytest.approx(6.0)


def test_a_budget_change_only_raises_or_keeps_and_is_refused_while_a_run_holds_the_lock(store):
    def budget(**changes):
        return Budget(
            **{
                "dollars": 5.0,
                "wall_clock_seconds": 3600,
                "scl_rounds": 3,
                "ivl_rounds": 5,
                **changes,
            }
        )

    with pytest.raises(ValueError, match="dollar budget can only be raised or kept"):
        engine.set_budget(store, budget(dollars=4.0))
    with pytest.raises(ValueError, match="specification round budget can only be raised or kept"):
        engine.set_budget(store, budget(scl_rounds=2))
    with (store.path.parent / engine.LOCK).open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with pytest.raises(AuditBusy) as busy:
            engine.set_budget(store, budget(dollars=9.0))
        assert busy.value.code == "conflict"
    assert engine.set_budget(store, budget(dollars=9.0)).budget.dollars == 9.0


def test_a_call_that_settled_after_the_last_meter_write_counts_after_a_crash(state, repo):
    root, revision = repo
    store = make_store(state, root, revision, budget={**BUDGET, "dollars": 2.5})
    record_call(store, 1.0)  # settled before the last meter write
    write_record(
        store.path / "meter.json",
        json_bytes(
            Meter(
                spent=1.0,
                running=Running(pid=999999, since=datetime(2026, 12, 11, tzinfo=UTC)),
            ).model_dump(mode="json")
        ),
    )
    record_call(store, 2.0)  # settled after it, and then the process died
    assert engine.settled_spend(store, read_meter(store)) == pytest.approx(3.0)

    # The bridge passes the settled spend as the backend's starting spend, as it does here.
    audit = run_engine(
        store,
        Clock(),
        backend=FakeBackend({}, spent=engine.settled_spend(store, read_meter(store))),
    )

    assert audit.status is HELD
    assert audit.hold_reason == "Dollar budget reached: $3.00 of $2.50 spent"
    assert "interrupted" in kinds(store)


def test_create_audit_refuses_an_unknown_prior_audit(state, repo):
    root, _ = repo
    scope = Scope(paths=[], note="")
    budget = Budget(dollars=5.0, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5)

    with pytest.raises(FileNotFoundError):
        engine.create_audit(
            state, root, "HEAD", scope, "claude-haiku-5-5", budget, prior="aud-missing"
        )


class Interrupted(BaseException):
    """Stands in for a process that dies mid-step: not an Exception, so the engine does not catch it."""


def test_a_crash_while_saving_a_resume_keeps_the_resume_point_for_the_next_run(store, monkeypatch):
    run_engine(store, Clock(), steps={DRAFTING: lambda ctx: Hold("wait")})
    assert _audit(store).status is HELD and _audit(store).resume_from is DRAFTING
    real_set_head = Store.set_head
    failures = iter([OSError("disk full")])

    def flaky_set_head(self, **changes):
        error = next(failures, None)
        if error is not None:
            raise error
        return real_set_head(self, **changes)

    monkeypatch.setattr(Store, "set_head", flaky_set_head)
    with pytest.raises(OSError):
        run_engine(store, Clock(), steps={DRAFTING: lambda ctx: WAITING})
    audit = run_engine(store, Clock(), steps={DRAFTING: lambda ctx: WAITING})
    assert audit.status is WAITING and audit.resume_from is None


@pytest.mark.parametrize(
    "returned",
    [AuditStatus.HELD, AuditStatus.INTERRUPTED, AuditStatus.INCOMPLETE, AuditStatus.PUBLISHED],
)
def test_a_step_cannot_return_a_status_its_edges_do_not_allow(store, returned):
    audit = run_engine(store, Clock(), steps={DRAFTING: lambda ctx: returned})
    assert audit.status is HELD and audit.hold_reason == "Step returned an invalid transition"


def test_a_step_that_raises_holds_the_audit_with_its_type_and_message(store):
    def broken(ctx: Context):
        raise KeyError("missing field " + "x" * 400)

    audit = run_engine(store, Clock(), steps={DRAFTING: broken})
    assert audit.status is HELD
    assert audit.hold_reason.startswith("Step failed: KeyError: 'missing field ")
    assert len(audit.hold_reason) <= len("Step failed: KeyError: ") + 300


def test_a_step_that_stores_the_same_record_again_is_a_stall(store):
    calls = []

    def again(ctx: Context):
        calls.append(ctx.put(claim(id="c1")))
        return DRAFTING

    audit = run_engine(store, Clock(), steps={DRAFTING: again})
    assert audit.status is HELD
    assert audit.hold_reason.startswith("No progress: 2 steps in a row recorded nothing new")
    assert len(calls) == 3  # the first store is progress; the two repeats are the stall


def test_a_step_that_asks_stops_before_the_call_that_would_pass_the_dollar_budget(store):
    backend = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=2.0)

    def many(ctx: Context):
        for _ in range(4):
            ctx.ask("generator", "cas.draft", artifact={}, schema={})
        return DRAFTING

    audit = run_engine(store, Clock(), backend=backend, steps={DRAFTING: many})
    assert (
        audit.hold_reason
        == "One cas.draft call may cost up to $2.00, more than the $1.00 left of the budget: raise the budget or narrow the scope"
    )
    assert (
        len(backend.calls) == 2
    )  # the third call would not fit under the budget, so it is never sent


def test_a_crash_after_paid_answers_replays_them_on_resume_and_pays_only_for_new_asks(store):
    first = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=1.0)

    def two_then_crash(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"n": 1}, schema={})
        ctx.ask("generator", "cas.draft", artifact={"n": 2}, schema={})
        raise Interrupted

    with pytest.raises(Interrupted):
        run_engine(store, Clock(), backend=first, steps={DRAFTING: two_then_crash})
    assert len(first.calls) == 2

    second = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=1.0)

    def three(ctx: Context):
        for n in (1, 2, 3):
            ctx.ask("generator", "cas.draft", artifact={"n": n}, schema={})
        return WAITING

    audit = run_engine(store, Clock(), backend=second, steps={DRAFTING: three})
    assert audit.status is WAITING
    assert len(second.calls) == 1 and '"n":3' in second.calls[0].prompt  # only n=3 was sent

    assert kinds(store).count("agent.replay") == 2
    assert read_meter(store).spent == pytest.approx(3.0)


def test_discriminators_are_given_only_the_artifact_and_its_sources(store):
    def judge(ctx: Context):
        ctx.ask(
            "discriminator", "cas.qualify", artifact={}, schema={}, notes="a generator's reasoning"
        )
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: judge})
    assert audit.hold_reason.startswith("Step failed: ValueError: A discriminator is given only")


def test_a_source_must_be_in_the_pinned_inventory(store):
    seen = {}

    def read(ctx: Context):
        seen["src"] = ctx.source("src/queue.py", (1, 1)).text
        with pytest.raises(ValueError, match="not in the pinned inventory"):
            ctx.source("../../etc/passwd")
        return WAITING

    run_engine(store, Clock(), steps={DRAFTING: read})
    assert seen["src"]


def test_a_torn_final_journal_line_is_logged_and_not_counted(store):
    from hypertrial.audit.store import EVENTS

    with (store.path / EVENTS).open("ab") as journal:
        journal.write(b'{"at":')
    audit = run_engine(store, Clock(), steps={DRAFTING: lambda ctx: WAITING})
    assert audit.status is WAITING
    assert "journal.torn" in kinds(store)
    assert read_meter(store).spent == 0.0


def test_deriving_fas_is_refused_until_the_cas_is_approved_qualified_fresh_and_decided(
    store, monkeypatch
):
    from builders import cas as make_cas

    from hypertrial.audit.records import Qualification, QualStatus

    eng = Engine(store, clock=Clock(), cancelled=lambda: None, approvals=approvals_for(store))

    def put_cas(**changes):
        digest = store.put(make_cas(**changes))
        store.set_head(cas=digest)
        return digest

    store.set_head(cas=put_cas())
    assert (
        eng._gate(AuditStatus.DERIVING_FAS).reason
        == "Cannot derive obligations: the specification version is not approved"
    )
    digest = store.head().cas
    store.set_head(approved_cas=digest)
    assert (
        eng._gate(AuditStatus.DERIVING_FAS).reason
        == "Cannot derive obligations: the specification version is not qualified"
    )
    qualified = put_cas(qualification=Qualification(status=QualStatus.QUALIFIED))
    store.set_head(approved_cas=qualified)
    monkeypatch.setattr(Store, "stale", lambda self: frozenset({qualified}))
    assert (
        eng._gate(AuditStatus.DERIVING_FAS).reason
        == "Cannot derive obligations: the specification version is out of date"
    )
    monkeypatch.undo()
    unapproved = eng._gate(AuditStatus.DERIVING_FAS)
    assert unapproved.reason.startswith(
        "Cannot derive obligations: the specification approval is not recorded"
    )
    assert (
        unapproved.action == "edit_specification"
    )  # resuming would hold again; the CAS review approves it
    subject = {"auditId": store.path.name, "digest": qualified}
    with decision_store.locked(store.path.parent.parent):
        decision_store.append(
            store.path.parent.parent,
            kind="cas.approval",
            subject=subject,
            subject_digest=digest_of(json_bytes(subject)),
            choice="approve",
            request_id="approve-1",
            actor="duke_local_operator",
        )
    assert eng._gate(AuditStatus.DERIVING_FAS) is None


def test_publishing_is_refused_without_a_published_report_at_head(store):
    eng = Engine(store, clock=Clock(), cancelled=lambda: None, approvals=approvals_for(store))
    assert (
        eng._gate(AuditStatus.PUBLISHED).reason
        == "Cannot publish: there is no published report at head"
    )


class DiesInSend(FakeBackend):
    """A backend whose process dies while a paid call is in flight."""

    def send(self, *args, **kwargs):
        raise Interrupted


class Overlapping(FakeBackend):
    """A backend that takes several calls at once. Each answers with its artifact's name and costs its artifact's dollars.
    No call settles before `together` of them are in flight. A call named in `outcomes` settles to that instead."""

    def __init__(self, *, together=1, outcomes=None, reserve=0.0, overlap=8):
        super().__init__({}, overlap=overlap)
        self.together = threading.Barrier(together)
        self.outcomes = outcomes or {}
        self.reserve = reserve
        self.lock = threading.Lock()
        self.sent = []

    def reservation(self, task, system, prompt, schema):
        return self.reserve

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        asked = json.loads(prompt.split("<<<UNTRUSTED MATERIAL\n")[1].split("\nUNTRUSTED")[0])
        name, cost = asked["artifact"]["name"], asked["artifact"]["cost"]
        with self.lock:
            self.sent.append(name)
        self.together.wait(10)
        if name in self.outcomes:
            return self.outcomes[name]()
        with self.lock:
            self._spent += cost
        return Settled("succeeded", cost, "fake", answer=json.dumps({"name": name}))


COSTS = {"a": 0.1, "b": 0.2, "c": 0.3}


def ask_together(answers, status=WAITING):
    """A step that asks for a, b and c together."""

    def draft(ctx: Context):
        answers.append(
            ctx.ask_all(
                [
                    Request("generator", "cas.draft", {"name": name, "cost": cost}, {})
                    for name, cost in COSTS.items()
                ]
            )
        )
        return status

    return {DRAFTING: draft}


def call_notes(store, kind="agent.call"):
    return [json.loads(event.note) for event in store.events() if event.kind == kind]


def test_calls_asked_together_overlap_and_answer_in_request_order_each_at_its_own_cost(store):
    answers = []
    backend = Overlapping(together=3)

    audit = run_engine(store, Clock(), backend=backend, steps=ask_together(answers))

    assert audit.status is WAITING
    assert answers == [[{"name": "a"}, {"name": "b"}, {"name": "c"}]]
    agent = [kind for kind in kinds(store) if kind.startswith("agent.")]
    assert agent == ["agent.start"] * 3 + ["agent.call"] * 3
    assert sorted(note["cost"] for note in call_notes(store)) == [0.1, 0.2, 0.3]
    assert {note["call"] for note in call_notes(store)} == {
        note["call"] for note in call_notes(store, "agent.start")
    }
    assert read_meter(store).spent == pytest.approx(0.6)


def test_a_resumed_step_replays_every_answer_of_calls_that_overlapped(store):
    answers = []
    first = Overlapping(together=3)
    run_engine(store, Clock(), backend=first, steps=ask_together(answers, Hold("wait")))
    records = [event.record for event in store.events() if event.kind == "agent.call"]
    again = Overlapping()

    audit = run_engine(store, Clock(), backend=again, steps=ask_together(answers))

    assert audit.status is WAITING and again.sent == []
    assert answers[0] == answers[1]
    replayed = [event.record for event in store.events() if event.kind == "agent.replay"]
    assert sorted(replayed) == sorted(records)


@pytest.mark.parametrize(
    "outcome", [lambda: Settled("failed", 0.0, "fake", error="it broke"), lambda: 1 / 0]
)
def test_a_failed_call_holds_the_step_once_the_calls_beside_it_are_kept(store, outcome):
    answers = []
    backend = Overlapping(together=3, outcomes={"a": outcome})

    audit = run_engine(store, Clock(), backend=backend, steps=ask_together(answers))

    assert audit.status is HELD and answers == []
    kept = [note for note in call_notes(store) if note["status"] == "succeeded"]
    assert sorted(note["cost"] for note in kept) == [0.2, 0.3]

    again = Overlapping()
    audit = run_engine(store, Clock(), backend=again, steps=ask_together(answers))
    assert audit.status is WAITING and again.sent == ["a"]
    assert answers == [[{"name": "a"}, {"name": "b"}, {"name": "c"}]]


def test_a_process_that_dies_among_overlapping_calls_sends_only_the_unanswered_one_again(store):
    def die_last():
        deadline = time.monotonic() + 10
        while len(call_notes(store)) < 2 and time.monotonic() < deadline:
            time.sleep(0.01)
        raise Interrupted

    answers = []
    backend = Overlapping(together=3, outcomes={"b": die_last}, reserve=0.5)
    with pytest.raises(Interrupted):
        run_engine(store, Clock(), backend=backend, steps=ask_together(answers))

    again = Overlapping(reserve=0.5)
    audit = run_engine(store, Clock(), backend=again, steps=ask_together(answers))

    assert audit.status is WAITING and again.sent == ["b"]
    # The call that never settled counts at its reservation, beside the costs of the three that did.
    assert read_meter(store).spent == pytest.approx(0.1 + 0.3 + 0.5 + 0.2)


def test_every_start_of_a_group_is_journaled_before_any_call_is_sent(store):
    open_calls = []
    count = lambda: open_calls.append(len(call_notes(store, "agent.start")))  # noqa: E731
    fails = lambda: count() or Settled("failed", 0.0, "fake", error="it broke")  # noqa: E731
    backend = Overlapping(outcomes=dict.fromkeys(COSTS, fails))

    run_engine(store, Clock(), backend=backend, steps=ask_together([]))

    assert open_calls == [3, 3, 3]


def test_a_cancel_among_overlapping_calls_holds_the_audit_and_keeps_what_had_settled(store):
    flag = {"cancelled": False}

    def cut():
        flag["cancelled"] = True
        return Settled("failed", 0.0, "fake", error="operation cancelled")

    backend = Overlapping(together=3, outcomes={"a": cut, "c": cut})

    audit = run_engine(
        store,
        Clock(),
        backend=backend,
        steps=ask_together([]),
        cancelled=lambda: flag["cancelled"],
    )

    assert audit.status is HELD and audit.hold_reason == engine.CANCELLED
    assert sorted(note["status"] for note in call_notes(store)) == ["failed", "failed", "succeeded"]


def test_two_identical_requests_are_both_sent_and_both_replayed(store):
    def draft(ctx: Context):
        same = Request("generator", "cas.draft", {"name": "a", "cost": 0.1}, {})
        ctx.ask_all([same, same])
        return Hold("wait")

    first, again = Overlapping(together=2), Overlapping()
    run_engine(store, Clock(), backend=first, steps={DRAFTING: draft})
    run_engine(store, Clock(), backend=again, steps={DRAFTING: draft})

    assert first.sent == ["a", "a"] and again.sent == []
    assert kinds(store).count("agent.replay") == 2


def test_near_the_budget_fewer_calls_are_sent_together(state, repo):
    store = make_store(state, *repo, budget={**BUDGET, "dollars": 1.0})
    answers = []
    # Two reservations fit at first. Once those calls settle at 0.3 in all, the third fits too.
    backend = Overlapping(reserve=0.5)

    audit = run_engine(store, Clock(), backend=backend, steps=ask_together(answers))

    assert audit.status is WAITING and len(answers[0]) == 3
    agent = [kind.removeprefix("agent.") for kind in kinds(store) if kind.startswith("agent.")]
    assert agent == ["start", "start", "call", "call", "start", "call"]


def test_no_more_calls_are_sent_together_than_the_backend_takes(store):
    backend = Overlapping(overlap=2)
    run_engine(store, Clock(), backend=backend, steps=ask_together([]))
    agent = [kind.removeprefix("agent.") for kind in kinds(store) if kind.startswith("agent.")]
    assert agent == ["start", "start", "call", "call", "start", "call"]


def test_a_call_that_does_not_fit_after_its_group_holds_for_the_budget(state, repo):
    store = make_store(state, *repo, budget={**BUDGET, "dollars": 1.0})
    backend = Overlapping(reserve=0.8)

    audit = run_engine(store, Clock(), backend=backend, steps=ask_together([]))

    # One fits at a time: a at 0.1, then b finds 0.9 left, then c finds 0.7 left and needs 0.8.
    assert audit.status is HELD and audit.hold_action is HoldAction.RAISE_BUDGET
    assert sorted(note["cost"] for note in call_notes(store)) == [0.1, 0.2]


def ask_each(outcomes):
    """A step that asks for a, b and c, keeps each outcome, and then raises the first failure."""

    def draft(ctx: Context):
        outcomes.extend(
            ctx.ask_each(
                [
                    Request("generator", "cas.draft", {"name": name, "cost": cost}, {})
                    for name, cost in COSTS.items()
                ]
            )
        )
        for outcome in outcomes:
            if isinstance(outcome, Exception):
                raise outcome
        return WAITING

    return {DRAFTING: draft}


def test_calls_each_worth_keeping_go_on_after_one_fails(store):
    outcomes = []
    failed = lambda: Settled("failed", 0.0, "fake", error="it broke")  # noqa: E731
    backend = Overlapping(overlap=1, outcomes={"a": failed})

    audit = run_engine(store, Clock(), backend=backend, steps=ask_each(outcomes))

    assert backend.sent == ["a", "b", "c"]
    assert str(outcomes[0]) == "it broke" and outcomes[1:] == [{"name": "b"}, {"name": "c"}]
    assert audit.status is HELD and audit.hold_reason == "it broke"


def test_a_prompt_too_large_to_send_does_not_stop_the_calls_worth_keeping(store, monkeypatch):
    real = engine.Context._prepare

    def prepare(self, index, request):
        if request.artifact["name"] == "a":
            raise AgentStop("too large", HoldAction.NEW_AUDIT)
        return real(self, index, request)

    monkeypatch.setattr(engine.Context, "_prepare", prepare)
    outcomes = []
    backend = Overlapping()

    audit = run_engine(store, Clock(), backend=backend, steps=ask_each(outcomes))

    assert sorted(backend.sent) == ["b", "c"] and outcomes[1:] == [{"name": "b"}, {"name": "c"}]
    assert audit.status is HELD and audit.hold_action is HoldAction.NEW_AUDIT


def test_a_limit_stops_every_call_after_it_and_keeps_the_answers_before_it(state, repo):
    store = make_store(state, *repo, budget={**BUDGET, "dollars": 1.0})
    outcomes = []
    backend = Overlapping(reserve=0.95)

    audit = run_engine(store, Clock(), backend=backend, steps=ask_each(outcomes))

    assert backend.sent == ["a"] and outcomes[0] == {"name": "a"}
    assert all(isinstance(outcome, AgentStop) for outcome in outcomes[1:])
    assert audit.status is HELD and audit.hold_action is HoldAction.RAISE_BUDGET


def test_an_answer_that_fails_its_parse_is_rejected_and_never_replayed(store):
    backend = FakeBackend({"cas.draft": [{"bad": 1}, {"ok": True}]}, cost_per_call=0.5)

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={}, schema={}, parse=lambda a: a["ok"])
        return WAITING

    held = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert (
        held.status is HELD
        and held.hold_reason == "invalid answer for cas.draft; resuming sends this call again"
    )
    calls = [json.loads(e.note) for e in store.events() if e.kind == "agent.call"]
    assert [call["status"] for call in calls] == ["rejected"]
    assert calls[0]["cost"] == 0.5  # a rejected answer was still paid for

    audit = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert audit.status is WAITING
    assert (
        len(backend.calls) == 2
    )  # the resume made its own call rather than replaying the rejected answer


def test_a_status_is_gated_before_its_step_runs_even_on_resume(store):
    ran = []
    base = _audit(store)
    deriving = make_audit(
        repo=base.repo,
        revision=base.revision,
        scope={"paths": []},
        budget=BUDGET,
        status="deriving_fas",
    )
    store.set_head(audit=store.put(deriving))

    def derive(ctx: Context):
        ran.append(True)
        return DRAFTING

    audit = run_engine(store, Clock(), steps={AuditStatus.DERIVING_FAS: derive})
    assert ran == []
    assert audit.status is HELD
    assert (
        audit.hold_reason == "Cannot derive obligations: the specification version is not approved"
    )


def test_a_call_in_flight_when_the_process_dies_still_counts_its_reservation(store):
    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={}, schema={})
        return WAITING

    with pytest.raises(Interrupted):
        run_engine(
            store, Clock(), backend=DiesInSend({}, cost_per_call=2.0), steps={DRAFTING: draft}
        )

    assert "agent.start" in kinds(store) and "agent.call" not in kinds(store)
    assert read_meter(store).running is not None  # the run never returned, so its marker stays
    assert engine.settled_spend(store, read_meter(store)) == pytest.approx(2.0)


def test_a_step_run_again_makes_its_calls_again(store):
    backend = FakeBackend({"cas.draft": [{"n": 1}, {"n": 2}]}, cost_per_call=0.1)

    def draft(ctx: Context):
        answer = ctx.ask("generator", "cas.draft", artifact={}, schema={})
        return DRAFTING if answer["n"] == 1 else WAITING

    audit = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert audit.status is WAITING
    assert (
        len(backend.calls) == 2
    )  # identical prompts in two attempts of the same status are two calls


def test_a_held_step_that_resumes_replays_the_answers_it_already_had(store):
    backend = FakeBackend({"cas.draft": [{"n": 1}, {"n": 2}]}, cost_per_call=0.1)
    state = {"held": False}

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={}, schema={})
        if not state["held"]:
            state["held"] = True
            return Hold("stop here")
        return WAITING

    assert run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft}).status is HELD
    audit = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert audit.status is WAITING
    assert len(backend.calls) == 1  # the resumed attempt replayed its answer for free


def test_a_discriminator_is_given_only_sources_the_engine_read(store):
    def judge(ctx: Context):
        ctx.ask(
            "discriminator",
            "cas.qualify",
            artifact={},
            schema={},
            sources=[Source("README.md", "# Queue\n")],
        )
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: judge})
    assert audit.hold_reason.startswith(
        "Step failed: ValueError: A discriminator is given only sources"
    )


def test_a_discriminator_is_asked_only_registered_tasks(store):
    def judge(ctx: Context):
        ctx.ask("discriminator", "cas.draft", artifact={}, schema={})
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: judge})
    assert audit.hold_reason.startswith(
        "Step failed: ValueError: cas.draft is not a discriminator task"
    )


def test_a_line_range_outside_the_file_is_refused(store):
    def read(ctx: Context):
        ctx.source("src/queue.py", (1, 9))
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: read})
    assert audit.hold_reason.startswith(
        "Step failed: ValueError: lines 1-9 are not in src/queue.py"
    )


def test_a_step_cannot_reach_the_store_or_its_head(store):
    seen = {}

    def probe(ctx: Context):
        seen["store"] = hasattr(ctx, "store")
        return WAITING

    run_engine(store, Clock(), steps={DRAFTING: probe})
    assert seen == {"store": False}


def test_an_engine_failure_holds_the_audit_and_clears_the_run_marker(store, monkeypatch):
    def broken(self, status):
        raise ValueError("journal is malformed")

    monkeypatch.setattr(Engine, "_gate", broken)
    audit = run_engine(store, Clock(), steps={DRAFTING: lambda ctx: WAITING})
    assert audit.status is HELD
    assert audit.hold_reason.startswith("Engine failed: ValueError: journal is malformed")
    assert read_meter(store).running is None


def test_a_failure_the_engine_cannot_record_clears_the_run_marker_and_raises(store, monkeypatch):
    def fail(self, *args):
        raise OSError("disk full")

    monkeypatch.setattr(Engine, "_commit", fail)
    with pytest.raises(OSError):
        run_engine(store, Clock(), steps={DRAFTING: lambda ctx: WAITING})
    assert read_meter(store).running is None


def test_a_billed_call_that_fails_holds_and_says_resuming_sends_it_again(store):
    backend = FakeBackend({"cas.draft": AgentStop("output limit reached")}, cost_per_call=0.5)

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={}, schema={})
        return WAITING

    held = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert held.status is HELD
    assert held.hold_reason == "output limit reached; resuming sends this call again"
    assert read_meter(store).spent == pytest.approx(0.5)  # the failed call was paid for


def test_a_prompt_over_the_one_call_limit_holds_before_any_call_is_sent(store):
    backend = FakeBackend({"cas.draft": {"ok": True}}, cost_per_call=0.5)

    def draft(ctx: Context):
        ctx.ask("generator", "cas.draft", artifact={"text": "x" * 400_001}, schema={})
        return WAITING

    held = run_engine(store, Clock(), backend=backend, steps={DRAFTING: draft})
    assert held.status is HELD
    assert held.hold_reason.startswith("The cas.draft prompt is ")
    assert held.hold_reason.endswith(
        "KB, over the 400 KB one call may send: start a new audit with a narrower scope"
    )
    assert backend.calls == []


def test_a_source_that_is_not_utf8_text_is_refused_before_it_is_read(state, tmp_path):
    root = tmp_path / "binary"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "bad.py").write_bytes(b"\xff\xfe\n")
    store = make_store(state, root, commit(root))

    def read(ctx: Context):
        ctx.source("src/bad.py")
        return WAITING

    audit = run_engine(store, Clock(), steps={DRAFTING: read})
    assert audit.hold_reason == "Step failed: ValueError: src/bad.py is not UTF-8 text"
