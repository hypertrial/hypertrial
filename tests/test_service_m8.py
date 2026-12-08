"""The M8 service: cohort import, start, get and list, the evidence wrappers, audit compare, and a cohort run end to end.

It builds on the S1 scope fixtures, the H3 Run Again helpers and the cohort folder fixture. The audit child is the stub, so
no model, Docker or Codex runs here.
"""

import contextlib
import time
from pathlib import Path

import pytest
from test_cohort import SLOT_A, SLOT_B, cohort_folder  # noqa: F401
from test_service_h3 import AGAIN, decide, run_again  # noqa: F401
from test_service_s1 import (  # noqa: F401
    ACTOR,
    AID,
    approve,
    approved,
    child,
    fakes,
    git,
    saved,
    start,
    tree,
    wait_terminal,
)

from mentat import (
    audit_run,
    cohort,
    colima,
    decisions,
    evidence,
    runqueue,
    scope,
    service,
    worker_docker,
    workspace,
)

COHORT = "5e1c2d3a4b5c6d7e8f9a0b1c2d3e4f50"
SLOTS = ["control", SLOT_B, SLOT_A]
TERMINAL = audit_run.TERMINAL | {"skipped"}
QUESTION = "Q-3f9a1c2b7d"
FAILED_LINE = "FAILED x002: accepted quantity 4, filled 3, cancelled 0, remaining 0"
NO_CHILD = ["/nonexistent"]
COPY_CHANGED = "The cohort copy changed; import the cohort again"


@pytest.fixture
def completed(tmp_path):
    """The S1 completed audit, which the Run Again comparisons build on."""
    state, wid, copy, _ = approved(tmp_path)
    start(state, wid, AID, tmp_path)
    assert wait_terminal(state, AID)["status"] == "completed"
    return state, wid, copy


def refuse_runner(config):
    raise colima.RunnerError("runner stopped", "start_runner")


def busy():
    raise workspace.WorkspaceError("conflict", "A runner operation is in progress")


def imported(tmp_path):
    """An approved workspace with its cohort imported, not started."""
    state, wid, _, _ = approved(tmp_path)
    service.cohort_import(state, COHORT, wid, cohort_folder(tmp_path))
    return state, wid


def cohort_child(state, wid, tmp_path, mode="complete"):
    return child(tmp_path, scope.approval_subject(state, wid)["scopeDigest"], mode)


def begin(state, wid, tmp_path, mode="complete"):
    return service.cohort_start(state, COHORT, "codex", runner_guard=contextlib.nullcontext,
                                child=cohort_child(state, wid, tmp_path, mode))


def receipt_of(state, slot):
    return evidence.read_json(state / "audits" / cohort.audit_id(COHORT, slot) / "receipt.json")


def wait_settled(state, timeout=60):
    """Wait until every case is terminal. A case the control stopped counts as skipped."""
    deadline = time.monotonic() + timeout
    while True:
        result = service.cohort_get(state, COHORT)
        if all(case["status"] in TERMINAL for case in result["cases"]):
            return result
        assert time.monotonic() < deadline, "timed out waiting for the cohort"
        time.sleep(0.05)


def stop(state):
    """Cancel the control of a held cohort, so that its cases settle as skipped without running."""
    service.audit_cancel(state, cohort.audit_id(COHORT, cohort.CONTROL))
    wait_settled(state)


def test_import_needs_the_current_approval(tmp_path):
    state, wid, _ = saved(tmp_path)
    folder = cohort_folder(tmp_path)

    with pytest.raises(workspace.WorkspaceError, match="Approve the current scope at Gate A") as refused:
        service.cohort_import(state, COHORT, wid, folder)
    assert refused.value.code == "invalid_request"
    assert not (state / "cohorts").exists()

    approve(state, wid)
    imported_cohort = service.cohort_import(state, COHORT, wid, folder)
    assert (imported_cohort["cohortId"], imported_cohort["status"], imported_cohort["approval"]["requestId"]) == (
        COHORT, "imported", "gate-a")
    assert service.cohort_get(state, COHORT) == imported_cohort
    assert service.cohort_import(state, COHORT, wid, folder) == imported_cohort

    assert scope.save(state, wid, {**scope.current_form(state, wid), "summary": "Moved on"})["status"] == "saved"
    with pytest.raises(workspace.WorkspaceError, match="Approve the current scope at Gate A") as moved:
        service.cohort_import(state, "0" * 31 + "1", wid, folder)
    assert moved.value.code == "invalid_request"


