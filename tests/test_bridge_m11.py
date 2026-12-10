"""M11 bridge: the proof methods are strict, proof operations take a queue turn and are cancelled by label, the fixture
examples match real results, verification.start forwards proofCampaigns, and system.status reports the Lean image.
Docker is doubled: the bridge's docker calls are recorded, and the step runner's replies are synthetic.
"""

import fcntl
import io
import json
import tarfile
import threading
import time

import pytest
from test_bridge_runner import quiet_status, running  # noqa: F401
from test_bridge_s1 import EXAMPLES, same_shape, wait_operation
from test_service_m11 import IMAGE, _submission, approved, lean  # noqa: F401

from mentat import bridge, colima, proof_checker, runqueue, service, verification
from mentat.bridge import _ALLOWED, Bridge
from mentat.workspace import WorkspaceError

CAMPAIGN = "9c2e1f4a7b3d4e8f9a0b1c2d3e4f5a6b"


class FakeDocker:
    """Records every docker call the bridge makes. `listed` is what `docker ps` names."""

    def __init__(self):
        self.calls = []
        self.listed = b""

    def __call__(self, context, *args, **kwargs):
        self.calls.append(args)
        return 0, (self.listed if args[:2] == ("ps", "-aq") else b""), b""


@pytest.fixture(autouse=True)
def docker(monkeypatch):
    calls = FakeDocker()
    monkeypatch.setattr(bridge, "docker", calls)
    return calls


@pytest.fixture
def api(approved):  # noqa: F811
    server = Bridge(approved.state)
    yield server
    server.close()


def _campaign(fx) -> str:
    return service.proof_prepare(fx.state, fx.repo, fx.base, fx.base, str(fx.tmp / "task"))["campaign_id"]


def _prepare_params(fx, operation_id, out, targets=None) -> dict:
    return {"operationId": operation_id, "repo": str(fx.repo), "base": fx.base, "revision": fx.base,
            "out": str(out), **({} if targets is None else {"targets": targets})}


def test_fixture_request_examples_are_accepted_by_the_strict_params():
    for name in ("proofPrepareRequest", "verificationStartWithProofs"):
        example = EXAMPLES[name]
        assert set(example["params"]) <= _ALLOWED[example["method"]], name


def test_fixture_result_examples_match_the_real_results(approved, api, lean):  # noqa: F811
    campaign = _campaign(approved)
    submission = _submission(approved.tmp, "capacity-proof", "fee-proof")
    assert api.call("proof.check", {"operationId": "check-1", "campaignId": campaign,
                                    "submission": str(submission)}) == {"operationId": "check-1"}
    checked = wait_operation(api, "check-1")["result"]
    assert set(EXAMPLES["proofCheckAccepted"]) <= set(checked)
    assert checked["status"] == "pass"
    # The wire target has exactly the fixture's keys, so Duke's strict target schema accepts it.
    assert all(set(target) == set(EXAMPLES["proofCheckAccepted"]["targets"][0]) for target in checked["targets"])
    assert same_shape(api.call("proof.get", {"campaignId": campaign}), EXAMPLES["proofGet"])
    assert same_shape(api.call("proof.list", {"repo": str(approved.repo)}), EXAMPLES["proofList"])


@pytest.mark.parametrize("method, params", [
    ("proof.get", {"campaignId": CAMPAIGN, "repo": "/repo"}),
    ("proof.list", {"repo": "/repo", "campaignId": CAMPAIGN}),
    ("proof.prepare", {"operationId": "p", "repo": "/repo", "base": "a" * 40, "revision": "a" * 40, "out": "/o",
                       "extra": True}),
    ("proof.check", {"operationId": "c", "campaignId": CAMPAIGN, "submission": "/s", "targets": []}),
    ("proof.image.build", {"operationId": "b", "repo": "/repo"}),
    ("verification.start", {"operationId": "v", "repo": "/repo", "base": "a" * 40, "revision": "a" * 40,
                            "campaignIds": []}),
])
def test_proof_params_are_strict_and_touch_no_state(tmp_path, method, params):
    with pytest.raises(ValueError, match="Unexpected method parameters"):
        Bridge(tmp_path / "state").call(method, params)
    assert not (tmp_path / "state").exists()


def test_a_proof_check_takes_a_queue_turn_and_returns_the_check(approved, api, lean):  # noqa: F811
    campaign = _campaign(approved)
    submission = _submission(approved.tmp, "capacity-proof")
    api.call("proof.check", {"operationId": "check-1", "campaignId": campaign, "submission": str(submission)})
    snapshot = wait_operation(api, "check-1")
    assert snapshot["status"] == "completed"
    assert snapshot["result"]["status"] == "pass"
    receipt = json.loads((approved.state / "bridge-operations" / "check-1" / "receipt.json").read_text())
    assert isinstance(receipt["queueSeq"], int)


