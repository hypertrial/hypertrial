"""Valid sample records for the audit tests. Each builder takes keyword overrides for the fields a test changes.

The builders return records only, with `depends` set to placeholder digests. Tests that store records build real chains
with Store.put, so each dependency is a stored record (see test_store.py).
"""

from datetime import UTC, datetime

from helpers import CLAIM_EXAMPLES

from hypertrial.audit.records import (
    Assumption,
    Audit,
    CasVersion,
    Check,
    Claim,
    FasVersion,
    Finding,
    Gap,
    Head,
    Obligation,
    Proposal,
    Report,
    ResultRow,
    RunRecord,
)

REVISION = "1" * 40
CREATED = datetime(2026, 12, 11, 12, 0, tzinfo=UTC)
FAKE_DIGEST = "f" * 64
OTHER_DIGEST = "e" * 64


def audit(**changes) -> Audit:
    fields = {
        "id": "aud-1",
        "repo": "/work/repo",
        "revision": REVISION,
        "scope": {"paths": ["src"], "note": "queue only"},
        "model": "claude-haiku-5-5",
        "budget": {"dollars": 5.0, "wall_clock_seconds": 3600, "scl_rounds": 3, "ivl_rounds": 5},
        "status": "drafting_cas",
        "created": CREATED,
    }
    if changes.get("status") in ("held", "incomplete", "interrupted"):
        fields["hold_action"] = "resume"  # a stopped audit names what fixes it
    return Audit.model_validate({**fields, **changes})


