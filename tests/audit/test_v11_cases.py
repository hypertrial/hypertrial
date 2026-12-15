"""The v1.1 release gate: one test per named regression case in docs/v1.1-design.md (the scenario table and T1).

Each case reuses the scripted loop of test_ivl (the Answering backend, the FakeRunner seam, the worked example) and asserts
the outcome the table states on the stored records or on the report view. A case the engine does not satisfy is a strict
xfail whose reason records the behaviour observed; its assertion is never weakened to pass.
"""

import json
import sys
import time
from pathlib import Path

import pytest
from test_assumptions import A_CHANGED, ASSUMPTION_A
from test_ivl import (
    BACKLOG,
    BACKLOG_CHECK,
    BOUND,
    BUDGET,
    CONFIRMED,
    DROPPED,
    LEAN_BACKLOG,
    LEAN_MISSING,
    LENGTH,
    NATIVE,
    NONE,
    REJECTED,
    REJECTS,
    WORKED,
    WORKED_STEPS,
    Z3,
    Z3_IMAGE,
    Answering,
    FakeRunner,
    _reject_only,
    _relation,
    _returns,
    _sequence,
    drive,
    gaps_of,
    git,
    make_audit,
    make_repo,
    material,
    move_audit,
    new_store,
    proposal,
    rows,
    script,
    stored,
    worked_round,
)
from test_ivl import DRAFT as IVL_DRAFT

from hypertrial import proof_checker
from hypertrial.audit import execute, human, ivl, trace_harness
from hypertrial.audit.ledger import CONFLICT
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    Check,
    CheckKind,
    Finding,
    FindingState,
    Gap,
    NativeOutcome,
    NativeRun,
    Obligation,
    ProofStatus,
    Report,
    ReportState,
    ResultKind,
    RunRecord,
    TraceBody,
    Verdict,
)
from hypertrial.audit.store import Store
from hypertrial.bridge import Bridge

# The rounds a check that never qualifies gets before its obligation gaps (ledger UNQUALIFIED_LIMIT).
UNQUALIFIED_ROUNDS = 2

# The target's layout as the worked trace expects it: QueueFull is `waiting_queue.QueueFull` and WaitingQueue lives in
# `waiting_queue/queue.py`, so its repr is `<waiting_queue.queue.WaitingQueue object>`. The package re-exports the class.
PACKAGE_INIT = """class QueueFull(Exception):
    pass


from waiting_queue.queue import WaitingQueue  # noqa: E402  (after QueueFull, which queue.py imports)
"""
# The reference contract: a list-backed FIFO whose full-queue message names the capacity.
REFERENCE_QUEUE = """from waiting_queue import QueueFull


class WaitingQueue:
    def __init__(self, capacity=3):
        self._capacity = capacity
        self._items = []

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise QueueFull(f"queue is full (capacity {self._capacity})")
        self._items.append(item)

    def dequeue(self):
        return self._items.pop(0)
"""
# A valid alternate: the same contract with a deque, and a different full-queue message (both unspecified).
ALTERNATE_QUEUE = """from collections import deque

from waiting_queue import QueueFull


class WaitingQueue:
    def __init__(self, capacity=3):
        self._capacity = capacity
        self._items = deque()

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise QueueFull("no room left in the queue")
        self._items.append(item)

    def dequeue(self):
        return self._items.popleft()
"""

# The proof of the bound: the arithmetic theorem that the Discriminator rejects as unrelated in case 1.
ARITHMETIC_ONLY = "bound-z3"


@pytest.fixture
def repo(tmp_path):
    return make_repo(tmp_path)


def _judge(answers):
    """A Discriminator that qualifies every check. `answers(check_id)` adds its reviewer answers, defaulting to confirmed."""

    def verdicts(artifact):
        return {
            "verdicts": [
                {
                    "id": check["id"],
                    "verdict": "qualified",
                    "notes": "",
                    **CONFIRMED,
                    **answers(check["id"]),
                }
                for check in artifact["artifact"]["checks"]
            ],
            "issues": [],
        }

    return verdicts


def _gaps_for(store, ref):
    return [gap for gap in gaps_of(store) if gap.ref == ref]


def _names(store, kind):
    """The digests of every stored record of one kind."""
    found = []
    for name in store._names():
        try:
            store.get(name, kind)
        except ValueError:
            continue
        found.append(name)
    return found


def _observed(run: RunRecord, step: str) -> bool:
    return next(item.matched for item in run.observations if item.step == step)


