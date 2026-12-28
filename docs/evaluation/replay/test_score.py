"""Synthetic-only tests for comparison, settlement and accounting boundaries."""

import copy
import importlib.util
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "replay_score", pathlib.Path(__file__).with_name("score.py")
)
scorer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scorer)


def fixture():
    revisions = [format(i + 1, "040x") for i in range(20)]
    arms = {
        arm: {
            "budget_microdollars": 1000,
            "agent_sha256": "a" * 64,
            "source_sha256": "b" * 64,
            "exposure_reviewed": True,
        }
        for arm in scorer.ARMS
    }
    prs = [
        {"revision": rev, "files": ["types.go"], "bugfix": i % 2 == 0}
        for i, rev in enumerate(revisions)
    ]
    causes = [
        {"id": f"cause{i}", "active_revisions": [revisions[0], revisions[1]]} for i in range(5)
    ]
    manifest = {
        "format": "hypertrial-replay-registration/1",
        "synthetic": True,
        "sampling_rule_sha256": "c" * 64,
        "bugfix_range": {"min": 8, "max": 12},
        "seed": "sample",
        "source_sha256": "b" * 64,
        "rates_sha256": "d" * 64,
        "arms": arms,
        "pull_requests": prs,
        "causes": causes,
    }
    findings = {"G1": [0], "G2": [0, 3], "G3": [0, 4], "G4": [0, 1, 2]}
    reports = []
    for arm, found in findings.items():
        for n in found:
            reports.append(
                {
                    "id": f"{arm}-{n}",
                    "arm": arm,
                    "revision": revisions[0],
                    "cause": f"cause{n}",
                    "reproducible": True,
                    "delegated": False,
                    "judgments": ["confirmed", "confirmed"],
                    "owner_settlement": None,
                }
            )
    costs = {
        arm: {"workflow": {component: 10 for component in scorer.COMPONENTS}, "study_overhead": 100}
        for arm in scorer.ARMS
    }
    metrics = {
        arm: {
            "review_seconds": 10,
            "latency_seconds": 5,
            "orphaned_claims": 0,
            "approvals_retained": 1,
            "approvals_total": 2,
            "actions": 1,
        }
        for arm in scorer.ARMS
    }
    study = {
        "format": "hypertrial-replay-synthetic/2",
        "synthetic": True,
        "registration_sha256": scorer.pin(manifest),
        "methods_valid": True,
        "independent_blind_judges": True,
        "owner_blinded": True,
        "g4_deep_sweeps": ["start", "middle", "end"],
        "reports": reports,
        "costs": costs,
        "metrics": metrics,
        "workflow_complete": {arm: True for arm in scorer.ARMS},
        "causes_finalized": True,
    }
    return study, manifest, scorer.pin(manifest)


