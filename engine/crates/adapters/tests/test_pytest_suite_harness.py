"""Check full-suite receipt validation without executing target code."""

import importlib.util
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest


@pytest.fixture
def suite_harness(monkeypatch):
    monkeypatch.setenv("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")
    monkeypatch.setenv("PYTHONDONTWRITEBYTECODE", "1")
    monkeypatch.setattr(sys, "path", sys.path.copy())
    path = Path(__file__).parents[1] / "src" / "pytest_suite_harness.py"
    spec = importlib.util.spec_from_file_location("suite_harness", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_parameterized_suite_reports_each_case(monkeypatch, suite_harness):
    cases = ["tests/test_queue.py::test_size[1]", "tests/test_queue.py::test_size[2]"]

    def fake_main(args, plugins):
        assert args[-1] == "/snapshot"
        observer = plugins[0]
        items = [
            SimpleNamespace(nodeid=case, path="/snapshot/tests/test_queue.py") for case in cases
        ]
        observer.pytest_collection_modifyitems(items)
        session = SimpleNamespace(items=items, testscollected=len(items))
        observer.pytest_collection_finish(session)
        for case in cases:
            for phase in ("setup", "call", "teardown"):
                observer.pytest_runtest_logreport(
                    SimpleNamespace(nodeid=case, when=phase, outcome="passed")
                )
        observer.pytest_sessionfinish(session)
        return 0

    monkeypatch.setattr(suite_harness.pytest, "main", fake_main)
    assert suite_harness.execute(["@all"]) == [{"id": case, "outcome": "passed"} for case in cases]


@pytest.mark.parametrize("broken", ["skip", "xfail", "deselect", "collection", "missing"])
def test_incomplete_or_selected_away_cases_are_never_complete(monkeypatch, broken, suite_harness):
    case = "tests/test_queue.py::test_size[1]"

    def fake_main(args, plugins):
        observer = plugins[0]
        item = SimpleNamespace(nodeid=case, path="/snapshot/tests/test_queue.py")
        observer.pytest_collection_modifyitems([item])
        session = SimpleNamespace(items=[item], testscollected=1)
        observer.pytest_collection_finish(session)
        if broken == "deselect":
            observer.pytest_deselected([item])
        if broken == "collection":
            observer.pytest_collectreport(SimpleNamespace(failed=True, skipped=False))
        for phase in ("setup", "call", "teardown"):
            if broken == "missing" and phase == "teardown":
                continue
            report = SimpleNamespace(nodeid=case, when=phase, outcome="passed")
            if broken == "skip" and phase == "call":
                report.outcome = "skipped"
            if broken == "xfail" and phase == "call":
                report.wasxfail = "expected"
            observer.pytest_runtest_logreport(report)
        observer.pytest_sessionfinish(session)
        return 0

    monkeypatch.setattr(suite_harness.pytest, "main", fake_main)
    with pytest.raises(ValueError):
        suite_harness.execute(["@all"])
