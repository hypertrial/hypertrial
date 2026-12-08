import re
from datetime import datetime

import pytest
from test_scope import (
    PLAN,
    builds,  # noqa: F401 - the fake image build the S1 tests use
    make_workspace,
    manifest,
    save,
)

from mentat import canonical, colima, decisions, scope, scope_dry_run, worker_docker, workspace

HEX = re.compile(r"[0-9a-f]{64}")
WITNESS_LINE = "FAILED XCHG-001 matching"

pytestmark = pytest.mark.usefixtures("builds")


@pytest.fixture(autouse=True)
def runner_ready(monkeypatch):
    monkeypatch.setattr(worker_docker, "runner_ready", lambda config: None)


def passed(stdout: str = "ok\n") -> dict:
    return {"status": "succeeded", "returncode": 0, "stdout": stdout, "stderr": "", "tools": {"runner": "fake"}}


def failed(code: int, stdout: str) -> dict:
    return {"status": "failed", "returncode": code, "stdout": stdout, "stderr": "", "tools": {"runner": "fake"}}


def incomplete(reason: str) -> dict:
    return {"status": "incomplete", "reason": reason}


class FakeWorker:
    """Returns canned results keyed by argv, and records each call in order."""

    def __init__(self, outputs: dict, on_run=None):
        self.outputs = outputs
        self.on_run = on_run
        self.calls: list[tuple[tuple[str, ...], int]] = []

    def run(self, repo, rev, argv, *, timeout_seconds=600):
        command = tuple(argv)
        self.calls.append((command, timeout_seconds))
        if self.on_run is not None:
            self.on_run()
        result = dict(self.outputs[command])
        if result["status"] != "incomplete":
            result["revision"] = rev
        return result


def witnessed(exit_code: int = 1, line: str = WITNESS_LINE) -> dict:
    """The manifest with XCHG-001 witnessed by its first check: a failing expectation."""
    form = manifest()
    form["obligations"][0]["witness"] = {"command": PLAN[0], "exit_code": exit_code, "stdout_line": line}
    return form


def dry(state, wid, outputs: dict, *, form: dict | None = None) -> tuple[dict, FakeWorker, dict]:
    save(state, wid, form if form is not None else witnessed())
    worker = FakeWorker(outputs)
    result = scope_dry_run.run(state, wid, "op-1", worker=worker)
    record = scope.dry_run(state, wid, result["subjectDigest"])
    return result, worker, record


def obligation_verdicts(record: dict) -> dict[str, str]:
    return {item["id"]: item["checks"][0]["predicted"] for item in record["obligations"]}


