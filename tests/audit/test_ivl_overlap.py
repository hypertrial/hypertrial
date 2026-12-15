"""Verification rounds whose batches overlap: one obligation a batch, so the worked example's three make three batches.
Scripted through test_ivl's agents and fake runner, with no Docker and no network."""

import threading

import pytest
from test_ivl import (
    BACKLOG,
    BACKLOG_CHECK,
    BOUND,
    BUDGET,
    DROPPED,
    FAS,
    QUALIFIED,
    REJECTS,
    SHORT,
    TIE,
    WORKED,
    Z3,
    Answering,
    FakeRunner,
    _rejecting_citations,
    drive,
    finding_for,
    gaps_of,
    make_repo,
    material,
    new_store,
    proposal,
    qualify_all,
    rows,
    run_engine,
    script,
    stored,
)
from test_ivl_rounds import gapped, notes_of, returns_of

from hypertrial.audit import engine, ivl
from hypertrial.audit.agents import Settled
from hypertrial.audit.records import (
    AuditStatus,
    Budget,
    Check,
    Finding,
    FindingState,
    HoldAction,
    Proposal,
    ResultKind,
)

CHECKS = {REJECTS: [SHORT], BACKLOG: [BACKLOG_CHECK], BOUND: [Z3, TIE]}


@pytest.fixture
def store(tmp_path, monkeypatch):
    monkeypatch.setattr(ivl, "MAX_BATCH", 1)
    root, revision = make_repo(tmp_path)
    return new_store(tmp_path, root, revision)


def refs_of(prompt_material):
    artifact = prompt_material["artifact"]
    rows_ = [artifact["obligation"]] if "obligation" in artifact else artifact["obligations"]
    return [row["ref"] for row in rows_]


def proposing(checks, uncheckable=None):
    """A Generator that answers each batch with the checks given for its one obligation."""

    def answer(asked):
        [ref] = refs_of(asked)
        return {**proposal(*checks[ref]), "uncheckable": (uncheckable or {}).get(ref, [])}

    return answer


class Overlapping(Answering):
    """Answering that takes several calls at once. No call to a task settles before `together[task]` are in flight. A call
    to the task and obligation in `fails` fails once."""

    def __init__(self, answers, together=None, fails=None):
        super().__init__(answers, overlap=8)
        self.barriers = {task: threading.Barrier(n) for task, n in (together or {}).items()}
        self.fails = fails
        self.lock = threading.Lock()

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        if task in self.barriers:
            self.barriers[task].wait(10)
        with self.lock:
            if self.fails and self.fails[0] == task and self.fails[1] in refs_of(material(prompt)):
                self.fails = None
                return Settled("failed", 0.0, "fake", error="the connection dropped")
            return super().send(role, task, system, prompt, schema, timeout_seconds)


def test_one_round_proposes_and_qualifies_every_batch_together_each_on_its_own(store):
    together = {"checks.propose": 3, "checks.qualify": 3}
    backend = Overlapping(script(**{"checks.propose": proposing(CHECKS)}), together)

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[REJECTS].result is ResultKind.BUG
    qualified = [material(call.prompt) for call in backend.tasks("checks.qualify")]
    seen = {refs_of(sent)[0]: [c["id"] for c in sent["artifact"]["checks"]] for sent in qualified}
    assert seen == {ref: [check["id"] for check in checks] for ref, checks in CHECKS.items()}
    assert [item.round for item in stored(store, Proposal)] == [1, 1, 1]


