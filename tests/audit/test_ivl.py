"""The Implementation Verification Loop through scripted agents and a fake runner: no Docker, no network.

Answers that depend on what the loop sent (the digests of the runs it made) are functions of the prompt's material, as a
real agent would read them. The fake runner synthesises each trace's observations by comparing the sequence it was asked
to replay with the defects a test seeds into it, using the same comparison the harness uses."""

import json
import re
from types import SimpleNamespace

import pytest
from builders import audit as make_audit
from builders import check as make_check
from builders import claim as make_claim
from builders import fas as make_fas
from builders import obligation as make_obligation
from builders import run as make_run
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, git

from hypertrial import canonical
from hypertrial.audit import engine, execute, export, human, ivl, trace_harness
from hypertrial.audit.agents import TASKS, AgentStop, FakeBackend
from hypertrial.audit.engine import Engine
from hypertrial.audit.ledger import (
    Ledger,
    agreeing,
    passes,
    ref_of,
    standing,
    starting_failure,
    unmatched,
)
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    Budget,
    CasVersion,
    Check,
    CheckKind,
    CritiqueVerdict,
    FasVersion,
    Finding,
    FindingState,
    Gap,
    GapLabel,
    Guidance,
    HoldAction,
    InventoryKind,
    Loop,
    NativeOutcome,
    NativeRun,
    Obligation,
    Observed,
    ProofBody,
    Proposal,
    Raises,
    Report,
    ResultKind,
    Returns,
    RunOutcome,
    RunRecord,
    ToolIdentity,
    Verdict,
)
from hypertrial.audit.report import CONSTRUCTED, REPLACED, build_draft
from hypertrial.audit.store import REPLAY, Store

BUDGET = {"dollars": 5.0, "wall_clock_seconds": 3600, "scl_rounds": 3, "ivl_rounds": 5}
QUEUE_PATH = "src/waiting_queue/__init__.py"
QUEUE = """class QueueFull(Exception):
    pass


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
IMAGE = "sha256:" + "1" * 64
Z3_IMAGE = "sha256:" + "2" * 64
LEAN_IMAGE = "sha256:" + "3" * 64
Z3_MISSING = "The Z3 image is not built. Build it in Settings."
LEAN_MISSING = "The Lean image is not built. Build it in Settings."
REJECTS = "queue.rejects-when-full@1"
BACKLOG = "queue.backlog-preserved@1"
BOUND = "queue.bound@1"


def _returns(value):
    """An expected return in the wire form: the value as JSON text."""
    return {"kind": "returns", "value": json.dumps(value)}


NONE = _returns(None)
REJECTED = {"kind": "raises", "exception": "waiting_queue.QueueFull"}
DROPPED = NONE  # the seeded silent drop: a full queue returns None instead of raising
TOOL_TRACE = ToolIdentity(package_version="1.0.0", package_digest="a" * 64, harness_sha256="b" * 64)
TOOL_Z3 = ToolIdentity(package_version="1.0.0", package_digest="a" * 64, checker={"engine": "z3"})
TOOL_LEAN = ToolIdentity(
    package_version="1.0.0", package_digest="a" * 64, checker={"engine": "lean-comparator"}
)
LEAN_IMAGE = "sha256:" + "3" * 64

DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "A full queue rejects a new entry with QueueFull.",
            "kind": "observation",
            "sources": [{"path": QUEUE_PATH, "lines": [10, 13], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
        {
            "id": "c2",
            "text": "Entries already queued stay in order when a new entry is rejected.",
            "kind": "observation",
            "sources": [{"path": QUEUE_PATH, "lines": [15, 16], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
        {
            "id": "c3",
            "text": "The queue never holds more than its capacity.",
            "kind": "observation",
            "sources": [{"path": QUEUE_PATH, "lines": [6, 8], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
    ],
    "coverage": [{"path": QUEUE_PATH, "claimIds": ["c1", "c2", "c3"]}],
}
FAS = {
    "obligations": [
        {
            "id": "queue.rejects-when-full",
            "statement": "A full queue rejects a new entry with QueueFull.",
            "claimIds": ["c1"],
            "evidence": "behavioral",
            "cornerstone": True,
        },
        {
            "id": "queue.backlog-preserved",
            "statement": "Entries already queued stay in order when a new entry is rejected.",
            "claimIds": ["c2"],
            "evidence": "behavioral",
            "cornerstone": True,
        },
        {
            "id": "queue.bound",
            "statement": "The queue never holds more than its capacity.",
            "claimIds": ["c3"],
            "evidence": "proof",
            "cornerstone": True,
        },
    ]
}
QUALIFIED = {"verdict": "qualified"}
CAS_QUALIFIED = {"verdict": "qualified", "blockingDefects": []}
SCL = {
    "cas.draft": DRAFT,
    "cas.challenge": NO_HITS,
    "cas.qualify": CAS_QUALIFIED,
    "fas.derive": FAS,
    "fas.qualify": QUALIFIED,
}


def _step(sid, op, outcome, obligations, **fields):
    return {
        "op": op,
        "id": sid,
        "expect": {"observation": f"{sid}.o", "obligations": obligations, "outcome": outcome},
        **fields,
    }


def _construct(sid, obligations=()):
    return _step(
        sid,
        "construct",
        {
            "kind": "returns",
            "value": json.dumps(
                {"repr": "<waiting_queue.queue.WaitingQueue object>", "type": "WaitingQueue"}
            ),
        },
        list(obligations),
        target="waiting_queue.WaitingQueue",
        args=["3"],
    )


def _call(sid, receiver, method, outcome, obligations, args=()):
    return _step(
        sid,
        "call",
        outcome,
        obligations,
        receiver=receiver,
        method=method,
        args=[json.dumps(arg) for arg in args],
    )


def _steps(with_full: bool):
    """Fill A, B, C; enqueue D (QueueFull) when with_full; dequeue A; enqueue E; drain B, C, E."""
    steps = [_construct("mk")]
    steps += [_call(x, "mk", "enqueue", NONE, [BACKLOG], [x.upper()]) for x in "abc"]
    if with_full:
        steps.append(_call("d", "mk", "enqueue", REJECTED, [REJECTS], ["D"]))
    steps.append(_call("deq1", "mk", "dequeue", _returns("A"), [BACKLOG]))
    steps.append(_call("e", "mk", "enqueue", NONE, [BACKLOG], ["E"]))
    for sid, value in (("dr1", "B"), ("dr2", "C"), ("dr3", "E")):
        steps.append(_call(sid, "mk", "dequeue", _returns(value), [BACKLOG]))
    return steps


def _sequence(steps, overrides=None):
    overrides = overrides or {}
    return [
        {
            "step": step["id"],
            "observation": step["expect"]["observation"],
            "outcome": overrides.get(step["id"], step["expect"]["outcome"]),
        }
        for step in steps
    ]


def _trace(check_id, obligations, steps, coverage, bad):
    """A trace check whose known-bad sequences each change the observations named in one override map of bad."""
    body = {
        "entry_point": "waiting_queue.WaitingQueue",
        "initial_state": "{}",
        "steps": steps,
    }
    return {
        "id": check_id,
        "kind": "trace",
        "obligations": obligations,
        "coverage": coverage,
        "body": body,
        "controls": json.dumps(
            {
                "known_good": [_sequence(steps)],
                "known_bad": [_sequence(steps, overrides) for overrides in bad],
            }
        ),
    }


WORKED_STEPS = _steps(with_full=True)
# The worked steps with the fill untagged: the rejection is the first step that tests a kept obligation in a narrowing.
UNTESTED_FILL = [
    step
    if step["id"] not in ("a", "b", "c")
    else {**step, "expect": {**step["expect"], "obligations": []}}
    for step in WORKED_STEPS
]
# One known-bad sequence per obligation: the full queue's enqueue for REJECTS, the dequeue for BACKLOG.
WORKED = _trace(
    "queue-trace",
    [REJECTS, BACKLOG],
    WORKED_STEPS,
    "fill, reject, drain",
    [{"d": DROPPED}, {"deq1": _returns("X")}],
)
BACKLOG_CHECK = _trace(
    "queue-backlog",
    [BACKLOG],
    _steps(with_full=False),
    "fill, drain",
    [{"dr1": _returns("X")}],
)
TIE_STEPS = [_construct("mk"), _call("e", "mk", "enqueue", NONE, [BOUND], ["A"])]
TIE = _trace("bound-trace", [BOUND], TIE_STEPS, "one enqueue", [{"e": REJECTED}])
# A rejection with two setup steps its mismatch does not need: the smallest reproduction keeps mk and d.
SHORT = _trace(
    "queue-short",
    [REJECTS],
    [
        _construct("mk"),
        _construct("spare1"),
        _construct("spare2"),
        _call("d", "mk", "enqueue", REJECTED, [REJECTS], ["D"]),
    ],
    "one rejected enqueue",
    [{"d": DROPPED}],
)
# Two rejections in one trace: when the first drops its entry, the second one's mismatch comes after the cut.
TWICE = _trace(
    "queue-twice",
    [REJECTS],
    [
        _construct("mk"),
        _call("d", "mk", "enqueue", REJECTED, [REJECTS], ["D"]),
        _call("e", "mk", "enqueue", REJECTED, [REJECTS], ["E"]),
    ],
    "two rejected enqueues",
    [{"d": DROPPED}],
)
# The operation the bound's model stands for: a trace ties it only by calling enqueue on the class it names.
MODEL = {
    "path": QUEUE_PATH,
    "lines": [6, 8],
    "target": "waiting_queue.WaitingQueue",
    "operation": "enqueue",
    "transitions": "entries grow by one per enqueue and never pass the capacity",
}
Z3 = {
    "id": "bound-z3",
    "kind": "z3",
    "obligations": [BOUND],
    "coverage": "every integer count",
    "body": {
        "source": "(declare-const n Int)\n(assert (>= n 0))\n(assert (! (not (>= (+ n 1) 1)) :named negated_property))\n(check-sat)\n",
        "stated_property": "a count plus one is at least the count",
        "assumptions": ["the count is never negative"],
        "model_of": [MODEL],
    },
}


def proposal(*checks):
    return {"checks": list(checks)}


def worked_round(tie=True):
    """The worked example's checks: a trace for the rejection, a clean trace for the backlog (the rejection's trace cannot
    establish it, since the seeded drop at d is a mismatch before its later steps), a proof of the bound, and optionally
    the trace that ties the bound's model to the code."""
    return proposal(WORKED, BACKLOG_CHECK, Z3, *([TIE] if tie else []))


CONFIRMED = {
    "statesObligation": True,
    "notWeaker": True,
    "assumptionsAcceptable": True,
    "premiseFollows": True,
}


def qualify_all(verdict="qualified", notes="", **answers):
    def answer(material):
        return {
            "verdicts": [
                {"id": check["id"], "verdict": verdict, "notes": notes, **CONFIRMED, **answers}
                for check in material["artifact"]["checks"]
            ],
            "issues": [],
        }

    return answer


def _tested(run):
    """The observations that test the obligation; the rest of a run is context."""
    return [item for item in run["observations"] if item["tests_obligation"]]


def _differs(run, item):
    """Whether a tested observation mismatches: an unmatched step of a trace, or an observation in a relation's differing pair.
    A relation's wire carries no matched flag, only its pairs."""
    if run["kind"] == "relation":
        return any(
            not pair["same"] and item["observation_id"] in (pair["left"], pair["right"])
            for pair in run["pairs"]
        )
    return not item["matched"]


def _agrees(run, item):
    if run["kind"] == "relation":
        return any(
            pair["same"] and item["observation_id"] in (pair["left"], pair["right"])
            for pair in run["pairs"]
        )
    return item["matched"]


def _mismatched(run):
    return any(_differs(run, item) for item in _tested(run))


def _refuted(run):
    return run["proof"] is not None and run["proof"]["status"] == "refuted"


def _passes_trace(run):
    """The fake's reading of the cut rule: every tested step matched and came before the run's first step that did not. A
    relation passes when every pair is the same."""
    if run["kind"] == "relation":
        return bool(run["pairs"]) and all(pair["same"] for pair in run["pairs"])
    observations = run["observations"]
    cut = next((i for i, item in enumerate(observations) if not item["matched"]), len(observations))
    tested = [i for i, item in enumerate(observations) if item["tests_obligation"]]
    return bool(tested) and all(i < cut for i in tested)


def finding_for(material):
    """A Generator's finding: a contradiction from a run that mismatched, else support from the runs that passed."""
    artifact = material["artifact"]
    runs = artifact["runs"]
    ref = artifact["obligation"]["ref"]
    bad = [run for run in runs if _mismatched(run) or _refuted(run)]
    if bad:
        run = bad[0]
        return {
            "verdict": "contradicts",
            "runs": [run["digest"]],
            "cited": [
                {"step": item["step_id"], "observation": item["observation_id"]}
                for item in _tested(run)
                if _differs(run, item)
            ],
            "statement": f"The run shows {ref} broken.",
        }
    passing = [
        run
        for run in runs
        if (run["proof"] and run["proof"]["status"] == "validated")
        or (not run["proof"] and not run["unattempted"] and _passes_trace(run))
    ]
    return {
        "verdict": "supports",
        "runs": [run["digest"] for run in passing],
        "cited": [
            {"step": item["step_id"], "observation": item["observation_id"]}
            for run in passing
            for item in _tested(run)
        ],
        "statement": f"The runs meet {ref}.",
    }


def assess(material):
    """The blind first review, read from the runs alone: the verdict the runs show, as an independent reviewer would give it."""
    answer = finding_for(material)
    if answer["verdict"] == "contradicts":
        return {
            "verdict": "contradicts",
            "notes": "a tested step did not match",
        }
    if answer["verdict"] == "supports":
        confirmed = confirm(material)
        return {
            "verdict": "supports",
            "exercised": confirmed["exercised"],
            "steps": confirmed["steps"],
            "notes": "the runs meet the obligation",
        }
    return {"verdict": "open", "notes": "the runs do not settle it"}


def corroborate(material):
    return {"verdict": "reproduced", "notes": "the fresh run shows the same mismatch"}


def confirm(material):
    """Confirms a supports finding: the matched steps the runs show exercise the obligation, and name them."""
    runs = material["artifact"]["runs"]
    matched = [item["step_id"] for run in runs for item in _tested(run) if _agrees(run, item)]
    proven = any(run["proof"] and run["proof"]["status"] == "validated" for run in runs)
    return {
        "verdict": "confirmed",
        "exercised": bool(matched) or proven,
        "steps": matched,
        "notes": "the observations meet the standard",
    }


def proposed_fix(material):
    """A Generator's fix for a supported bug: it names the obligation and the witness it was given, and one change."""
    artifact = material["artifact"]
    return {
        "obligation": artifact["obligation"]["ref"],
        "witness": artifact["witness"]["digest"],
        "proposal": "Raise QueueFull when the queue is full, rather than returning None.",
    }


def script(**overrides):
    base = {
        **SCL,
        "checks.propose": [worked_round()],
        "checks.qualify": qualify_all(),
        "findings.propose": finding_for,
        "findings.assess": assess,
        "findings.corroborate": corroborate,
        "findings.confirm": confirm,
        "guidance.propose": proposed_fix,
    }
    base.update(overrides)
    return base


def material(prompt: str) -> dict:
    start = prompt.index("<<<UNTRUSTED MATERIAL\n") + len("<<<UNTRUSTED MATERIAL\n")
    return json.loads(prompt[start : prompt.index("\nUNTRUSTED MATERIAL>>>")])


class Answering(FakeBackend):
    """FakeBackend whose scripted answers may be functions of the material the loop sent. A function at the head of a
    list is consumed like any answer; a function under a task answers every call to that task."""

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        scripted = self._script.get(task)
        if isinstance(scripted, list) and scripted and callable(scripted[0]):
            scripted[0] = scripted[0](material(prompt))
        elif callable(scripted):
            self._script[task] = scripted(material(prompt))
            try:
                return super().send(role, task, system, prompt, schema, timeout_seconds)
            finally:
                self._script[task] = scripted
        return super().send(role, task, system, prompt, schema, timeout_seconds)

    def tasks(self, task):
        return [call for call in self.calls if call.task == task]


def trace_run(revision, check, defects, stop):
    """A trace's run as the harness reports it: each step runs and is compared, or the replay stops before `stop`."""
    observations, unattempted, halted = [], [], False
    for step in check.body.steps:
        if stop is not None and (halted or step.id == stop):
            halted = True
            unattempted.append(step.id)
            continue
        expected = step.expect.outcome.model_dump(mode="json")
        seen = defects.get(step.id, expected)
        if seen["kind"] == "returns":
            observed, comparable = Returns(value=seen["value"]), {"returned": seen["value"]}
        else:
            observed, comparable = (
                Raises(exception=seen["exception"]),
                {"raised": seen["exception"]},
            )
        observations.append(
            Observed(
                step=step.id,
                observation=step.expect.observation,
                expected=step.expect.outcome,
                observed=observed,
                # An object JSON cannot carry is shown by its summary and has no digest.
                sha256=trace_harness.digest(seen["value"])
                if seen["kind"] == "returns"
                and not (isinstance(seen["value"], dict) and "repr" in seen["value"])
                else None,
                matched=trace_harness.matches(expected, comparable),
            )
        )
    if any(not item.matched for item in observations):
        outcome = RunOutcome.FAILED
    elif unattempted:
        outcome = RunOutcome.STOPPED
    else:
        outcome = RunOutcome.PASSED
    return {
        "revision": revision,
        "image": IMAGE,
        "tool": TOOL_TRACE,
        "entry_point": check.body.entry_point,
        "observations": observations,
        "unattempted": unattempted,
        "outcome": outcome,
        "limits": ["behavioral: covers only the steps of this trace"],
    }


class FakeRunner:
    """The trusted runner's seam. `defects` seeds the silent drop; `stops` ends a trace's replay early; `flaky` shows the
    defects only on its first run, so a reproduction does not match; `missing` names the checker images that are not built ("z3", "lean"); `errors` names traces whose harness run is an error with no observations; `errors_once` names traces whose first run is such an error."""

    def __init__(
        self,
        *,
        defects=None,
        stops=None,
        missing=(),
        flaky=False,
        z3="validated",
        errors=(),
        errors_once=(),
        native=(NativeOutcome.PASSED, 0, "2 passed"),
        clean=(),
    ):
        self.defects = dict(defects or {})
        self.native = native
        self.clean = set(clean)  # checks that run without the seeded defects
        self.native_runs: list[list[str]] = []
        self.stops = dict(stops or {})
        self.errors = set(errors)
        self.errors_once = set(errors_once)
        self.missing = set(missing)
        self.flaky = flaky
        self.z3_status = z3
        self.trace_runs: list[str] = []
        self.z3_runs: list[str] = []
        self.lean_runs: list[str] = []

    def prepare_image(self, repo, revision):
        return IMAGE

    def z3_image(self):
        if "z3" in self.missing:
            raise ValueError(Z3_MISSING)
        return Z3_IMAGE

    def lean_image(self):
        if "lean" in self.missing:
            raise ValueError(LEAN_MISSING)
        return LEAN_IMAGE

    def trace_image_built(self, image):
        return True

    def run_trace(self, repo, revision, image, check, *, timeout):
        defects = {} if check.id in self.clean or (self.flaky and self.trace_runs) else self.defects
        # A smallest reproduction keeps its check's id, so it is recorded apart and not stopped, errored or counted with it.
        key = (
            f"{check.id} reduced"
            if check.qualification.notes.startswith("reduced from")
            else check.id
        )
        self.trace_runs.append(key)
        run = trace_run(revision, check, defects, self.stops.get(key))
        first_run_errors = key in self.errors_once and self.trace_runs.count(key) == 1
        if key in self.errors or first_run_errors:
            run = {
                **run,
                "observations": [],
                "unattempted": [step.id for step in check.body.steps],
                "outcome": RunOutcome.ERROR,
                "limits": ["harness error: a step reached outside the allowed packages"],
            }
        return run

    def run_z3(self, check, *, timeout):
        self.z3_runs.append(check.id)
        status = self.z3_status
        return {
            "status": status,
            "detail": "fake z3",
            "counterexample": "(define-fun n () Int 0)" if status == "refuted" else None,
            "image": Z3_IMAGE,
            "tool": TOOL_Z3,
        }

    def run_lean(self, check, *, timeout):
        self.lean_runs.append(check.id)
        return {
            "status": "validated",
            "detail": "fake lean",
            "counterexample": None,
            "image": LEAN_IMAGE,
            "tool": TOOL_LEAN,
        }

    def run_native(self, repo, revision, image, command, *, timeout):
        self.native_runs.append(command)
        outcome, returncode, output = self.native
        return {
            "revision": revision,
            "image": image,
            "outcome": outcome,
            "returncode": returncode,
            "output": output,
        }

    def audit_lean(self, body):
        return {"status": "accepted", "detail": "fake audit"}

    def as_runner(self) -> ivl.Runner:
        return ivl.Runner(
            prepare_image=self.prepare_image,
            run_trace=self.run_trace,
            run_z3=self.run_z3,
            run_lean=self.run_lean,
            run_native=self.run_native,
            audit_lean=self.audit_lean,
            z3_image=self.z3_image,
            lean_image=self.lean_image,
            trace_image_built=self.trace_image_built,
        )


