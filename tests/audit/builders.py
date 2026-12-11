"""Valid sample records for the audit tests. Each builder takes keyword overrides for the fields a test changes."""

from datetime import UTC, datetime

from hypertrial.audit.records import Audit, CasVersion, Check, Claim, Finding, Obligation, RunRecord

REVISION = "1" * 40
CREATED = datetime(2026, 12, 11, 12, 0, tzinfo=UTC)
FAKE_DIGEST = "f" * 64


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
    return Audit.model_validate({**fields, **changes})


def claim(**changes) -> Claim:
    fields = {
        "id": "c1",
        "text": "Queue entries are ordered by arrival.",
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": [3, 9]}],
    }
    return Claim.model_validate({**fields, **changes})


def cas(**changes) -> CasVersion:
    fields = {"version": 1, "claims": [], "coverage": {}, "depends": []}
    return CasVersion.model_validate({**fields, **changes})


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


def _outcome(value) -> dict:
    return {"kind": "returns", "value": value}


def trace_body() -> dict:
    """A two-step trace: construct a queue, then put one entry into it."""
    return {
        "entry_point": "queue.Queue",
        "initial_state": {"capacity": 1},
        "preconditions": ["queue is empty"],
        "steps": [
            {
                "op": "construct",
                "id": "s1",
                "target": "queue.Queue",
                "args": [],
                "expect": {
                    "observation": "obs1",
                    "obligations": ["o1@1"],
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
    return Check.model_validate({**fields, **changes})


def run(**changes) -> RunRecord:
    fields = {
        "check": FAKE_DIGEST,
        "revision": REVISION,
        "image": "sha256:abc",
        "tool": {"package_version": "1.0.0.dev0", "digest": FAKE_DIGEST},
        "entry_point": "queue.Queue",
        "observations": [
            {"step": "s1", "observation": "obs1", "observed": _outcome(None), "matched": True}
        ],
        "unattempted": ["s2"],
        "outcome": "stopped",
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
        "runs": [FAKE_DIGEST],
        "depends": [FAKE_DIGEST],
    }
    fields.update(changes)
    if "runs" in changes and "depends" not in changes:
        fields["depends"] = changes["runs"]
    return Finding.model_validate(fields)
