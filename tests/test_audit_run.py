"""The audit child and the audit reads: queue, receipts, events, cancel, reconcile, result shape and id checks.

The child is tests/audit_child_stub.py, which runs audit_run.main with the model run and the scope check replaced, so
no test calls a model, Docker or Codex. The parent side that the service will own (reserve, lock, spawn) is written
here in small form.
"""

import contextlib
import fcntl
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest
from audit_child_stub import SCOPE_DIGEST, STATEMENT, subject

from mentat import audit_run, canonical, evidence, workspace

STUB = Path(__file__).with_name("audit_child_stub.py")
FIXTURE = json.loads(Path(__file__).with_name("fixtures").joinpath("duke-bridge-v2.json").read_text())["examples"]
WID = "5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70"
OTHER_WID = "6a1d2b3c-4d5e-4f60-8a71-92b3c4d5e6f7"
AID = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"
OTHER = "0123456789abcdef0123456789abcdef"
THIRD = "fedcba9876543210fedcba9876543210"
TERMINAL = audit_run.TERMINAL


class Audits:
    """The parent side: a reserved audit (queued receipt, owner.lock held) and its spawned stub child."""

    def __init__(self, state: Path, copy: Path) -> None:
        self.state, self.copy, self.procs = state, copy, []

    def receipt(self, aid: str, *, wid: str = WID, created: str = "2026-12-07T09:30:00+00:00") -> dict:
        return {"version": 1, "auditId": aid, "workspaceId": wid, "copy": str(self.copy), "seconds": 1800,
                "backend": "codex", "createdAt": created,
                "approval": {"requestId": "scope-approval-1", "entryDigest": "a" * 64, "subjectDigest": "e" * 64},
                "subject": subject(wid), "status": "queued"}

    def create(self, aid: str, mode: str, *, edited: bool = False) -> subprocess.Popen:
        path = self.state / "audits" / aid
        path.mkdir(parents=True)
        owner = os.open(path / "owner.lock", os.O_RDWR | os.O_CREAT, 0o600)
        fcntl.flock(owner, fcntl.LOCK_EX)
        evidence.write_record(path / "receipt.json", canonical.json_bytes(self.receipt(aid)))
        env = {"PATH": os.environ["PATH"], "HOME": os.environ["HOME"], "MENTAT_STUB_MODE": mode,
               "MENTAT_STUB_SIGNALS": str(self.state / f"{aid}.signals")}
        if edited:
            env["MENTAT_STUB_EDITED"] = "1"
        with (path / "run.log").open("ab") as log:
            proc = subprocess.Popen(
                [sys.executable, "-I", str(STUB), "--state", str(self.state), "--owner-fd", str(owner), aid],
                cwd=self.copy, start_new_session=True, stdin=subprocess.DEVNULL, stdout=log,
                stderr=subprocess.STDOUT, pass_fds=(owner,), env=env,
            )
        os.close(owner)  # the child keeps the lock: a flock belongs to the open file description
        self.procs.append(proc)
        return proc


@pytest.fixture
def audits(tmp_path):
    state, copy = tmp_path / "state", tmp_path / "copy"
    state.mkdir()
    copy.mkdir()
    harness = Audits(state, copy)
    yield harness
    for proc in harness.procs:
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()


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


def test_second_audit_waits_for_the_runner_lock_and_starts_after_the_first(audits):
    audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    audits.create(OTHER, "complete")
    wait_for(lambda: snap(audits.state, OTHER)["phase"] == "waiting_for_runner")
    time.sleep(1)
    assert snap(audits.state, OTHER)["status"] == "queued"
    audit_run.cancel(audits.state, AID)
    second = wait_for(lambda: terminal(audits.state, OTHER))
    first = terminal(audits.state, AID)
    assert first["status"] == "canceled"
    assert second["status"] == "completed" and second["startedAt"] >= first["finishedAt"]


def test_events_are_ordered_and_pages_follow_after(audits):
    audits.create(AID, "complete")
    wait_for(lambda: terminal(audits.state, AID))
    everything = audit_run.events(audits.state, AID, 0, 1000)
    events = everything["events"]
    seqs = [event["seq"] for event in events]
    assert seqs == list(range(1, len(seqs) + 1))
    phases = [event["name"] for event in events if event["type"] == "phase"]
    assert phases == ["waiting_for_runner", "preflight", "snapshot", "session", "finished"]
    assert events[-1]["type"] == "exit" and events[-1]["code"] == 0 and events[-1]["stop"] is None
    finished = next(i for i, event in enumerate(events) if event.get("name") == "finished")
    assert max(i for i, event in enumerate(events) if event["type"] == "job") < finished
    assert everything["done"] is True and everything["next"] == seqs[-1]
    first = audit_run.events(audits.state, AID, 0, 2)
    assert [event["seq"] for event in first["events"]] == [1, 2] and first["done"] is False
    rest = audit_run.events(audits.state, AID, first["next"], 1000)
    assert [event["seq"] for event in rest["events"]] == seqs[2:] and rest["done"] is True
    beyond = audit_run.events(audits.state, AID, seqs[-1])
    assert beyond == {"events": [], "next": seqs[-1], "done": True}