def make_repo(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src" / "waiting_queue").mkdir(parents=True)
    (root / QUEUE_PATH).write_text(QUEUE)
    return root, commit(root)


@pytest.fixture
def repo(tmp_path):
    return make_repo(tmp_path)


def new_store(tmp_path, root, revision, budget=None, paths=(), native_command=()):
    audit = make_audit(
        repo=str(root),
        revision=revision,
        scope={"paths": list(paths)},
        budget=budget or BUDGET,
        native_command=list(native_command),
    )
    return Store.create(tmp_path / "state", audit)


def run_engine(store, backend, fake, clock=lambda: 0.0, cancelled=lambda: None):
    state = store.path.parent.parent
    engine_ = Engine(
        store,
        clock=clock,
        cancelled=cancelled,
        approvals=engine.JournalApprovals(state, store.path.name),
        steps={
            **engine.DEFAULT_STEPS,
            AuditStatus.VERIFYING: lambda ctx: ivl.verify(ctx, fake.as_runner()),
        },
    )
    return engine_.run(lambda audit, spent: backend)


def drive(store, backend, fake, request_id="approve-1", clock=lambda: 0.0, cancelled=lambda: None):
    """Run until the audit rests. The CAS is approved at its gate, as a person would, and the run resumes. A state
    directory's decisions share one journal, so a second audit in it approves under its own request ID."""
    audit = run_engine(store, backend, fake, clock, cancelled)
    if audit.status is AuditStatus.AWAITING_CAS_APPROVAL:
        state = store.path.parent.parent
        token, _, _ = human.prepare_decision(state, store, "cas.approval", store.head().cas)
        human.commit_decision(state, token, request_id)
        audit = run_engine(store, backend, fake, clock, cancelled)
    return audit


def gaps_of(store):
    return [store.get(event.record, Gap) for event in store.events() if event.kind == "gap"]


def stored(store, kind):
    found = []
    for name in store._names():
        try:
            found.append(store.get(name, kind))
        except ValueError:
            continue
    return found


def rows(store):
    return {row.obligation: row for row in store.get(store.head().report, Report).results}


def test_the_worked_example_corroborates_the_rejection_and_establishes_the_rest(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())
    fake = FakeRunner(defects={"d": DROPPED})

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    results = rows(store)
    assert results[REJECTS].result is ResultKind.BUG
    assert results[BACKLOG].result is ResultKind.ESTABLISHED
    assert results[BOUND].result is ResultKind.ESTABLISHED
    assert store.get(store.head().report, Report).summary.startswith("1 supported bug")
    # The bug is reproduced by a second run of the same check and judged by two separate Discriminators.
    assert fake.trace_runs.count("queue-trace") == 2
    # Every finding gets a blind first review; only the contradiction is corroborated by a second review that sees it.
    assert len(backend.tasks("findings.assess")) == 3
    assert len(backend.tasks("findings.corroborate")) == 1
    (bug,) = [
        f
        for f in stored(store, Finding)
        if f.state is FindingState.CORROBORATED and f.obligation == REJECTS
    ]
    assert (
        bug.verdict.value == "contradicts"
        and bug.reproduction is not None
        and len(bug.critiques) == 2
    )
    blind, second = bug.critiques
    assert (blind.agent, blind.blind, blind.assessed) == (
        "findings.assess.1",
        True,
        Verdict.CONTRADICTS,
    )
    assert (second.agent, second.blind, second.assessed) == ("findings.corroborate.2", False, None)
    assert not gaps_of(store)


def test_no_supported_bugs_is_said_plainly_when_every_run_matches(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    report = store.get(store.head().report, Report)
    assert report.summary.startswith("No supported bugs")
    assert "3 obligations: 3 established, 0 supported bug(s)" in report.summary
    assert "0 gap record(s)" in report.summary
    assert all(row.result is ResultKind.ESTABLISHED for row in report.results)
    assert backend.tasks("findings.corroborate") == []


def test_a_proof_with_a_tying_trace_is_established_and_without_one_it_is_a_model_result(
    repo, tmp_path
):
    root, revision = repo
    tied = new_store(tmp_path / "tied", root, revision)
    drive(tied, Answering(script()), FakeRunner())
    assert rows(tied)[BOUND].result is ResultKind.ESTABLISHED
    assert rows(tied)[BOUND].applicability == "implementation"

    untied = new_store(tmp_path / "untied", root, revision)
    drive(untied, Answering(script(**{"checks.propose": [worked_round(tie=False)]})), FakeRunner())
    row = rows(untied)[BOUND]
    assert row.result is ResultKind.MODEL_RESULT_WITH_GAP
    assert row.applicability == "model"
    assert row.replay and row.fresh


def test_a_check_that_needs_revision_is_revised_with_the_notes_and_then_qualified(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [qualify_all("revise", "name the dropped item"), qualify_all()],
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert "name the dropped item" in backend.tasks("checks.propose")[1].prompt
    assert all(
        "notes" not in material(call.prompt)
        for call in backend.calls
        if call.role == "discriminator"
    )
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_a_check_revised_twice_without_qualifying_leaves_a_gap_for_each_obligation_it_touched(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": qualify_all("revise", "still unclear"),
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert {gap.ref for gap in gaps_of(store) if gap.label is GapLabel.UNATTEMPTED} >= {
        REJECTS,
        BACKLOG,
    }
    assert rows(store)[REJECTS].result is ResultKind.GAP


def test_an_unqualified_gap_reason_keeps_only_the_last_round_notes_that_name_its_obligation(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def revised(attempt):
        return _verdicts(
            {
                "id": "queue-trace",
                "verdict": "revise",
                "notes": f"queue.rejects-when-full@1: {attempt} attempt",
            },
            {
                "id": "bound-z3",
                "verdict": "revise",
                "notes": f"queue.bound@1: {attempt} count",
            },
            {"id": "bound-trace", "verdict": "revise", "notes": "the trace is thin"},
        )

    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [revised("first"), revised("second")],
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(gaps_of(store)) == 3
    gaps = {gap.ref: gap.reason for gap in gaps_of(store)}
    assert gaps[REJECTS] == (
        "No check qualified after 2 revisions: "
        "check queue-trace: queue.rejects-when-full@1: second attempt"
    )
    assert gaps[BOUND] == (
        "No check qualified after 2 revisions: check bound-z3: queue.bound@1: second count"
    )
    assert gaps[BACKLOG] == (
        "No check qualified after 2 revisions: no check that tests it was accepted"
    )


def test_a_batch_obligation_no_proposed_check_covers_is_noted_and_that_note_is_its_gap_reason(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(BACKLOG_CHECK), proposal(BACKLOG_CHECK)],
                "checks.qualify": qualify_all("revise", "still unclear"),
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    first = min(stored(store, Proposal), key=lambda item: item.round)
    assert "no check was proposed for queue.rejects-when-full@1" in first.notes
    assert "no check was proposed for queue.bound@1" in first.notes
    assert "no check was proposed for queue.backlog-preserved@1" not in first.notes
    assert len(gaps_of(store)) == 3
    gaps = {gap.ref: gap.reason for gap in gaps_of(store)}
    assert gaps[REJECTS] == (
        "No check qualified after 2 revisions: no check was proposed for queue.rejects-when-full@1"
    )
    assert gaps[BOUND] == (
        "No check qualified after 2 revisions: no check was proposed for queue.bound@1"
    )


def test_an_engine_check_failure_is_fed_back_as_a_note_for_the_next_round(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    unknown = {**WORKED, "obligations": ["queue.unknown@1"]}
    backend = Answering(script(**{"checks.propose": [proposal(unknown), worked_round()]}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("checks.propose")) == 2
    assert "queue.unknown@1" in backend.tasks("checks.propose")[1].prompt


def test_a_gap_verdict_records_an_unsupported_gap_for_each_obligation_the_check_touched(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    gap_verdict = {
        "verdicts": [{"id": "queue-trace", "verdict": "gap", "notes": "needs a clock"}],
        "issues": [],
    }

    drive(store, Answering(script(**{"checks.qualify": [gap_verdict]})), FakeRunner())

    gaps = [gap for gap in gaps_of(store) if gap.label is GapLabel.UNSUPPORTED]
    assert {gap.ref for gap in gaps} == {REJECTS, BACKLOG}
    assert all(gap.reason == "needs a clock" for gap in gaps)


def test_an_early_stopped_replay_leaves_the_obligation_it_did_not_reach_as_a_gap(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    backend = Answering(script(**{"checks.propose": [worked_round(), proposal(BACKLOG_CHECK)]}))

    audit = drive(
        store,
        backend,
        FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "e", "queue-backlog": "dr1"}),
    )

    assert audit.status is AuditStatus.AWAITING_REVIEW
    gaps = [gap for gap in gaps_of(store) if gap.ref == BACKLOG]
    assert gaps and gaps[0].label is GapLabel.UNATTEMPTED
    assert rows(store)[BACKLOG].result is ResultKind.GAP
    assert rows(store)[BACKLOG].applicability == "none"
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_a_trace_that_reached_every_step_testing_an_obligation_leaves_it_inconclusive(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    reject = {"verdict": "rejected", "notes": "not convinced"}
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "findings.corroborate": reject,
                "findings.confirm": reject,
            }
        )
    )

    # The replay stops at deq1, after every step that tests REJECTS; only BACKLOG's steps are left unattempted.
    audit = drive(
        store,
        backend,
        FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "deq1"}),
    )

    assert audit.status is AuditStatus.AWAITING_REVIEW
    (gap,) = [gap for gap in gaps_of(store) if gap.ref == REJECTS]
    assert gap.label is GapLabel.INCONCLUSIVE
    assert gap.reason.startswith(
        "No run settled queue.rejects-when-full@1 in 2 rounds: its findings were not corroborated ("
    )  # the runs' limits follow in brackets


def test_a_second_check_that_covers_the_obligation_prevents_its_gap(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, TIE)]}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "e"}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert not [gap for gap in gaps_of(store) if gap.ref == BACKLOG]
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED


def test_a_contradiction_that_cites_a_step_its_runs_do_not_show_is_rejected_by_the_engine(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    fake = FakeRunner(defects={"d": DROPPED})

    def wrong_cite(material):
        answer = finding_for(material)
        if answer["verdict"] == "contradicts":
            answer["cited"] = [{"step": "zz", "observation": "zz.o"}]
        return answer

    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round(), worked_round()],
                "findings.propose": wrong_cite,
            }
        )
    )
    audit = drive(store, backend, fake)
    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET

    engine.set_budget(store, Budget.model_validate({**BUDGET, "ivl_rounds": 3}))
    audit = run_engine(store, backend, fake)

    # Every round rejects the finding, so the obligation keeps its gap once the attempt limit is reached.
    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[REJECTS].result is ResultKind.GAP
    findings = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert findings and all(f.state is FindingState.REJECTED for f in findings)
    assert all(f.critiques[0].agent == "engine" for f in findings)
    assert not [
        f
        for f in stored(store, Finding)
        if f.state is FindingState.CORROBORATED and f.obligation == REJECTS
    ]


def test_a_reproduction_that_does_not_match_is_not_corroborated(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    backend = Answering(script())

    drive(store, backend, FakeRunner(defects={"d": DROPPED}, flaky=True))

    (finding,) = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert finding.state is FindingState.REJECTED
    assert finding.reproduction is not None
    assert (finding.critiques[0].agent, finding.critiques[0].notes) == (
        "engine",
        "the fresh run did not show the same mismatch",
    )
    # The engine compares the runs itself: neither reviewer is asked.
    assert [call for call in backend.tasks("findings.assess") if REJECTS in call.prompt] == []
    assert backend.tasks("findings.corroborate") == []


def test_the_blind_review_is_never_asked_whether_the_mismatch_was_reproduced():
    assert "reproduced" not in ivl.ASSESS_SCHEMA["properties"]
    assert "reproduced" not in TASKS["findings.assess"][1]


def test_one_discriminator_that_rejects_leaves_the_bug_uncorroborated(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    reject = {"verdict": "rejected", "notes": "the witness is the test's own doing"}
    backend = Answering(script(**{"findings.corroborate": reject}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    (finding,) = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert finding.state is FindingState.REJECTED
    assert len(finding.critiques) == 2


@pytest.mark.parametrize("defects", [{"d": DROPPED}, None], ids=["contradicts", "supports"])
def test_the_blind_review_is_shown_the_runs_and_never_the_proposal(repo, tmp_path, defects):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def worded(material):
        return {**finding_for(material), "statement": "PROPOSED-WORDING"}

    backend = Answering(script(**{"findings.propose": worded}))
    drive(store, backend, FakeRunner(defects=defects))

    blind = backend.tasks("findings.assess")
    assert blind and all("PROPOSED-WORDING" not in call.prompt for call in blind)
    for call in blind:
        assert set(material(call.prompt)["artifact"]) == {"review", "obligation", "runs"}


@pytest.mark.parametrize(
    "blind",
    [
        {"verdict": "open", "notes": "the runs do not settle it"},
        {"verdict": "supports", "exercised": True, "steps": [], "notes": "the runs meet it"},
    ],
    ids=["open", "opposite"],
)
def test_a_blind_review_that_disagrees_rejects_the_finding_and_both_reviews_are_kept(
    repo, tmp_path, blind
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    backend = Answering(script(**{"findings.assess": blind}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    (finding,) = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert finding.state is FindingState.REJECTED and finding.verdict is Verdict.CONTRADICTS
    first, second = finding.critiques
    assert (first.agent, first.blind, first.assessed) == (
        "findings.assess.1",
        True,
        Verdict(blind["verdict"]),
    )
    assert first.verdict is CritiqueVerdict.REJECTED
    assert first.notes == f"assessed {blind['verdict']}: {blind['notes']}"
    assert (second.agent, second.blind, second.assessed) == ("findings.corroborate.2", False, None)
    assert second.verdict is CritiqueVerdict.REPRODUCED
    assert len(backend.tasks("findings.corroborate")) == 1


def test_a_missing_z3_image_stops_only_its_check_and_holds_once_only_the_proof_is_left(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())
    fake = FakeRunner(missing=("z3",))

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == Z3_MISSING
    assert audit.hold_action is HoldAction.OPEN_SETTINGS
    assert fake.z3_runs == []
    assert sorted(fake.trace_runs) == ["bound-trace", "queue-backlog", "queue-trace"]
    assert not [check for check in stored(store, Check) if check.kind is CheckKind.Z3]


def test_a_missing_lean_image_does_not_stop_a_z3_check_or_a_trace_check_in_the_same_batch(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [worked_round(tie=False)]}))
    fake = FakeRunner(missing=("lean",))

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert fake.z3_runs == ["bound-z3"] and sorted(fake.trace_runs) == [
        "queue-backlog",
        "queue-trace",
    ]


def _reject_only():
    """The worked trace with every call tagged only with the rejection obligation."""
    steps = [
        {**step, "expect": {**step["expect"], "obligations": [REJECTS]}}
        if step["op"] == "call"
        else step
        for step in WORKED_STEPS
    ]
    return {
        **WORKED,
        "id": "queue-reject",
        "obligations": [REJECTS],
        "body": {**WORKED["body"], "steps": steps},
    }


def test_a_missing_lean_image_holds_only_after_the_z3_work_of_the_batch_is_done(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(_reject_only(), Z3, LEAN_BACKLOG)]}))
    fake = FakeRunner(defects={"d": DROPPED}, missing=("lean",))

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == LEAN_MISSING and audit.hold_action is HoldAction.OPEN_SETTINGS
    assert set(fake.z3_runs) == {"bound-z3"} and set(fake.trace_runs) == {
        "queue-reject",
        "queue-reject reduced",
    }
    assert fake.lean_runs == []
    assert any(finding.obligation == BOUND for finding in stored(store, Finding))
    assert not [check for check in stored(store, Check) if check.kind is CheckKind.LEAN]
    assert not [gap for gap in gaps_of(store) if gap.ref == BACKLOG]


def test_a_proof_blocked_by_a_missing_checker_is_held_and_never_gapped_while_another_check_is_open(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    proposal(_reject_only(), Z3, LEAN_BACKLOG),
                    proposal(_reject_only(), LEAN_BACKLOG),
                ]
            }
        )
    )
    fake = FakeRunner(defects={"d": DROPPED}, stops={"queue-reject": "d"}, missing=("lean",))

    audit = drive(store, backend, fake)

    assert len(backend.tasks("checks.propose")) == 2
    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == LEAN_MISSING and audit.hold_action is HoldAction.OPEN_SETTINGS
    assert not [gap for gap in gaps_of(store) if gap.ref == BACKLOG]


