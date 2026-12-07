import io
import json
import shutil
import subprocess
import sys
import time
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from uuid import uuid4

import pytest
from helpers import commit, git
from typer.testing import CliRunner

from mentat import cli, decision_store, decisions, evidence, service
from mentat.bridge import _ALLOWED, METHODS, Bridge, serve
from mentat.canonical import json_bytes

BRIDGE_LAUNCHER = (sys.executable, "-P", "-c", "from mentat.cli import app; app()")


@pytest.fixture
def quickstart(tmp_path):
    repo = tmp_path / "repo"
    script = Path(__file__).resolve().parents[1] / "examples/quickstart/create.sh"
    subprocess.run([str(script), str(repo)], check=True, capture_output=True)
    base = git(repo, "rev-parse", "mentat-demo-base")
    revision = git(repo, "rev-parse", "HEAD")
    state = tmp_path / "state"
    return repo, state, {"repo": str(repo), "base": base, "runner": "host"}, revision


def test_protocol_envelopes_and_unsupported(tmp_path):
    requests = [b'{"id":1,"method":"initialize","params":{"protocol":2}}\n',
                b'{"id":2,"method":"no.such.method","params":{}}\n',
                b'{"id":3,"id":4,"method":"initialize","params":{}}\n']
    out = io.BytesIO()
    serve(tmp_path / "state", io.BytesIO(b"".join(requests)), out)
    lines = [json.loads(line) for line in out.getvalue().splitlines()]
    assert lines[0]["result"]["protocol"] == 2
    assert set(lines[0]["result"]) == {"protocol", "instanceId", "mentat"}
    assert lines[1]["error"]["code"] == "unsupported"
    assert lines[2]["error"]["code"] == "invalid_request"
    proc = subprocess.run([*BRIDGE_LAUNCHER,
                           "--state", str(tmp_path / "state"), "bridge", "--stdio"],
                          input=requests[0], capture_output=True, check=True)
    assert json.loads(proc.stdout)["result"]["protocol"] == 2
    assert proc.stderr == b""


def prepare(bridge, kind, params):
    """Prepare one decision through the bridge; the result keeps the request ID for its commit."""
    params = {"requestId": uuid4().hex, **params}
    return {**bridge.call("decision.prepare", {**params, "kind": kind}), "requestId": params["requestId"]}


def commit_decision(bridge, prepared):
    return bridge.call("decision.commit", {"token": prepared["token"], "requestId": prepared["requestId"]})["entry"]


def verify_run(repo, state, scope, revision):
    """Verify a candidate through the CLI, as an operator would, and return its run ID."""
    result = CliRunner().invoke(cli.app, ["--state", str(state), "verify", "--repo", str(repo),
        "--base", scope["base"], "--runner", "host", "--rev", revision, "--json"])
    assert result.exit_code == 0, result.output
    return json.loads(result.output)["run_id"]


def approve(bridge, scope):
    """Approve the project scope through the decision protocol, as Cockpit does."""
    return commit_decision(bridge, prepare(bridge, "contract.approval", {**scope, "hostConsent": True}))


def test_approval_scope_consent_replay_and_stale_head(quickstart):
    repo, state, scope, _ = quickstart
    bridge = Bridge(state)
    assert bridge.call("project.inspect", scope)["status"] == "needs-approval"
    with pytest.raises(ValueError, match="consent"):
        bridge.call("decision.prepare", {**scope, "kind": "contract.approval", "requestId": "no-consent"})
    stale = bridge.call("decision.prepare", {**scope, "kind": "contract.approval",
                                             "requestId": "stale-approval", "hostConsent": True})
    (repo / "new").write_text("new")
    commit(repo)
    with pytest.raises(decisions.DecisionError, match="changed") as changed:
        bridge.call("decision.commit", {"token": stale["token"], "requestId": "stale-approval"})
    assert changed.value.code == "stale"
    with pytest.raises(decisions.DecisionError, match="already used") as used:
        bridge.call("decision.commit", {"token": stale["token"], "requestId": "stale-approval"})
    assert used.value.code == "stale"
    entry = approve(bridge, scope)
    assert entry["kind"] == "contract.approval" and entry["actor"] == "cockpit_local_operator"
    assert bridge.call("project.inspect", scope)["approvedSource"] == "cockpit_local_operator"


