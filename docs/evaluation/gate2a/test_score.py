"""Synthetic controls for denominators, paired registrations and adjudication."""

import copy
import hashlib
import importlib.util
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "gate2a_score", pathlib.Path(__file__).with_name("score.py")
)
scorer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scorer)


def fixture():
    cases = [
        {
            "id": f"{kind}{i}",
            "kind": kind,
            "expected_id": None if kind == "healthy" else f"expected-{kind}{i}",
            "input_sha256": hashlib.sha256(f"{kind}{i}".encode()).hexdigest(),
        }
        for kind, count in scorer.TYPES.items()
        for i in range(count)
    ]
    manifest = {
        "format": "hypertrial-gate2a-registration/1",
        "synthetic": True,
        "seed": "invented",
        "candidate_sha256": "a" * 64,
        "arms": {a: {"setup_sha256": hashlib.sha256(a.encode()).hexdigest()} for a in scorer.ARMS},
        "cases": cases,
    }
    runs = []
    for arm in scorer.ARMS:
        for case in cases:
            for repeat in (1, 2, 3):
                verdict = "confirmed" if case["kind"] == "defect" else "none"
                runs.append(
                    {
                        "arm": arm,
                        "case": case["id"],
                        "repeat": repeat,
                        "status": "complete",
                        "verdict": verdict,
                        "finding_id": case["expected_id"] if verdict == "confirmed" else None,
                        "gap_identified": case["expected_id"] if case["kind"] == "gap" else None,
                        "reproducible": False,
                        "violates_rule": False,
                        "unsupported_accusations": 0,
                        "microdollars": 100,
                    }
                )
    study = {
        "format": "hypertrial-gate2a-synthetic/2",
        "synthetic": True,
        "registration_sha256": scorer.registration_hash(manifest),
        "methods_valid": True,
        "blind_independent_judgment": True,
        "runs": runs,
    }
    return study, manifest, scorer.registration_hash(manifest)