def claim(**changes) -> Claim:
    fields = {
        "id": "c1",
        "text": "Queue entries are ordered by arrival.",
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": [3, 9], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    fields.update(changes)
    if "assumptions" in changes and "depends" not in changes:
        fields["depends"] = changes["assumptions"]
    return Claim.model_validate(fields)


def assumption(**changes) -> Assumption:
    fields = {
        "id": "a1",
        "version": 1,
        "text": "The queue is never read by two consumers at once.",
        "justification": "The only reader is the worker loop in src/queue.py.",
        "scope": "The in-process queue.",
        "invalidated_when": "A second consumer reads the queue.",
        "depends": [],
    }
    fields.update(changes)
    return Assumption.model_validate(fields)


def cas(**changes) -> CasVersion:
    fields = {"version": 1, "claims": [], "assumptions": [], "coverage": {}, "depends": []}
    fields.update(changes)
    if ("claims" in changes or "assumptions" in changes) and "depends" not in changes:
        fields["depends"] = [*fields["claims"], *fields["assumptions"]]
    return CasVersion.model_validate(fields)


def obligation(**changes) -> Obligation:
    fields = {
        "id": "o1",
        "version": 1,
        "statement": "A dequeue returns the oldest entry.",
        "claim_ids": ["c1"],
        "cornerstone": True,
        "evidence": "behavioral",
        "depends": [],
    }
    return Obligation.model_validate({**fields, **changes})


def fas(**changes) -> FasVersion:
    fields = {"version": 1, "cas": FAKE_DIGEST, "obligations": [], "depends": []}
    fields.update(changes)
    if "obligations" in changes and "depends" not in changes:
        fields["depends"] = [fields["cas"], *changes["obligations"]]
    return FasVersion.model_validate(fields)


def _outcome(value) -> dict:
    return {"kind": "returns", "value": value}


def trace_body() -> dict:
    """A two-step trace: construct a queue, then put one entry into it."""
    return {
        "entry_point": "queue.Queue",
        "initial_state": {"capacity": 1},
        "steps": [
            {
                "op": "construct",
                "id": "s1",
                "target": "queue.Queue",
                "args": [],
                "expect": {
                    "observation": "obs1",
                    "obligations": [],
                    "outcome": _outcome(None),
                },
            },
            {
                "op": "call",
                "id": "s2",
                "receiver": "s1",
                "method": "put",
                "args": [1],
                "expect": {
                    "observation": "obs2",
                    "obligations": ["o1@1"],
                    "outcome": _outcome(None),
                },
            },
        ],
    }


def check(**changes) -> Check:
    fields = {
        "id": "chk1",
        "kind": "trace",
        "obligations": ["o1@1"],
        "body": trace_body(),
        "depends": [FAKE_DIGEST],
    }
    fields.update(changes)
    return Check.model_validate(fields)


def run(**changes) -> RunRecord:
    """A stopped run: s1 observed and matched, s2 unattempted."""
    fields = {
        "check": FAKE_DIGEST,
        "revision": REVISION,
        "image": "sha256:abc",
        "tool": {
            "package_version": "1.0.0",
            "package_digest": FAKE_DIGEST,
            "harness_sha256": FAKE_DIGEST,
        },
        "entry_point": "queue.Queue",
        "observations": [
            {
                "step": "s1",
                "observation": "obs1",
                "expected": _outcome(None),
                "observed": _outcome(None),
                "matched": True,
            }
        ],
        "unattempted": ["s2"],
        "outcome": "stopped",
        "seconds": 0.0,
        "depends": [FAKE_DIGEST],
    }
    fields.update(changes)
    if "check" in changes and "depends" not in changes:
        fields["depends"] = [changes["check"]]
    return RunRecord.model_validate(fields)


def finding(**changes) -> Finding:
    fields = {
        "id": "f1",
        "obligation": "o1@1",
        "verdict": "contradicts",
        "state": "candidate",
        "statement": "The second dequeue returns the wrong entry.",
        "proposer": "p1",
        "runs": [FAKE_DIGEST],
        "depends": [FAKE_DIGEST],
    }
    fields.update(changes)
    if "runs" in changes and "depends" not in changes:
        fields["depends"] = changes["runs"]
    return Finding.model_validate(fields)


TWO_POSITIVE = [
    {
        "agent": "findings.assess.1",
        "verdict": "reproduced",
        "blind": True,
        "assessed": "contradicts",
    },
    {"agent": "findings.corroborate.2", "verdict": "witness_confirmed"},
]


def proof_run(**changes) -> RunRecord:
    """A proof run that validated its property: no observations, only the proof result."""
    fields = {
        "check": FAKE_DIGEST,
        "revision": REVISION,
        "image": "sha256:abc",
        "tool": {
            "package_version": "1.0.0",
            "package_digest": FAKE_DIGEST,
            "checker": {"engine": "z3"},
        },
        "outcome": "passed",
        "proof": {"status": "validated", "detail": "z3 proved the negation unsatisfiable"},
        "seconds": 0.0,
        "depends": [FAKE_DIGEST],
    }
    fields.update(changes)
    if "check" in changes and "depends" not in changes:
        fields["depends"] = [changes["check"]]
    return RunRecord.model_validate(fields)


def proposal(**changes) -> Proposal:
    fields = {
        "round": 1,
        "obligations": [FAKE_DIGEST],
        "checks": [],
        "notes": "",
        "depends": [FAKE_DIGEST],
    }
    fields.update(changes)
    if "checks" in changes and "depends" not in changes:
        fields["depends"] = [*fields["obligations"], *changes["checks"]]
    return Proposal.model_validate(fields)


def gap(**changes) -> Gap:
    fields = {"ref": "o1@1", "label": "unattempted", "reason": "no trace reached it", "depends": []}
    fields.update(changes)
    return Gap.model_validate(fields)


def result_row(**changes) -> ResultRow:
    fields = {
        "obligation": "o1@1",
        "cornerstone": True,
        "result": "bug",
        "evidence": "behavioral",
        "formal_coverage": "none",
        "concrete_coverage": "queue",
        "limits": ["one queue"],
        "applicability": "implementation",
        "cost": {},
    }
    return ResultRow.model_validate({**fields, **changes})


def report(**changes) -> Report:
    """A draft report over placeholder CAS and FAS digests. Pass `depends` when rows or findings add digests."""
    fields = {
        "audit": "aud-1",
        "revision": REVISION,
        "scope": {"paths": [], "note": ""},
        "cas": FAKE_DIGEST,
        "fas": OTHER_DIGEST,
        "summary": "No supported bugs.",
        "results": [],
        "findings": [],
        "rejected": [],
        "gaps": [],
        "unattributed": {},
        "state": "draft",
        "depends": [FAKE_DIGEST, OTHER_DIGEST],
    }
    fields.update(changes)
    return Report.model_validate(fields)


def head(**changes) -> Head:
    return Head.model_validate({"audit": FAKE_DIGEST} | changes)
