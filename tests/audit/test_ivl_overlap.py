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
from hypertrial.audit.agents import AgentStop, Settled
from hypertrial.audit.records import (
    AuditStatus,
    Budget,
    Check,
    Finding,
    FindingState,
    Gap,
    GapLabel,
    HoldAction,
    Proposal,
    Report,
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


LIMIT = "The output limit of 64000 tokens was reached"


class Limited(Overlapping):
    """Overlapping whose checks.propose runs out of tokens whenever it is asked about more than `most` obligations, or
    about one in `never`."""

    def __init__(self, answers, most=3, never=(), **kwargs):
        super().__init__(answers, **kwargs)
        self.most, self.never, self.limited = most, set(never), []

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        if task == "checks.propose":
            refs = refs_of(material(prompt))
            if len(refs) > self.most or self.never & set(refs):
                self.limited.append(refs)
                return Settled("failed", 0.0, "fake", error=LIMIT, out_of_tokens=True)
        return super().send(role, task, system, prompt, schema, timeout_seconds)


def proposing_all(checks):
    """A Generator that answers a batch of any size with the checks given for its obligations."""
    return lambda asked: proposal(*[check for ref in refs_of(asked) for check in checks[ref]])


@pytest.fixture
def whole(tmp_path):
    """The worked example with its three obligations in one batch."""
    root, revision = make_repo(tmp_path)
    return new_store(tmp_path, root, revision)


def proposed_for(backend):
    return [refs_of(material(call.prompt)) for call in backend.tasks("checks.propose")]


def test_a_batch_that_runs_out_of_tokens_is_asked_again_as_halves_in_the_same_round(whole):
    backend = Limited(script(**{"checks.propose": proposing_all(CHECKS)}), most=1)

    audit = drive(whole, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(whole) == []
    [batch, half] = backend.limited
    assert len(batch) == 3 and half == batch[1:]
    assert sorted(proposed_for(backend)) == sorted([ref] for ref in batch)
    assert [item.round for item in stored(whole, Proposal)] == [1, 1, 1]
    assert rows(whole)[REJECTS].result is ResultKind.BUG


def test_an_obligation_that_runs_out_of_tokens_alone_gets_a_gap_and_the_others_go_on(whole):
    backend = Limited(script(**{"checks.propose": proposing_all(CHECKS)}), never=[BACKLOG])

    audit = drive(whole, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    [gap] = gaps_of(whole)
    assert gap.ref == BACKLOG and gap.label is GapLabel.UNATTEMPTED and LIMIT in gap.reason
    assert backend.limited.count([BACKLOG]) == 1
    assert rows(whole)[REJECTS].result is ResultKind.BUG


def test_a_check_of_another_batch_beats_running_out_of_tokens(whole):
    checks = {**CHECKS, BOUND: [Z3, TIE, BACKLOG_CHECK], REJECTS: [SHORT, BACKLOG_CHECK]}
    checks[REJECTS][1] = {**BACKLOG_CHECK, "id": "backlog-too"}
    backend = Limited(script(**{"checks.propose": proposing_all(checks)}), never=[BACKLOG])

    audit = drive(whole, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and [BACKLOG] in backend.limited
    assert gaps_of(whole) == []


def test_a_later_round_that_would_ask_the_same_goes_straight_to_the_halves(whole):
    answers = script(
        **{
            "checks.propose": proposing_all(CHECKS),
            "findings.propose": lambda shown: {**finding_for(shown), "verdict": "open"},
        }
    )
    backend = Limited(answers, most=2)

    drive(whole, backend, FakeRunner(defects={"d": DROPPED}))

    assert {item.round for item in stored(whole, Proposal)} == {1, 2}
    assert len(backend.limited) == 1 and len(backend.limited[0]) == 3
    assert len(proposed_for(backend)) == 4


def test_a_round_stopped_among_its_halves_never_sends_the_batch_again(whole):
    answers = script(**{"checks.propose": proposing_all(CHECKS)})
    backend = Limited(answers, most=1, fails=("checks.propose", BACKLOG))

    held = drive(whole, backend, FakeRunner(defects={"d": DROPPED}))

    assert held.status is AuditStatus.HELD and held.hold_reason == "the connection dropped"

    again = Limited(answers, most=1)
    audit = run_engine(whole, again, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and gaps_of(whole) == []
    assert len(backend.limited) == 2 and again.limited == []
    assert proposed_for(again) == [[BACKLOG]]
    assert len(stored(whole, Finding)) == 3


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


UNCHANGED = {
    "claims": [],
    "justification": "nothing to change",
}  # refused by the engine: it changes no claim


def raising_on(ref, revise_first=False):
    """A check reviewer that raises a cas_issue on the claim of `ref`'s batch each time it is asked, and asks for a
    revision the first time when `revise_first`, so the obligation comes back in a later round."""
    asked_before = []

    def judge(asked):
        if refs_of(asked) != [ref]:
            return qualify_all()(asked)
        first = not asked_before
        asked_before.append(True)
        answer = qualify_all("revise" if revise_first and first else "qualified")(asked)
        claim = asked["artifact"]["obligations"][0]["claimIds"][0]
        issue = {"kind": "cas_issue", "obligations": [], "claimIds": [claim], "reason": "wrong"}
        return {**answer, "issues": [issue]}

    return judge


def refusals(store):
    return [event for event in store.events() if event.kind == ivl.AMENDMENT_REFUSED]


def test_a_refused_amendment_leaves_the_specification_in_force_and_the_round_goes_on(store):
    backend = Overlapping(
        script(
            **{
                "checks.propose": proposing(CHECKS),
                "checks.qualify": raising_on(REJECTS, revise_first=True),
                "cas.amend": UNCHANGED,
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    # Amended once: the second round's cas_issue names the same claim, so it is a revision without another amendment.
    assert len(backend.tasks("cas.amend")) == 1 and backend.tasks("cas.amendment.judge") == []
    assert len(refusals(store)) == 1
    reason = f"{ivl.REFUSED_REASON}it changes no claim"
    (gap,) = gapped(store, "c1")
    assert (gap.label, gap.reason) == (GapLabel.INCONCLUSIVE, reason)
    report = store.get(store.head().report, Report)
    assert reason in [store.get(name, Gap).reason for name in report.gaps]
    note = "A cas_issue on c1 was treated as a revision: the approved specification stays in force, since the amendment for those claims was refused: it changes no claim"
    assert sorted(item.round for item in stored(store, Proposal) if note in item.notes) == [1, 2]
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_a_round_that_stops_after_a_refused_amendment_resumes_to_the_same_decision(
    store, monkeypatch
):
    taken = []
    real = ivl._amend

    def stopping(*args):
        result = real(*args)
        taken.append(result)
        if (
            len(taken) == 1
        ):  # the step stops once the refusal is journaled, before the round stores anything
            raise AgentStop("stopped after the refusal")
        return result

    monkeypatch.setattr(ivl, "_amend", stopping)
    answers = script(
        **{
            "checks.propose": proposing(CHECKS),
            "checks.qualify": raising_on(REJECTS),
            "cas.amend": UNCHANGED,
        }
    )
    backend = Overlapping(answers)

    held = drive(store, backend, FakeRunner(defects={"d": DROPPED}))
    assert held.status is AuditStatus.HELD and held.hold_reason == "stopped after the refusal"
    assert stored(store, Proposal) == []

    audit = run_engine(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    # The round ran again from its journaled answers and took the issue up again, drafting no second amendment.
    assert len(taken) == 2
    assert len(backend.tasks("checks.qualify")) == 3
    assert len(backend.tasks("cas.amend")) == 1 and len(refusals(store)) == 1
    assert len(gapped(store, "c1")) == 1
    # One round's proposals, each with the refusal note, as the first attempt would have stored them.
    proposals = stored(store, Proposal)
    assert len(proposals) == 3 and len({item.round for item in proposals}) == 1
    assert (
        sum("the amendment for those claims was refused" in item.notes for item in proposals) == 1
    )


def test_an_issue_naming_a_refused_claim_and_a_new_one_is_amended_and_the_refused_claim_keeps_its_gap(
    store, monkeypatch
):
    judge_notes = iter(["A: a gap in coverage", "B: does not match the claim"])
    drafted = []

    def amend(ctx, rows_):
        drafted.append([row.claim_ids for row in rows_])
        return ivl.scl.Refused(
            next(judge_notes)
        )  # the Discriminator's verdict, as scl.amend returns it

    monkeypatch.setattr(ivl.scl, "amend", amend)
    asked_before = []

    def judge(asked):
        if refs_of(asked) != [REJECTS]:
            return qualify_all()(asked)
        first = not asked_before
        asked_before.append(True)
        claims = ["c1"] if first else ["c1", "c2"]
        issue = {"kind": "cas_issue", "obligations": [], "claimIds": claims, "reason": "wrong"}
        return {**qualify_all("revise" if first else "qualified")(asked), "issues": [issue]}

    backend = Overlapping(script(**{"checks.propose": proposing(CHECKS), "checks.qualify": judge}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert drafted == [[["c1"]], [["c1", "c2"]]]
    assert [gap.reason for gap in gapped(store, "c1")] == [
        f"{ivl.REFUSED_REASON}A: a gap in coverage"
    ]
    assert [gap.reason for gap in gapped(store, "c2")] == [
        f"{ivl.REFUSED_REASON}B: does not match the claim"
    ]
    assert "was refused: A: a gap in coverage; B: does not match the claim" in notes_of(store)


def test_a_stop_between_the_refusal_and_its_gaps_is_repaired_on_resume(store, monkeypatch):
    real = engine.Context.event
    stopped = []

    def event(ctx, kind, record_digest="", note=""):
        if kind == "gap" and not stopped and refusals(store):
            stopped.append(True)
            raise AgentStop("stopped before the gap")
        return real(ctx, kind, record_digest, note)

    monkeypatch.setattr(engine.Context, "event", event)
    answers = script(
        **{
            "checks.propose": proposing(CHECKS),
            "checks.qualify": raising_on(REJECTS),
            "cas.amend": UNCHANGED,
        }
    )
    backend = Overlapping(answers)

    held = drive(store, backend, FakeRunner(defects={"d": DROPPED}))
    assert held.status is AuditStatus.HELD and gapped(store, "c1") == []

    audit = run_engine(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("cas.amend")) == 1 and len(refusals(store)) == 1
    assert [gap.reason for gap in gapped(store, "c1")] == [
        f"{ivl.REFUSED_REASON}it changes no claim"
    ]
    assert "the amendment for those claims was refused: it changes no claim" in notes_of(store)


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
