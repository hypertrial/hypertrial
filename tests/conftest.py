import os
from pathlib import Path
from types import SimpleNamespace

import pytest

from mentat import canonical, evidence, evidence_report, project_formal, records

# Tool homes that real runs read from the operator's home. Read at import, before any test moves HOME.
_REAL_TOOL_HOMES = {"ELAN_HOME": Path.home() / ".elan", "DOCKER_CONFIG": Path.home() / ".docker",
                    "COLIMA_HOME": Path.home() / ".colima"}


@pytest.fixture(scope="session")
def lean_tools():
    project = SimpleNamespace(contract=SimpleNamespace(formal=[SimpleNamespace(engine="lean")]))
    try:
        return project_formal.tool_info(project)
    except ValueError as exc:
        pytest.skip(str(exc))


def pytest_configure(config):
    config.addinivalue_line(
        "markers",
        "saves_invalid_run: the test saves a run record that is deliberately invalid",
    )


@pytest.fixture(autouse=True)
def private_home(tmp_path_factory, monkeypatch):
    """Give every test its own HOME, so the per-user runner queue and reaper paths never touch the operator's account.

    Tool homes keep pointing at the real locations (the defaults elan and docker use), so tests that run them still work.
    A test that sets HOME itself overrides this."""
    for name, default in _REAL_TOOL_HOMES.items():
        monkeypatch.setenv(name, os.environ.get(name, str(default)))
    monkeypatch.setenv("HOME", str(tmp_path_factory.mktemp("home")))


@pytest.fixture(autouse=True)
def canonical_saved_manifests(request, monkeypatch):
    """Check every real save: canonical bytes, a matching receipt, and that the run validates.

    A saved project-verification run must pass the run record model, the verifier, and the
    report's claim grouping. A test that saves a deliberately invalid run opts out with
    @pytest.mark.saves_invalid_run.
    """
    save_run = evidence.save_run
    validated = request.node.get_closest_marker("saves_invalid_run") is None

    def checked_save_run(state, record, artifacts):
        destination = save_run(state, record, artifacts)
        raw = (destination / "manifest.json").read_bytes()
        saved = canonical.decode_json(raw, limit=None)
        assert evidence.json_bytes(saved) == raw, "saved manifest is not canonical JSON"
        receipt = (state / "receipts" / record["run_id"]).read_bytes()
        assert receipt == evidence.digest(raw).encode(), "receipt does not match the manifest"
        if saved.get("kind") == "project-verification":
            records.check(records.RunRecord, saved)
            if validated:
                evidence.validate_run_record(saved)
                evidence_report.claim_groups(saved)
        return destination

    monkeypatch.setattr(evidence, "save_run", checked_save_run)