def test_a_replayed_import_returns_the_stored_cohort_after_the_scope_moves_on(tmp_path):
    state, wid = imported(tmp_path)
    stored = service.cohort_get(state, COHORT)
    git(Path(workspace.get(state, wid)["copy"]), "commit", "--allow-empty", "-qm", "Move HEAD")
    with pytest.raises(workspace.WorkspaceError):
        scope.approval_subject(state, wid)

    assert service.cohort_import(state, COHORT, wid, tmp_path / "cohort") == stored
    with pytest.raises(workspace.WorkspaceError, match="already used for another cohort") as other:
        service.cohort_import(state, COHORT, wid, tmp_path / "elsewhere")
    assert other.value.code == "conflict"


def test_a_start_that_fails_after_the_first_ticket_is_completed_by_its_replay(tmp_path, monkeypatch):
    state, wid = imported(tmp_path)
    enqueue, calls = runqueue.enqueue, []

    def failing(*args):
        calls.append(args)
        if len(calls) == 2:
            raise RuntimeError("the second ticket failed")
        return enqueue(*args)

    monkeypatch.setattr(runqueue, "enqueue", failing)
    with pytest.raises(RuntimeError, match="second ticket failed"):
        begin(state, wid, tmp_path, "hang")
    assert not any((state / "audits" / cohort.audit_id(COHORT, slot)).exists() for slot in SLOTS)

    monkeypatch.setattr(runqueue, "enqueue", enqueue)
    begin(state, wid, tmp_path, "hang")
    try:
        receipts = {slot: receipt_of(state, slot) for slot in SLOTS}
        assert all(receipt["pid"] for receipt in receipts.values())
        assert receipts[cohort.CONTROL]["queueSeq"] == min(receipt["queueSeq"] for receipt in receipts.values())
        assert service.cohort_get(state, COHORT)["status"] == "running"
        # No ticket of the failed start is left ahead of the replay: the queue holds exactly the replay's tickets.
        assert sorted(entry["seq"] for entry in runqueue.entries()) == sorted(receipt["queueSeq"] for receipt in receipts.values())
    finally:
        stop(state)


def test_start_reserves_the_control_first_and_spawns_one_child_per_slot(tmp_path):
    state, wid = imported(tmp_path)
    started = service.cohort_start(state, COHORT, "codex", runner_guard=contextlib.nullcontext,
                                   child=cohort_child(state, wid, tmp_path, "hang"))
    try:
        receipts = {slot: receipt_of(state, slot) for slot in SLOTS}
        seqs = [receipts[slot]["queueSeq"] for slot in SLOTS]
        assert seqs == sorted(seqs) and len(set(seqs)) == len(SLOTS)
        assert all(receipts[slot]["pid"] == receipts[slot]["pgid"] > 0 for slot in SLOTS)
        assert started["start"] == {"backend": "codex", "seconds": 1800, "costCap": None}
        assert [case["slot"] for case in started["cases"]] == SLOTS
        for slot in SLOTS:
            receipt = receipts[slot]
            assert (receipt["cohortId"], receipt["slot"]) == (COHORT, slot)
            assert (receipt["campaignId"], receipt["run"], receipt["againOf"]) == (None, None, None)
            assert receipt["approval"] == started["approval"]
            assert receipt["subject"] == cohort.case_subject(state, COHORT, slot)
    finally:
        stop(state)


def test_a_start_replays_for_the_same_settings_and_conflicts_for_others(tmp_path):
    state, wid = imported(tmp_path)
    started = service.cohort_start(state, COHORT, "codex", runner_guard=contextlib.nullcontext,
                                   child=cohort_child(state, wid, tmp_path, "hang"))
    try:
        seqs = {slot: receipt_of(state, slot)["queueSeq"] for slot in SLOTS}
        replay = service.cohort_start(state, COHORT, "codex", runner_guard=contextlib.nullcontext, child=NO_CHILD)
        assert (replay["cohortId"], replay["start"]) == (COHORT, started["start"])
        assert {slot: receipt_of(state, slot)["queueSeq"] for slot in SLOTS} == seqs

        for backend, seconds in [("codex", 120), ("responses", 1800)]:
            with pytest.raises(workspace.WorkspaceError, match="already started with other settings") as conflict:
                service.cohort_start(state, COHORT, backend, seconds, runner_guard=contextlib.nullcontext,
                                     child=NO_CHILD)
            assert conflict.value.code == "conflict"
    finally:
        stop(state)