class ScoringTests(unittest.TestCase):
    def setUp(self):
        self.study, self.manifest, self.pin = fixture()

    def score(self):
        return scorer.score(self.study, self.manifest, self.pin)

    def run_for(self, arm, case, repeat):
        return next(
            r
            for r in self.study["runs"]
            if (r["arm"], r["case"], r["repeat"]) == (arm, case, repeat)
        )

    def test_complete_comparison_and_independent_measures(self):
        r = self.score()
        self.assertEqual(r["decision"], "pass")
        self.assertEqual(r["required_runs"], 108)
        self.assertEqual(r["arms"]["engine"]["clean_healthy_runs"], 9)
        self.assertEqual(r["arms"]["engine"]["reliable_defects"], 8)
        self.assertEqual(r["arms"]["engine"]["total_microdollars"], 3600)
        self.assertTrue(r["gap_requirement_met"])
        self.assertTrue(r["engine_cost_per_defect_matches_or_beats_reader"])
        self.assertFalse(r["historical_result_changed"])

    def test_six_of_eight_and_at_least_two_repeats(self):
        for case in ("defect6", "defect7"):
            for repeat in (2, 3):
                self.run_for("engine", case, repeat)["verdict"] = "none"
        for case in ("defect6", "defect7"):
            for repeat in (2, 3):
                self.run_for("reader", case, repeat)["verdict"] = "none"
        self.assertEqual(self.score()["decision"], "pass")
        self.run_for("engine", "defect5", 2)["verdict"] = "none"
        self.run_for("engine", "defect5", 3)["verdict"] = "none"
        self.assertEqual(self.score()["decision"], "fail")

    def test_reader_with_more_reliable_defects_fails_detection_gate(self):
        for repeat in (1, 2):
            self.run_for("engine", "defect0", repeat)["verdict"] = "none"
        self.assertEqual(self.score()["decision"], "fail")

    def test_missing_source_and_incomplete_stay_in_denominator(self):
        for case in ("healthy0", "healthy1"):
            run = self.run_for("engine", case, 1)
            run["status"] = "sources_cut_off"
        for repeat in (1, 2):
            run = self.run_for("engine", "defect0", repeat)
            run["status"], run["verdict"] = "incomplete", "none"
        result = self.score()
        self.assertEqual(result["decision"], "fail")
        self.assertEqual(result["arms"]["engine"]["clean_healthy_runs"], 7)
        self.assertEqual(result["arms"]["engine"]["healthy_denominator"], 9)
        self.assertEqual(result["arms"]["engine"]["reliable_defects"], 7)
        self.assertEqual(result["arms"]["engine"]["defect_denominator"], 8)

    def test_questions_and_unchecked_never_credit_and_step_change_needs_both_facts(self):
        self.run_for("engine", "defect0", 1)["verdict"] = "question"
        self.run_for("engine", "defect0", 2)["verdict"] = "unchecked"
        case = self.run_for("engine", "defect0", 3)
        case.update(verdict="step_changed", reproducible=True, violates_rule=False)
        self.assertEqual(self.score()["arms"]["engine"]["reliable_defects"], 7)
        case["violates_rule"] = True
        self.run_for("engine", "defect0", 2).update(
            verdict="step_changed", reproducible=True, violates_rule=True
        )
        self.assertEqual(self.score()["arms"]["engine"]["reliable_defects"], 8)

    def test_unsupported_questions_count_on_both_case_kinds(self):
        self.run_for("engine", "healthy0", 1).update(verdict="question", unsupported_accusations=1)
        self.run_for("engine", "defect0", 1).update(verdict="question", unsupported_accusations=2)
        result = self.score()["arms"]["engine"]
        self.assertEqual(result["unsupported_accusations"], 3)
        self.assertEqual(result["clean_healthy_runs"], 8)

    def test_unresolved_and_missing_run_hold_entire_comparison(self):
        self.run_for("reader", "healthy0", 1).update(status="unresolved", verdict="none")
        self.assertEqual(self.score()["decision"], "inconclusive")
        self.study["runs"].pop()
        result = self.score()
        self.assertEqual(result["missing_runs"], 1)
        self.assertIsNone(result["arms"]["agent"]["total_microdollars"])

    def test_gap_is_separate_and_missing_source_never_gets_credit(self):
        for repeat in (1, 2):
            self.run_for("engine", "gap0", repeat).update(
                status="sources_cut_off", verdict="none", gap_identified=None
            )
        result = self.score()
        self.assertEqual(result["decision"], "pass")
        self.assertFalse(result["gap_requirement_met"])
        self.assertEqual(result["arms"]["engine"]["gap_denominator"], 3)

    def test_unknown_cost_or_zero_confirmed_has_no_cost_ratio(self):
        self.run_for("engine", "defect0", 1)["microdollars"] = None
        self.assertIsNone(self.score()["engine_cost_per_defect_matches_or_beats_reader"])
        self.run_for("engine", "defect0", 1)["microdollars"] = 100
        for run in self.study["runs"]:
            if run["arm"] == "reader" and run["case"].startswith("defect"):
                run["verdict"] = "none"
        self.assertIsNone(self.score()["arms"]["reader"]["cost_per_confirmed_defect"])
        self.assertIsNone(self.score()["engine_cost_per_defect_matches_or_beats_reader"])

    def test_cost_comparison_uses_integer_cross_multiplication(self):
        self.run_for("engine", "gap0", 1)["microdollars"] = 101
        self.assertFalse(self.score()["engine_cost_per_defect_matches_or_beats_reader"])

    def test_invalid_registration_and_extra_or_duplicate_runs_rejected(self):
        self.manifest["cases"][0]["input_sha256"] = self.manifest["cases"][1]["input_sha256"]
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))
        self.study, self.manifest, self.pin = fixture()
        self.study["runs"].append(copy.deepcopy(self.study["runs"][0]))
        with self.assertRaises(scorer.Invalid):
            self.score()
        self.study, self.manifest, self.pin = fixture()
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, "0" * 64)

    def test_false_attestations_hold_and_non_synthetic_fails(self):
        self.study["blind_independent_judgment"] = False
        self.assertEqual(self.score()["decision"], "inconclusive")
        self.study["synthetic"] = False
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_invalid_types_and_unadjudicated_evidence_rejected(self):
        for key, value in (
            ("status", []),
            ("verdict", {}),
            ("repeat", True),
            ("microdollars", True),
        ):
            with self.subTest(key=key):
                study, manifest, pin = fixture()
                study["runs"][0][key] = value
                with self.assertRaises(scorer.Invalid):
                    scorer.score(study, manifest, pin)
        self.study["runs"][0]["status"] = "sources_cut_off"
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_gap_requires_explicit_matching_seeded_requirement(self):
        for repeat in (1, 2, 3):
            run = self.run_for("engine", "gap0", repeat)
            run.update(verdict="confirmed", finding_id="unrelated-bug", gap_identified=None)
        result = self.score()
        self.assertEqual(result["arms"]["engine"]["gap_identifications"], 0)
        self.assertFalse(result["gap_requirement_met"])
        self.run_for("engine", "gap0", 1)["gap_identified"] = "wrong-requirement"
        self.run_for("engine", "gap0", 2)["gap_identified"] = "expected-gap0"
        self.assertFalse(self.score()["gap_requirement_met"])
        self.run_for("engine", "gap0", 1)["gap_identified"] = "expected-gap0"
        self.assertTrue(self.score()["gap_requirement_met"])

    def test_defect_confirmation_must_match_registered_seeded_cause(self):
        for repeat in (1, 2):
            self.run_for("engine", "defect0", repeat)["finding_id"] = "unrelated-bug"
        self.assertEqual(self.score()["arms"]["engine"]["reliable_defects"], 7)
        self.run_for("engine", "defect0", 2)["finding_id"] = "expected-defect0"
        self.assertEqual(self.score()["arms"]["engine"]["reliable_defects"], 8)

    def test_comparisons_are_unknown_when_methods_or_judgments_are_not_established(self):
        for flag in ("methods_valid", "blind_independent_judgment"):
            with self.subTest(flag=flag):
                study, manifest, pin = fixture()
                study[flag] = False
                result = scorer.score(study, manifest, pin)
                self.assertIsNone(result["gap_requirement_met"])
                self.assertIsNone(result["engine_cost_per_defect_matches_or_beats_reader"])
                self.assertIsNone(result["arms"]["engine"]["cost_per_confirmed_defect"])
        self.run_for("engine", "gap0", 1).update(status="unresolved", gap_identified=None)
        result = self.score()
        self.assertIsNone(result["gap_requirement_met"])
        self.assertIsNone(result["engine_cost_per_defect_matches_or_beats_reader"])
        self.study, self.manifest, self.pin = fixture()
        self.run_for("reader", "defect0", 1).update(status="unresolved", verdict="none")
        result = self.score()
        self.assertIsNone(result["engine_cost_per_defect_matches_or_beats_reader"])
        self.assertTrue(result["gap_requirement_met"])
        self.study, self.manifest, self.pin = fixture()
        self.study["runs"] = [
            r
            for r in self.study["runs"]
            if not (r["arm"] == "engine" and r["case"] == "gap0" and r["repeat"] == 1)
        ]
        self.assertIsNone(self.score()["gap_requirement_met"])

    def test_seed_and_finding_identifiers_are_required_and_unambiguous(self):
        self.manifest["cases"][0]["expected_id"] = self.manifest["cases"][1]["expected_id"]
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))
        self.study, self.manifest, self.pin = fixture()
        self.run_for("engine", "defect0", 1)["finding_id"] = None
        with self.assertRaises(scorer.Invalid):
            self.score()
        self.study, self.manifest, self.pin = fixture()
        self.run_for("engine", "healthy0", 1)["gap_identified"] = "expected-gap0"
        with self.assertRaises(scorer.Invalid):
            self.score()

    def test_duplicate_json_keys_refused(self):
        with self.assertRaises(scorer.Invalid):
            scorer.no_duplicates([("case", "a"), ("case", "b")])


