import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


def executable(path, contents):
    path.write_text(contents)
    path.chmod(0o755)


@pytest.mark.parametrize(
    ("selectors", "fast_exit", "pytest_exit"),
    [
        ([], 0, 0),
        ([], 7, 0),
        ([], 0, 1),
        (["tests/a test.py::test_case[with space]", "tests/test_other.py"], 7, 1),
    ],
    ids=["smoke", "lint-or-claims-failure", "smoke-test-failure", "focused"],
)
def test_development_command_selects_mode_and_preserves_exit(tmp_path, selectors, fast_exit, pytest_exit):
    checkout = (tmp_path / "checkout with spaces").resolve()
    scripts = checkout / "scripts"
    scripts.mkdir(parents=True)
    shutil.copy(ROOT / "scripts/test-dev", scripts / "test-dev")
    executable(
        scripts / "verify-fast",
        '#!/bin/sh\ncd "$(dirname "$0")/.." || exit 2\n'
        f'printf "%s\\n" verify-fast "$PWD"\nexit {fast_exit}\n',
    )
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    executable(bin_dir / "uv", f'#!/bin/sh\nprintf "%s\\n" "$PWD" "$@"\nexit {pytest_exit}\n')
    cdpath = tmp_path / "other root"
    (cdpath / checkout.name / "scripts").mkdir(parents=True)
    (cdpath / "scripts").mkdir()
    env = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "CDPATH": str(cdpath)}

    result = subprocess.run(
        [f"{checkout.name}/scripts/test-dev", *selectors], cwd=tmp_path, env=env,
        capture_output=True, text=True, timeout=30,
    )
    assert result.returncode == (pytest_exit if selectors else fast_exit or pytest_exit), result.stderr
    options = ["run", "--locked", "--no-sync", "pytest", "-q", "-p", "no:cacheprovider", "-n"]
    if selectors:
        assert result.stdout.splitlines() == [str(checkout), *options, "0", "-x", "--", *selectors]
    elif fast_exit:
        assert result.stdout.splitlines() == ["verify-fast", str(checkout)]
    else:
        assert result.stdout.splitlines() == [
            "verify-fast", str(checkout), str(checkout), *options, "4",
            "tests/test_assurance.py", "tests/test_claims.py", "tests/test_gitio.py",
            "tests/test_check_discovery.py", "tests/test_autonomy_policy.py",
            "tests/test_autonomy_state.py", "tests/test_local_report.py", "tests/test_pricing.py",
        ]


def run_gate(tmp_path, gate, test_body, addopts, *, platform=None, timings=None, runner_status=None):
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    shutil.copy(ROOT / "scripts" / gate, scripts / gate)
    shutil.copy(ROOT / "scripts/check-pytest-result.py", scripts)
    shutil.copy(ROOT / "scripts/pytest_timing.py", scripts)
    executable(scripts / "check-release-artifacts.sh", "#!/bin/sh\nexit 0\n")
    tests = tmp_path / "tests"
    tests.mkdir()
    (tests / ("test_proof_checker.py" if gate == "verify-worker" else "test_fixture.py")).write_text(
        "import pytest\n\n" + test_body
    )
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    runner = "" if runner_status is None else (
        '[ "$*" = "run --locked --no-sync mentat runner status" ] && '
        f"{{ printf '%s' {shlex.quote(runner_status)}; exit 0; }}\n"
    )
    executable(
        bin_dir / "uv",
        "#!/bin/sh\n" + runner +
        "while [ \"$#\" -gt 0 ]; do\n"
        "  if [ \"$1\" = pytest ]; then\n"
        "    shift\n"
        f"    exec {shlex.quote(sys.executable)} -B -m pytest -p no:cacheprovider \"$@\"\n"
        "  fi\n"
        "  shift\n"
        "done\n"
        "exit 0\n",
    )
    for name in ("lean", "node", "go", "git"):
        executable(bin_dir / name, "#!/bin/sh\nexit 0\n")
    platform = platform or ("Linux" if gate == "verify-worker" else "Darwin")
    executable(bin_dir / "uname", f"#!/bin/sh\necho {platform}\n")
    # Duke steps run `pnpm` in duke/; the fake records cwd, DUKE_DOCKER_TESTS and args.
    (tmp_path / "duke").mkdir()
    executable(bin_dir / "pnpm", '#!/bin/sh\nprintf "%s|%s|%s\\n" "$(pwd)" "${DUKE_DOCKER_TESTS:-}" "$*" >> "$FAKE_PNPM_LOG"\n')
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "PYTEST_ADDOPTS": addopts,
        "MENTAT_NANOID_SOURCE": str(tmp_path),
        "MENTAT_ICEBERG_GO_SOURCE": str(tmp_path),
        "FAKE_PNPM_LOG": str(tmp_path / "pnpm.log"),
    }
    if timings is not None:
        env["MENTAT_TEST_TIMINGS"] = str(timings)
    return subprocess.run(
        [str(scripts / gate)], cwd=tmp_path, env=env, text=True, capture_output=True, timeout=60
    )


