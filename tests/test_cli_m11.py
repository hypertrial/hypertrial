"""M11 CLI: proof build-image, get and list print the service results; prepare and check run in a proof queue turn with the
exit codes unchanged. The Lean image and checker are doubles from test_service_m11, so no Docker runs here.
"""

import fcntl
import json
from contextlib import contextmanager

import pytest
from test_bridge_runner import running
from test_service_m11 import IMAGE, _submission, approved, lean  # noqa: F401
from typer.testing import CliRunner

from mentat import cli, runqueue, service


@pytest.fixture
def queued(monkeypatch):
    """Record the kind and label of each queue turn the CLI takes."""
    turns = []

    @contextmanager
    def turn(kind, ref, state, label, reserved=None):
        turns.append((kind, label))
        yield

    monkeypatch.setattr(cli, "queue_turn", turn)
    return turns


def invoke(fx, *args):
    return CliRunner().invoke(cli.app, ["--state", str(fx.state), "proof", *args])


def test_build_image_prints_the_service_result(approved, monkeypatch):  # noqa: F811
    built = {"imageId": IMAGE, "version": "4.35.0", "archiveSha256": "a" * 64, "dockerfileSha256": "b" * 64}
    monkeypatch.setattr(service, "lean_image_build", lambda: built)
    result = invoke(approved, "build-image", "--json")
    assert result.exit_code == 0, result.output
    assert json.loads(result.output) == built


def test_build_image_refuses_while_the_queue_holds_work(approved, monkeypatch, tmp_path):  # noqa: F811
    monkeypatch.setattr(service, "lean_image_build", lambda: {"imageId": IMAGE})
    owner = tmp_path / "ahead.lock"
    with owner.open("x+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)  # a live owner keeps the ticket in the queue
        ahead = runqueue.enqueue("audit", "ahead", approved.state, "ahead", owner)
        try:
            result = invoke(approved, "build-image", "--json")
        finally:
            runqueue.drop(ahead)
    assert result.exit_code == 2, result.output
    assert "runner queue is not empty" in json.loads(result.output)["detail"]


def test_prepare_runs_in_a_proof_queue_turn_and_prints_the_result(approved, queued):  # noqa: F811
    out = approved.tmp / "task"
    result = invoke(approved, "prepare", "--repo", str(approved.repo), "--base", approved.base,
                    "--rev", approved.base, "--out", str(out), "--json")
    assert result.exit_code == 0, result.output
    prepared = json.loads(result.output)
    assert prepared["status"] == "pass" and prepared["task_directory"] == str(out)
    assert queued == [("proof", str(approved.repo.resolve()))]


@pytest.mark.parametrize("verdict, code", [("accepted", 0), ("rejected", 1), ("incomplete", 2)])
def test_check_keeps_its_exit_codes(approved, queued, lean, verdict, code):  # noqa: F811
    lean.verdict = verdict
    campaign = service.proof_prepare(approved.state, approved.repo, approved.base, approved.base,
                                     str(approved.tmp / "task"))["campaign_id"]
    result = invoke(approved, "check", campaign, "--submission", str(_submission(approved.tmp, "capacity-proof")),
                    "--json")
    assert result.exit_code == code, result.output
    assert queued[-1][0] == "proof"


def test_a_proof_check_is_refused_while_a_runner_operation_runs(approved, lean):  # noqa: F811
    campaign = service.proof_prepare(approved.state, approved.repo, approved.base, approved.base,
                                     str(approved.tmp / "task"))["campaign_id"]
    owner = running(approved.state, "image-1", {"kind": "proof.image.build"})
    try:
        result = invoke(approved, "check", campaign, "--submission", str(_submission(approved.tmp, "capacity-proof")),
                        "--json")
    finally:
        owner.close()
    assert result.exit_code == 2, result.output
    assert "Runner operation image-1 is in progress" in json.loads(result.output)["detail"]


def test_get_and_list_print_the_service_results(approved, lean):  # noqa: F811
    campaign = service.proof_prepare(approved.state, approved.repo, approved.base, approved.base,
                                     str(approved.tmp / "task"))["campaign_id"]
    got = invoke(approved, "get", campaign, "--json")
    assert got.exit_code == 0, got.output
    assert json.loads(got.output) == service.proof_get(approved.state, campaign)
    listed = invoke(approved, "list", "--repo", str(approved.repo), "--base", approved.base, "--rev", approved.base,
                    "--json")
    assert listed.exit_code == 0, listed.output
    assert json.loads(listed.output) == service.proof_list(approved.state, approved.repo, approved.base, approved.base)


def test_list_requires_a_repository(approved):  # noqa: F811
    assert invoke(approved, "list", "--json").exit_code == 2
