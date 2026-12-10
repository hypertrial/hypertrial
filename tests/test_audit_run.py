"""The audit child and the audit reads: queue, receipts, events, log pages, cancel, reconcile, reaper, result shape and ids.

The child is tests/audit_child_stub.py, which runs audit_run.main with the model run and the scope check replaced, so
no test calls a model, Docker or Codex. The parent side that the service will own (reserve, enqueue, lock, spawn) is
written here in small form. HOME is a temporary directory, so the per-user queue is private to each test, and docker on
PATH is a fake that records its arguments.
"""

import contextlib
import fcntl
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
import uuid
from pathlib import Path

import pytest
from audit_child_stub import REQUIREMENT, SCOPE_DIGEST, SPEC, STATEMENT, _commit, subject
from audit_events import assert_handover, assert_ordered
from test_cohort import SLOT_A, cohort_folder
from test_service_s1 import approved, fakes  # noqa: F401

from mentat import audit_run, canonical, cohort, evidence, runqueue, workspace
from mentat.autonomy_spec_scope import validate_specification

STUB = Path(__file__).with_name("audit_child_stub.py")
FIXTURE = json.loads(Path(__file__).with_name("fixtures").joinpath("duke-bridge-v2.json").read_text())["examples"]
WID = "5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70"
OTHER_WID = "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7"
AID = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"
OTHER = "0123456789abcdef0123456789abcdef"
THIRD = "fedcba9876543210fedcba9876543210"
CAMPAIGN = FIXTURE["auditResultWithQuestions"]["campaignId"]
COHORT = "5e1c2d3a4b5c6d7e8f9a0b1c2d3e4f50"
FEEDBACK = "Add a case where a cancel races a fill."
TERMINAL = audit_run.TERMINAL
RUN_LOG_LINE = re.compile(r"^\d\d:\d\d:\d\dZ (phase|job|queue) ", re.M)
FAKE_DOCKER = """#!/bin/sh
echo "$*" >> "{log}"
case "$*" in *" ps "*) echo abc123 ;; esac
"""


def owner_context(aid: str, *, run: int = 1, again_of: str | None = None, suggestions=(), answers=(),
                  carried=None) -> dict:
    """The owner context the service writes before the spawn (duke-bridge-v2 H3 amendment)."""
    return {"version": 1, "auditId": aid, "campaignId": CAMPAIGN, "run": run, "againOf": again_of,
            "suggestions": list(suggestions), "answers": list(answers), "carried": carried}


def carried_from(state: Path, aid: str, next_aid: str) -> dict:
    """The owner context for Run Again of aid as next_aid: its suggestion, its answer and the reviewed/ files aid carried."""
    manifest = json.loads((state / "audits" / aid / "reviewed" / "manifest.json").read_text())
    carried = {"fromAudit": aid, "checkpoint": manifest["checkpoint"],
               "files": [{"path": item["path"], "sha256": item["sha256"]} for item in manifest["files"]]}
    suggestion = {"obligationId": "XCHG-002", "feedback": FEEDBACK, "entryDigest": "b" * 64}
    answer = {"questionId": "Q-3f9a1c2b7d", "question": "Is this intended?", "answer": "Yes.", "auditId": aid,
              "entryDigest": "c" * 64}
    return owner_context(next_aid, run=2, again_of=aid, suggestions=[suggestion], answers=[answer], carried=carried)


class Audits:
    """The parent side: reserved audits (queued receipt, owner.lock held, queue ticket) and their spawned stub children."""

    def __init__(self, state: Path, copy: Path, docker_log: Path, bin_dir: Path) -> None:
        self.state, self.copy, self.docker_log, self.bin_dir, self.procs = state, copy, docker_log, bin_dir, []

    def receipt(self, aid: str, seq: int, context: dict, *, wid: str = WID, backend: str = "codex",
                cost_cap: float | None = None, created: str = "2026-12-07T09:30:00+00:00") -> dict:
        return {"version": 1, "auditId": aid, "workspaceId": wid, "copy": str(self.copy), "seconds": 1800,
                "backend": backend, "costCap": cost_cap, "queueSeq": seq, "createdAt": created,
                "approval": {"requestId": "scope-approval-1", "entryDigest": "a" * 64, "subjectDigest": "e" * 64},
                "subject": subject(wid), "status": "queued", "campaignId": context.get("campaignId"),
                "run": context.get("run"), "againOf": context.get("againOf"),
                "ownerContextDigest": canonical.digest(canonical.json_bytes(context))}

    def reserve(self, aid: str, *, backend: str = "codex", cost_cap: float | None = None,
                context: dict | None = None, extra: dict | None = None) -> int:
        """What the service does before the spawn: the audit directory, owner-context.json, owner.lock held, the queue
        ticket and the queued receipt, which takes the extra fields. Returns the held owner descriptor; closing it lets the
        ticket die."""
        context = owner_context(aid) if context is None else context
        path = self.state / "audits" / aid
        path.mkdir(parents=True)
        evidence.write_record(path / "owner-context.json", canonical.json_bytes(context))
        owner_path = path / "owner.lock"
        owner = os.open(owner_path, os.O_RDWR | os.O_CREAT, 0o600)
        fcntl.flock(owner, fcntl.LOCK_EX)
        seq = runqueue.enqueue("audit", aid, self.state, str(self.copy), owner_path)
        receipt = {**self.receipt(aid, seq, context, backend=backend, cost_cap=cost_cap), **(extra or {})}
        evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))
        return owner

    def block(self) -> int:
        """A queue ticket ahead of every audit, held by its owner until the returned descriptor is closed."""
        owner_path = self.state / "blocker.lock"
        owner = os.open(owner_path, os.O_RDWR | os.O_CREAT, 0o600)
        fcntl.flock(owner, fcntl.LOCK_EX)
        runqueue.enqueue("verification", "blocker", self.state, "/elsewhere", owner_path)
        return owner

    def create(self, aid: str, mode: str, *, edited: bool = False, backend: str = "codex",
               cost_cap: float | None = None, context: dict | None = None, extra: dict | None = None) -> subprocess.Popen:
        return self.spawn(aid, mode, self.reserve(aid, backend=backend, cost_cap=cost_cap, context=context,
                                                  extra=extra), edited=edited)

    def spawn(self, aid: str, mode: str, owner: int, *, edited: bool = False) -> subprocess.Popen:
        """The spawn of a reserved audit's child, which keeps owner.lock. Closes nothing but the parent's copy."""
        env = {"PATH": f"{self.bin_dir}{os.pathsep}/usr/bin{os.pathsep}/bin", "HOME": os.environ["HOME"],
               "MENTAT_STUB_MODE": mode, "MENTAT_STUB_SIGNALS": str(self.state / f"{aid}.signals")}
        if edited:
            env["MENTAT_STUB_EDITED"] = "1"
        with (self.state / "audits" / aid / "run.log").open("ab") as log:
            proc = subprocess.Popen(
                [sys.executable, "-I", str(STUB), "--state", str(self.state), "--owner-fd", str(owner), aid],
                cwd=self.copy, start_new_session=True, stdin=subprocess.DEVNULL, stdout=log,
                stderr=subprocess.STDOUT, pass_fds=(owner,), env=env,
            )
        os.close(owner)  # the child keeps the lock: a flock belongs to the open file description
        self.procs.append(proc)
        return proc


def end(procs: list[subprocess.Popen]) -> None:
    """Kill whatever a test left running, group first."""
    for proc in procs:
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()