def test_a_start_checks_its_limits_before_anything_else(tmp_path):
    state, _ = imported(tmp_path)
    before = tree(state)
    with pytest.raises(workspace.WorkspaceError, match="seconds must be") as bad_time:
        service.cohort_start(state, COHORT, "codex", 30, runner_guard=contextlib.nullcontext, child=NO_CHILD)
    assert bad_time.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="costCap is only") as bad_cap:
        service.cohort_start(state, COHORT, "codex", cost_cap=3, runner_guard=contextlib.nullcontext, child=NO_CHILD)
    assert bad_cap.value.code == "invalid_request"
    assert tree(state) == before


@pytest.mark.parametrize("case", [
    "runner not ready", "codex not ready", "runner operation running", "case copy moved", "case copy dirty",
])
def test_a_start_refusal_writes_nothing(tmp_path, monkeypatch, case):
    state, wid = imported(tmp_path)
    guard = contextlib.nullcontext
    if case == "runner not ready":
        monkeypatch.setattr(worker_docker, "runner_ready", refuse_runner)
    elif case == "codex not ready":
        monkeypatch.setattr(service, "codex_status",
                            lambda: {"ready": False, "detail": "codex missing", "next": "install_codex"})
    elif case == "runner operation running":
        guard = busy
    else:
        copy = Path(evidence.read_json(state / "cohorts" / COHORT / "cohort.json")["cases"][1]["copy"])
        if case == "case copy moved":
            git(copy, "commit", "--allow-empty", "-qm", "Move HEAD")
        else:
            (copy / "stray.txt").write_text("uncommitted\n")
    before = tree(state)

    with pytest.raises((workspace.WorkspaceError, colima.RunnerError)) as error:
        service.cohort_start(state, COHORT, "codex", runner_guard=guard, child=NO_CHILD)

    if case == "runner not ready":
        assert isinstance(error.value, colima.RunnerError) and error.value.next == "start_runner"
    elif case == "codex not ready":
        assert isinstance(error.value, colima.RunnerError) and error.value.next == "install_codex"
    elif case == "runner operation running":
        assert error.value.code == "conflict" and "in progress" in str(error.value)
    else:
        assert error.value.code == "conflict" and str(error.value) == COPY_CHANGED
    assert tree(state) == before
    assert not (state / "audits").exists()


def test_a_cohort_runs_end_to_end_with_a_passing_control(tmp_path):
    state, wid = imported(tmp_path)
    begin(state, wid, tmp_path, "pass")

    result = wait_settled(state)
    assert result["status"] == "finished" and result["stop"] is None
    assert [(case["slot"], case["status"], case["exitCode"]) for case in result["cases"]] == [
        (slot, "completed", 0) for slot in SLOTS]
    assert all(case["rules"] == [{"obligationId": "XCHG-002", "status": "pass"}] for case in result["cases"])
    assert service.cohort_list(state, wid) == {"cohorts": [
        {"cohortId": COHORT, "createdAt": result["createdAt"], "status": "finished", "cases": len(SLOTS)}]}

    control, case = cohort.audit_id(COHORT, cohort.CONTROL), cohort.audit_id(COHORT, SLOT_A)
    review = service.prepare(state, None, decisions.INTENT_ANSWER, request_id="answer-1", reason="Yes.",
                             target={"auditId": control, "questionId": QUESTION})
    service.commit(state, review["token"], "answer-1", actor=ACTOR)
    answered = {item["questionId"]: item["answer"] for item in service.audit_result(state, control)["questions"]}
    assert answered[QUESTION]["status"] == "answered"
    # A cohort audit has no campaign, so the control's answer does not stand on the cases.
    others = {item["questionId"]: item["answer"] for item in service.audit_result(state, case)["questions"]}
    assert others[QUESTION] == {"status": "none"}

    bundle = service.evidence_export(state, cohort_id=COHORT, out=tmp_path / "bundle")
    assert service.evidence_verify(bundle["path"])["status"] == "pass"


