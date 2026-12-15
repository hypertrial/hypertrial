"""The verification round's answers: uncheckable entries, rows that do not fit, bare ids, and malformed controls text.
Scripted through test_ivl's agents and fake runner, with no Docker and no network."""

import json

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
    Z3_MISSING,
    Answering,
    FakeRunner,
    drive,
    gaps_of,
    make_repo,
    material,
    new_store,
    proposal,
    qualify_all,
    rows,
    script,
    stored,
    worked_round,
)

from hypertrial.audit import ivl
from hypertrial.audit.records import (
    AuditStatus,
    Check,
    Finding,
    FindingState,
    GapLabel,
    Proposal,
    ResultKind,
    RunRecord,
)
from hypertrial.canonical import decode_json

REASON = "The Generator stated it cannot be checked: "
NO_CHECK = "no check was proposed for queue.rejects-when-full@1"
IGNORED_SAME_REF = "uncheckable entry for queue.rejects-when-full@1 is ignored: a check proposed this round names it"
# The worked example's checks: a rejection trace, a backlog trace, the bound's proof and the trace that ties its model.
WORKED_CHECKS = [WORKED, BACKLOG_CHECK, Z3, TIE]
BACKLOG_V2 = "queue.backlog-preserved@2"
# The backlog trace for the refined obligation: the same steps, tested against version 2.
BACKLOG_CHECK_V2 = json.loads(
    json.dumps(BACKLOG_CHECK).replace("queue.backlog-preserved@1", BACKLOG_V2)
)
# Each refinement is a specification round, so the refining tests allow more than the default three.
REFINING = {**BUDGET, "scl_rounds": 12}
# The FAS after a refinement that changes the backlog obligation's statement, so the refined obligation is version 2.
REFINED_FAS = {
    "obligations": [
        {
            **obligation,
            "statement": "Entries already queued stay in order when a new entry is rejected, and never reorder.",
        }
        if obligation["id"] == "queue.backlog-preserved"
        else obligation
        for obligation in FAS["obligations"]
    ]
}


class Interrupted(BaseException):
    """Stands in for a process that dies mid-step: not an Exception, so the engine does not catch it."""


@pytest.fixture
def repo(tmp_path):
    return make_repo(tmp_path)


def answer(*checks, uncheckable=()):
    """A checks.propose answer with its uncheckable entries."""
    return {"checks": list(checks), "uncheckable": list(uncheckable)}


def qualify_with_issues(groups, revise=None, gap=None):
    """A Discriminator that qualifies every check and names one fas_issue per group of obligations. The check whose ID is
    `revise`, when one is given, is sent back for revision and the one whose ID is `gap` gets a gap verdict."""
    base = qualify_all()

    def verdicts(material):
        answered = base(material)
        for row in answered["verdicts"]:
            if row["id"] == revise:
                row.update(verdict="revise", notes="still unclear")
            if row["id"] == gap:
                row.update(verdict="gap", notes="no trace can show it")
        issues = [
            {
                "kind": "fas_issue",
                "obligations": list(group),
                "claimIds": [],
                "reason": "the obligation covers two claims",
            }
            for group in groups
        ]
        return {**answered, "issues": issues}

    return verdicts


def notes_of(store):
    return "\n".join(item.notes for item in sorted(stored(store, Proposal), key=lambda p: p.round))


def gapped(store, ref):
    return [gap for gap in gaps_of(store) if gap.ref == ref]


def unsupported(store):
    return [gap for gap in gaps_of(store) if gap.label is GapLabel.UNSUPPORTED]


def returns_of(monkeypatch):
    """Records what each verification round returns, in order."""
    returned = []
    real = ivl.verify

    def spy(ctx, runner=ivl.DOCKER):
        result = real(ctx, runner)
        returned.append(result)
        return result

    monkeypatch.setattr(ivl, "verify", spy)
    return returned


