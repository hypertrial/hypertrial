"""Find a repository's own test command from its local files, using only the standard library."""

import ast
import configparser
import json
import os
import re
import stat
import tomllib
from pathlib import Path
from typing import NamedTuple

_NPM_PLACEHOLDER = 'echo "Error: no test specified" && exit 1'
_LIMIT = 1024 * 1024
_MAX_TEST_ENTRIES = 16_384
_MAKE_TARGET = re.compile(r"[A-Za-z0-9_./%+@-]+")
_MAKE_ASSIGNMENT = re.compile(r"(?:(?:export|override|private|unexport)[ \t]+)*[^:=+?!|;# \t]+[ \t]*(?:[+?!]|:{1,3})?=")
_MAKE_DEFINE = re.compile(r"(?:(?:export|override|private)[ \t]+)*define[ \t]+[^#\s]")
_PYTEST_INFERRED = "pytest (test modules)"
_PYTEST_ROOT_IMPORT = "pytest (tests import pytest)"
_PYTEST_FILES = ("-o", "python_files=test*.py *_test.py")
_UNITTEST = ("python3", "-m", "unittest", "discover", "-s", "tests", "-v")
_UNITTEST_FILE = r"test\w*\.py"
NO_CHECKS = "No test command found; checks were not run"


class _PythonTests(NamedTuple):
    unittest: bool
    pytest_source: str | None
    load_tests: bool
    legacy_filename: bool


# The target interpreter may have pytest installed without Mentat. Keep this
# collector self-contained and use the same filename test as discovery.
_HYBRID_PYTEST = """\
import re
import sys
import unittest
from pathlib import Path

import pytest

tests = Path.cwd() / "tests"
unittest_file = re.compile(sys.argv[1])

class OutsideUnittestDiscovery:
    @pytest.hookimpl(tryfirst=True)
    def pytest_pycollect_makeitem(self, collector, obj):
        if not isinstance(obj, type) or not issubclass(obj, unittest.TestCase):
            return None
        path = collector.path
        if not path.is_relative_to(tests) or not unittest_file.fullmatch(path.name):
            return None
        packages = path.relative_to(tests).parents
        if all((tests / parent / "__init__.py").is_file() for parent in packages if parent.parts):
            return []
        return None

result = pytest.main(sys.argv[2:], plugins=[OutsideUnittestDiscovery()])
# Unittest has its own result, even if there is nothing extra for pytest.
sys.exit(0 if result == pytest.ExitCode.NO_TESTS_COLLECTED else result)
"""


def _found(argv: list[str], source: str) -> dict:
    return {"checks": [argv], "source": source, "gap": None}


def _kind(path: Path) -> int:
    """The file type of a path, without following a link; 0 when there is none."""
    try:
        return stat.S_IFMT(os.lstat(path).st_mode)
    except OSError:
        return 0


def _read(path: Path) -> str | None:
    """Text of a regular file up to 1 MiB; a link, FIFO, device or larger file counts as absent."""
    try:  # a directory fails in fdopen, not in the stat check
        with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as handle:
            if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                return None
            data = handle.read(_LIMIT + 1)
    except OSError:
        return None
    return None if len(data) > _LIMIT else data.decode("utf-8", errors="replace")


def _makefile_rule(text: str, target: str) -> bool:
    definitions = 0
    for line in text.splitlines():
        line = line.lstrip(" ")
        if line.startswith("\t"):
            continue
        if _MAKE_DEFINE.match(line) and not _MAKE_ASSIGNMENT.match(line):
            definitions += 1
            continue
        if definitions:
            if line.partition("#")[0].strip() == "endef":
                definitions -= 1
            continue
        names, colon, rest = line.partition(":")
        if not colon or rest.startswith(("=", ":=", "::")) or _MAKE_ASSIGNMENT.match(rest.lstrip(" :\t")):
            continue
        targets = names.split()
        if target in targets and all(_MAKE_TARGET.fullmatch(name) for name in targets):
            return True
    return False


def _pytest_configured(repo: Path) -> bool:
    if any(_read(repo / name) is not None for name in ("pytest.toml", ".pytest.toml")):
        return True
    if _kind(repo / "pytest.ini") == stat.S_IFREG or _kind(repo / "conftest.py") == stat.S_IFREG:
        return True
    pyproject = _read(repo / "pyproject.toml")
    try:
        tool = tomllib.loads(pyproject).get("tool") if pyproject is not None else None
        if isinstance(tool, dict) and isinstance(tool.get("pytest"), dict):
            return True
    except ValueError:
        pass
    setup_text = _read(repo / "setup.cfg")
    if setup_text is None:
        return False
    setup_cfg = configparser.ConfigParser()
    try:
        setup_cfg.read_string(setup_text)
    except (configparser.Error, ValueError):
        return False
    return setup_cfg.has_section("tool:pytest")


