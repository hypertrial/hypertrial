"""Exercise autonomy through the public CLI without remote services."""

import json
import subprocess

import pytest
from fakes import pinned
from typer.testing import CliRunner

from mentat import autonomy_cli
from mentat.autonomy_config import default_config
from mentat.autonomy_responses import ResponsesAgent
from mentat.autonomy_runtime import CodexAgent
from mentat.cli import app

runner = CliRunner()


@pytest.fixture
def repo(tmp_path):
    path = tmp_path / "repo"
    subprocess.run(["git", "init", "-q", str(path)], check=True)
    subprocess.run(["git", "-C", str(path), "config", "user.email", "test@example.com"], check=True)
    subprocess.run(["git", "-C", str(path), "config", "user.name", "Test"], check=True)
    # `run` preflights the pinned runner from the committed workspace at HEAD.
    (path / ".mentat").mkdir()
    (path / ".mentat" / "workspace.json").write_text(json.dumps(pinned(default_config(path)), indent=2) + "\n")
    subprocess.run(["git", "-C", str(path), "add", ".mentat/workspace.json"], check=True)
    subprocess.run(["git", "-C", str(path), "commit", "-qm", "workspace"], check=True)
    return path


def invoke(repo, *args):
    return runner.invoke(app, ["--state", str(repo.parent / "state"), *args])


def commit(repo, source):
    (repo / "candidate.py").write_text(source)
    subprocess.run(["git", "-C", str(repo), "add", "candidate.py"], check=True)
    subprocess.run(["git", "-C", str(repo), "commit", "-qm", "fixture"], check=True)
    return subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], text=True).strip()


def test_help_and_version_keep_existing_commands():
    result = runner.invoke(app, ["--help"])
    assert result.exit_code == 0, result.output
    for command in ("verify", "spec", "claims", "evidence", "init", "run", "resume", "status", "integration", "source-verify"):
        assert command in result.output
    version = runner.invoke(app, ["--version"])
    assert version.exit_code == 0 and version.output.startswith("mentat ")


def test_init_writes_reviewable_configuration_without_credentials(repo):
    # The fixture's pinned workspace is what `mentat image build --pin` writes; init pins policy against it.
    result = invoke(repo, "init", "--repo", str(repo))
    assert result.exit_code == 0, result.output
    output = json.loads(result.stdout)
    assert output["status"] == "initialized"
    config = json.loads((repo / ".mentat/workspace.json").read_text())
    assert output["configuration"] == config
    assert config["model"] == "gpt-6.1-terra"
    assert not {"api_key", "token", "password", "credentials"} & set(config)
    assert "commit" in output["next"].lower()


@pytest.mark.parametrize("args", [("status", "--json"), ("resume",)])
def test_missing_session_is_incomplete_json(repo, args):
    result = invoke(repo, *args, "--repo", str(repo))
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout)["status"] == "incomplete"


def test_integration_serve_missing_session_is_incomplete_json(repo, tmp_path):
    result = invoke(repo, "integration", "serve", "--repo", str(repo), "--session", "missing",
                    "--connection-file", str(tmp_path / "connection.json"))
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout)["status"] == "incomplete"
    assert not (tmp_path / "connection.json").exists()


def test_run_with_missing_committed_config_returns_incomplete(repo):
    commit(repo, "def f(x):\n    return x\n")
    result = invoke(repo, "run", "--repo", str(repo))
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout)["status"] == "incomplete"


def test_source_verify_real_committed_clamp_and_unsupported_source(repo, tmp_path):
    revision = commit(repo, "def clamp(x):\n    if x < 0:\n        return 0\n    else:\n        return x\n")
    spec = tmp_path / "spec.json"
    spec.write_text(json.dumps({"inputs": {"x": "int"}, "requires": "True", "ensures": "result >= 0 and ((x < 0 and result == 0) or (x >= 0 and result == x))"}))
    args = ("source-verify", "--repo", str(repo), revision, "candidate.py", "clamp", "--spec", str(spec))
    result = invoke(repo, *args)
    assert result.exit_code == 0, result.output
    proof = json.loads(result.stdout)
    assert proof["status"] == "proved" and proof["source_identity"]["revision"] == revision
    spec.write_text(json.dumps({"inputs": {"x": "int"}, "requires": "True", "ensures": "result == x"}))
    counterexample = invoke(repo, *args)
    assert counterexample.exit_code == 1, counterexample.output
    assert json.loads(counterexample.stdout)["status"] == "counterexample"
    revision = commit(repo, "def clamp(x):\n    return abs(x)\n")
    result = invoke(repo, "source-verify", "--repo", str(repo), revision, "candidate.py", "clamp", "--spec", str(spec))
    assert result.exit_code == 2, result.output
    assert json.loads(result.stdout)["status"] == "incomplete"


