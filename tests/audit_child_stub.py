"""A stand-in audit child for tests: audit_run.main with the model run and the scope check replaced.

Run as `python -I tests/audit_child_stub.py --state STATE --owner-fd N auditId`, with MENTAT_STUB_MODE set to:
complete (exit 0 and a composition, with a checkpoint whose FAS cites a committed spec), plan (exit 3, the ChatGPT
plan-limit reason), cap (exit 3, the cost-cap reason), time (exit 3 with no reason, the time limit), fail (exit 2),
hang (wait until SIGINT, then exit 130), late (complete, with a SIGINT sent during the final writes, which the child must
ignore), unreviewed (complete, but the FAS cites a spec the checkpoint does not have), badpath (complete, but the FAS cites
a path that is not an OpenSpec capability spec), nocheckpoint (complete, with a null checkpoint) or pass (complete, with
every rule passing, as a cohort control must). Late also records in
state/settle-free whether the queue's runner.lock was free when the final receipt was written; it must not be.
hang also starts a grandchild process group and records its pid in STATE/<auditId>.grandchild. A SIGINT kills it; a
SIGKILL leaves it for the reaper.
Every run records the owner context local_command received in STATE/<auditId>.owner, with the config's digest when it has one.
MENTAT_STUB_EDITED makes the scope check report a changed subject. MENTAT_STUB_SIGNALS names a file that gets a line per
SIGINT.
Nothing here calls a model, Docker or Codex; the job events come from a scripted store.
"""

import fcntl
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

from mentat import audit_run, autonomy_runtime, canonical, local_command, runqueue, scope

REQUIREMENT = "82abed55-c424-4fd7-a0d2-3962cdb773df"
STATEMENT = "Each order's accepted quantity equals its filled, cancelled and remaining quantity."
SPEC = "openspec/specs/engine/spec.md"
# The approved manifest bytes the run writes as audit-scope.json; the composition's scope_digest is their digest.
SCOPE = canonical.json_bytes({"obligations": [{"id": "XCHG-002", "requirement_id": REQUIREMENT,
                                              "statement": STATEMENT}]})
SCOPE_DIGEST = canonical.digest(SCOPE)
REPORT = json.loads(Path(__file__).with_name("fixtures").joinpath("duke-bridge-v2.json").read_text())["examples"][
    "auditReportExample"]
PLAN_LIMIT = "ChatGPT plan usage or rate limit reached"
REASONS = {"plan": PLAN_LIMIT, "cap": "cost cap reached"}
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
    """The report local_command's meter gives: tokens on Codex; spent and cap in dollars on Responses, where tokens is null."""

    def __init__(self, backend: str, cap, reason: str | None) -> None:
        self._backend, self._cap, self._reason = backend, cap, reason

    def report(self):
        counts = {"calls": 2, "failed": 0, "unmetered": 0, "cancelled": 0, "in_flight": 0,
                  "capped": self._reason == "cost cap reached", "reason": self._reason}
        if self._backend == "codex":
            return {"cap": None, "tokens": 120, **counts}
        return {"cap": self._cap, "spent": 0.25, "tokens": None, **counts}


