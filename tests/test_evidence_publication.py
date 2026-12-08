import concurrent.futures
import json
import threading
from pathlib import Path

import pytest
from typer.testing import CliRunner

from mentat import evidence
from mentat.cli import app

RUN_ID = "a" * 32


def record(revision="b" * 40):
    return {
        "run_id": RUN_ID,
        "status": "pass",
        "revision": revision,
        "contract_digest": "c" * 64,
        "reproduce": "mentat verify",
    }


@pytest.mark.parametrize("failed_file", ["result.json", "manifest.json", RUN_ID])
def test_staging_write_failure_leaves_no_visible_run(tmp_path, monkeypatch, failed_file):
    write = evidence.write_record

    def fail(path, data):
        if path.name == failed_file:
            raise OSError("injected write failure")
        return write(path, data)

    monkeypatch.setattr(evidence, "write_record", fail)
    with pytest.raises(OSError, match="injected"):
        evidence.save_run(tmp_path, record(), {"result.json": b"data"})
    assert not (tmp_path / "runs" / RUN_ID).exists()
    with pytest.raises(FileNotFoundError):
        evidence.read_run(tmp_path, RUN_ID)
    assert not (tmp_path / "receipts" / RUN_ID).exists()


def test_failed_rename_can_retry_same_id_with_different_manifest(tmp_path, monkeypatch):
    rename = Path.rename

    def fail_bundle(path, target):
        if path.name == "bundle":
            raise OSError("injected rename failure")
        return rename(path, target)

    monkeypatch.setattr(Path, "rename", fail_bundle)
    with pytest.raises(OSError, match="injected"):
        evidence.save_run(tmp_path, record(), {"result.json": b"old"})
    assert not (tmp_path / "runs" / RUN_ID).exists()
    assert (tmp_path / "receipts" / RUN_ID).exists()
    with pytest.raises(FileNotFoundError):
        evidence.read_run(tmp_path, RUN_ID)

    monkeypatch.setattr(Path, "rename", rename)
    evidence.save_run(tmp_path, record("d" * 40), {"result.json": b"new"})
    bundle, saved = evidence.read_run(tmp_path, RUN_ID)
    assert saved["revision"] == "d" * 40
    assert (bundle / "result.json").read_bytes() == b"new"


def test_reader_sees_no_run_until_bundle_is_published(tmp_path, monkeypatch):
    ready = threading.Event()
    release = threading.Event()
    rename = Path.rename

    def pause_bundle(path, target):
        if path.name == "bundle":
            ready.set()
            assert release.wait(5), "reader did not release publication"
        return rename(path, target)

    monkeypatch.setattr(Path, "rename", pause_bundle)
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
        future = executor.submit(evidence.save_run, tmp_path, record(), {"result.json": b"data"})
        try:
            assert ready.wait(5), "publisher did not reach rename"
            with pytest.raises(FileNotFoundError):
                evidence.read_run(tmp_path, RUN_ID)
        finally:
            release.set()
        future.result(timeout=5)
    assert evidence.read_run(tmp_path, RUN_ID)[1]["revision"] == "b" * 40


def test_concurrent_same_id_keeps_winning_manifest_and_receipt(tmp_path, monkeypatch):
    ready = threading.Barrier(2, timeout=5)
    write = evidence.write_record

    def sync_staging(path, data):
        write(path, data)
        if path.name == "manifest.json":
            ready.wait()

    monkeypatch.setattr(evidence, "write_record", sync_staging)

    def publish(revision):
        try:
            evidence.save_run(tmp_path, record(revision), {"result.json": revision.encode()})
            return "saved", revision
        except FileExistsError:
            return "duplicate", revision

    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as executor:
        results = list(executor.map(publish, ["b" * 40, "d" * 40]))
    assert sorted(result[0] for result in results) == ["duplicate", "saved"]
    monkeypatch.setattr(evidence, "write_record", write)
    winner = next(revision for result, revision in results if result == "saved")
    bundle, saved = evidence.read_run(tmp_path, RUN_ID)
    assert saved["revision"] == winner
    assert (bundle / "result.json").read_bytes() == winner.encode()
    with pytest.raises(FileExistsError):
        evidence.save_run(tmp_path, record("e" * 40), {})
    assert evidence.read_run(tmp_path, RUN_ID)[1]["revision"] == winner


