"""The draft report's rows: the fresh evidence a result keeps as conflicts."""

import pytest
from builders import obligation

from hypertrial.audit import report
from hypertrial.audit.records import (
    Gap,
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
README = {"path": "README.md"}
TEST = {"path": "tests/test_queue.py"}
GAP, BUG, ESTABLISHED = ResultKind.GAP, ResultKind.BUG, ResultKind.ESTABLISHED
MODEL = ResultKind.MODEL_RESULT_WITH_GAP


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
        # Nor is one claim established while nothing tests the other.
        (
            disagreement(CODE, DOC, affected_claim_ids=["c1", "c3"]),
            {"o1": ("c1", ESTABLISHED)},
            ["nothing tests c3"],
        ),
        (disagreement(CODE, DOC), {"o1": ("c1", MODEL)}, ["o1 has a gap"]),
        (disagreement(CODE, DOC), {"o1": ("c2", BUG)}, [report.UNSETTLED]),
        (disagreement(CODE, DOC, affected_claim_ids=[]), {"o1": ("c1", BUG)}, [report.UNCLAIMED]),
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
    known = {"o1@1": ["o1 has a gap"], "o2@1": ["o2 has a gap"], "c3": ["nothing tests c3"]}
    bugs = {claim for claim, kind in results.values() if kind is BUG}

    found = report._suspected([item], rows, known, bugs)

    assert [entry.reasons for entry in found] == ([] if reasons is None else [reasons])


def sided(source, side):
    return {**source, "side": side}


@pytest.mark.parametrize(
    ("item", "disputed"),
    [
        (disagreement(sided(DOC, "a"), sided(README, "b")), True),
        # A test that sides with the code against a document marks the bug.
        (disagreement(sided(DOC, "a"), sided(TEST, "b"), sided(CODE, "b")), True),
        # Two places in one document on different sides mark the bug.
        (
            disagreement(
                sided({**DOC, "lines": [1, 1]}, "a"), sided({**DOC, "lines": [5, 6]}, "b")
            ),
            True,
        ),
        # Code against documents that agree is the bug itself, however many line ranges of them are cited.
        (disagreement(sided(CODE, "b"), sided(DOC, "a")), False),
        (disagreement(sided(CODE, "b"), sided(DOC, "a"), sided(README, "a")), False),
        (
            disagreement(
                sided(CODE, "b"),
                sided({**DOC, "lines": [1, 2]}, "a"),
                sided({**DOC, "lines": [5, 6]}, "a"),
            ),
            False,
        ),
        # Code on either side of one document is not a dispute: the code is not a non-code source.
        (disagreement(sided(CODE, "a"), sided(DOC, "b")), False),
        # A source with no recorded side never marks.
        (disagreement(DOC, sided(README, "b")), False),
        (disagreement(sided(DOC, "a"), README), False),
        (
            disagreement(sided(DOC, "a"), sided(README, "b"), resolution="The document is right."),
            False,
        ),
        (disagreement(sided(DOC, "a"), sided(README, "b"), affected_claim_ids=["c9"]), False),
        (disagreement(sided(DOC, "a"), sided(README, "b"), material=False), False),
        (disagreement(sided(DOC, "a"), sided(README, "b"), kind="question"), False),
    ],
)
def test_a_bug_is_disputed_only_by_an_open_material_disagreement_naming_one_of_its_claims_whose_non_code_sources_take_both_sides(
    item, disputed
):
    found = report._disputed([item], obligation(id="o1", claim_ids=["c0", "c1"]))
    assert [(entry.question, entry.claims) for entry in found] == (
        [("Which order is right?", ["c1"])] if disputed else []
    )


def test_a_reason_is_the_gaps_or_else_the_limits_and_never_a_prior_result_or_a_held_question():
    def gap(ref, reason):
        return Gap.model_construct(ref=ref, reason=reason)

    def row(ref, *limits):
        return ResultRow.model_construct(obligation=ref, limits=list(limits))

    found = report._reasons(
        [gap("o1@1", "no check"), gap("o2@1", "the prior result"), gap("c1", "a held question")],
        [row("o1@1", "a limit"), row("o2@1", "needs a validated proof", "the prior result")],
        {"the prior result", "a held question"},
    )

    assert found == {"o1@1": ["no check"], "o2@1": ["needs a validated proof"]}