def test_a_prepare_operation_freezes_the_targets_and_refuses_an_existing_out(approved, api, lean):  # noqa: F811
    out = approved.tmp / "task"
    api.call("proof.prepare", _prepare_params(approved, "prep-1", out, targets=["fee-proof"]))
    snapshot = wait_operation(api, "prep-1")
    assert snapshot["status"] == "completed", snapshot
    assert snapshot["result"]["targets"] == ["fee-proof"]
    assert snapshot["result"]["task_directory"] == str(out)
    assert same_shape(snapshot["result"], EXAMPLES["proofPrepared"])
    with pytest.raises(ValueError, match="out must not exist"):
        api.call("proof.prepare", _prepare_params(approved, "prep-2", out))
    assert not (approved.state / "bridge-operations" / "prep-2").exists()


def test_cancel_kills_the_labelled_step_containers_of_a_running_check(approved, api, lean, docker, monkeypatch):  # noqa: F811
    started, release = threading.Event(), threading.Event()

    def blocked_check(state, campaign_id, submission):
        started.set()
        release.wait(60)
        return {"schema_version": 1, "status": "pass"}

    monkeypatch.setattr(service, "proof_check", blocked_check)
    campaign = _campaign(approved)
    api.call("proof.check", {"operationId": "check-1", "campaignId": campaign,
                             "submission": str(_submission(approved.tmp, "fee-proof"))})
    assert started.wait(60)
    docker.listed = b"c1\nc2\n"
    assert api.call("verification.cancel", {"operationId": "check-1"})["status"] == "cancel_requested"
    assert ("ps", "-aq", "--filter", f"label={proof_checker.OPERATION_LABEL}=check-1") in docker.calls
    assert ("kill", "c1", "c2") in docker.calls
    release.set()
    assert wait_operation(api, "check-1")["status"] == "incomplete"