def test_an_uncheckable_entry_gaps_its_obligation_at_once_and_the_round_asks_no_more(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    reason = "no trace reaches the rejection of a full queue"
    entry = {"obligation": REJECTS, "reason": reason}
    backend = Answering(
        script(**{"checks.propose": answer(BACKLOG_CHECK, TIE, Z3, uncheckable=[entry])})
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("checks.propose")) == 1
    (gap,) = gapped(store, REJECTS)
    assert gap.label is GapLabel.UNSUPPORTED and gap.reason == REASON + reason
    assert rows(store)[REJECTS].result is ResultKind.GAP
    assert NO_CHECK not in notes_of(store)


def test_a_check_for_the_same_ref_wins_over_its_uncheckable_entry(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    entry = {"obligation": REJECTS, "reason": "no trace reaches it"}
    backend = Answering(script(**{"checks.propose": answer(*WORKED_CHECKS, uncheckable=[entry])}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[REJECTS].result is ResultKind.BUG
    assert not unsupported(store)
    assert IGNORED_SAME_REF in notes_of(store)


@pytest.mark.parametrize(
    "entry, note",
    [
        ({"obligation": REJECTS, "reason": "  "}, "its reason is blank"),
        (
            {"obligation": "queue.unknown@1", "reason": "no trace reaches it"},
            "it is not an obligation of this batch",
        ),
    ],
    ids=["blank", "outside-the-batch"],
)
def test_an_entry_that_earns_no_gap_is_noted_and_its_obligation_takes_the_old_path(
    repo, tmp_path, entry, note
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    answer(BACKLOG_CHECK, TIE, Z3, uncheckable=[entry]),
                    proposal(SHORT),
                ]
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert note in notes_of(store)
    assert NO_CHECK in notes_of(store)
    assert not gapped(store, REJECTS)
    assert len(backend.tasks("checks.propose")) == 2
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_an_entry_does_not_gap_an_obligation_waiting_for_a_missing_checker(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    entry = {"obligation": BOUND, "reason": "no trace reaches the bound"}
    backend = Answering(
        script(
            **{"checks.propose": [proposal(BACKLOG_CHECK, Z3), answer(SHORT, uncheckable=[entry])]}
        )
    )
    fake = FakeRunner(defects={"d": DROPPED}, missing=("z3",))

    audit = drive(store, backend, fake)

    assert len(backend.tasks("checks.propose")) == 2
    assert not gapped(store, BOUND) and not unsupported(store)
    assert (
        "uncheckable entry for queue.bound@1 is ignored: it waits for the z3 checker"
        in notes_of(store)
    )
    assert any(
        f.obligation == REJECTS and f.state is FindingState.CORROBORATED
        for f in stored(store, Finding)
    )
    assert audit.status is AuditStatus.HELD and audit.hold_reason == Z3_MISSING


def test_a_blocked_obligation_is_checked_normally_once_its_checker_is_ready(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [worked_round(), worked_round()]}))
    fake = FakeRunner(missing=("z3",))

    held = drive(store, backend, fake)

    assert held.status is AuditStatus.HELD and held.hold_reason == Z3_MISSING
    assert fake.z3_runs == []
    fake.missing.clear()

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert "bound-z3" in fake.z3_runs
    assert rows(store)[BOUND].result is ResultKind.ESTABLISHED
    assert not gapped(store, BOUND) and not unsupported(store)


NO_BODY = {"id": "broken-reject", "kind": "trace"}


@pytest.mark.parametrize(
    "row",
    [
        {**NO_BODY, "obligations": [REJECTS]},
        {**NO_BODY, "obligations": ["queue.rejects-when-full"]},
        {**SHORT, "id": "broken-reject", "body": {**SHORT["body"], "entry_point": "os.getcwd"}},
    ],
    ids=["no-body-with-version", "no-body-bare-id", "refused-by-the-engine"],
)
def test_a_check_row_that_is_not_kept_still_beats_an_uncheckable_entry_for_its_ref(
    repo, tmp_path, row
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    entry = {"obligation": REJECTS, "reason": "no trace reaches it"}
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    answer(row, BACKLOG_CHECK, TIE, Z3, uncheckable=[entry]),
                    proposal(SHORT),
                ]
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert not unsupported(store)
    assert "check broken-reject" in notes_of(store)
    assert IGNORED_SAME_REF in notes_of(store) and NO_CHECK not in notes_of(store)
    assert rows(store)[REJECTS].result is ResultKind.BUG
    assert len(backend.tasks("checks.propose")) == 2


def test_a_crash_between_the_gap_and_the_proposal_gaps_once_and_the_resumed_round_finishes(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    entry = {"obligation": REJECTS, "reason": "no trace reaches it"}
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    answer(BACKLOG_CHECK, TIE, Z3, uncheckable=[entry]),
                    proposal(BACKLOG_CHECK, TIE, Z3),
                ]
            }
        )
    )
    fake = FakeRunner(defects={"d": DROPPED})
    real = ivl._proposal
    crashed = []

    def crash_once(*args, **kwargs):
        if not crashed:
            crashed.append(True)
            raise Interrupted
        return real(*args, **kwargs)

    monkeypatch.setattr(ivl, "_proposal", crash_once)
    with pytest.raises(Interrupted):
        drive(store, backend, fake)

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(gapped(store, REJECTS)) == 1
    # The resumed round runs the checks already qualified, so nothing is proposed again.
    assert len(backend.tasks("checks.propose")) == 1


