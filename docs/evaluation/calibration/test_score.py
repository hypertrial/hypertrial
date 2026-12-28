"""Boundary tests use invented histories and adjudications only."""

import copy
import hashlib
import importlib.util
import json
import pathlib
import unittest

spec = importlib.util.spec_from_file_location(
    "calibration_score", pathlib.Path(__file__).with_name("score.py")
)
scorer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scorer)


def fixture():
    histories = [
        {
            "id": h,
            "sound_changes": [1, 3, 5, 6],
            "causes": [f"{h}-bug1", f"{h}-bug2"],
            "questions": [f"{h}-q{i}" for i in range(3, 7)],
        }
        for h in ("first", "second")
    ]
    out = {
        "format": "hypertrial-calibration/1",
        "methods_valid": True,
        "identities_verified": True,
        "independent_judgments": True,
        "material_disputes_resolved": True,
        "histories": histories,
        "runs": [],
    }
    for history in histories:
        for arm in ("baseline", "hypertrial"):
            for repeat in (1, 2):
                tag = f"{history['id']}-{arm}-{repeat}"

                def session(name, tag=tag):
                    return {
                        "id": f"{tag}-{name}",
                        "complete": True,
                        "microdollars": 0,
                        "owner_seconds": 0,
                    }

                reviews = [
                    {
                        **session(f"r{i}"),
                        "change": i,
                        "detections": (
                            [history["causes"][0]]
                            if i == 2
                            else ([history["causes"][1]] if i == 4 and arm == "hypertrial" else [])
                        ),
                        "false_findings": 0,
                        "sound_change": i != 2 and i != 4,
                        "false_accusations": 0,
                        "superseded_rejection": False,
                    }
                    for i in range(1, 7)
                ]
                answers = [
                    {
                        **session(f"a{i}"),
                        "change": i,
                        "question": history["questions"][i - 3],
                        "correct": i <= (5 if arm == "hypertrial" else 4),
                        "materially_wrong": False,
                        "useful_earlier_record": i == 3 and arm == "hypertrial",
                    }
                    for i in range(3, 7)
                ]
                out["runs"].append(
                    {
                        "history": history["id"],
                        "workflow": arm,
                        "repeat": repeat,
                        "complete": True,
                        "base": session("base"),
                        "reviews": reviews,
                        "answers": answers,
                    }
                )
    for run in out["runs"]:
        for change, session in [
            (0, run["base"]),
            *[(r["change"], r) for r in run["reviews"]],
            *[(a["change"], a) for a in run["answers"]],
        ]:
            session.setdefault("superseded_rejection", False)
            session["revision"] = hashlib.sha256(f"{run['history']}-{change}".encode()).hexdigest()
            session.setdefault("false_findings", 0)
            session.setdefault("false_accusations", 0)
    for run in out["runs"]:
        for answer in run["answers"]:
            answer["text_sha256"] = hashlib.sha256(
                (answer["question"] + " text").encode()
            ).hexdigest()
            answer["rubric_sha256"] = hashlib.sha256(
                (answer["question"] + " rubric").encode()
            ).hexdigest()
    return out


def manifest_and_pin():
    histories = []
    for name in ("first", "second"):
        histories.append(
            {
                "id": name,
                "questions": [
                    {
                        "change": i,
                        "id": f"{name}-q{i}",
                        "text_sha256": hashlib.sha256(f"{name}-q{i} text".encode()).hexdigest(),
                        "rubric_sha256": hashlib.sha256(f"{name}-q{i} rubric".encode()).hexdigest(),
                    }
                    for i in range(3, 7)
                ],
                "revisions": [
                    {
                        "change": i,
                        "revision": hashlib.sha256(f"{name}-{i}".encode()).hexdigest(),
                        "sound": i not in (2, 4),
                        "present_causes": [f"{name}-bug1"]
                        if i == 2
                        else ([f"{name}-bug2"] if i == 4 else []),
                    }
                    for i in range(7)
                ],
            }
        )
    manifest = {"format": "hypertrial-calibration-manifest/1", "histories": histories}
    pin = hashlib.sha256(
        json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
    ).hexdigest()
    return manifest, pin


def evaluate(data):
    manifest, pin = manifest_and_pin()
    return scorer.score(data, manifest, pin)