@pytest.fixture
def audits(tmp_path, monkeypatch):
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))  # the queue root is under HOME
    state, copy, bin_dir = tmp_path / "state", tmp_path / "copy", tmp_path / "bin"
    state.mkdir()
    copy.mkdir()
    bin_dir.mkdir()
    docker_log = tmp_path / "docker.log"
    (bin_dir / "docker").write_text(FAKE_DOCKER.format(log=docker_log))
    (bin_dir / "docker").chmod(0o755)
    harness = Audits(state, copy, docker_log, bin_dir)
    yield harness
    end(harness.procs)


class Cohorted:
    """A cohort's audits, reserved as the service reserves them: each slot's receipt with its case subject and cohort
    fields, its owner context and its queue ticket, in the harness of the slot's own copy."""

    def __init__(self, state: Path, docker_log: Path, bin_dir: Path) -> None:
        self.state, self.docker_log, self.bin_dir = state, docker_log, bin_dir
        self.record = evidence.read_json(state / "cohorts" / COHORT / "cohort.json")
        self.harnesses: dict[str, Audits] = {}

    def harness(self, slot: str) -> Audits:
        if slot not in self.harnesses:
            copy = next(case["copy"] for case in self.record["cases"] if case["slot"] == slot)
            self.harnesses[slot] = Audits(self.state, Path(copy), self.docker_log, self.bin_dir)
        return self.harnesses[slot]

    def reserve(self, slot: str) -> tuple[Audits, str, int]:
        """The slot's audit reserved, with the owner context the service writes for a cohort audit."""
        applied = self.record["applied"]
        aid = cohort.audit_id(COHORT, slot)
        context = {"version": 1, "auditId": aid, "cohortId": COHORT, "slot": slot, "suggestions": [], "answers": [],
                   "carried": None, "applied": {"config": applied["config"]["sha256"], "files": applied["files"]}}
        extra = {"cohortId": COHORT, "slot": slot, "approval": self.record["approval"],
                 "subject": cohort.case_subject(self.state, COHORT, slot)}
        harness = self.harness(slot)
        return harness, aid, harness.reserve(aid, context=context, extra=extra)

    def create(self, slot: str, mode: str) -> subprocess.Popen:
        harness, aid, owner = self.reserve(slot)
        return harness.spawn(aid, mode, owner)


@pytest.fixture
def cohorted(tmp_path, monkeypatch):
    """An approved workspace with a cohort imported from it: a control and the case SLOT_A, each in its own copy."""
    state, wid, _, entry = approved(tmp_path)
    cohort.create(state, COHORT, wid, cohort_folder(tmp_path), entry)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "docker").write_text(FAKE_DOCKER.format(log=tmp_path / "docker.log"))
    (bin_dir / "docker").chmod(0o755)
    run = Cohorted(state, tmp_path / "docker.log", bin_dir)
    yield run
    for harness in run.harnesses.values():
        end(harness.procs)


def wait_for(check, timeout: float = 60):
    deadline = time.monotonic() + timeout
    while True:
        value = check()
        if value:
            return value
        assert time.monotonic() < deadline, "timed out waiting for the audit"
        time.sleep(0.05)


def snap(state: Path, aid: str) -> dict:
    return audit_run.get(state, aid)


def terminal(state: Path, aid: str):
    value = audit_run.get(state, aid)
    return value if value["status"] in TERMINAL else None


def receipt_file(state: Path, aid: str) -> dict:
    return evidence.read_json(state / "audits" / aid / "receipt.json")


def run_dir(audits: Audits, aid: str) -> Path:
    return audit_run.run_directory(audits.state, audits.copy, aid)


def all_events(state: Path, aid: str) -> list[dict]:
    return audit_run.events(state, aid, 0, 1000)["events"]


def positions(state: Path, aid: str) -> list[int]:
    return [event["position"] for event in all_events(state, aid) if event["type"] == "queue"]


def alive(pid: int) -> bool:
    out = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(out) and not out.startswith("Z")


def test_completed_audit_records_the_composition_and_the_child_group(audits):
    proc = audits.create(AID, "complete")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "completed" and done["exitCode"] == 0
    stored = receipt_file(audits.state, AID)
    composition = (run_dir(audits, AID) / "composition.json").read_bytes()
    assert stored["compositionDigest"] == canonical.digest(composition) == done["compositionDigest"]
    assert stored["runDir"] == str(run_dir(audits, AID))
    assert stored["pid"] == stored["pgid"] == proc.pid
    assert stored["startedAt"] <= stored["finishedAt"]
    assert proc.wait(timeout=10) == 0


def test_two_audits_run_in_reservation_order_and_the_second_starts_after_the_first(audits):
    audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    audits.create(OTHER, "complete")
    wait_for(lambda: positions(audits.state, OTHER) == [2])
    time.sleep(1)
    waiting = snap(audits.state, OTHER)
    assert waiting["status"] == "queued" and waiting["queuePosition"] == 2
    audit_run.cancel(audits.state, AID)
    second = wait_for(lambda: terminal(audits.state, OTHER))
    first = terminal(audits.state, AID)
    assert first["status"] == "canceled"
    assert second["status"] == "completed" and second["startedAt"] >= first["finishedAt"]
    assert positions(audits.state, OTHER) == [2, 1]
    assert_ordered(all_events(audits.state, OTHER))
    assert_handover(all_events(audits.state, AID), all_events(audits.state, OTHER))


def test_events_are_ordered_for_every_kind_of_run(audits):
    for aid, mode, backend, cap in ((AID, "complete", "codex", None), (OTHER, "plan", "codex", None),
                                    (THIRD, "cap", "responses", 2.0), ("a" * 32, "time", "codex", None),
                                    ("b" * 32, "fail", "codex", None)):
        audits.create(aid, mode, backend=backend, cost_cap=cap)
        wait_for(lambda aid=aid: terminal(audits.state, aid))
        assert_ordered(all_events(audits.state, aid))
    complete = all_events(audits.state, AID)
    assert [event["name"] for event in complete if event["type"] == "phase"] == [
        "waiting_for_runner", "preflight", "snapshot", "session", "report", "finished"]
    assert complete[-1]["type"] == "exit" and {key: complete[-1][key] for key in ("code", "status", "stop")} == {
        "code": 0, "status": "completed", "stop": None}


