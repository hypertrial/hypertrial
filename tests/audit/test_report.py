"""The draft report's rows: the fresh evidence a result keeps as conflicts."""

import pytest

from hypertrial.audit import report
from hypertrial.audit.records import NativeOutcome, NativeRun, ResultKind


def test_a_supported_bug_lists_only_passing_runs_it_does_not_replay_as_conflicts(monkeypatch):
    monkeypatch.setattr(report, "passes", lambda run, check, ref: True)
    runs = {"bug-run": (None, None), "cited-pass": (None, None), "other-pass": (None, None)}

    found = report._conflicts(
        runs, "queue.x@1", ResultKind.BUG, ["bug-run", "cited-pass"], frozenset(), None
    )

    assert found == ["other-pass"]


@pytest.mark.parametrize(
    ("kind", "outcome", "stale", "found"),
    [
        (ResultKind.ESTABLISHED, NativeOutcome.FAILED, [], ["native"]),
        (ResultKind.ESTABLISHED, NativeOutcome.FAILED, ["native"], []),
        (ResultKind.ESTABLISHED, NativeOutcome.PASSED, [], []),
        (ResultKind.ESTABLISHED, NativeOutcome.ERROR, [], []),
        (ResultKind.BUG, NativeOutcome.FAILED, [], []),
        (ResultKind.GAP, NativeOutcome.FAILED, [], []),
    ],
)
def test_the_native_run_conflicts_only_while_fresh_and_against_the_result(
    kind, outcome, stale, found
):
    run = NativeRun.model_construct(outcome=outcome)

    assert report._conflicts({}, "q@1", kind, [], frozenset(stale), ("native", run)) == found