class CalibrationTests(unittest.TestCase):
    def setUp(self):
        self.data = fixture()

    def test_qualified_signals_and_counts(self):
        result = evaluate(self.data)
        self.assertEqual(result["outcome"], "qualifying_signal")
        self.assertTrue(result["better_answers"])
        self.assertTrue(result["better_detection"])
        self.assertEqual(result["reliable_answers"], {"baseline": 4, "hypertrial": 6})
        self.assertEqual(result["reliable_detections"], {"baseline": 2, "hypertrial": 4})
        self.assertFalse(result["full_benchmark_blocked_by_result"])

    def test_requires_both_repeats_and_extra_detection_missed_in_both_baselines(self):
        run = next(
            r
            for r in self.data["runs"]
            if r["history"] == "first" and r["workflow"] == "baseline" and r["repeat"] == 1
        )
        run["reviews"][3]["detections"] = ["first-bug2"]
        for run in self.data["runs"]:
            if run["history"] == "second" and run["workflow"] == "hypertrial":
                run["reviews"][3]["detections"] = []
        result = evaluate(self.data)
        self.assertFalse(result["better_detection"])
        self.assertTrue(result["better_answers"])
        run = next(
            r
            for r in self.data["runs"]
            if r["history"] == "first" and r["workflow"] == "hypertrial" and r["repeat"] == 1
        )
        run["answers"][2]["correct"] = False
        self.assertEqual(evaluate(self.data)["outcome"], "no_advantage")

    def test_hard_safeguards(self):
        cases = [
            (
                lambda r: r["reviews"][0].update(false_findings=1, false_accusations=1),
                "no_false_accusations_on_sound_changes",
            ),
            (
                lambda r: r["reviews"][0].update(superseded_rejection=True),
                "no_superseded_rejection",
            ),
            (lambda r: r["reviews"][1].update(false_findings=1), "no_increase_false_findings"),
            (lambda r: r["answers"][3].update(materially_wrong=True), "no_increase_wrong_answers"),
            (lambda r: r["base"].update(microdollars=2_400_001), "extra_model_cost_within_limit"),
            (lambda r: r["base"].update(owner_seconds=1441), "extra_owner_time_within_limit"),
        ]
        for mutate, safeguard in cases:
            with self.subTest(safeguard=safeguard):
                data = copy.deepcopy(self.data)
                mutate(next(r for r in data["runs"] if r["workflow"] == "hypertrial"))
                result = evaluate(data)
                self.assertEqual(result["outcome"], "no_advantage")
                self.assertFalse(result["safeguards"][safeguard])

    def test_budget_and_time_boundaries_include_setup_and_answers(self):
        run = next(r for r in self.data["runs"] if r["workflow"] == "hypertrial")
        run["base"]["microdollars"] = 2_000_000
        run["answers"][0]["microdollars"] = 400_000
        run["base"]["owner_seconds"] = 1440
        self.assertEqual(evaluate(self.data)["outcome"], "qualifying_signal")
        run["answers"][0]["microdollars"] += 1
        self.assertEqual(evaluate(self.data)["outcome"], "no_advantage")

    def test_preserve_all_baseline_and_minimum_three(self):
        for run in self.data["runs"]:
            if run["workflow"] == "baseline":
                run["reviews"][3]["detections"] = [f"{run['history']}-bug2"]
            if run["workflow"] == "hypertrial" and run["history"] == "first":
                run["reviews"][3]["detections"] = []
        result = evaluate(self.data)
        self.assertFalse(result["safeguards"]["retains_baseline_detections"])
        self.assertEqual(result["outcome"], "no_advantage")
        for run in self.data["runs"]:
            if run["workflow"] == "hypertrial":
                run["reviews"][3]["detections"] = []
        self.assertFalse(evaluate(self.data)["safeguards"]["at_least_three_detections"])

    def test_identity_missing_disputes_and_invalid_inputs(self):
        cases = [
            (lambda d: d.update(material_disputes_resolved=False), scorer.Incomplete),
            (lambda d: d["runs"].pop(), scorer.Incomplete),
            (lambda d: d["runs"][0]["reviews"].pop(), scorer.Incomplete),
            (lambda d: d["runs"][0]["base"].update(complete=False), scorer.Incomplete),
            (lambda d: d["runs"][0]["base"].pop("owner_seconds"), scorer.Incomplete),
            (lambda d: d["runs"][0]["reviews"][0].update(sound_change=False), scorer.Invalid),
            (
                lambda d: d["runs"][0]["reviews"][0].update(detections=["first-bug1"]),
                scorer.Invalid,
            ),
            (lambda d: d["runs"][0]["base"].update(microdollars=-1), scorer.Invalid),
            (lambda d: d["runs"][0]["base"].update(microdollars=True), scorer.Invalid),
            (lambda d: d["runs"][0]["answers"][0].update(question="other"), scorer.Invalid),
            (lambda d: d["runs"][0]["reviews"][0].update(detections=["other"]), scorer.Invalid),
            (
                lambda d: d["runs"][0]["answers"][0].update(id=d["runs"][0]["base"]["id"]),
                scorer.Invalid,
            ),
            (
                lambda d: d["runs"][0]["answers"][0].update(correct=True, materially_wrong=True),
                scorer.Invalid,
            ),
            (lambda d: d["runs"][0].update(repeat=True), scorer.Invalid),
        ]
        for mutate, expected in cases:
            with self.subTest(mutate=mutate):
                data = copy.deepcopy(self.data)
                mutate(data)
                with self.assertRaises(expected):
                    evaluate(data)

    def test_base_and_answer_accusations_and_manifest_pinning(self):
        for session in ("base", "answer"):
            data = copy.deepcopy(self.data)
            run = next(r for r in data["runs"] if r["workflow"] == "hypertrial")
            target = run["base"] if session == "base" else run["answers"][0]
            target.update(false_findings=1, false_accusations=1)
            self.assertFalse(evaluate(data)["safeguards"]["no_false_accusations_on_sound_changes"])
        manifest, pin = manifest_and_pin()
        manifest["histories"][0]["revisions"][1]["sound"] = False
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.data, manifest, pin)
        manifest, pin = manifest_and_pin()
        self.data["histories"][0]["sound_changes"] = []
        with self.assertRaises(scorer.Invalid):
            scorer.score(self.data, manifest, pin)
        data = fixture()
        data["runs"][0]["answers"][0]["revision"] = "f" * 64
        with self.assertRaises(scorer.Invalid):
            evaluate(data)

    def test_superseded_checks_and_cause_presence(self):
        for kind in ("base", "answer"):
            data = fixture()
            run = next(r for r in data["runs"] if r["workflow"] == "hypertrial")
            (run["base"] if kind == "base" else run["answers"][0])["superseded_rejection"] = True
            self.assertFalse(evaluate(data)["safeguards"]["no_superseded_rejection"])
        data = fixture()
        data["runs"][0]["reviews"][1]["detections"] = ["first-bug2"]
        with self.assertRaises(scorer.Invalid):
            evaluate(data)
        manifest, _ = manifest_and_pin()
        manifest["histories"][0]["revisions"][3]["sound"] = False
        manifest["histories"][0]["revisions"][3]["present_causes"] = ["first-bug1"]
        data = fixture()
        data["histories"][0]["sound_changes"].remove(3)
        for run in data["runs"]:
            if run["history"] == "first":
                run["reviews"][2]["sound_change"] = False
        pin = hashlib.sha256(
            json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
        ).hexdigest()
        self.assertEqual(scorer.score(data, manifest, pin)["outcome"], "qualifying_signal")
        manifest["histories"][0]["revisions"][4]["present_causes"] = []
        pin = hashlib.sha256(
            json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
        ).hexdigest()
        with self.assertRaises(scorer.Invalid):
            scorer.score(data, manifest, pin)

    def test_registered_question_digests_order_and_sound_change_required(self):
        for field in ("text_sha256", "rubric_sha256"):
            data = fixture()
            data["runs"][0]["answers"][0][field] = "f" * 64
            with self.assertRaises(scorer.Invalid):
                evaluate(data)
        manifest, _ = manifest_and_pin()
        manifest["histories"][0]["questions"][0]["id"] = "substituted"
        pin = hashlib.sha256(
            json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
        ).hexdigest()
        with self.assertRaises(scorer.Invalid):
            scorer.score(fixture(), manifest, pin)
        manifest, _ = manifest_and_pin()
        for revision in manifest["histories"][0]["revisions"][1:]:
            revision["sound"] = False
        pin = hashlib.sha256(
            json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
        ).hexdigest()
        with self.assertRaises(scorer.Invalid):
            scorer.score(fixture(), manifest, pin)

    def test_no_earlier_record_signal_on_only_one_repeat(self):
        for run in self.data["runs"]:
            if run["workflow"] == "hypertrial" and run["history"] == "first" and run["repeat"] == 1:
                run["answers"][0]["useful_earlier_record"] = False
        self.assertFalse(evaluate(self.data)["better_answers"])


if __name__ == "__main__":
    unittest.main()