def test_run_resume_are_headless_and_old_ui_flags_are_rejected(repo, monkeypatch):
    calls = []

    class FakeCoordinator:
        def __init__(self, path, store, agent, worker, github):
            self.store = store
            self.session_id = None

        def run(self, *, resume):
            calls.append(resume)
            self.session_id = resume or self.store.new_session(str(repo), "base", "head", {}, 1, 1000)
            return self.store.snapshot(self.session_id)

    monkeypatch.setattr(autonomy_cli, "Coordinator", FakeCoordinator)
    result = invoke(repo, "run", "--repo", str(repo))
    assert result.exit_code == 0, result.output
    output = json.loads(result.stdout)
    assert calls == [None] and output["status"] == "running"
    assert "report" not in output
    assert not list(repo.rglob("*.html"))
    result = invoke(repo, "resume", "--repo", str(repo))
    assert result.exit_code == 0 and calls[-1] == output["session_id"]
    for args in (("ui", "--repo", str(repo)), ("run", "--repo", str(repo), "--no-ui"),
                 ("run", "--repo", str(repo), "--ui")):
        assert invoke(repo, *args).exit_code != 0


def test_agent_backend_defaults_to_responses_and_rejects_unknown(monkeypatch):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    assert autonomy_cli.agent_backend(None) == "responses"
    monkeypatch.setenv("MENTAT_AGENT_BACKEND", "codex")
    assert autonomy_cli.agent_backend(None) == "codex" and autonomy_cli.agent_backend("responses") == "responses"
    with pytest.raises(ValueError, match="unknown agent backend"):
        autonomy_cli.agent_backend("gpt")


@pytest.mark.parametrize(("args", "env", "expected"), [
    ((), None, ResponsesAgent),
    ((), "codex", CodexAgent),
    (("--agent-backend", "responses"), "codex", ResponsesAgent),
    (("--agent-backend", "codex"), None, CodexAgent),
])
def test_run_passes_selected_agent_backend_to_coordinator(repo, monkeypatch, args, env, expected):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    if env:
        monkeypatch.setenv("MENTAT_AGENT_BACKEND", env)
    agents = []

    class FakeCoordinator:
        def __init__(self, path, store, agent, worker, github):
            agents.append(agent)
            self.store = store
            self.session_id = None

        def run(self, *, resume):
            self.session_id = self.store.new_session(str(repo), "base", "head", {}, 1, 1000)
            return self.store.snapshot(self.session_id)

    monkeypatch.setattr(autonomy_cli, "Coordinator", FakeCoordinator)
    result = invoke(repo, "run", "--repo", str(repo), *args)
    assert result.exit_code == 0, result.output
    assert type(agents[0]) is expected


def test_unknown_agent_backend_is_incomplete_json(repo, monkeypatch):
    monkeypatch.delenv("MENTAT_AGENT_BACKEND", raising=False)
    result = invoke(repo, "run", "--repo", str(repo), "--agent-backend", "gpt")
    assert result.exit_code == 2, result.output
    output = json.loads(result.stdout)
    assert output["status"] == "incomplete" and "unknown agent backend" in output["detail"]
    monkeypatch.setenv("MENTAT_AGENT_BACKEND", "gpt")
    result = invoke(repo, "run", "--repo", str(repo))
    assert result.exit_code == 2 and json.loads(result.stdout)["status"] == "incomplete"


def test_run_refuses_before_any_work_when_the_runner_is_not_ready(repo, monkeypatch):
    from mentat import autonomy_cli
    from mentat.colima import RunnerError

    def not_ready(config):
        raise RunnerError("Runner not running: mentat runner start", "start_runner")

    monkeypatch.setattr(autonomy_cli, "runner_ready", not_ready)
    result = invoke(repo, "run", "--repo", str(repo))
    assert result.exit_code == 2
    assert json.loads(result.stdout) == {"schema_version": 1, "status": "incomplete",
                                         "detail": "Runner not running: mentat runner start"}
    assert not (repo.parent / "state" / "state.db").exists()