def test_the_round_cap_holds_for_a_missing_checker_that_blocks_an_open_obligation(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    backend = Answering(script(**{"checks.propose": [proposal(_reject_only(), Z3, LEAN_BACKLOG)]}))
    fake = FakeRunner(defects={"d": DROPPED}, stops={"queue-reject": "d"}, missing=("lean",))

    audit = drive(store, backend, fake)

    assert len(backend.tasks("checks.propose")) == 1
    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == LEAN_MISSING and audit.hold_action is HoldAction.OPEN_SETTINGS


def test_a_checker_block_carries_over_three_rounds_while_the_checker_is_missing(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner(defects={"d": DROPPED}, stops={"queue-reject": "d"}, missing=("lean",))
    rounds = []

    def propose(material):
        rounds.append(material)
        if len(rounds) == 1:
            return proposal(_reject_only(), Z3, LEAN_BACKLOG)
        if len(rounds) == 3:
            fake.stops.pop("queue-reject")  # the trace can reach d from round three on
        return proposal(_reject_only())  # later rounds propose only the rejection check

    def revise(
        material,
    ):  # round two's rejection check is not qualified, so it does not count as a try
        return {
            "verdicts": [
                {"id": check["id"], "verdict": "revise", "notes": "revise it"}
                for check in material["artifact"]["checks"]
            ],
            "issues": [],
        }

    backend = Answering(
        script(
            **{"checks.propose": propose, "checks.qualify": [qualify_all(), revise, qualify_all()]}
        )
    )

    audit = drive(store, backend, fake)

    assert len(backend.tasks("checks.propose")) == 3
    assert any(
        f.obligation == REJECTS and f.state is FindingState.CORROBORATED
        for f in stored(store, Finding)
    )
    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == LEAN_MISSING and audit.hold_action is HoldAction.OPEN_SETTINGS
    assert not [gap for gap in gaps_of(store) if gap.ref == BACKLOG]


def test_a_block_ends_when_a_later_round_stores_a_runnable_check_for_the_same_ref(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    lean_reject = {**LEAN, "id": "reject-lean", "obligations": [REJECTS]}
    # BACKLOG's trace stops at e, so the round stays open for REJECTS to be proposed again
    fake = FakeRunner(
        defects={"d": DROPPED},
        stops={"queue-reject": "d", "queue-backlog": "e"},
        missing=("lean",),
    )
    backend = Answering(
        script(
            **{
                "checks.propose": [
                    proposal(BACKLOG_CHECK, Z3, lean_reject),  # REJECTS is blocked on Lean
                    proposal(
                        _reject_only(), BACKLOG_CHECK
                    ),  # a runnable trace for REJECTS, left open
                    proposal(_reject_only(), BACKLOG_CHECK),
                ]
            }
        )
    )

    audit = drive(store, backend, fake)

    assert len(backend.tasks("checks.propose")) == 3
    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    gaps = {gap.ref: gap.reason for gap in gaps_of(store)}
    assert set(gaps) == {REJECTS, BACKLOG}
    assert "Lean" not in gaps[REJECTS]


def test_a_errored_run_passes_nothing_whatever_it_observed():
    check = _tagged_trace({"s2": [REJECTS]}, [REJECTS])
    run = _order_run(set()).model_copy(update={"outcome": RunOutcome.ERROR})
    assert all(item.matched for item in run.observations)
    assert not passes(run, check, REJECTS)


def test_a_stopped_run_passes_an_obligation_whose_tagged_steps_precede_its_cut():
    check = _tagged_trace({"s2": [REJECTS]}, [REJECTS])
    run = make_run(
        observations=[
            {
                "step": "s1",
                "observation": "s1.o",
                "expected": NONE,
                "observed": NONE,
                "matched": True,
            },
            {
                "step": "s2",
                "observation": "s2.o",
                "expected": NONE,
                "observed": NONE,
                "matched": True,
            },
        ],
        unattempted=["s3", "s4"],
        outcome="stopped",
    )
    assert passes(run, check, REJECTS)


def _order_trace():
    """Enqueue B and C (BACKLOG on s2 and s3), then enqueue D into a full queue (REJECTS on s4), expecting QueueFull."""

    def call(sid, obligation, outcome, arg):
        return {
            "op": "call",
            "id": sid,
            "receiver": "s1",
            "method": "enqueue",
            "args": [arg],
            "expect": {"observation": f"{sid}.o", "obligations": [obligation], "outcome": outcome},
        }

    return make_check(
        obligations=[REJECTS, BACKLOG],
        body={
            "entry_point": "waiting_queue.WaitingQueue",
            "steps": [
                {
                    "op": "construct",
                    "id": "s1",
                    "target": "waiting_queue.WaitingQueue",
                    "args": [3],
                    "expect": {"observation": "s1.o", "obligations": [], "outcome": NONE},
                },
                call("s2", BACKLOG, NONE, "B"),
                call("s3", BACKLOG, NONE, "C"),
                call("s4", REJECTS, REJECTED, "D"),
            ],
        },
    )


def _order_run(mismatched):
    """A run of the order trace where each step in mismatched returns the wrong outcome and the rest match."""
    expected = {"s1": NONE, "s2": NONE, "s3": NONE, "s4": REJECTED}
    wrong = {"s3": REJECTED, "s4": NONE}
    observations = [
        {
            "step": step,
            "observation": f"{step}.o",
            "expected": expected[step],
            "observed": wrong[step] if step in mismatched else expected[step],
            "matched": step not in mismatched,
        }
        for step in expected
    ]
    return make_run(
        observations=observations,
        unattempted=[],
        outcome="failed" if mismatched else "passed",
    )


def test_a_finding_citing_a_mismatch_that_follows_the_first_is_refused_and_its_obligation_stays_open():
    check = _order_trace()
    run = _order_run({"s3", "s4"})
    assert not unmatched(run, check, REJECTS)  # s4 follows s3, so it contradicts nothing
    assert not passes(run, check, REJECTS)
    assert starting_failure(run, check, REJECTS) == "s3"  # the gap reason names s3

    finding = ivl.FindingOut.model_validate(
        {
            "verdict": "contradicts",
            "runs": ["r1"],
            "cited": [{"step": "s4", "observation": "s4.o"}],
            "statement": "the full queue drops D",
        }
    )
    problems, _, citations = ivl._cited_problems(finding, {"r1": (run, check)}, REJECTS, False)

    assert any("follows an earlier step" in problem for problem in problems)
    assert citations == []


def test_a_finding_citing_the_first_mismatch_keeps_it_and_drops_the_later_ones():
    check = _tagged_trace({"s2": [REJECTS], "s3": [REJECTS], "s4": [REJECTS]}, [REJECTS])
    run = _order_run({"s3", "s4"})

    def problems_of(*steps, runs):
        finding = ivl.FindingOut.model_validate(
            {
                "verdict": "contradicts",
                "runs": list(runs),
                "cited": [{"step": step, "observation": f"{step}.o"} for step in steps],
                "statement": "the queue loses C, and then D",
            }
        )
        problems, _, citations = ivl._cited_problems(finding, runs, REJECTS, False)
        return problems, [cite.step for cite in citations]

    assert problems_of("s3", "s4", runs={"r1": (run, check)}) == ([], ["s3"])
    assert problems_of("s4", "s3", runs={"r1": (run, check)}) == ([], ["s3"])
    # s4 is the first mismatch of the second run, so its citation stands there.
    later = {"r1": (run, check), "r2": (_order_run({"s4"}), check)}
    assert problems_of("s3", "s4", runs=later) == ([], ["s3", "s4"])
    # With only the later mismatch cited, the finding is still refused.
    problems, citations = problems_of("s4", runs={"r1": (run, check)})
    assert any("follows an earlier step" in problem for problem in problems)
    assert citations == []


def _witness_of(runs, *cited):
    """The run the engine reproduces for a contradiction that lists runs and cites these (step, observation) pairs."""
    finding = ivl.FindingOut.model_validate(
        {
            "verdict": "contradicts",
            "runs": list(runs),
            "cited": [{"step": step, "observation": observation} for step, observation in cited],
            "statement": "the full queue drops D",
        }
    )
    problems, names, citations = ivl._cited_problems(finding, runs, REJECTS, False)
    assert problems == []
    history = [(digest, run, check) for digest, (run, check) in runs.items()]
    return ivl._witness(
        ivl._Case("o", make_obligation(), REJECTS, [], history, finding, names, names, citations)
    )


def test_the_run_reproduced_is_the_one_whose_mismatch_the_finding_cites():
    """Both runs mismatch on the obligation, at different steps. s4 is the first mismatch of r2 and a later one in r1."""
    check = _tagged_trace({"s3": [REJECTS], "s4": [REJECTS]}, [REJECTS])
    runs = {"r1": (_order_run({"s3", "s4"}), check), "r2": (_order_run({"s4"}), check)}
    assert _witness_of(runs, ("s4", "s4.o")) == "r2"
    assert _witness_of(runs, ("s3", "s3.o")) == "r1"


def test_a_cited_mismatch_is_not_taken_from_another_check_that_reuses_its_observation_id():
    check = _tagged_trace({"s3": [REJECTS], "s4": [REJECTS]}, [REJECTS])

    def named_o(record, observation):
        text = record.model_dump_json().replace(f'"{observation}"', '"o"')
        return type(record).model_validate_json(text)

    runs = {
        f"r{step}": (named_o(_order_run({step}), f"{step}.o"), named_o(check, f"{step}.o"))
        for step in ("s3", "s4")
    }
    assert _witness_of(runs, ("s4", "o")) == "rs4"


def test_a_finding_that_also_cites_a_later_mismatch_is_reviewed_and_corroborated(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    cites = []

    def propose(material):
        answer = finding_for(material)
        if answer["verdict"] == "contradicts":
            (run,) = material["artifact"]["runs"]
            answer["cited"] = [
                {"step": item["step_id"], "observation": item["observation_id"]}
                for item in run["observations"]
                if item["tests_obligation"] and not item["matched"]
            ]
            cites.append([item["step"] for item in answer["cited"]])
        return answer

    answers = script(**{"checks.propose": proposal(TWICE), "findings.propose": propose})
    drive(store, Answering(answers), FakeRunner(defects={"d": DROPPED, "e": DROPPED}))

    assert cites == [["d", "e"]]
    (finding,) = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert finding.state is FindingState.CORROBORATED
    assert [cite.step for cite in finding.cited] == ["d"]


def _tagged_trace(tags, obligations):
    """The order trace's enqueues with the given obligations per step: s2 enqueues B and s3 enqueues C (both expect None), and
    s4 enqueues D into a full queue (expects QueueFull)."""

    def call(sid, arg, outcome):
        return {
            "op": "call",
            "id": sid,
            "receiver": "s1",
            "method": "enqueue",
            "args": [arg],
            "expect": {
                "observation": f"{sid}.o",
                "obligations": tags.get(sid, []),
                "outcome": outcome,
            },
        }

    construct = {
        "op": "construct",
        "id": "s1",
        "target": "waiting_queue.WaitingQueue",
        "args": [3],
        "expect": {"observation": "s1.o", "obligations": [], "outcome": NONE},
    }
    return make_check(
        obligations=obligations,
        body={
            "entry_point": "waiting_queue.WaitingQueue",
            "steps": [
                construct,
                call("s2", "B", NONE),
                call("s3", "C", NONE),
                call("s4", "D", REJECTED),
            ],
        },
    )


def test_an_obligation_tested_before_and_after_an_untagged_mismatch_is_not_passed():
    check = _tagged_trace({"s2": [REJECTS], "s4": [REJECTS]}, [REJECTS])
    run = _order_run(
        {"s3"}
    )  # s3 is the cut; it tests nothing of REJECTS, so nothing contradicts it
    assert not passes(run, check, REJECTS)
    assert not unmatched(run, check, REJECTS)
    assert starting_failure(run, check, REJECTS) == "s3"


def test_an_unattempted_step_before_a_tagged_mismatch_contradicts_nothing():
    check = _tagged_trace({"s3": [REJECTS]}, [REJECTS])
    run = make_run(
        observations=[
            {
                "step": "s1",
                "observation": "s1.o",
                "expected": NONE,
                "observed": NONE,
                "matched": True,
            },
            {
                "step": "s3",
                "observation": "s3.o",
                "expected": NONE,
                "observed": REJECTED,
                "matched": False,
            },
        ],
        unattempted=["s2", "s4"],
        outcome="stopped",
    )
    assert not unmatched(run, check, REJECTS)
    assert not passes(run, check, REJECTS)
    assert starting_failure(run, check, REJECTS) == "s2"
    finding = ivl.FindingOut.model_validate(
        {
            "verdict": "contradicts",
            "runs": ["r1"],
            "cited": [{"step": "s3", "observation": "s3.o"}],
            "statement": "the full queue drops D",
        }
    )
    problems, _, _ = ivl._cited_problems(finding, {"r1": (run, check)}, REJECTS, False)
    assert any("follows an earlier step" in problem for problem in problems)
    assert any("a contradiction needs" in problem for problem in problems)


def test_the_first_mismatch_alone_still_contradicts_its_obligation():
    check = _order_trace()
    run = _order_run({"s4"})
    assert unmatched(run, check, REJECTS)
    finding = ivl.FindingOut.model_validate(
        {
            "verdict": "contradicts",
            "runs": ["r1"],
            "cited": [{"step": "s4", "observation": "s4.o"}],
            "statement": "the full queue drops D",
        }
    )
    problems, _, citations = ivl._cited_problems(finding, {"r1": (run, check)}, REJECTS, False)
    assert problems == [] and len(citations) == 1


def test_an_obligation_tested_only_after_a_mismatch_gaps_with_the_starting_condition_reason(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [worked_round(), proposal(WORKED)]}))
    # The construct mk mismatches first. It tests no obligation, so every later step ran from an unreached state:
    # neither the rejection nor the backlog can be passed or contradicted, and both gap once their rounds run out.
    fake = FakeRunner(
        defects={"mk": {"kind": "raises", "exception": "waiting_queue.QueueFull"}, "d": DROPPED}
    )

    drive(store, backend, fake)

    (gap,) = [gap for gap in gaps_of(store) if gap.ref == REJECTS]
    assert "starting condition not reached: step mk did not match" in gap.reason


def _setup_worked():
    """The worked trace with its fills a, b and c as untagged setup calls: they set the starting conditions, test nothing."""
    steps = [
        {**step, "expect": {**step["expect"], "obligations": []}}
        if step["id"] in ("a", "b", "c")
        else step
        for step in WORKED_STEPS
    ]
    return {**WORKED, "body": {**WORKED["body"], "steps": steps}}


def test_a_setup_call_that_mismatches_leaves_the_obligations_after_it_open_with_its_reason(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(**{"checks.propose": [proposal(_setup_worked(), Z3), proposal(_setup_worked())]})
    )
    # b sets up the queue and tests nothing, yet it mismatches first: the rejection at d follows it, so it is not judged.
    fake = FakeRunner(defects={"b": REJECTED, "d": DROPPED})

    drive(store, backend, fake)

    (gap,) = [gap for gap in gaps_of(store) if gap.ref == REJECTS]
    assert "starting condition not reached: step b did not match" in gap.reason


def test_a_mismatch_contradicts_its_own_obligation_and_a_later_mismatch_leaves_another_open():
    check = _order_trace()
    run = _order_run({"s3", "s4"})
    assert unmatched(run, check, BACKLOG)  # s3, the first mismatch, contradicts BACKLOG
    assert not unmatched(run, check, REJECTS)
    assert not passes(run, check, REJECTS)


def _rejecting_citations(material):
    """Every contradiction cites a step its runs do not show, so the engine rejects it and keeps it with its runs."""
    answer = finding_for(material)
    if answer["verdict"] == "contradicts":
        answer["cited"] = [{"step": "zz", "observation": "zz.o"}]
    return answer


def test_the_round_budget_holds_verification_and_names_how_far_the_open_obligation_got(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    fake = FakeRunner(defects={"d": DROPPED})
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round(), worked_round()],
                "findings.propose": _rejecting_citations,
            }
        )
    )

    audit = drive(store, backend, fake)

    # The stop holds the audit: no gap is written and no draft report is built.
    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET
    assert audit.hold_reason == (
        f"Verification round limit reached: 1 rounds used; {REJECTS}: ran, not settled"
    )
    assert gaps_of(store) == [] and store.head().report is None
    assert len(backend.tasks("checks.propose")) == 1

    # Raising the budget resumes verification, which ends with the rejected obligation's gap.
    engine.set_budget(store, Budget.model_validate({**BUDGET, "ivl_rounds": 3}))
    audit = run_engine(store, backend, fake)

    report = store.get(store.head().report, Report)
    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    # The supported obligations settled in the round; the rejected one stays open and says why.
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED
    assert [gap.ref for gap in gaps_of(store)] == [REJECTS]
    assert rows(store)[REJECTS].result is ResultKind.GAP
    # The rejected finding, and the runs it rests on, stay in the report's linked records.
    assert report.rejected
    linked = export.linked_records(store, report)
    for name in report.rejected:
        assert set(store.get(name, Finding).runs) <= set(linked)


def test_a_round_budget_hold_names_the_stage_of_each_open_obligation(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    backend = Answering(script(**{"checks.propose": [proposal(), proposal()]}))
    fake = FakeRunner()

    audit = drive(store, backend, fake)

    refs = [
        ref_of(store.get(digest, Obligation))
        for digest in store.get(store.head().fas, FasVersion).obligations
    ]
    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET
    assert audit.hold_reason == "Verification round limit reached: 1 rounds used" + "".join(
        f"; {ref}: no check was proposed" for ref in refs
    )
    assert store.head().report is None

    engine.set_budget(store, Budget.model_validate({**BUDGET, "ivl_rounds": 3}))
    audit = run_engine(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    report = store.get(store.head().report, Report)
    assert {row.result for row in report.results} == {ResultKind.GAP}


def test_a_hold_that_cannot_read_its_stages_keeps_the_plain_budget_reason(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})

    def unreadable(ctx):
        raise RuntimeError("the ledger cannot be read")

    monkeypatch.setattr(engine, "open_stages", unreadable)
    audit = drive(store, Answering(script(**{"checks.propose": [proposal()]})), FakeRunner())

    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET
    assert audit.hold_reason == "Verification round limit reached: 1 rounds used"


def test_a_budget_hold_lists_ten_open_obligations_and_counts_the_rest(repo, tmp_path, monkeypatch):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})
    stages = [f"o{n}@1: no check was proposed" for n in range(1, 13)]
    monkeypatch.setattr(engine, "open_stages", lambda ctx: stages)

    audit = drive(store, Answering(script(**{"checks.propose": [proposal()]})), FakeRunner())

    assert audit.hold_reason == (
        "Verification round limit reached: 1 rounds used"
        + "".join(f"; {stage}" for stage in stages[:10])
        + "; and 2 more"
    )


def test_a_dollar_budget_stop_holds_and_keeps_the_rejected_finding_it_made(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "dollars": 8.0})
    fake = FakeRunner(defects={"d": DROPPED})
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round(), worked_round()],
                "findings.propose": _rejecting_citations,
            }
        ),
        cost_per_call=1.0,
    )

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET
    assert audit.hold_reason.startswith("Dollar budget reached: $8.00 of $8.00 spent; ")
    assert f"{REJECTS}: ran, not settled" in audit.hold_reason
    assert store.head().report is None
    findings = [finding for finding in stored(store, Finding) if finding.obligation == REJECTS]
    assert findings and all(finding.state is FindingState.REJECTED for finding in findings)

    engine.set_budget(store, Budget.model_validate({**BUDGET, "dollars": 100.0}))
    audit = run_engine(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    report = store.get(store.head().report, Report)
    assert report.rejected
    linked = export.linked_records(store, report)
    for name in report.rejected:
        assert set(store.get(name, Finding).runs) <= set(linked)


def test_a_fidelity_issue_sends_the_fas_back_to_derivation_with_its_reason(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    issue = {
        "verdicts": [
            {"id": "queue-trace", "verdict": "qualified", "notes": "", **CONFIRMED},
            {"id": "bound-z3", "verdict": "qualified", "notes": "", **CONFIRMED},
            {"id": "bound-trace", "verdict": "qualified", "notes": "", **CONFIRMED},
        ],
        "issues": [
            {
                "kind": "fas_issue",
                "obligations": [BACKLOG],
                "claimIds": [],
                "reason": "the backlog obligation covers two claims",
            }
        ],
    }
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [issue, qualify_all()],
                "fas.refine": [FAS],
                "fas.qualify": [QUALIFIED, QUALIFIED],
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("fas.refine")) == 1
    assert "the backlog obligation covers two claims" in backend.tasks("fas.refine")[0].prompt


def test_the_draft_report_depends_on_the_cas_and_fas_it_judges(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script()), FakeRunner())

    report = store.get(store.head().report, Report)
    assert report.state.value == "draft"
    assert {row.obligation for row in report.results} == {REJECTS, BACKLOG, BOUND}
    assert store.head().cas in report.depends and store.head().fas in report.depends


HELD_QUESTION = "Does the queue keep arrival order across a restart?"


def test_a_held_intent_on_a_claim_reaches_the_report_as_a_gap_named_by_the_claim(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "cas.challenge": NO_HITS,
                "cas.qualify": {
                    "verdict": "qualified",
                    "unclearIntent": [
                        {
                            "question": HELD_QUESTION,
                            "claimIds": ["c1"],
                            "consequence": "Restarts would reorder the queue.",
                            "material": True,
                        }
                    ],
                    "blockingDefects": [],
                },
                "intent.infer": {
                    "intent": "Arrival order survives a restart.",
                    "assumptions": [],
                    "evidence": [QUEUE_PATH],
                },
                "intent.judge": {"verdict": "insufficient", "notes": ""},
            }
        )
    )

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    draft = store.get(store.head().report, Report)
    assert [store.get(digest, Gap).ref for digest in draft.gaps] == ["c1"]


def test_code_that_differs_from_a_requirement_is_held_and_still_reported_as_a_bug(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    statement = (
        "The rule says a full queue rejects an entry, while enqueue drops it without an error."
    )
    case = {
        "kind": "forbidden",
        "start": "a queue of capacity 3 holds A, B and C",
        "action": "enqueue D",
        "result": "returns None and D is not stored",
    }
    required = DRAFT["claims"][0]
    draft = {
        **DRAFT,
        "claims": [
            {**required, "examples": [*CLAIM_EXAMPLES, case]},
            *DRAFT["claims"][1:],
        ],
    }
    disagreement = {
        "statement": statement,
        "sources": [
            {"path": QUEUE_PATH, "lines": [6, 8], "side": "a"},
            {"path": QUEUE_PATH, "lines": [10, 13], "side": "b"},
        ],
        "claimIds": ["c1"],
        "consequence": "Either the code or the rule is wrong.",
    }
    backend = Answering(
        script(
            **{
                "cas.draft": draft,
                "cas.qualify": {**CAS_QUALIFIED, "disagreements": [disagreement]},
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    # The case reaches the agent that writes the checks and the one that judges them.
    expected = {"claimId": "c1", **{key: case[key] for key in ("start", "action", "result")}}
    for task in ("checks.propose", "checks.qualify"):
        for call in backend.tasks(task):
            artifact = material(call.prompt)["artifact"]
            cited = {cid for row in artifact["obligations"] for cid in row["claimIds"]}
            assert {row["claimId"] for row in artifact["forbidden"]} == cited
            assert ("c1" in cited) == (expected in artifact["forbidden"])
        assert backend.tasks(task)
    # The held disagreement settles nothing: its claim's obligation is checked, and both are in the report.
    assert rows(store)[REJECTS].result is ResultKind.BUG
    draft_report = store.get(store.head().report, Report)
    gaps = [store.get(digest, Gap) for digest in draft_report.gaps]
    assert [(gap.ref, gap.reason) for gap in gaps] == [("c1", statement)]


def context(store):
    """A loop context over the store's current records, as the engine gives a step."""
    state = store.path.parent.parent
    engine_ = Engine(
        store,
        clock=lambda: 0.0,
        cancelled=lambda: None,
        approvals=engine.JournalApprovals(state, store.path.name),
    )
    return engine_.context_for(
        store.get(store.head().audit, Audit), engine.read_meter(store), FakeBackend({})
    )


def draft_now(store):
    """Build the draft from the store's current records, as the loop does once every obligation is settled."""
    return build_draft(context(store))


def drop_obligation(store, obligation_id):
    """A CAS amendment's FAS without the obligation: it becomes the head, and the obligation's records go stale."""
    old = store.get(store.head().fas, FasVersion)
    replaced = next(d for d in old.obligations if store.get(d, Obligation).id == obligation_id)
    kept = [d for d in old.obligations if d != replaced]
    store.set_head(
        fas=store.put(
            FasVersion(
                version=old.version + 1,
                cas=old.cas,
                obligations=kept,
                versions=old.versions,
                qualification=old.qualification,
                depends=[old.cas, *kept],
            )
        )
    )
    store.mark_stale(replaced)


def move_audit(store, status):
    """Move the audit to a status, as the engine would after the amendment is approved."""
    audit = store.get(store.head().audit, Audit)
    store.set_head(audit=store.put(audit.model_copy(update={"status": status})))


def replace_obligation(store, obligation_id):
    """A CAS amendment's FAS without the obligation: its finding is stale and the draft shows it as such."""
    drop_obligation(store, obligation_id)
    return draft_now(store)


def test_a_stale_corroborated_finding_does_not_settle_its_obligation(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script()), FakeRunner())
    backlog = next(
        d
        for d in store.get(store.head().fas, FasVersion).obligations
        if store.get(d, Obligation).id == "queue.backlog-preserved"
    )
    assert Ledger(context(store)).settled(backlog, BACKLOG)

    store.mark_stale(backlog)

    assert not Ledger(context(store)).settled(backlog, BACKLOG)


def test_a_cas_amendment_that_replaces_a_corroborated_obligation_keeps_its_finding_as_stale(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    drive(store, Answering(script()), FakeRunner(defects={"d": DROPPED}))

    draft = replace_obligation(store, "queue.rejects-when-full")

    row = next(row for row in draft.results if row.obligation == REJECTS)
    assert row.result is ResultKind.GAP and not row.fresh
    assert row.limits == [REPLACED]
    assert REJECTS in {store.get(digest, Finding).obligation for digest in draft.findings}
    assert REJECTS in {
        store.get(digest, Gap).ref
        for digest in draft.gaps
        if store.get(digest, Gap).reason == REPLACED
    }
    assert draft.summary.startswith("No supported bugs")


def test_a_re_audit_shows_the_prior_result_of_an_unchanged_obligation_as_a_stale_gap(
    repo, tmp_path
):
    root, prior_revision = repo
    prior = new_store(tmp_path, root, prior_revision)
    drive(prior, Answering(script()), FakeRunner())
    state = prior.path.parent.parent
    token, _, _ = human.prepare_decision(state, prior, "review.complete", prior.head().report)
    human.commit_decision(state, token, "review-1")
    git(root, "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "Second revision")
    revision = git(root, "rev-parse", "HEAD")
    audit = make_audit(
        id="aud-2",
        repo=str(root),
        revision=revision,
        scope={"paths": []},
        budget=BUDGET,
        prior="aud-1",
    )
    store = Store.create(state, audit)

    drive(
        store,
        Answering(script(**{"checks.propose": [worked_round(), proposal(BACKLOG_CHECK)]})),
        FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "e", "queue-backlog": "dr1"}),
        request_id="approve-2",
    )

    row = rows(store)[BACKLOG]
    assert row.result is ResultKind.GAP and not row.fresh
    (note,) = [limit for limit in row.limits if limit.startswith("The prior audit")]
    assert "prior audit aud-1" in note and f"at revision {prior_revision}" in note
    assert "reported this obligation as established" in note
    assert rows(store)[REJECTS].result is ResultKind.BUG
    draft = store.get(store.head().report, Report)
    assert any(
        store.get(digest, Gap).ref == BACKLOG
        and "reported this obligation as established" in store.get(digest, Gap).reason
        for digest in draft.gaps
    )
    assert draft_now(store) == draft  # the note is not read back as a reason of its own


LEAN = {
    "id": "bound-lean",
    "kind": "lean",
    "obligations": [BOUND],
    "coverage": "the bound, as a theorem",
    "body": {
        "source": "theorem bound : True := trivial",
        "stated_property": "the queue bound holds",
        "theorem": "bound",
        "allowed_imports": [],
        "permitted_axioms": [],
        "model_of": [MODEL],
    },
}


LEAN_BACKLOG = {**LEAN, "id": "backlog-lean", "obligations": [BACKLOG]}


def test_a_lean_check_through_the_loop_validates_the_proof_and_is_tied_by_its_trace(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, LEAN, TIE)]}))
    fake = FakeRunner()

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert fake.lean_runs == ["bound-lean"]
    assert rows(store)[BOUND].result is ResultKind.ESTABLISHED


def test_a_fas_that_goes_stale_before_verification_holds_the_gate_with_its_reason(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())
    assert run_engine(store, backend, FakeRunner()).status is AuditStatus.AWAITING_CAS_APPROVAL
    state = store.path.parent.parent
    token, _, _ = human.prepare_decision(state, store, "cas.approval", store.head().cas)
    human.commit_decision(state, token, "approve-1")
    derive = engine.DEFAULT_STEPS[AuditStatus.DERIVING_FAS]

    def derive_then_stale(ctx):
        result = derive(ctx)
        if (
            result is AuditStatus.VERIFYING
        ):  # a claim the FAS rests on changes before the verification gate
            ctx.mark_stale(ctx.get(ctx.head().approved_cas, CasVersion).claims[0])
        return result

    steps = {
        **engine.DEFAULT_STEPS,
        AuditStatus.DERIVING_FAS: derive_then_stale,
        AuditStatus.VERIFYING: lambda ctx: ivl.verify(ctx, FakeRunner().as_runner()),
    }
    audit = engine.Engine(
        store,
        clock=lambda: 0.0,
        cancelled=lambda: None,
        approvals=engine.JournalApprovals(state, store.path.name),
        steps=steps,
    ).run(lambda audit, spent: backend)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == "Cannot verify: the obligations version is out of date"
    assert audit.hold_action is HoldAction.RESUME
    assert backend.tasks("checks.propose") == []


