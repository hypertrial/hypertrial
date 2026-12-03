import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"


@pytest.mark.parametrize("workers", ["0", "2"])
def test_timing_report_records_phases_outcomes_and_workers(tmp_path, workers):
    suite = tmp_path / "test_sample.py"
    suite.write_text(
        "import pytest\n"
        "def test_success(): pass\n"
        "def test_skip(): pytest.skip('missing fixture')\n"
        "def test_failure(): assert False\n"
    )
    report = tmp_path / "timings with spaces.jsonl"
    env = {**os.environ, "PYTHONPATH": str(SCRIPTS), "PYTEST_ADDOPTS": ""}
    command = [
        sys.executable, "-B", "-m", "pytest", "-q", "-n", workers, "-p", "no:cacheprovider",
        "-p", "pytest_timing", "--mentat-timings", str(report), str(suite),
    ]
    result = subprocess.run(command, cwd=tmp_path, env=env, capture_output=True, text=True, timeout=30)
    assert result.returncode == 1, result.stdout + result.stderr
    content = report.read_text()
    events = [json.loads(line) for line in content.splitlines()]
    phases = {(row["nodeid"], row["phase"]): row for row in events if row["event"] == "test"}
    assert {phase for (_, phase) in phases} == {"setup", "call", "teardown"}
    assert phases["test_sample.py::test_success", "call"]["outcome"] == "passed"
    assert phases["test_sample.py::test_skip", "call"]["skip_reason"] == "Skipped: missing fixture"
    assert phases["test_sample.py::test_failure", "call"]["outcome"] == "failed"
    assert all(row["seconds"] >= 0 and row["start"] <= row["stop"] for row in phases.values())
    summaries = {row["worker"]: row for row in events if row["event"] == "worker"}
    assert set(summaries) == ({"main"} if workers == "0" else {"main", "gw0", "gw1"})
    assert summaries["main"]["exitstatus"] == 1
    assert all(row["worker"] in summaries for row in phases.values())
    assert all(row["peak_rss_bytes"] > 0 and row["start"] <= row["stop"] for row in summaries.values())
    assert report.stat().st_mode & 0o777 == 0o600

    if workers == "0":
        repeat = subprocess.run(command, cwd=tmp_path, env=env, capture_output=True, text=True, timeout=30)
        assert repeat.returncode == 4 and "Cannot create timing report" in repeat.stderr
        assert report.read_text() == content


@pytest.mark.parametrize(("passes", "fails"), [(1, 0), (40, 1)])
def test_timing_report_write_failure_preserves_pytest_result(tmp_path, passes, fails):
    suite = tmp_path / "test_sample.py"
    suite.write_text(
        "".join(f"def test_pass_{n}(): pass\n" for n in range(passes))
        + ("def test_fail(): assert False\n" if fails else "")
    )
    run_pytest = (
        "import resource, signal, sys, pytest\n"
        "signal.signal(signal.SIGXFSZ, signal.SIG_IGN)\n"
        "resource.setrlimit(resource.RLIMIT_FSIZE, (64, 64))\n"
        "raise SystemExit(pytest.main(sys.argv[1:]))\n"
    )
    env = {**os.environ, "PYTHONPATH": str(SCRIPTS), "PYTEST_ADDOPTS": ""}
    result = subprocess.run(
        [
            sys.executable, "-B", "-c", run_pytest, "-q", "-n", "0", "-p", "no:cacheprovider",
            "-p", "pytest_timing", "--mentat-timings", "timing.jsonl", str(suite),
        ],
        cwd=tmp_path, env=env, capture_output=True, text=True, timeout=30,
    )
    assert result.returncode == fails, result.stdout + result.stderr
    assert f"{passes} passed" in result.stdout
    assert result.stderr.count("Mentat timing report is incomplete") == 1