def test_commands_are_deduplicated_and_run_once_each_in_plan_order(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    scope.save(state, wid, {"summary": "Exchange coverage audit", "plan": PLAN + [PLAN[0]],
                            "manifest": manifest(), "requirements": []})
    worker = FakeWorker({tuple(PLAN[0]): passed(), tuple(PLAN[1]): passed()})

    result = scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert [call for call, _ in worker.calls] == [tuple(PLAN[0]), tuple(PLAN[1])]
    assert all(timeout == 600 for _, timeout in worker.calls)
    assert result["passed"] == 2 and result["failed"] == 0 and result["incomplete"] == 0


def test_healthy_run_predicts_pass_for_every_obligation(tmp_path):
    state, wid, _ = make_workspace(tmp_path)

    result, _, record = dry(state, wid, {tuple(PLAN[0]): passed(), tuple(PLAN[1]): passed()})

    assert (result["workspaceId"], result["passed"], result["failed"], result["incomplete"]) == (wid, 2, 0, 0)
    assert [check["status"] for check in record["checks"]] == ["passed", "passed"]
    assert obligation_verdicts(record) == {"XCHG-001": "pass", "XCHG-002": "pass"}


@pytest.mark.parametrize(
    ("result", "form", "predicted"),
    [
        (failed(1, WITNESS_LINE + "\n"), witnessed(), "violation"),
        (failed(1, "other\n" + WITNESS_LINE + " extra\n"), witnessed(), "incomplete"),
        (failed(1, "no witness line\n"), witnessed(), "incomplete"),
        (failed(2, WITNESS_LINE + "\n"), witnessed(exit_code=1), "incomplete"),
        (failed(1, WITNESS_LINE + "\n"), manifest(), "incomplete"),
        (incomplete("execution timed out"), witnessed(), "incomplete"),
        (passed(), witnessed(), "pass"),
    ],
)
def test_prediction_follows_the_native_rule(tmp_path, result, form, predicted):
    state, wid, _ = make_workspace(tmp_path)

    _, _, record = dry(state, wid, {tuple(PLAN[0]): result, tuple(PLAN[1]): passed()}, form=form)

    assert obligation_verdicts(record)["XCHG-001"] == predicted


def test_timeout_is_incomplete_with_no_reason_and_predicted_incomplete(tmp_path):
    state, wid, _ = make_workspace(tmp_path)

    result, _, record = dry(state, wid, {tuple(PLAN[0]): incomplete("execution timed out"), tuple(PLAN[1]): passed()})

    assert result["incomplete"] == 1 and result["passed"] == 1
    assert record["checks"][0] == {"command": PLAN[0], "status": "incomplete", "exitCode": None, "stdoutTail": ""}
    assert obligation_verdicts(record)["XCHG-001"] == "incomplete"


def test_reason_is_the_witness_line_the_prediction_matched(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    stdout = "start\n" + WITNESS_LINE + "\nFAILED other case\n"

    _, _, record = dry(state, wid, {tuple(PLAN[0]): failed(1, stdout), tuple(PLAN[1]): passed()}, form=witnessed())

    assert record["checks"][0]["status"] == "failed"
    assert record["checks"][0]["reason"] == WITNESS_LINE
    assert "reason" not in record["checks"][1]


def test_failed_line_without_a_matching_witness_is_no_reason(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    stdout = "start\nFAILED first case\nFAILED second case\n"

    _, _, record = dry(state, wid, {tuple(PLAN[0]): failed(1, stdout), tuple(PLAN[1]): passed()}, form=manifest())

    assert record["checks"][0]["status"] == "failed"
    assert record["checks"][0]["exitCode"] == 1
    assert "reason" not in record["checks"][0]


def test_stdout_tail_keeps_the_last_4096_characters(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    stdout = "a" * 5000 + "end\n"

    _, _, record = dry(state, wid, {tuple(PLAN[0]): passed(stdout), tuple(PLAN[1]): passed()})

    assert record["checks"][0]["stdoutTail"] == stdout[-4096:]
    assert len(record["checks"][0]["stdoutTail"]) == 4096


def test_stdout_tail_counts_utf16_code_units(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    stdout = "x" + "\U0001F600" * 3000  # 6001 UTF-16 code units, 3001 characters

    _, _, record = dry(state, wid, {tuple(PLAN[0]): passed(stdout), tuple(PLAN[1]): passed()})

    tail = record["checks"][0]["stdoutTail"]
    assert tail == "\U0001F600" * 2048
    assert scope.units(tail) == 4096


def test_record_is_stored_under_the_subject_digest(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())
    subject = scope.approval_subject(state, wid)
    subject_digest = canonical.digest(canonical.json_bytes(subject))

    result = scope_dry_run.run(state, wid, "op-1", worker=FakeWorker({tuple(PLAN[0]): passed(), tuple(PLAN[1]): passed()}))

    assert result["subjectDigest"] == subject_digest
    got = scope.get(state, wid)
    assert got["subjectDigest"] == subject_digest
    assert got["dryRun"]["status"] == "done" and got["dryRun"]["record"]["subjectDigest"] == subject_digest


def test_record_shape_matches_the_bridge_document(tmp_path):
    state, wid, _ = make_workspace(tmp_path)

    result, _, record = dry(state, wid, {tuple(PLAN[0]): failed(1, WITNESS_LINE + "\n"), tuple(PLAN[1]): passed()})
    head = workspace.get(state, wid)["head"]

    assert set(record) == {"version", "workspaceId", "subjectDigest", "revision", "imageId", "scopeDigest",
                           "startedAt", "finishedAt", "checks", "obligations"}
    assert record["version"] == 1 and record["workspaceId"] == wid and record["revision"] == head
    assert HEX.fullmatch(record["subjectDigest"]) and HEX.fullmatch(record["scopeDigest"])
    assert record["imageId"].startswith("sha256:")
    datetime.fromisoformat(record["startedAt"])
    datetime.fromisoformat(record["finishedAt"])
    for check in record["checks"]:
        assert set(check) <= {"command", "status", "exitCode", "stdoutTail", "reason"}
        assert set(check) >= {"command", "status", "exitCode", "stdoutTail"}
        assert check["status"] in {"passed", "failed", "incomplete"}
        assert isinstance(check["command"], list)
    for obligation in record["obligations"]:
        assert set(obligation) == {"id", "checks"}
        for check in obligation["checks"]:
            assert set(check) == {"command", "predicted"}
            assert check["predicted"] in {"pass", "violation", "incomplete"}
    assert result["subjectDigest"] == record["subjectDigest"]


def test_scope_change_during_the_run_writes_nothing(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())
    before = canonical.digest(canonical.json_bytes(scope.approval_subject(state, wid)))

    def edit():
        save(state, wid, witnessed(line="FAILED changed"))

    worker = FakeWorker({tuple(PLAN[0]): passed(), tuple(PLAN[1]): passed()}, on_run=edit)
    with pytest.raises(workspace.WorkspaceError, match="The scope changed during the dry run"):
        scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert scope.dry_run(state, wid, before) is None


def test_approved_subject_is_a_conflict_and_runs_nothing(tmp_path, monkeypatch):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())
    digest = canonical.digest(canonical.json_bytes(scope.approval_subject(state, wid)))
    monkeypatch.setattr(decisions, "read", lambda state: [{"kind": decisions.SCOPE_APPROVAL, "subjectDigest": digest}])
    worker = FakeWorker({})

    with pytest.raises(workspace.WorkspaceError) as error:
        scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert error.value.code == "conflict"
    assert worker.calls == []


def test_unsaved_scope_is_refused(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    worker = FakeWorker({})

    with pytest.raises(workspace.WorkspaceError) as error:
        scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert error.value.code == "invalid_request"
    assert worker.calls == []


def test_dirty_copy_is_refused(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    save(state, wid, witnessed())
    (copy / "scratch.txt").write_text("edit\n")
    worker = FakeWorker({})

    with pytest.raises(workspace.WorkspaceError) as error:
        scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert error.value.code == "invalid_request"
    assert worker.calls == []


def test_runner_not_ready_fails_with_its_next_action(tmp_path, monkeypatch):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())

    def down(config):
        raise colima.RunnerError("runner stopped", "start_runner")

    monkeypatch.setattr(worker_docker, "runner_ready", down)
    worker = FakeWorker({})

    with pytest.raises(colima.RunnerError) as error:
        scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert error.value.next == "start_runner"
    assert worker.calls == []


def test_approval_during_the_run_stores_nothing(tmp_path, monkeypatch):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())
    digest = canonical.digest(canonical.json_bytes(scope.approval_subject(state, wid)))

    def approve():
        approved = [{"kind": decisions.SCOPE_APPROVAL, "subjectDigest": digest}]
        monkeypatch.setattr(decisions, "read", lambda state: approved)

    worker = FakeWorker({tuple(PLAN[0]): passed(), tuple(PLAN[1]): passed()}, on_run=approve)
    with pytest.raises(workspace.WorkspaceError, match="approved while the dry run ran") as error:
        scope_dry_run.run(state, wid, "op-1", worker=worker)

    assert error.value.code == "conflict"
    assert scope.dry_run(state, wid, digest) is None


def test_bound_subject_that_moved_is_refused_before_any_command(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())
    worker = FakeWorker({})

    with pytest.raises(workspace.WorkspaceError, match="The scope changed during the dry run") as error:
        scope_dry_run.run(state, wid, "op-1", subject_digest="0" * 64, worker=worker)

    assert error.value.code == "invalid_request"
    assert worker.calls == []


def test_commands_not_started_by_the_deadline_are_incomplete(tmp_path, monkeypatch):
    state, wid, _ = make_workspace(tmp_path)
    save(state, wid, witnessed())
    monkeypatch.setattr(scope_dry_run, "TOTAL_SECONDS", -1)
    worker = FakeWorker({})

    result = scope_dry_run.run(state, wid, "op-1", worker=worker)
    record = scope.dry_run(state, wid, result["subjectDigest"])

    assert worker.calls == []
    assert result["incomplete"] == 2 and result["passed"] == 0 and result["failed"] == 0
    assert [check["reason"] for check in record["checks"]] == ["Dry run time limit reached"] * 2
    assert obligation_verdicts(record) == {"XCHG-001": "incomplete", "XCHG-002": "incomplete"}
