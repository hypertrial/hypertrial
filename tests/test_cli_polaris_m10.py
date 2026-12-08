"""The Polaris CLI shells over the decision journal: approve, then accept, with the operator confirmation stubbed.

The formal checks are stubbed, as in test_service_m10, so no Lean or Z3 runs here.
"""

import json
from pathlib import Path

import pytest
from typer.testing import CliRunner

from mentat import decision_store, decisions, evidence
from mentat.cli import app
from mentat.showcases.polaris import cli, model_evidence
from mentat.showcases.polaris.spec import PACK, load_spec

RUN = "a" * 32
REVISION = "c" * 40


@pytest.fixture
def state(tmp_path):
    path = tmp_path / "state"
    path.mkdir(mode=0o700)
    return path


@pytest.fixture
def digest(monkeypatch):
    monkeypatch.setattr(cli, "run_formal", lambda *_: [{"status": "pass"}])
    monkeypatch.setattr(
        "mentat.showcases.polaris.formal.run_formal", lambda *_: [{"status": "pass"}]
    )
    return model_evidence.pack_digest(load_spec(PACK / "contract.json"))


def invoke(state: Path, *args: str):
    return CliRunner().invoke(app, ["--state", str(state), "showcase", "polaris", *args])


def test_approve_then_accept_is_journaled_by_the_terminal_and_writes_no_files(
    state, digest, monkeypatch
):
    monkeypatch.setattr(cli, "operator_confirm", lambda _: None)
    approved = invoke(state, "spec", "approve", digest)
    assert approved.exit_code == 0, approved.output
    evidence.save_run(
        state,
        {
            "run_id": RUN,
            "kind": "verification",
            "status": "pass",
            "revision": REVISION,
            "contract_digest": digest,
            "reproduce": "example",
            "approval": model_evidence.approval(state, digest),
        },
        {},
    )
    accepted = invoke(state, "accept", RUN)
    assert accepted.exit_code == 0, accepted.output
    assert not (state / "approval.json").exists()
    assert not (state / "acceptances").exists()
    listed = CliRunner().invoke(app, ["--state", str(state), "decisions", "list", "--json"])
    entries = json.loads(listed.stdout)["entries"]
    assert [entry["kind"] for entry in entries] == [
        decisions.POLARIS_ACCEPTANCE,
        decisions.POLARIS_APPROVAL,
    ]
    assert [entry["actor"] for entry in entries] == ["cli_tty", "cli_tty"]
    assert entries[0]["subject"]["runId"] == RUN


def test_a_failed_formal_gate_refuses_before_the_operator_is_asked(state, digest, monkeypatch):
    asked = []
    monkeypatch.setattr(cli, "run_formal", lambda *_: [{"status": "violation"}])
    monkeypatch.setattr(cli, "operator_confirm", asked.append)
    result = invoke(state, "spec", "approve", digest)
    assert result.exit_code != 0
    assert "Required formal checks must pass" in result.output
    assert asked == []
    assert decisions.read(state) == []
    assert decision_store.pending_count(state) == 0


def test_without_a_terminal_approval_prepares_nothing(state, digest):
    result = invoke(state, "spec", "approve", digest)
    assert result.exit_code != 0
    assert decisions.read(state) == []
    assert decision_store.pending_count(state) == 0
    pending = state / "decisions" / "pending"
    assert not pending.exists() or not any(pending.iterdir())