def _material_steps(calls, step):
    """Each judged run's observation for one step, across the calls a reviewer task received."""
    return [
        item
        for call in calls
        for run in material(call.prompt)["artifact"]["runs"]
        for item in run["observations"]
        if item["step_id"] == step
    ]


# Table row 1: an arithmetic theorem attached to a capacity obligation.


def test_case_01_arithmetic_theorem_attached_to_a_capacity_obligation_is_rejected_as_unrelated(
    repo, tmp_path
):
    """Table row 1 (Arithmetic theorem attached to a capacity obligation): reject the proof as unrelated and record a
    gap if no qualified proof remains."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    unrelated = _judge(
        lambda check_id: {"statesObligation": False} if check_id == ARITHMETIC_ONLY else {}
    )
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3), proposal(Z3)],
                "checks.qualify": unrelated,
            }
        )
    )
    fake = FakeRunner()

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert fake.z3_runs == []
    assert not [check for check in stored(store, Check) if BOUND in check.obligations]
    assert rows(store)[BOUND].result is ResultKind.GAP
    reasons = [gap.reason for gap in _gaps_for(store, BOUND)]
    assert any(
        f"No check qualified after {UNQUALIFIED_ROUNDS} revisions" in reason
        and f"check {ARITHMETIC_ONLY} tests {BOUND}" in reason
        and "not true: states_obligation" in reason
        for reason in reasons
    )


# Table row 2: an empty or truncated negative observation sequence.


@pytest.mark.parametrize("shape", ["empty", "truncated"])
def test_case_02_an_empty_or_truncated_negative_sequence_is_refused_as_structurally_invalid(
    repo, tmp_path, shape
):
    """Table row 2 (Empty or truncated negative observation sequence): refuse the control as structurally invalid."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    complete = _sequence(WORKED_STEPS, {"d": DROPPED})
    bad = [] if shape == "empty" else complete[:-1]
    refused = {
        **WORKED,
        "controls": json.dumps({**json.loads(WORKED["controls"]), "known_bad": [bad]}),
    }
    backend = Answering(script(**{"checks.propose": [proposal(refused), worked_round()]}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert "known-bad control sequence 0 is incomplete" in backend.tasks("checks.propose")[1].prompt
    for check in stored(store, Check):
        if isinstance(check.body, TraceBody) and check.controls:
            assert all(len(seq) == len(check.body.steps) for seq in check.controls.known_bad)


# Table row 3 and T1: C rejected before D.


def test_case_03_c_rejected_before_d_is_shown_to_both_reviewers_and_leaves_the_rejection_open(
    repo, tmp_path
):
    """Table row 3 and T1 (C rejected before D): show s3 to both reviewers and leave the full-queue rejection claim
    open."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": proposal(WORKED, BACKLOG_CHECK, Z3)}))
    # C (s3) is rejected, so the queue never fills; D (s4) is then accepted, which shows nothing about the full queue.
    fake = FakeRunner(defects={"c": REJECTED, "d": NONE})

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[REJECTS].result is ResultKind.GAP
    assert _gaps_for(store, REJECTS)
    # The earlier failure is preserved and investigated: the backlog contradiction is corroborated and cites s3.
    assert any(
        f.obligation == BACKLOG
        and f.state is FindingState.CORROBORATED
        and any(cite.step == "c" for cite in f.cited)
        for f in stored(store, Finding)
    )
    for judge in ("findings.assess", "findings.corroborate"):
        shown = _material_steps(backend.tasks(judge), "c")
        assert any(item["matched"] is False for item in shown), judge


# Table row 4: changing an assumption after verification.


def test_case_04_changing_an_assumption_after_verification_marks_every_dependent_conclusion_stale(
    repo, tmp_path
):
    """Table row 4 (Changing an assumption after verification): mark all dependent conclusions stale."""
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 12})
    # c1 rests on assumption a1; c2 and c3 rest on nothing that changes.
    draft = {
        "claims": [{**IVL_DRAFT["claims"][0], "assumptions": ["a1"]}, *IVL_DRAFT["claims"][1:]],
        "assumptions": [ASSUMPTION_A],
        "coverage": IVL_DRAFT["coverage"],
    }
    answers = script(**{"cas.draft": draft, "checks.propose": worked_round()})
    drive(store, Answering(answers), FakeRunner(defects={"d": DROPPED}))
    head = store.head()
    old_report, old_fas, old_cas = head.report, head.fas, head.approved_cas
    old_checks = _names(store, Check)
    old_runs = _names(store, RunRecord)
    old_findings = _names(store, Finding)
    obligations = {store.get(d, Obligation).id: d for d in _names(store, Obligation)}
    old_rejects = obligations["queue.rejects-when-full"]
    dependent_checks = [c for c in old_checks if old_rejects in store.get(c, Check).depends]
    assert dependent_checks  # the rejection is tested by the worked trace and its runs

    # The assumption changes: a qualified edit of the CAS, then its approval. The approval drops the claim that rests on
    # the old assumption, and everything downstream of that claim goes stale.
    move_audit(store, AuditStatus.DRAFTING_CAS)
    human.edit_cas(
        store,
        head.cas,
        [{"op": "set_assumption", "assumption": {**ASSUMPTION_A, "text": A_CHANGED}}],
    )
    audit = drive(
        store,
        Answering(answers),
        FakeRunner(defects={"d": DROPPED}),
        request_id="approve-2",
    )

    assert audit.status is AuditStatus.AWAITING_REVIEW
    stale = store.stale()
    assert {old_report, old_fas, old_cas} <= stale
    assert old_rejects in stale
    assert all(check in stale for check in dependent_checks)
    assert all(
        run in stale for run in old_runs if store.get(run, RunRecord).check in dependent_checks
    )
    assert all(f in stale for f in old_findings if store.get(f, Finding).obligation == REJECTS)
    # Conclusions that rest on nothing that changed keep their freshness.
    assert obligations["queue.bound"] not in stale
    assert obligations["queue.backlog-preserved"] not in stale
    assert not any(check in stale for check in old_checks if check not in dependent_checks)
    assert store.head().report not in stale


# Table row 5: a valid alternate queue implementation.


class InProcessWorker:
    """Stands in for the Docker worker: runs the trace harness in this process on the argument the container would get."""

    def __init__(self, profile):
        pass

    def run(self, repo, rev, argv, *, timeout_seconds, **options):
        return {
            "status": "succeeded",
            "returncode": 0,
            "stdout": trace_harness.harness_output(argv[-1]),
        }

    def cancel_all(self):
        pass


class TraceRunner(FakeRunner):
    """The trace checks run the target's code through the real execute path; the proof seam is the fake's."""

    def run_trace(self, repo, revision, image, check, *, timeout):
        return execute.run_trace(repo, revision, image, check, timeout=timeout)


@pytest.fixture
def target_on_path(monkeypatch):
    """Point the harness at one target package at a time: the harness imports `waiting_queue` from PYTHONPATH roots."""

    def use(root: Path):
        _forget_waiting_queue()
        monkeypatch.syspath_prepend(str(root))
        monkeypatch.setenv("PYTHONPATH", str(root))

    monkeypatch.setattr(execute, "DockerWorker", InProcessWorker)
    yield use
    _forget_waiting_queue()


def _forget_waiting_queue():
    for name in [m for m in sys.modules if m == "waiting_queue" or m.startswith("waiting_queue.")]:
        del sys.modules[name]


def _install(root: Path, queue_module: str) -> Path:
    package = root / "waiting_queue"
    package.mkdir(parents=True)
    (package / "__init__.py").write_text(PACKAGE_INIT)
    (package / "queue.py").write_text(queue_module)
    return root


def test_case_05_a_valid_alternate_queue_implementation_raises_no_false_bug(
    repo, tmp_path, target_on_path
):
    """Table row 5 (Valid alternate queue implementation): avoid a false bug finding and preserve admitted behaviour."""
    root, revision = repo
    stores = {}
    for name, queue_module in (("reference", REFERENCE_QUEUE), ("alternate", ALTERNATE_QUEUE)):
        target = _install(tmp_path / name / "target", queue_module)
        target_on_path(target)
        store = new_store(tmp_path / name, root, revision)
        drive(store, Answering(script(**{"checks.propose": worked_round()})), TraceRunner())
        # The harness imported this run's own copy of the target, not the other run's.
        assert Path(sys.modules["waiting_queue.queue"].__file__).is_relative_to(target)
        stores[name] = store

    # The control: the reference establishes the specified behaviour under this harness.
    reference = stores["reference"]
    assert rows(reference)[REJECTS].result is ResultKind.ESTABLISHED
    assert rows(reference)[BACKLOG].result is ResultKind.ESTABLISHED

    # The alternate: no corroborated contradiction, and the same behaviour is established.
    alternate = stores["alternate"]
    contradicted = [
        f
        for f in stored(alternate, Finding)
        if f.state is FindingState.CORROBORATED and f.verdict is Verdict.CONTRADICTS
    ]
    assert contradicted == []
    assert rows(alternate)[REJECTS].result is ResultKind.ESTABLISHED
    assert rows(alternate)[BACKLOG].result is ResultKind.ESTABLISHED


# Table row 6: a sound model proof with no adequate concrete correspondence.


def test_case_06_a_sound_model_proof_without_correspondence_is_a_model_result_with_a_gap(
    repo, tmp_path
):
    """Table row 6 (Sound model proof with no adequate concrete correspondence): show a model result and an implementation
    gap."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": proposal(WORKED, BACKLOG_CHECK, Z3, LENGTH)}))
    fake = FakeRunner()

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert fake.z3_runs == ["bound-z3"]  # the proof is sound: it validates
    row = rows(store)[BOUND]
    assert row.result is ResultKind.MODEL_RESULT_WITH_GAP
    assert any(
        "the modelled operation was not exercised in the target" in limit for limit in row.limits
    )
    assert "1 model result(s) with gaps" in store.get(store.head().report, Report).summary


