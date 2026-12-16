"""The root Makefile's dev and stop pass DUKE_ROOT to duke as one absolute argument, even when the path has spaces.

make -n with MAKE set to printf runs only the recipe lines that call $(MAKE), so nothing starts Duke or runs uv sync.
"""

import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _duke_args(target: str, duke_root: str) -> list[str]:
    out = subprocess.run(
        ["make", "-n", target, 'MAKE=printf "<%s>\\n"', f"DUKE_ROOT={duke_root}"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return [line[1:-1] for line in out.splitlines() if line.startswith("<") and line.endswith(">")]


def test_dev_passes_an_absolute_duke_root_with_spaces_as_one_argument():
    args = _duke_args("dev", "/Volumes/Mac SSD/x/duke/.dev-live")
    assert args == ["-C", "duke", "open", "DUKE_ROOT=/Volumes/Mac SSD/x/duke/.dev-live", "PORT="]


def test_stop_resolves_a_relative_duke_root_against_the_repository_root():
    args = _duke_args("stop", "my data/root one")
    assert args == ["-C", "duke", "install", "stop", f"DUKE_ROOT={ROOT}/my data/root one"]


def test_bare_make_prints_the_help_target():
    bare = subprocess.run(
        ["make", "-s"], cwd=ROOT, capture_output=True, text=True, check=True
    ).stdout
    help_text = subprocess.run(
        ["make", "-s", "help"], cwd=ROOT, capture_output=True, text=True, check=True
    ).stdout
    assert bare == help_text and bare.startswith("Hypertrial make targets.")


def test_check_runs_each_routine_gate_once():
    commands = subprocess.run(
        ["make", "-n", "check"], cwd=ROOT, capture_output=True, text=True, check=True
    ).stdout
    for gate in (
        "ruff format --check .",
        "ruff check .",
        "pyright",
        "pytest -q -rs --ignore=tests/test_static_checks.py",
    ):
        assert commands.count(gate) == 1, gate