@pytest.mark.parametrize(
    ("checks", "normal", "incomplete_first"),
    [
        ([], "incomplete", "incomplete"),
        ([{}], "incomplete", "incomplete"),
        ([{"status": "unknown"}, {"status": "violation"}], "incomplete", "incomplete"),
        ([{"status": "pass"}], "pass", "pass"),
        ([{"status": "violation"}, {"status": "pass"}], "violation", "violation"),
        ([{"status": "incomplete"}, {"status": "pass"}], "incomplete", "incomplete"),
        ([{"status": "incomplete"}, {"status": "violation"}], "violation", "incomplete"),
    ],
)
def test_status_precedence_and_invalid_results(checks, normal, incomplete_first):
    assert evidence.status(checks) == normal
    assert evidence.status(checks, incomplete_first=True) == incomplete_first


def test_export_of_missing_run_does_not_create_state(tmp_path):
    state = tmp_path / "missing" / "state"
    result = CliRunner().invoke(
        app, ["--state", str(state), "evidence", "export", "a" * 32]
    )
    assert result.exit_code == 2, result.output
    assert not state.exists()


def test_export_of_saved_polaris_run_is_refused(tmp_path):
    # Polaris verify saves a schema-1 "verification" record; only project verification runs export.
    state = evidence.state_directory(tmp_path / "state")
    run_id = "d" * 32
    evidence.save_run(
        state,
        {
            "schema_version": 1,
            "kind": "verification",
            "run_id": run_id,
            "status": "pass",
            "revision": "c" * 40,
            "contract_digest": "e" * 64,
            "model_checks": [],
            "cases": [],
            "regressions": [],
            "advisory_results": ["regressions"],
            "reproduce": "mentat showcase polaris verify",
        },
        {},
    )
    out = tmp_path / "bundle"
    result = CliRunner().invoke(
        app, ["--state", str(state), "evidence", "export", run_id, "--out", str(out), "--json"]
    )
    assert result.exit_code == 2, result.output
    assert "Only a project verification run can be exported" in json.loads(result.output)["detail"]
    assert not out.exists()


def test_publication_syncs_receipt_before_publishing_bundle(tmp_path, monkeypatch):
    events = []
    sync = evidence.sync_directory
    rename = Path.rename

    def record_sync(path):
        events.append(("sync", path))
        sync(path)

    def record_rename(path, target):
        if path.name == "bundle":
            events.append(("publish", target))
        return rename(path, target)

    monkeypatch.setattr(evidence, "sync_directory", record_sync)
    monkeypatch.setattr(Path, "rename", record_rename)
    evidence.save_run(tmp_path, record(), {"result.json": b"data"})
    publish = events.index(("publish", tmp_path / "runs" / RUN_ID))
    assert ("sync", tmp_path / "receipts") in events[:publish]
    assert any(event == "sync" and path.name == "bundle" for event, path in events[:publish])
    assert ("sync", tmp_path / "runs") in events[publish + 1:]


def test_publication_directory_sync_failure_is_not_acknowledged(tmp_path, monkeypatch):
    sync = evidence.sync_directory

    def fail_receipts(path):
        if path.name == "receipts":
            raise OSError("injected directory sync failure")
        sync(path)

    monkeypatch.setattr(evidence, "sync_directory", fail_receipts)
    with pytest.raises(OSError, match="injected"):
        evidence.save_run(tmp_path, record(), {"result.json": b"data"})
    assert not (tmp_path / "runs" / RUN_ID).exists()
