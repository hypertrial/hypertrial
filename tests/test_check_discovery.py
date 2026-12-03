import json
import os
import subprocess
import sys
import time

import pytest

from mentat.check_discovery import discover

GAP = "No test command found; checks were not run"


def write(repo, name, text=""):
    path = repo / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


@pytest.mark.parametrize("name", ["GNUmakefile", "makefile", "Makefile"])
def test_makefile_check_target_wins_over_test_target(tmp_path, name):
    write(tmp_path, name, "test:\n\techo test\ncheck: test\n\techo check\n")
    assert discover(tmp_path) == {"checks": [["make", "check"]], "source": "make check (Makefile)", "gap": None}


def test_makefile_test_target_is_used_without_check(tmp_path):
    write(tmp_path, "Makefile", "build:\n\tcc\ntest:\n\tpytest\n")
    assert discover(tmp_path)["checks"] == [["make", "test"]]


@pytest.mark.parametrize("text", [
    "check := echo no\n",
    "check ::= echo no\n",
    "check = echo no\n",
    "check ?= echo no\n",
    ".PHONY: check\n",
    "\tcheck:\n",
    "check-all:\n\techo no\n",
])
def test_makefile_non_rules_do_not_count_as_check(tmp_path, text):
    write(tmp_path, "Makefile", text)
    assert discover(tmp_path)["gap"] == GAP


def test_double_colon_check_rule_counts(tmp_path):
    write(tmp_path, "Makefile", "check::\n\techo yes\n")
    assert discover(tmp_path)["checks"] == [["make", "check"]]


def test_pytest_ini_options_in_pyproject(tmp_path):
    write(tmp_path, "pyproject.toml", "[tool.pytest.ini_options]\ntestpaths = ['tests']\n")
    assert discover(tmp_path) == {"checks": [["python3", "-m", "pytest", "-q"]], "source": "pytest (configured)", "gap": None}


