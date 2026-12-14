"""The Implementation Verification Loop on the real waiting-queue target, with the real trusted runner in Docker. The agents
are scripted as in test_ivl.py, so this checks the verifier's evidence, not a model's judgement. Run by scripts/verify-docker."""

import json
from pathlib import Path

import pytest
from helpers import CLAIM_EXAMPLES, commit, git
from test_ivl import (
    BACKLOG,
    BACKLOG_CHECK,
    BOUND,
    REJECTS,
    SHORT,
    TIE,
    WORKED,
    Z3,
    Answering,
    drive,
    new_store,
    rows,
    script,
    stored,
)

from hypertrial import image
from hypertrial.audit import ivl
from hypertrial.audit.records import (
    AuditStatus,
    Check,
    Finding,
    FindingState,
    Report,
    ResultKind,
    RunRecord,
    Verdict,
)

pytestmark = pytest.mark.docker

TARGET = Path("/Volumes/Mac SSD/hypertrial/targets/waiting-queue")
TARGET_REVISION = "246b8b2f94f7004707a42582b1560eba41178ea7"
QUEUE_FILE = "src/waiting_queue/queue.py"
QUEUE_FULL = (
    "waiting_queue.queue.QueueFull"  # the module that defines the exception in the real package
)

# The real queue's lines: enqueue's capacity check and append, and the class's bounded store.
DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "A full queue rejects a new entry with QueueFull.",
            "kind": "observation",
            "sources": [{"path": QUEUE_FILE, "lines": [42, 43], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
        {
            "id": "c2",
            "text": "Entries already queued stay in order when a new entry is rejected.",
            "kind": "observation",
            "sources": [
                {"path": QUEUE_FILE, "lines": [36, 44], "basis": "observation"},
                {"path": QUEUE_FILE, "lines": [46, 53], "basis": "observation"},
            ],
            "examples": CLAIM_EXAMPLES,
        },
        {
            "id": "c3",
            "text": "The queue never holds more than its capacity.",
            "kind": "observation",
            "sources": [{"path": QUEUE_FILE, "lines": [42, 44], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
    ],
    "coverage": [{"path": QUEUE_FILE, "claimIds": ["c1", "c2", "c3"]}],
}
# seeded_target deletes enqueue's two guard lines, so the real revision's dequeue (46-53) is 44-51 in the seeded one. The engine
# refuses a draft citing lines past the end of the file, so the seeded run needs its own draft.
SEEDED_DRAFT = {
    **DRAFT,
    "claims": [
        DRAFT["claims"][0],
        {
            **DRAFT["claims"][1],
            "sources": [
                {"path": QUEUE_FILE, "lines": [36, 44], "basis": "observation"},
                {"path": QUEUE_FILE, "lines": [44, 51], "basis": "observation"},
            ],
        },
        DRAFT["claims"][2],
    ],
}
REAL_Z3 = {
    **Z3,
    "body": {
        **Z3["body"],
        "model_of": [
            {
                "path": QUEUE_FILE,
                "lines": [42, 44],
                "target": "waiting_queue.queue.WaitingQueue",
                "operation": "enqueue",
                "transitions": "entries grow by one per enqueue and never pass the capacity",
            }
        ],
    },
}


def named_where_defined(value, names: dict[str, str]):
    """The check with each name replaced by the one the real package reports: the module that defines the class, which
    for waiting-queue is queue.py, not the package that re-exports it."""
    if isinstance(value, dict):
        # controls travel as JSON text, so its names are renamed inside that text
        return {
            key: json.dumps(named_where_defined(json.loads(item), names))
            if key == "controls"
            else named_where_defined(item, names)
            for key, item in value.items()
        }
    if isinstance(value, list):
        return [named_where_defined(item, names) for item in value]
    return names.get(value, value) if isinstance(value, str) else value


class Docker:
    """The real trusted runner: execute.py's functions, through ivl.DOCKER."""

    def as_runner(self) -> ivl.Runner:
        return ivl.DOCKER


@pytest.fixture(scope="session")
def checker_images():
    """The z3 and Lean images the loop checks against: built once per session, as the bridge's operations build them."""
    image.build_z3()
    image.build_lean()


def test_the_worked_example_on_the_real_target_establishes_every_obligation(
    checker_images, tmp_path
):
    assert TARGET.is_dir(), f"the waiting-queue target is missing at {TARGET}"
    store = new_store(tmp_path, TARGET, TARGET_REVISION, paths=[QUEUE_FILE])
    backend = Answering(
        script(
            **{
                "cas.draft": DRAFT,
                "checks.propose": [
                    {
                        "checks": [
                            named_where_defined(WORKED, {"waiting_queue.QueueFull": QUEUE_FULL}),
                            REAL_Z3,
                            named_where_defined(
                                TIE,
                                {
                                    "waiting_queue.QueueFull": QUEUE_FULL,
                                    "waiting_queue.WaitingQueue": "waiting_queue.queue.WaitingQueue",
                                },
                            ),
                        ]
                    }
                ],
            }
        )
    )

    audit = drive(store, backend, Docker())

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    results = rows(store)
    assert results[REJECTS].result is ResultKind.ESTABLISHED
    assert results[BACKLOG].result is ResultKind.ESTABLISHED
    assert results[BOUND].result is ResultKind.ESTABLISHED
    assert results[BOUND].applicability == "implementation"
    report = store.get(store.head().report, Report)
    assert report.summary.startswith("No supported bugs")


def seeded_target(tmp_path):
    """A clone of the real target whose enqueue never raises QueueFull: the seeded defect the rejection trace must reproduce."""
    root = tmp_path / "repo"
    git(tmp_path, "clone", "-q", str(TARGET), str(root))
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    queue = root / QUEUE_FILE
    guard = (
        "        if len(self._items) >= self._capacity:\n"
        '            raise QueueFull(f"queue is full (capacity {self._capacity})")\n'
    )
    text = queue.read_text()
    assert text.count(guard) == 1
    queue.write_text(text.replace(guard, ""))
    return root, commit(root, "seed a defect: enqueue never raises QueueFull")


def test_a_contradiction_on_the_real_runner_is_reduced_to_the_steps_its_mismatch_needs(
    checker_images, tmp_path
):
    root, revision = seeded_target(tmp_path)
    store = new_store(tmp_path, root, revision, paths=[QUEUE_FILE])
    backend = Answering(
        script(
            **{
                "cas.draft": SEEDED_DRAFT,
                "checks.propose": [
                    {
                        "checks": [
                            # SHORT's rejection carries two setup steps its mismatch does not need, so the reduction has work to do.
                            # WORKED's own run would also show BACKLOG broken, after the rejection: that is no backlog finding,
                            # so the clean BACKLOG_CHECK settles backlog, as in test_ivl's fake reduction test.
                            named_where_defined(SHORT, {"waiting_queue.QueueFull": QUEUE_FULL}),
                            BACKLOG_CHECK,
                            REAL_Z3,
                            named_where_defined(
                                TIE,
                                {
                                    "waiting_queue.QueueFull": QUEUE_FULL,
                                    "waiting_queue.WaitingQueue": "waiting_queue.queue.WaitingQueue",
                                },
                            ),
                        ]
                    }
                ],
            }
        )
    )

    audit = drive(store, backend, Docker())

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert rows(store)[REJECTS].result is ResultKind.BUG
    (finding,) = [f for f in stored(store, Finding) if f.verdict is Verdict.CONTRADICTS]
    assert finding.state is FindingState.CORROBORATED and finding.reduced
    original = store.get(store.get(finding.runs[0], RunRecord).check, Check)
    reduced = store.get(store.get(finding.reduced, RunRecord).check, Check)
    ids = [step.id for step in reduced.body.steps]
    assert "d" in ids and "mk" in ids
    assert set(ids) < {step.id for step in original.body.steps}
