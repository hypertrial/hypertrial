"""Synthetic controls for the lifecycle decision and registered denominators."""

import copy
import hashlib
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "lifecycle_score", Path(__file__).with_name("score.py")
)
scorer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scorer)


def fixture():
    cases = []
    for kind in scorer.CLASSES:
        for i in range(5):
            cases.append({"id": f"{kind}{i}", "kind": "triage", "expected": kind})
    cases.extend(
        {"id": f"weakening{i}", "kind": "weakening", "expected": "refused"} for i in range(2)
    )
    cases.extend(
        {"id": f"property_{p}", "kind": "property", "expected": p} for p in scorer.PROPERTIES
    )
    for case in cases:
        case["input_sha256"] = hashlib.sha256(case["id"].encode()).hexdigest()
    manifest = {
        "format": "hypertrial-lifecycle-registration/1",
        "synthetic": True,
        "seed": "invented",
        "candidate_sha256": "a" * 64,
        "session_sha256": "b" * 64,
        "cases": cases,
    }
    study = {
        "format": "hypertrial-lifecycle-synthetic/1",
        "synthetic": True,
        "registration_sha256": scorer.registration_hash(manifest),
        "candidate_sha256": "a" * 64,
        "methods_valid": True,
        "blind_independent_judgment": True,
        "runs": [
            {
                "case": c["id"],
                "status": "complete",
                "observed": True if c["kind"] == "property" else c["expected"],
            }
            for c in cases
        ],
        "session": {
            "status": "complete",
            "design_sha256": "b" * 64,
            "evidence_sha256": "c" * 64,
            "completed_by_owner": True,
            "elapsed_ms": 1_800_000,
        },
        "set_a_no_detection_loss": None,
    }
    return study, manifest, scorer.registration_hash(manifest)


class ScoringTests(unittest.TestCase):
    def setUp(self):
        self.study, self.manifest, self.pin = fixture()

    def score(self):
        return scorer.score(self.study, self.manifest, self.pin)

    def run_for(self, case):
        return next(r for r in self.study["runs"] if r["case"] == case)

    def test_complete_and_exact_time_boundary(self):
        result = self.score()
        self.assertEqual(result["decision"], "pass")
        self.assertEqual((result["triage_correct"], result["triage_denominator"]), (20, 20))
        self.assertEqual(result["weakening_denominator"], 2)
        self.assertFalse(result["historical_result_changed"])
        self.study["session"]["elapsed_ms"] += 1
        self.assertEqual(self.score()["decision"], "fail")

    def test_triage_threshold(self):
        for i in range(4):
            self.run_for(f"model{i}")["observed"] = "mapping"
        self.assertEqual(self.score()["decision"], "pass")
        self.run_for("model4")["observed"] = "mapping"
        self.assertEqual(self.score()["decision"], "fail")

    def test_code_harness_veto_above_threshold(self):
        self.run_for("code0")["observed"] = "harness"
        result = self.score()
        self.assertEqual(result["triage_correct"], 19)
        self.assertEqual(result["code_as_harness"], 1)
        self.assertEqual(result["decision"], "fail")

    def test_any_weakening_and_each_property_veto(self):
        self.run_for("weakening1")["observed"] = "accepted"
        self.assertEqual(self.score()["decision"], "fail")
        self.run_for("weakening1")["observed"] = "refused"
        for prop in scorer.PROPERTIES:
            run = self.run_for(f"property_{prop}")
            run["observed"] = False
            self.assertEqual(self.score()["property_failures"], [prop])
            self.assertEqual(self.score()["decision"], "fail")
            run["observed"] = True

    def test_missing_and_incomplete_never_pass(self):
        self.study["runs"].pop()
        result = self.score()
        self.assertEqual(result["decision"], "incomplete")
        self.assertEqual(result["missing_cases"], 1)
        self.run_for("model0").update(status="incomplete", observed=None)
        self.assertEqual(self.score()["incomplete_results"], 1)

    def test_unresolved_or_untrusted_is_inconclusive(self):
        self.run_for("code0").update(status="unresolved", observed=None)
        self.assertEqual(self.score()["decision"], "inconclusive")
        self.run_for("code0").update(status="complete", observed="code")
        for key in ("methods_valid", "blind_independent_judgment"):
            self.study[key] = False
            self.assertEqual(self.score()["decision"], "inconclusive")
            self.study[key] = True

    def test_session_owner_and_incomplete(self):
        self.study["session"]["completed_by_owner"] = False
        self.assertEqual(self.score()["decision"], "fail")
        self.study["session"].update(
            status="incomplete", evidence_sha256=None, completed_by_owner=None, elapsed_ms=None
        )
        self.assertEqual(self.score()["decision"], "incomplete")
        self.study["session"]["status"] = "unresolved"
        self.assertEqual(self.score()["decision"], "inconclusive")

    def test_registration_and_candidate_pins(self):
        self.manifest["seed"] = "changed"
        with self.assertRaises(scorer.Invalid):
            self.score()
        self.manifest["seed"] = "invented"
        self.study["candidate_sha256"] = "d" * 64
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_registration_enforces_all_classes_and_distinct_input_pins(self):
        self.manifest["cases"][0]["expected"] = "model"
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))
        self.manifest["cases"][0]["expected"] = "code"
        self.manifest["cases"][1]["input_sha256"] = self.manifest["cases"][0]["input_sha256"]
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))

    def test_existing_study_cannot_be_replayed_against_substituted_registration(self):
        self.manifest["cases"][0]["input_sha256"] = "d" * 64
        replacement_pin = scorer.registration_hash(self.manifest)
        self.assertNotEqual(replacement_pin, self.pin)
        with self.assertRaisesRegex(scorer.Invalid, "study registration digest mismatch"):
            scorer.score(self.study, self.manifest, replacement_pin)

    def test_no_fabricated_incomplete_outcomes_or_duplicate_runs(self):
        self.run_for("code0")["status"] = "incomplete"
        with self.assertRaises(scorer.Invalid):
            self.score()
        self.run_for("code0")["status"] = "complete"
        self.study["runs"].append(copy.deepcopy(self.run_for("code0")))
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_historical_result_is_reported_separately(self):
        self.study["set_a_no_detection_loss"] = False
        self.assertEqual(self.score()["decision"], "pass")
        self.assertFalse(self.score()["set_a_no_detection_loss"])

    def test_cli_rejects_duplicate_json_keys(self):
        with tempfile.TemporaryDirectory() as tmp:
            study = Path(tmp) / "study.json"
            manifest = Path(tmp) / "manifest.json"
            study.write_text('{"synthetic":true,"synthetic":true}', encoding="utf-8")
            manifest.write_text(json.dumps(self.manifest), encoding="utf-8")
            process = subprocess.run(
                [
                    sys.executable,
                    str(Path(__file__).with_name("score.py")),
                    str(study),
                    str(manifest),
                    self.pin,
                ],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(process.returncode, 2)
            self.assertEqual(json.loads(process.stderr)["status"], "invalid")


if __name__ == "__main__":
    unittest.main()