# Table row 7: no supported bugs.


def test_case_07_no_supported_bugs_requires_report_review_and_shows_coverage_and_gaps(
    repo, tmp_path
):
    """Table row 7 (No supported bugs): require report review and display coverage and unresolved gaps."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # The backlog trace stops before its first drain, so no run reaches the drains that test the backlog: no finding, and
    # the backlog stays an unresolved gap.
    backend = Answering(script(**{"checks.propose": [worked_round(), proposal(BACKLOG_CHECK)]}))
    fake = FakeRunner(stops={"queue-trace": "e", "queue-backlog": "dr1"})

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    head = store.head()
    report = store.get(head.report, Report)
    assert report.state is ReportState.DRAFT  # not published until a person completes the review
    assert report.summary.startswith("No supported bugs")
    view = Bridge(store.path.parent.parent).call(
        "report.view", {"auditId": store.get(head.audit, Audit).id, "digest": head.report}
    )
    assert view["state"] == "draft" and view["summary"] == report.summary
    assert view["results"]
    assert all(
        {"formal_coverage", "concrete_coverage", "limits"} <= set(row) for row in view["results"]
    )
    assert any(gap["ref"] == BACKLOG and gap["reason"] for gap in view["gaps"])


# Table row 8: the checker returns unknown, times out or errors.


@pytest.mark.parametrize(
    ("status", "detail"),
    [
        pytest.param("unknown", "z3 returned unknown (theory incomplete)", id="unknown"),
        pytest.param("incomplete", "z3 run exceeded its time limit", id="timeout"),
        pytest.param("incomplete", "the z3 image could not be started", id="error"),
    ],
)
def test_case_08_a_checker_that_returns_unknown_times_out_or_errors_leaves_its_obligation_open(
    repo, tmp_path, status, detail
):
    """Table row 8 (Checker returns unknown, times out or errors): keep the affected obligation open or record an
    appropriate gap."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": worked_round(tie=False)}))
    fake = FakeRunner(z3=status)
    run_z3 = fake.run_z3

    def faulted(check, *, timeout):
        return {**run_z3(check, timeout=timeout), "detail": detail}

    fake.run_z3 = faulted

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[BOUND].result is ResultKind.GAP
    assert _gaps_for(store, BOUND)
    # The errored proof supports no finding: any candidate it drew is rejected, never corroborated.
    assert not [
        f
        for f in stored(store, Finding)
        if f.obligation == BOUND and f.state is FindingState.CORROBORATED
    ]
    # The failed proof does not stop the work that does not depend on it.
    assert rows(store)[REJECTS].result is ResultKind.ESTABLISHED
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED


