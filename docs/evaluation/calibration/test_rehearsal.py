"""Offline synthetic calibration rehearsal tests."""

import copy
import unittest

import rehearsal
from test_score import fixture, manifest_and_pin


class RehearsalTests(unittest.TestCase):
    def setUp(self):
        self.manifest, self.pin = manifest_and_pin()
        self.budget = {
            "format": "synthetic-calibration-budget/1",
            "synthetic": True,
            "microdollars": 125000,
            "owner_seconds": 30,
        }
        self.items = {
            "format": "synthetic-calibration-findings/1",
            "synthetic": True,
            "findings": [
                {"id": "f1", "text": "invented first finding"},
                {"id": "f2", "text": "invented second finding"},
            ],
        }
        self.sheet = rehearsal.blind(self.items, "invented-salt")
        self.ids = [row["id"] for row in self.sheet["findings"]]

    def make_marks(self, who, sheet, values):
        return {
            "format": "synthetic-calibration-marks/1",
            "synthetic": True,
            "marker": who,
            "sheet_sha256": rehearsal.digest(sheet),
            "marks": values,
        }

    def pair(self):
        a = self.make_marks("one", self.sheet, {self.ids[0]: True, self.ids[1]: False})
        b = self.make_marks("two", self.sheet, {self.ids[0]: False, self.ids[1]: False})
        return a, b

    def test_plan_pairs_equal_caps_and_chronological_sessions(self):
        result = rehearsal.plan(self.manifest, self.pin, self.budget)
        self.assertEqual(len(result["runs"]), 8)
        for baseline, hypertrial in zip(result["runs"][::2], result["runs"][1::2], strict=True):
            self.assertEqual(baseline["history"], hypertrial["history"])
            self.assertEqual(baseline["repeat"], hypertrial["repeat"])
            self.assertEqual(baseline["sessions"], hypertrial["sessions"])
            self.assertEqual(len(baseline["sessions"]), 11)
            self.assertEqual(
                [s["change"] for s in baseline["sessions"]], [0, 1, 2, 3, 3, 4, 4, 5, 5, 6, 6]
            )
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.plan(self.manifest, "0" * 64, self.budget)
        self.budget["microdollars"] = True
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.plan(self.manifest, self.pin, self.budget)

    def test_accounting_includes_all_sessions_and_rejects_duplicate_charges(self):
        schedule = rehearsal.plan(self.manifest, self.pin, self.budget)
        rows = [
            {
                "history": run["history"],
                "workflow": run["workflow"],
                "repeat": run["repeat"],
                "index": i,
                "microdollars": 10,
                "owner_seconds": 2,
                "complete": True,
            }
            for run in schedule["runs"]
            for i, _ in enumerate(run["sessions"])
        ]
        ledger = {
            "format": "synthetic-calibration-ledger/1",
            "synthetic": True,
            "schedule_sha256": rehearsal.digest(schedule),
            "sessions": rows,
        }
        result = rehearsal.accounting(
            schedule, rehearsal.digest(schedule), self.manifest, self.pin, self.budget, ledger
        )
        self.assertTrue(result["complete_within_caps"])
        self.assertEqual(result["totals"]["baseline"]["microdollars"], 440)
        rows[0]["microdollars"] = 125001
        self.assertEqual(
            len(
                rehearsal.accounting(
                    schedule,
                    rehearsal.digest(schedule),
                    self.manifest,
                    self.pin,
                    self.budget,
                    ledger,
                )["exceeded"]
            ),
            1,
        )
        rows[0]["complete"] = False
        rows.pop()
        result = rehearsal.accounting(
            schedule, rehearsal.digest(schedule), self.manifest, self.pin, self.budget, ledger
        )
        self.assertEqual((result["missing_sessions"], result["incomplete_sessions"]), (1, 1))
        rows.append(copy.deepcopy(rows[0]))
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.accounting(
                schedule, rehearsal.digest(schedule), self.manifest, self.pin, self.budget, ledger
            )

    def test_rejects_invalid_plans_and_manifests(self):
        schedule = rehearsal.plan(self.manifest, self.pin, self.budget)
        ledger = {
            "format": "synthetic-calibration-ledger/1",
            "synthetic": True,
            "schedule_sha256": rehearsal.digest(schedule),
            "sessions": [],
        }
        for changed in ([], schedule["runs"][:-1]):
            invalid = dict(schedule, runs=changed)
            ledger["schedule_sha256"] = rehearsal.digest(invalid)
            with self.assertRaises(rehearsal.Invalid):
                rehearsal.accounting(
                    invalid, rehearsal.digest(invalid), self.manifest, self.pin, self.budget, ledger
                )
        for mutation in (
            lambda m: m["histories"][0]["questions"][0].pop("text_sha256"),
            lambda m: m["histories"][0]["questions"][1].update(
                id=m["histories"][0]["questions"][0]["id"]
            ),
            lambda m: [r.update(sound=False) for r in m["histories"][0]["revisions"]],
        ):
            manifest = copy.deepcopy(self.manifest)
            mutation(manifest)
            with self.assertRaises(
                (rehearsal.Invalid, rehearsal.score.Invalid, rehearsal.score.Incomplete)
            ):
                rehearsal.plan(manifest, rehearsal.digest(manifest), self.budget)

    def test_planner_requires_two_causes_present_on_change_revisions(self):
        for kind in ("zero", "one", "three", "base_only"):
            manifest = copy.deepcopy(self.manifest)
            revisions = manifest["histories"][0]["revisions"]
            if kind == "zero":
                for rev in revisions:
                    rev["present_causes"] = []
            elif kind == "one":
                revisions[4]["present_causes"] = []
            elif kind == "three":
                revisions[4]["present_causes"].append("first-bug3")
            else:
                revisions[0]["sound"] = False
                revisions[0]["present_causes"] = ["first-base-only"]
            with self.subTest(kind=kind), self.assertRaises(rehearsal.score.Invalid):
                rehearsal.plan(manifest, rehearsal.digest(manifest), self.budget)

    def test_base_can_include_a_cause_also_present_on_a_change(self):
        manifest = copy.deepcopy(self.manifest)
        base = manifest["histories"][0]["revisions"][0]
        base["sound"] = False
        base["present_causes"] = ["first-bug1"]
        self.assertEqual(
            len(rehearsal.plan(manifest, rehearsal.digest(manifest), self.budget)["runs"]), 8
        )

    def test_duplicate_json_keys_rejected(self):
        import json

        with self.assertRaises(rehearsal.Invalid):
            json.loads('{"marks":{"id":true,"id":false}}', object_pairs_hook=rehearsal.strict_pairs)
        with self.assertRaises(rehearsal.score.Invalid):
            json.loads('{"x":1,"x":2}', object_pairs_hook=rehearsal.score.strict_pairs)

    def test_blinding_comparison_and_settlement(self):
        self.assertNotIn("f1", str(self.sheet))
        self.assertEqual(self.sheet, rehearsal.blind(self.items, "invented-salt"))
        a, b = self.pair()
        a_pin, b_pin = rehearsal.digest(a), rehearsal.digest(b)
        disputes = rehearsal.compare(self.sheet, a, a_pin, b, b_pin)
        self.assertEqual([x["id"] for x in disputes["findings"]], [self.ids[0]])
        self.assertNotIn("agreed", disputes)
        self.assertNotIn("marks", disputes)
        third = self.make_marks("three", disputes, {self.ids[0]: False})
        settled = rehearsal.settle(self.sheet, a, a_pin, b, b_pin, third, rehearsal.digest(third))
        self.assertEqual(settled["marks"], {self.ids[0]: False, self.ids[1]: False})
        for mutated in (
            dict(third, marker="one"),
            dict(third, marks={}),
            dict(third, sheet_sha256="f" * 64),
        ):
            with self.assertRaises(rehearsal.Invalid):
                rehearsal.settle(self.sheet, a, a_pin, b, b_pin, mutated, rehearsal.digest(mutated))
        b["marks"][self.ids[1]] = True
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.compare(self.sheet, a, a_pin, b, b_pin)

    def test_agreement_requires_no_settler(self):
        a, b = self.pair()
        b["marks"] = a["marks"].copy()
        pins = rehearsal.digest(a), rehearsal.digest(b)
        settled = rehearsal.settle(self.sheet, a, pins[0], b, pins[1], None, None)
        self.assertEqual(settled["marks"], a["marks"])
        self.assertIsNone(settled["third_sha256"])

    def test_receipts_and_report(self):
        receipt = {
            "format": "synthetic-baseline-receipt/1",
            "synthetic": True,
            "input_sha256": "1" * 64,
            "config_sha256": "2" * 64,
            "output_sha256": "3" * 64,
            "complete": True,
        }
        replay = rehearsal.baseline(receipt, copy.deepcopy(receipt))
        self.assertTrue(replay["matching_recorded_bytes"])
        mismatch = copy.deepcopy(receipt)
        mismatch["output_sha256"] = "4" * 64
        self.assertFalse(rehearsal.baseline(receipt, mismatch)["matching_recorded_bytes"])
        a, b = self.pair()
        b["marks"] = a["marks"].copy()
        settled = rehearsal.settle(
            self.sheet, a, rehearsal.digest(a), b, rehearsal.digest(b), None, None
        )
        study = {"format": "synthetic-calibration-study/1", "synthetic": True, "study": fixture()}
        for field in ("sheet_sha256", "first_sha256", "second_sha256", "marks"):
            changed = dict(settled, **{field: None})
            with self.assertRaises(rehearsal.Invalid):
                rehearsal.report(study, self.manifest, self.pin, replay, changed)
        for field in ("first_sha256", "second_sha256"):
            changed = dict(replay, **{field: None})
            with self.assertRaises(rehearsal.Invalid):
                rehearsal.report(study, self.manifest, self.pin, changed, settled)
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.report(study, self.manifest, self.pin, replay, dict(settled, marks={}))
        result = rehearsal.report(study, self.manifest, self.pin, replay, settled)
        self.assertEqual(result["calibration"]["outcome"], "qualifying_signal")
        self.assertEqual(result["owner_release_decision"], "not assessed")
        self.assertIn(
            "marks and replay receipts are not linked to the scorer inputs", result["limitations"]
        )
        study["study"]["runs"].pop()
        self.assertEqual(
            rehearsal.report(study, self.manifest, self.pin, replay, settled)["calibration"][
                "outcome"
            ],
            "inconclusive",
        )
        replay["matching_recorded_bytes"] = False
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.report(study, self.manifest, self.pin, replay, settled)

    def test_malformed_and_extra_fields_rejected(self):
        self.items["synthetic"] = False
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.blind(self.items, "s")
        self.items["synthetic"] = True
        self.items["findings"][0]["workflow"] = "baseline"
        with self.assertRaises(rehearsal.Invalid):
            rehearsal.blind(self.items, "s")


if __name__ == "__main__":
    unittest.main()