def _commit(repo: Path, files: dict[str, bytes]) -> str:
    """A repository with one commit holding files; returns the commit."""
    for name, content in files.items():
        (repo / name).parent.mkdir(parents=True, exist_ok=True)
        (repo / name).write_bytes(content)
    git = ["git", "-C", str(repo), "-c", "user.name=Mentat", "-c", "user.email=mentat@localhost"]
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "add", "-A", "-f"], check=True)
    subprocess.run([*git, "commit", "-q", "-m", "checkpoint"], check=True)
    return subprocess.run([*git, "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()


def _checkpoint(run: Path, mode: str) -> tuple[str, str]:
    """The run's snapshot repository: a base commit whose FAS cites the spec it needs (unless the mode leaves that spec out,
    or cites a path outside the grammar), then a checkpoint commit that revises the requirement and the spec and maps one
    surface. Returns (base, checkpoint)."""
    spec = "src/engine.py" if mode == "badpath" else SPEC
    base_fas = {"schema_version": 1, "claims": [], "surfaces": [],
                "requirements": [{"id": REQUIREMENT, "spec_path": spec, "statement": "original"}]}
    files = {".mentat/fas.json": canonical.json_bytes(base_fas)}
    if mode not in ("unreviewed", "badpath"):
        files[SPEC] = b"# Engine\n"
    base = _commit(run / "repo", files)
    checkpoint_fas = {"schema_version": 1, "claims": [],
                      "requirements": [{"id": REQUIREMENT, "spec_path": spec, "statement": "revised"}],
                      "surfaces": [{"path": "src/engine.py", "status": "mapped", "requirement_ids": [REQUIREMENT]}]}
    files = {".mentat/fas.json": canonical.json_bytes(checkpoint_fas), SPEC: b"# Engine\nrevised at the checkpoint\n"}
    return base, _commit(run / "repo", files)


def _composition(state: Path, aid: str, approved: bytes, mode: str) -> Path:
    verdict = ({"status": "pass", "exitCode": 0, "failedLine": None} if mode == "pass" else
               {"status": "violation", "exitCode": 1,
                "failedLine": "FAILED x002: accepted quantity 4, filled 3, cancelled 0, remaining 0"})
    run = audit_run.run_directory(state, Path.cwd(), aid)
    run.mkdir(parents=True, exist_ok=True)
    (run / "audit-scope.json").write_bytes(approved)
    base, head = _checkpoint(run, mode)
    checkpoint = None if mode == "nocheckpoint" else head
    report = {"version": 1, "source_revision": "a" * 40, "snapshot_revision": base, "checkpoint": checkpoint,
              "scope_digest": canonical.digest(approved), "check_plan_digest": "f" * 64, "selection": "scoped",
              "obligations": [{"id": "XCHG-002", "requirement_id": REQUIREMENT, "source": "docs/contract.md",
                               "components": ["engine"], "depends_on": [], "assumptions": [],
                               "checks": [{"command": ["sh", "scripts/run-suite.sh", "x002", "--locked"], **verdict}],
                               "evidence_id": None, "status": verdict["status"], "gaps": []}]}
    (run / "composition.json").write_bytes(canonical.json_bytes(report))
    (run / "report.json").write_bytes((json.dumps(REPORT, indent=2, sort_keys=True) + "\n").encode())
    return run


def _hang(state: Path, aid: str) -> None:
    """Wait for SIGINT with a grandchild group running, as an agent process would. Its pid goes to a file."""
    grandchild = subprocess.Popen(["sleep", "60"], start_new_session=True)
    (state / f"{aid}.grandchild").write_text(str(grandchild.pid))
    autonomy_runtime.Cancellable.tracker(f"+{grandchild.pid}")  # the reaper hears of the group, as a real spawn reports it
    try:
        time.sleep(60)
    finally:
        os.killpg(grandchild.pid, signal.SIGKILL)
        grandchild.wait()
        autonomy_runtime.Cancellable.tracker(f"-{grandchild.pid}")


def _run(state, *, run_id, progress, audit_scope=None, backend="codex", cost_cap=None, owner=None, **_):
    """local_command.run's contract: preflight, snapshot, session, attach, report, and exit 130 on an interrupt."""
    aid = run_id.removeprefix("audit-")
    mode = os.environ.get("MENTAT_STUB_MODE", "complete")
    print("stub: model run starts", flush=True)
    print("stub: a warning", file=sys.stderr, flush=True)
    progress.phase("preflight")
    progress.phase("snapshot")
    progress.phase("session")
    if owner is not None:  # what local_command was handed, for the tests
        recorded = {"feedback": {key: list(value) for key, value in owner.feedback.items()},
                    "answers": list(owner.answers),
                    "overlay": {name: canonical.digest(content) for name, content in owner.overlay.items()}}
        if owner.config is not None:
            recorded["config"] = canonical.digest(owner.config)
        (state / f"{aid}.owner").write_bytes(canonical.json_bytes(recorded))
    meter = _Meter(backend, cost_cap, REASONS.get(mode))
    progress.attach(_Store(), meter)
    try:
        if mode == "hang":
            _hang(state, aid)
    except KeyboardInterrupt:
        return 130
    if mode == "fail":
        return 2
    progress.phase("report")
    # Like local_command, the run keeps the exact approved scope bytes it was given.
    run = _composition(state, aid, Path(audit_scope).read_bytes() if audit_scope and Path(audit_scope).exists() else SCOPE,
                       mode)
    (run / "cost.json").write_bytes(canonical.json_bytes(meter.report()))
    return 3 if mode in ("plan", "cap", "time") else 0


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
        probe = os.open(runqueue._root() / "runner.lock", os.O_RDWR)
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