def test_a_refined_obligation_with_a_new_digest_is_not_settled_by_the_old_gap(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    proposal(BACKLOG_CHECK),
                    proposal(BACKLOG_CHECK),
                    proposal(BACKLOG_CHECK_V2),
                ],
                "checks.qualify": [
                    qualify_with_issues([[BACKLOG]], revise=BACKLOG_CHECK["id"]),
                    qualify_with_issues([[BACKLOG]], revise=BACKLOG_CHECK["id"]),
                    qualify_all(),
                ],
                "fas.refine": [FAS, REFINED_FAS],
                "fas.qualify": [QUALIFIED] * 3,
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    (gap,) = gapped(store, BACKLOG)
    assert "it was returned to be refined" in gap.reason
    assert not gapped(store, BACKLOG_V2)
    assert rows(store)[BACKLOG_V2].result is ResultKind.ESTABLISHED
    assert audit.status is AuditStatus.AWAITING_REVIEW


@pytest.mark.parametrize("groups", [[[]], [["queue.unknown@1"]]], ids=["names-none", "unknown-ref"])
def test_a_fas_issue_that_names_no_open_obligation_runs_nothing(
    repo, tmp_path, monkeypatch, groups
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner(defects={"d": DROPPED})
    seen = []
    real = ivl.verify

    def spy(ctx, runner=ivl.DOCKER):
        result = real(ctx, runner)
        seen.append((result, list(fake.trace_runs), list(fake.z3_runs), stored(store, Finding)))
        return result

    monkeypatch.setattr(ivl, "verify", spy)
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [qualify_with_issues(groups), qualify_all()],
                "fas.refine": [FAS],
                "fas.qualify": [QUALIFIED, QUALIFIED],
            }
        )
    )

    drive(store, backend, fake)

    result, traces, z3, findings = seen[0]
    assert result is AuditStatus.DERIVING_FAS
    assert traces == [] and z3 == [] and findings == []