def test_batches_may_give_their_checks_the_same_id(store):
    same = {
        **CHECKS,
        REJECTS: [{**SHORT, "id": "trace"}],
        BACKLOG: [{**BACKLOG_CHECK, "id": "trace"}],
    }
    backend = Overlapping(script(**{"checks.propose": proposing(same)}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(store) == []
    assert sorted(
        check.obligations[0] for check in stored(store, Check) if check.id == "trace"
    ) == [
        BACKLOG,
        REJECTS,
        REJECTS,  # the smallest reproduction
    ]


def test_a_check_of_another_batch_beats_an_uncheckable_entry(store):
    entry = {REJECTS: [{"obligation": REJECTS, "reason": "no trace reaches it"}]}
    checks = {**CHECKS, REJECTS: [], BACKLOG: [BACKLOG_CHECK, SHORT]}
    backend = Overlapping(script(**{"checks.propose": proposing(checks, entry)}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert gapped(store, REJECTS) == [] and rows(store)[REJECTS].result is ResultKind.BUG
    assert "a check proposed this round names it" in notes_of(store)
    assert "no check was proposed for" not in notes_of(store)


def test_an_obligation_two_batches_tested_in_one_round_has_been_tried_once(tmp_path, monkeypatch):
    monkeypatch.setattr(ivl, "MAX_BATCH", 1)
    root, revision = make_repo(tmp_path)
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    checks = {**CHECKS, BACKLOG: [BACKLOG_CHECK, WORKED]}
    backend = Overlapping(
        script(**{"checks.propose": proposing(checks), "findings.propose": _rejecting_citations})
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    # Its gap waits for a second round, which the round budget does not allow.
    assert audit.status is AuditStatus.HELD and gapped(store, REJECTS) == []
    assert f"{REJECTS}: ran, not settled" in audit.hold_reason


def test_an_obligation_only_another_batch_checks_does_not_count_as_unqualified(
    tmp_path, monkeypatch
):
    monkeypatch.setattr(ivl, "MAX_BATCH", 1)
    root, revision = make_repo(tmp_path)
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 2})
    checks = {**CHECKS, REJECTS: [], BACKLOG: [BACKLOG_CHECK, SHORT]}
    again = {REJECTS: [], BACKLOG: [SHORT]}
    first = proposing(checks)
    backend = Overlapping(
        script(
            **{
                "checks.propose": lambda asked: (
                    first(asked)
                    if len(stored(store, Proposal)) == 0
                    else proposal(*again[refs_of(asked)[0]])
                ),
                "findings.propose": _rejecting_citations,
            }
        )
    )

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    # The first round ran a check of it, so only the second asked without one: too few for a gap that says none qualified.
    assert sorted(item.round for item in stored(store, Proposal)) == [1, 1, 1, 2]
    assert gapped(store, REJECTS) == []


@pytest.mark.parametrize("task", ["checks.propose", "checks.qualify"])
def test_a_failed_call_holds_the_round_and_a_resume_sends_only_that_call_again(store, task):
    answers = script(**{"checks.propose": proposing(CHECKS)})
    backend = Overlapping(answers, {task: 3}, fails=(task, BACKLOG))

    held = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert held.status is AuditStatus.HELD and held.hold_reason == "the connection dropped"
    assert stored(store, Check) == [] and stored(store, Proposal) == []

    again = Overlapping(answers)
    audit = run_engine(store, again, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(store) == []
    assert [refs_of(material(call.prompt)) for call in again.tasks(task)] == [[BACKLOG]]
    assert len(stored(store, Finding)) == 3


@pytest.mark.parametrize("batch", [REJECTS, BOUND], ids=["first", "last"])
def test_a_specification_issue_of_any_batch_replaces_the_round(store, monkeypatch, batch):
    returned = returns_of(monkeypatch)

    def judge(asked):
        answer = qualify_all()(asked)
        claim = asked["artifact"]["obligations"][0]["claimIds"][0]
        issue = {"kind": "cas_issue", "obligations": [], "claimIds": [claim], "reason": "wrong"}
        if refs_of(asked) == [BACKLOG]:  # names no approved claim: only a note of its own batch
            issue = {**issue, "claimIds": ["c99"], "reason": "ignored"}
        return {**answer, "issues": [issue] if refs_of(asked) in ([batch], [BACKLOG]) else []}

    amended = []
    monkeypatch.setattr(
        ivl.scl, "amend", lambda ctx, rows: amended.append(rows) or AuditStatus.DRAFTING_CAS
    )
    backend = Overlapping(
        script(**{"checks.propose": proposing(CHECKS), "checks.qualify": judge}),
        {"checks.qualify": 3},
    )

    drive(store, backend, FakeRunner())

    assert returned[0] is AuditStatus.DRAFTING_CAS
    assert [[row.reason for row in rows_] for rows_ in amended][0] == ["wrong"]
    assert stored(store, Proposal) == []  # the amendment replaces the round


def test_an_issue_that_names_no_obligation_returns_only_what_its_reviewer_was_shown(
    store, monkeypatch
):
    returned = returns_of(monkeypatch)
    vague = {"kind": "fas_issue", "obligations": [], "claimIds": [], "reason": "two claims in one"}
    notes = []
    real = ivl._refer_fas
    monkeypatch.setattr(
        ivl, "_refer_fas", lambda ctx, fas, d, note: notes.append(note) or real(ctx, fas, d, note)
    )

    def judge(asked):
        answer = qualify_all()(asked)
        first = refs_of(asked) == [REJECTS] and not notes
        return {**answer, "issues": [vague]} if first else answer

    fake = FakeRunner(defects={"d": DROPPED})
    backend = Overlapping(
        script(
            **{
                "checks.propose": proposing(CHECKS),
                "checks.qualify": judge,
                "fas.refine": [FAS],
                "fas.qualify": [QUALIFIED, QUALIFIED],
            }
        )
    )

    drive(store, backend, fake)

    assert returned[0] is AuditStatus.DERIVING_FAS
    assert notes == [
        f"Verification found an obligation to refine. one of {REJECTS} is not atomic or accurate: two claims in one"
    ]
    first = [proposal for proposal in stored(store, Proposal) if proposal.round == 1]
    assert sorted(len(proposal.checks) for proposal in first) == [0, 1, 2]
    # The other two batches' findings came from the first round: no later round asks about them again.
    asked = [refs_of(material(call.prompt)) for call in backend.tasks("checks.propose")]
    assert asked.count([BACKLOG]) == asked.count([BOUND]) == 1 and asked.count([REJECTS]) == 2


def test_a_verdict_touches_only_its_own_batchs_check_of_that_id(store):
    same = {
        **CHECKS,
        REJECTS: [{**SHORT, "id": "trace"}],
        BACKLOG: [{**BACKLOG_CHECK, "id": "trace"}],
    }

    def judge(asked):
        return qualify_all("revise" if refs_of(asked) == [REJECTS] else "qualified")(asked)

    backend = Overlapping(script(**{"checks.propose": proposing(same), "checks.qualify": judge}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED
    assert {c.obligations[0] for c in stored(store, Check) if c.id == "trace"} == {BACKLOG}
    assert [gap.ref for gap in gaps_of(store)] == [REJECTS]


def test_a_check_two_batches_propose_alike_is_run_once(store):
    both = {**CHECKS, REJECTS: [WORKED], BACKLOG: [WORKED, BACKLOG_CHECK]}
    fake = FakeRunner()

    drive(store, Overlapping(script(**{"checks.propose": proposing(both)})), fake)

    assert fake.trace_runs.count("queue-trace") == 1


def test_the_time_limit_stops_a_round_between_its_runs_and_a_resume_runs_the_rest(store):
    fake = FakeRunner()
    clock = lambda: 2000.0 * len(fake.trace_runs)  # noqa: E731
    answers = script(**{"checks.propose": proposing(CHECKS)})

    held = drive(store, Overlapping(answers), fake, clock=clock)

    assert held.status is AuditStatus.HELD and held.hold_action is HoldAction.RAISE_BUDGET
    assert fake.trace_runs == ["queue-short", "queue-backlog"] and stored(store, Finding) == []

    engine.set_budget(store, Budget.model_validate({**BUDGET, "wall_clock_seconds": 90000}))
    audit = run_engine(store, Overlapping(answers), fake, clock=clock)

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(store) == []
    assert fake.trace_runs[2] == "bound-trace"


def sent(backend):
    """The calls sent, as task and obligations, in task order."""
    tasks = ["checks.propose", "checks.qualify", "findings.propose"]
    tasks += ["findings.assess", "findings.corroborate", "findings.confirm"]
    return [
        (task, *refs_of(material(call.prompt))) for task in tasks for call in backend.tasks(task)
    ]


def test_the_findings_of_a_round_are_proposed_together_and_then_reviewed_together(store):
    # Three proposals, then six reviews: both reviews of each finding. A barrier breaks if fewer are in flight at once.
    together = {"findings.propose": 3, "findings.assess": 3, "findings.confirm": 2}
    backend = Overlapping(script(**{"checks.propose": proposing(CHECKS)}), together)

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    order = [call.task for call in backend.calls if call.task.startswith("findings.")]
    assert order[:3] == ["findings.propose"] * 3 and len(order) == 9
    assert {f.obligation: f.state for f in stored(store, Finding)} == dict.fromkeys(
        CHECKS, FindingState.CORROBORATED
    )


@pytest.mark.parametrize(
    "task, ref, again",
    [
        ("findings.propose", BACKLOG, ["findings.propose", "findings.assess", "findings.confirm"]),
        ("findings.assess", BACKLOG, ["findings.assess"]),
        ("findings.confirm", BACKLOG, ["findings.confirm"]),
        # A contradiction is reproduced afresh, so both its reviews see a new run.
        ("findings.assess", REJECTS, ["findings.assess", "findings.corroborate"]),
    ],
)
def test_a_failed_finding_call_keeps_the_other_findings_and_a_resume_judges_the_stored_runs(
    store, task, ref, again
):
    answers = script(**{"checks.propose": proposing(CHECKS)})
    fake = FakeRunner(defects={"d": DROPPED})

    held = drive(store, Overlapping(answers, fails=(task, ref)), fake)

    assert held.status is AuditStatus.HELD and held.hold_reason == "the connection dropped"
    assert {finding.obligation for finding in stored(store, Finding)} == CHECKS.keys() - {ref}
    runs = list(fake.trace_runs)
    rounds = engine.read_meter(store).rounds["ivl"]

    resumed = Overlapping(answers)
    audit = run_engine(store, resumed, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(store) == []
    assert sent(resumed) == [(name, ref) for name in again]
    assert engine.read_meter(store).rounds["ivl"] == rounds
    if ref == BACKLOG:
        assert fake.trace_runs == runs
    assert len(stored(store, Finding)) == 3


def test_runs_a_stop_cut_off_are_judged_with_the_rest_when_the_round_resumes(store):
    fake = FakeRunner()
    clock = lambda: 2000.0 * len(fake.trace_runs)  # noqa: E731
    answers = script(**{"checks.propose": proposing(CHECKS)})
    drive(store, Overlapping(answers), fake, clock=clock)
    engine.set_budget(store, Budget.model_validate({**BUDGET, "wall_clock_seconds": 90000}))

    resumed = Overlapping(answers)
    run_engine(store, resumed, fake, clock=clock)

    # The two that ran before the stop are not run again, and no new checks are asked for.
    assert fake.trace_runs == ["queue-short", "queue-backlog", "bound-trace"]
    assert not resumed.tasks("checks.propose")
    assert len(resumed.tasks("findings.propose")) == 3
    assert engine.read_meter(store).rounds["ivl"] == 1


def test_an_open_answer_is_not_asked_for_again_in_the_next_round(store):
    asked = []

    def finding(shown):
        asked.append((shown["artifact"]["obligation"]["ref"], len(shown["artifact"]["runs"])))
        if asked[-1] == (REJECTS, 1):
            return {"verdict": "open", "runs": [], "cited": [], "statement": "not yet"}
        return finding_for(shown)

    backend = Overlapping(
        script(**{"checks.propose": proposing(CHECKS), "findings.propose": finding})
    )

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    # The second round proposes and runs a check before it asks again, with both runs.
    assert [entry for entry in asked if entry[0] == REJECTS] == [(REJECTS, 1), (REJECTS, 2)]
    assert sent(backend).count(("checks.propose", REJECTS)) == 2


def test_a_finding_with_no_review_is_never_corroborated(store, monkeypatch):
    real = ivl._store_finding

    def unreviewed(ctx, runner, image, case):
        case.critiques.clear()
        real(ctx, runner, image, case)

    monkeypatch.setattr(ivl, "_store_finding", unreviewed)

    drive(
        store,
        Overlapping(script(**{"checks.propose": proposing(CHECKS)})),
        FakeRunner(defects={"d": DROPPED}),
    )

    assert {finding.state for finding in stored(store, Finding)} == {FindingState.REJECTED}


def test_a_stopped_round_is_finished_at_the_round_cap(tmp_path, monkeypatch):
    monkeypatch.setattr(ivl, "MAX_BATCH", 1)
    root, revision = make_repo(tmp_path)
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    answers = script(**{"checks.propose": proposing(CHECKS)})
    fake = FakeRunner(defects={"d": DROPPED})
    held = drive(store, Overlapping(answers, fails=("findings.assess", BACKLOG)), fake)
    assert held.hold_reason == "the connection dropped"

    audit = run_engine(store, Overlapping(answers), fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(store) == []


def test_a_cancel_while_findings_are_proposed_starts_no_reproduction(store):
    flag = {"reason": None}

    def finding(shown):
        flag["reason"] = engine.CANCELLED
        return finding_for(shown)

    fake = FakeRunner(defects={"d": DROPPED})
    answers = script(**{"checks.propose": proposing(CHECKS), "findings.propose": finding})

    held = drive(store, Overlapping(answers), fake, cancelled=lambda: flag["reason"])

    assert held.status is AuditStatus.HELD and held.hold_reason == engine.CANCELLED
    assert fake.trace_runs == ["queue-short", "queue-backlog", "bound-trace"]


def test_a_reproduction_that_breaks_costs_only_its_own_finding(store, monkeypatch):
    def broken(ctx, runner, image, case):
        raise OSError("the runner went away")

    monkeypatch.setattr(ivl, "_reproduce", broken)
    answers = script(**{"checks.propose": proposing(CHECKS)})

    held = drive(store, Overlapping(answers), FakeRunner(defects={"d": DROPPED}))

    assert held.status is AuditStatus.HELD and "the runner went away" in held.hold_reason
    assert {finding.obligation for finding in stored(store, Finding)} == {BACKLOG, BOUND}