def _lean_check(stated, source=None, obligations=(BOUND,)):
    return {
        "id": "bound-lean",
        "kind": "lean",
        "obligations": list(obligations),
        "coverage": "the bound, as a theorem",
        "body": {
            "source": source if source is not None else stated,
            "stated_property": stated,
            "theorem": "bound",
            "allowed_imports": [],
            "permitted_axioms": [],
            "model_of": [MODEL],
        },
    }


BOUND_LEAN = "theorem bound : 0 <= 1 := by decide"


def test_the_real_lean_timeout_is_accepted_by_the_checker_the_loop_calls(monkeypatch):
    """The loop asks for PROOF_SECONDS; the checker accepts 1 to 120 seconds, so the call must not be refused."""

    from hypertrial import proof_checker
    from hypertrial.audit.records import Check

    monkeypatch.setattr(
        proof_checker,
        "checker_identity",
        lambda: {"image_id": LEAN_IMAGE, "engine": "lean-comparator"},
    )
    monkeypatch.setattr(proof_checker, "_judge", lambda *args: ("accepted", "ok", b""))
    check = Check(
        id="bound-lean",
        kind="lean",
        obligations=[BOUND],
        body=ProofBody(
            source=BOUND_LEAN,
            stated_property=BOUND_LEAN,
            theorem="bound",
            model_of=[],
        ),
        depends=["a" * 64],
    )

    fields = ivl.execute_check(ivl.DOCKER, SimpleNamespace(), check, LEAN_IMAGE)

    assert fields["status"] == "validated"


def test_a_replay_of_a_proof_runs_its_checker_or_gaps_when_the_checker_is_missing():
    from hypertrial.audit.records import PROOF_OUTCOMES, ProofResult, ProofStatus

    check = Check.model_validate({**Z3, "depends": ["a" * 64]})
    record = RunRecord(
        check="a" * 64,
        revision="1" * 40,
        tool=TOOL_Z3,
        outcome=PROOF_OUTCOMES[ProofStatus.VALIDATED],
        limits=[],
        proof=ProofResult(status=ProofStatus.VALIDATED, detail="z3 proved the negation"),
        seconds=0.0,
        depends=["a" * 64],
    )
    audit = SimpleNamespace(repo="/unused", revision="1" * 40)

    run, missing = ivl.replay(FakeRunner(), audit, record, check)
    assert missing is None and run.proof.status is ProofStatus.VALIDATED

    fake = FakeRunner(missing=("z3",))
    assert ivl.replay(fake, audit, record, check) == (None, Z3_MISSING)
    assert fake.z3_runs == []


def test_a_lean_statement_that_is_literally_true_is_refused_before_any_run(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    trivial = _lean_check("theorem bound : True := trivial")
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, trivial, TIE)]}))
    fake = FakeRunner()

    drive(store, backend, fake)

    assert fake.lean_runs == []


def test_a_proof_obligation_supported_only_by_a_trace_is_not_established(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(WORKED, TIE), proposal(TIE)]})),
        FakeRunner(),
    )

    assert rows(store)[BOUND].result is ResultKind.GAP


def test_a_refuted_proof_without_a_tying_trace_is_not_a_supported_bug(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(script(**{"checks.propose": [worked_round(tie=False)]})),
        FakeRunner(z3="refuted"),
    )

    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP


def test_a_trace_that_does_not_reach_the_model_does_not_tie_it(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    untouched = {
        **Z3,
        "body": {
            **Z3["body"],
            "model_of": [
                {**MODEL, "path": "src/other/__init__.py", "lines": [1, 1], "target": "other.Thing"}
            ],
        },
    }
    (repo[0] / "src" / "other").mkdir()
    (repo[0] / "src" / "other" / "__init__.py").write_text("X = 1\n")
    revision = commit(repo[0], "Add another module")
    store = new_store(tmp_path / "second", root, revision, paths=[QUEUE_PATH])

    audit = drive(
        store,
        Answering(script(**{"checks.propose": [proposal(WORKED, untouched, TIE)]})),
        FakeRunner(),
    )

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP


# A trace that constructs the modelled class and calls only its length: it exercises nothing of the model's operation.
LENGTH = _trace(
    "bound-length",
    [BOUND],
    [_construct("mk"), _call("n", "mk", "__len__", _returns(0), [BOUND])],
    "the length of a new queue",
    [{"n": _returns(5)}],
)
# The modelled call comes after a setup step that does not match, so the run's cut comes before it.
AFTER_CUT = _trace(
    "bound-after-cut",
    [BOUND],
    [
        _construct("mk"),
        _call("pre", "mk", "enqueue", NONE, [], ["Z"]),
        _call("e", "mk", "enqueue", NONE, [BOUND], ["A"]),
    ],
    "one enqueue after a setup step",
    [{"e": REJECTED}],
)


@pytest.mark.parametrize("answer", ["statesObligation", "notWeaker", "assumptionsAcceptable"])
def test_a_proof_a_reviewer_does_not_confirm_is_neither_stored_nor_run(repo, tmp_path, answer):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    name = re.sub(r"([A-Z])", lambda m: "_" + m.group(1).lower(), answer)
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3), proposal(Z3)],
                "checks.qualify": qualify_all(**{answer: False}),
            }
        )
    )
    fake = FakeRunner()

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("checks.propose")) == 2
    assert f"not true: {name}" in backend.tasks("checks.propose")[1].prompt
    assert fake.z3_runs == []
    assert not any(BOUND in check.obligations for check in stored(store, Check))
    assert rows(store)[BOUND].result is ResultKind.GAP
    reasons = [gap.reason for gap in gaps_of(store) if gap.ref == BOUND]
    assert any("No check qualified after 2 revisions" in reason for reason in reasons)
    assert any(f"tests {BOUND}" in reason and f"not true: {name}" in reason for reason in reasons)


def test_a_proof_whose_statement_states_the_obligation_is_stored_and_run(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner()

    backend = Answering(script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3)]}))

    drive(store, backend, fake)

    assert fake.z3_runs == ["bound-z3"]
    assert any(BOUND in check.obligations for check in stored(store, Check))
    qualified = material(backend.tasks("checks.qualify")[0].prompt)["artifact"]["checks"]
    (proof,) = [check for check in qualified if check["id"] == "bound-z3"]
    assert proof["body"]["assumptions"] == ["the count is never negative"]
    assert proof["body"]["model_of"][0]["operation"] == "enqueue"


def test_a_replayed_proof_limits_its_result_to_its_assumptions(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3)]})),
        FakeRunner(),
    )

    row = rows(store)[BOUND]
    assumed = [
        limit for limit in row.limits if limit.startswith("holds only under its assumptions")
    ]
    assert assumed == ["holds only under its assumptions: the count is never negative"]


def test_a_model_whose_modelled_operation_no_trace_calls_is_a_model_result_with_a_gap(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, LENGTH)]})),
        FakeRunner(),
    )

    row = rows(store)[BOUND]
    assert row.result is ResultKind.MODEL_RESULT_WITH_GAP
    assert any("not exercised in the target" in limit for limit in row.limits)


def test_a_modelled_call_after_the_runs_cut_does_not_tie_the_model(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, AFTER_CUT)]})),
        FakeRunner(defects={"pre": REJECTED}),
    )

    row = rows(store)[BOUND]
    assert row.result is ResultKind.MODEL_RESULT_WITH_GAP
    assert any("not exercised in the target" in limit for limit in row.limits)


def test_each_finding_judge_sees_the_expected_outcome_and_the_steps_operation(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [worked_round()]}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    seen = material(backend.tasks("findings.corroborate")[0].prompt)["artifact"]["runs"]
    observation = next(
        item for run in seen for item in run["observations"] if item["step_id"] == "d"
    )
    assert observation["expected"] == REJECTED
    assert observation["op"] == "call" and observation["method"] == "enqueue"
    assert observation["args"] == ["D"]
    # The judge also reads the steps that led there, marked as context, so it can tell the queue was full.
    flags = {item["step_id"]: item["tests_obligation"] for item in seen[0]["observations"]}
    before = list(flags)[: list(flags).index("d")]
    assert flags["d"] is True and before == ["mk", "a", "b", "c"]
    assert not any(flags[step] for step in before)
    assert (
        list(flags)[-1] == "d" and seen[0]["context_omitted"] == 0
    )  # nothing after the last step that tests it


def test_a_supported_finding_is_confirmed_by_two_separate_discriminators(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [worked_round()]}))

    drive(store, backend, FakeRunner())

    supported = [f for f in stored(store, Finding) if f.verdict.value == "supports"]
    assert supported
    for finding in supported:
        assert {c.agent for c in finding.critiques} == {"findings.assess.1", "findings.confirm.2"}
    assert len(backend.tasks("findings.confirm")) == len(supported)


def test_a_gap_verdict_on_one_check_does_not_gap_an_obligation_another_check_tests(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    verdicts = {
        "verdicts": [
            {"id": "queue-trace", "verdict": "gap", "notes": "needs a clock"},
            {"id": "queue-backlog", "verdict": "qualified", "notes": "", **CONFIRMED},
            {"id": "bound-z3", "verdict": "qualified", "notes": "", **CONFIRMED},
            {"id": "bound-trace", "verdict": "qualified", "notes": "", **CONFIRMED},
        ],
        "issues": [],
    }
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, TIE)],
                "checks.qualify": [verdicts],
            }
        )
    )

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert not [gap for gap in gaps_of(store) if gap.ref == BACKLOG]
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED


def test_a_stopped_replay_keeps_the_obligation_open_for_another_round(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(**{"checks.propose": [proposal(WORKED, Z3, TIE), proposal(BACKLOG_CHECK)]})
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "e"}))

    assert len(backend.tasks("checks.propose")) == 2
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED
    assert audit.status is AuditStatus.AWAITING_REVIEW


def test_a_reproduction_must_match_the_observed_values_not_only_the_observation_ids(repo, tmp_path):
    check = Check(
        id="queue-trace",
        kind=CheckKind.TRACE,
        obligations=[REJECTS, BACKLOG],
        body=ivl._trace_body(ivl.BodyOut.model_validate(WORKED["body"])),
        depends=["a" * 64, "b" * 64],
    )
    revision = "d" * 40
    first = RunRecord(
        check="c" * 64,
        depends=["c" * 64],
        seconds=0.0,
        **trace_run(revision, check, {"d": DROPPED}, None),
    )
    second = RunRecord(
        check="c" * 64,
        depends=["c" * 64],
        seconds=0.0,
        **trace_run(revision, check, {"d": _returns("Z")}, None),
    )

    assert ivl._reproduces(first, check, second, REJECTS) is False


def _findings_of(store):
    """Every Finding record in the store, read through its digest names."""
    found = []
    for name in store._names():
        try:
            found.append(store.get(name, Finding))
        except ValueError:
            continue
    return found


def test_a_refuted_proof_with_a_passing_trace_is_a_model_result_with_a_gap(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def propose(material):
        if material["artifact"]["obligation"]["ref"] != BOUND:
            return finding_for(material)
        runs = material["artifact"]["runs"]
        refuted = next(run for run in runs if run["proof"] and run["proof"]["status"] == "refuted")
        passing = next(run for run in runs if run["kind"] == "trace" and run["outcome"] == "passed")
        return {
            "verdict": "contradicts",
            "runs": [refuted["digest"], passing["digest"]],
            "cited": [],
            "statement": "The bound is refuted.",
        }

    audit = drive(
        store,
        Answering(script(**{"checks.propose": [worked_round()], "findings.propose": propose})),
        FakeRunner(z3="refuted"),
    )

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP
    assert rows(store)[REJECTS].result is ResultKind.ESTABLISHED


def test_a_contradiction_that_cites_an_errored_run_is_rejected_by_the_engine(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1})

    def cite_the_error(material):
        if material["artifact"]["obligation"]["ref"] != REJECTS:
            return finding_for(material)
        errored = [run for run in material["artifact"]["runs"] if run["outcome"] == "error"]
        return {
            "verdict": "contradicts",
            "runs": [errored[0]["digest"]],
            "cited": [],
            "statement": "The run shows rejects broken.",
        }

    drive(
        store,
        Answering(
            script(**{"checks.propose": [worked_round()], "findings.propose": cite_the_error})
        ),
        FakeRunner(errors={"queue-trace"}),
    )

    (finding,) = [f for f in stored(store, Finding) if f.obligation == REJECTS]
    assert finding.state is FindingState.REJECTED
    assert "errored" in finding.critiques[0].notes


def test_a_check_whose_run_errored_is_run_again_next_round_without_proposing_checks(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())
    fake = FakeRunner(defects={"d": DROPPED}, errors_once={"queue-trace"})

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert len(backend.tasks("checks.propose")) == 1
    # The errored run, its rerun that settles the obligations, and the reproduction of the bug.
    assert fake.trace_runs.count("queue-trace") == 3
    assert rows(store)[REJECTS].result is ResultKind.BUG
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED
    assert not gaps_of(store)


def test_a_check_whose_rerun_errors_too_is_not_run_a_third_time_and_the_loop_proposes_again(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # The retry tests only the rejection: BACKLOG was settled in round one by its own trace.
    steps = [_construct("mk")] + [_call(x, "mk", "enqueue", NONE, [], [x.upper()]) for x in "abc"]
    steps.append(_call("d", "mk", "enqueue", REJECTED, [REJECTS], ["D"]))
    retry = _trace("queue-trace-retry", [REJECTS], steps, "fill, reject", [{"d": DROPPED}])
    backend = Answering(script(**{"checks.propose": [worked_round(), proposal(retry)]}))
    fake = FakeRunner(defects={"d": DROPPED}, errors={"queue-trace"})

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    # The errored run and its one rerun; the rerun's record has the same digest, so only the event bounds it.
    assert fake.trace_runs.count("queue-trace") == 2
    assert len(backend.tasks("checks.propose")) == 2
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_a_stop_inside_a_rerun_round_repeats_the_rerun_on_resume(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner(defects={"d": DROPPED}, errors_once={"queue-trace"})
    stop = {"pending": True}

    def findings(material):
        # The first finding of the rerun round stops after the rerun has run and been stored.
        if stop["pending"] and fake.trace_runs.count("queue-trace") == 2:
            stop["pending"] = False
            raise AgentStop("stopped mid-round")
        return finding_for(material)

    backend = Answering(script(**{"findings.propose": findings}))
    held = drive(store, backend, fake)
    assert held.status is AuditStatus.HELD and held.hold_reason == "stopped mid-round"

    audit = run_engine(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert len(backend.tasks("checks.propose")) == 1
    assert rows(store)[REJECTS].result is ResultKind.BUG
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED
    assert not gaps_of(store)


def test_a_gap_waits_for_the_rerun_of_a_check_proposed_in_the_round_before(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    retry = {**WORKED, "id": "queue-trace-retry"}
    fake = FakeRunner(errors_once={"queue-trace-retry"})

    def findings(material):
        # REJECTS and BACKLOG stay open until the retry has run twice: no round settles them before the rerun.
        ref = material["artifact"]["obligation"]["ref"]
        if ref in (REJECTS, BACKLOG) and fake.trace_runs.count("queue-trace-retry") < 2:
            return {"verdict": "open", "runs": [], "cited": [], "statement": "not yet"}
        return finding_for(material)

    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, Z3), proposal(retry)],
                "findings.propose": findings,
            }
        )
    )

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert len(backend.tasks("checks.propose")) == 2
    assert fake.trace_runs.count("queue-trace-retry") == 2
    assert rows(store)[REJECTS].result is ResultKind.ESTABLISHED
    assert not gaps_of(store)


def test_a_rerun_that_errors_again_gaps_the_obligation_in_the_rerun_round(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    retry = {**WORKED, "id": "queue-trace-retry"}
    fake = FakeRunner(errors={"queue-trace-retry"})

    def findings(material):
        ref = material["artifact"]["obligation"]["ref"]
        if ref in (REJECTS, BACKLOG):
            return {"verdict": "open", "runs": [], "cited": [], "statement": "not yet"}
        return finding_for(material)

    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, Z3), proposal(retry)],
                "findings.propose": findings,
            }
        )
    )

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert len(backend.tasks("checks.propose")) == 2
    assert fake.trace_runs.count("queue-trace-retry") == 2
    assert {gap.ref for gap in gaps_of(store)} == {REJECTS, BACKLOG}


EXPECTED_CALLS = [
    "cas.draft",
    "cas.qualify",
    "cas.challenge",
    "fas.derive",
    "fas.qualify",
    "checks.propose",
    "checks.qualify",
    # By stage: every proposal of the round, then both reviews of each finding.
    "findings.propose",
    "findings.propose",
    "findings.propose",
    "findings.assess",
    "findings.corroborate",
    "findings.assess",
    "findings.confirm",
    "findings.assess",
    "findings.confirm",
    "guidance.propose",
]


def test_an_audit_with_no_errored_run_makes_each_call_once_in_stage_order(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())
    fake = FakeRunner(defects={"d": DROPPED})

    drive(store, backend, fake)

    assert [call.task for call in backend.calls] == EXPECTED_CALLS
    proposed = [name for name in fake.trace_runs if not name.endswith(" reduced")]
    assert proposed == ["queue-trace", "queue-backlog", "bound-trace", "queue-trace"]