class CheckerRunner(FakeRunner):
    """The proof seam is execute.run_z3 itself, as the Docker runner wires it; only the container runtime is faked."""

    def run_z3(self, check, *, timeout):
        return execute.run_z3(check, timeout=timeout)


def _docker_past_its_timeout(context, *args, timeout=30, input_file=None, output_limit=None):
    """The Docker client as a step that outlives its timeout sees it: the call waits out the limit, then fails. Nothing is
    listed under the step's name afterwards, so the container is gone."""
    if args[0] == "run":
        time.sleep(timeout)
        raise ValueError("Docker command failed: timed out")
    return 0, b"", b""


def test_case_08b_a_z3_proof_past_its_timeout_is_incomplete_and_leaves_its_obligation_open(
    repo, tmp_path, monkeypatch
):
    """Table row 8 (Checker times out): the proof's run is incomplete, and its obligation gets a gap and is never established."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    monkeypatch.setattr(ivl, "PROOF_SECONDS", 1)  # the per-run limit the loop hands the checker
    monkeypatch.setattr(execute, "z3_image", lambda: Z3_IMAGE)
    monkeypatch.setattr(proof_checker, "local_context", lambda: "fake-context")
    monkeypatch.setattr(proof_checker, "docker", _docker_past_its_timeout)
    backend = Answering(script(**{"checks.propose": worked_round(tie=False)}))

    audit = drive(store, backend, CheckerRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    runs = [store.get(name, RunRecord) for name in _names(store, RunRecord)]
    proofs = [run.proof for run in runs if run.proof is not None]
    assert proofs  # the real checker path ran
    assert {proof.status for proof in proofs} == {ProofStatus.INCOMPLETE}
    assert all("timed out" in proof.detail for proof in proofs)
    assert rows(store)[BOUND].result is ResultKind.GAP
    assert _gaps_for(store, BOUND)
    assert not [
        f
        for f in stored(store, Finding)
        if f.obligation == BOUND and f.state is FindingState.CORROBORATED
    ]
    assert rows(store)[REJECTS].result is ResultKind.ESTABLISHED
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED


# Table row 9: reproducing a reported mismatch fails.


def test_case_09_a_mismatch_that_does_not_reproduce_is_not_corroborated_and_both_runs_are_kept(
    repo, tmp_path
):
    """Table row 9 (Reproducing a reported mismatch fails): reject corroboration and retain both runs."""
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    backend = Answering(script())

    drive(store, backend, FakeRunner(defects={"d": DROPPED}, flaky=True))

    (finding,) = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert finding.state is FindingState.REJECTED
    assert backend.tasks("findings.corroborate") == []
    assert finding.reproduction is not None and finding.reproduction in finding.runs
    # Both runs stay on the finding: the reported mismatch, and the fresh run that did not reproduce it.
    runs = [store.get(name, RunRecord) for name in finding.runs]
    assert len(runs) == 2
    assert sorted(_observed(run, "d") for run in runs) == [False, True]
    assert _observed(store.get(finding.reproduction, RunRecord), "d") is True


# Table row 10: a missing Lean image in a Z3-only batch.


def test_case_10_a_missing_lean_image_continues_the_z3_batch_and_holds_only_the_lean_work(
    repo, tmp_path
):
    """Table row 10 (Missing Lean in a Z3-only batch): continue the Z3 batch while holding work that actually requires
    Lean. The batch proves the bound in Z3 and checks the rejection by trace; the backlog is only tested by a Lean check."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": proposal(_reject_only(), Z3, LEAN_BACKLOG)}))
    fake = FakeRunner(missing=("lean",))

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == LEAN_MISSING
    assert fake.z3_runs == ["bound-z3"]
    assert fake.trace_runs == ["queue-reject"]
    assert fake.lean_runs == []
    assert not _gaps_for(store, BACKLOG)
    assert not [c for c in stored(store, Check) if c.kind is CheckKind.LEAN]


