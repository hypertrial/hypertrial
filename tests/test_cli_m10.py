"""The M10 CLI: spec check against the last approved base, evidence inspect and run export, through mentat.cli."""

import json
import sys

import pytest
from helpers import commit, git
from typer.testing import CliRunner

from mentat import cli, evidence

RUN_ID = "e" * 32
PRIVATE = ("PRIVATE_COMMAND", "PRIVATE_DIAGNOSTIC")


@pytest.fixture
def repo(tmp_path):
    path = tmp_path / "repo"
    path.mkdir()
    git(path, "init", "-q")
    git(path, "config", "user.name", "Test")
    git(path, "config", "user.email", "test@example.com")
    (path / ".mentat").mkdir()
    (path / ".mentat/p.smt2").write_text("(assert true)\n")
    (path / ".mentat/check.py").write_text("pass\n")
    manifest = {
        "version": 1,
        "claims": [{"id": "claim", "statement": "Original claim"}],
        "formal": [
            {"id": "proof", "claim": "claim", "engine": "z3", "source": "p.smt2", "expected": "sat"}
        ],
        "behavior": [
            {"id": "behavior", "claim": "claim", "argv": [sys.executable, "{checks}/check.py"]}
        ],
    }
    return path, manifest


def save(path, manifest):
    (path / ".mentat/contract.json").write_text(json.dumps(manifest))
    return commit(path)


def scope(path, base):
    return ["--repo", str(path), "--base", base]


def save_run(state, run_id):
    record = {
        "schema_version": 2,
        "kind": "project-verification",
        "run_id": run_id,
        "revision": "d" * 40,
        "repo": "/repo",
        "base": "b" * 40,
        "contract_digest": "c" * 64,
        "status": "violation",
        "claims": [{"id": "claim", "statement": "Example behavior"}],
        "model_checks": [{"id": "model", "claim": "claim", "kind": "z3", "status": "pass", "detail": "pass"}],
        "behavior_checks": [{"id": "behavior", "claim": "claim"}],
        "cases": [{"case_id": "behavior", "status": "violation", "checks": [
            {"id": "behavior", "claim": "claim", "status": "violation", "detail": "PRIVATE_DIAGNOSTIC",
             "artifacts": {"witness.json": "example.witness.json"}}]}],
        "behavior_skipped": False,
        "runtime": {},
        "claim_review": {"titles": {"claim": "Example behavior"}},
        "comparison_inputs": {"claims": {"claim": "definition"}, "supporting_files": "same",
                              "runner_settings": "same", "verifier": "same"},
        "tools": {"z3": {"version": "example"}},
        "reproduce": "PRIVATE_COMMAND",
        "source_mutation_checks": [],
        "source_qualifications": [],
        "source_qualification_status": "pass",
    }
    return evidence.save_run(state, record, {"example.witness.json": b"{}"})


def test_spec_check_against_approved_compares_with_the_last_approved_base(repo, tmp_path, monkeypatch):
    path, manifest = repo
    approved = save(path, manifest)
    manifest["claims"][0]["statement"] = "Changed claim"
    changed = save(path, manifest)
    runner = CliRunner()
    prefix = ["--state", str(tmp_path / "state")]
    nothing = runner.invoke(
        cli.app, prefix + ["spec", "check", *scope(path, changed), "--against", "approved", "--json"]
    )
    assert nothing.exit_code == 0, nothing.output
    assert json.loads(nothing.output)["delta"] is None

    monkeypatch.setattr(cli, "operator_confirm", lambda _: None)
    digest = json.loads(
        runner.invoke(cli.app, prefix + ["spec", "check", *scope(path, approved), "--json"]).output
    )["contract_digest"]
    approval = runner.invoke(cli.app, prefix + ["spec", "approve", digest, *scope(path, approved)])
    assert approval.exit_code == 0, approval.output

    checked = runner.invoke(
        cli.app, prefix + ["spec", "check", *scope(path, changed), "--against", "approved", "--json"]
    )
    assert checked.exit_code == 0, checked.output
    report = json.loads(checked.output)
    assert report["status"] == "pass"
    assert report["delta"]["against"] == approved
    assert "Original claim" in json.dumps(report["delta"]["claims"])


def test_spec_check_reads_without_creating_state(repo, tmp_path):
    path, manifest = repo
    approved = save(path, manifest)
    state = tmp_path / "state"
    for extra in ([], ["--against", "approved"]):
        result = CliRunner().invoke(
            cli.app, ["--state", str(state), "spec", "check", *scope(path, approved), *extra, "--json"]
        )
        assert result.exit_code == 0, result.output
    assert not state.exists()


def test_evidence_inspect_shows_claims_and_checks_without_local_detail(tmp_path):
    state = evidence.state_directory(tmp_path / "state")
    save_run(state, RUN_ID)
    runner = CliRunner()
    args = ["--state", str(state), "evidence", "inspect", RUN_ID]

    machine = runner.invoke(cli.app, [*args, "--json"])
    assert machine.exit_code == 0, machine.output
    report = json.loads(machine.output)
    assert report["status"] == "pass"
    assert report["run"]["runId"] == RUN_ID and report["run"]["status"] == "violation"
    assert report["claims"][0]["statement"] == "Example behavior"
    assert [check["id"] for check in report["claims"][0]["checks"]] == ["model", "behavior"]
    assert not any(private in machine.output for private in PRIVATE)

    human = runner.invoke(cli.app, args)
    assert human.exit_code == 0, human.output
    assert "Claim claim  Example behavior" in human.output
    assert "behavior behavior  violation" in human.output
    assert not any(private in human.output for private in PRIVATE)


def test_evidence_inspect_refuses_an_unknown_run(tmp_path):
    state = evidence.state_directory(tmp_path / "state")
    result = CliRunner().invoke(
        cli.app, ["--state", str(state), "evidence", "inspect", "f" * 32, "--json"]
    )
    assert result.exit_code == 2, result.output
    assert json.loads(result.output)["status"] == "incomplete"


def test_evidence_export_of_a_run_writes_its_artifacts_under_runs(tmp_path):
    state = evidence.state_directory(tmp_path / "state")
    save_run(state, RUN_ID)
    (state / "decisions").mkdir()
    (state / "decisions" / "journal.jsonl").touch()  # an export copies the journal, which may be empty
    out = tmp_path / "bundle"
    result = CliRunner().invoke(
        cli.app, ["--state", str(state), "evidence", "export", RUN_ID, "--out", str(out), "--json"]
    )
    assert result.exit_code == 0, result.output
    report = json.loads(result.output)
    assert (report["status"], report["kind"], report["id"]) == ("pass", "run", RUN_ID)
    assert json.loads((out / "manifest.json").read_text())["kind"] == "run"
    assert (out / "runs" / RUN_ID / "manifest.json").is_file()
    assert (out / "runs" / RUN_ID / "example.witness.json").read_bytes() == b"{}"
    assert (out / "receipts" / RUN_ID).is_file()