class ScoringTests(unittest.TestCase):
    def setUp(self):
        self.study, self.manifest, self.pin = fixture()

    def score(self):
        return scorer.score(self.study, self.manifest, self.pin)

    def test_study_binding_refuses_a_different_valid_registration(self):
        self.assertEqual(self.score()["registration_sha256"], self.pin)
        self.assertEqual(self.score()["format"], "hypertrial-replay-synthetic-result/2")
        self.manifest["seed"] = "different"
        new_pin = scorer.pin(self.manifest)
        with self.assertRaisesRegex(scorer.Invalid, "study registration digest mismatch"):
            scorer.score(self.study, self.manifest, new_pin)
        self.study["registration_sha256"] = new_pin
        self.assertEqual(
            scorer.score(self.study, self.manifest, new_pin)["comparison"]["decision"], "pass"
        )
        self.study["format"] = "hypertrial-replay-synthetic/1"
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, new_pin)

    def test_paired_wins_and_joint_cause_are_all_required(self):
        result = self.score()
        self.assertEqual(result["comparison"]["decision"], "pass")
        self.assertEqual(result["comparison"]["joint_g4_exclusive"], 2)
        self.assertEqual(result["comparison"]["comparisons"]["G2"]["g4_exclusive"], 2)
        self.assertEqual(result["comparison"]["comparisons"]["G2"]["other_exclusive"], 1)
        self.assertEqual(result["registered_pull_requests"], 20)
        self.assertEqual(result["registered_bugfixes"], 10)
        self.assertEqual(result["workflow_microdollars"]["G4"], 70)
        self.assertEqual(
            result["cost_per_confirmed_bug"]["G4"], {"microdollars": 70, "confirmed_bugs": 3}
        )
        self.assertEqual(result["study_overhead_microdollars"]["G4"], 100)
        self.assertEqual(sum(result["detection_patterns"].values()), 5)

    def test_duplicate_cause_is_deduplicated_and_stale_claim_not_credited(self):
        duplicate = copy.deepcopy(next(r for r in self.study["reports"] if r["id"] == "G4-1"))
        duplicate["id"] = "duplicate"
        self.study["reports"].append(duplicate)
        stale = copy.deepcopy(duplicate)
        stale.update(
            id="future", cause="cause4", revision=self.manifest["pull_requests"][2]["revision"]
        )
        self.study["reports"].append(stale)
        result = self.score()
        self.assertEqual(result["detected"]["G4"], ["cause0", "cause1", "cause2"])
        self.assertEqual(result["stale_confirmations"]["G4"], 1)
        self.assertEqual(result["false_findings"]["G4"], 1)
        self.assertEqual(result["comparison"]["decision"], "fail")

    def test_unresolved_stale_accusation_holds_the_comparison(self):
        report = self.study["reports"][-1]
        report["revision"] = self.manifest["pull_requests"][2]["revision"]
        report["judgments"] = ["confirmed", "false"]
        result = self.score()
        self.assertEqual(result["unresolved_reports"]["G4"], 1)
        self.assertEqual(result["comparison"]["decision"], "inconclusive")

    def test_pinned_bugfix_range_holds_extreme_samples(self):
        for count in (0, 7, 13, 20):
            for index, pr in enumerate(self.manifest["pull_requests"]):
                pr["bugfix"] = index < count
            self.study["registration_sha256"] = scorer.pin(self.manifest)
            result = scorer.score(self.study, self.manifest, scorer.pin(self.manifest))
            self.assertFalse(result["bugfix_sample_within_registered_range"])
            self.assertEqual(result["comparison"]["decision"], "inconclusive")
        for count in (8, 10, 12):
            for index, pr in enumerate(self.manifest["pull_requests"]):
                pr["bugfix"] = index < count
            self.study["registration_sha256"] = scorer.pin(self.manifest)
            self.assertTrue(
                scorer.score(self.study, self.manifest, scorer.pin(self.manifest))[
                    "bugfix_sample_within_registered_range"
                ]
            )
        self.manifest["bugfix_range"] = {"min": 0, "max": 20}
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.pin(self.manifest))

    def test_tie_on_exclusive_detections_fails(self):
        self.study["reports"] = [r for r in self.study["reports"] if r["id"] != "G4-2"]
        result = self.score()["comparison"]
        self.assertEqual(result["comparisons"]["G2"]["g4_exclusive"], 1)
        self.assertEqual(result["comparisons"]["G2"]["other_exclusive"], 1)
        self.assertEqual(result["decision"], "fail")

    def test_joint_exclusive_is_separate_from_each_pairwise_win(self):
        # G4 adds causes 1 and 2, while each comparator finds the other's cause.
        for arm, n in [("G2", 1), ("G3", 2)]:
            report = copy.deepcopy(self.study["reports"][0])
            report.update(id=f"{arm}-joint-{n}", arm=arm, cause=f"cause{n}")
            self.study["reports"].append(report)
        result = self.score()["comparison"]
        self.assertEqual(result["joint_g4_exclusive"], 0)
        self.assertEqual(result["decision"], "fail")

    def test_false_findings_and_total_cost_ratio_include_failure_and_retry_cost(self):
        false = copy.deepcopy(self.study["reports"][0])
        false.update(
            id="bad", arm="G4", cause=None, reproducible=False, judgments=["false", "false"]
        )
        self.study["reports"].append(false)
        self.assertEqual(self.score()["comparison"]["decision"], "fail")
        self.study["reports"].pop()
        self.study["costs"]["G4"]["workflow"]["failures"] = 100
        self.assertFalse(
            self.score()["comparison"]["comparisons"]["G2"]["cost_per_confirmed_bug_ok"]
        )

    def test_zero_denominator_is_inconclusive(self):
        self.study["reports"] = [r for r in self.study["reports"] if r["arm"] != "G2"]
        result = self.score()["comparison"]
        self.assertEqual(result["decision"], "inconclusive")
        self.assertIsNone(result["comparisons"]["G2"]["cost_per_confirmed_bug_ok"])

    def test_disputed_and_unresolved_outcomes_hold_comparison(self):
        report = self.study["reports"][-1]
        report["judgments"] = ["confirmed", "false"]
        result = self.score()
        self.assertEqual(result["comparison"]["decision"], "inconclusive")
        self.assertEqual(result["unresolved_reports"]["G4"], 1)
        self.assertIsNone(result["comparison"]["comparisons"]["G2"]["cost_per_confirmed_bug_ok"])
        report["owner_settlement"] = "confirmed"
        self.assertEqual(self.score()["comparison"]["decision"], "pass")
        self.study["owner_blinded"] = False
        self.assertEqual(self.score()["comparison"]["decision"], "inconclusive")

    def test_delegation_sensitivity_changes_only_detection_credit(self):
        next(r for r in self.study["reports"] if r["id"] == "G4-2")["delegated"] = True
        result = self.score()
        self.assertEqual(result["comparison"]["decision"], "pass")
        self.assertEqual(result["without_delegated_approvals"]["decision"], "fail")

    def test_registration_matching_and_missing_methods(self):
        self.manifest["arms"]["G4"]["budget_microdollars"] += 1
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.pin(self.manifest))
        self.study, self.manifest, self.pin = fixture()
        self.manifest["arms"]["G4"]["agent_sha256"] = "e" * 64
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.pin(self.manifest))
        self.study, self.manifest, self.pin = fixture()
        self.study["g4_deep_sweeps"].pop()
        self.assertEqual(self.score()["comparison"]["decision"], "inconclusive")
        self.study["g4_deep_sweeps"].append("end")
        self.study["costs"]["G4"]["workflow"]["retries"] = 1000
        self.assertEqual(self.score()["comparison"]["decision"], "inconclusive")

    def test_absent_reports_need_completed_workflow_and_final_cause_inventory(self):
        self.study["workflow_complete"]["G3"] = False
        result = self.score()
        self.assertEqual(result["comparison"]["decision"], "inconclusive")
        self.assertIsNone(result["cost_per_confirmed_bug"]["G4"])
        self.study["workflow_complete"]["G3"] = True
        self.study["causes_finalized"] = False
        self.assertEqual(self.score()["comparison"]["decision"], "inconclusive")

    def test_incomplete_or_invented_confirmed_results_rejected(self):
        report = self.study["reports"][0]
        report["reproducible"] = False
        with self.assertRaises(scorer.Invalid):
            self.score()
        report["reproducible"] = True
        report["cause"] = "unknown"
        with self.assertRaises(scorer.Invalid):
            self.score()
        report["cause"] = "cause0"
        report["judgments"] = [[], "false"]
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_undefined_metrics_and_invalid_ratios(self):
        self.study["metrics"]["G4"].update(
            approvals_total=0, approvals_retained=0, latency_seconds=None
        )
        self.assertIsNone(self.score()["metrics"]["G4"]["approval_retention"])
        self.assertIsNone(self.score()["metrics"]["G4"]["latency_seconds"])
        self.study["metrics"]["G4"]["approvals_retained"] = 1
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_command_and_invalid_duplicate_json(self):
        program = pathlib.Path(__file__).with_name("score.py")
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            study, registration = root / "study.json", root / "registration.json"
            study.write_text(json.dumps(self.study), encoding="utf-8")
            registration.write_text(json.dumps(self.manifest), encoding="utf-8")
            run = subprocess.run(
                [sys.executable, str(program), str(study), str(registration), self.pin],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(json.loads(run.stdout)["comparison"]["decision"], "pass")
            study.write_text('{"synthetic":true,"synthetic":true}', encoding="utf-8")
            bad = subprocess.run(
                [sys.executable, str(program), str(study), str(registration), self.pin],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(bad.returncode, 2)
            self.assertEqual(bad.stdout, "")


if __name__ == "__main__":
    unittest.main()