def test_native_pytest_configuration_runs_the_whole_mixed_suite(tmp_path):
    write(tmp_path, "pyproject.toml", "[tool.pytest]\ntestpaths = ['tests']\n")
    write(tmp_path, "tests/test_app.py", """\
import unittest

class SmokeTest(unittest.TestCase):
    def test_smoke(self):
        self.assertTrue(True)

def test_behavior():
    assert False
""")
    [command] = discover(tmp_path)["checks"]
    assert command == ["python3", "-m", "pytest", "-q"]
    result = subprocess.run(
        [sys.executable, *command[1:], "-p", "no:cacheprovider"],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert result.returncode == 1, result.stdout + result.stderr
    assert "test_behavior" in result.stdout


@pytest.mark.parametrize("name", ["pytest.toml", ".pytest.toml"])
@pytest.mark.parametrize("config", ["", "[pytest]\ntestpaths = ['tests']\n"])
def test_dedicated_pytest_toml_selects_pytest(tmp_path, name, config):
    write(tmp_path, name, config)
    assert discover(tmp_path)["checks"] == [["python3", "-m", "pytest", "-q"]]


def test_pyproject_without_pytest_table_is_not_pytest(tmp_path):
    write(tmp_path, "pyproject.toml", "[tool.ruff]\nline-length = 100\n")
    assert discover(tmp_path)["gap"] == GAP


def test_pytest_configured_by_pytest_ini(tmp_path):
    write(tmp_path, "pytest.ini", "[pytest]\n")
    assert discover(tmp_path)["checks"] == [["python3", "-m", "pytest", "-q"]]


def test_pytest_configured_by_setup_cfg_section(tmp_path):
    write(tmp_path, "setup.cfg", "[tool:pytest]\ntestpaths = tests\n")
    assert discover(tmp_path)["checks"] == [["python3", "-m", "pytest", "-q"]]


def test_pytest_configured_by_root_conftest(tmp_path):
    write(tmp_path, "conftest.py", "")
    assert discover(tmp_path)["checks"] == [["python3", "-m", "pytest", "-q"]]


def test_malformed_pyproject_is_ignored(tmp_path):
    write(tmp_path, "pyproject.toml", "[tool.pytest.ini_options\n")
    assert discover(tmp_path)["gap"] == GAP


def test_unittest_discovery_for_test_files_under_tests(tmp_path):
    write(tmp_path, "tests/test_app.py", "import unittest\n")
    assert discover(tmp_path) == {"checks": [["python3", "-m", "unittest", "discover", "-s", "tests", "-v"]],
                                  "source": "unittest discovery (tests/)", "gap": None}


def test_test_modules_that_import_pytest_select_pytest(tmp_path):
    write(tmp_path, "tests/test_app.py", "import pytest\n")
    assert discover(tmp_path)["checks"] == [["python3", "-m", "pytest", "-q"]]
    write(tmp_path, "tests/test_app.py", "from pytest import fixture\n")
    assert discover(tmp_path)["checks"] == [["python3", "-m", "pytest", "-q"]]


def test_pytest_like_names_do_not_select_pytest(tmp_path):
    write(tmp_path, "tests/test_app.py", "import pytest_asyncio_plugin_name\n")
    assert discover(tmp_path)["checks"] == [["python3", "-m", "unittest", "discover", "-s", "tests", "-v"]]


def test_tests_directory_without_test_modules_is_a_gap(tmp_path):
    write(tmp_path, "tests/helpers.py", "")
    assert discover(tmp_path)["gap"] == GAP


def test_npm_test_script_defaults_to_npm(tmp_path):
    write(tmp_path, "package.json", json.dumps({"scripts": {"test": "jest"}}))
    assert discover(tmp_path) == {"checks": [["npm", "test"]], "source": "npm test (package.json)", "gap": None}


def test_yarn_and_pnpm_lockfiles_select_their_manager(tmp_path):
    write(tmp_path, "package.json", json.dumps({"scripts": {"test": "jest"}}))
    write(tmp_path, "yarn.lock", "")
    assert discover(tmp_path)["checks"] == [["yarn", "test"]]
    write(tmp_path, "pnpm-lock.yaml", "")
    assert discover(tmp_path)["checks"] == [["pnpm", "test"]]


def test_npm_placeholder_test_script_is_a_gap(tmp_path):
    write(tmp_path, "package.json", json.dumps({"scripts": {"test": 'echo "Error: no test specified" && exit 1'}}))
    assert discover(tmp_path) == {"checks": [], "source": "none found", "gap": GAP}


@pytest.mark.parametrize("text", ["not json", "[]", json.dumps({"scripts": []})])
def test_invalid_package_json_is_ignored(tmp_path, text):
    write(tmp_path, "package.json", text)
    assert discover(tmp_path)["gap"] == GAP


def test_makefile_takes_precedence_over_python_and_npm(tmp_path):
    write(tmp_path, "Makefile", "check:\n\ttrue\n")
    write(tmp_path, "conftest.py", "")
    write(tmp_path, "package.json", json.dumps({"scripts": {"test": "jest"}}))
    assert discover(tmp_path)["checks"] == [["make", "check"]]


def test_empty_repository_has_gap_and_no_checks(tmp_path):
    assert discover(tmp_path) == {"checks": [], "source": "none found", "gap": GAP}


def test_directories_named_like_test_modules_are_not_test_files(tmp_path):
    (tmp_path / "tests" / "test_dir.py").mkdir(parents=True)
    assert discover(tmp_path)["gap"] == GAP


CONFIG_FILES = ["Makefile", "pyproject.toml", "pytest.toml", ".pytest.toml", "setup.cfg", "package.json"]


@pytest.mark.parametrize("name", CONFIG_FILES)
def test_symlinked_config_is_absent_and_a_zero_device_is_never_read(tmp_path, name):
    os.symlink("/dev/zero", tmp_path / name)
    assert discover(tmp_path)["gap"] == GAP


@pytest.mark.parametrize("name", CONFIG_FILES)
def test_fifo_config_is_absent_and_never_blocks(tmp_path, name):
    os.mkfifo(tmp_path / name)
    assert discover(tmp_path)["gap"] == GAP


def test_symlinked_makefile_is_absent_and_a_zero_device_does_not_hang(tmp_path):
    os.symlink("/dev/zero", tmp_path / "Makefile")
    write(tmp_path, "pyproject.toml", "[tool.pytest.ini_options]\n")
    assert discover(tmp_path)["source"] == "pytest (configured)"


def test_oversize_files_are_absent(tmp_path):
    write(tmp_path, "Makefile", "check:\n\techo check\n" + " " * (1024 * 1024))
    assert discover(tmp_path)["gap"] == GAP


@pytest.mark.parametrize("make", [
    os.mkfifo,
    lambda path: os.symlink("/dev/zero", path),
    lambda path: path.write_bytes(b" " * (1024 * 1024 + 1)),
])
def test_unreadable_or_oversize_test_modules_are_absent(tmp_path, make):
    (tmp_path / "tests").mkdir()
    make(tmp_path / "tests" / "test_x.py")
    assert discover(tmp_path)["gap"] == GAP


@pytest.mark.parametrize("name", ["pytest.ini", "conftest.py", "tests"])
def test_symlinked_pytest_entries_are_absent(tmp_path, name):
    target = tmp_path / "elsewhere" / name
    if name == "tests":
        target.mkdir(parents=True)
        (target / "test_a.py").write_text("import pytest\n")
    else:
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text("")
    os.symlink(target, tmp_path / name)
    assert discover(tmp_path)["gap"] == GAP


def test_a_one_mib_module_of_blank_lines_is_scanned_quickly(tmp_path):
    write(tmp_path, "tests/test_blank.py", "\n" * (1024 * 1024))
    started = time.perf_counter()
    assert discover(tmp_path)["source"] == "unittest discovery (tests/)"
    assert time.perf_counter() - started < 1


def test_unconfigured_mixed_suite_runs_standalone_pytest_failure(tmp_path):
    write(tmp_path, "tests/test_app.py", """\
import unittest

class SmokeTest(unittest.TestCase):
    def test_smoke(self):
        self.assertTrue(True)

def test_behavior():
    assert False
""")
    [command] = discover(tmp_path)["checks"]
    result = subprocess.run(
        [sys.executable, *command[1:]], cwd=tmp_path, capture_output=True, text=True,
        timeout=30, check=False, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTEST_ADDOPTS": "-p no:cacheprovider"},
    )
    assert result.returncode != 0, result.stdout + result.stderr
    assert "test_behavior" in result.stdout + result.stderr


@pytest.mark.parametrize(("path", "prefix"), [
    ("tests/behavior_test.py", ""),
    ("tests/unit/test_behavior.py", ""),
    ("tests/unit/behavior_test.py", "import pytest\n"),
])
def test_unconfigured_mixed_suite_discovers_both_pytest_layouts(tmp_path, path, prefix):
    write(tmp_path, "tests/testlegacy.py", """\
import unittest

class Legacy(unittest.TestCase):
    def test_passes(self):
        pass
""")
    write(tmp_path, path, prefix + "def test_behavior():\n    assert False\n")
    [command] = discover(tmp_path)["checks"]
    result = subprocess.run(
        [sys.executable, *command[1:]], cwd=tmp_path, capture_output=True, text=True,
        timeout=30, check=False, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTEST_ADDOPTS": "-p no:cacheprovider"},
    )
    assert result.returncode == 1, result.stdout + result.stderr
    assert "1 failed, 1 passed" in result.stdout


def test_standalone_pytest_detection_preserves_unittest_filename_patterns(tmp_path):
    write(tmp_path, "tests/testlegacy.py", """\
import unittest

class Legacy(unittest.TestCase):
    def test_failure(self):
        self.fail('legacy failure')
""")
    write(tmp_path, "tests/test_app.py", "def test_pytest():\n    assert True\n")
    [command] = discover(tmp_path)["checks"]
    result = subprocess.run(
        [sys.executable, *command[1:]], cwd=tmp_path, capture_output=True, text=True,
        timeout=30, check=False, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTEST_ADDOPTS": "-p no:cacheprovider"},
    )
    assert result.returncode == 1, result.stdout + result.stderr
    assert "legacy failure" in result.stdout + result.stderr
    assert "1 passed" in result.stdout


@pytest.mark.parametrize("hook", ["tests/test_legacy.py", "tests/unit/__init__.py"])
def test_standalone_pytest_detection_preserves_unittest_load_tests(tmp_path, hook):
    write(tmp_path, hook, """\
import unittest

def legacy_failure():
    raise AssertionError('load_tests failure')

def load_tests(loader, tests, pattern):
    return unittest.TestSuite([unittest.FunctionTestCase(legacy_failure)])
""")
    write(tmp_path, "tests/test_app.py", "def test_pytest():\n    assert True\n")
    results = [subprocess.run(
        [sys.executable, *command[1:]], cwd=tmp_path, capture_output=True, text=True,
        timeout=30, check=False, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTEST_ADDOPTS": "-p no:cacheprovider"},
    ) for command in discover(tmp_path)["checks"]]
    assert any(result.returncode == 1 and "load_tests failure" in result.stderr for result in results)
    assert any(result.returncode == 0 and "1 passed" in result.stdout for result in results)


def test_multi_target_make_rule_selects_failing_check_before_fallback(tmp_path):
    write(tmp_path, "Makefile", "check test:\n\t@false\n")
    write(tmp_path, "pytest.ini", "[pytest]\n")
    write(tmp_path, "tests/test_app.py", "def test_pass():\n    assert True\n")
    [command] = discover(tmp_path)["checks"]
    assert command == ["make", "check"]
    result = subprocess.run(command, cwd=tmp_path, capture_output=True, text=True, timeout=30, check=False)
    assert result.returncode != 0


@pytest.mark.parametrize("assignment", ["MODE = debug", "private MODE := debug", "override MODE += debug"])
def test_make_target_specific_assignments_do_not_preempt_real_checks(tmp_path, assignment):
    write(tmp_path, "Makefile", f"check test: {assignment}\n")
    write(tmp_path, "pytest.ini", "[pytest]\n")
    assert discover(tmp_path)["source"] == "pytest (configured)"


def test_inline_make_recipe_with_an_environment_assignment_is_a_rule(tmp_path):
    write(tmp_path, "Makefile", "check test: ;MODE=debug true\n")
    assert discover(tmp_path)["checks"] == [["make", "check"]]


def test_unittest_discovery_ignores_nonpackage_directories(tmp_path):
    write(tmp_path, "tests/unit/test_app.py", """\
import unittest

class TestUndiscovered(unittest.TestCase):
    def test_case(self):
        pass
""")
    assert discover(tmp_path)["gap"] == GAP


def test_nested_unittest_package_is_discovered_and_run(tmp_path):
    write(tmp_path, "tests/unit/__init__.py")
    write(tmp_path, "tests/unit/test_app.py", """\
import unittest
class TestNested(unittest.TestCase):
    def test_failure(self):
        self.fail('nested failure')
""")
    [command] = discover(tmp_path)["checks"]
    assert command == ["python3", "-m", "unittest", "discover", "-s", "tests", "-v"]
    result = subprocess.run([sys.executable, *command[1:]], cwd=tmp_path, capture_output=True, text=True,
                            timeout=30, check=False, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"})
    assert result.returncode != 0 and "nested failure" in result.stderr


def test_nested_symlinked_test_directory_is_not_discovered(tmp_path):
    write(tmp_path, "elsewhere/test_app.py", "import pytest\n")
    (tmp_path / "tests").mkdir()
    os.symlink(tmp_path / "elsewhere", tmp_path / "tests" / "unit")
    assert discover(tmp_path)["gap"] == GAP


def test_incomplete_nested_scan_does_not_select_a_fallback(tmp_path, monkeypatch):
    from mentat import check_discovery

    monkeypatch.setattr(check_discovery, "_MAX_TEST_ENTRIES", 1)
    write(tmp_path, "tests/unit/__init__.py")
    write(tmp_path, "tests/unit/test_app.py", "import pytest\n")
    write(tmp_path, "package.json", json.dumps({"scripts": {"test": "echo unrelated"}}))
    assert discover(tmp_path) == {"checks": [], "source": "none found", "gap": GAP}


def run_discovered_python_checks(repo):
    return [subprocess.run(
        [sys.executable, *command[1:]], cwd=repo, capture_output=True, text=True,
        timeout=30, check=False,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTEST_ADDOPTS": "-n 0 -p no:cacheprovider"},
    ) for command in discover(repo)["checks"]]


@pytest.mark.parametrize("hook", ["tests/test_legacy.py", "tests/unit/__init__.py"])
def test_root_pytest_import_preserves_failing_unittest_hooks(tmp_path, hook):
    write(tmp_path, hook, """\
import unittest

def failure():
    raise AssertionError('hook failure')

def load_tests(loader, tests, pattern):
    return unittest.TestSuite([unittest.FunctionTestCase(failure)])
""")
    write(tmp_path, "tests/test_app.py", "import pytest\n")
    results = run_discovered_python_checks(tmp_path)
    assert any(r.returncode != 0 and "hook failure" in r.stdout + r.stderr for r in results)


def test_root_pytest_import_preserves_legacy_unittest_filename(tmp_path):
    write(tmp_path, "tests/test_app.py", "import pytest\n")
    write(tmp_path, "tests/testlegacy.py", """\
import unittest
class Legacy(unittest.TestCase):
    def test_failure(self):
        self.fail('legacy failure')
""")
    results = run_discovered_python_checks(tmp_path)
    assert any(r.returncode != 0 and "legacy failure" in r.stdout + r.stderr for r in results)


@pytest.mark.parametrize("path", ["tests/extra_test.py", "tests/unit/test_extra.py"])
def test_hybrid_runs_unittest_cases_outside_unittest_discovery_once(tmp_path, path):
    write(tmp_path, "tests/test_main.py", """\
import unittest
class TestMain(unittest.TestCase):
    def test_once(self):
        with open('runs', 'a') as f:
            f.write('x')

def test_pytest():
    pass

def load_tests(loader, tests, pattern):
    return tests
""")
    write(tmp_path, path, """\
import unittest
class TestExtra(unittest.TestCase):
    def test_failure(self):
        self.fail('extra failure')
""")
    results = run_discovered_python_checks(tmp_path)
    assert [r.returncode for r in results] == [0, 1], [(r.stdout, r.stderr) for r in results]
    assert "extra failure" in results[1].stdout
    assert (tmp_path / "runs").read_text() == "x"


def test_hybrid_respects_hook_exclusions_and_runs_pytest_functions(tmp_path):
    write(tmp_path, "tests/test_app.py", """\
import unittest
class TestExcluded(unittest.TestCase):
    def test_failure(self):
        self.fail('excluded case ran')

def load_tests(loader, tests, pattern):
    return unittest.TestSuite()

def test_function():
    assert False, 'pytest function ran'
""")
    results = run_discovered_python_checks(tmp_path)
    output = "\n".join(r.stdout + r.stderr for r in results)
    assert any(r.returncode != 0 for r in results)
    assert "pytest function ran" in output
    assert "excluded case ran" not in output


def test_pytest_import_with_passing_hook_suite_is_green(tmp_path):
    write(tmp_path, "tests/test_app.py", """\
import pytest
import unittest
class TestExcluded(unittest.TestCase):
    def test_failure(self):
        self.fail('excluded case ran')

def passing_case():
    pass

def load_tests(loader, tests, pattern):
    return unittest.TestSuite([unittest.FunctionTestCase(passing_case)])
""")
    results = run_discovered_python_checks(tmp_path)
    assert results and all(r.returncode == 0 for r in results), [(r.stdout, r.stderr) for r in results]


@pytest.mark.parametrize(("path", "text"), [
    ("tests/test_notes.py", "# This module has no load_tests hook.\n"),
    ("tests/unit/__init__.py", '"""This package has no load_tests hook."""\n'),
    ("tests/test_notes.py", "class Helper:\n    def load_tests(self):\n        pass\n"),
])
def test_load_tests_mentions_leave_pytest_fixtures_enabled(tmp_path, path, text):
    write(tmp_path, path, text)
    write(tmp_path, "tests/test_app.py", """\
import pytest
import unittest

@pytest.fixture
def ready(request):
    request.cls.ready = True

@pytest.mark.usefixtures('ready')
class TestApp(unittest.TestCase):
    def test_is_ready(self):
        assert self.ready
""")
    results = run_discovered_python_checks(tmp_path)
    assert [r.returncode for r in results] == [0], [(r.stdout, r.stderr) for r in results]
    assert "1 passed" in results[0].stdout


@pytest.mark.parametrize("binding", [
    "from legacy import hook as load_tests",
    "from legacy import hook\nload_tests = hook",
])
def test_imported_or_assigned_load_tests_hook_runs(tmp_path, binding):
    write(tmp_path, "tests/legacy.py", """\
import unittest

def fail():
    raise AssertionError('custom suite failure')

def hook(loader, tests, pattern):
    return unittest.TestSuite([unittest.FunctionTestCase(fail)])
""")
    write(tmp_path, "tests/test_app.py", f"import pytest\n{binding}\n")
    unittest_result, pytest_result = run_discovered_python_checks(tmp_path)
    assert unittest_result.returncode == 1 and "custom suite failure" in unittest_result.stderr
    assert pytest_result.returncode == 0, pytest_result.stdout + pytest_result.stderr


@pytest.mark.parametrize("path", ["tests/test_class.py", "tests/class_test.py"])
def test_plain_pytest_class_failure_is_discovered(tmp_path, path):
    write(tmp_path, path, """\
class TestPlain:
    def test_failure(self):
        assert False, 'plain class failure'
""")
    results = run_discovered_python_checks(tmp_path)
    assert any(r.returncode != 0 and "plain class failure" in r.stdout + r.stderr for r in results)


@pytest.mark.parametrize("directive", ["define", "override define"])
@pytest.mark.parametrize("name", ["OUTER", "+OUTER"])
def test_make_define_body_does_not_create_check_target(tmp_path, directive, name):
    write(tmp_path, "Makefile", f"""\
{directive} {name}
check:
define INNER
check:
endef
endef
test:
\t@true
""")
    [command] = discover(tmp_path)["checks"]
    assert command == ["make", "test"]
    result = subprocess.run(command, cwd=tmp_path, capture_output=True, text=True, timeout=30, check=False)
    assert result.returncode == 0, result.stdout + result.stderr


def test_make_define_variable_assignment_does_not_hide_test_target(tmp_path):
    write(tmp_path, "Makefile", "define += value\ntest:\n\t@true\n")
    assert discover(tmp_path)["checks"] == [["make", "test"]]