def test_a_row_names_the_coverage_of_every_check_it_replays_whatever_the_citation_order(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def reversed_citations(material):
        answer = finding_for(material)
        answer["runs"] = list(reversed(answer["runs"]))
        return answer

    drive(
        store,
        Answering(
            script(**{"checks.propose": [worked_round()], "findings.propose": reversed_citations})
        ),
        FakeRunner(),
    )

    assert rows(store)[BOUND].formal_coverage == "every integer count"
    assert rows(store)[BOUND].concrete_coverage == "one enqueue"
    assert rows(store)[REJECTS].formal_coverage == "none"
    assert rows(store)[REJECTS].concrete_coverage == "fill, reject, drain"


def test_a_returned_fas_version_keeps_the_merges_of_the_version_it_refers():
    """A FAS issue returns a new version unqualified; the merge map of the version it returns is carried, not dropped."""
    merges = {"queue.old@1": ["queue.bound@1"]}
    previous = make_fas(version=1, obligations=[], merges=merges)

    class Recorder:
        def __init__(self):
            self.stored = []
            self.head = None

        def put(self, record):
            self.stored.append(record)
            return "sha256:" + "d" * 64

        def set_fas(self, digest):
            self.head = digest

    context = Recorder()
    ivl._refer_fas(context, previous, {"queue.bound": 1}, "the merge is still needed")
    (referred,) = context.stored
    assert referred.version == 2 and referred.merges == merges
    assert referred.disputes == {"queue.bound": 1}


def test_a_gap_in_the_round_after_a_settled_proof_is_held_when_its_checker_is_missing(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner(defects={"d": DROPPED}, stops={"queue-trace": "e", "queue-backlog": "e"})
    rounds = []

    def propose(material):
        rounds.append(material)
        if len(rounds) == 1:
            return (
                worked_round()
            )  # the checkers are built: BOUND settles, BACKLOG is left open by the stop
        fake.missing.add("z3")  # the checker goes missing before the second round
        return proposal({**Z3, "id": "backlog-z3", "obligations": [BACKLOG]})

    audit = drive(store, Answering(script(**{"checks.propose": propose})), fake)

    assert audit.status is AuditStatus.HELD and audit.hold_reason == Z3_MISSING
    assert "backlog-z3" not in fake.z3_runs


# "a" is a real matched step that the reviewer is shown as context for the rejection obligation.
@pytest.mark.parametrize("step", ["no-such-step", "a"])
def test_a_confirmation_naming_a_step_that_does_not_test_the_obligation_is_rejected(
    repo, tmp_path, step
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def confirm_untagged(material):
        return {"verdict": "confirmed", "exercised": True, "steps": [step], "notes": ""}

    drive(
        store,
        Answering(script(**{"findings.confirm": confirm_untagged})),
        FakeRunner(),
    )

    rejected = [
        critique
        for finding in _findings_of(store)
        if finding.verdict is Verdict.SUPPORTS
        for critique in finding.critiques
        if critique.verdict is CritiqueVerdict.REJECTED
    ]
    assert rejected and all("matched steps" in critique.notes for critique in rejected)


def test_a_confirmation_that_says_the_steps_do_not_exercise_the_obligation_is_rejected(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def confirm_unexercised(material):
        return {"verdict": "confirmed", "exercised": False, "steps": [], "notes": ""}

    drive(store, Answering(script(**{"findings.confirm": confirm_unexercised})), FakeRunner())

    notes = [
        critique.notes
        for finding in _findings_of(store)
        if finding.verdict is Verdict.SUPPORTS
        for critique in finding.critiques
        if critique.agent == "findings.confirm.2"
    ]
    assert notes and all("do not exercise" in note for note in notes)


def test_a_closed_lean_statement_that_names_no_declared_constant_is_refused_before_any_run(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    closed = _lean_check("theorem bound : 0 <= 1 := by decide")
    fake = FakeRunner()

    drive(store, Answering(script(**{"checks.propose": [proposal(WORKED, closed, TIE)]})), fake)

    assert fake.lean_runs == []


def test_a_lean_statement_about_a_declared_constant_is_not_refused_as_trivial():
    declared = (
        "def relay (n : Nat) : Nat := n\ntheorem first (n : Nat) : relay n = relay n := by sorry\n"
    )
    body = ProofBody.model_validate(_lean_check(declared)["body"] | {"theorem": "first"})
    assert not ivl._trivial(body)
    named = ProofBody.model_validate(
        _lean_check("def relay (n : Nat) : Nat := n\ntheorem bound : relay 0 = 0 := by rfl")["body"]
    )
    assert not ivl._trivial(
        named
    )  # a closed statement that names the declared relay is about the code
    unnamed = ProofBody.model_validate(
        _lean_check("def relay (n : Nat) : Nat := n\ntheorem bound : 0 <= 1 := by decide")["body"]
    )
    assert ivl._trivial(
        unnamed
    )  # the declared relay is not named, so the statement is about no code


def test_a_model_tied_only_to_a_package_above_its_module_is_not_tied(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # The model names waiting_queue.WaitingQueue; a trace that names the class by its defining module does not match it.
    deeper = json.loads(
        json.dumps(TIE).replace("waiting_queue.WaitingQueue", "waiting_queue.queue.WaitingQueue")
    )

    drive(
        store, Answering(script(**{"checks.propose": [proposal(WORKED, Z3, deeper)]})), FakeRunner()
    )

    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP


def test_a_package_named_like_a_standard_library_module_cannot_be_traced():
    body = ivl._trace_body(
        ivl.BodyOut.model_validate({**WORKED["body"], "entry_point": "queue.Queue"})
    )

    problem = ivl._trace_problem(body, [REJECTS, BACKLOG], {"queue"})

    assert problem is not None and "collides with a standard library module" in problem


def test_an_obligation_that_no_step_tests_is_refused_by_the_trace_problem():
    body = ivl._trace_body(ivl.BodyOut.model_validate(WORKED["body"]))

    problem = ivl._trace_problem(body, [REJECTS, BACKLOG, BOUND], {"waiting_queue"})

    assert problem == "no step tests queue.bound@1"


def test_a_proof_run_records_that_its_statement_is_judged_by_a_discriminator(repo, tmp_path):
    root, revision = repo
    ctx = SimpleNamespace(audit=SimpleNamespace(revision=revision))
    check = Check.model_validate({**Z3, "depends": ["a" * 64]})
    fields = {
        "status": "validated",
        "detail": "z3 proved the negation unsatisfiable",
        "image": IMAGE,
        "tool": TOOL_Z3,
        "seconds": 0.0,
    }

    run = ivl.run_record(ctx.audit, "b" * 64, check, fields)

    assert ivl.STATEMENT_LIMIT in run.limits


def test_json_text_decodes_into_the_values_the_trace_runs():
    body = ivl._trace_body(ivl.BodyOut.model_validate(WORKED["body"]))

    construct, first = body.steps[0], body.steps[1]
    assert construct.args == [3]
    assert first.args == ["A"]
    assert first.expect.outcome == Returns(value=None)
    assert body.initial_state == {}


def test_a_root_level_module_is_a_package_a_trace_may_import():
    items = [
        ("waiting_queue.py", InventoryKind.CODE),
        ("setup.py", InventoryKind.CODE),
        ("conftest.py", InventoryKind.TEST),
        ("bad-name.py", InventoryKind.CODE),
        ("2fast.py", InventoryKind.CODE),
        ("__init__.py", InventoryKind.CODE),
        ("tests/test_queue.py", InventoryKind.TEST),
        ("src/pkg/mod.py", InventoryKind.CODE),
        ("util/__init__.py", InventoryKind.CODE),
    ]
    inventory = SimpleNamespace(
        items=[SimpleNamespace(path=path, kind=kind) for path, kind in items]
    )
    assert ivl._packages(inventory) == {"waiting_queue", "pkg", "util"}


def test_a_trace_check_that_names_a_proof_field_is_refused():
    with pytest.raises(ValueError, match="does not take source"):
        ivl._body(
            ivl.CheckOut.model_validate({**WORKED, "body": {**WORKED["body"], "source": "x"}})
        )
    with pytest.raises(ValueError, match="does not take assumptions"):
        ivl._body(
            ivl.CheckOut.model_validate(
                {**WORKED, "body": {**WORKED["body"], "assumptions": ["x"]}}
            )
        )


def test_a_z3_check_that_sends_an_initial_state_is_refused():
    check = {**Z3, "body": {**Z3["body"], "initial_state": '{"count": 1}'}}
    with pytest.raises(ValueError, match="does not take initial_state"):
        ivl._body(ivl.CheckOut.model_validate(check))


def test_a_z3_check_that_sends_controls_is_refused():
    with pytest.raises(ValueError, match="does not take controls"):
        ivl._body(ivl.CheckOut.model_validate({**Z3, "controls": WORKED["controls"]}))


def test_initial_state_must_be_a_json_object():
    with pytest.raises(ValueError):
        ivl._trace_body(ivl.BodyOut.model_validate({**WORKED["body"], "initial_state": "[1]"}))


def _not_json_check(field):
    """The worked trace with one JSON text that is not JSON: a step's args, a step's expected value, or initial_state."""
    body = WORKED["body"]
    steps = list(body["steps"])
    if field == "initial_state":
        return {**WORKED, "body": {**body, "initial_state": "{"}}
    index, change = (
        (0, {"args": ["{"]})
        if field == "args"
        else (
            1,
            {
                "expect": {
                    **steps[1]["expect"],
                    "outcome": {"kind": "returns", "value": "{"},
                }
            },
        )
    )
    steps[index] = {**steps[index], **change}
    return {**WORKED, "body": {**body, "steps": steps}}


@pytest.mark.parametrize("field", ["args", "value", "initial_state"])
def test_json_text_that_is_not_json_refuses_the_proposal_with_a_note_and_the_round_goes_on(
    repo, tmp_path, field
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(**{"checks.propose": [proposal(_not_json_check(field)), worked_round()]})
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("checks.propose")) == 2
    assert "check queue-trace was refused" in backend.tasks("checks.propose")[1].prompt


def test_a_refused_step_is_named_in_the_note_the_next_round_receives(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    unnamed = {
        **WORKED,
        "body": {
            **WORKED["body"],
            "steps": [{**_construct("mk"), "receiver": "x"}, *WORKED_STEPS[1:]],
        },
    }
    backend = Answering(script(**{"checks.propose": [proposal(unnamed), worked_round()]}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert "step mk: " in backend.tasks("checks.propose")[1].prompt
    assert "names the fields of the other operation" in backend.tasks("checks.propose")[1].prompt


def _verdicts(*rows):
    """A qualify answer: one verdict per check, each with its obligations; the rows override the defaults."""
    defaults = {"verdict": "qualified", "notes": "", "obligations": [], **CONFIRMED}
    return {
        "verdicts": [{**defaults, **row} for row in rows],
        "issues": [],
    }


def test_a_qualified_verdict_narrows_the_check_to_the_obligations_it_tests_soundly(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # Every call tests both obligations, so narrowing to REJECTS keeps each call; the construct tests nothing.
    both = [REJECTS, BACKLOG]
    retagged = [
        step
        if step["op"] == "construct"
        else {**step, "expect": {**step["expect"], "obligations": both}}
        for step in WORKED_STEPS
    ]
    check = {**WORKED, "body": {**WORKED["body"], "steps": retagged}}
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(check, Z3, TIE), proposal(check, Z3, TIE)],
                "checks.qualify": [
                    _verdicts(
                        {
                            "id": "queue-trace",
                            "obligations": [REJECTS, "queue.untagged@1"],
                            "notes": "backlog is not tested here",
                        },
                        {"id": "bound-z3"},
                        {"id": "bound-trace"},
                    ),
                    qualify_all(),
                ],
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    trace = next(
        check
        for check in stored(store, Check)
        if check.id == "queue-trace" and check.obligations == [REJECTS]
    )
    assert len(trace.depends) == 1
    tags = [step.expect.obligations for step in trace.body.steps]
    assert tags == [[], *[[REJECTS]] * (len(trace.body.steps) - 1)]  # the construct tests nothing
    findings = _findings_of(store)
    assert findings and not [finding for finding in findings if finding.obligation == BACKLOG]
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_a_call_that_tests_only_a_dropped_obligation_makes_the_verdict_a_revision(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [
                    _verdicts(
                        {"id": "queue-trace", "obligations": [REJECTS]},
                        {"id": "bound-z3"},
                        {"id": "bound-trace"},
                    ),
                    qualify_all(),
                ],
            }
        )
    )

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert (
        "step a tests only obligations this check was not qualified for"
        in backend.tasks("checks.propose")[1].prompt
    )
    assert not [check for check in stored(store, Check) if check.obligations == [REJECTS]]


def test_trailing_steps_that_test_only_a_dropped_obligation_are_removed_with_its_control(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # The fill steps test nothing, so the rejection at d is the first step that tests a kept obligation; the steps after it
    # test only the backlog, which the verdict does not qualify.
    check = _trace(
        "queue-trace",
        [REJECTS, BACKLOG],
        UNTESTED_FILL,
        "fill, reject, drain",
        [{"d": DROPPED}, {"deq1": _returns("X")}],
    )
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(check, Z3, TIE), proposal(check, Z3, TIE)],
                "checks.qualify": [
                    _verdicts(
                        {"id": "queue-trace", "obligations": [REJECTS]},
                        {"id": "bound-z3"},
                        {"id": "bound-trace"},
                    ),
                    qualify_all(),
                ],
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    traces = [
        check
        for check in stored(store, Check)
        if check.id == "queue-trace" and check.obligations == [REJECTS]
    ]
    assert traces
    for trace in traces:
        assert trace.body.steps[-1].id == "d"
        assert [sequence[-1].step for sequence in trace.controls.known_bad] == ["d"]
        assert all(len(sequence) == len(trace.body.steps) for sequence in trace.controls.known_good)
    assert rows(store)[REJECTS].result is ResultKind.BUG


def _narrowable(steps, bad):
    """A trace check as the engine holds it after proposal: its body and controls read from the wire form."""
    raw = _trace("queue-trace", [REJECTS, BACKLOG], steps, "fill, reject, drain", bad)
    return Check(
        id=raw["id"],
        kind=CheckKind.TRACE,
        obligations=raw["obligations"],
        body=ivl._trace_body(ivl.BodyOut.model_validate(raw["body"])),
        controls=ivl._controls(ivl.ControlsOut.model_validate(json.loads(raw["controls"]))),
        depends=["a" * 64, "b" * 64],
    )


def test_a_dropped_only_step_before_a_kept_step_still_refuses_the_narrowing():
    check = _narrowable(WORKED_STEPS, [{"d": DROPPED}, {"deq1": _returns("X")}])

    with pytest.raises(
        ValueError,
        match=re.escape("step a tests only obligations this check was not qualified for"),
    ):
        ivl._narrowed(check, [REJECTS])


def test_narrowing_that_leaves_a_kept_obligation_without_a_known_bad_sequence_is_refused():
    # The fill steps test nothing, and the only known-bad sequence differs at the backlog step, which narrowing removes.
    check = _narrowable(UNTESTED_FILL, [{"deq1": _returns("X")}])

    with pytest.raises(
        ValueError,
        match=re.escape(
            f"no known-bad sequence first differs at an observation of obligation {REJECTS}"
        ),
    ):
        ivl._narrowed(check, [REJECTS])


def test_a_qualified_verdict_with_no_obligations_keeps_every_tag(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round()],
                "checks.qualify": [
                    _verdicts(
                        {"id": "queue-trace"},
                        {"id": "bound-z3"},
                        {"id": "bound-trace"},
                    )
                ],
            }
        )
    )

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    trace = next(check for check in stored(store, Check) if check.id == "queue-trace")
    assert trace.obligations == [REJECTS, BACKLOG]


def test_a_verdict_that_tests_no_tagged_obligation_is_a_revision_with_its_note_for_the_next_round(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [
                    _verdicts(
                        {
                            "id": "queue-trace",
                            "obligations": ["queue.untagged@1"],
                            "notes": "tests nothing here",
                        },
                        {"id": "bound-z3"},
                        {"id": "bound-trace"},
                    ),
                    qualify_all(),
                ],
            }
        )
    )

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert "check queue-trace: tests nothing here" in backend.tasks("checks.propose")[1].prompt


def test_a_refused_check_does_not_discard_the_round_its_siblings_run_in(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    unknown = {**WORKED, "id": "queue-unknown", "obligations": ["queue.unknown@1"]}
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(unknown, Z3, TIE), worked_round()],
                "checks.qualify": [qualify_all(), qualify_all()],
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    first = min(stored(store, Proposal), key=lambda proposal: proposal.round)
    assert len(first.checks) == 2
    assert "queue.unknown@1" in first.notes
    assert "queue.unknown@1" in backend.tasks("checks.propose")[1].prompt


NATIVE = ["uv", "run", "pytest", "tests/unit"]
# The worked rejection's trace, run clean: it passes the obligation the seeded drop contradicts.
CLEAN = {**WORKED, "id": "queue-clean"}
# A backlog trace whose first step mismatches, so the loop corroborates nothing from it.
BROKEN = _trace(
    "queue-broken", [BACKLOG], _steps(with_full=False), "fill, drain", [{"dr1": _returns("X")}]
)


def named(store, kind):
    """Every stored record of a kind, by digest."""
    found = {}
    for name in store._names():
        try:
            found[name] = store.get(name, kind)
        except ValueError:
            continue
    return found


def supports_from_passing_runs(material):
    """A Generator that cites only the runs that passed, so a mismatching run stays uncorroborated."""
    artifact = material["artifact"]
    passing = [run for run in artifact["runs"] if run["outcome"] == "passed"]
    return finding_for({"artifact": {**artifact, "runs": passing}})


def bug_with_clean_run_and_native(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, native_command=NATIVE)
    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, TIE, CLEAN)]})),
        FakeRunner(defects={"d": DROPPED}, clean=(CLEAN["id"],)),
    )
    return store


def test_a_native_command_runs_once_across_rounds_and_is_reported(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, native_command=NATIVE)
    fake = FakeRunner()
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3), proposal(Z3)],
                "checks.qualify": qualify_all(statesObligation=False),
            }
        )
    )

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("checks.propose")) == 2
    assert fake.native_runs == [NATIVE]
    ((digest, record),) = named(store, NativeRun).items()
    assert record.outcome is NativeOutcome.PASSED and record.command == NATIVE
    report = store.get(store.head().report, Report)
    assert report.native == digest and digest in report.depends
    assert report.summary.endswith("The target's own tests passed.")


@pytest.mark.parametrize(
    ("native", "sentence"),
    [
        ((NativeOutcome.FAILED, 1, "1 failed"), "The target's own tests failed."),
        (
            (NativeOutcome.ERROR, None, "uv is not installed in the runner"),
            "The target's own tests could not be run: uv is not installed in the runner.",
        ),
    ],
)
def test_a_native_run_that_fails_or_cannot_run_is_recorded_and_the_audit_goes_on(
    repo, tmp_path, native, sentence
):
    root, revision = repo
    store = new_store(tmp_path, root, revision, native_command=NATIVE)

    audit = drive(store, Answering(script()), FakeRunner(native=native))

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert store.get(store.head().report, Report).summary.endswith(sentence)
    ((_, record),) = named(store, NativeRun).items()
    assert record.outcome is native[0]