def test_events_pages_follow_after(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    everything = audit_run.events(audits.state, AID, 0, 1000)
    events = everything["events"]
    seqs = [event["seq"] for event in events]
    assert seqs == list(range(1, len(seqs) + 1))
    finished = next(i for i, event in enumerate(events) if event.get("name") == "finished")
    assert max(i for i, event in enumerate(events) if event["type"] == "job") < finished
    assert everything["done"] is True and everything["next"] == seqs[-1]
    first = audit_run.events(audits.state, AID, 0, 2)
    assert [event["seq"] for event in first["events"]] == [1, 2] and first["done"] is False
    rest = audit_run.events(audits.state, AID, first["next"], 1000)
    assert [event["seq"] for event in rest["events"]] == seqs[2:] and rest["done"] is True
    beyond = audit_run.events(audits.state, AID, seqs[-1])
    assert beyond == {"events": [], "next": seqs[-1], "done": True}


def test_the_run_log_has_one_line_per_phase_job_and_queue_event_and_the_child_output(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    text = (audits.state / "audits" / AID / "run.log").read_text()
    lines = text.splitlines()
    assert "stub: model run starts" in lines and "stub: a warning" in lines
    marked = [event for event in all_events(audits.state, AID) if event["type"] in ("phase", "job", "queue")]
    assert len(RUN_LOG_LINE.findall(text)) == len(marked)
    assert next(line for line in lines if RUN_LOG_LINE.match(line)).endswith(" phase waiting_for_runner")
    assert any(re.fullmatch(r"\d\d:\d\d:\d\dZ queue 1", line) for line in lines)
    assert any(re.fullmatch(r"\d\d:\d\d:\d\dZ job XCHG-002 fas succeeded \(attempt 1\)", line) for line in lines)
    assert any(re.fullmatch(r"\d\d:\d\d:\d\dZ phase finished", line) for line in lines)


def test_snapshot_folds_jobs_usage_and_exit_into_the_fixture_shape(audits):
    audits.create(AID, "complete")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["jobs"] == [{"jobId": "job-1", "kind": "fas", "role": "reviewer", "loop": "scl", "item": "XCHG-002",
                             "status": "succeeded", "attempt": 1}]
    assert done["usage"] == {"tokens": 120, "calls": 2, "failed": 0,
                             "elapsedSeconds": done["usage"]["elapsedSeconds"], "limitSeconds": 1800,
                             "spent": None, "cap": None}
    assert done["exit"] == {"code": 0, "status": "completed", "stop": None}
    assert done["backend"] == "codex" and done["costCap"] is None
    assert "queuePosition" not in done and "error" not in done and "logTail" not in done


def test_a_responses_run_reports_dollars_and_null_tokens_and_is_a_cost_cap_stop(audits):
    audits.create(AID, "cap", backend="responses", cost_cap=2.0)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["usage"] == {"tokens": None, "calls": 2, "failed": 0,
                             "elapsedSeconds": done["usage"]["elapsedSeconds"], "limitSeconds": 1800,
                             "spent": 0.25, "cap": 2.0}
    assert done["exit"] == {"code": 3, "status": "completed", "stop": "cost cap"}
    assert done["backend"] == "responses" and done["costCap"] == 2.0
    assert set(done) == set(FIXTURE["auditCompletedCostCap"])
    assert all_events(audits.state, AID)[-3]["spent"] == 0.25


def test_queued_snapshot_has_the_fixture_shape_and_its_position(audits):
    blocker = audits.block()
    owner = audits.reserve(AID)
    queued = snap(audits.state, AID)
    assert queued["status"] == "queued" and queued["queuePosition"] == 2
    assert set(queued) == set(FIXTURE["auditQueuedPosition"])
    os.close(owner)
    os.close(blocker)


def test_an_audit_whose_owner_lock_is_held_is_never_marked_interrupted(audits):
    owner = audits.reserve(AID)
    assert audit_run.get(audits.state, AID)["status"] == "queued"
    assert audit_run.get(audits.state, AID)["status"] == "queued"
    os.close(owner)
    stopped = audit_run.get(audits.state, AID)
    assert stopped["status"] == "interrupted" and stopped["error"] == audit_run.INTERRUPTED


def test_a_killed_child_is_reconciled_to_interrupted(audits):
    proc = audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    os.kill(proc.pid, signal.SIGKILL)
    proc.wait(timeout=10)
    stopped = audit_run.get(audits.state, AID)
    assert stopped["status"] == "interrupted" and stopped["error"] == audit_run.INTERRUPTED
    assert set(stopped) == {"auditId", "workspaceId", "status", "createdAt", "startedAt", "finishedAt", "seconds",
                            "backend", "costCap", "error", "approval", "campaignId", "run", "againOf", "phase", "jobs",
                            "usage", "logTail"}
    assert receipt_file(audits.state, AID)["status"] == "interrupted"


def test_reconcile_gives_an_orphaned_run_the_message_its_caller_passes(audits):
    owner = audits.reserve(AID)
    os.close(owner)  # no child holds owner.lock, so the queued run is orphaned
    message = "Mentat stopped before the run finished; resume the session"
    stopped = audit_run.snapshot(audits.state / "audits" / AID, interrupted=message)
    assert stopped["status"] == "interrupted" and stopped["error"] == message
    assert receipt_file(audits.state, AID)["error"] == message


def test_sigkill_of_the_child_ends_its_grandchild_and_its_containers_through_the_reaper(audits):
    proc = audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    pid_file = audits.state / f"{AID}.grandchild"  # written by the child just after it reports running
    grandchild = int(wait_for(lambda: pid_file.exists() and pid_file.read_text() or None))
    assert alive(grandchild)
    os.kill(proc.pid, signal.SIGKILL)
    proc.wait(timeout=10)
    wait_for(lambda: not alive(grandchild), timeout=5)
    assert audit_run.get(audits.state, AID)["status"] == "interrupted"
    label = f"label=org.hypertrial.mentat.owner_pid={proc.pid}"
    wait_for(lambda: audits.docker_log.exists() and "rm -f -v abc123" in audits.docker_log.read_text(), timeout=10)
    assert label in audits.docker_log.read_text()  # the ps that listed the owner's containers, then the removal


def test_cancel_signals_the_group_once_and_the_audit_ends_canceled(audits):
    proc = audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    first = audit_run.cancel(audits.state, AID)
    assert first["status"] in ("cancel_requested", "canceled")
    stamp = receipt_file(audits.state, AID)["cancelRequestedAt"]
    again = audit_run.cancel(audits.state, AID)
    assert again["status"] in ("cancel_requested", "canceled")
    assert receipt_file(audits.state, AID)["cancelRequestedAt"] == stamp
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "canceled" and done["exitCode"] == 130
    assert done["exit"] == {"code": 130, "status": "canceled", "stop": "interrupted"}
    assert proc.wait(timeout=10) == 130
    assert (audits.state / f"{AID}.signals").read_text().count("SIGINT") == 1
    assert "Traceback" not in (audits.state / "audits" / AID / "run.log").read_text()
    assert_ordered(all_events(audits.state, AID))
    assert audit_run.cancel(audits.state, AID)["status"] == "canceled"  # a terminal audit is unchanged


def test_cancel_while_queued_settles_canceled_without_running(audits):
    audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    audits.create(OTHER, "complete")
    wait_for(lambda: positions(audits.state, OTHER) == [2])
    audit_run.cancel(audits.state, OTHER)
    queued = wait_for(lambda: terminal(audits.state, OTHER))
    assert queued["status"] == "canceled" and queued["exitCode"] == 130 and "startedAt" not in queued
    assert queued["exit"] == {"code": 130, "status": "canceled", "stop": "interrupted"}
    assert not run_dir(audits, OTHER).exists()
    assert not (audits.state / f"{OTHER}.signals").exists()  # a queued audit is never signalled
    assert_ordered(all_events(audits.state, OTHER))
    audits.procs[1].wait(timeout=10)
    assert runqueue.position(receipt_file(audits.state, OTHER)["queueSeq"]) is None  # its ticket is gone
    audit_run.cancel(audits.state, AID)
    wait_for(lambda: terminal(audits.state, AID))


def test_a_cancel_that_arrives_before_the_child_queues_ends_canceled_without_a_signal(audits):
    blocker = audits.block()
    audits.create(AID, "complete")
    audit_run.cancel(audits.state, AID)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "canceled" and done["exitCode"] == 130
    assert done["exit"] == {"code": 130, "status": "canceled", "stop": "interrupted"}
    assert not (audits.state / f"{AID}.signals").exists()
    assert "Traceback" not in (audits.state / "audits" / AID / "run.log").read_text()
    assert audits.procs[0].wait(timeout=10) == 130
    os.close(blocker)


def test_a_sigint_during_the_final_writes_is_ignored_and_the_queue_turn_is_held_until_they_end(audits):
    audits.create(AID, "late")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "completed" and done["exitCode"] == 0
    assert not (audits.state / f"{AID}.signals").exists()
    assert not (audits.state / "settle-free").exists()
    assert "Traceback" not in (audits.state / "audits" / AID / "run.log").read_text()
    assert audits.procs[0].wait(timeout=10) == 0


@pytest.mark.parametrize("mode, backend, code, status, stop", [
    ("plan", "codex", 3, "completed", "plan limit"),
    ("cap", "responses", 3, "completed", "cost cap"),
    ("time", "codex", 3, "completed", "time limit"),
    ("fail", "codex", 2, "failed", "failed"),
])
def test_exit_codes_and_cost_json_reasons_map_to_terminal_states_and_stops(audits, mode, backend, code, status, stop):
    audits.create(AID, mode, backend=backend, cost_cap=2.0 if backend == "responses" else None)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == status and done["exitCode"] == code and done["exit"]["stop"] == stop
    assert receipt_file(audits.state, AID)["stop"] == stop


def test_a_scope_edit_after_approval_fails_the_audit_before_it_runs(audits):
    proc = audits.create(AID, "complete", edited=True)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "failed" and done["error"] == audit_run.SCOPE_CHANGED and done["exitCode"] == 2
    assert done["exit"] == {"code": 2, "status": "failed", "stop": "failed"}
    assert not run_dir(audits, AID).exists()
    assert proc.wait(timeout=10) == 2


def test_result_has_the_fixture_shape_and_each_rule_carries_its_statement(audits):
    audits.create(AID, "complete")
    done = wait_for(lambda: terminal(audits.state, AID))
    result = audit_run.result(audits.state, AID)
    expected = FIXTURE["auditResult"]
    assert set(expected) <= set(result)  # the S1 example is a subset of the H3 result
    assert set(result["rules"][0]) == set(expected["rules"][0]) - {"decision"}
    assert result["rules"][0]["statement"] == STATEMENT and result["rules"][0]["status"] == "violation"
    assert result["compositionDigest"] == done["compositionDigest"]
    assert result["scopeDigest"] == SCOPE_DIGEST


def test_result_carries_the_campaign_run_report_digest_and_questions_of_report_json(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    result = audit_run.result(audits.state, AID)
    expected = FIXTURE["auditResultWithQuestions"]
    assert set(result) == set(expected) | {"carried"}
    assert result["carried"] is None and result["campaignId"] == CAMPAIGN and result["run"] == 1
    assert result["reportDigest"] == expected["reportDigest"]
    assert result["questions"] == [{key: item[key] for key in ("questionId", "question", "source", "requirementId")}
                                   for item in expected["questions"]]


def test_result_shows_the_statement_the_audit_ran_against_after_the_scope_changed(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    (audits.state / "workspaces" / WID).mkdir(parents=True)  # the workspace's scope no longer has the obligation
    (audits.state / "workspaces" / WID / "scope.json").write_bytes(canonical.json_bytes({"obligations": []}))
    assert audit_run.result(audits.state, AID)["rules"][0]["statement"] == STATEMENT


def test_result_refuses_a_run_whose_approved_scope_does_not_match_its_composition(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    (run_dir(audits, AID) / "audit-scope.json").write_bytes(b'{"obligations":[]}\n')
    with pytest.raises(workspace.WorkspaceError) as caught:
        audit_run.result(audits.state, AID)
    assert caught.value.code == "internal" and "does not match" in str(caught.value)


def test_result_before_a_composition_exists_says_no_results_yet(audits):
    audits.create(AID, "fail")
    wait_for(lambda: terminal(audits.state, AID))
    with pytest.raises(workspace.WorkspaceError) as caught:
        audit_run.result(audits.state, AID)
    assert caught.value.code == "invalid_request" and str(caught.value) == "No results yet"


def test_a_completed_run_carries_its_checkpoint_fas_and_specs_before_its_snapshot_can_be_pruned(audits):
    audits.create(AID, "complete")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "completed" and receipt_file(audits.state, AID)["reviewed"] is True
    reviewed = audits.state / "audits" / AID / "reviewed"
    manifest = json.loads((reviewed / "manifest.json").read_text())
    composition = json.loads((run_dir(audits, AID) / "composition.json").read_text())
    assert manifest["version"] == 2 and manifest["checkpoint"] == composition["checkpoint"]
    assert [item["path"] for item in manifest["files"]] == [".mentat/fas.json", SPEC]
    for item in manifest["files"]:
        content = (reviewed / item["sha256"]).read_bytes()
        assert canonical.digest(content) == item["sha256"] and len(content) == item["bytes"]
    assert (reviewed / manifest["files"][1]["sha256"]).read_bytes() == b"# Engine\n"
    fas = json.loads((reviewed / manifest["files"][0]["sha256"]).read_bytes())  # the base requirement, one mapped surface
    assert fas["requirements"] == [{"id": REQUIREMENT, "spec_path": SPEC, "statement": "original"}]
    assert fas["surfaces"] == [{"path": "src/engine.py", "status": "mapped", "requirement_ids": [REQUIREMENT]}]
    assert fas["claims"] == []
    shutil.rmtree(run_dir(audits, AID))  # the snapshot is gone; the carried copies are not
    assert (reviewed / manifest["files"][0]["sha256"]).is_file()


@pytest.mark.parametrize("mode", ["unreviewed", "badpath"])
def test_a_carry_that_is_refused_writes_nothing_and_the_run_stays_completed(audits, mode):
    audits.create(AID, mode)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "completed" and done["exitCode"] == 0
    assert receipt_file(audits.state, AID)["reviewed"] is False
    assert not (audits.state / "audits" / AID / "reviewed").exists()


def test_a_run_without_a_checkpoint_carries_nothing_and_has_no_reviewed_field(audits):
    audits.create(AID, "nocheckpoint")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "completed" and "reviewed" not in receipt_file(audits.state, AID)
    assert not (audits.state / "audits" / AID / "reviewed").exists()


def test_run_again_hands_the_child_the_feedback_the_answers_and_the_carried_fas(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    manifest = json.loads((audits.state / "audits" / AID / "reviewed" / "manifest.json").read_text())
    audits.create(OTHER, "complete", context=carried_from(audits.state, AID, OTHER))
    done = wait_for(lambda: terminal(audits.state, OTHER))
    assert done["status"] == "completed" and done["run"] == 2 and done["againOf"] == AID
    assert done["campaignId"] == CAMPAIGN
    fas = manifest["files"][0]
    assert audit_run.result(audits.state, OTHER)["carried"] == {"fromAudit": AID, "fasSha256": fas["sha256"]}
    recorded = json.loads((audits.state / f"{OTHER}.owner").read_text())
    assert recorded == {
        "feedback": {"XCHG-002": [FEEDBACK]},
        "answers": [{"questionId": "Q-3f9a1c2b7d", "question": "Is this intended?", "answer": "Yes."}],
        "overlay": {item["path"]: item["sha256"] for item in manifest["files"]},
    }


def test_an_owner_context_whose_carried_path_is_not_a_safe_relative_path_is_refused(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    context = carried_from(audits.state, AID, OTHER)
    context["carried"]["files"][0]["path"] = "openspec/specs/../spec.md"  # matches the carried grammar, not a safe path
    path = audits.state / "audits" / OTHER
    path.mkdir()
    raw = canonical.json_bytes(context)
    (path / "owner-context.json").write_bytes(raw)
    assert audit_run._owner_context(audits.state, path, {"ownerContextDigest": canonical.digest(raw)}) is None


@pytest.mark.parametrize("damage", ["owner-context", "carried-bytes", "carried-missing", "manifest-version-1"])
def test_an_owner_context_that_does_not_match_its_receipt_fails_before_the_model_run(audits, damage):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    context = carried_from(audits.state, AID, OTHER)
    owner = audits.reserve(OTHER, context=context)
    carried = audits.state / "audits" / AID / "reviewed" / context["carried"]["files"][0]["sha256"]
    if damage == "owner-context":
        (audits.state / "audits" / OTHER / "owner-context.json").write_bytes(canonical.json_bytes({**context, "run": 3}))
    elif damage == "carried-bytes":
        carried.write_bytes(b"edited")
    elif damage == "manifest-version-1":  # a Run Again queued before the carry became version 2
        manifest = audits.state / "audits" / AID / "reviewed" / "manifest.json"
        manifest.write_bytes(canonical.json_bytes({**evidence.read_json(manifest), "version": 1}))
    else:
        carried.unlink()
    proc = audits.spawn(OTHER, "complete", owner)
    done = wait_for(lambda: terminal(audits.state, OTHER))
    assert done["status"] == "failed" and done["error"] == audit_run.OWNER_MISMATCH and done["exitCode"] == 2
    assert proc.wait(timeout=10) == 2
    assert not (audits.state / f"{OTHER}.owner").exists()  # local_command never ran
    assert not run_dir(audits, OTHER).exists()


def seed(state: Path, aid: str, wid: str, created: str, **fields) -> None:
    path = state / "audits" / aid
    path.mkdir(parents=True)
    receipt = {"version": 1, "auditId": aid, "workspaceId": wid, "copy": "/unused", "seconds": 60,
               "backend": "codex", "costCap": None, "queueSeq": 1, "createdAt": created, "status": "completed",
               "finishedAt": created, "approval": {"requestId": "r", "entryDigest": "a" * 64, "subjectDigest": "e" * 64},
               "subject": subject(wid), "campaignId": CAMPAIGN, "run": 1, "againOf": None, **fields}
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt))


def test_list_filters_by_workspace_and_lists_the_newest_first(tmp_path):
    state = tmp_path / "state"
    for wid in (WID, OTHER_WID):
        evidence.write_record(workspace.record_path(state, wid), b"{}")
    seed(state, AID, WID, "2026-12-07T09:00:00+00:00")
    seed(state, OTHER, WID, "2026-12-07T10:00:00+00:00")
    seed(state, THIRD, OTHER_WID, "2026-12-07T11:00:00+00:00")
    assert [item["auditId"] for item in audit_run.list(state, WID)] == [OTHER, AID]
    assert audit_run.list(state, OTHER_WID)[0]["auditId"] == THIRD
    with pytest.raises(workspace.WorkspaceError) as unknown:
        audit_run.list(state, "00000000-0000-4000-8000-000000000000")
    with pytest.raises(workspace.WorkspaceError) as malformed:
        audit_run.list(state, "../escape")
    assert unknown.value.code == malformed.value.code == "not_found"


def test_list_and_members_skip_cohort_receipts(tmp_path):
    state = tmp_path / "state"
    evidence.write_record(workspace.record_path(state, WID), b"{}")
    seed(state, AID, WID, "2026-12-07T09:00:00+00:00")
    seed(state, OTHER, WID, "2026-12-07T10:00:00+00:00", cohortId=COHORT, slot="control", campaignId=None, run=None)
    assert [item["auditId"] for item in audit_run.list(state, WID)] == [AID]
    assert [item["auditId"] for item in audit_run.members(state, WID, CAMPAIGN)] == [AID]


def test_members_reads_every_receipt_of_the_campaign_while_list_stops_at_100(tmp_path):
    state = tmp_path / "state"
    evidence.write_record(workspace.record_path(state, WID), b"{}")
    for n in range(1, 102):
        seed(state, f"{n:032x}", WID, f"2026-12-07T09:{n // 60:02d}:{n % 60:02d}+00:00")
    assert len(audit_run.list(state, WID)) == 100
    assert len(audit_run.members(state, WID, CAMPAIGN)) == 101
    assert audit_run.members(state, WID, "f" * 64) == []


def carry_repo(tmp_path: Path, specs: dict[str, bytes]) -> tuple[Path, str, str]:
    """A snapshot repository as a completed run leaves it: a base commit whose FAS cites each spec, then a checkpoint
    commit whose FAS adds one surface. Returns (repo, base, checkpoint)."""
    base_fas = {"schema_version": 1, "claims": [], "surfaces": [],
                "requirements": [{"id": REQUIREMENT, "spec_path": name} for name in specs]}
    checkpoint_fas = {**base_fas, "surfaces": [{"path": "src/engine.py", "status": "unexamined", "requirement_ids": []}]}
    repo = tmp_path / "repo"
    base = _commit(repo, {".mentat/fas.json": canonical.json_bytes(base_fas), **specs})
    return repo, base, _commit(repo, {".mentat/fas.json": canonical.json_bytes(checkpoint_fas)})


@pytest.mark.parametrize("count, carried", [(31, True), (32, False)])  # with the FAS, 32 files is the limit
def test_a_carry_takes_at_most_32_files(tmp_path, count, carried):
    repo, base, checkpoint = carry_repo(tmp_path, {f"openspec/specs/s{n}/spec.md": b"# S\n" for n in range(count)})
    path = tmp_path / "audit"
    path.mkdir()
    assert audit_run._carry(path, repo, base, checkpoint) is carried
    assert (path / "reviewed").is_dir() is carried


@pytest.mark.parametrize("size, carried", [(1_000_000, True), (1_000_001, False)])  # gitio's committed-file limit
def test_a_carried_file_is_at_most_the_committed_file_limit(tmp_path, size, carried):
    repo, base, checkpoint = carry_repo(tmp_path, {SPEC: b"x" * size})
    path = tmp_path / "audit"
    path.mkdir()
    assert audit_run._carry(path, repo, base, checkpoint) is carried
    assert (path / "reviewed").is_dir() is carried


def test_a_carry_refuses_a_spec_path_that_is_not_a_safe_relative_path(tmp_path):
    repo, base, checkpoint = carry_repo(tmp_path, {"openspec/specs/../spec.md": b"# Engine\n"})
    path = tmp_path / "audit"
    path.mkdir()
    assert audit_run._carry(path, repo, base, checkpoint) is False
    assert list(path.iterdir()) == []


def test_a_carry_that_fails_midway_leaves_no_reviewed_directory(tmp_path, monkeypatch):
    repo, base, checkpoint = carry_repo(tmp_path, {SPEC: b"# Engine\n"})
    path = tmp_path / "audit"
    path.mkdir()
    write = evidence.write_record

    def fail_on_manifest(target, data, **options):
        if target.name == "manifest.json":
            raise OSError("disk full")
        write(target, data, **options)

    monkeypatch.setattr(evidence, "write_record", fail_on_manifest)
    assert audit_run._carry(path, repo, base, checkpoint) is False
    assert list(path.iterdir()) == []  # no reviewed/ and no reviewed.partial


def test_a_carry_keeps_only_the_checkpoint_mappings_to_base_requirements_and_validates(tmp_path):
    areas = ["product", "functional", "nonfunctional", "architecture", "data-api", "acceptance"]
    ids = [str(uuid.UUID(int=n)) for n in range(1, 8)]  # six base requirements and one the checkpoint adds
    requirements = [{"id": rid, "area": area, "origin": "intended", "statement": f"{area} statement", "spec_path": SPEC}
                    for rid, area in zip(ids[:6], areas, strict=True)]
    spec = "# Engine\n" + "".join(f"<!-- {rid} -->\n" for rid in ids[:6])
    base = {"schema_version": 1, "requirements": requirements[:6], "claims": [], "surfaces": []}
    revised = {**requirements[0], "statement": "a revised statement"}  # a checkpoint revision is not carried
    checkpoint = {"schema_version": 1, "requirements": [revised, *requirements[1:]],
                  "claims": [{"id": str(uuid.UUID(int=99)), "requirement_ids": [ids[1]], "statement": "a claim",
                              "assumptions": []}],
                  "surfaces": [
                      {"path": "src/a.py", "status": "mapped", "requirement_ids": [ids[0], ids[6]], "note": "seen"},
                      {"path": "src/b.py", "status": "mapped", "requirement_ids": [ids[6]]},
                      {"path": "src/c.py", "status": "gap", "requirement_ids": [], "note": "contradicts"},
                      {"path": "src/d.py", "status": "mapped", "requirement_ids": []},
                      {"path": "src/e.py", "status": "unsupported", "requirement_ids": [ids[1]]},
                  ]}
    repo = tmp_path / "repo"
    base_rev = _commit(repo, {".mentat/fas.json": canonical.json_bytes(base), SPEC: spec.encode()})
    checkpoint_rev = _commit(repo, {".mentat/fas.json": canonical.json_bytes(checkpoint),
                                    SPEC: (spec + "<!-- an observation made at the checkpoint -->\n").encode()})
    path = tmp_path / "audit"
    path.mkdir()
    assert audit_run._carry(path, repo, base_rev, checkpoint_rev) is True
    manifest = json.loads((path / "reviewed" / "manifest.json").read_text())
    assert manifest["version"] == 2 and manifest["checkpoint"] == checkpoint_rev
    fas = next(item["sha256"] for item in manifest["files"] if item["path"] == ".mentat/fas.json")
    carried = json.loads((path / "reviewed" / fas).read_bytes())
    assert (path / "reviewed" / next(item["sha256"] for item in manifest["files"] if item["path"] == SPEC)).read_bytes() \
        == spec.encode()  # the base spec, not the checkpoint's
    assert carried == {"schema_version": 1, "requirements": requirements[:6], "claims": [], "surfaces": [
        {"path": "src/a.py", "status": "mapped", "requirement_ids": [ids[0]]},
        {"path": "src/b.py", "status": "unexamined", "requirement_ids": []},
        {"path": "src/c.py", "status": "unexamined", "requirement_ids": []},
        {"path": "src/d.py", "status": "unexamined", "requirement_ids": []},
        {"path": "src/e.py", "status": "unexamined", "requirement_ids": []},
    ]}
    check = tmp_path / "check"  # the carried files, laid out as the repository they name
    (check / ".mentat").mkdir(parents=True)
    (check / ".mentat" / "fas.json").write_bytes((path / "reviewed" / fas).read_bytes())
    (check / SPEC).parent.mkdir(parents=True)
    (check / SPEC).write_bytes(spec.encode())
    assert validate_specification(check, tracked=[row["path"] for row in carried["surfaces"]])["requirements"] == requirements[:6]


@pytest.mark.parametrize("changed", [False, True])
def test_an_unmapped_checkpoint_row_keeps_the_base_mapping_only_for_an_identical_blob(tmp_path, changed):
    requirement = {"id": str(uuid.UUID(int=1)), "area": "product", "origin": "intended", "statement": "a statement",
                   "spec_path": SPEC}
    spec = f"# Engine\n<!-- {requirement['id']} -->\n"
    base = {"schema_version": 1, "requirements": [requirement], "claims": [], "surfaces": [
        {"path": "src/a.py", "status": "mapped", "requirement_ids": [requirement["id"]]},
        {"path": "src/g.py", "status": "mapped", "requirement_ids": [requirement["id"]]}]}
    checkpoint = {"schema_version": 1, "requirements": [requirement], "claims": [], "surfaces": [
        {"path": "src/a.py", "status": "unexamined", "requirement_ids": []},
        {"path": "src/g.py", "status": "gap", "requirement_ids": [], "note": "contradicts"}]}
    repo = tmp_path / "repo"
    base_rev = _commit(repo, {".mentat/fas.json": canonical.json_bytes(base), SPEC: spec.encode(),
                              "src/a.py": b"print(1)\n", "src/g.py": b"print(3)\n"})
    checkpoint_rev = _commit(repo, {".mentat/fas.json": canonical.json_bytes(checkpoint),
                                    "src/a.py": b"print(2)\n" if changed else b"print(1)\n",
                                    "src/g.py": b"print(3)\n"})
    path = tmp_path / "audit"
    path.mkdir()
    assert audit_run._carry(path, repo, base_rev, checkpoint_rev) is True
    manifest = json.loads((path / "reviewed" / "manifest.json").read_text())
    fas = next(item["sha256"] for item in manifest["files"] if item["path"] == ".mentat/fas.json")
    carried = json.loads((path / "reviewed" / fas).read_bytes())
    expected = "unexamined" if changed else "mapped"
    assert carried["surfaces"] == [
        {"path": "src/a.py", "status": expected, "requirement_ids": [] if changed else [requirement["id"]]},
        {"path": "src/g.py", "status": "unexamined", "requirement_ids": []},  # the gap row gets no base mapping; it carries as unexamined
    ]
    gap = {"path": "src/g.py", "status": "gap", "requirement_ids": [], "note": "contradicts"}
    assert audit_run._kept_mapping(repo, base_rev, checkpoint_rev, gap, base["surfaces"][1]) == gap


def test_a_carry_refuses_a_base_requirement_whose_spec_is_the_fas_itself(tmp_path):
    base_fas = {"schema_version": 1, "claims": [], "surfaces": [],
                "requirements": [{"id": REQUIREMENT, "spec_path": ".mentat/fas.json"}]}
    repo = tmp_path / "repo"
    base = _commit(repo, {".mentat/fas.json": canonical.json_bytes(base_fas)})
    checkpoint = _commit(repo, {".mentat/fas.json": canonical.json_bytes(
        {**base_fas, "surfaces": [{"path": "src/engine.py", "status": "unexamined", "requirement_ids": []}]})})
    path = tmp_path / "audit"
    path.mkdir()
    assert audit_run._carry(path, repo, base, checkpoint) is False
    assert list(path.iterdir()) == []


def test_list_returns_summaries_and_never_reads_progress(tmp_path):
    state = tmp_path / "state"
    evidence.write_record(workspace.record_path(state, WID), b"{}")
    seed(state, AID, WID, "2026-12-07T09:00:00+00:00")
    (state / "audits" / AID / "progress.jsonl").write_text("not json\n")  # would fail any snapshot
    summary = audit_run.list(state, WID)[0]
    assert set(summary) == {"auditId", "workspaceId", "status", "createdAt", "seconds", "finishedAt", "approval",
                            "backend", "costCap", "campaignId", "run", "againOf"}
    assert summary["status"] == "completed" and summary["approval"] == receipt_file(state, AID)["approval"]


def test_active_lists_the_queued_and_running_audits_and_reconciles_the_rest(audits):
    seed(audits.state, AID, WID, "2026-12-07T09:00:00+00:00")  # completed
    gone = audits.reserve(OTHER)  # queued, and its owner is about to end
    os.close(gone)
    owner = audits.reserve(THIRD)  # queued, and its owner is alive
    assert audit_run.active(audits.state) == [THIRD]
    assert receipt_file(audits.state, OTHER)["status"] == "interrupted"
    os.close(owner)


def test_status_gives_the_notification_fields_and_the_log_and_progress_sizes(audits):
    owner = audits.reserve(AID)
    (audits.state / "audits" / AID / "run.log").write_bytes(b"abc\n")
    (audits.state / "audits" / AID / "progress.jsonl").write_bytes(b"{}\n{}\n")
    assert audit_run.status(audits.state, AID) == {"auditId": AID, "workspaceId": WID, "status": "queued",
                                                  "progressBytes": 6, "logBytes": 4}
    os.close(owner)


def page_log(audits: Audits, text: bytes, *, terminal_audit: bool) -> int | None:
    """A run.log for AID, with its audit terminal (its owner gone) or still active (its owner held, returned to close)."""
    if terminal_audit:
        seed(audits.state, AID, WID, "2026-12-07T09:00:00+00:00")
        held = None
    else:
        held = audits.reserve(AID)
    (audits.state / "audits" / AID / "run.log").write_bytes(text)
    return held


LOG = b"aaa\nbbbb\ncc\n"  # 12 bytes; newlines at 3, 8 and 11


def test_a_terminal_log_pages_whole_from_the_start_or_from_an_offset(audits):
    page_log(audits, LOG, terminal_audit=True)
    everything = audit_run.log(audits.state, AID)
    assert everything == {"text": LOG.decode(), "next": 12, "size": 12, "done": True}
    assert audit_run.log(audits.state, AID, 5, 65536) == {"text": "bbb\ncc\n", "next": 12, "size": 12, "done": True}
    assert audit_run.log(audits.state, AID, 5, 4) == {"text": "bbb\n", "next": 9, "size": 12, "done": False}


def test_a_tail_window_that_starts_mid_line_begins_after_its_first_newline(audits):
    page_log(audits, LOG, terminal_audit=True)
    assert audit_run.log(audits.state, AID, limit=8) == {"text": "bbbb\ncc\n", "next": 12, "size": 12, "done": True}
    assert audit_run.log(audits.state, AID, limit=6) == {"text": "cc\n", "next": 12, "size": 12, "done": True}
    assert audit_run.log(audits.state, AID, limit=2)["text"] == ""  # no newline in the window: complete at its end


def test_an_active_log_is_cut_back_to_its_last_newline(audits):
    held = page_log(audits, LOG, terminal_audit=False)
    assert audit_run.log(audits.state, AID, 0) == {"text": LOG.decode(), "next": 12, "size": 12, "done": False}
    assert audit_run.log(audits.state, AID, 2, 5) == {"text": "a\n", "next": 4, "size": 12, "done": False}
    assert audit_run.log(audits.state, AID, 12) == {"text": "", "next": 12, "size": 12, "done": False}
    os.close(held)


def test_an_active_log_with_no_newline_returns_the_whole_window_and_advances(audits):
    held = page_log(audits, b"abc", terminal_audit=False)
    assert audit_run.log(audits.state, AID, 0) == {"text": "abc", "next": 3, "size": 3, "done": False}
    assert audit_run.log(audits.state, AID, limit=2) == {"text": "bc", "next": 3, "size": 3, "done": False}
    os.close(held)


def test_a_terminal_log_keeps_an_unterminated_tail_when_the_window_has_no_newline(audits):
    page_log(audits, b"abc", terminal_audit=True)
    assert audit_run.log(audits.state, AID, limit=2) == {"text": "bc", "next": 3, "size": 3, "done": True}
    assert audit_run.log(audits.state, AID, 0) == {"text": "abc", "next": 3, "size": 3, "done": True}


def test_a_log_is_read_as_utf8_with_replacement_and_a_missing_run_log_is_empty(audits):
    page_log(audits, b"h\xc3" + "héllo\n".encode(), terminal_audit=True)  # a torn character, then a whole line
    assert audit_run.log(audits.state, AID)["text"] == "h\ufffdhéllo\n"
    seed(audits.state, OTHER, WID, "2026-12-07T09:00:00+00:00")
    assert audit_run.log(audits.state, OTHER) == {"text": "", "next": 0, "size": 0, "done": True}


@pytest.mark.parametrize("after, limit", [(13, 10), (-1, 10), (True, 10), (0, 0), (0, 65537), (0, True)])
def test_bad_log_paging_is_invalid(audits, after, limit):
    page_log(audits, LOG, terminal_audit=True)
    with pytest.raises(workspace.WorkspaceError) as caught:
        audit_run.log(audits.state, AID, after, limit)
    assert caught.value.code == "invalid_request"


@pytest.mark.parametrize("bad", ["", "9C1E4F7A2B3D4E5F8A6B7C8D9E0F1A2B", "../../escape", "a" * 31, "g" * 32,
                                 "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b/x"])
def test_malformed_audit_ids_are_refused_before_any_path_is_built(tmp_path, bad):
    calls = (lambda: audit_run.get(tmp_path, bad), lambda: audit_run.cancel(tmp_path, bad),
             lambda: audit_run.result(tmp_path, bad), lambda: audit_run.events(tmp_path, bad),
             lambda: audit_run.log(tmp_path, bad), lambda: audit_run.status(tmp_path, bad))
    for call in calls:
        with pytest.raises(workspace.WorkspaceError) as caught:
            call()
        assert caught.value.code == "invalid_request"
    assert not (tmp_path / "audits").exists()


def test_an_unknown_audit_is_not_found_and_bad_event_paging_is_invalid(tmp_path):
    with pytest.raises(workspace.WorkspaceError) as unknown:
        audit_run.get(tmp_path, OTHER)
    assert unknown.value.code == "not_found"
    for call in (lambda: audit_run.log(tmp_path, OTHER), lambda: audit_run.status(tmp_path, OTHER)):
        with pytest.raises(workspace.WorkspaceError) as caught:
            call()
        assert caught.value.code == "not_found"
    for after, limit in ((-1, 10), (True, 10), (0, 0), (0, 1001), (0, True)):
        with pytest.raises(workspace.WorkspaceError) as caught:
            audit_run.events(tmp_path, AID, after, limit)
        assert caught.value.code == "invalid_request"


def test_the_child_cannot_import_the_journal_writer():
    code = "import sys, mentat.audit_run; print('\\n'.join(sys.modules))"
    loaded = subprocess.run([sys.executable, "-I", "-c", code], capture_output=True, text=True, check=True).stdout
    for name in ("mentat.decisions", "mentat.decision_store", "mentat.service", "mentat.bridge", "mentat.cli"):
        assert name not in loaded.split()


class _Rows:
    def __init__(self, rows):
        self.rows = rows

    def trial_session_id(self):
        return "session-1"

    def events(self, session_id, after=0, limit=100):
        return [row for row in self.rows if row["seq"] > after][:limit]


def test_store_events_fold_to_job_statuses(tmp_path):
    def row(seq, kind, **payload):
        return {"seq": seq, "kind": kind, "payload": payload}

    enqueued = {"loop": "scl", "role": "reviewer", "item_id": "XCHG-002", "input_digest": "x", "payload": {"kind": "fas"}}
    rows = [row(1, "job_enqueued", job_id="job-1", **enqueued),
            row(2, "job_claimed", job_id="job-1", attempt=1),
            row(3, "job_lease_expired", job_id="job-1", attempt=1, status="queued"),
            row(4, "job_claimed", job_id="job-1", attempt=2),
            row(5, "job_finished", job_id="job-1", attempt=2, status="failed"),
            row(6, "job_enqueued", job_id="job-2", **enqueued),
            row(7, "job_retry_limit", job_id="job-2"),
            row(8, "source_epoch_stale", job_id="job-2")]
    journal = audit_run.Journal(tmp_path / "progress.jsonl")
    progress = audit_run.Progress(journal, 1800)
    progress.attach(_Rows(rows), None)
    progress.close()
    jobs = [(line["jobId"], line["status"], line["attempt"])
            for line in map(json.loads, (tmp_path / "progress.jsonl").read_text().splitlines())
            if line["type"] == "job"]
    assert jobs == [("job-1", "queued", 0), ("job-1", "running", 1), ("job-1", "retrying", 1),
                    ("job-1", "running", 2), ("job-1", "failed", 2), ("job-2", "queued", 0),
                    ("job-2", "failed", 0), ("job-2", "stale", 0)]


def test_progress_follows_the_session_getter_and_reports_the_session_once(tmp_path):
    class Store(_Rows):
        def trial_session_id(self):  # a store with two sessions refuses this; the getter must be used instead
            raise ValueError("trial state contains multiple sessions")

    rows = [{"seq": 1, "kind": "job_enqueued", "payload": {
        "job_id": "job-1", "role": "reviewer", "loop": "scl", "item_id": "XCHG-002", "input_digest": "x",
        "payload": {"kind": "fas"}}}]
    session, seen = {"id": None}, []
    progress = audit_run.Progress(audit_run.Journal(tmp_path / "progress.jsonl"), 1800)
    progress.attach(Store(rows), None, session=lambda: session["id"], on_session=seen.append)
    session["id"] = "session-2"
    progress.close()  # the watcher has not polled yet, so this is the only poll
    assert seen == ["session-2"]
    assert [line["jobId"] for line in map(json.loads, (tmp_path / "progress.jsonl").read_text().splitlines())
            if line["type"] == "job"] == ["job-1"]


def test_the_journal_stops_at_the_line_limit_and_still_takes_usage_and_exit(tmp_path, monkeypatch):
    monkeypatch.setattr(audit_run, "_LINE_LIMIT", 5)
    journal = audit_run.Journal(tmp_path / "progress.jsonl")
    for _ in range(10):
        journal.emit("phase", name="session")
    journal.emit("usage", tokens=1, calls=0, failed=0, elapsedSeconds=0, limitSeconds=60, spent=None, cap=None)
    journal.emit("exit", code=0, status="completed", stop=None)
    lines = [json.loads(line) for line in (tmp_path / "progress.jsonl").read_text().splitlines()]
    assert [line["type"] for line in lines] == ["phase"] * 4 + ["truncated", "usage", "exit"]
    assert [line["seq"] for line in lines] == list(range(1, 8))


CONTROL = cohort.audit_id(COHORT, cohort.CONTROL)
CASE = cohort.audit_id(COHORT, SLOT_A)


def test_a_cohort_case_after_a_passing_control_runs_with_its_config_and_applied_files(cohorted):
    cohorted.create(cohort.CONTROL, "pass")
    proc = cohorted.create(SLOT_A, "complete")
    done = wait_for(lambda: terminal(cohorted.state, CASE))
    assert done["status"] == "completed" and done["exitCode"] == 0 and proc.wait(timeout=10) == 0
    assert done["campaignId"] is None and done["run"] is None
    assert audit_run.result(cohorted.state, CASE)["campaignId"] is None
    stored = receipt_file(cohorted.state, CASE)
    assert stored["cohortId"] == COHORT and stored["slot"] == SLOT_A and stored["againOf"] is None
    applied = cohorted.record["applied"]
    recorded = json.loads((cohorted.state / f"{CASE}.owner").read_text())
    assert recorded == {
        "feedback": {}, "answers": [], "config": applied["config"]["sha256"],
        "overlay": {item["path"]: item["sha256"] for item in applied["files"]},
    }


def test_a_cohort_owner_context_names_its_bytes_by_digest_and_refuses_damaged_ones(cohorted):
    state, applied = cohorted.state, cohorted.record["applied"]
    context = {"version": 1, "auditId": CASE, "cohortId": COHORT, "slot": SLOT_A, "suggestions": [], "answers": [],
               "carried": None, "applied": {"config": applied["config"]["sha256"], "files": applied["files"]}}
    raw = canonical.json_bytes(context)
    path = state / "audits" / CASE
    path.mkdir(parents=True)
    (path / "owner-context.json").write_bytes(raw)
    receipt = {"cohortId": COHORT, "ownerContextDigest": canonical.digest(raw)}
    owner = audit_run._owner_context(state, path, receipt)
    assert canonical.digest(owner.config) == applied["config"]["sha256"]
    assert {name: canonical.digest(content) for name, content in owner.overlay.items()} == \
        {item["path"]: item["sha256"] for item in applied["files"]}
    assert owner.feedback == {} and tuple(owner.answers) == ()
    (state / "cohorts" / COHORT / "files" / applied["config"]["sha256"]).write_bytes(b"edited")
    assert audit_run._owner_context(state, path, receipt) is None


def test_a_cohort_owner_context_that_does_not_match_its_receipt_fails_before_the_run(cohorted):
    cohorted.create(cohort.CONTROL, "pass")
    harness, aid, owner = cohorted.reserve(SLOT_A)
    path = cohorted.state / "audits" / aid
    context = evidence.read_json(path / "owner-context.json")
    (path / "owner-context.json").write_bytes(canonical.json_bytes({**context, "version": 2}))
    proc = harness.spawn(aid, "complete", owner)
    done = wait_for(lambda: terminal(cohorted.state, aid))
    assert done["status"] == "failed" and done["error"] == audit_run.OWNER_MISMATCH and done["exitCode"] == 2
    assert proc.wait(timeout=10) == 2
    assert not (cohorted.state / f"{aid}.owner").exists()  # local_command never ran
    assert not run_dir(harness, aid).exists()


def test_a_cohort_case_whose_copy_changed_settles_with_the_cohort_copy_message(cohorted):
    cohorted.create(cohort.CONTROL, "pass")
    harness, aid, owner = cohorted.reserve(SLOT_A)
    (harness.copy / "stray.txt").write_text("uncommitted\n")
    proc = harness.spawn(aid, "complete", owner)
    done = wait_for(lambda: terminal(cohorted.state, aid))
    assert done["status"] == "failed" and done["error"] == cohort.COPY_CHANGED and done["exitCode"] == 2
    assert proc.wait(timeout=10) == 2
    assert not run_dir(harness, aid).exists()


@pytest.mark.parametrize("control", ["failing", "failed", "canceled", "interrupted"])
def test_a_cohort_case_after_a_control_that_did_not_pass_is_canceled_and_never_runs(cohorted, control):
    state = cohorted.state
    if control == "canceled":  # queued behind a ticket of its own, so the cancel settles it before it runs
        blocker = cohorted.harness(cohort.CONTROL).block()
        cohorted.create(cohort.CONTROL, "complete")
        audit_run.cancel(state, CONTROL)
        wait_for(lambda: terminal(state, CONTROL))
        case_proc = cohorted.create(SLOT_A, "complete")
        os.close(blocker)
    elif control == "interrupted":  # killed while running: its receipt is reconciled to interrupted before the case
        control_proc = cohorted.create(cohort.CONTROL, "hang")
        wait_for(lambda: (state / f"{CONTROL}.grandchild").exists())
        control_proc.kill()
        control_proc.wait(timeout=10)
        assert audit_run.get(state, CONTROL)["status"] == "interrupted"
        case_proc = cohorted.create(SLOT_A, "complete")
    else:
        mode = {"failing": "complete", "failed": "fail"}[control]
        cohorted.create(cohort.CONTROL, mode)
        wait_for(lambda: terminal(state, CONTROL))
        case_proc = cohorted.create(SLOT_A, "complete")
    done = wait_for(lambda: terminal(state, CASE))
    assert done["status"] == "canceled" and done["exitCode"] == 130 and done["error"] == cohort.CONTROL_STOPPED
    assert case_proc.wait(timeout=10) == 130
    assert not (state / f"{CASE}.owner").exists()  # local_command.run was never called
    assert not run_dir(cohorted.harness(SLOT_A), CASE).exists()