def test_controls_with_one_extra_bracket_before_the_final_brace_are_accepted(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    controls = WORKED["controls"]
    assert controls.endswith("]]}")
    bracketed = {**WORKED, "controls": controls.removesuffix("]]}") + "]]]}"}
    backend = Answering(script(**{"checks.propose": proposal(bracketed, BACKLOG_CHECK, Z3, TIE)}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert "queue-trace" in {check.id for check in stored(store, Check)}
    assert rows(store)[REJECTS].result is ResultKind.BUG


def _relabelled(name, **changes):
    """WORKED's controls with every sequence wrapped with an obligation's name, as a recorded answer sent them."""
    controls = json.loads(WORKED["controls"])
    wrap = [{"obligation": name, "sequence": row, **changes} for row in controls["known_bad"]]
    return {**controls, "known_bad": wrap}


def _read(controls):
    return ivl._listed(controls, WORKED["obligations"])


@pytest.mark.parametrize("bare", [False, True], ids=["full-ref", "bare-id"])
def test_control_sequences_wrapped_with_the_checks_own_obligation_are_accepted(
    repo, tmp_path, bare
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    name = WORKED["obligations"][0]
    controls = _relabelled(name.partition("@")[0] if bare else name)
    wrapped = {**WORKED, "controls": json.dumps(controls)}
    backend = Answering(script(**{"checks.propose": proposal(wrapped, BACKLOG_CHECK, Z3, TIE)}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    read = ivl._controls(ivl.ControlsOut.model_validate_json(WORKED["controls"]))
    assert read in [check.controls for check in stored(store, Check) if check.id == "queue-trace"]


def test_control_sequences_wrapped_with_no_obligation_are_read_as_the_sequences():
    sent = json.loads(WORKED["controls"])
    wrapped = {name: [{"sequence": row} for row in rows] for name, rows in sent.items()}
    assert _read(wrapped) == sent


def test_one_control_sequence_without_its_list_is_read_as_that_sequence():
    sent = json.loads(WORKED["controls"])
    assert len(sent["known_good"]) == 1 and len(sent["known_good"][0]) > 1
    assert _read({**sent, "known_good": sent["known_good"][0]}) == sent
    one_bad = {**sent, "known_bad": sent["known_bad"][:1]}
    assert _read({**one_bad, "known_bad": sent["known_bad"][0]}) == one_bad


def test_a_reshaped_sequence_the_comparator_rejects_still_refuses_the_check(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    sent = json.loads(WORKED["controls"])
    wrong = {**WORKED, "controls": json.dumps({**sent, "known_good": sent["known_bad"][0]})}
    backend = Answering(script(**{"checks.propose": proposal(wrong, BACKLOG_CHECK, Z3, TIE)}))

    drive(store, backend, FakeRunner())

    assert "queue-trace" not in {check.id for check in stored(store, Check)}


def test_near_misses_of_the_two_readable_control_shapes_are_left_to_be_refused():
    sent = json.loads(WORKED["controls"])
    [good] = sent["known_good"]
    for near in (
        _relabelled("o99@1"),  # an obligation the check does not test
        _relabelled(["o1@1"]),  # a name that is not text
        {**sent, "known_good": [{"sequence": good, "why": "x"}]},  # no name, and an unknown key
        _relabelled(WORKED["obligations"][0], why="x"),  # a key the recorded shape does not have
        {**sent, "known_good": [*good, good[0]]},  # a step twice: one sequence, or more?
        {**sent, "known_good": [good, *good]},  # a list and loose rows together
    ):
        assert _read(near) == near
        with pytest.raises(ValueError):
            ivl.ControlsOut.model_validate(_read(near))


def test_controls_that_still_do_not_decode_without_the_bracket_are_refused_with_the_original_error():
    text = '{"known_good": [[]]], "known_bad": ]]]}'
    with pytest.raises(ValueError) as sent:
        decode_json(text)
    with pytest.raises(ValueError) as refused:
        ivl._controls_json(text)
    assert str(refused.value) == str(sent.value)


def test_controls_that_decode_as_sent_are_read_unchanged():
    assert ivl._controls_json('{"known_good": [], "known_bad": []}') == {
        "known_good": [],
        "known_bad": [],
    }


def test_an_uncheckable_entry_in_a_round_with_a_fas_issue_gaps_before_the_fas_returns(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)
    reason = "no trace reaches the backlog order"
    entry = {"obligation": BACKLOG, "reason": reason}
    seen = []
    real = ivl.verify

    def spy(ctx, runner=ivl.DOCKER):
        result = real(ctx, runner)
        seen.append((result, [gap.ref for gap in unsupported(store)]))
        return result

    monkeypatch.setattr(ivl, "verify", spy)
    backend = Answering(
        script(
            **{
                "checks.propose": answer(Z3, TIE, uncheckable=[entry]),
                "checks.qualify": qualify_with_issues([[BACKLOG]]),
                "fas.refine": [FAS, FAS],
                "fas.qualify": [QUALIFIED] * 3,
            }
        )
    )

    drive(store, backend, FakeRunner())

    assert seen[0] == (AuditStatus.DERIVING_FAS, [BACKLOG])
    (gap,) = gapped(store, BACKLOG)
    assert gap.label is GapLabel.UNSUPPORTED and gap.reason == REASON + reason


def test_a_check_row_that_names_an_open_obligation_by_its_bare_id_is_stored_under_the_full_ref(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    bare = {**BACKLOG_CHECK, "obligations": ["queue.backlog-preserved"]}
    backend = Answering(script(**{"checks.propose": proposal(bare)}))

    drive(store, backend, FakeRunner())

    (check,) = [item for item in stored(store, Check) if item.id == BACKLOG_CHECK["id"]]
    assert check.obligations == [BACKLOG]


def test_an_uncheckable_entry_with_a_bare_id_gaps_its_obligation_at_once(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    reason = "no trace reaches the rejection of a full queue"
    entry = {"obligation": "queue.rejects-when-full", "reason": reason}
    backend = Answering(
        script(**{"checks.propose": answer(BACKLOG_CHECK, TIE, Z3, uncheckable=[entry])})
    )

    drive(store, backend, FakeRunner())

    (gap,) = gapped(store, REJECTS)
    assert gap.label is GapLabel.UNSUPPORTED and gap.reason == REASON + reason


def test_a_check_that_names_bare_ids_in_its_steps_is_stored_with_the_full_refs(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner()
    bare = json.loads(
        json.dumps(BACKLOG_CHECK).replace("queue.backlog-preserved@1", "queue.backlog-preserved")
    )
    backend = Answering(script(**{"checks.propose": proposal(bare)}))

    drive(store, backend, fake)

    (check,) = [item for item in stored(store, Check) if item.id == BACKLOG_CHECK["id"]]
    assert check.obligations == [BACKLOG]
    assert {ref for step in check.body.steps for ref in step.expect.obligations} == {BACKLOG}
    assert "queue-backlog" in fake.trace_runs


def test_a_returned_obligations_checks_are_dropped_and_the_others_run_before_the_fas_returns(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)
    fake = FakeRunner()
    seen = []
    real = ivl.verify

    def spy(ctx, runner=ivl.DOCKER):
        result = real(ctx, runner)
        tested = {ref for check in stored(store, Check) for ref in check.obligations}
        seen.append((result, tested, list(fake.trace_runs)))
        return result

    monkeypatch.setattr(ivl, "verify", spy)
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    proposal(SHORT, BACKLOG_CHECK, Z3, TIE),
                    proposal(BACKLOG_CHECK),
                ],
                "checks.qualify": [qualify_with_issues([[BACKLOG]]), qualify_all()],
                "fas.refine": [FAS],
                "fas.qualify": [QUALIFIED] * 2,
            }
        )
    )

    audit = drive(store, backend, fake)

    result, tested, traces = seen[0]
    assert result is AuditStatus.DERIVING_FAS
    assert tested == {REJECTS, BOUND}  # no check of the returned obligation is stored
    assert SHORT["id"] in traces and BACKLOG_CHECK["id"] not in traces
    assert (
        f"check {BACKLOG_CHECK['id']} is dropped: {BACKLOG} is returned to be refined"
        in notes_of(store)
    )
    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert {ref: row.result for ref, row in rows(store).items()} == dict.fromkeys(
        (REJECTS, BACKLOG, BOUND), ResultKind.ESTABLISHED
    )
    second = material(backend.tasks("checks.propose")[1].prompt)["artifact"]["obligations"]
    assert [item["ref"] for item in second] == [BACKLOG]  # the others were settled before


def test_an_obligation_returned_unchanged_twice_gets_a_gap_with_the_issues_reason(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    proposal(SHORT, BACKLOG_CHECK, Z3, TIE),
                    proposal(BACKLOG_CHECK),
                ],
                "checks.qualify": qualify_with_issues([[BACKLOG]]),
                "fas.refine": [FAS, FAS],
                "fas.qualify": [QUALIFIED] * 3,
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    (gap,) = gapped(store, BACKLOG)
    assert gap.label is GapLabel.UNATTEMPTED
    assert gap.reason == (
        "No check was run in 2 rounds: it was returned to be refined: the obligation covers two claims"
    )
    assert not any(run for run in stored(store, Check) if BACKLOG in run.obligations)


def test_a_check_that_also_tests_a_returned_obligation_runs_but_does_not_judge_it(repo, tmp_path):
    """The trace tests the rejection and the returned backlog. Its bug is found, and the backlog, returned
    every round, gets its gap after two more rounds instead of a finding."""
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    proposal(WORKED, Z3, TIE),
                    proposal(BACKLOG_CHECK),
                    proposal(BACKLOG_CHECK),
                ],
                "checks.qualify": qualify_with_issues([[BACKLOG]]),
                "fas.refine": [FAS] * 3,
                "fas.qualify": [QUALIFIED] * 4,
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[REJECTS].result is ResultKind.BUG
    assert not [item for item in stored(store, Finding) if item.obligation == BACKLOG]
    (gap,) = gapped(store, BACKLOG)
    assert (
        "returned to be refined 2 times and is still disputed: the obligation covers" in gap.reason
    )


def test_a_stop_among_the_other_checks_still_returns_the_obligation_when_it_resumes(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE), worked_round()],
                "checks.qualify": [qualify_with_issues([[BACKLOG]]), qualify_all()],
                "fas.refine": [FAS],
                "fas.qualify": [QUALIFIED] * 2,
            }
        )
    )
    fake = FakeRunner()
    real = ivl.execute_check
    stopped = []

    def stop_once(*args, **kwargs):
        stopped.append(True)
        if len(stopped) == 2:
            raise Interrupted
        return real(*args, **kwargs)

    monkeypatch.setattr(ivl, "execute_check", stop_once)
    with pytest.raises(Interrupted):
        drive(store, backend, fake)
    assert not stored(store, Finding)

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    tasks = [call.task for call in backend.calls]
    refined = tasks.index("fas.refine")
    assert tasks[:refined].count("checks.propose") == 1  # returned before anything is asked again
    assert "findings.propose" not in tasks[:refined]
    ran = {run.check for run in stored(store, RunRecord)}
    assert all(digest in ran for item in stored(store, Proposal) for digest in item.checks)
    assert all(row.result is ResultKind.ESTABLISHED for row in rows(store).values())


def _rewrites():
    """A FAS refinement that gives the backlog obligation a new statement every time."""
    count = iter(range(100))

    def refine(_):
        text = f"Entries already queued stay in order when an entry is rejected, wording {next(count)}."
        return {
            "obligations": [
                {**item, "statement": text} if item["id"] == "queue.backlog-preserved" else item
                for item in FAS["obligations"]
            ]
        }

    return refine


@pytest.mark.parametrize("named", [True, False], ids=["named", "names-none"])
def test_an_obligation_disputed_after_every_rewrite_is_returned_at_most_twice(
    repo, tmp_path, named
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget=REFINING)

    def propose(material):
        refs = [item["ref"] for item in material["artifact"]["obligations"]]
        backlog = next((ref for ref in refs if "backlog" in ref), BACKLOG)
        checks = [SHORT, Z3, TIE, json.loads(json.dumps(BACKLOG_CHECK).replace(BACKLOG, backlog))]
        return proposal(*(check for check in checks if set(check["obligations"]) & set(refs)))

    def dispute(material):
        ref = next(
            (o["ref"] for o in material["artifact"]["obligations"] if "backlog" in o["ref"]), None
        )
        groups = [[ref]] if named and ref else [] if named else [[]]
        return qualify_with_issues(groups)(material)

    backend = Answering(
        script(
            **{
                "checks.propose": propose,
                "checks.qualify": dispute,
                "fas.refine": _rewrites(),
                "fas.qualify": lambda _: QUALIFIED,
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("fas.refine")) == 2
    assert len(backend.tasks("checks.propose")) == 3
    (row,) = [row for ref, row in rows(store).items() if "backlog" in ref]
    if named:
        assert row.result is ResultKind.GAP
        assert "still disputed: the obligation covers two claims" in row.limits[0]
    else:
        assert row.result is ResultKind.ESTABLISHED  # the issue says nothing about which is wrong


def test_the_note_to_the_refinement_names_only_what_is_returned():
    def issue(refs, reason):
        return ivl.IssueOut.model_validate(
            {"kind": "fas_issue", "obligations": refs, "reason": reason}
        )

    issues = [
        issue([REJECTS, BACKLOG], "unclear"),
        issue([BACKLOG], "too broad"),
        issue([], "vague"),
    ]
    spent_id = BACKLOG.split("@")[0]

    returned, spent, _, note = ivl._returned(
        [(issue, []) for issue in issues[:2]], [REJECTS, BACKLOG], {spent_id: 2}
    )
    assert (set(returned), set(spent)) == ({REJECTS}, {BACKLOG})
    assert note == f"{REJECTS} is not atomic or accurate: unclear"

    assert "vague" in ivl._returned([(issue, [REJECTS]) for issue in issues[2:]], [REJECTS], {})[3]
    assert ivl._returned([(issue, [REJECTS]) for issue in issues[2:]], [REJECTS], {"": 2}) == (
        {},
        {},
        {"": 2},
        "",
    )
