"""Find a repository's own test command from its local files, using only the standard library."""

import ast
import configparser
import json
import os
import re
import stat
import tomllib
from pathlib import Path

_NPM_PLACEHOLDER = 'echo "Error: no test specified" && exit 1'
_LIMIT = 1024 * 1024
_MAX_TEST_ENTRIES = 16_384
_MAKE_TARGET = re.compile(r"[A-Za-z0-9_./%+@-]+")
_MAKE_ASSIGNMENT = re.compile(r"(?:(?:export|override|private|unexport)[ \t]+)*[^:=+?!|;# \t]+[ \t]*(?:[+?!]|:{1,3})?=")
_PYTEST_INFERRED = "pytest (test modules)"
_UNITTEST = ("python3", "-m", "unittest", "discover", "-s", "tests", "-v")
NO_CHECKS = "No test command found; checks were not run"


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
    for line in text.splitlines():
        if line.lstrip(" ").startswith("\t"):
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
    return any(isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith("test")
               for node in module.body)


def _python_tests(repo: Path) -> tuple[bool, str | None, bool] | None:
    tests = repo / "tests"
    if _kind(tests) != stat.S_IFDIR:
        return False, None, False
    pending = [(tests, True)]
    found = pytest_detected = load_tests = False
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
                            load_tests = "load_tests" in (_read(initializer) or "")
                        continue
                    name = entry.name
                    unittest_file = unittest_reachable and name.startswith("test") and name.endswith(".py")
                    pytest_file = (name.startswith("test_") and name.endswith(".py")) or name.endswith("_test.py")
                    if not (unittest_file or pytest_file) or (text := _read(path)) is None:
                        continue
                    imports_pytest = re.search(r"^[ \t]*(?:import pytest\b|from pytest\b)", text, re.MULTILINE)
                    if imports_pytest and parent == tests and unittest_file:
                        return True, "pytest (tests import pytest)", False
                    if unittest_file:
                        found = True
                        load_tests = load_tests or "load_tests" in text
                    pytest_detected = pytest_detected or bool(imports_pytest) or _standalone_tests(text)
    except OSError:
        return None
    return found or load_tests, _PYTEST_INFERRED if pytest_detected else None, load_tests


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
        found, source, load_tests = python_tests
        if source:
            argv = ["python3", "-m", "pytest", "-q"]
            if source == _PYTEST_INFERRED:
                # Retain files that the previous unittest fallback would collect.
                argv.extend(["-o", "python_files=test*.py *_test.py", "tests"])
                if load_tests:
                    # Pytest does not honor unittest's load_tests protocol.
                    return {"checks": [list(_UNITTEST), [*argv, "-p", "no:unittest"]],
                            "source": "unittest and pytest (load_tests hooks)", "gap": None}
            return _found(argv, source)
        if found:
            return _found(list(_UNITTEST), "unittest discovery (tests/)")
    if python_tests is not None and _npm_test_script(repo):
        manager = ("pnpm" if (repo / "pnpm-lock.yaml").is_file()
                   else "yarn" if (repo / "yarn.lock").is_file() else "npm")
        return _found([manager, "test"], f"{manager} test (package.json)")
    return {"checks": [], "source": "none found", "gap": NO_CHECKS}