def test_a_queued_proof_operation_is_cancelled_from_the_queue(approved, api, monkeypatch, lean):  # noqa: F811
    def never_runs(*args):
        raise AssertionError("the check ran")

    monkeypatch.setattr(service, "proof_check", never_runs)
    campaign = _campaign(approved)
    owner = approved.tmp / "ahead.lock"
    with owner.open("x+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)  # a live ticket ahead of the check holds the turn
        ahead = runqueue.enqueue("audit", "ahead", approved.state, "ahead", owner)
        try:
            api.call("proof.check", {"operationId": "check-2", "campaignId": campaign,
                                     "submission": str(_submission(approved.tmp, "fee-proof"))})
            assert api.call("verification.cancel", {"operationId": "check-2"})["status"] == "cancel_requested"
            assert wait_operation(api, "check-2")["status"] == "canceled"
        finally:
            runqueue.drop(ahead)


def test_a_proof_step_container_carries_the_operation_label_and_stops_when_cancelled(monkeypatch):
    replies = []

    def fake_docker(context, *args, **kwargs):
        replies.append(args)
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w") as archive:
            for name, data in (("code", b"0\n"), ("out", b""), ("err", b"")):
                info = tarfile.TarInfo(name)
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
        return 0, buffer.getvalue(), b""

    monkeypatch.setattr(proof_checker, "local_context", lambda: "context")
    monkeypatch.setattr(proof_checker, "docker", fake_docker)
    deadline = time.monotonic() + 60
    with proof_checker.operation_scope("op-1", lambda: None):
        proof_checker.run_step(IMAGE, ["true"], {}, {}, deadline)
    assert f"{proof_checker.OPERATION_LABEL}=op-1" in replies[-1]
    proof_checker.run_step(IMAGE, ["true"], {}, {}, deadline)
    assert not any(proof_checker.OPERATION_LABEL in arg for arg in replies[-1])

    def cancelled():
        raise proof_checker.Cancelled("Verification cancellation requested")

    with pytest.raises(proof_checker.Cancelled), proof_checker.operation_scope("op-2", cancelled):
        proof_checker.run_step(IMAGE, ["true"], {}, {}, deadline)
    assert len(replies) == 2  # the cancelled step started no container


def test_a_container_started_after_the_cancel_sweep_is_removed_and_its_attempt_is_charged(monkeypatch):
    cancelled, removed = threading.Event(), threading.Event()
    calls = []

    def checkpoint():
        if cancelled.is_set():
            raise proof_checker.Cancelled("Verification cancellation requested")

    def fake_docker(context, *args, **kwargs):
        calls.append(args)
        if args[0] == "run":
            cancelled.set()  # the cancel arrives after the bridge's sweep found no container
            assert removed.wait(10), "the running step container was never removed"
            return 137, b"", b""  # the removed container's run exits without a verdict
        if args[:2] == ("rm", "-f"):
            removed.set()
        return 0, b"", b""

    monkeypatch.setattr(proof_checker, "local_context", lambda: "context")
    monkeypatch.setattr(proof_checker, "docker", fake_docker)
    with pytest.raises(proof_checker.Cancelled), proof_checker.operation_scope("op-3", checkpoint):
        proof_checker.run_step(IMAGE, ["true"], {}, {}, time.monotonic() + 60)
    run = next(args for args in calls if args[0] == "run")
    assert ("rm", "-f", run[run.index("--name") + 1]) in calls


def test_cancelling_a_verification_stops_its_recheck_lean_steps(approved, api, lean, docker, monkeypatch):  # noqa: F811
    started, release = threading.Event(), threading.Event()

    def recheck_in_flight(*args, **kwargs):
        started.set()
        release.wait(60)
        proof_checker.run_step(IMAGE, ["true"], {}, {}, time.monotonic() + 60)  # the recheck's next Lean step
        raise AssertionError("a Lean step ran after the cancel")

    monkeypatch.setattr(verification, "verify", recheck_in_flight)
    campaign = _campaign(approved)
    api.call("verification.start", {"operationId": "verify-1", "repo": str(approved.repo), "base": approved.base,
                                    "revision": approved.base, "proofCampaigns": [campaign]})
    assert started.wait(60)
    docker.listed = b"c1\n"
    assert api.call("verification.cancel", {"operationId": "verify-1"})["status"] == "cancel_requested"
    release.set()
    assert wait_operation(api, "verify-1")["status"] == "incomplete"
    assert ("ps", "-aq", "--filter", f"label={proof_checker.OPERATION_LABEL}=verify-1") in docker.calls
    assert ("kill", "c1") in docker.calls
    assert not any(args[0] == "run" for args in docker.calls)


def test_a_proof_refusal_is_synchronous_and_starts_no_operation(approved, api, lean):  # noqa: F811
    with pytest.raises(WorkspaceError) as missing:
        api.call("proof.check", {"operationId": "check-3", "campaignId": CAMPAIGN,
                                 "submission": str(_submission(approved.tmp, "fee-proof"))})
    assert missing.value.code == "not_found"
    with pytest.raises(ValueError, match="Select distinct declared lean-comparator target IDs"):
        api.call("proof.prepare", _prepare_params(approved, "prep-3", approved.tmp / "task", targets=["unknown"]))
    with pytest.raises(ValueError, match="must be outside"):
        api.call("proof.prepare", _prepare_params(approved, "prep-4", approved.repo / "task"))
    for operation_id in ("check-3", "prep-3", "prep-4"):
        assert not (approved.state / "bridge-operations" / operation_id).exists()


def test_system_status_reports_the_lean_image_and_a_running_build(approved, api, lean, quiet_status):  # noqa: F811
    assert api.call("system.status", {})["lean"] == {"version": "4.35.0", "imageId": IMAGE, "next": "none"}
    lean.refusal = colima.RunnerError("Build the Lean image: mentat proof build-image", "build_lean_image")
    assert api.call("system.status", {})["lean"] == {"version": "4.35.0", "imageId": None,
                                                    "next": "build_lean_image"}
    owner = running(approved.state, "lean-1", {"kind": "proof.image.build"})
    try:
        assert api.call("system.status", {})["operations"] == {"leanImage": "lean-1"}
    finally:
        owner.close()


def test_verification_start_forwards_the_proof_campaigns(approved, api, monkeypatch):  # noqa: F811
    campaign = _campaign(approved)
    seen = []

    def stop_after_recording(*args, **kwargs):
        seen.append(args[3])
        raise RuntimeError("stop after recording the campaigns")

    monkeypatch.setattr(verification, "verify", stop_after_recording)
    api.call("verification.start", {"operationId": "verify-1", "repo": str(approved.repo), "base": approved.base,
                                    "revision": approved.base, "proofCampaigns": [campaign]})
    assert wait_operation(api, "verify-1")["status"] == "failed"
    assert seen == [[campaign]]


@pytest.mark.parametrize("campaigns", [[], ["not-a-campaign"], [CAMPAIGN, CAMPAIGN]])
def test_verification_start_refuses_malformed_proof_campaigns_before_any_operation(approved, api, campaigns):  # noqa: F811
    with pytest.raises(WorkspaceError) as refused:
        api.call("verification.start", {"operationId": "verify-2", "repo": str(approved.repo), "base": approved.base,
                                        "revision": approved.base, "proofCampaigns": campaigns})
    assert refused.value.code == "invalid_request"
    assert not (approved.state / "bridge-operations" / "verify-2").exists()