def go_fixture():
    study, manifest, _ = fixture()
    manifest["format"] = "hypertrial-go-registration/1"
    manifest["cases"] = [case for case in manifest["cases"] if case["kind"] != "gap"]
    for i, case in enumerate(manifest["cases"]):
        case["project"] = "scheduler" if i % 2 == 0 else "table-store"
    study["format"] = "hypertrial-go-synthetic/2"
    study["runs"] = [run for run in study["runs"] if run["case"] != "gap0"]
    for run in study["runs"]:
        del run["gap_identified"]
    study["registration_sha256"] = scorer.registration_hash(manifest)
    return study, manifest, scorer.registration_hash(manifest)


class GoScoringTests(unittest.TestCase):
    def setUp(self):
        self.study, self.manifest, self.pin = go_fixture()

    def score(self):
        return scorer.score(self.study, self.manifest, self.pin)

    def test_complete_comparison_is_separately_tagged(self):
        result = self.score()
        self.assertEqual(result["format"], "hypertrial-go-synthetic-result/2")
        self.assertEqual(result["decision"], "pass")
        self.assertEqual(result["required_runs"], 99)
        self.assertEqual(result["arms"]["engine"]["reliable_defects"], 8)
        self.assertEqual(result["arms"]["engine"]["clean_healthy_runs"], 9)
        self.assertNotIn("gap_requirement_met", result)
        self.assertNotIn("gap_denominator", result["arms"]["engine"])

    def test_six_of_eight_and_at_least_as_many_as_reader(self):
        for run in self.study["runs"]:
            if run["case"] in {"defect6", "defect7"} and run["repeat"] in (2, 3):
                run["verdict"] = "none"
        self.assertEqual(self.score()["decision"], "pass")
        for run in self.study["runs"]:
            if run["arm"] == "engine" and run["case"] == "defect5" and run["repeat"] in (2, 3):
                run["verdict"] = "none"
        self.assertEqual(self.score()["decision"], "fail")

    def test_healthy_source_cutoff_has_no_clean_credit(self):
        for run in self.study["runs"]:
            if (
                run["arm"] == "engine"
                and run["case"] in {"healthy0", "healthy1"}
                and run["repeat"] == 1
            ):
                run["status"] = "sources_cut_off"
        result = self.score()
        self.assertEqual(result["decision"], "fail")
        self.assertEqual(result["arms"]["engine"]["clean_healthy_runs"], 7)
        self.assertEqual(result["arms"]["engine"]["healthy_denominator"], 9)

    def test_project_coverage_and_no_gap_or_reserve(self):
        for case in self.manifest["cases"]:
            case["project"] = "scheduler"
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))
        self.study, self.manifest, self.pin = go_fixture()
        self.manifest["cases"][0]["project"] = "reserve"
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))
        self.study, self.manifest, self.pin = go_fixture()
        self.manifest["cases"].append(
            {
                "id": "gap",
                "kind": "gap",
                "input_sha256": "f" * 64,
                "expected_id": "gap",
                "project": "scheduler",
            }
        )
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, scorer.registration_hash(self.manifest))

    def test_go_requires_own_registration_and_exact_run_shape(self):
        self.study["format"] = "hypertrial-gate2a-synthetic/2"
        with self.assertRaises(scorer.Invalid):
            self.score()
        self.study, self.manifest, self.pin = go_fixture()
        self.study["runs"][0]["gap_identified"] = None
        with self.assertRaises(scorer.Invalid):
            self.score()
        self.study, self.manifest, self.pin = go_fixture()
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.study, self.manifest, "0" * 64)

    def test_unresolved_and_missing_runs_remain_inconclusive(self):
        self.study["runs"][0].update(status="unresolved", verdict="none")
        self.assertEqual(self.score()["decision"], "inconclusive")
        self.study["runs"].pop()
        self.assertEqual(self.score()["missing_runs"], 1)