def _standalone_tests(text: str) -> bool:
    try:
        module = ast.parse(text)
    except (SyntaxError, RecursionError):
        return False
    functions = (ast.FunctionDef, ast.AsyncFunctionDef)
    if any(isinstance(node, functions) and node.name.startswith("test") for node in module.body):
        return True
    for node in module.body:
        # A plain class is an inference signal without guessing whether an
        # imported or inherited base belongs to unittest.
        if not isinstance(node, ast.ClassDef) or not node.name.startswith("Test"):
            continue
        if node.bases and not (
            len(node.bases) == 1 and isinstance(node.bases[0], ast.Name) and node.bases[0].id == "object"
        ):
            continue
        methods = {method.name for method in node.body if isinstance(method, functions)}
        if not methods.intersection(("__init__", "__new__")) and any(name.startswith("test") for name in methods):
            return True
    return False


def _has_load_tests(text: str) -> bool:
    if "load_tests" not in text:
        return False
    try:
        pending: list[ast.AST] = [ast.parse(text)]
    except (SyntaxError, RecursionError):
        return False
    while pending:
        match pending.pop():
            case ast.FunctionDef(name=name) | ast.AsyncFunctionDef(name=name) | ast.ClassDef(name=name):
                if name == "load_tests":
                    return True
            case ast.Name(id="load_tests", ctx=ast.Store()):
                return True
            case ast.alias(name=name, asname=alias):
                if (alias or name.partition(".")[0]) == "load_tests":
                    return True
            case ast.Lambda() | ast.ListComp() | ast.SetComp() | ast.DictComp() | ast.GeneratorExp():
                pass
            case node:
                pending.extend(ast.iter_child_nodes(node))
    return False


def _python_tests(repo: Path) -> _PythonTests | None:
    tests = repo / "tests"
    if _kind(tests) != stat.S_IFDIR:
        return _PythonTests(False, None, False, False)
    pending = [(tests, True)]
    found = pytest_detected = root_import = load_tests = legacy_filename = False
    entries = 0
    try:
        while pending:
            parent, unittest_reachable = pending.pop()
            with os.scandir(parent) as directory:
                for entry in directory:
                    entries += 1
                    if entries > _MAX_TEST_ENTRIES:
                        return None
                    path = Path(entry.path)
                    if entry.is_dir(follow_symlinks=False):
                        initializer = path / "__init__.py"
                        package = unittest_reachable and _kind(initializer) == stat.S_IFREG
                        pending.append((path, package))
                        if package and not load_tests:
                            load_tests = _has_load_tests(_read(initializer) or "")
                        continue
                    name = entry.name
                    unittest_file = unittest_reachable and re.fullmatch(_UNITTEST_FILE, name)
                    pytest_file = (name.startswith("test_") and name.endswith(".py")) or name.endswith("_test.py")
                    if not (unittest_file or pytest_file) or (text := _read(path)) is None:
                        continue
                    imports_pytest = re.search(r"^[ \t]*(?:import pytest\b|from pytest\b)", text, re.MULTILINE)
                    if imports_pytest and parent == tests and unittest_file:
                        root_import = True
                    if unittest_file:
                        found = True
                        legacy_filename = legacy_filename or not pytest_file
                        load_tests = load_tests or _has_load_tests(text)
                    pytest_detected = pytest_detected or bool(imports_pytest) or _standalone_tests(text)
    except OSError:
        return None
    source = _PYTEST_ROOT_IMPORT if root_import else _PYTEST_INFERRED if pytest_detected else None
    return _PythonTests(found or load_tests, source, load_tests, legacy_filename)


def _npm_test_script(repo: Path) -> bool:
    text = _read(repo / "package.json")
    if text is None:
        return False
    try:
        value = json.loads(text)
    except ValueError:
        return False
    scripts = value.get("scripts") if isinstance(value, dict) else None
    script = scripts.get("test") if isinstance(scripts, dict) else None
    return isinstance(script, str) and script.strip() not in ("", _NPM_PLACEHOLDER)


def discover(repo: Path) -> dict:
    """Return {"checks": [argv], "source": label, "gap": str | None} for the repository's tests."""
    makefile = next((text for text in (_read(repo / name) for name in ("GNUmakefile", "makefile", "Makefile"))
                     if text is not None), None)
    if makefile is not None:
        for target in ("check", "test"):
            if _makefile_rule(makefile, target):
                return _found(["make", target], f"make {target} (Makefile)")
    if _pytest_configured(repo):
        return _found(["python3", "-m", "pytest", "-q"], "pytest (configured)")
    python_tests = _python_tests(repo)
    if python_tests is not None:
        source = python_tests.pytest_source
        if source:
            options = ["-q"]
            if source == _PYTEST_INFERRED or python_tests.legacy_filename:
                options.extend(_PYTEST_FILES)
            if source == _PYTEST_INFERRED:
                options.append("tests")
            if python_tests.load_tests:
                pytest_check = ["python3", "-c", _HYBRID_PYTEST, _UNITTEST_FILE, *options]
                return {"checks": [list(_UNITTEST), pytest_check],
                        "source": "unittest and pytest (load_tests hooks)", "gap": None}
            return _found(["python3", "-m", "pytest", *options], source)
        if python_tests.unittest:
            return _found(list(_UNITTEST), "unittest discovery (tests/)")
    if python_tests is not None and _npm_test_script(repo):
        manager = ("pnpm" if (repo / "pnpm-lock.yaml").is_file()
                   else "yarn" if (repo / "yarn.lock").is_file() else "npm")
        return _found([manager, "test"], f"{manager} test (package.json)")
    return {"checks": [], "source": "none found", "gap": NO_CHECKS}
