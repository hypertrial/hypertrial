import runpy
from pathlib import Path

import pytest

module = runpy.run_path(str(Path(__file__).parents[1] / "scripts/compare-audit-composition"))
compare = module["compare"]


def run(tokens, ids):
    return {
        "source": "source", "tree": "tree", "scope": "scope", "plan": "plan",
        "tool_identity": {"tool": "one"}, "worker_profile": {"worker": "one"},
        "budget": 1800, "backend": "codex", "model": "model", "report_status": "complete", "stop": None,
        "cost": {"tokens": tokens, "calls": 1, "failed": 0, "cancelled": 0, "unmetered": 0, "in_flight": 0},
        "composition": {"obligations": [{"id": item, "status": "pass"} for item in ids]},
    }


def test_promotion_uses_exact_ratio_and_no_lost_obligations():
    baseline = run(120, ["a", "b"])
    scoped = run(100, ["a", "b"])
    assert compare(baseline, scoped, controls_passed=True)["promoted"]
    scoped["cost"]["tokens"] = 101
    assert not compare(baseline, scoped, controls_passed=True)["promoted"]
    assert compare(baseline, run(50, ["b"]), controls_passed=True)["lost"] == ["a"]


@pytest.mark.parametrize("field", ["source", "tree", "scope", "plan", "tool_identity", "worker_profile",
                                     "budget", "backend", "model"])
def test_different_trial_inputs_never_promote(field):
    scoped = run(80, ["a"])
    scoped[field] = "different"
    assert not compare(run(120, ["a"]), scoped, controls_passed=True)["promoted"]


@pytest.mark.parametrize("field", ["failed", "cancelled", "unmetered", "in_flight"])
def test_unknown_or_incomplete_usage_never_promotes(field):
    scoped = run(80, ["a"])
    scoped["cost"][field] = 1
    assert not compare(run(120, ["a"]), scoped, controls_passed=True)["promoted"]


def test_zero_baseline_and_unconfirmed_controls_never_promote():
    assert not compare(run(120, []), run(80, ["a"]), controls_passed=True)["promoted"]
    assert not compare(run(120, ["a"]), run(80, ["a"]), controls_passed=False)["promoted"]


def test_check_plan_deduplicates_both_sources_in_first_seen_order():
    plan = module["_check_plan"]({"local_checks": [["make", "a"], ["make", "b"]],
                                  "worker_checks": [["make", "b"], ["make", "c"]]})
    assert plan == [["make", "a"], ["make", "b"], ["make", "c"]]