@pytest.mark.parametrize("gate", ["verify-release", "verify-worker"])
@pytest.mark.parametrize("addopts", ["--color=yes", "--no-summary"])
def test_gate_rejects_skipped_tests_even_when_summary_changes(tmp_path, gate, addopts):
    result = run_gate(tmp_path, gate, "def test_fixture():\n    pytest.skip('fixture')\n", addopts)
    assert "1 skipped" in result.stdout + result.stderr
    assert result.returncode != 0, result.stdout + result.stderr


@pytest.mark.parametrize("gate", ["verify-release", "verify-worker"])
@pytest.mark.parametrize(
    ("body", "expected"),
    [("def test_fixture():\n    assert True\n", 0), ("def test_fixture():\n    assert False\n", 1)],
    ids=["passing", "failing"],
)
def test_gate_preserves_pytest_success_and_failure(tmp_path, gate, body, expected):
    result = run_gate(tmp_path, gate, body, "")
    assert (result.returncode == 0) == (expected == 0), result.stdout + result.stderr
    assert ("1 passed" if expected == 0 else "1 failed") in result.stdout + result.stderr


@pytest.mark.parametrize("gate,platform", [("verify-release", "Linux"), ("verify-worker", "Linux")])
def test_linux_gate_allows_xfail(tmp_path, gate, platform):
    result = run_gate(tmp_path, gate, "@pytest.mark.xfail\ndef test_fixture():\n    assert False\n",
                      "--no-summary", platform=platform)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "1 xfailed" in result.stdout


@pytest.mark.parametrize("gate", ["verify-release", "verify-worker"])
def test_timed_gate_still_rejects_skips_and_consumes_options(tmp_path, gate):
    timings = tmp_path / "gate timings.jsonl"
    result = run_gate(
        tmp_path, gate,
        "def test_fixture():\n"
        "    import os\n"
        "    assert 'MENTAT_TEST_TIMINGS' not in os.environ\n"
        "    pytest.skip('fixture')\n",
        "", timings=timings,
    )
    assert result.returncode != 0 and "1 skipped" in result.stdout
    assert '"skip_reason":"Skipped: fixture"' in timings.read_text()


@pytest.mark.parametrize("report", [None, "<testsuites", "<testsuites />",
    '<testsuite tests="1" skipped="0"><testcase><skipped /></testcase></testsuite>'])
def test_gate_rejects_missing_or_invalid_junit(tmp_path, report):
    path = tmp_path / "pytest.xml"
    if report is not None:
        path.write_text(report)
    result = subprocess.run([sys.executable, str(ROOT / "scripts/check-pytest-result.py"), str(path)],
                            capture_output=True, text=True, timeout=30)
    assert result.returncode == 1
    assert "Cannot verify pytest result" in result.stderr


def test_docker_gate_refuses_when_runner_is_down(tmp_path):
    result = run_gate(tmp_path, "verify-docker", "def test_fixture():\n    assert True\n", "",
                      runner_status='{"state": "stopped"}')
    assert result.returncode == 2
    assert "Runner not running: mentat runner start" in result.stderr


def test_docker_gate_runs_docker_tests_and_rejects_their_skips(tmp_path):
    up = '{"state": "running"}'
    (tmp_path / "passing").mkdir()
    (tmp_path / "skipped").mkdir()
    passing = run_gate(tmp_path / "passing", "verify-docker",
                       "@pytest.mark.docker\ndef test_fixture():\n    assert True\n", "",
                       runner_status=up)
    assert passing.returncode == 0, passing.stdout + passing.stderr
    duke = (tmp_path / "passing" / "duke").resolve()
    assert (tmp_path / "passing" / "pnpm.log").read_text().splitlines() == [
        f"{duke}|{os.environ.get('DUKE_DOCKER_TESTS', '')}|install --frozen-lockfile",
        f"{duke}|1|exec vitest run tests/unit/mentat-integration.test.ts tests/unit/mentat-audit-integration.test.ts tests/unit/mentat-run-integration.test.ts tests/unit/mentat-cohort-integration.test.ts tests/unit/mentat-autonomy-integration.test.ts tests/unit/mentat-m10-integration.test.ts",
    ]
    skipped = run_gate(tmp_path / "skipped", "verify-docker",
                       "@pytest.mark.docker\ndef test_fixture():\n    pytest.skip('fixture')\n", "",
                       runner_status=up)
    assert skipped.returncode == 1 and "A required Docker test was skipped" in skipped.stderr
    assert not (tmp_path / "skipped" / "pnpm.log").exists()