def test_real_run_integrity_acceptance_export_and_compare(quickstart, tmp_path, monkeypatch):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    args = ["--state", str(state), "verify", "--repo", str(repo), "--base", scope["base"],
            "--runner", "host", "--rev", revision, "--json"]
    result = CliRunner().invoke(cli.app, args)
    assert result.exit_code == 0, result.output
    run_id = json.loads(result.output)["run_id"]
    reads = []
    read_snapshot = evidence.read_run_snapshot

    def counted_read(state, run_id):
        reads.append(run_id)
        return read_snapshot(state, run_id)

    monkeypatch.setattr(evidence, "read_run_snapshot", counted_read)
    assert bridge.call("runs.list", scope)["runs"][0]["runId"] == run_id
    reads.clear()
    loaded = bridge.call("runs.get", {"runId": run_id, "revision": revision})
    assert reads == [run_id]
    assert loaded["assurance"]["status"] == "pass"
    assert loaded["assurance"]["method"] and loaded["assurance"]["detail"]
    assert {check["id"] for check in loaded["assurance"]["claims"][0]["checks"]} == {"clamp-model", "clamp-cli"}
    assert loaded["assurance"]["eligible"] and not loaded["assurance"]["accepted"]
    no_revision = bridge.call("runs.get", {"runId": run_id})["assurance"]
    assert no_revision["freshness"] == "unknown" and not no_revision["eligible"]
    stale = bridge.call("runs.get", {"runId": run_id, "revision": scope["base"]})["assurance"]
    assert stale["freshness"] == "historical" and not stale["eligible"]
    for mismatch in ({"revision": scope["base"]}, {"base": revision}, {"runner": "docker"}):
        with pytest.raises(ValueError):
            prepare(bridge, "acceptance", {**scope, "runId": run_id,
                        "revision": revision, "hostConsent": True, **mismatch})
    params = {**scope, "runId": run_id, "revision": revision, "hostConsent": True}
    stale_review = prepare(bridge, "acceptance", params)
    (repo / "later-change").write_text("new commit")
    commit(repo)
    with pytest.raises(ValueError, match="changed"):
        commit_decision(bridge, stale_review)
    git(repo, "checkout", "--detach", revision)
    evidence_review = prepare(bridge, "acceptance", params)
    receipt = state / "receipts" / run_id
    receipt_bytes = receipt.read_bytes()
    receipt.unlink()
    with pytest.raises((ValueError, OSError)):
        commit_decision(bridge, evidence_review)
    receipt.write_bytes(receipt_bytes)
    review = prepare(bridge, "acceptance", params)
    reads.clear()
    result = commit_decision(bridge, review)
    assert reads == [run_id]
    assert result["kind"] == "acceptance" and result["actor"] == "cockpit_local_operator"
    assert bridge.call("runs.get", {"runId": run_id, "revision": revision})["assurance"]["accepted"]
    reads.clear()
    assert bridge.call("evidence.compare", {"before": run_id, "after": run_id})["status"] == "pass"
    assert reads == [run_id, run_id]
    record = loaded["record"]
    ref = {"runId": run_id, "base": scope["base"], "revision": revision,
           "runner": scope["runner"], "contractDigest": record["contract_digest"]}
    projection = bridge.call("evidence.inspect", {"repo": str(repo), **ref})
    assert projection["run"]["manifestDigest"] == (state / "receipts" / run_id).read_text()
    assert projection["claims"][0]["assumptions"] == record["claims"][0].get("assumptions", [])
    assert {check["id"] for check in projection["claims"][0]["checks"]} == {"clamp-model", "clamp-cli"}
    assert str(state) not in json.dumps(projection)
    for key, value in (("base", revision), ("revision", scope["base"]),
                       ("runner", "docker"), ("contractDigest", "0" * 64)):
        with pytest.raises(ValueError, match="pinned"):
            bridge.call("evidence.inspect", {"repo": str(repo), **ref, key: value})
    foreign = tmp_path / "foreign"
    subprocess.run(["git", "init", str(foreign)], check=True, capture_output=True)
    with pytest.raises(ValueError, match="pinned"):
        bridge.call("evidence.inspect", {"repo": str(foreign), **ref})
    reads.clear()
    comparison = bridge.call("evidence.compareScoped", {"repo": str(repo), "before": ref, "after": ref})
    assert reads == [run_id, run_id]
    assert comparison["mode"] == "same-scope" and comparison["scopeDifferences"] == []
    assert str(state) not in json.dumps(comparison)
    assert "detail" not in json.dumps(comparison)
    history = bridge.call("evidence.compareScoped", {"repo": str(repo), "before": ref,
                          "after": ref, "acrossContracts": True})
    assert history["mode"] == "across-contracts"
    assert set(history["inputChanges"].values()) <= {"changed", "unchanged", "unavailable"}
    with pytest.raises(ValueError, match="pinned"):
        bridge.call("evidence.compareScoped", {"repo": str(repo), "before": ref,
                    "after": {**ref, "revision": scope["base"]}})
    out = tmp_path / "export"
    assert bridge.call("evidence.export", {"runId": run_id, "out": str(out)})["path"] == str(out)
    assert (out / "manifest.json").exists()
    manifest = state / "runs" / run_id / "manifest.json"
    assert json.loads(manifest.read_bytes())["bundle_format"] == 2
    assert not (manifest.parent / "report.md").exists()
    original_manifest = manifest.read_bytes()
    manifest.write_bytes(original_manifest + b" ")
    with pytest.raises(ValueError, match="integrity"):
        bridge.call("evidence.inspect", {"repo": str(repo), **ref})
    with pytest.raises(ValueError, match="integrity"):
        bridge.call("runs.get", {"runId": run_id})
    artifact = manifest.parent / "extra.log"
    artifact.write_bytes(b"original")
    amended = json.loads(original_manifest)
    amended["artifacts"][artifact.name] = evidence.digest(b"original")
    amended_bytes = json.dumps(amended).encode()
    manifest.write_bytes(amended_bytes)
    receipt.write_text(evidence.digest(amended_bytes))
    assert bridge.call("runs.get", {"runId": run_id})["record"]["artifacts"]
    artifact.write_bytes(b"tampered")
    with pytest.raises(ValueError, match="integrity"):
        bridge.call("evidence.compareScoped", {"repo": str(repo), "before": ref, "after": ref})
    with pytest.raises(ValueError, match="integrity"):
        prepare(bridge, "acceptance", params)
    assert bridge.call("decision.list", {"kind": "acceptance"})["entries"][0]["subject"]["runId"] == run_id



def test_decision_rejects_stale_verifier_and_unknown_parameters(quickstart, monkeypatch):
    from dataclasses import replace

    from mentat import service

    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    with pytest.raises(ValueError, match="Unexpected"):
        bridge.call("decision.prepare", {**scope, "kind": "contract.approval", "requestId": "state-1",
                                         "state": str(state), "hostConsent": True})
    review = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    real_load = service.load_project
    monkeypatch.setattr(service, "load_project", lambda *a: replace(real_load(*a), verifier_digest="changed"))
    with pytest.raises(ValueError, match="changed"):
        commit_decision(bridge, review)
    assert not (state / "decisions" / "journal.jsonl").exists()



