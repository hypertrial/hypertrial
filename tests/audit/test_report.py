"""The draft report's rows: the fresh evidence a result keeps as conflicts."""

from hypertrial.audit import report
from hypertrial.audit.records import ResultKind


def test_a_supported_bug_lists_only_passing_runs_it_does_not_replay_as_conflicts(monkeypatch):
    monkeypatch.setattr(report, "passes", lambda run, check, ref: True)
    runs = {"bug-run": (None, None), "cited-pass": (None, None), "other-pass": (None, None)}

    found = report._conflicts(
        runs, "queue.x@1", ResultKind.BUG, ["bug-run", "cited-pass"], frozenset(), None
    )

    assert found == ["other-pass"]