def test_snapshot_folds_jobs_usage_and_exit_into_the_fixture_shape(audits):
    audits.create(AID, "complete")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["jobs"] == [{"jobId": "job-1", "kind": "fas", "role": "reviewer", "loop": "scl", "item": "XCHG-002",
                             "status": "succeeded", "attempt": 1}]
    assert done["usage"] == {"tokens": 120, "calls": 2, "failed": 0,
                             "elapsedSeconds": done["usage"]["elapsedSeconds"], "limitSeconds": 1800,
                             "spent": None, "cap": None}
    assert done["exit"] == {"code": 0, "status": "completed", "stop": None}
    assert set(done) == set(FIXTURE["auditCompleted"])


def test_queued_snapshot_has_the_fixture_shape(audits):
    path = audits.state / "audits" / AID
    path.mkdir(parents=True)
    owner = os.open(path / "owner.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(owner, fcntl.LOCK_EX)  # the spawn window: the parent holds the lock before the child exists
    evidence.write_record(path / "receipt.json", canonical.json_bytes(audits.receipt(AID)))
    queued = snap(audits.state, AID)
    assert queued["status"] == "queued" and set(queued) == set(FIXTURE["auditQueued"])
    os.close(owner)


def test_an_audit_whose_owner_lock_is_held_is_never_marked_interrupted(audits):
    path = audits.state / "audits" / AID
    path.mkdir(parents=True)
    owner = os.open(path / "owner.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(owner, fcntl.LOCK_EX)
    evidence.write_record(path / "receipt.json", canonical.json_bytes(audits.receipt(AID)))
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
    assert set(stopped) == set(FIXTURE["auditInterrupted"])
    assert receipt_file(audits.state, AID)["status"] == "interrupted"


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
    assert audit_run.cancel(audits.state, AID)["status"] == "canceled"  # a terminal audit is unchanged


def test_cancel_while_queued_stops_the_child_before_it_runs(audits):
    audits.create(AID, "hang")
    wait_for(lambda: snap(audits.state, AID)["status"] == "running")
    audits.create(OTHER, "complete")
    wait_for(lambda: snap(audits.state, OTHER)["phase"] == "waiting_for_runner")
    audit_run.cancel(audits.state, OTHER)
    queued = wait_for(lambda: terminal(audits.state, OTHER))
    assert queued["status"] == "canceled" and queued["exitCode"] == 130 and "startedAt" not in queued
    assert not run_dir(audits, OTHER).exists()
    assert not (audits.state / f"{OTHER}.signals").exists()  # a queued audit is never signalled
    audit_run.cancel(audits.state, AID)
    wait_for(lambda: terminal(audits.state, AID))


def test_a_cancel_before_the_child_reaches_the_queue_ends_canceled_without_a_signal(audits):
    holder = os.open(audits.state / "runner.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(holder, fcntl.LOCK_EX)  # another audit holds the runner, so this child can only wait
    audits.create(AID, "complete")
    audit_run.cancel(audits.state, AID)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "canceled" and done["exitCode"] == 130
    assert done["exit"] == {"code": 130, "status": "canceled", "stop": "interrupted"}
    assert not (audits.state / f"{AID}.signals").exists()
    assert "Traceback" not in (audits.state / "audits" / AID / "run.log").read_text()
    assert audits.procs[0].wait(timeout=10) == 130
    os.close(holder)


def test_a_sigint_during_the_final_writes_is_ignored_and_the_runner_lock_is_held_until_they_end(audits):
    audits.create(AID, "late")
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "completed" and done["exitCode"] == 0
    assert not (audits.state / f"{AID}.signals").exists()
    assert not (audits.state / "settle-free").exists()
    assert "Traceback" not in (audits.state / "audits" / AID / "run.log").read_text()
    assert audits.procs[0].wait(timeout=10) == 0


@pytest.mark.parametrize("mode, code, status, stop", [("plan", 3, "completed", "time or plan limit"),
                                                      ("fail", 2, "failed", "failed")])
def test_exit_codes_map_to_terminal_states(audits, mode, code, status, stop):
    audits.create(AID, mode)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == status and done["exitCode"] == code and done["exit"]["stop"] == stop


def test_a_scope_edit_after_approval_fails_the_audit_before_it_runs(audits):
    proc = audits.create(AID, "complete", edited=True)
    done = wait_for(lambda: terminal(audits.state, AID))
    assert done["status"] == "failed" and done["error"] == audit_run.SCOPE_CHANGED and done["exitCode"] == 2
    assert not run_dir(audits, AID).exists()
    assert proc.wait(timeout=10) == 2


def test_result_has_the_fixture_shape_and_each_rule_carries_its_statement(audits):
    audits.create(AID, "complete")
    done = wait_for(lambda: terminal(audits.state, AID))
    result = audit_run.result(audits.state, AID)
    expected = FIXTURE["auditResult"]
    assert set(result) == set(expected)
    assert set(result["rules"][0]) == set(expected["rules"][0]) - {"decision"}
    assert result["rules"][0]["statement"] == STATEMENT and result["rules"][0]["status"] == "violation"
    assert result["compositionDigest"] == done["compositionDigest"]
    assert result["scopeDigest"] == SCOPE_DIGEST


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


def seed(state: Path, aid: str, wid: str, created: str) -> None:
    path = state / "audits" / aid
    path.mkdir(parents=True)
    receipt = {"version": 1, "auditId": aid, "workspaceId": wid, "copy": "/unused", "seconds": 60,
               "backend": "codex", "createdAt": created, "status": "completed", "finishedAt": created,
               "approval": {"requestId": "r", "entryDigest": "a" * 64, "subjectDigest": "e" * 64},
               "subject": subject(wid)}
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


def test_list_returns_summaries_and_never_reads_progress(tmp_path):
    state = tmp_path / "state"
    evidence.write_record(workspace.record_path(state, WID), b"{}")
    seed(state, AID, WID, "2026-12-07T09:00:00+00:00")
    (state / "audits" / AID / "progress.jsonl").write_text("not json\n")  # would fail any snapshot
    summary = audit_run.list(state, WID)[0]
    assert set(summary) == {"auditId", "workspaceId", "status", "createdAt", "seconds", "finishedAt", "approval"}
    assert summary["status"] == "completed" and summary["approval"] == receipt_file(state, AID)["approval"]


def test_active_lists_the_queued_and_running_audits_and_reconciles_the_rest(audits):
    seed(audits.state, AID, WID, "2026-12-07T09:00:00+00:00")  # completed
    gone = audits.state / "audits" / OTHER
    gone.mkdir(parents=True)
    evidence.write_record(gone / "receipt.json", canonical.json_bytes(audits.receipt(OTHER)))  # queued, no owner
    held = audits.state / "audits" / THIRD
    held.mkdir(parents=True)
    owner = os.open(held / "owner.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(owner, fcntl.LOCK_EX)
    evidence.write_record(held / "receipt.json", canonical.json_bytes(audits.receipt(THIRD)))
    assert audit_run.active(audits.state) == [THIRD]
    assert receipt_file(audits.state, OTHER)["status"] == "interrupted"
    os.close(owner)


@pytest.mark.parametrize("bad", ["", "9C1E4F7A2B3D4E5F8A6B7C8D9E0F1A2B", "../../escape", "a" * 31, "g" * 32,
                                 "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b/x"])
def test_malformed_audit_ids_are_refused_before_any_path_is_built(tmp_path, bad):
    calls = (lambda: audit_run.get(tmp_path, bad), lambda: audit_run.cancel(tmp_path, bad),
             lambda: audit_run.result(tmp_path, bad), lambda: audit_run.events(tmp_path, bad))
    for call in calls:
        with pytest.raises(workspace.WorkspaceError) as caught:
            call()
        assert caught.value.code == "invalid_request"
    assert not (tmp_path / "audits").exists()


def test_an_unknown_audit_is_not_found_and_bad_paging_is_invalid(tmp_path):
    with pytest.raises(workspace.WorkspaceError) as unknown:
        audit_run.get(tmp_path, OTHER)
    assert unknown.value.code == "not_found"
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
    journal = audit_run._Journal(tmp_path / "progress.jsonl")
    progress = audit_run._Progress(journal, 1800)
    progress.attach(_Rows(rows), None)
    progress.close()
    jobs = [(line["jobId"], line["status"], line["attempt"])
            for line in map(json.loads, (tmp_path / "progress.jsonl").read_text().splitlines())
            if line["type"] == "job"]
    assert jobs == [("job-1", "queued", 0), ("job-1", "running", 1), ("job-1", "retrying", 1),
                    ("job-1", "running", 2), ("job-1", "failed", 2), ("job-2", "queued", 0),
                    ("job-2", "failed", 0), ("job-2", "stale", 0)]


def test_the_journal_stops_at_the_line_limit_and_still_takes_usage_and_exit(tmp_path, monkeypatch):
    monkeypatch.setattr(audit_run, "_LINE_LIMIT", 5)
    journal = audit_run._Journal(tmp_path / "progress.jsonl")
    for _ in range(10):
        journal.emit("phase", name="session")
    journal.emit("usage", tokens=1, calls=0, failed=0, elapsedSeconds=0, limitSeconds=60, spent=None, cap=None)
    journal.emit("exit", code=0, status="completed", stop=None)
    lines = [json.loads(line) for line in (tmp_path / "progress.jsonl").read_text().splitlines()]
    assert [line["type"] for line in lines] == ["phase"] * 4 + ["truncated", "usage", "exit"]
    assert [line["seq"] for line in lines] == list(range(1, 8))