def test_no_native_command_never_calls_the_runner(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner()

    drive(store, Answering(script()), fake)

    assert fake.native_runs == []
    assert named(store, NativeRun) == {}
    report = store.get(store.head().report, Report)
    assert report.native is None and "target's own tests" not in report.summary


def test_a_supported_bug_keeps_its_passing_run_and_the_passing_native_run_as_conflicts(
    repo, tmp_path
):
    store = bug_with_clean_run_and_native(repo, tmp_path)

    row = rows(store)[REJECTS]
    assert row.result is ResultKind.BUG
    (clean,) = [d for d, check in named(store, Check).items() if check.id == CLEAN["id"]]
    clean_runs = [d for d, run in named(store, RunRecord).items() if run.check == clean]
    ((native_digest, _),) = named(store, NativeRun).items()
    assert clean_runs and set(clean_runs) <= set(row.conflicts)
    assert native_digest in row.conflicts
    assert not [gap for gap in gaps_of(store) if gap.ref == REJECTS]  # the bug itself is reviewed
    assert not set(row.conflicts) & set(row.replay)


def test_a_supported_finding_that_hides_a_fresh_mismatch_is_rejected_by_the_blind_review(
    repo, tmp_path
):
    """The proposer cites only the passing runs, but the blind review is shown every fresh run, so the broken one's
    mismatch for the obligation makes the reviewer contradict the support, and nothing is corroborated for it."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(
            script(
                **{
                    "checks.propose": [proposal(WORKED, BACKLOG_CHECK, BROKEN, Z3, TIE)],
                    "findings.propose": supports_from_passing_runs,
                }
            )
        ),
        FakeRunner(defects={"dr1": _returns("X")}, clean=(WORKED["id"], BACKLOG_CHECK["id"])),
    )

    (blind,) = [f for f in stored(store, Finding) if f.statement == f"The runs meet {BACKLOG}."]
    assert blind.state is FindingState.REJECTED
    assert blind.critiques[0].blind and blind.critiques[0].assessed is Verdict.CONTRADICTS
    assert not [
        f
        for f in stored(store, Finding)
        if f.state is FindingState.CORROBORATED and BACKLOG in f.statement
    ]


def test_a_blind_review_of_a_supported_finding_is_shown_a_fresh_run_its_proposal_did_not_cite(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, BACKLOG_CHECK, BROKEN, Z3, TIE)],
                "findings.propose": supports_from_passing_runs,
            }
        )
    )

    drive(
        store,
        backend,
        FakeRunner(defects={"dr1": _returns("X")}, clean=(WORKED["id"], BACKLOG_CHECK["id"])),
    )

    (broken,) = [d for d, check in named(store, Check).items() if check.id == BROKEN["id"]]
    broken_runs = {d for d, run in named(store, RunRecord).items() if run.check == broken}
    assert broken_runs
    shown = [
        material(call.prompt)["artifact"]
        for call in backend.tasks("findings.assess")
        if material(call.prompt)["artifact"]["obligation"]["ref"] == BACKLOG
    ]
    assert broken_runs <= {item["digest"] for item in shown[0]["runs"]}
    second = [
        material(call.prompt)["artifact"]
        for call in backend.tasks("findings.confirm")
        if material(call.prompt)["artifact"]["obligation"]["ref"] == BACKLOG
    ]
    assert second and not broken_runs & {item["digest"] for item in second[0]["runs"]}


def _short_drive(repo, tmp_path, fake, backend=None):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = backend or Answering(
        script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]})
    )
    drive(store, backend, fake)
    return store, backend


def _reduced_check(store, finding):
    run = store.get(finding.reduced, RunRecord)
    return run, store.get(run.check, Check)


def test_a_contradiction_is_reduced_to_the_steps_its_mismatch_needs(repo, tmp_path):
    store, _ = _short_drive(repo, tmp_path, FakeRunner(defects={"d": DROPPED}))

    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    assert finding.state is FindingState.CORROBORATED
    original = store.get(finding.runs[0], RunRecord)
    run, reduced = _reduced_check(store, finding)
    assert finding.reduced in finding.runs and finding.reproduction in finding.runs
    assert [step.id for step in reduced.body.steps] == ["mk", "d"]
    assert reduced.obligations == [REJECTS] and reduced.id == SHORT["id"]
    assert reduced.qualification.notes == f"reduced from {original.check}"
    assert run.outcome is RunOutcome.FAILED
    assert [item.step for item in run.observations if not item.matched] == ["d"]


class SeededState(FakeRunner):
    """The enqueue at d observes another value once spare1 is gone, so removing spare1 changes the mismatch."""

    def run_trace(self, repo, revision, image, check, *, timeout):
        if "spare1" in [step.id for step in check.body.steps]:
            return super().run_trace(repo, revision, image, check, timeout=timeout)
        return trace_run(revision, check, {"d": {"kind": "returns", "value": "Z"}}, None)


def test_a_removal_that_changes_the_mismatch_is_not_kept(repo, tmp_path):
    store, _ = _short_drive(repo, tmp_path, SeededState(defects={"d": DROPPED}))

    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    _, reduced = _reduced_check(store, finding)
    assert [step.id for step in reduced.body.steps] == ["mk", "spare1", "d"]


def test_the_reduction_runs_stop_at_the_run_cap(repo, tmp_path):
    spares = [_construct(f"spare{number}") for number in range(10)]
    steps = [_construct("mk"), *spares, _call("d", "mk", "enqueue", REJECTED, [REJECTS], ["D"])]
    long = _trace("queue-long", [REJECTS], steps, "one rejected enqueue", [{"d": DROPPED}])
    fake = FakeRunner(defects={"d": DROPPED})
    backend = Answering(script(**{"checks.propose": [proposal(long, BACKLOG_CHECK, Z3, TIE)]}))

    store, _ = _short_drive(repo, tmp_path, fake, backend=backend)

    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    _, reduced = _reduced_check(store, finding)
    assert [step.id for step in reduced.body.steps] == ["mk", "spare0", "spare1", "d"]
    assert sum(name.endswith(" reduced") for name in fake.trace_runs) == ivl.REDUCE_RUNS


class RecordingRunner(FakeRunner):
    """Records how many model calls had been made when each reduced candidate ran."""

    def __init__(self, backend, **kwargs):
        super().__init__(**kwargs)
        self.backend = backend
        self.reduced_at: list[int] = []

    def run_trace(self, repo, revision, image, check, *, timeout):
        if check.qualification.notes.startswith("reduced from"):
            self.reduced_at.append(len(self.backend.calls))
        return super().run_trace(repo, revision, image, check, timeout=timeout)


def test_a_reduction_makes_no_model_call(repo, tmp_path):
    backend = Answering(script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]}))
    fake = RecordingRunner(backend, defects={"d": DROPPED})

    store, _ = _short_drive(repo, tmp_path, fake, backend=backend)

    # Reductions come after the round's last review, with no call between them.
    last_review = max(i for i, call in enumerate(backend.calls) if call.task == "findings.confirm")
    assert fake.reduced_at and set(fake.reduced_at) == {last_review + 1}


def test_a_rejected_or_supported_finding_is_not_reduced(repo, tmp_path):
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)],
                "findings.corroborate": lambda material: {
                    "verdict": "rejected",
                    "notes": "the run does not show it",
                },
            }
        )
    )
    fake = FakeRunner(defects={"d": DROPPED})

    store, _ = _short_drive(repo, tmp_path, fake, backend=backend)

    findings = stored(store, Finding)
    assert {f.state for f in findings} >= {FindingState.REJECTED, FindingState.CORROBORATED}
    assert all(f.reduced is None for f in findings)
    assert not [name for name in fake.trace_runs if name.endswith(" reduced")]


def _digests_shown(prompt):
    return [item["digest"] for item in material(prompt)["artifact"].get("runs", [])]


def test_an_errored_run_superseded_by_its_rerun_is_left_out_of_the_blind_review(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())

    drive(store, backend, FakeRunner(defects={"d": DROPPED}, errors_once={BACKLOG_CHECK["id"]}))

    (backlog_check,) = [
        d for d, check in named(store, Check).items() if check.id == BACKLOG_CHECK["id"]
    ]
    runs = {d: run for d, run in named(store, RunRecord).items() if run.check == backlog_check}
    errored = [d for d, run in runs.items() if run.outcome is RunOutcome.ERROR]
    passed = [d for d, run in runs.items() if run.outcome is RunOutcome.PASSED]
    assert errored and passed
    blind = [
        call
        for call in backend.tasks("findings.assess")
        if material(call.prompt)["artifact"]["obligation"]["ref"] == BACKLOG
    ]
    # The rerun has passed, so the errored run it superseded is left out of the review that follows.
    shown = _digests_shown(blind[-1].prompt)
    assert set(passed) <= set(shown) and not set(errored) & set(shown)
    found = [f for f in stored(store, Finding) if f.statement == f"The runs meet {BACKLOG}."]
    assert FindingState.CORROBORATED in [f.state for f in found]


def test_a_lone_errored_run_stays_in_the_blind_review_and_a_repeated_digest_is_shown_once():
    check = make_check(id="chk1")
    errored = make_run(check="c" * 64, outcome="error")
    passed = make_run(check="c" * 64, outcome="passed", unattempted=[])
    history = [("1" * 64, errored, check)]
    assert [item["digest"] for item in ivl._blind_runs(history, BACKLOG)] == ["1" * 64]

    history = [("1" * 64, errored, check), ("2" * 64, passed, check)]
    assert [item["digest"] for item in ivl._blind_runs(history, BACKLOG)] == ["2" * 64]
    reproduction = ("3" * 64, passed, check)
    assert [item["digest"] for item in ivl._blind_runs(history, BACKLOG, reproduction)] == [
        "2" * 64,
        "3" * 64,
    ]
    assert [
        item["digest"] for item in ivl._blind_runs(history, BACKLOG, ("2" * 64, passed, check))
    ] == ["2" * 64]


def test_the_contradiction_blind_review_shows_each_run_once_with_its_reproduction(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]}))

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    blind = [
        call
        for call in backend.tasks("findings.assess")
        if material(call.prompt)["artifact"]["obligation"]["ref"] == REJECTS
    ]
    shown = _digests_shown(blind[0].prompt)
    assert len(shown) == len(set(shown))
    assert finding.reproduction in shown and set(finding.runs) - {finding.reduced} <= set(shown)


class Expiring(Answering):
    """Answers as Answering; once the corroboration is answered, the wall clock has run out."""

    def __init__(self, script_, clock):
        super().__init__(script_)
        self.clock = clock

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        answer = super().send(role, task, system, prompt, schema, timeout_seconds)
        if task == "findings.corroborate":
            self.clock.now = 10**6
        return answer


class Clock:
    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now


def test_with_no_time_left_the_reduction_runs_nothing_and_the_finding_is_kept(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    clock = Clock()
    backend = Expiring(
        script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]}), clock
    )
    fake = FakeRunner(defects={"d": DROPPED})

    drive(store, backend, fake, clock=clock)

    assert not [name for name in fake.trace_runs if name.endswith(" reduced")]
    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    assert finding.state is FindingState.CORROBORATED and finding.reduced is None


class Failing(FakeRunner):
    """A runner that fails on every smallest-reproduction run and runs the rest normally."""

    def run_trace(self, repo, revision, image, check, *, timeout):
        if check.qualification.notes.startswith("reduced from"):
            raise RuntimeError("the runner is down")
        return super().run_trace(repo, revision, image, check, timeout=timeout)


def test_a_runner_failure_during_the_reduction_keeps_the_corroborated_finding(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]})),
        Failing(defects={"d": DROPPED}),
    )

    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    assert finding.state is FindingState.CORROBORATED and finding.reduced is None


def test_a_smallest_reproduction_is_not_evidence_for_another_obligation_or_row(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())

    drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    (finding,) = [f for f in stored(store, Finding) if f.reduced]
    # The reduction runs after every review, so no artifact shows it.
    assert all(finding.reduced not in _digests_shown(call.prompt) for call in backend.calls)
    obligation = {ref_of(store.get(d, Obligation)): d for d in named(store, Obligation)}
    ledger = Ledger(context(store))
    backlog, rejects = obligation[BACKLOG], obligation[REJECTS]
    # The reduced check tests the backlog as well as the rejection, so only the evidence query keeps its run out.
    reduced_check = store.get(finding.reduced, RunRecord).check
    assert reduced_check in [d for d, _ in ledger.checks(backlog)]
    assert finding.reduced not in [d for d, _, _ in ledger.runs_of(backlog, BACKLOG)]
    assert finding.reduced not in [d for d, _, _ in ledger.fresh_runs_of(backlog, BACKLOG)]
    assert finding.reproduction in [d for d, _, _ in ledger.runs_of(rejects, REJECTS)]
    report = store.get(store.head().report, Report)
    for row in report.results:
        if row.obligation != REJECTS:
            assert finding.reduced not in [*row.replay, *row.conflicts]


def test_the_export_keeps_the_native_run_and_the_conflicting_runs(repo, tmp_path):
    store = bug_with_clean_run_and_native(repo, tmp_path)
    state = store.path.parent.parent
    digest = store.head().report
    report = store.get(digest, Report)
    row = next(item for item in report.results if item.obligation == REJECTS)
    export.write(state, store, store.get(store.head().audit, Audit).id, report, digest)

    audit_id = store.get(store.head().audit, Audit).id
    document = json.loads((state / "reports" / audit_id / "report.json").read_text())
    assert report.native in document["records"]
    assert document["records"][report.native]["record"]["outcome"] == "passed"
    assert set(row.conflicts) <= set(document["records"])
    page = export.page(store, report, digest)
    assert "Conflicting evidence" in page
    assert "The target's own tests passed" in page


def test_the_export_names_no_audit_record_and_no_repository_path(repo, tmp_path):
    root, _ = repo
    store = bug_with_clean_run_and_native(repo, tmp_path)
    state = store.path.parent.parent
    digest = store.head().report
    report = store.get(digest, Report)
    export.write(state, store, store.get(store.head().audit, Audit).id, report, digest)

    audit_id = store.get(store.head().audit, Audit).id
    exported = (state / "reports" / audit_id / "report.json").read_text()
    assert store.head().audit not in json.loads(exported)["records"]
    assert str(root) not in exported
    assert str(root) not in export.page(store, report, digest)


def _publish_draft(store, draft):
    """The published report that freezes a draft, as publication stores it."""
    report = store.get(draft, Report)
    return store.put(
        Report.model_validate(
            {
                **report.model_dump(),
                "state": "published",
                "frozen_digest": draft,
                "depends": [*report.depends, draft],
            }
        )
    )


def _exported(repo, tmp_path):
    """The bug audit, exported: its store and the path of its report.json."""
    store = bug_with_clean_run_and_native(repo, tmp_path)
    state = store.path.parent.parent
    audit_id = store.get(store.head().audit, Audit).id
    digest = _publish_draft(store, store.head().report)
    export.write(state, store, audit_id, store.get(digest, Report), digest)
    return store, state / "reports" / audit_id / "report.json"


def _edit_export(path, change):
    document = json.loads(path.read_text())
    change(document)
    path.write_text(json.dumps(document))


def _named_by(document, name):
    return [
        other
        for other, entry in document["records"].items()
        if name in entry["record"].get("depends", [])
    ]


def test_a_real_export_verifies_clean_and_names_the_identity_of_each_run(repo, tmp_path):
    _, path = _exported(repo, tmp_path)

    lines, problems = export.verify(path)

    assert problems == 0
    assert lines[-1].endswith("0 changed, 0 missing, 0 extra, 0 invalid, 0 stale")
    assert any(line.startswith("identity ") and '"image"' in line for line in lines)


def test_one_altered_byte_in_a_record_fails_verification_naming_it(repo, tmp_path):
    _, path = _exported(repo, tmp_path)
    victim = None

    def flip(document):
        nonlocal victim
        victim = next(name for name, e in document["records"].items() if e["kind"] == "Claim")
        record = document["records"][victim]["record"]
        record["text"] = record["text"][:-1] + chr(ord(record["text"][-1]) ^ 1)

    _edit_export(path, flip)

    lines, problems = export.verify(path)
    assert problems == 1 and f"changed {victim!r}" in lines


def test_a_deleted_record_fails_verification_naming_it_and_what_names_it(repo, tmp_path):
    _, path = _exported(repo, tmp_path)
    victim, named = None, []

    def delete(document):
        nonlocal victim, named
        victim = next(name for name, e in document["records"].items() if e["kind"] == "Claim")
        named = _named_by(document, victim)
        del document["records"][victim]

    _edit_export(path, delete)

    lines, problems = export.verify(path)
    assert problems == 1
    [line] = [line for line in lines if line.startswith(f"missing {victim!r} ")]
    assert named and all(name in line for name in named)


def test_a_record_that_does_not_validate_is_invalid_and_named(repo, tmp_path):
    _, path = _exported(repo, tmp_path)
    content = {"unexpected": True}
    name = canonical.digest(canonical.json_bytes(content))

    _edit_export(path, lambda d: d["records"].update({name: {"kind": "Claim", "record": content}}))

    lines, problems = export.verify(path)
    assert problems == 2  # the record is invalid, and no report reaches it
    assert any(line.startswith(f"invalid {name!r}: ") for line in lines)


def test_a_stale_record_is_listed_and_does_not_fail_verification(repo, tmp_path):
    store = bug_with_clean_run_and_native(repo, tmp_path)
    state = store.path.parent.parent
    audit_id = store.get(store.head().audit, Audit).id
    digest = _publish_draft(store, store.head().report)
    claim = store.get(store.head().approved_cas, CasVersion).claims[0]
    store.mark_stale(claim)
    export.write(state, store, audit_id, store.get(digest, Report), digest)

    lines, problems = export.verify(state / "reports" / audit_id / "report.json")

    assert problems == 0
    assert f"stale {store.head().approved_cas!r}" in lines


def test_the_export_lists_a_stored_replay_under_its_run_and_leaves_the_report_unchanged(
    repo, tmp_path
):
    from hypertrial.audit.records import Replay

    store = bug_with_clean_run_and_native(repo, tmp_path)
    state = store.path.parent.parent
    audit_id = store.get(store.head().audit, Audit).id
    digest = _publish_draft(store, store.head().report)
    report = store.get(digest, Report)
    run = store.get(report.findings[0], Finding).runs[0]
    replay = store.put(Replay(run=run, unavailable="The runner VM is not running", depends=[run]))
    store.record_event(REPLAY, replay)

    export.write(state, store, audit_id, report, digest)

    path = state / "reports" / audit_id / "report.json"
    document = json.loads(path.read_text())
    assert document["records"][replay]["kind"] == "Replay"
    assert document["records"][replay]["record"]["run"] == run
    assert export.verify(path)[1] == 0
    assert "could not run: The runner VM is not running" in export.page(store, report, digest)
    assert store.put(report) == digest


def test_the_report_verify_command_exits_0_clean_1_altered_and_2_when_refused(repo, tmp_path):
    from typer.testing import CliRunner

    from hypertrial.cli import app

    _, path = _exported(repo, tmp_path)
    runner = CliRunner()
    clean = runner.invoke(app, ["report", "verify", str(path)])
    assert clean.exit_code == 0 and "0 changed" in clean.output

    victim = next(
        name for name, e in json.loads(path.read_text())["records"].items() if e["kind"] == "Claim"
    )
    _edit_export(path, lambda d: d["records"][victim]["record"].update(text="altered"))
    altered = runner.invoke(app, ["report", "verify", str(path)])
    assert altered.exit_code == 1 and f"changed {victim!r}" in altered.output

    other = tmp_path / "other.json"
    other.write_text('{"records": {}}')
    refused = runner.invoke(app, ["report", "verify", str(other)])
    assert refused.exit_code == 2 and "is not a report export" in refused.output


def test_an_export_must_name_a_published_report_not_a_cas_or_a_draft(repo, tmp_path):
    _, path = _exported(repo, tmp_path)
    record = _published_record(path, json.loads(path.read_text())["report"])
    original = path.read_text()
    for name in (record["cas"], record["frozen_digest"]):
        path.write_text(original)
        _edit_export(path, lambda d, name=name: d.update(report=name))
        lines, problems = export.verify(path)
        assert (
            problems and f"invalid {name!r}: the export does not name a published report" in lines
        )


def _published_record(path, name):
    return json.loads(path.read_text())["records"][name]["record"]


def test_a_record_the_report_does_not_reach_is_extra_and_fails_verification(repo, tmp_path):
    _, path = _exported(repo, tmp_path)
    claim = next(
        e["record"]
        for e in json.loads(path.read_text())["records"].values()
        if e["kind"] == "Claim"
    )
    unreferenced = {**claim, "text": "unreferenced"}
    name = canonical.digest(canonical.json_bytes(unreferenced))

    _edit_export(
        path, lambda d: d["records"].update({name: {"kind": "Claim", "record": unreferenced}})
    )

    lines, problems = export.verify(path)
    assert problems == 1 and f"extra {name!r}" in lines


def test_a_replay_its_export_names_but_lacks_is_missing(repo, tmp_path):
    from hypertrial.audit.records import Replay

    store = bug_with_clean_run_and_native(repo, tmp_path)
    state = store.path.parent.parent
    audit_id = store.get(store.head().audit, Audit).id
    digest = _publish_draft(store, store.head().report)
    report = store.get(digest, Report)
    run = store.get(report.findings[0], Finding).runs[0]
    replay = store.put(Replay(run=run, unavailable="The runner VM is not running", depends=[run]))
    store.record_event(REPLAY, replay)
    export.write(state, store, audit_id, report, digest)
    path = state / "reports" / audit_id / "report.json"
    assert json.loads(path.read_text())["replays"] == {run: [replay]}

    _edit_export(path, lambda d: d["records"].pop(replay))

    lines, problems = export.verify(path)
    assert problems == 1 and f"missing {replay!r} (named by the export)" in lines


def test_a_stale_name_that_is_no_record_of_the_export_is_invalid(repo, tmp_path):
    _, path = _exported(repo, tmp_path)
    name = "f" * 64

    _edit_export(path, lambda d: d["stale"].append(name))

    lines, problems = export.verify(path)
    assert problems == 1 and f"invalid {name!r}: stale, but not a record of this export" in lines


def test_a_name_from_the_file_is_printed_as_its_repr(repo, tmp_path):
    _, path = _exported(repo, tmp_path)

    _edit_export(
        path, lambda d: d["records"].update({"bad\nname": {"kind": "Claim", "record": {}}})
    )

    lines, _ = export.verify(path)
    assert any(line.startswith("invalid 'bad\\nname': ") for line in lines)


def _seen(name, observed, digest):
    return {
        "step": "s1",
        "observation": name,
        "expected": observed,
        "observed": observed,
        "sha256": digest,
        "matched": True,
    }


@pytest.mark.parametrize(
    ("left", "right", "verdict"),
    [
        (
            ({"kind": "raises", "exception": "E"}, None),
            ({"kind": "returns", "value": 1}, "a" * 64),
            "not compared",
        ),
        (
            ({"kind": "returns", "value": 1}, None),
            ({"kind": "returns", "value": 1}, "a" * 64),
            "not compared",
        ),
        (
            ({"kind": "returns", "value": None}, "b" * 64),
            ({"kind": "returns", "value": None}, "b" * 64),
            "not compared",
        ),
        (
            ({"kind": "returns", "value": 1}, "a" * 64),
            ({"kind": "returns", "value": 1}, "a" * 64),
            "same",
        ),
        (
            ({"kind": "returns", "value": 1}, "a" * 64),
            ({"kind": "returns", "value": 2}, "c" * 64),
            "differs",
        ),
    ],
)
def test_a_relation_pair_is_not_compared_when_a_side_raised_has_no_digest_or_is_two_nulls(
    left, right, verdict
):
    run = {
        "observations": [_seen("a", *left), _seen("b", *right)],
        "pairs": [{"left": "a", "right": "b"}],
    }

    assert f", {verdict}</li>" in export._pairs(run)


def test_the_page_reads_the_replay_journal_once(repo, tmp_path, monkeypatch):
    store = bug_with_clean_run_and_native(repo, tmp_path)
    digest = store.head().report
    reads = []
    journal = Store.replays
    monkeypatch.setattr(Store, "replays", lambda self: reads.append(1) or journal(self))

    export.page(store, store.get(digest, Report), digest)

    assert reads == [1]


# A proof whose model names a class no trace constructs, so no trace can tie it.
UNTIED_PROOF = {
    **Z3,
    "id": "bound-untied",
    "body": {**Z3["body"], "model_of": [{**MODEL, "target": "other.Thing"}]},
}
# A proof with two modelled operations; the trace above exercises only enqueue.
TWO_OPERATIONS = {
    **Z3,
    "id": "bound-two",
    "body": {**Z3["body"], "model_of": [MODEL, {**MODEL, "operation": "dequeue"}]},
}
DEQUEUE = _trace(
    "bound-dequeue",
    [BOUND],
    [_construct("mk"), _call("dq", "mk", "dequeue", _returns("X"), [BOUND])],
    "one dequeue",
    [{"dq": _returns("Y")}],
)
# The model's operation is called on an object of another class, so the call exercises nothing.
OTHER_RECEIVER = _trace(
    "bound-other-receiver",
    [BOUND],
    [
        _construct("mk"),
        {**_construct("other"), "target": "waiting_queue.Other"},
        _call("e", "other", "enqueue", NONE, [BOUND], ["A"]),
    ],
    "one enqueue on another class",
    [{"e": REJECTED}],
)


def test_a_replayed_proof_no_trace_ties_leaves_the_obligation_a_model_result(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(
            script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, UNTIED_PROOF, TIE)]})
        ),
        FakeRunner(),
    )

    row = rows(store)[BOUND]
    assert row.result is ResultKind.MODEL_RESULT_WITH_GAP
    assert any("not exercised in the target" in limit for limit in row.limits)


def test_a_proof_with_two_operations_is_a_model_result_when_one_is_not_exercised(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(
            script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, TWO_OPERATIONS, TIE)]})
        ),
        FakeRunner(),
    )

    row = rows(store)[BOUND]
    assert row.result is ResultKind.MODEL_RESULT_WITH_GAP
    assert any("not exercised in the target" in limit for limit in row.limits)


def test_a_proof_with_two_operations_is_established_when_two_traces_exercise_them(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(
            script(
                **{
                    "checks.propose": [
                        proposal(WORKED, BACKLOG_CHECK, TWO_OPERATIONS, TIE, DEQUEUE)
                    ]
                }
            )
        ),
        FakeRunner(),
    )

    row = rows(store)[BOUND]
    assert row.result is ResultKind.ESTABLISHED
    assert not any("not exercised in the target" in limit for limit in row.limits)


def test_a_call_on_another_class_does_not_tie_the_model(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    drive(
        store,
        Answering(
            script(**{"checks.propose": [proposal(WORKED, BACKLOG_CHECK, Z3, OTHER_RECEIVER)]})
        ),
        FakeRunner(),
    )

    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP


def test_a_native_run_is_stored_once_across_a_round_budget_hold_and_its_resume(repo, tmp_path):
    root, revision = repo
    store = new_store(
        tmp_path, root, revision, budget={**BUDGET, "ivl_rounds": 1}, native_command=NATIVE
    )
    fake = FakeRunner(defects={"d": DROPPED})
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round(), worked_round()],
                "findings.propose": _rejecting_citations,
            }
        )
    )

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET
    ((digest, _),) = named(store, NativeRun).items()
    engine.set_budget(store, Budget.model_validate({**BUDGET, "ivl_rounds": 3}))

    audit = run_engine(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert fake.native_runs == [NATIVE]
    assert list(named(store, NativeRun)) == [digest]
    assert store.get(store.head().report, Report).native == digest


def test_a_blocked_behavioural_obligation_whose_other_check_was_refused_holds_for_its_checker(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # Every open obligation is blocked on the missing z3 checker; the trace that also tests the rejection is refused.
    z3_for_rejection = {**Z3, "id": "reject-z3", "obligations": [REJECTS]}
    z3_for_backlog = {**Z3, "id": "backlog-z3", "obligations": [BACKLOG]}
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(_reject_only(), z3_for_rejection, z3_for_backlog, Z3)],
                "checks.qualify": _verdicts(
                    {"id": "queue-reject", "verdict": "revise", "notes": "again"}
                ),
            }
        )
    )

    audit = drive(store, backend, FakeRunner(missing=("z3",)))

    assert len(backend.tasks("checks.propose")) == 1
    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.OPEN_SETTINGS


def _order_obligation(id_, claim_ids, cornerstone):
    return make_obligation(id=id_, claim_ids=claim_ids, cornerstone=cornerstone, depends=[])


def test_a_round_takes_cornerstones_then_the_most_dependent_claims_then_the_fewest_attempts():
    claims = [
        make_claim(id="c1"),
        make_claim(id="c2", depends_on=["c1"]),  # c2 rests on c1, so c1 has a dependent
        make_claim(id="c3"),
    ]
    attempts = {"busy": 3, "fresh": 0, "dependent": 0, "cornerstone": 5}
    obligations = {
        "busy": _order_obligation("busy", ["c3"], False),
        "dependent": _order_obligation("dependent", ["c1"], False),
        "fresh": _order_obligation("fresh", ["c3"], False),
        "cornerstone": _order_obligation("cornerstone", ["c3"], True),
    }
    ledger = SimpleNamespace(proposals=lambda digest: [None] * attempts[digest])
    fas_order = ["busy", "dependent", "cornerstone", "fresh"]

    batch = sorted(
        fas_order,
        key=lambda digest: ivl._order(ledger, claims, digest, obligations[digest]),
    )

    assert batch == ["cornerstone", "dependent", "fresh", "busy"]


DEPENDED_DRAFT = {
    **DRAFT,
    "claims": [
        *DRAFT["claims"],
        {
            "id": "c4",
            "text": "The queue's capacity bound holds after every entry.",
            "kind": "observation",
            "sources": [{"path": QUEUE_PATH, "lines": [6, 8], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
            "dependsOn": ["c3"],
        },
    ],
    "coverage": [{"path": QUEUE_PATH, "claimIds": ["c1", "c2", "c3", "c4"]}],
}
DEPENDED_FAS = {
    "obligations": [
        {
            **FAS["obligations"][0],
            "cornerstone": False,
        },  # rejects-when-full, on c1, not a cornerstone
        {**FAS["obligations"][1], "cornerstone": True},  # backlog-preserved, a cornerstone
        {**FAS["obligations"][2], "cornerstone": False},  # bound, on c3, which c4 depends on
        {
            "id": "queue.capacity-holds",
            "statement": "The queue's capacity bound holds after every entry.",
            "claimIds": ["c4"],
            "evidence": "behavioral",
            "cornerstone": False,
        },
    ]
}


def test_a_round_smaller_than_the_open_obligations_takes_the_ranked_first(
    repo, tmp_path, monkeypatch
):
    monkeypatch.setattr(ivl, "MAX_BATCH", 1)
    monkeypatch.setattr(ivl, "MAX_OVERLAP", 2)
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "cas.draft": DEPENDED_DRAFT,
                "fas.derive": DEPENDED_FAS,
                "checks.propose": proposal(),
            }
        )
    )

    drive(store, backend, FakeRunner())

    first, second = [call.prompt for call in backend.tasks("checks.propose")[:2]]
    # The cornerstone comes first, then the obligation whose claim the other claim depends on; the rest wait a round.
    assert "queue.backlog-preserved@1" in first and "queue.bound@1" in second
    assert "queue.rejects-when-full@1" not in first + second
    assert "queue.capacity-holds@1" not in first + second


def journal_calls(store):
    """The settled model calls the journal holds, as their notes."""
    return [json.loads(event.note) for event in store.events() if event.kind == "agent.call"]


def test_a_call_is_split_evenly_across_the_obligations_it_names_and_a_rejected_finding_still_costs(
    repo, tmp_path
):
    root, revision = repo
    # The rejected finding leaves REJECTS open, so the first round budget holds the audit before the loop can end.
    store = new_store(
        tmp_path, root, revision, budget={**BUDGET, "dollars": 100.0, "ivl_rounds": 1}
    )
    fake = FakeRunner(defects={"d": DROPPED})
    backend = Answering(
        script(
            **{
                "checks.propose": [worked_round(), worked_round(), worked_round()],
                "findings.propose": _rejecting_citations,
            }
        ),
        cost_per_call=1.0,
    )

    audit = drive(store, backend, fake)
    assert audit.status is AuditStatus.HELD and audit.hold_action is HoldAction.RAISE_BUDGET

    engine.set_budget(store, Budget.model_validate({**BUDGET, "dollars": 100.0, "ivl_rounds": 3}))
    audit = run_engine(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW

    fas = store.get(store.head().fas, FasVersion)
    digests = {ref_of(store.get(digest, Obligation)): digest for digest in fas.obligations}
    expected = {
        ref: [0.0, 0.0] for ref in digests
    }  # dollars and model calls, split as the report splits them
    for note in journal_calls(store):
        named = [digest for digest in note["obligations"] if digest in digests.values()]
        for ref, digest in digests.items():
            if digest in named:
                expected[ref][0] += note["cost"] / len(named)
                expected[ref][1] += 1 / len(named)
    rows_ = rows(store)
    for ref in digests:
        assert rows_[ref].cost.dollars == pytest.approx(expected[ref][0])
        assert rows_[ref].cost.model_calls == pytest.approx(expected[ref][1])
    assert [gap.ref for gap in gaps_of(store)] == [REJECTS]


def test_the_attributed_and_unattributed_cost_add_up_to_the_meter(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision, budget={**BUDGET, "dollars": 100.0})
    fake = FakeRunner(defects={"d": DROPPED}, errors_once={"queue-trace"})

    audit = drive(store, Answering(script(), cost_per_call=1.0), fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    report = store.get(store.head().report, Report)
    spent = engine.settled_spend(store, engine.read_meter(store))
    attributed = [row.cost for row in report.results]
    dollars = sum(cost.dollars for cost in attributed) + report.unattributed.dollars
    calls = sum(cost.model_calls for cost in attributed) + report.unattributed.model_calls
    runs = sum(cost.checker_runs for cost in attributed) + report.unattributed.checker_runs
    assert dollars == pytest.approx(spent, abs=0.01)
    assert dollars == pytest.approx(len(journal_calls(store)))
    assert calls == pytest.approx(len(journal_calls(store)))
    # An errored run and its rerun count too: every stored run is a checker run of some obligation.
    assert fake.trace_runs.count("queue-trace") == 3
    assert runs == pytest.approx(len(stored(store, RunRecord)))
    assert report.unattributed.dollars > 0  # SCL's calls name no obligation


def _execution(prefix, rejected):
    """One execution of the queue: fill A, B and C, reject D when rejected, then dequeue. The prefix keeps the two executions'
    step IDs apart."""
    steps = [_construct(f"{prefix}mk")]
    steps += [_call(f"{prefix}{x}", f"{prefix}mk", "enqueue", NONE, [], [x.upper()]) for x in "abc"]
    if rejected:
        steps.append(_call(f"{prefix}d", f"{prefix}mk", "enqueue", REJECTED, [], ["D"]))
    steps.append(_call(f"{prefix}deq1", f"{prefix}mk", "dequeue", _returns("A"), [BACKLOG]))
    return steps


def _tagged(steps, execution):
    return [{**step, "execution": execution} for step in steps]


def _relation(check_id="queue-relation", **body_changes):
    """A relation: a rejected entry leaves the queue's order as it was, so the first entry out is the same with or without it."""
    body = {
        "entry_point": "waiting_queue.WaitingQueue",
        "premise": "a rejected entry leaves the queued entries in order",
        "premise_sources": [{"path": QUEUE_PATH, "lines": [15, 16]}],
        "steps": [
            *_tagged(_execution("", rejected=False), "left"),
            *_tagged(_execution("r", rejected=True), "right"),
        ],
        "equal": [{"left": "deq1.o", "right": "rdeq1.o"}],
        **body_changes,
    }
    return {
        "id": check_id,
        "kind": "relation",
        "obligations": [BACKLOG],
        "coverage": "a rejected entry, then the first dequeue",
        "body": body,
    }


def test_a_relation_whose_pair_differs_is_a_corroborated_contradiction_with_both_executions_stored(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, _relation(), Z3, TIE)]}))
    fake = FakeRunner(defects={"rdeq1": _returns("X")})

    audit = drive(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[BACKLOG].result is ResultKind.BUG
    (bug,) = [
        f
        for f in stored(store, Finding)
        if f.state is FindingState.CORROBORATED and f.obligation == BACKLOG
    ]
    assert bug.verdict is Verdict.CONTRADICTS and bug.reproduction is not None
    (check,) = [c for c in stored(store, Check) if c.kind is CheckKind.RELATION]
    assert len(check.body.left) == 5 and len(check.body.right) == 6
    # The run and its reproduction are two records, since each run's seconds differ.
    relation_runs = [r for r in stored(store, RunRecord) if r.pairs]
    assert relation_runs and all(r.outcome is RunOutcome.FAILED for r in relation_runs)
    run = relation_runs[0]
    assert {item.observation for item in run.observations} >= {"deq1.o", "rdeq1.o"}
    assert [(pair.left, pair.right) for pair in run.pairs] == [("deq1.o", "rdeq1.o")]
    # The stored run replays with the existing replay path and shows the same difference.
    replayed, reason = ivl.replay(fake.as_runner(), audit, run, check)
    assert reason is None and replayed is not None and replayed.outcome is RunOutcome.FAILED


def test_a_relation_whose_pair_agrees_settles_its_obligation_like_a_trace(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, _relation(), Z3, TIE)]}))

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED
    assert "a rejected entry, then the first dequeue" in rows(store)[BACKLOG].concrete_coverage
    assert not gaps_of(store)
    assert backend.tasks("findings.corroborate") == []