# V11-010: executable preconditions.


@pytest.mark.parametrize("reached", [True, False], ids=["condition-met", "condition-not-met"])
@pytest.mark.parametrize(
    ("check", "setup", "tested", "wrong", "ref"),
    [
        pytest.param(WORKED, "mk", "d", DROPPED, REJECTS, id="trace"),
        pytest.param(
            _relation(),
            "rb",
            "rdeq1",
            _returns("X"),
            BACKLOG,
            id="relation",
        ),
    ],
)
def test_v11_010_an_unmet_starting_condition_supports_no_contradiction(
    repo, tmp_path, check, setup, tested, wrong, ref, reached
):
    """V11-010 (Executable preconditions): an unmet precondition cannot support a downstream contradiction. The control, the
    same wrong observation from a reached starting condition, is a bug."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": lambda _: proposal(check)}))
    defects = {tested: wrong} if reached else {tested: wrong, setup: REJECTED}

    drive(store, backend, FakeRunner(defects=defects))

    contradicted = [
        finding
        for finding in stored(store, Finding)
        if finding.obligation == ref and finding.verdict is Verdict.CONTRADICTS
    ]
    if reached:
        assert any(finding.state is FindingState.CORROBORATED for finding in contradicted)
        return
    # The scripted Generator claims the contradiction all the same; the engine refuses every one.
    assert all(finding.state is FindingState.REJECTED for finding in contradicted)
    (gap,) = _gaps_for(store, ref)
    assert f"starting condition not reached: step {setup} did not match" in gap.reason


def test_v11_010_a_relation_whose_setup_was_not_attempted_names_the_step(repo, tmp_path):
    """V11-010 (Executable preconditions), the unchecked half: an execution that stops before a setup step cannot support
    the contradiction its other execution would show."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    relation = _relation()
    backend = Answering(script(**{"checks.propose": lambda _: proposal(relation)}))

    drive(store, backend, FakeRunner(stops={relation["id"]: "rb"}))

    (gap,) = _gaps_for(store, BACKLOG)
    assert "starting condition not reached: step rb was not attempted" in gap.reason
    assert not any(
        finding.verdict is Verdict.CONTRADICTS and finding.state is FindingState.CORROBORATED
        for finding in stored(store, Finding)
    )


