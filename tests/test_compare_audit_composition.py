import hashlib
import json
import runpy
from pathlib import Path

import pytest

module = runpy.run_path(str(Path(__file__).parents[1] / "scripts/compare-audit-composition"))
compare = module["compare"]
read_run = module["read_run"]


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


@pytest.mark.parametrize(("notes", "mode", "scoped", "selection"), [
    (False, None, False, "baseline"),
    (False, "legacy-scoped", True, "scoped"),
    (True, "whole-repo", False, "whole-repo"),
    (True, "scoped", True, "scoped"),
    (True, None, False, None),
    (False, "partial", False, None),
    (True, "scoped", False, None),
    (True, "whole-repo", True, None),
])
def test_read_run_preserves_legacy_baseline_and_requires_new_registration(tmp_path, monkeypatch, notes, mode,
                                                                       scoped, selection):
    source, base = "1" * 40, "2" * 40
    plan = [["make", "check"]]
    manifest = {
        "version": 1, "source_revision": source, "components": [{"id": "core", "paths": ["contract.md"]}],
        "obligations": [{"id": "rule", "requirement_id": "ed468500-3c83-4dcf-837e-23d2c5f8ee00",
                         "statement": "Preserve the outcome", "source": "contract.md", "components": ["core"],
                         "depends_on": [], "assumptions": [], "checks": plan}],
    }
    if notes:
        manifest["notes_path"] = "openspec/specs/pilot/spec.md"
    path = tmp_path / "scope.json"
    path.write_text(json.dumps(manifest))
    scope = module["load_scope"](path, source=source, paths=["contract.md"], commands=plan)
    repo = tmp_path / "repo"
    repo.mkdir()
    (tmp_path / "report.json").write_text(json.dumps({
        "repo": {"head": source, "snapshot": base, "uncommitted": False},
        "model": "model", "backend": "codex", "status": "complete", "stop": None, "cost": {},
    }))
    state = tmp_path / "state" / "workspaces" / hashlib.sha256(str(repo).encode()).hexdigest()
    state.mkdir(parents=True)
    (state / "state.db").touch()
    (state / "policy.json").write_text(json.dumps({"worker_profile": {"profile": "pinned"}}))
    start = {}
    if mode == "partial":
        start["audit_plan_digest"] = scope.plan_digest
    elif mode is not None:
        start.update(audit_scope_digest=scope.digest, audit_plan_digest=scope.plan_digest)
        if mode != "legacy-scoped":
            start["audit_selection"] = mode

    class RetainedStore:
        def __init__(self, _):
            pass

        def trial_session_id(self):
            return "audit"

        def integration_snapshot(self, _):
            return {"session": {"id": "audit", "repo": str(repo), "base": base, "policy": {
                "model": "model", "session_seconds": 1800, "local_checks": plan, "worker_checks": [],
            }}, "events": [{"kind": "session_started", "payload": start},
                           {"kind": "toolchain_pinned", "payload": {"identity": {"execution_sha256": "digest"}}}]}

    monkeypatch.setitem(read_run.__globals__, "Store", RetainedStore)
    monkeypatch.setitem(read_run.__globals__, "inventory", lambda *_: [{"path": "contract.md"}])
    monkeypatch.setitem(read_run.__globals__, "_tree", lambda *_: "tree")
    if selection is None:
        with pytest.raises(ValueError, match="did not register the same scope and selection"):
            read_run(tmp_path, path, scoped=scoped)
    else:
        assert read_run(tmp_path, path, scoped=scoped)["composition"]["selection"] == selection
