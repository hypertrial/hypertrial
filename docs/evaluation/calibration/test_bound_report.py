"""Synthetic provenance controls for the offline bound report."""

import base64
import copy
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import bound_report
import rehearsal
import score
from test_score import fixture, manifest_and_pin


def enc(value):
    return base64.b64encode(value).decode("ascii")


def sample(persistent_cause=False):
    manifest, pin = manifest_and_pin()
    study = fixture()
    if persistent_cause:
        manifest["histories"][0]["revisions"][4]["present_causes"] = [
            "first-bug1",
            "first-bug2",
        ]
        pin = rehearsal.digest(manifest)
        for run in study["runs"]:
            if run["history"] != "first":
                continue
            run["reviews"][1]["detections"] = (
                ["first-bug1"] if run["workflow"] == "hypertrial" and run["repeat"] == 1 else []
            )
            run["reviews"][3]["detections"] = (
                ["first-bug1"] if run["workflow"] == "hypertrial" and run["repeat"] == 1 else []
            )
            if run["workflow"] == "hypertrial":
                run["answers"][2]["correct"] = False
    budget = {
        "format": "synthetic-calibration-budget/1",
        "synthetic": True,
        "microdollars": 100,
        "owner_seconds": 10,
    }
    schedule = rehearsal.plan(manifest, pin, budget)
    runs = {(r["history"], r["workflow"], r["repeat"]): r for r in study["runs"]}
    session_ids = []
    for run in schedule["runs"]:
        actual = runs[(run["history"], run["workflow"], run["repeat"])]
        for planned in run["sessions"]:
            kind, change = planned["kind"], planned["change"]
            session = (
                actual["base"]
                if kind == "base"
                else actual["reviews"][change - 1]
                if kind == "review"
                else actual["answers"][change - 3]
            )
            session_ids.append(session["id"])
    questions = [
        {
            "history": h["id"],
            "question": q["id"],
            "text": enc((q["id"] + " text").encode()),
            "rubric": enc((q["id"] + " rubric").encode()),
        }
        for h in manifest["histories"]
        for q in h["questions"]
    ]
    submissions, ledger = [], []
    for run in study["runs"]:
        for session in [run["base"], *run["reviews"], *run["answers"]]:
            sid = session["id"]
            raw = {
                "input": b"invented input",
                "config": b"invented config",
                "output": b"invented response",
            }
            receipt = {
                "format": "synthetic-baseline-receipt/1",
                "synthetic": True,
                "complete": True,
                **{k + "_sha256": hashlib.sha256(v).hexdigest() for k, v in raw.items()},
            }
            receipt = {
                "session": sid,
                "schedule_sha256": rehearsal.digest(schedule),
                "receipt": receipt,
            }
            submissions.append(
                {
                    "session": sid,
                    **{k: enc(v) for k, v in raw.items()},
                    "baseline_receipts": [receipt, copy.deepcopy(receipt)]
                    if run["workflow"] == "baseline"
                    else [],
                }
            )
            ledger.append(
                {
                    "session": sid,
                    "attempts": [
                        {
                            "id": sid + "-attempt",
                            "microdollars": 0,
                            "owner_seconds": 0,
                            "complete": True,
                        }
                    ],
                }
            )
    bundle = {
        "format": "synthetic-bound-calibration/2",
        "synthetic": True,
        "manifest": manifest,
        "budget": budget,
        "schedule": schedule,
        "assignments": rehearsal.assign(schedule, manifest, pin, budget, session_ids),
        "study": study,
        "questions": questions,
        "submissions": submissions,
        "ledger": {
            "format": "synthetic-attempt-ledger/1",
            "synthetic": True,
            "schedule_sha256": rehearsal.digest(schedule),
            "sessions": ledger,
        },
        "salt": "ab" * 32,
        "first": None,
        "second": None,
        "third": None,
    }
    blinded = bound_report.sheet(bundle, pin)
    marks = {item["id"]: True for item in blinded["findings"]}
    bundle["first"] = {
        "format": "synthetic-calibration-marks/1",
        "synthetic": True,
        "marker": "one",
        "sheet_sha256": rehearsal.digest(blinded),
        "marks": marks,
    }
    bundle["second"] = {
        "format": "synthetic-calibration-marks/1",
        "synthetic": True,
        "marker": "two",
        "sheet_sha256": rehearsal.digest(blinded),
        "marks": marks.copy(),
    }
    return bundle, pin