def test_a_relation_whose_premise_a_reviewer_does_not_confirm_is_neither_stored_nor_run(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(
        script(
            **{
                "checks.propose": [proposal(WORKED, _relation(), Z3, TIE)],
                "checks.qualify": qualify_all(premiseFollows=False),
            }
        )
    )
    fake = FakeRunner()

    drive(store, backend, fake)

    assert not [check for check in stored(store, Check) if check.kind is CheckKind.RELATION]
    assert "queue-relation" not in fake.trace_runs
    assert any("not true: premise_follows" in entry.notes for entry in stored(store, Proposal))


def test_a_relation_that_meets_the_structural_rules_passes_them():
    body = ivl._body(ivl.CheckOut.model_validate(_relation()))
    assert (
        ivl._relation_problem(body, [BACKLOG], {"waiting_queue"}, {(QUEUE_PATH, (15, 16))}) is None
    )


@pytest.mark.parametrize(
    "changes, reason",
    [
        ({"steps": _execution("", rejected=False)}, "names neither execution"),
        ({"equal": [{"left": "deq1.o", "right": "nope.o"}]}, "does not name a call observation"),
        ({"equal": [{"left": "mk.o", "right": "rdeq1.o"}]}, "does not name a call observation"),
        (
            {
                "steps": [
                    *_tagged([_construct("mk", [BACKLOG]), *_execution("", False)[1:]], "left"),
                    *_tagged(_execution("r", rejected=True), "right"),
                ]
            },
            "construct step mk of a relation tests no obligation",
        ),
        ({"premise": "  "}, "premise is blank"),
        ({"premise_sources": []}, "at least 1 item"),
    ],
)
def test_a_relation_with_a_structural_fault_is_refused_before_any_run(changes, reason):
    with pytest.raises(ValueError, match=reason):
        ivl._body(ivl.CheckOut.model_validate(_relation(**changes)))


# The queue is filled by one repeated setup step, which the worked example's rejection needs; the spare is not needed.
FILLED = _trace(
    "queue-filled",
    [REJECTS],
    [
        _construct("mk"),
        _construct("spare"),
        {**_call("fill", "mk", "enqueue", NONE, [], ["A"]), "repeat": 300},
        _call("d", "mk", "enqueue", REJECTED, [REJECTS], ["D"]),
    ],
    "fill 300, reject one",
    [{"d": DROPPED}],
)


class NeedsTheFill(FakeRunner):
    """The drop shows only once the queue was filled, so the repeated step is part of the smallest reproduction."""

    def run_trace(self, repo, revision, image, check, *, timeout):
        filled = any(getattr(step, "repeat", 1) == 300 for step in check.body.steps)
        self.defects = {"d": DROPPED} if filled else {}
        return super().run_trace(repo, revision, image, check, timeout=timeout)


def test_a_repeated_setup_step_is_stored_shown_to_reviewers_and_reduced_as_one_step(repo, tmp_path):
    backend = Answering(script(**{"checks.propose": [proposal(FILLED, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, NeedsTheFill(), backend)

    assert rows(store)[REJECTS].result is ResultKind.BUG
    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    _, reduced = _reduced_check(store, finding)
    assert [step.id for step in reduced.body.steps] == ["mk", "fill", "d"]
    assert reduced.body.steps[1].repeat == 300
    (shown,) = material(backend.tasks("findings.corroborate")[0].prompt)["artifact"]["runs"][:1]
    assert [row.get("repeat") for row in shown["observations"]] == [None, None, 300, None]


@pytest.mark.parametrize(
    "index, change, reason",
    [
        (0, {"repeat": 2}, "a construct step may not repeat"),
        (2, {"repeat": 0}, "greater than or equal to 1"),
        (3, {"repeat": 2}, "a step that tests an obligation may not repeat"),
    ],
)
def test_only_a_setup_call_may_repeat(index, change, reason):
    steps = [dict(step) for step in FILLED["body"]["steps"]]
    steps[index] = {**steps[index], **change}
    body = {**FILLED["body"], "steps": steps}
    with pytest.raises(ValueError, match=reason):
        ivl._trace_body(ivl.BodyOut.model_validate(body))


def test_a_trace_that_runs_too_many_calls_is_refused_before_it_runs():
    steps = [dict(step) for step in FILLED["body"]["steps"]]
    steps[2] = {**steps[2], "repeat": trace_harness.MAX_CALLS}
    body = ivl._trace_body(ivl.BodyOut.model_validate({**FILLED["body"], "steps": steps}))

    assert ivl._trace_problem(body, [REJECTS], {"waiting_queue"}) == (
        "the trace runs more than 10000 calls"
    )


BUILT = _construct("mk")["expect"]["outcome"]  # what a construct that succeeds returns


def _shown(text):
    """A returned object as the harness summarises it."""
    return {"kind": "returns", "value": {"repr": text, "type": "Queue"}}


BAD_CAPACITY = {"kind": "raises", "exception": "ValueError"}
# An obligation about construction: the constructor must refuse a list. The two spare constructs are setup it does not need.
REFUSES = _trace(
    "queue-refuses",
    [REJECTS],
    [
        _construct("spare1"),
        _construct("spare2"),
        {
            **_step("bad", "construct", BAD_CAPACITY, [REJECTS]),
            "target": "waiting_queue.WaitingQueue",
            "args": ["[]"],
        },
    ],
    "one refused capacity",
    [{"bad": BUILT}],
)


@pytest.mark.parametrize(
    "seen",
    [
        {"kind": "returns", "value": json.loads(BUILT["value"])},
        {"kind": "raises", "exception": "TypeError"},
    ],
    ids=["accepts what it must refuse", "raises the wrong class"],
)
def test_a_constructor_that_does_not_refuse_as_required_is_a_bug(repo, tmp_path, seen):
    backend = Answering(script(**{"checks.propose": [proposal(REFUSES, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, FakeRunner(defects={"bad": seen}), backend)

    assert rows(store)[REJECTS].result is ResultKind.BUG
    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    _, reduced = _reduced_check(store, finding)
    assert [step.id for step in reduced.body.steps] == ["bad"]


def test_a_constructor_that_refuses_as_required_establishes_its_obligation(repo, tmp_path):
    backend = Answering(script(**{"checks.propose": [proposal(REFUSES, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, FakeRunner(), backend)

    assert rows(store)[REJECTS].result is ResultKind.ESTABLISHED


class ChangingRepr(FakeRunner):
    """A step that accepts what it must refuse and returns an object that describes itself differently in every run."""

    def __init__(self, step):
        super().__init__()
        self.step = step

    def run_trace(self, repo, revision, image, check, *, timeout):
        self.defects = {self.step: _shown(f"Queue {len(self.trace_runs)}")}
        return super().run_trace(repo, revision, image, check, timeout=timeout)


def test_a_constructor_bug_is_reproduced_although_the_object_describes_itself_differently(
    repo, tmp_path
):
    backend = Answering(script(**{"checks.propose": [proposal(REFUSES, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, ChangingRepr("bad"), backend)

    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_a_call_that_returns_an_object_where_it_must_raise_is_a_bug(repo, tmp_path):
    backend = Answering(script(**{"checks.propose": [proposal(SHORT, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, ChangingRepr("d"), backend)

    assert rows(store)[REJECTS].result is ResultKind.BUG


ACCEPTS = _trace(
    "queue-accepts", [REJECTS], [_construct("ok", [REJECTS])], "one construct", [{"ok": REJECTED}]
)


def test_a_result_that_rests_only_on_a_constructed_object_says_so_as_a_limit(repo, tmp_path):
    backend = Answering(script(**{"checks.propose": [proposal(ACCEPTS, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, FakeRunner(), backend)

    results = rows(store)
    assert results[REJECTS].result is ResultKind.ESTABLISHED
    assert CONSTRUCTED in results[REJECTS].limits
    assert CONSTRUCTED not in results[BACKLOG].limits and CONSTRUCTED not in results[BOUND].limits


def test_a_constructed_object_described_differently_is_a_gap_and_never_a_bug(repo, tmp_path):
    check = proposal(ACCEPTS, BACKLOG_CHECK, Z3, TIE)
    backend = Answering(script(**{"checks.propose": [check, proposal(ACCEPTS)]}))
    store, _ = _short_drive(repo, tmp_path, FakeRunner(defects={"ok": _shown("other")}), backend)

    assert rows(store)[REJECTS].result is ResultKind.GAP
    # The Generator proposes the contradiction, and the engine refuses it before any reviewer.
    made = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    assert made and all(f.state is FindingState.REJECTED for f in made)
    (gap,) = [gap for gap in gaps_of(store) if gap.ref == REJECTS]
    assert "its own test settled nothing: step ok did not match" in gap.reason


def test_a_known_bad_control_must_first_differ_at_the_construct_step_it_tests():
    body = ivl._body(ivl.CheckOut.model_validate(REFUSES))
    steps = REFUSES["body"]["steps"]

    def judged(bad):
        out = {"known_good": [_sequence(steps)], "known_bad": [_sequence(steps, bad)]}
        controls = ivl._controls(ivl.ControlsOut.model_validate(out))
        return execute.controls_ok(body, controls, [REJECTS])

    assert judged({"bad": BUILT}) == (True, [])
    ok, reasons = judged({"spare1": BAD_CAPACITY, "bad": BUILT})
    assert not ok and "no known-bad sequence first differs" in reasons[0]


@pytest.mark.parametrize(
    "expected, observed, sha256, contradicts",
    [
        # Only the guessed description of the object differs: nothing about construction is contradicted.
        (_shown("Queue()"), _shown("<Queue object>"), None, False),
        (_shown("Queue()"), {"kind": "raises", "exception": "TypeError"}, None, True),
        # A function's JSON value has a digest, so a wrong one is a real mismatch.
        ({"kind": "returns", "value": 1}, {"kind": "returns", "value": 2}, "d" * 64, True),
    ],
)
def test_a_tested_construct_contradicts_on_a_raise_or_a_json_value_never_on_a_summary(
    expected, observed, sha256, contradicts
):
    check = make_check(
        obligations=[REJECTS],
        body={
            "entry_point": "waiting_queue.WaitingQueue",
            "steps": [
                {
                    "op": "construct",
                    "id": "s1",
                    "target": "waiting_queue.WaitingQueue",
                    "args": [3],
                    "expect": {
                        "observation": "s1.o",
                        "obligations": [REJECTS],
                        "outcome": expected,
                    },
                }
            ],
        },
    )
    seen = {
        "step": "s1",
        "observation": "s1.o",
        "expected": expected,
        "observed": observed,
        "sha256": sha256,
        "matched": False,
    }
    run = make_run(observations=[seen], unattempted=[], outcome="failed")

    assert bool(unmatched(run, check, REJECTS)) is contradicts
    assert not passes(run, check, REJECTS)
    assert starting_failure(run, check, REJECTS) == (None if contradicts else "s1")


def test_a_trace_that_tests_the_obligation_only_by_constructing_ties_no_model(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    steps = [_construct("mk", [BOUND]), _call("e", "mk", "enqueue", NONE, [], ["A"])]
    built = _trace("bound-trace", [BOUND], steps, "construct, enqueue", [{"mk": REJECTED}])
    round_ = proposal(WORKED, BACKLOG_CHECK, Z3, built)

    drive(store, Answering(script(**{"checks.propose": [round_]})), FakeRunner())

    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP


def test_a_relation_between_the_same_calls_written_out_and_repeated_is_refused():
    def execution(prefix, fills):
        mk = f"{prefix}mk"
        spare = _construct(f"{prefix}spare")
        last = _call(f"{prefix}deq1", mk, "dequeue", _returns("A"), [BACKLOG])
        return [_construct(mk), *fills(prefix, mk), spare, last]

    def repeated(times):
        return lambda prefix, mk: [
            {**_call(f"{prefix}fill", mk, "enqueue", NONE, [], ["A"]), "repeat": times}
        ]

    def written(prefix, mk):
        return [_call(f"{prefix}{n}", mk, "enqueue", NONE, [], ["A"]) for n in "xy"]

    def relation(times):
        left = _tagged(execution("", written), "left")
        right = _tagged(execution("r", repeated(times)), "right")
        return ivl.CheckOut.model_validate(_relation(steps=[*left, *right]))

    with pytest.raises(ValueError, match="these are identical"):
        ivl._body(relation(2))
    assert ivl._body(relation(3)).right[1].repeat == 3
    # Counted, never written out: the cap on calls refuses this one later.
    huge = ivl._body(relation(10**12))
    problem = ivl._relation_problem(huge, [BACKLOG], {"waiting_queue"}, {(QUEUE_PATH, (15, 16))})
    assert problem == "the trace runs more than 10000 calls"


def test_a_relation_between_a_loop_and_the_same_calls_written_out_or_repeated_is_refused():
    def execution(prefix, fills):
        mk = f"{prefix}mk"
        last = _call(f"{prefix}deq1", mk, "dequeue", _returns(0), [BACKLOG])
        return [_construct(mk), *fills(prefix, mk), last]

    def looped(times, arg):
        def fills(prefix, mk):
            loop = {
                **_step(f"{prefix}l", "loop", NONE, [], args=[json.dumps(f"{prefix}e")]),
                "repeat": times,
            }
            return [loop, _call(f"{prefix}e", mk, "enqueue", NONE, [], [arg])]

        return fills

    def relation(left, right):
        steps = [*_tagged(execution("", left), "left"), *_tagged(execution("r", right), "right")]
        return ivl.CheckOut.model_validate(_relation(steps=steps))

    def written(*args):
        return lambda prefix, mk: [
            _call(f"{prefix}{n}", mk, "enqueue", NONE, [], [a]) for n, a in enumerate(args)
        ]

    def repeated(prefix, mk):
        return [{**_call(f"{prefix}f", mk, "enqueue", NONE, [], ["A"]), "repeat": 2}]

    for same in [
        (written("A", "A"), looped(2, "A")),
        (repeated, looped(2, "A")),
        (written(3, 4), looped(2, {"$i": 3})),
    ]:
        with pytest.raises(ValueError, match="these are identical"):
            ivl._body(relation(*same))
    assert isinstance(ivl._body(relation(written(3, 5), looped(2, {"$i": 3}))).right[1], Loop)
    # Over the call cap, an execution's loops are never expanded: the cap refuses it later.
    huge = ivl._body(relation(written("A"), looped(10**12, "A")))
    assert ivl._relation_problem(huge, [BACKLOG], {"waiting_queue"}, {(QUEUE_PATH, (15, 16))})
    many = [step for n in range(3) for step in looped(4000, {"$i": n})(f"r{n}", "rmk")]
    huge = ivl._body(relation(written("A"), lambda prefix, mk: many))
    problem = ivl._relation_problem(huge, [BACKLOG], {"waiting_queue"}, {(QUEUE_PATH, (15, 16))})
    assert problem == "the trace runs more than 10000 calls"


def test_a_trace_step_that_names_an_execution_is_refused():
    steps = [{**WORKED_STEPS[0], "execution": "left"}, *WORKED_STEPS[1:]]
    with pytest.raises(ValueError, match="names an execution"):
        ivl._body(
            ivl.CheckOut.model_validate({**WORKED, "body": {**WORKED["body"], "steps": steps}})
        )


def test_a_relation_premise_must_cite_a_source_of_its_obligations_claims():
    row = ivl.CheckOut.model_validate(
        _relation(premise_sources=[{"path": QUEUE_PATH, "lines": [1, 2]}])
    )
    problem = ivl._relation_problem(
        ivl._body(row), [BACKLOG], {"waiting_queue"}, {(QUEUE_PATH, (15, 16))}
    )
    assert problem is not None and "is not a source of the obligations' claims" in problem


def test_a_relation_whose_execution_errors_is_an_error_run_and_no_finding_rests_on_it(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, _relation(), Z3, TIE)]}))

    drive(store, backend, FakeRunner(errors=("queue-relation",)))

    relation_runs = [run for run in stored(store, RunRecord) if run.pairs]
    assert relation_runs and all(run.outcome is RunOutcome.ERROR for run in relation_runs)
    assert rows(store)[BACKLOG].result is ResultKind.ESTABLISHED  # the trace that passes it stands
    for finding in stored(store, Finding):
        if finding.obligation == BACKLOG and finding.state is FindingState.CORROBORATED:
            assert not any(store.get(digest, RunRecord).pairs for digest in finding.runs)


def _raised(name):
    return {"kind": "raises", "exception": name}


def _relation_runs(store):
    return [run for run in stored(store, RunRecord) if run.pairs]


def _drive_relation(repo, tmp_path, defects):
    """Drive the relation check with its trace unseeded, so only the relation's own paired calls carry the defects."""
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, _relation(), Z3, TIE)]}))
    drive(store, backend, FakeRunner(defects=defects, clean=("queue-trace",)))
    return store


def test_a_relation_whose_paired_calls_both_raise_is_an_error_not_a_pass(repo, tmp_path):
    store = _drive_relation(
        repo, tmp_path, {"deq1": _raised("AttributeError"), "rdeq1": _raised("AttributeError")}
    )

    assert _relation_runs(store) and all(
        run.outcome is RunOutcome.ERROR for run in _relation_runs(store)
    )


def test_a_relation_whose_paired_call_raises_on_one_side_is_an_error_not_a_failure(repo, tmp_path):
    store = _drive_relation(repo, tmp_path, {"rdeq1": _raised("AttributeError")})

    assert _relation_runs(store) and all(
        run.outcome is RunOutcome.ERROR for run in _relation_runs(store)
    )


def test_a_relation_whose_paired_values_are_both_null_is_an_error_not_a_pass(repo, tmp_path):
    null = {"kind": "returns", "value": None}
    store = _drive_relation(repo, tmp_path, {"deq1": null, "rdeq1": null})

    assert _relation_runs(store) and all(
        run.outcome is RunOutcome.ERROR for run in _relation_runs(store)
    )


def test_two_executions_that_differ_only_in_their_step_names_are_refused():
    with pytest.raises(ValueError, match="compares two different executions"):
        ivl._body(
            ivl.CheckOut.model_validate(
                _relation(
                    steps=[
                        *_tagged(_execution("", rejected=False), "left"),
                        *_tagged(_execution("", rejected=False), "right"),
                    ]
                )
            )
        )


def test_an_errored_relation_run_shows_no_agreement_or_mismatch_and_reproduces_nothing():
    check = Check(
        id="queue-relation",
        kind=CheckKind.RELATION,
        obligations=[BACKLOG],
        body=ivl._body(ivl.CheckOut.model_validate(_relation())),
        depends=["d" * 64],
    )

    def pair_run(outcome):
        observations = [
            {
                "step": step,
                "observation": f"{step}.o",
                "expected": {"kind": "returns", "value": "A"},
                "observed": {"kind": "returns", "value": value},
                "sha256": trace_harness.digest(value),
                "matched": matched,
            }
            for step, value, matched in (("deq1", "A", True), ("rdeq1", "X", False))
        ]
        return make_run(
            check="d" * 64,
            outcome=outcome,
            observations=observations,
            unattempted=[],
            pairs=[{"left": "deq1.o", "right": "rdeq1.o"}],
        )

    failed, errored = pair_run("failed"), pair_run("error")

    assert standing(failed, check)
    assert standing(errored, check) == set()
    assert agreeing(errored, check) == set()
    assert unmatched(errored, check, BACKLOG) == frozenset()
    assert not ivl._reproduces(failed, check, errored, BACKLOG)


def test_a_refuted_proof_contradiction_is_a_model_result_and_gets_no_guidance(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)

    def propose(material):
        if material["artifact"]["obligation"]["ref"] != BOUND:
            return finding_for(material)
        runs = material["artifact"]["runs"]
        refuted = next(run for run in runs if run["proof"] and run["proof"]["status"] == "refuted")
        passing = next(run for run in runs if run["kind"] == "trace" and run["outcome"] == "passed")
        return {
            "verdict": "contradicts",
            "runs": [refuted["digest"], passing["digest"]],
            "cited": [],
            "statement": "The bound is refuted.",
        }

    backend = Answering(script(**{"checks.propose": [worked_round()], "findings.propose": propose}))
    audit = drive(store, backend, FakeRunner(z3="refuted"))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[BOUND].result is ResultKind.MODEL_RESULT_WITH_GAP
    assert [
        finding
        for finding in stored(store, Finding)
        if finding.obligation == BOUND and finding.state is FindingState.CORROBORATED
    ]
    assert backend.tasks("guidance.propose") == []
    assert stored(store, Guidance) == []


class CancelledWhileGuiding(Answering):
    """The user cancels while a guidance call is in flight: that call fails, and the cancel holds every later step."""

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        if task == "guidance.propose":
            self.cancel_all()
        return super().send(role, task, system, prompt, schema, timeout_seconds)


def test_a_cancel_during_a_guidance_call_holds_the_audit_and_builds_no_report(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = CancelledWhileGuiding(script())

    audit = drive(
        store,
        backend,
        FakeRunner(defects={"d": DROPPED}),
        cancelled=lambda: "Cancelled by the user" if backend.cancelled else None,
    )

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == "Cancelled by the user"
    assert store.head().report is None


def test_the_export_lists_the_compared_pairs_of_a_relation_run(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, _relation(), Z3, TIE)]}))
    drive(store, backend, FakeRunner(defects={"rdeq1": _returns("X")}))
    digest = store.head().report

    page = export.page(store, store.get(digest, Report), digest)

    assert "Compared pairs" in page and "differs" in page


def test_a_relation_run_is_sent_with_its_pairs_and_only_its_setup_steps_expected_outcomes(
    repo, tmp_path
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"checks.propose": [proposal(WORKED, _relation(), Z3, TIE)]}))
    drive(store, backend, FakeRunner(defects={"rdeq1": _returns("X")}))
    run = next(run for run in _relation_runs(store) if run.outcome is RunOutcome.FAILED)

    wire = ivl._run_wire("d" * 64, run, store.get(run.check, Check), BACKLOG)

    paired = {name for pair in run.pairs for name in (pair.left, pair.right)}
    sent = {item["observation_id"]: "expected" in item for item in wire["observations"]}
    assert sent == {name: name not in paired for name in sent} and not all(sent.values())
    assert wire["pairs"] == [{"left": "deq1.o", "right": "rdeq1.o", "same": False}]


def test_a_supported_bug_gets_one_guidance_naming_its_requirement_and_smallest_reproduction(
    repo, tmp_path
):
    store, backend = _short_drive(repo, tmp_path, FakeRunner(defects={"d": DROPPED}))

    row = rows(store)[REJECTS]
    (guidance_digest,) = row.guidance
    guidance = store.get(guidance_digest, Guidance)
    finding = store.get(guidance.finding, Finding)
    assert finding.verdict is Verdict.CONTRADICTS and finding.state is FindingState.CORROBORATED
    assert ref_of(store.get(guidance.obligation, Obligation)) == REJECTS
    assert guidance.witness == finding.reduced
    assert (
        guidance.proposal == "Raise QueueFull when the queue is full, rather than returning None."
    )
    assert guidance_digest in store.get(store.head().report, Report).depends
    (call,) = backend.tasks("guidance.propose")
    assert REJECTS in call.prompt and guidance.witness in call.prompt
    assert finding.statement not in call.prompt


def test_the_export_shows_the_fix_as_a_proposal_under_its_finding(repo, tmp_path):
    store, _ = _short_drive(repo, tmp_path, FakeRunner(defects={"d": DROPPED}))
    state = store.path.parent.parent
    digest = store.head().report
    report = store.get(digest, Report)
    (guidance_digest,) = rows(store)[REJECTS].guidance
    guidance = store.get(guidance_digest, Guidance)

    page = export.page(store, report, digest)
    assert "Proposed fix (not applied)" in page
    assert "requirement queue.rejects-when-full@1" in page
    assert guidance.witness in page and guidance.proposal in page
    export.write(state, store, store.get(store.head().audit, Audit).id, report, digest)
    audit_id = store.get(store.head().audit, Audit).id
    document = json.loads((state / "reports" / audit_id / "report.json").read_text())
    assert guidance_digest in document["records"]


def test_a_supports_finding_gets_no_guidance(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script())

    audit = drive(store, backend, FakeRunner())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert stored(store, Guidance) == []
    assert backend.tasks("guidance.propose") == []


def test_a_rejected_finding_gets_no_guidance(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    # Only the first review rejects: the rest of the run reaches the draft report, which the guidance step runs before.
    reject = iter([{"verdict": "rejected", "notes": "the witness is the test's own doing"}])
    backend = Answering(
        script(
            **{
                "findings.corroborate": lambda material: next(reject, corroborate(material)),
                "checks.propose": lambda material: worked_round(),
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert any(f.state is FindingState.REJECTED for f in stored(store, Finding))
    assert stored(store, Guidance) == []
    assert backend.tasks("guidance.propose") == []


@pytest.mark.parametrize(
    "answer",
    [
        lambda material: {**proposed_fix(material), "proposal": "   "},
        lambda material: {**proposed_fix(material), "proposal": "x" * (ivl.PROPOSAL_CHARS + 1)},
        lambda material: {**proposed_fix(material), "obligation": BOUND},
        lambda material: {**proposed_fix(material), "witness": "a" * 64},
        lambda material: {"proposal": "Raise QueueFull."},
        [AgentStop("the model call failed")],
    ],
    ids=["blank", "too-long", "other-requirement", "other-run", "missing-fields", "failed-call"],
)
def test_a_guidance_answer_that_is_blank_invalid_or_failed_stores_nothing_and_the_report_builds(
    repo, tmp_path, answer
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Answering(script(**{"guidance.propose": answer}))

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert stored(store, Guidance) == []
    row = rows(store)[REJECTS]
    assert row.result is ResultKind.BUG and row.guidance == []
    assert len(backend.tasks("guidance.propose")) == 1


class Unaffordable(Answering):
    """A guidance call whose reservation the dollar budget cannot cover: the budget stop the call makes."""

    def reservation(self, task, system, prompt, schema):
        return 1000.0 if "witness" in schema["properties"] else 0.0


def test_a_budget_stop_while_writing_guidance_skips_it_and_the_report_still_builds(repo, tmp_path):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    backend = Unaffordable(script())

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert backend.tasks("guidance.propose") == []
    assert stored(store, Guidance) == []
    assert rows(store)[REJECTS].result is ResultKind.BUG


def test_the_guidance_call_costs_its_obligation_and_nothing_else(repo, tmp_path, monkeypatch):
    root, revision = repo

    def priced(name, *, guided):
        folder = tmp_path / name
        folder.mkdir()
        store = new_store(folder, root, revision, budget={**BUDGET, "dollars": 100.0})
        if not guided:
            monkeypatch.setattr(ivl, "_guide", lambda ctx, ledger, obligations: None)
        drive(store, Answering(script(), cost_per_call=0.25), FakeRunner(defects={"d": DROPPED}))
        return store

    guided = priced("guided", guided=True)
    plain = priced("plain", guided=False)

    (guidance_digest,) = rows(guided)[REJECTS].guidance
    (call,) = [
        event
        for event in guided.events()
        if event.kind == "agent.call" and "guidance.propose" in event.note
    ]
    assert json.loads(call.note)["obligations"] == [
        guided.get(guidance_digest, Guidance).obligation
    ]
    before, after = rows(plain)[REJECTS].cost, rows(guided)[REJECTS].cost
    assert after.model_calls == before.model_calls + 1
    assert after.dollars == pytest.approx(before.dollars + 0.25)
    guided_rest = guided.get(guided.head().report, Report).unattributed
    plain_rest = plain.get(plain.head().report, Report).unattributed
    assert (guided_rest.model_calls, guided_rest.dollars) == (
        plain_rest.model_calls,
        plain_rest.dollars,
    )


def test_a_stale_finding_makes_its_guidance_stale(repo, tmp_path):
    store, _ = _short_drive(repo, tmp_path, FakeRunner(defects={"d": DROPPED}))
    (guidance_digest,) = rows(store)[REJECTS].guidance
    finding_digest = store.get(guidance_digest, Guidance).finding

    store.mark_stale(finding_digest)

    assert guidance_digest in store.stale()


def test_a_resumed_audit_replays_the_stored_guidance_answer_instead_of_calling_again(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_store(tmp_path, root, revision)
    fake = FakeRunner(defects={"d": DROPPED})
    backend = Answering(script())
    real_build = ivl.report.build_draft

    def interrupted(ctx):
        raise RuntimeError("the draft could not be stored")

    monkeypatch.setattr(ivl.report, "build_draft", interrupted)
    held = drive(store, backend, fake)
    assert held.status is AuditStatus.HELD
    assert len(stored(store, Guidance)) == 1

    monkeypatch.setattr(ivl.report, "build_draft", real_build)
    audit = run_engine(store, backend, fake)

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("guidance.propose")) == 1
    assert len(rows(store)[REJECTS].guidance) == 1


def test_an_assignment_step_is_accepted_by_the_trace_problem():
    steps = [dict(step) for step in FILLED["body"]["steps"]]
    steps[3] = {**steps[3], "method": "__setattr__", "args": ['"capacity"', "2"]}
    body = ivl._trace_body(ivl.BodyOut.model_validate({**FILLED["body"], "steps": steps}))

    assert ivl._trace_problem(body, [REJECTS], {"waiting_queue"}) is None


@pytest.mark.parametrize(
    ("method", "args", "reason"),
    [
        ("__setattr__", ['"capacity"'], "step d: __setattr__ takes 2 arguments"),
        ("__setattr__", ['"_items"', "1"], "step d: __setattr__ needs a public attribute name"),
        ("__delattr__", ["3"], "step d: __delattr__ needs a public attribute name"),
    ],
)
def test_an_operation_step_with_the_wrong_arguments_is_refused_before_it_runs(method, args, reason):
    steps = [dict(step) for step in FILLED["body"]["steps"]]
    steps[3] = {**steps[3], "method": method, "args": args}
    body = ivl._trace_body(ivl.BodyOut.model_validate({**FILLED["body"], "steps": steps}))

    assert ivl._trace_problem(body, [REJECTS], {"waiting_queue"}) == reason


def test_refs_to_differently_named_constructs_are_the_same_call_in_a_relation():
    def execution(prefix, other):
        mk, spare = f"{prefix}mk", f"{prefix}spare"
        put = _call(f"{prefix}put", mk, "enqueue", NONE, [], [{"$ref": f"{prefix}{other}"}])
        last = _call(f"{prefix}deq1", mk, "dequeue", _returns("A"), [BACKLOG])
        return [_construct(mk), _construct(spare), put, last]

    def relation(other):
        left = _tagged(execution("", "spare"), "left")
        right = _tagged(execution("r", other), "right")
        return ivl.CheckOut.model_validate(_relation(steps=[*left, *right]))

    with pytest.raises(ValueError, match="these are identical"):
        ivl._body(relation("spare"))
    assert ivl._body(relation("mk")).right[2].args == [{"$ref": "rmk"}]
    # Each execution runs in fresh state, so a ref never reaches the other side's objects.
    left = _tagged(execution("", "spare"), "left")
    right = _tagged(execution("r", "spare"), "right")
    right[2] = {**right[2], "args": [json.dumps({"$ref": "spare"})]}
    with pytest.raises(ValueError, match="which no earlier construct step built"):
        ivl._body(ivl.CheckOut.model_validate(_relation(steps=[*left, *right])))


@pytest.mark.parametrize(
    ("arg", "reason"),
    [
        ({"$ref": "d"}, "which no earlier construct step built"),
        ({"$ref": "fill"}, "which no earlier construct step built"),
        ({"$ref": "nowhere"}, "which no earlier construct step built"),
        ({"$ref": None}, "which no earlier construct step built"),
        ([{"$ref": "mk"}], "each is a whole value only"),
    ],
)
def test_a_ref_to_anything_but_an_earlier_construct_is_refused_by_the_engine(arg, reason):
    steps = [dict(step) for step in FILLED["body"]["steps"]]
    steps[3] = {**steps[3], "args": [json.dumps(arg)]}
    with pytest.raises(ValueError, match=reason):
        ivl._trace_body(ivl.BodyOut.model_validate({**FILLED["body"], "steps": steps}))


PASSES_SPARE = _trace(
    "queue-passes-spare",
    [REJECTS],
    [
        _construct("mk"),
        _construct("spare"),
        _construct("unused"),
        {**_call("fill", "mk", "enqueue", NONE, [], ["A"]), "repeat": 300},
        _call("d", "mk", "enqueue", REJECTED, [REJECTS], [{"$ref": "spare"}]),
    ],
    "fill 300, reject a built queue",
    [{"d": DROPPED}],
)


def test_a_reduction_keeps_a_construct_that_a_kept_step_passes(repo, tmp_path):
    backend = Answering(
        script(**{"checks.propose": [proposal(PASSES_SPARE, BACKLOG_CHECK, Z3, TIE)]})
    )
    store, _ = _short_drive(repo, tmp_path, NeedsTheFill(), backend)

    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    _, reduced = _reduced_check(store, finding)
    assert [step.id for step in reduced.body.steps] == ["mk", "spare", "fill", "d"]


def _flat_loop(times=257, **changes):
    """As the model writes it: a loop step that names its call steps in args, followed directly by them."""
    loop = {
        **_step("rounds", "loop", NONE, [], args=[json.dumps("enq"), json.dumps("deq")]),
        "repeat": times,
    }
    enq = _call("enq", "mk", "enqueue", NONE, [], [{"$i": 0}])
    deq = _call("deq", "mk", "dequeue", _returns({"$i": 0}), [])
    steps = [_construct("mk"), loop, enq, deq, _call("d", "mk", "enqueue", NONE, [REJECTS], ["X"])]
    for index, change in changes.items():
        steps[int(index[1:])] = {**steps[int(index[1:])], **change}
    return steps


LOOPED = _trace(
    "queue-looped", [REJECTS], _flat_loop(), "257 rounds, then one more", [{"d": REJECTED}]
)


def test_a_flat_loop_becomes_one_loop_step_with_its_calls_and_one_control_entry(repo, tmp_path):
    backend = Answering(script(**{"checks.propose": [proposal(LOOPED, BACKLOG_CHECK, Z3, TIE)]}))
    store, _ = _short_drive(repo, tmp_path, FakeRunner(), backend)

    (check,) = [c for c in stored(store, Check) if c.id == "queue-looped"]
    mk, loop, d = check.body.steps
    assert (
        isinstance(loop, Loop)
        and loop.times == 257
        and [s.id for s in loop.steps] == ["enq", "deq"]
    )
    assert loop.steps[0].args == [{"$i": 0}] and loop.steps[1].expect.outcome == Returns(
        value={"$i": 0}
    )
    assert [[entry.step for entry in row] for row in check.controls.known_good] == [
        ["mk", "rounds", "d"]
    ]
    assert rows(store)[REJECTS].result is ResultKind.ESTABLISHED
    shown = material(backend.tasks("findings.propose")[0].prompt)["artifact"]["runs"][0][
        "observations"
    ]
    assert shown[1]["op"] == "loop" and shown[1]["steps"][1]["expected"] == {
        "kind": "returns",
        "value": {"$i": 0},
    }


@pytest.mark.parametrize(
    ("changes", "reason"),
    [
        (
            {"s1": {"args": [json.dumps("deq"), json.dumps("enq")]}},
            "which follow it directly in that order",
        ),
        ({"s1": {"args": []}}, "which follow it directly in that order"),
        (
            {"s2": {**_construct("enq"), "receiver": "", "method": ""}},
            "a loop runs only call steps",
        ),
        (
            {"s2": {"expect": {**_call("enq", "mk", "enqueue", NONE, [REJECTS])["expect"]}}},
            "tests no obligation",
        ),
        ({"s4": {"args": [json.dumps({"$i": 0})]}}, "which only a loop's steps may"),
    ],
)
def test_a_malformed_flat_loop_is_refused(changes, reason):
    out = ivl.BodyOut.model_validate({**LOOPED["body"], "steps": _flat_loop(**changes)})
    with pytest.raises(ValueError, match=reason):
        ivl._trace_body(out)


def test_a_loops_calls_count_toward_the_limit_before_it_runs():
    fits = ivl._trace_body(
        ivl.BodyOut.model_validate({**LOOPED["body"], "steps": _flat_loop(4999)})
    )
    over = ivl._trace_body(
        ivl.BodyOut.model_validate({**LOOPED["body"], "steps": _flat_loop(5000)})
    )
    assert ivl._trace_problem(fits, [REJECTS], {"waiting_queue"}) is None
    assert (
        ivl._trace_problem(over, [REJECTS], {"waiting_queue"})
        == "the trace runs more than 10000 calls"
    )


def test_a_relation_between_the_same_loop_under_other_names_is_refused():
    def side(prefix, times):
        loop = {
            **_step(f"{prefix}l", "loop", NONE, [], args=[json.dumps(f"{prefix}e")]),
            "repeat": times,
        }
        enq = _call(f"{prefix}e", f"{prefix}mk", "enqueue", NONE, [], [{"$i": 0}])
        last = _call(f"{prefix}deq1", f"{prefix}mk", "dequeue", _returns(0), [BACKLOG])
        return [_construct(f"{prefix}mk"), loop, enq, last]

    def relation(times):
        steps = [*_tagged(side("", 3), "left"), *_tagged(side("r", times), "right")]
        return ivl.CheckOut.model_validate(_relation(steps=steps))

    with pytest.raises(ValueError, match="these are identical"):
        ivl._body(relation(3))
    assert isinstance(ivl._body(relation(4)).right[1], Loop)
