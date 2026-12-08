"""Regression tests for trusted execution identity."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

import mentat


def _python(code, *, package_root, env=None):
    child_env = {**os.environ, "PYTHONPATH": str(package_root), "PYTHONDONTWRITEBYTECODE": "1", **(env or {})}
    child_env = {key: value for key, value in child_env.items() if value is not None}
    return subprocess.run(
        [sys.executable, "-c", code], cwd=package_root, env=child_env,
        text=True, capture_output=True, check=True,
    ).stdout.strip()


@pytest.mark.parametrize("helper", ["audit_scope.py", "autonomy_source_corrections.py", "autonomy_review_inputs.py", "autonomy_config.py", "autonomy_snapshot.py", "local_command.py", "local_report.py", "report_html.py", "check_discovery.py", "pricing.py"])
def test_execution_identity_tracks_trusted_helper_and_rejects_loaded_drift(tmp_path, helper):
    package = tmp_path / "mentat"
    shutil.copytree(Path(mentat.__file__).parent, package, ignore=shutil.ignore_patterns("__pycache__"))
    identity = "from mentat.autonomy_runtime import execution_identity; print(execution_identity())"
    before = _python(identity, package_root=tmp_path)
    unrelated = package / "unrelated_audit_fixture.py"
    unrelated.write_text("# unrelated\n")
    assert _python(identity, package_root=tmp_path) == before

    drift = f'''\
from pathlib import Path
from mentat.autonomy_runtime import execution_identity
path = Path({str(package / helper)!r})
path.write_bytes(path.read_bytes() + b"\\n# changed after import\\n")
try:
    execution_identity()
except ValueError as exc:
    assert "changed after import" in str(exc)
else:
    raise AssertionError("changed trusted helper was accepted")
'''
    _python(drift, package_root=tmp_path)
    assert _python(identity, package_root=tmp_path) != before