def test_second_approval_of_the_same_scope_is_refused(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    with pytest.raises(decisions.DecisionError, match="already approved") as refused:
        prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    assert refused.value.code == "conflict"
    run_id = verify_run(repo, state, scope, revision)
    accepting = prepare(bridge, "acceptance", {**scope, "revision": revision, "runId": run_id,
                                               "hostConsent": True})
    entry = commit_decision(bridge, accepting)
    assert entry["kind"] == "acceptance"
    replay = {**scope, "revision": revision, "runId": run_id, "hostConsent": True,
              "kind": "acceptance", "requestId": accepting["requestId"]}
    assert bridge.call("decision.prepare", replay) == {"entry": entry}


def test_acceptance_of_pinned_candidate_when_canonical_head_is_base(quickstart):
    repo, state, scope, revision = quickstart
    git(repo, "checkout", "--detach", scope["base"])
    bridge = Bridge(state)
    approve(bridge, scope)
    result = CliRunner().invoke(cli.app, ["--state", str(state), "verify", "--repo", str(repo),
        "--base", scope["base"], "--runner", "host", "--rev", revision, "--json"])
    assert result.exit_code == 0, result.output
    run_id = json.loads(result.output)["run_id"]
    review = prepare(bridge, "acceptance", {**scope, "revision": revision,
                          "runId": run_id, "hostConsent": True})
    assert commit_decision(bridge, review)["kind"] == "acceptance"


def assert_contains(actual, expected):
    for key, value in expected.items():
        if isinstance(value, dict):
            assert_contains(actual[key], value)
        else:
            assert actual[key] == value


def wait_operation(bridge, operation_id):
    import time

    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        result = bridge.call("operation.get", {"operationId": operation_id})
        if result["status"] not in {"running", "cancel_requested"}:
            return result
        time.sleep(0.02)
    pytest.fail("operation did not finish")


def test_async_real_verification_and_idempotence(quickstart, monkeypatch):
    from mentat import bridge as bridge_module

    repo, state, scope, revision = quickstart
    notifications = []
    checkpoints = []
    run_behavior = bridge_module.run_behavior

    def observe_behavior(*args, **kwargs):
        checkpoints.append(kwargs.get("checkpoint"))
        return run_behavior(*args, **kwargs)

    monkeypatch.setattr(bridge_module, "run_behavior", observe_behavior)
    bridge = Bridge(state, notify=notifications.append)
    approve(bridge, scope)
    args = {**scope, "revision": revision, "operationId": "real-job", "hostConsent": True}
    assert bridge.call("verification.start", args) == {"operationId": "real-job"}
    assert bridge.call("verification.start", args) == {"operationId": "real-job"}
    result = wait_operation(bridge, "real-job")
    assert result["status"] == "completed"
    assert len(checkpoints) == 1 and callable(checkpoints[0])
    assert result["assurance"]["status"] == "pass"
    fixture = json.loads((Path(__file__).parent / "fixtures/cockpit-bridge-v2.json").read_text())
    example = fixture["examples"]["completedPass"]["params"]
    assert_contains({**result, "operationId": "stdio-job"}, example)
    assert result["runId"] == result["assurance"]["runId"]
    assert len(bridge.call("runs.list", scope)["runs"]) == 1
    assert bridge.call("verification.start", args) == {"operationId": "real-job"}
    git(repo, "checkout", "--detach", scope["base"])
    with pytest.raises(ValueError, match="different scope"):
        bridge.call("verification.start", {**args, "revision": scope["base"]})
    assert notifications[-1]["status"] == "completed"
    bad_args = {**args, "revision": scope["base"], "operationId": "violation-job"}
    bridge.call("verification.start", bad_args)
    failed_check = wait_operation(bridge, "violation-job")
    assert failed_check["status"] == "completed"
    assert failed_check["assurance"]["status"] == "fail"
    assert failed_check["assurance"]["freshness"] == "current"
    assert_contains(failed_check, fixture["examples"]["completedFail"]["params"])
    bridge.close()
    reads = []
    read_snapshot = evidence.read_run_snapshot

    def counted_read(state, run_id):
        reads.append(run_id)
        return read_snapshot(state, run_id)

    monkeypatch.setattr(evidence, "read_run_snapshot", counted_read)
    recovered = Bridge(state).call("operation.get", {"operationId": "real-job"})
    assert recovered["assurance"]["runId"] == result["runId"]
    assert reads == [result["runId"]]


def test_cancel_waits_for_unstoppable_worker_and_does_not_replay(quickstart, monkeypatch):
    import threading

    from mentat import bridge as module

    _, state, scope, revision = quickstart
    entered, release = threading.Event(), threading.Event()
    calls = []

    def blocking_verify(*args, **kwargs):
        calls.append(True)
        entered.set()
        assert release.wait(10)
        raise ValueError("worker eventually returned")

    monkeypatch.setattr(module.verification, "verify", blocking_verify)
    bridge = Bridge(state)
    approve(bridge, scope)
    args = {**scope, "revision": revision, "operationId": "cancel-job", "hostConsent": True}
    bridge.call("verification.start", args)
    assert entered.wait(5)
    assert bridge.call("verification.cancel", {"operationId": "cancel-job"})["status"] == "cancel_requested"
    assert bridge.call("operation.get", {"operationId": "cancel-job"})["status"] == "cancel_requested"
    assert Bridge(state).call("operation.get", {"operationId": "cancel-job"})["status"] == "cancel_requested"
    release.set()
    result = wait_operation(bridge, "cancel-job")
    assert result["status"] == "incomplete" and "runId" not in result
    assert bridge.call("verification.start", args) == {"operationId": "cancel-job"}
    assert len(calls) == 1
    bridge.close()


def test_recovery_marks_orphan_interrupted_without_replay(quickstart, monkeypatch):
    import threading

    from mentat import bridge as module

    _, state, scope, revision = quickstart
    entered, release = threading.Event(), threading.Event()

    def blocking_verify(*args, **kwargs):
        entered.set()
        assert release.wait(10)
        raise ValueError("worker finished")

    monkeypatch.setattr(module.verification, "verify", blocking_verify)
    bridge = Bridge(state)
    approve(bridge, scope)
    args = {**scope, "revision": revision, "operationId": "orphan-job", "hostConsent": True}
    bridge.call("verification.start", args)
    assert entered.wait(5)
    bridge.close()
    assert Bridge(state).call("operation.get", {"operationId": "orphan-job"})["status"] == "incomplete"
    release.set()
    assert Bridge(state).call("verification.start", args) == {"operationId": "orphan-job"}
    assert Bridge(state).call("operation.get", {"operationId": "orphan-job"})["status"] == "incomplete"


def test_stdio_verification_acknowledged_before_notification(quickstart):
    import select

    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    proc = subprocess.Popen([*BRIDGE_LAUNCHER, "--state", str(state), "bridge", "--stdio"],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            bufsize=0)
    try:
        request = {"id": 17, "method": "verification.start", "params": {
            **scope, "revision": revision, "operationId": "stdio-job", "hostConsent": True}}
        proc.stdin.write((json.dumps(request) + "\n").encode())
        proc.stdin.flush()
        assert select.select([proc.stdout], [], [], 15)[0], "missing start response"
        first = json.loads(proc.stdout.readline())
        assert select.select([proc.stdout], [], [], 15)[0], "missing operation notification"
        second = json.loads(proc.stdout.readline())
        fixture = json.loads((Path(__file__).parent / "fixtures/cockpit-bridge-v2.json").read_text())
        assert first == fixture["examples"]["startResponse"]
        assert second["method"] == "operation.updated"
        assert second["params"]["status"] == "completed"
        assert second["params"]["assurance"]["status"] == "pass"
    finally:
        proc.stdin.close()
        assert proc.wait(timeout=10) == 0
        assert proc.stderr.read() == b""


def test_worker_launch_failure_reserves_id_and_close_is_safe(quickstart, monkeypatch):
    import threading

    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    args = {**scope, "revision": revision, "operationId": "launch-failed", "hostConsent": True}

    def fail_start(self):
        raise RuntimeError("no thread")

    monkeypatch.setattr(threading.Thread, "start", fail_start)
    with pytest.raises(RuntimeError, match="no thread"):
        bridge.call("verification.start", args)
    assert bridge.call("operation.get", {"operationId": "launch-failed"})["status"] == "failed"
    assert bridge.call("verification.start", args) == {"operationId": "launch-failed"}
    bridge.close()


def test_approval_review_contains_all_exact_committed_files(quickstart):
    repo, state, scope, _ = quickstart
    contract = json.loads(git(repo, "show", f"{scope['base']}:.mentat/contract.json"))
    contract["base_files"] = ["review-input.txt"]
    (repo / "review-input.txt").write_text("review this base file\n")
    (repo / ".mentat/contract.json").write_text(json.dumps(contract))
    base = commit(repo)
    scope = {**scope, "base": base}
    bridge = Bridge(state)
    review = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    artifacts = {item["path"]: item["content"] for item in review["artifacts"]}
    assert artifacts[".mentat/contract.json"] == git(repo, "show", f"{base}:.mentat/contract.json")
    assert artifacts[".mentat/check.sh"] == git(repo, "show", f"{base}:.mentat/check.sh") + "\n"
    assert artifacts["review-input.txt"] == "review this base file\n"
    summary = json.loads(artifacts["Execution summary (derived)"])
    assert summary["runner"] == "host"
    assert summary["claims_and_checks"][0]["behavior"][0]["effective_argv"]


@pytest.mark.parametrize("contents,reason", [(b"\xff", "UTF-8"), (b"\x00", "visible"), (b"a" * 910_000, "size limit")])
def test_approval_refuses_unreviewable_contract_contents(quickstart, contents, reason):
    repo, state, scope, _ = quickstart
    (repo / ".mentat/extra.txt").write_bytes(contents)
    scope = {**scope, "base": commit(repo)}
    bridge = Bridge(state)
    with pytest.raises(ValueError, match=reason):
        prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    assert not list((state / "decisions" / "pending").glob("*.json"))


def test_abandoned_reservation_is_interrupted_and_never_replayed(quickstart, monkeypatch):
    from mentat import bridge as module

    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    state.mkdir(mode=0o700)
    reservation = state / "bridge-operations" / "reserved"
    reservation.mkdir(parents=True)
    fixture = json.loads((Path(__file__).parent / "fixtures/cockpit-bridge-v2.json").read_text())
    snapshot = bridge.call("operation.get", {"operationId": "reserved"})
    assert_contains({**snapshot, "operationId": "orphan-job"}, fixture["examples"]["interrupted"])
    monkeypatch.setattr(module.verification, "verify", lambda *a, **k: pytest.fail("must not replay"))
    with pytest.raises(ValueError, match="unknown"):
        bridge.call("verification.start", {**scope, "revision": revision,
                    "operationId": "reserved", "hostConsent": True})
    assert bridge.call("operation.get", {"operationId": "reserved"})["status"] == "interrupted"


def test_live_reservation_creator_is_not_replayed(quickstart, monkeypatch):
    import threading

    from mentat import bridge as module

    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    reservation = state / "bridge-operations" / "paused"
    entered, release = threading.Event(), threading.Event()
    original_mkdir = Path.mkdir
    calls, replies = [], []
    args = {**scope, "revision": revision, "operationId": "paused", "hostConsent": True}

    def pause_after_mkdir(path, *args, **kwargs):
        result = original_mkdir(path, *args, **kwargs)
        if path == reservation and not kwargs.get("exist_ok", False):
            entered.set()
            assert release.wait(10)
        return result

    def verify(*args, **kwargs):
        calls.append(True)
        raise ValueError("test worker failed")

    monkeypatch.setattr(Path, "mkdir", pause_after_mkdir)
    monkeypatch.setattr(module.verification, "verify", verify)
    creator = threading.Thread(target=lambda: replies.append(bridge.call("verification.start", args)))
    creator.start()
    assert entered.wait(5)
    other = Bridge(state)
    reader = threading.Thread(target=lambda: replies.append(other.call("verification.start", args)))
    reader.start()
    release.set()
    creator.join(timeout=10)
    reader.join(timeout=10)
    assert not creator.is_alive() and not reader.is_alive()
    assert replies == [{"operationId": "paused"}, {"operationId": "paused"}]
    assert wait_operation(bridge, "paused")["status"] == "failed"
    assert len(calls) == 1
    bridge.close()
    other.close()


def test_review_keeps_mentat_base_directory_path(quickstart):
    repo, state, scope, _ = quickstart
    (repo / ".mentat/base").mkdir()
    (repo / ".mentat/base/notes.txt").write_text("committed notes\n")
    scope = {**scope, "base": commit(repo)}
    review = prepare(Bridge(state), "contract.approval", {**scope, "hostConsent": True})
    artifacts = {item["path"]: item["content"] for item in review["artifacts"]}
    assert artifacts[".mentat/base/notes.txt"] == "committed notes\n"


def test_freshness_tracks_verifier_scope_and_preserves_historical_acceptance(quickstart, monkeypatch):
    from dataclasses import replace

    from mentat import service as module

    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    result = CliRunner().invoke(cli.app, ["--state", str(state), "verify", "--repo", str(repo),
        "--base", scope["base"], "--runner", "host", "--rev", revision, "--json"])
    assert result.exit_code == 0, result.output
    run_id = json.loads(result.output)["run_id"]
    review = prepare(bridge, "acceptance", {**scope, "revision": revision,
                          "runId": run_id, "hostConsent": True})
    commit_decision(bridge, review)
    current = bridge.call("runs.get", {"runId": run_id, "revision": revision})["assurance"]
    assert current["freshness"] == "current" and current["accepted"] and not current["eligible"]
    real_load = module.load_project
    monkeypatch.setattr(module, "load_project", lambda *a: replace(real_load(*a), fingerprint="changed"))
    historical = bridge.call("runs.get", {"runId": run_id, "revision": revision})["assurance"]
    assert historical["freshness"] == "historical"
    assert historical["accepted"] and not historical["eligible"]
    assert historical["acceptance"]["actor"] == "cockpit_local_operator"


def test_wire_fixture_and_invalid_frames_do_not_dispatch(tmp_path):
    fixture = json.loads((Path(__file__).parent / "fixtures/cockpit-bridge-v2.json").read_text())
    requests = [fixture["initializeRequest"],
                {"id": 2, "method": "initialize", "params": {"protocol": 1}},
                {"id": 3, "method": "initialize", "params": {"protocol": True}}]
    raw = b"".join(json.dumps(request).encode() + b"\n" for request in requests)
    raw += b'{"id":4,"id":5,"method":"initialize","params":{"protocol":2}}\n'
    raw += b'{"id":6,"method":"initialize","params":{"protocol":2}}\n'
    output = io.BytesIO()
    serve(tmp_path / "state", io.BytesIO(raw), output)
    lines = [json.loads(line) for line in output.getvalue().splitlines()]
    assert lines[0]["id"] == fixture["initializeRequest"]["id"]
    assert lines[0]["result"]["protocol"] == 2
    assert set(fixture["methods"]) == set(METHODS)
    assert isinstance(lines[0]["result"]["instanceId"], str)
    assert all(line["error"]["code"] == "invalid_request" for line in lines[1:4])
    assert lines[4]["id"] == 6 and lines[4]["result"]["protocol"] == 2



def test_wire_examples_are_valid_requests_and_journal_entries(tmp_path):
    fixture = json.loads((Path(__file__).parent / "fixtures/cockpit-bridge-v2.json").read_text())
    request = fixture["examples"]["decisionRequest"]
    assert request["method"] == "decision.prepare"
    assert set(request["params"]) <= _ALLOWED["decision.prepare"]
    state = evidence.state_directory(tmp_path / "state")
    evidence.durable_directory(state / "decisions")
    (state / "decisions" / decisions.JOURNAL).write_bytes(json_bytes(fixture["examples"]["decisionEntry"]))
    assert decisions.read(state) == [fixture["examples"]["decisionEntry"]]


def test_oversized_and_non_utf8_frames_are_refused_and_the_stream_continues(tmp_path):
    raw = (b'{"id":1,"pad":"' + b"a" * 1_000_000 + b'"}\n'
           + b'{"id":2,"method":"initialize","params":{"protocol":2}}\n'
           + b'{"id":3,"method":"initialize","params":{"protocol":2},"pad":"\xff"}\n'
           + b'{"id":4,"method":"initialize","params":{"protocol":2}}\n')
    output = io.BytesIO()
    serve(tmp_path / "state", io.BytesIO(raw), output)
    lines = [json.loads(line) for line in output.getvalue().splitlines()]
    assert lines[0]["error"]["code"] == "invalid_request" and "id" in lines[0] and lines[0]["id"] is None
    assert lines[1]["id"] == 2 and lines[1]["result"]["protocol"] == 2
    assert lines[2]["id"] is None and lines[2]["error"]["code"] == "invalid_request"
    assert lines[3]["id"] == 4 and lines[3]["result"]["protocol"] == 2


def test_pending_cap_refuses_the_next_prepare(quickstart):
    _, state, scope, _ = quickstart
    evidence.state_directory(state)
    expires = (datetime.now(UTC) + timedelta(seconds=decision_store.TOKEN_SECONDS)).isoformat()
    for n in range(decision_store.MAX_PENDING):
        decision_store.store_pending(state, f"token-{n}", {"expiresAt": expires})
    with pytest.raises(decisions.DecisionError, match="Too many pending") as full:
        prepare(Bridge(state), "contract.approval", {**scope, "hostConsent": True})
    assert full.value.code == "conflict"


def test_token_is_never_written_to_the_state_directory(quickstart):
    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    prepared = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    token = prepared["token"].encode()
    assert not any(token in path.read_bytes() for path in state.rglob("*") if path.is_file())
    commit_decision(bridge, prepared)
    assert not any(token in path.read_bytes() for path in state.rglob("*") if path.is_file())


def test_pending_decisions_expire_are_single_use_and_survive_restart(quickstart):
    from mentat import evidence

    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    expired = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    token_file = next((state / "decisions" / "pending").glob("*.json"))
    record = evidence.read_json(token_file)
    evidence.write_record(token_file, evidence.json_bytes({**record, "expiresAt": "2000-01-01T00:00:00+00:00"}))
    for _ in range(2):
        with pytest.raises(ValueError, match="invalid, expired, or already used"):
            commit_decision(bridge, expired)
    live = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    entry = commit_decision(Bridge(state), live)
    assert entry["kind"] == "contract.approval"
    assert commit_decision(Bridge(state), live) == entry


def test_completed_operation_revalidates_assurance_after_restart(quickstart):
    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    params = {**scope, "revision": revision, "operationId": "durable", "hostConsent": True}
    bridge.call("verification.start", params)
    finished = wait_operation(bridge, "durable")
    assert finished["status"] == "completed"
    assert finished["assurance"]["freshness"] == "current"
    assert finished["assurance"]["eligible"]
    bridge.close()

    restarted = Bridge(state)
    current = restarted.call("operation.get", {"operationId": "durable"})
    assert current["runId"] == finished["runId"]
    assert current["assurance"]["freshness"] == "current"
    assert current["assurance"]["eligible"]

    journal = state / "decisions" / "journal.jsonl"
    original_journal = journal.read_bytes()
    journal.write_bytes(original_journal.replace(b'"approved_at":"', b'"approved_at":"2', 1))
    with pytest.raises(ValueError, match="Decision journal is invalid"):
        restarted.call("operation.get", {"operationId": "durable"})

    journal.write_bytes(original_journal)
    restored = restarted.call("operation.get", {"operationId": "durable"})
    assert restored["assurance"]["freshness"] == "current"
    assert restored["assurance"]["eligible"]
    manifest = state / "runs" / finished["runId"] / "manifest.json"
    manifest.write_bytes(manifest.read_bytes() + b" ")
    try:
        tampered = restarted.call("operation.get", {"operationId": "durable"})
    except (ValueError, OSError):
        pass  # Rejecting an unverifiable record also preserves the invariant.
    else:
        assert not tampered.get("assurance", {}).get("eligible", False)
        assert tampered.get("assurance", {}).get("freshness") != "current"
    restarted.close()


def test_runs_list_skips_non_project_records_in_shared_state(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    result = CliRunner().invoke(cli.app, ["--state", str(state), "verify", "--repo", str(repo),
        "--base", scope["base"], "--runner", "host", "--rev", revision, "--json"])
    assert result.exit_code == 0, result.output
    project_run = json.loads(result.output)["run_id"]
    for run_id, kind in (("a" * 32, "verification"), ("b" * 32, "evaluation")):
        evidence.save_run(state, {"run_id": run_id, "kind": kind, "status": "pass"}, {})
    for params in ({}, scope):
        runs = bridge.call("runs.list", params)["runs"]
        assert {run["runId"] for run in runs} == {project_run}
        assert runs[0]["revision"] == revision


def test_evidence_projection_historical_scope_and_legacy_bundle(quickstart):
    from test_evidence_comparison import save

    repo, state, scope, revision = quickstart
    state = evidence.state_directory(state)
    first, second = "a" * 32, "b" * 32
    old = save(state, first, repo=str(repo), revision=revision, base=scope["base"],
               claims=[{"id": "claim", "statement": "Example behavior", "assumptions": ["flat condition"]}])
    save(state, second, repo=str(repo), revision=revision, base="f" * 40, contract_digest="e" * 64)
    record = json.loads((old / "manifest.json").read_bytes())
    record["claims"][0]["provenance"] = {"origin": "declared", "citations": [{
        "commit": revision, "blob": "d" * 40, "path": "src/example.py", "start_line": 1, "end_line": 2}]}
    record["claims"][0]["assurance"] = {"bounds": [{"id": "condition", "statement": "Input is valid",
        "kind": "assumed", "assumption": "flat condition"}]}
    record["model_checks"][0]["artifact_omissions"] = ["missing-proof.txt"]
    record["model_checks"][0]["log_omissions"] = ["stderr"]
    raw = evidence.json_bytes(record)
    (old / "manifest.json").write_bytes(raw)
    (state / "receipts" / first).write_text(evidence.digest(raw))
    before = {"runId": first, "base": scope["base"], "revision": revision,
              "runner": "host", "contractDigest": "c" * 64}
    after = {**before, "runId": second, "base": "f" * 40, "contractDigest": "e" * 64}
    bridge = Bridge(state)
    result = bridge.call("evidence.inspect", {"repo": str(repo), **before})
    claim = result["claims"][0]
    assert claim["assumptions"] == ["flat condition"]
    assert claim["assurance"]["bounds"][0]["assumption"] == "flat condition"
    assert claim["locations"][0]["path"] == "src/example.py"
    formal = next(check for check in claim["checks"] if check["method"] == "formal")
    assert formal["engine"] == "z3" and formal["artifactOmissions"] == ["missing-proof.txt"]
    assert formal["logOmissions"] == ["stderr"]
    behavior = next(check for check in claim["checks"] if check["method"] == "behavior")
    assert behavior["artifacts"]["witness.json"] == {
        "name": "example.witness.json", "sha256": evidence.digest(b"{}")}
    old_claim = bridge.call("evidence.inspect", {"repo": str(repo), **after})["claims"][0]
    assert old_claim["assumptions"] == [] and "locations" not in old_claim
    assert "assurance" not in old_claim
    params = {"repo": str(repo), "before": before, "after": after}
    with pytest.raises(ValueError, match="matching scope"):
        bridge.call("evidence.compareScoped", params)
    result = bridge.call("evidence.compareScoped", {**params, "acrossContracts": True})
    assert result["scopeDifferences"] == ["base", "contract_digest"]
    assert result["claims"][0]["definition"] == "unavailable"
    assert "unavailable" in result["inputChanges"].values()
    assert str(state) not in json.dumps(result)



def test_review_blocks_acceptance_until_resumed(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    run_id = verify_run(repo, state, scope, revision)
    candidate = {**scope, "revision": revision, "runId": run_id, "hostConsent": True}
    deferred = commit_decision(bridge, prepare(bridge, "review", {**candidate, "action": "defer",
                                                                  "reason": "Needs a second look"}))
    assert deferred["choice"] == "defer" and deferred["actor"] == "cockpit_local_operator"
    assurance = bridge.call("runs.get", {"runId": run_id, "revision": revision})["assurance"]
    assert assurance["review"] == {"status": "defer", "entry": deferred} and not assurance["eligible"]
    with pytest.raises(ValueError, match="not valid"):
        prepare(bridge, "acceptance", candidate)
    commit_decision(bridge, prepare(bridge, "review", {**candidate, "action": "resume"}))
    assert bridge.call("runs.get", {"runId": run_id, "revision": revision})["assurance"]["review"]["status"] == "pending"
    accepted = commit_decision(Bridge(state), prepare(Bridge(state), "acceptance", candidate))
    assert accepted["kind"] == "acceptance"
    with pytest.raises(ValueError, match="not valid"):
        prepare(bridge, "review", {**candidate, "action": "reject", "reason": "too late"})
    assert Bridge(state).call("decision.get", {"requestId": deferred["requestId"]})["entry"] == deferred




def test_lost_commit_reply_reconciles_by_request_id(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    run_id = verify_run(repo, state, scope, revision)
    params = {**scope, "revision": revision, "runId": run_id, "hostConsent": True,
              "action": "reject", "reason": "Not this change", "requestId": "lost-reply"}
    review = prepare(bridge, "review", params)
    entry = commit_decision(bridge, review)  # the reply to this commit is lost in transit
    assert bridge.call("decision.get", {"requestId": "lost-reply"})["entry"] == entry
    assert prepare(bridge, "review", params)["entry"] == entry
    assert commit_decision(bridge, review) == entry  # the retried commit returns the entry it wrote
    with pytest.raises(decisions.DecisionError, match="already used for another") as conflict:
        prepare(bridge, "review", {**params, "reason": "different"})
    assert conflict.value.code == "conflict"


def test_malformed_journal_blocks_decisions_and_acceptance(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    run_id = verify_run(repo, state, scope, revision)
    journal = state / "decisions" / "journal.jsonl"
    journal.write_bytes(journal.read_bytes() + b"not a journal entry\n")
    with pytest.raises(ValueError, match="journal is invalid"):
        prepare(bridge, "acceptance", {**scope, "revision": revision, "runId": run_id, "hostConsent": True})
    with pytest.raises(ValueError, match="journal is invalid"):
        bridge.call("runs.get", {"runId": run_id, "revision": revision})
    with pytest.raises(ValueError, match="journal is invalid"):
        service.inspect(state, Bridge(state).project(scope))



def test_rejection_is_final_and_requires_a_reason(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    run_id = verify_run(repo, state, scope, revision)
    candidate = {**scope, "revision": revision, "runId": run_id, "hostConsent": True}
    with pytest.raises(ValueError, match="reason"):
        prepare(bridge, "review", {**candidate, "action": "reject", "reason": "   "})
    commit_decision(bridge, prepare(bridge, "review", {**candidate, "action": "reject", "reason": "No"}))
    for action in ("resume", "reject", "defer"):
        with pytest.raises(ValueError, match="not valid"):
            prepare(bridge, "review", {**candidate, "action": action, "reason": "Again"})
    with pytest.raises(ValueError, match="not valid"):
        prepare(bridge, "acceptance", candidate)
    assurance = bridge.call("runs.get", {"runId": run_id, "revision": revision})["assurance"]
    assert assurance["review"]["status"] == "reject" and not assurance["eligible"]




def test_tampered_journal_entries_fail_closed(quickstart):
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    run_id = verify_run(repo, state, scope, revision)
    candidate = {**scope, "revision": revision, "runId": run_id, "hostConsent": True}
    commit_decision(bridge, prepare(bridge, "review", {**candidate, "action": "defer", "reason": "Wait"}))
    journal = state / "decisions" / "journal.jsonl"
    original = journal.read_bytes()
    lines = original.splitlines(keepends=True)
    assert len(lines) == 2
    # A changed actor on the first entry breaks the previous-line hash that the second entry carries.
    journal.write_bytes(lines[0].replace(b'"actor":"cockpit_local_operator"', b'"actor":"cli_tty"') + lines[1])
    with pytest.raises(ValueError, match="journal is invalid"):
        bridge.call("decision.list", {})
    # A changed subject no longer matches its recorded digest.
    journal.write_bytes(lines[0].replace(b'"approved_at":"', b'"approved_at":"2', 1) + lines[1])
    with pytest.raises(ValueError, match="journal is invalid"):
        bridge.call("decision.list", {})
    # A removed entry breaks the sequence.
    journal.write_bytes(lines[1])
    with pytest.raises(ValueError, match="journal is invalid"):
        bridge.call("decision.list", {})
    journal.write_bytes(original)
    assert len(bridge.call("decision.list", {})["entries"]) == 2


def test_scoped_runs_list_does_not_read_unrelated_artifacts(quickstart, monkeypatch):
    from test_evidence_comparison import save

    repo, state, scope, revision = quickstart
    state = evidence.state_directory(state)
    selected, unrelated = "a" * 32, "b" * 32
    save(state, selected, repo=str(repo), revision=revision, base=scope["base"])
    other = save(state, unrelated, repo=str(repo), revision=revision, base="f" * 40)
    artifact = next(path for path in other.iterdir() if path.name != "manifest.json")
    artifact.write_bytes(b"corrupt unrelated artifact")
    bridge = Bridge(state)
    assert [run["runId"] for run in bridge.call("runs.list", scope)["runs"]] == [selected]
    with pytest.raises(ValueError, match="integrity"):
        bridge.call("runs.list", {})
    (state / "receipts" / unrelated).write_text("bad")
    with pytest.raises(ValueError, match="integrity"):
        bridge.call("runs.list", scope)


def test_failed_reservation_sync_never_dispatches(quickstart, monkeypatch):
    from mentat import bridge as module

    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    calls = []
    monkeypatch.setattr(module.verification, "verify", lambda *a, **kw: calls.append(True))
    sync = evidence.sync_directory

    def fail_reservation(path):
        if path.name == "bridge-operations":
            raise OSError("reservation sync failed")
        sync(path)

    monkeypatch.setattr(evidence, "sync_directory", fail_reservation)
    args = {**scope, "revision": revision, "operationId": "sync-job", "hostConsent": True}
    with pytest.raises(OSError, match="reservation sync failed"):
        bridge.call("verification.start", args)
    monkeypatch.setattr(evidence, "sync_directory", sync)
    with pytest.raises(ValueError, match="scope is unknown"):
        bridge.call("verification.start", args)
    assert bridge.call("operation.get", {"operationId": "sync-job"})["status"] == "interrupted"
    assert not calls


def test_cancel_sync_failure_is_not_acknowledged(quickstart, monkeypatch):
    import threading

    from mentat import bridge as module

    _, state, scope, revision = quickstart
    entered, release = threading.Event(), threading.Event()
    notifications = []

    def blocking_verify(*args, **kwargs):
        entered.set()
        assert release.wait(10)
        raise ValueError("worker stopped")

    monkeypatch.setattr(module.verification, "verify", blocking_verify)
    bridge = Bridge(state, notify=notifications.append)
    approve(bridge, scope)
    args = {**scope, "revision": revision, "operationId": "cancel-sync", "hostConsent": True}
    bridge.call("verification.start", args)
    assert entered.wait(5)
    sync = evidence.sync_directory

    def fail_cancel(path):
        if path.name == "cancel-sync":
            raise OSError("cancel sync failed")
        sync(path)

    monkeypatch.setattr(evidence, "sync_directory", fail_cancel)
    try:
        with pytest.raises(OSError, match="cancel sync failed"):
            bridge.call("verification.cancel", {"operationId": "cancel-sync"})
        assert notifications == []
        with pytest.raises(OSError, match="cancel sync failed"):
            bridge.call("operation.get", {"operationId": "cancel-sync"})
        monkeypatch.setattr(evidence, "sync_directory", sync)
        assert bridge.call("verification.cancel", {"operationId": "cancel-sync"})["status"] == "cancel_requested"
    finally:
        monkeypatch.setattr(evidence, "sync_directory", sync)
        release.set()
        bridge.close()


def test_failed_receipt_sync_retry_never_dispatches(quickstart, monkeypatch):
    from mentat import bridge as module

    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    calls = []
    monkeypatch.setattr(module.verification, "verify", lambda *a, **kw: calls.append(True))
    sync = evidence.sync_directory
    operation = state / "bridge-operations" / "receipt-sync"

    def fail_receipt(path):
        if path == operation and (path / "receipt.json").exists():
            raise OSError("receipt sync failed")
        sync(path)

    monkeypatch.setattr(evidence, "sync_directory", fail_receipt)
    args = {**scope, "revision": revision, "operationId": "receipt-sync", "hostConsent": True}
    with pytest.raises(OSError, match="receipt sync failed"):
        bridge.call("verification.start", args)
    with pytest.raises(OSError, match="receipt sync failed"):
        bridge.call("verification.start", args)
    with pytest.raises(OSError, match="receipt sync failed"):
        bridge.call("operation.get", {"operationId": "receipt-sync"})
    monkeypatch.setattr(evidence, "sync_directory", sync)
    assert bridge.call("verification.start", args) == {"operationId": "receipt-sync"}
    assert bridge.call("operation.get", {"operationId": "receipt-sync"})["status"] == "failed"
    assert not calls


def test_terminal_receipt_sync_failure_is_not_acknowledged(tmp_path, monkeypatch):
    state = evidence.state_directory(tmp_path / "state")
    directory = state / "bridge-operations" / "terminal-sync"
    evidence.durable_directory(directory)
    sync = evidence.sync_directory

    def fail_receipt(path):
        if path == directory and (path / "receipt.json").exists():
            raise OSError("terminal sync failed")
        sync(path)

    monkeypatch.setattr(evidence, "sync_directory", fail_receipt)
    with pytest.raises(OSError, match="terminal sync failed"):
        evidence.write_record(directory / "receipt.json", evidence.json_bytes(
            {"operationId": "terminal-sync", "status": "completed"}))
    bridge = Bridge(state)
    with pytest.raises(OSError, match="terminal sync failed"):
        bridge.call("operation.get", {"operationId": "terminal-sync"})
    monkeypatch.setattr(evidence, "sync_directory", sync)
    assert bridge.call("operation.get", {"operationId": "terminal-sync"})["status"] == "completed"


@pytest.mark.parametrize("change", ["move-before", "move-after", "reseal-before", "reseal-after", "none"])
def test_scoped_compare_rechecks_manifests_after_both_snapshots(quickstart, monkeypatch, change):
    from test_evidence_comparison import save

    repo, state, scope, revision = quickstart
    state = evidence.state_directory(state)
    ids = ("a" * 32, "b" * 32)
    refs = []
    for run_id in ids:
        save(state, run_id, repo=str(repo), revision=revision, base=scope["base"])
        refs.append({"runId": run_id, "base": scope["base"], "revision": revision,
                     "runner": "host", "contractDigest": "c" * 64})
    original_read = evidence.read_run_snapshot
    reads = []
    artifact_reads = []
    original_bytes = Path.read_bytes

    def counted_bytes(path):
        if path.name == "example.witness.json":
            artifact_reads.append(path)
        return original_bytes(path)

    def race_read(state, run_id):
        result = original_read(state, run_id)
        reads.append(run_id)
        if len(reads) == 2 and change != "none":
            target = ids[0 if change.endswith("before") else 1]
            manifest = state / "runs" / target / "manifest.json"
            if change.startswith("move"):
                manifest.rename(manifest.with_name("moved-manifest.json"))
            else:
                raw = original_bytes(manifest) + b" "
                manifest.write_bytes(raw)
                (state / "receipts" / target).write_text(evidence.digest(raw))
        return result

    monkeypatch.setattr(Path, "read_bytes", counted_bytes)
    monkeypatch.setattr(evidence, "read_run_snapshot", race_read)
    params = {"repo": str(repo), "before": refs[0], "after": refs[1]}
    if change == "none":
        assert Bridge(state).call("evidence.compareScoped", params)["status"] == "pass"
    else:
        with pytest.raises((ValueError, OSError)):
            Bridge(state).call("evidence.compareScoped", params)
    assert reads == list(ids)
    assert len(artifact_reads) == 2


def test_replayed_approval_returns_its_entry_after_the_clock_moves(quickstart):
    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    prepared = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    with pytest.raises(decisions.DecisionError) as wrong:
        bridge.call("decision.commit", {"token": prepared["token"], "requestId": uuid4().hex})
    assert wrong.value.code == "conflict"
    entry = commit_decision(bridge, prepared)
    time.sleep(1.1)  # approved_at has one-second resolution; the replay must not depend on it
    replay = {**scope, "hostConsent": True, "kind": "contract.approval", "requestId": prepared["requestId"]}
    assert bridge.call("decision.prepare", replay) == {"entry": entry}
    other_runner = {**scope, "runner": "docker"}
    with pytest.raises(decisions.DecisionError) as reused:
        prepare(bridge, "contract.approval", {**other_runner, "requestId": prepared["requestId"]})
    assert reused.value.code == "conflict"
    assert decisions.read(state) == [entry]


def test_transient_revalidation_failure_keeps_the_token_for_a_retry(quickstart, monkeypatch):
    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    prepared = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    monkeypatch.setattr(service, "load_project", lambda *args: (_ for _ in ()).throw(OSError("transient read failure")))
    with pytest.raises(decisions.DecisionError, match="nothing was written") as transient:
        commit_decision(bridge, prepared)
    assert transient.value.code == "internal"
    assert decisions.read(state) == []
    monkeypatch.undo()
    entry = commit_decision(bridge, prepared)
    assert decisions.read(state) == [entry]


def test_commit_replay_conflicts_only_with_a_live_token_for_another_decision(quickstart):
    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    entry = approve(bridge, scope)
    request_id = entry["requestId"]
    future = (datetime.now(UTC) + timedelta(seconds=60)).isoformat()
    past = (datetime.now(UTC) - timedelta(seconds=1)).isoformat()

    def token_record(subject, requested, expires):
        return {"kind": "contract.approval", "subject": subject, "subjectDigest": "0" * 64, "choice": "approve",
                "requestId": requested, "expiresAt": expires, "revalidate": {}}

    other_runner = {**entry["subject"], "runner": "docker"}
    same_identity = {**entry["subject"], "approved_at": "2026-01-01T00:00:00+00:00"}
    refused = {
        "live token for another decision": token_record(other_runner, request_id, future),
        "live token under another requestId": token_record(same_identity, "other-request", future),
    }
    for name, record in refused.items():
        decision_store.store_pending(state, "forged", record)
        with pytest.raises(decisions.DecisionError, match="already used for another") as conflict:
            bridge.call("decision.commit", {"token": "forged", "requestId": request_id})
        assert conflict.value.code == "conflict", name
        decision_store._pending_path(state, "forged").unlink()
    decision_store.store_pending(state, "forged", token_record(other_runner, request_id, past))
    assert bridge.call("decision.commit", {"token": "forged", "requestId": request_id}) == {"entry": entry}
    decision_store._pending_path(state, "forged").write_bytes(b"{")  # unreadable counts as absent
    assert bridge.call("decision.commit", {"token": "forged", "requestId": request_id}) == {"entry": entry}


def test_error_after_the_append_burns_the_token_and_reports_unknown(quickstart, monkeypatch):
    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    prepared = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    real_locked = decision_store.locked

    @contextmanager
    def fail_after_the_append(target):
        with real_locked(target):
            yield
        raise OSError("simulated failure after the append")

    monkeypatch.setattr(decision_store, "locked", fail_after_the_append)
    with pytest.raises(decisions.DecisionError, match="outcome is unknown") as unknown:
        commit_decision(bridge, prepared)
    assert unknown.value.code == "internal"
    monkeypatch.undo()
    assert decision_store.pending_record(state, prepared["token"]) is None
    assert [entry["kind"] for entry in decisions.read(state)] == ["contract.approval"]


def test_failed_removal_of_a_claimed_token_does_not_change_the_commit(quickstart, monkeypatch, caplog):
    _, state, scope, _ = quickstart
    bridge = Bridge(state)
    prepared = prepare(bridge, "contract.approval", {**scope, "hostConsent": True})
    real_unlink = Path.unlink

    def unlink(self, missing_ok=False):
        if self.suffix == ".claimed":
            raise OSError("simulated removal failure")
        return real_unlink(self, missing_ok=missing_ok)

    monkeypatch.setattr(Path, "unlink", unlink)
    entry = commit_decision(bridge, prepared)
    monkeypatch.undo()
    assert decisions.read(state) == [entry]
    assert "Could not remove claimed decision token" in caplog.text


def test_assurance_that_cannot_fit_the_budget_is_an_error_not_a_snapshot(quickstart, monkeypatch):
    _, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    bridge.call("verification.start", {**scope, "revision": revision, "operationId": "oversized",
                                       "hostConsent": True})
    assert wait_operation(bridge, "oversized")["status"] == "completed"
    monkeypatch.setattr(service, "assurance", lambda *args: {"padding": "x" * 600_000})
    with pytest.raises(ValueError, match="Assurance exceeds the message limit"):
        bridge.call("operation.get", {"operationId": "oversized"})


def test_cli_and_bridge_write_the_same_approval(quickstart, monkeypatch, tmp_path):
    from types import SimpleNamespace

    _, state, scope, _ = quickstart
    cli_state = tmp_path / "cli-state"
    monkeypatch.setattr(cli, "uuid4", lambda: SimpleNamespace(hex="approve-id"))
    monkeypatch.setattr(cli, "operator_confirm", lambda _: None)
    scope_args = ["--repo", scope["repo"], "--base", scope["base"], "--runner", "host"]
    digest = json.loads(CliRunner().invoke(cli.app, ["--state", str(cli_state), "spec", "check", *scope_args,
                                                     "--json"]).output)["contract_digest"]
    assert CliRunner().invoke(cli.app, ["--state", str(cli_state), "spec", "approve", digest,
                                        *scope_args]).exit_code == 0
    commit_decision(Bridge(state), prepare(Bridge(state), "contract.approval", {
        **scope, "hostConsent": True, "requestId": "approve-id"}))

    def comparable(entry):
        # Time fields differ between two real clocks; the rest of the entry must match.
        subject = {k: v for k, v in entry["subject"].items() if k != "approved_at"}
        return {k: v for k, v in entry.items() if k not in ("actor", "at", "prev", "digest", "subject", "subjectDigest")} | {"subject": subject}

    (bridge_entry,), (cli_entry,) = decisions.read(state), decisions.read(cli_state)
    assert comparable(cli_entry) == comparable(bridge_entry)
    assert (bridge_entry["actor"], cli_entry["actor"]) == ("cockpit_local_operator", "cli_tty")


def test_cli_and_bridge_write_identical_entries_for_every_kind(quickstart, monkeypatch, tmp_path):
    from types import SimpleNamespace

    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    accepted_run, rejected_run = verify_run(repo, state, scope, revision), verify_run(repo, state, scope, revision)
    cli_state = tmp_path / "cli-state"
    shutil.copytree(state, cli_state)  # the same approval and runs, written by the other path
    request_ids = iter(["reject-id", "accept-id"])  # the CLI prepares in this order
    monkeypatch.setattr(cli, "uuid4", lambda: SimpleNamespace(hex=next(request_ids)))
    monkeypatch.setattr(cli, "operator_confirm", lambda _: None)
    scope_args = ["--repo", scope["repo"], "--base", scope["base"], "--runner", "host"]
    commit_decision(bridge, prepare(bridge, "review", {
        **scope, "revision": revision, "runId": rejected_run, "hostConsent": True, "action": "reject",
        "reason": "Not this change", "requestId": "reject-id"}))
    commit_decision(bridge, prepare(bridge, "acceptance", {
        **scope, "revision": revision, "runId": accepted_run, "hostConsent": True, "requestId": "accept-id"}))
    for args in (["review", "reject", rejected_run, *scope_args, "--reason", "Not this change"],
                 ["accept", accepted_run, *scope_args]):
        result = CliRunner().invoke(cli.app, ["--state", str(cli_state), *args])
        assert result.exit_code == 0, result.output

    def without_actor_and_time(entries):
        # prev and digest hash the earlier lines, which carry their own times, so the chain check covers them.
        return [{k: v for k, v in entry.items() if k not in ("actor", "at", "prev", "digest")} for entry in entries]

    bridge_entries, cli_entries = decisions.read(state), decisions.read(cli_state)
    assert [entry["kind"] for entry in bridge_entries[-2:]] == ["review", "acceptance"]
    assert without_actor_and_time(cli_entries) == without_actor_and_time(bridge_entries)
    assert [entry["actor"] for entry in bridge_entries[-2:]] == ["cockpit_local_operator"] * 2
    assert [entry["actor"] for entry in cli_entries[-2:]] == ["cli_tty"] * 2