def test_a_failing_control_leaves_every_case_skipped(tmp_path):
    state, wid = imported(tmp_path)
    begin(state, wid, tmp_path, "complete")

    result = wait_settled(state)
    assert result["status"] == "stopped"
    assert result["stop"]["reason"] == "control_failed"
    assert result["stop"]["detail"] == "The control did not pass: XCHG-002."
    assert [(case["slot"], case["status"]) for case in result["cases"]] == [
        ("control", "completed"), (SLOT_B, "skipped"), (SLOT_A, "skipped")]
    assert [case["exitCode"] for case in result["cases"][1:]] == [130, 130]
    assert result["cases"][0]["rules"] == [{"obligationId": "XCHG-002", "status": "violation"}]
    # A skipped case made no model call: its run never produced a run directory.
    assert all("runDir" not in receipt_of(state, slot) for slot in SLOTS[1:])


def test_evidence_export_takes_exactly_one_source(tmp_path):
    with pytest.raises(workspace.WorkspaceError, match="exactly one") as neither:
        service.evidence_export(tmp_path / "state", out=tmp_path / "bundle")
    assert neither.value.code == "invalid_request"
    with pytest.raises(workspace.WorkspaceError, match="exactly one") as both:
        service.evidence_export(tmp_path / "state", campaign_id="0" * 64, cohort_id=COHORT, out=tmp_path / "bundle")
    assert both.value.code == "invalid_request"


def twin_runs(state, wid, tmp_path, **options):
    """Run AID again with its rule decided, so AGAIN has the same inputs as AID unless options change them."""
    decide(state, "rule-1")
    run_again(state, tmp_path, wid, AGAIN, **options)
    assert wait_terminal(state, AGAIN)["status"] == "completed"


def test_audit_compare_reports_a_match(completed, tmp_path):
    state, wid, _ = completed
    twin_runs(state, wid, tmp_path)

    result = service.audit_compare(state, AID, AGAIN)
    assert [rule["obligationId"] for rule in result["rules"]] == ["XCHG-002"]
    assert result["rules"][0]["same"] is True
    assert result["rules"][0]["a"] == {"status": "violation", "checks": [{"exitCode": 1, "failedLine": FAILED_LINE}]}
    assert result["inputs"] == {"same": True, "differences": []}


VERDICT = {"status": "violation", "checks": [{"exitCode": 1, "failedLine": FAILED_LINE}]}


@pytest.mark.parametrize("change, expected", [
    (lambda rule: rule.update(status="pass"), {**VERDICT, "status": "pass"}),
    (lambda rule: rule["checks"][0].update(exitCode=0),
     {**VERDICT, "checks": [{"exitCode": 0, "failedLine": FAILED_LINE}]}),
    (lambda rule: rule["checks"][0].update(failedLine=None),
     {**VERDICT, "checks": [{"exitCode": 1, "failedLine": None}]}),
], ids=["verdict", "exit code", "failed line"])
def test_audit_compare_reports_a_rule_that_differs(completed, tmp_path, monkeypatch, change, expected):
    state, wid, _ = completed
    twin_runs(state, wid, tmp_path)
    real = audit_run.result

    def altered(state, aid):
        found = real(state, aid)
        if aid == AGAIN:
            change(found["rules"][0])
        return found

    monkeypatch.setattr(audit_run, "result", altered)
    result = service.audit_compare(state, AID, AGAIN)
    assert result["rules"][0]["same"] is False
    assert result["rules"][0]["b"] == expected
    assert result["inputs"] == {"same": True, "differences": []}


def test_audit_compare_reports_a_difference_in_the_inputs(completed, tmp_path):
    state, wid, _ = completed
    twin_runs(state, wid, tmp_path, seconds=120)

    result = service.audit_compare(state, AID, AGAIN)
    assert result["rules"][0]["same"] is True
    assert result["inputs"] == {"same": False, "differences": ["seconds"]}


def test_audit_compare_needs_two_completed_audits(completed, tmp_path):
    state, wid, _ = completed
    decide(state, "rule-1")
    run_again(state, tmp_path, wid, AGAIN, mode="fail")
    assert wait_terminal(state, AGAIN)["status"] == "failed"

    with pytest.raises(workspace.WorkspaceError, match="not completed") as incomplete:
        service.audit_compare(state, AID, AGAIN)
    assert incomplete.value.code == "invalid_request"
