"""The draft report's rows: the fresh evidence a result keeps as conflicts."""

import pytest
from builders import obligation

from hypertrial.audit import report
from hypertrial.audit.records import (
    Gap,
    GapLabel,
    HeldIntent,
    NativeOutcome,
    NativeRun,
    ResultKind,
    ResultRow,
)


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


CODE = {"path": "src/queue.py", "lines": [1, 2]}
DOC = {"path": "docs/adr/0001-order.md"}
GAP, BUG, ESTABLISHED = ResultKind.GAP, ResultKind.BUG, ResultKind.ESTABLISHED


def disagreement(*sources, **changes):
    fields = {
        "kind": "disagreement",
        "question": "Which order is right?",
        "consequence": "One side is wrong.",
        "material": True,
        "affected_claim_ids": ["c1"],
        "sources": sources,
    }
    return HeldIntent.model_validate(fields | changes)


@pytest.mark.parametrize(
    ("item", "results", "reasons"),
    [
        (disagreement(CODE, DOC), {"o1": ("c1", GAP)}, ["o1 has a gap"]),
        # One obligation established is not enough while another on the claim is open.
        (disagreement(CODE, DOC), {"o1": ("c1", ESTABLISHED), "o2": ("c1", GAP)}, ["o2 has a gap"]),
        (
            disagreement(CODE, DOC),
            {"o1": ("c1", ResultKind.MODEL_RESULT_WITH_GAP)},
            ["o1 has a gap"],
        ),
        # Nothing tests the claim, or the disagreement names none.
        (disagreement(CODE, DOC), {"o1": ("c2", BUG)}, [report.UNSETTLED]),
        (disagreement(CODE, DOC, affected_claim_ids=[]), {"o1": ("c1", BUG)}, [report.UNSETTLED]),
        (disagreement(CODE, DOC), {"o1": ("c1", ESTABLISHED)}, None),
        (disagreement(CODE, DOC), {"o1": ("c1", BUG), "o2": ("c1", GAP)}, None),
        (disagreement({"path": "README.md"}, DOC), {"o1": ("c1", GAP)}, None),
        (disagreement(CODE, {"path": "src/other.py"}), {"o1": ("c1", GAP)}, None),
        (disagreement(CODE, {"path": "tests/test_queue.py"}), {"o1": ("c1", GAP)}, None),
        (disagreement(CODE, DOC, resolution="The document is right."), {"o1": ("c1", GAP)}, None),
        (disagreement(CODE, DOC, kind="question"), {"o1": ("c1", GAP)}, None),
    ],
)
def test_only_an_unsettled_disagreement_between_code_and_a_document_is_a_suspected_defect(
    item, results, reasons
):
    rows = [
        (
            obligation(id=name, claim_ids=[claim]),
            ResultRow.model_construct(obligation=f"{name}@1", result=kind),
        )
        for name, (claim, kind) in results.items()
    ]
    gaps = [
        Gap.model_construct(
            ref=f"{name}@1", label=GapLabel.INCONCLUSIVE, reason=f"{name} has a gap"
        )
        for name in results
    ]

    found = report._suspected([item], rows, gaps)

    assert [entry.reasons for entry in found] == ([] if reasons is None else [reasons])