class BoundReportTests(unittest.TestCase):
    def setUp(self):
        self.bundle, self.pin = sample()

    def check(self, bundle=None):
        value = self.bundle if bundle is None else bundle
        return bound_report.report(value, rehearsal.digest(value), self.pin)

    def test_complete_result_binds_all_evidence(self):
        result = self.check()
        self.assertEqual(result["calibration"]["outcome"], "qualifying_signal")
        self.assertEqual(result["study_sha256"], rehearsal.digest(self.bundle["study"]))
        self.assertEqual(result["ledger_sha256"], rehearsal.digest(self.bundle["ledger"]))
        self.assertEqual(result["assignments_sha256"], rehearsal.digest(self.bundle["assignments"]))
        self.assertEqual(len(bound_report.sheet(self.bundle, self.pin)["findings"]), 88)
        self.assertIn("independence", result["limitations"][1])
        sheet = bound_report.sheet(self.bundle, self.pin)
        self.assertNotIn("first-hypertrial", json.dumps(sheet))
        self.assertNotIn("workflow", json.dumps(sheet))
        self.assertNotIn("repeat", json.dumps(sheet))

    def test_assignment_requires_one_unique_id_per_plan_slot(self):
        schedule = self.bundle["schedule"]
        ids = [slot["session"] for slot in self.bundle["assignments"]["slots"]]
        for changed in (ids[:-1], [ids[0], ids[0], *ids[2:]]):
            with self.subTest(count=len(changed)), self.assertRaises(rehearsal.Invalid):
                rehearsal.assign(
                    schedule, self.bundle["manifest"], self.pin, self.bundle["budget"], changed
                )

    def test_assignment_command_prepares_the_private_schedule_before_results(self):
        ids = [slot["session"] for slot in self.bundle["assignments"]["slots"]]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, value in (
                ("schedule", self.bundle["schedule"]),
                ("manifest", self.bundle["manifest"]),
                ("budget", self.bundle["budget"]),
                ("ids", ids),
            ):
                (root / name).write_text(json.dumps(value), encoding="utf-8")
            run = subprocess.run(
                [
                    sys.executable,
                    str(Path(rehearsal.__file__).resolve()),
                    "assign",
                    str(root / "schedule"),
                    str(root / "manifest"),
                    self.pin,
                    str(root / "budget"),
                    str(root / "ids"),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(json.loads(run.stdout), self.bundle["assignments"])

    def test_command_uses_external_pins_and_rejects_duplicate_keys(self):
        script = Path(bound_report.__file__).resolve()
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "bundle.json"
            path.write_text(json.dumps(self.bundle), encoding="utf-8")
            run = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "report",
                    str(path),
                    self.pin,
                    rehearsal.digest(self.bundle),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(json.loads(run.stdout)["calibration"]["outcome"], "qualifying_signal")
            path.write_text('{"format":"a","format":"b"}', encoding="utf-8")
            run = subprocess.run(
                [sys.executable, str(script), "sheet", str(path), self.pin],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run.returncode, 2)
            self.assertIn("duplicate JSON key", run.stderr)

    def test_question_bytes_are_verified_against_independent_manifest(self):
        for field in ("text", "rubric"):
            bad = copy.deepcopy(self.bundle)
            bad["questions"][0][field] = enc(b"altered")
            with self.subTest(field=field), self.assertRaises(rehearsal.Invalid):
                self.check(bad)
        bad = copy.deepcopy(self.bundle)
        bad["questions"].pop()
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)

    def test_attempts_include_retries_and_reject_missing_or_underreported_charges(self):
        row = self.bundle["ledger"]["sessions"][0]
        row["attempts"].insert(
            0, {"id": "prior-retry", "microdollars": 7, "owner_seconds": 1, "complete": False}
        )
        with self.assertRaises(rehearsal.Invalid):
            self.check()
        target = self.bundle["study"]["runs"][0]["base"]
        target["microdollars"], target["owner_seconds"] = 7, 1
        self.assertEqual(self.check()["calibration"]["outcome"], "qualifying_signal")
        self.bundle["ledger"]["sessions"].pop()
        with self.assertRaises(rehearsal.Invalid):
            self.check()

    def test_session_cap_produces_inconclusive(self):
        self.bundle["ledger"]["sessions"][0]["attempts"][0]["microdollars"] = 101
        self.bundle["study"]["runs"][0]["base"]["microdollars"] = 101
        result = self.check()
        self.assertEqual(result["calibration"]["outcome"], "inconclusive")
        self.assertEqual(result["exceeded"][0]["field"], "microdollars")

    def test_swapped_receipt_and_output_are_rejected(self):
        bad = copy.deepcopy(self.bundle)
        row = next(x for x in bad["submissions"] if x["baseline_receipts"])
        row["baseline_receipts"][1]["receipt"]["output_sha256"] = "a" * 64
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)
        bad = copy.deepcopy(self.bundle)
        rows = [x for x in bad["submissions"] if x["baseline_receipts"]]
        rows[0]["baseline_receipts"] = copy.deepcopy(rows[1]["baseline_receipts"])
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)
        bad = copy.deepcopy(self.bundle)
        next(x for x in bad["submissions"] if x["baseline_receipts"])["output"] = enc(b"changed")
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)

    def test_substituted_scoring_judgments_require_new_blind_sheet(self):
        bad = copy.deepcopy(self.bundle)
        bad["study"]["runs"][0]["answers"][0]["correct"] = False
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)
        bad = copy.deepcopy(self.bundle)
        bad["submissions"][-1]["output"] = enc(b"a different invented response")
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)

    def test_swapping_persistent_cause_between_repeats_rejects_re_pinned_bundle(self):
        bundle, pin = sample(persistent_cause=True)
        original_sheet = bound_report.sheet(bundle, pin)
        self.assertEqual(
            bound_report.report(bundle, rehearsal.digest(bundle), pin)["calibration"]["outcome"],
            "no_advantage",
        )
        runs = [
            r
            for r in bundle["study"]["runs"]
            if r["history"] == "first" and r["workflow"] == "hypertrial"
        ]
        runs[0]["reviews"][3], runs[1]["reviews"][3] = (
            runs[1]["reviews"][3],
            runs[0]["reviews"][3],
        )
        self.assertEqual(
            score.score(bundle["study"], bundle["manifest"], pin)["outcome"], "qualifying_signal"
        )
        with self.assertRaisesRegex(rehearsal.Invalid, "assigned schedule slot"):
            bound_report.report(bundle, rehearsal.digest(bundle), pin)

        # Replacing the assignment as well still cannot reuse the old marks.
        slots = bundle["assignments"]["slots"]
        pair = [
            slot
            for slot in slots
            if slot["history"] == "first"
            and slot["workflow"] == "hypertrial"
            and slot["kind"] == "review"
            and slot["change"] == 4
        ]
        pair[0]["session"], pair[1]["session"] = pair[1]["session"], pair[0]["session"]
        self.assertNotEqual(bound_report.sheet(bundle, pin), original_sheet)
        with self.assertRaisesRegex(rehearsal.Invalid, "different sheet"):
            bound_report.report(bundle, rehearsal.digest(bundle), pin)

    def test_schedule_rejects_equal_numeric_values_with_different_types(self):
        for value in (1.0, True):
            with self.subTest(value=value):
                bad = copy.deepcopy(self.bundle)
                bad["schedule"]["runs"][0]["repeat"] = value
                with self.assertRaisesRegex(rehearsal.Invalid, "schedule differs"):
                    self.check(bad)
                bad = copy.deepcopy(self.bundle)
                bad["study"]["runs"][0]["repeat"] = value
                with self.assertRaises(score.Invalid):
                    self.check(bad)

    def test_external_pin_and_cross_study_settlement(self):
        original = rehearsal.digest(self.bundle)
        self.bundle["salt"] = "cd" * 32
        with self.assertRaises(rehearsal.Invalid):
            bound_report.report(self.bundle, original, self.pin)
        with self.assertRaises(rehearsal.Invalid):
            self.check()
        with self.assertRaises(score.Invalid):
            bound_report.report(self.bundle, rehearsal.digest(self.bundle), "0" * 64)

    def test_disagreement_requires_distinct_settler_and_negative_mark_is_inconclusive(self):
        selected = next(iter(self.bundle["second"]["marks"]))
        self.bundle["second"]["marks"][selected] = False
        with self.assertRaises(rehearsal.Invalid):
            self.check()
        sheet = bound_report.sheet(self.bundle, self.pin)
        first, second = self.bundle["first"], self.bundle["second"]
        dispute = rehearsal.compare(
            sheet, first, rehearsal.digest(first), second, rehearsal.digest(second)
        )
        self.bundle["third"] = {
            "format": "synthetic-calibration-marks/1",
            "synthetic": True,
            "marker": "three",
            "sheet_sha256": rehearsal.digest(dispute),
            "marks": {selected: False},
        }
        self.assertEqual(self.check()["calibration"]["outcome"], "inconclusive")
        self.bundle["third"]["marker"] = "one"
        with self.assertRaises(rehearsal.Invalid):
            self.check()

    def test_invalid_and_unregistered_data_never_score(self):
        bad = copy.deepcopy(self.bundle)
        bad["synthetic"] = False
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)
        bad = copy.deepcopy(self.bundle)
        bad["ledger"]["sessions"][1]["attempts"][0]["id"] = bad["ledger"]["sessions"][0][
            "attempts"
        ][0]["id"]
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)
        bad = copy.deepcopy(self.bundle)
        bad["submissions"].pop()
        with self.assertRaises(rehearsal.Invalid):
            self.check(bad)


if __name__ == "__main__":
    unittest.main()