# V11-020: conflicts.


def test_v11_020_a_result_with_conflicting_evidence_has_a_gap_that_names_the_evidence(
    repo, tmp_path
):
    """V11-020 (Conflicts): disagreement stays visible until it is resolved or recorded as a gap."""
    root, revision = repo
    store = new_store(tmp_path, root, revision, native_command=NATIVE)
    fake = FakeRunner(native=(NativeOutcome.FAILED, 1, "1 failed"))

    audit = drive(store, Answering(script()), fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    (native,) = _names(store, NativeRun)
    report = store.get(store.head().report, Report)
    results = [row for row in report.results if row.result is not ResultKind.GAP]
    assert any(row.result is ResultKind.ESTABLISHED for row in results)  # its kind is unchanged
    reported = [store.get(name, Gap) for name in report.gaps]
    for row in results:
        assert row.conflicts == [native]
        (gap,) = [gap for gap in reported if gap.ref == row.obligation and gap.reason == CONFLICT]
        assert gap.depends[1:] == row.conflicts
    refs = [row.obligation for row in results]
    view = Bridge(store.path.parent.parent).call(
        "report.view",
        {"auditId": store.get(store.head().audit, Audit).id, "digest": store.head().report},
    )
    assert {gap["ref"] for gap in view["gaps"] if gap["reason"] == CONFLICT} == set(refs)
    assert view["missing"] == []


# V11-027: audit comparison.


def test_v11_027_a_re_audit_explains_what_changed_and_never_keeps_a_prior_result_fresh(
    repo, tmp_path
):
    """V11-027 (Audit comparison): each row of a re-audit carries the prior result and the inputs that changed. Every
    obligation keeps its wording, yet one with no new evidence is a gap that is not fresh."""
    root, prior_revision = repo
    prior = new_store(tmp_path, root, prior_revision)
    drive(prior, Answering(script()), FakeRunner())
    state = prior.path.parent.parent
    token, _, _ = human.prepare_decision(state, prior, "review.complete", prior.head().report)
    human.commit_decision(state, token, "review-1")
    git(root, "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "Second revision")
    audit = make_audit(
        id="aud-2",
        repo=str(root),
        revision=git(root, "rev-parse", "HEAD"),
        scope={"paths": []},
        budget=BUDGET,
        prior="aud-1",
    )
    store = Store.create(state, audit)
    before = rows(prior)

    drive(
        store,
        Answering(script(**{"checks.propose": [worked_round(), proposal(BACKLOG_CHECK)]})),
        FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "e", "queue-backlog": "dr1"}),
        request_id="approve-2",
    )

    after = rows(store)
    assert after.keys() == before.keys()
    for ref, row in after.items():
        assert f"aud-1 at revision {prior_revision} reported this obligation as" in row.prior_note
        assert f"as {before[ref].result};" in row.prior_note
        assert set(row.replay) <= set(row.changed)  # this revision's runs are its own
        assert all(store.has(name) for name in row.changed)
    assert before[BACKLOG].result is ResultKind.ESTABLISHED
    assert after[BACKLOG].result is ResultKind.GAP and not after[BACKLOG].fresh
    assert after[REJECTS].result is ResultKind.BUG and after[REJECTS].fresh
    assert all(row.prior_note is None and row.changed == [] for row in before.values())
