"""A stand-in audit child for tests: audit_run.main with the model run and the scope check replaced.

Run as `python -I tests/audit_child_stub.py --state STATE --owner-fd N auditId`, with MENTAT_STUB_MODE set to:
complete (exit 0 and a composition), plan (exit 3 and a composition), fail (exit 2), hang (wait until SIGINT, then exit 130)
or late (complete, with a SIGINT sent during the final writes, which the child must ignore). Late also records in
state/settle-free whether runner.lock was free when the final receipt was written; it must not be.
MENTAT_STUB_EDITED makes the scope check report a changed subject. MENTAT_STUB_SIGNALS names a file that gets a line per SIGINT.
Nothing here calls a model, Docker or Codex; the job events come from a scripted store.
"""

import fcntl
import os
import signal
import sys
import time
from pathlib import Path

from mentat import audit_run, canonical, local_command, scope

REQUIREMENT = "82abed55-c424-4fd7-a0d2-3962cdb773df"
STATEMENT = "Each order's accepted quantity equals its filled, cancelled and remaining quantity."
# The approved manifest bytes the run writes as audit-scope.json; the composition's scope_digest is their digest.
SCOPE = canonical.json_bytes({"obligations": [{"id": "XCHG-002", "requirement_id": REQUIREMENT,
                                              "statement": STATEMENT}]})
SCOPE_DIGEST = canonical.digest(SCOPE)
JOB_EVENTS = [
    {"seq": 1, "kind": "job_enqueued", "payload": {"job_id": "job-1", "loop": "scl", "role": "reviewer",
                                                   "item_id": "XCHG-002", "input_digest": "x",
                                                   "payload": {"kind": "fas"}}},
    {"seq": 2, "kind": "job_claimed", "payload": {"job_id": "job-1", "worker_id": "w", "attempt": 1,
                                                  "lease_until": 0}},
    {"seq": 3, "kind": "job_finished", "payload": {"job_id": "job-1", "attempt": 1, "status": "succeeded",
                                                   "outcome": {}, "now": 0}},
]


def subject(wid: str) -> dict:
    """The Gate A subject the stub's scope check returns, and what the tests write into the receipt."""
    return {"workspaceId": wid, "copy": "/unused", "revision": "a" * 40, "scopeDigest": SCOPE_DIGEST,
            "fasDigest": "b" * 64, "workspaceDigest": "c" * 64, "imageId": "sha256:" + "d" * 64}


class _Store:
    def trial_session_id(self):
        return "session-1"

    def events(self, session_id, after=0, limit=100):
        return [event for event in JOB_EVENTS if event["seq"] > after][:limit]


class _Meter:
    def report(self):
        return {"cap": None, "tokens": 120, "calls": 2, "failed": 0, "unmetered": 0, "cancelled": 0,
                "in_flight": 0, "capped": False, "reason": None}


def _composition(state: Path, aid: str, approved: bytes) -> None:
    run = audit_run.run_directory(state, Path.cwd(), aid)
    run.mkdir(parents=True, exist_ok=True)
    (run / "audit-scope.json").write_bytes(approved)
    report = {"version": 1, "source_revision": "a" * 40, "snapshot_revision": "e" * 40, "checkpoint": "a" * 40,
              "scope_digest": canonical.digest(approved), "check_plan_digest": "f" * 64, "selection": "scoped",
              "obligations": [{"id": "XCHG-002", "requirement_id": REQUIREMENT, "source": "docs/contract.md",
                               "components": ["engine"], "depends_on": [], "assumptions": [],
                               "checks": [{"command": ["sh", "scripts/run-suite.sh", "x002", "--locked"],
                                           "status": "violation"}],
                               "evidence_id": None, "status": "violation", "gaps": []}]}
    (run / "composition.json").write_bytes(canonical.json_bytes(report))


def _run(state, *, run_id, progress, audit_scope=None, **_):
    """local_command.run's contract: phases, attach once, exit 130 on an interrupt, the composition on exit 0 or 3."""
    aid = run_id.removeprefix("audit-")
    progress.phase("preflight")
    progress.phase("snapshot")
    progress.attach(_Store(), _Meter())
    progress.phase("session")
    mode = os.environ.get("MENTAT_STUB_MODE", "complete")
    try:
        if mode == "hang":
            time.sleep(60)
    except KeyboardInterrupt:
        return 130
    if mode == "fail":
        return 2
    # Like local_command, the run keeps the exact approved scope bytes it was given.
    _composition(state, aid, Path(audit_scope).read_bytes() if audit_scope and Path(audit_scope).exists() else SCOPE)
    return 3 if mode == "plan" else 0


def _approval_subject(state, wid):
    result = subject(wid)
    if os.environ.get("MENTAT_STUB_EDITED"):
        result["revision"] = "edited" + "0" * 34
    return result


def _on_sigint(signum, frame):
    if os.environ.get("MENTAT_STUB_SIGNALS"):
        with open(os.environ["MENTAT_STUB_SIGNALS"], "a") as stream:
            stream.write("SIGINT\n")
    raise KeyboardInterrupt


def _sigint_then_settle(settle, state: Path):
    def settle_after_signal(status, code, fields):
        os.kill(os.getpid(), signal.SIGINT)
        probe = os.open(state / "runner.lock", os.O_RDWR)
        try:
            fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
            (state / "settle-free").touch()
        except BlockingIOError:
            pass
        finally:
            os.close(probe)
        return settle(status, code, fields)

    return settle_after_signal


def main(argv=None) -> int:
    local_command.run = _run
    scope.approval_subject = _approval_subject
    signal.signal(signal.SIGINT, _on_sigint)
    if os.environ.get("MENTAT_STUB_MODE") == "late":
        args = sys.argv[1:] if argv is None else argv
        state = Path(args[args.index("--state") + 1]).resolve()
        audit_run._settle = _sigint_then_settle(audit_run._settle, state)
    return audit_run.main(argv)


if __name__ == "__main__":
    sys.exit(main())
