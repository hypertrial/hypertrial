"""Find a repository's own test command from its local files, using only the standard library."""

import configparser
import json
import re
import tomllib
from pathlib import Path

_NPM_PLACEHOLDER = 'echo "Error: no test specified" && exit 1'
_NO_CHECKS = "No test command found; checks were not run"


def _found(argv: list[str], source: str) -> dict:
    return {"checks": [argv], "source": source, "gap": None}


def _makefile_rule(text: str, target: str) -> bool:
    # A rule starts at column 0 with the target; `check := x` and `check ::= x` are variables.
    return re.search(rf"^{target}[ \t]*(?::(?![:=])|::(?!=))", text, re.MULTILINE) is not None


def _pytest_configured(repo: Path) -> bool:
    if (repo / "pytest.ini").is_file() or (repo / "conftest.py").is_file():
        return True
    try:
        tool = tomllib.loads((repo / "pyproject.toml").read_text(encoding="utf-8")).get("tool")
        if isinstance(tool, dict) and isinstance(tool.get("pytest"), dict) and "ini_options" in tool["pytest"]:
            return True
    except (OSError, ValueError):
        pass
    setup_cfg = configparser.ConfigParser()
    try:
        setup_cfg.read(repo / "setup.cfg", encoding="utf-8")
    except (configparser.Error, ValueError):
        return False
    return setup_cfg.has_section("tool:pytest")


def _uses_pytest(modules: list[Path]) -> bool:
    return any(re.search(r"^\s*(?:import pytest\b|from pytest\b)", module.read_text(errors="replace"), re.MULTILINE)
               for module in modules)


def _npm_test_script(repo: Path) -> bool:
    try:
        value = json.loads((repo / "package.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    scripts = value.get("scripts") if isinstance(value, dict) else None
    script = scripts.get("test") if isinstance(scripts, dict) else None
    return isinstance(script, str) and script.strip() not in ("", _NPM_PLACEHOLDER)


def discover(repo: Path) -> dict:
    """Return {"checks": [argv], "source": label, "gap": str | None} for the repository's tests."""
    makefile = next((repo / name for name in ("GNUmakefile", "makefile", "Makefile")
                     if (repo / name).is_file()), None)
    if makefile is not None:
        text = makefile.read_text(encoding="utf-8", errors="replace")
        for target in ("check", "test"):
            if _makefile_rule(text, target):
                return _found(["make", target], f"make {target} (Makefile)")
    if _pytest_configured(repo):
        return _found(["python3", "-m", "pytest", "-q"], "pytest (configured)")
    modules = sorted(path for path in (repo / "tests").glob("test*.py") if path.is_file()) if (repo / "tests").is_dir() else []
    if modules and _uses_pytest(modules):
        return _found(["python3", "-m", "pytest", "-q"], "pytest (tests import pytest)")
    if modules:
        return _found(["python3", "-m", "unittest", "discover", "-s", "tests", "-v"], "unittest discovery (tests/)")
    if _npm_test_script(repo):
        manager = ("pnpm" if (repo / "pnpm-lock.yaml").is_file()
                   else "yarn" if (repo / "yarn.lock").is_file() else "npm")
        return _found([manager, "test"], f"{manager} test (package.json)")
    return {"checks": [], "source": "none found", "gap": _NO_CHECKS}