class RegistrationBindingTests(unittest.TestCase):
    def test_substituted_manifest_is_rejected_for_both_protocols(self):
        for make_fixture in (fixture, go_fixture):
            with self.subTest(protocol=make_fixture.__name__):
                study, manifest, pin = make_fixture()
                self.assertEqual(scorer.score(study, manifest, pin)["decision"], "pass")
                manifest["cases"][0]["input_sha256"] = "f" * 64
                new_pin = scorer.registration_hash(manifest)
                with self.assertRaisesRegex(scorer.Invalid, "study registration digest mismatch"):
                    scorer.score(study, manifest, new_pin)
                study["registration_sha256"] = new_pin
                self.assertEqual(scorer.score(study, manifest, new_pin)["decision"], "pass")

    def test_missing_and_malformed_study_registration_are_invalid(self):
        for make_fixture in (fixture, go_fixture):
            study, manifest, pin = make_fixture()
            del study["registration_sha256"]
            with self.assertRaises(scorer.Invalid):
                scorer.score(study, manifest, pin)
            study["registration_sha256"] = "bad"
            with self.assertRaises(scorer.Invalid):
                scorer.score(study, manifest, pin)


class CommandTests(unittest.TestCase):
    def test_command_reports_pass_and_rejects_duplicate_fields(self):
        study, manifest, pin = fixture()
        program = pathlib.Path(__file__).with_name("score.py")
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            study_path = root / "study.json"
            registration_path = root / "registration.json"
            study_path.write_text(json.dumps(study), encoding="utf-8")
            registration_path.write_text(json.dumps(manifest), encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(program), str(study_path), str(registration_path), pin],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout)["decision"], "pass")
            study_path.write_text('{"synthetic":true,"synthetic":true}', encoding="utf-8")
            rejected = subprocess.run(
                [sys.executable, str(program), str(study_path), str(registration_path), pin],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(rejected.returncode, 2)
            self.assertIn("duplicate JSON key", json.loads(rejected.stderr)["error"])
            self.assertEqual(rejected.stdout, "")


if __name__ == "__main__":
    unittest.main()
