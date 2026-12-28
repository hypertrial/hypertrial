"""Validate and score adjudicated, completed continuous-review calibration data."""

import hashlib
import json
import re
import sys


class Invalid(ValueError):
    """The input cannot represent the registered calibration."""


class Incomplete(ValueError):
    """The input does not yet establish a valid comparison."""


def exact(value, keys, where):
    if not isinstance(value, dict):
        raise Invalid(f"{where} must be an object")
    missing = set(keys) - value.keys()
    if missing:
        raise Incomplete(f"{where} is missing {sorted(missing)}")
    if set(value) != set(keys):
        raise Invalid(f"{where} has unrecognized fields")


def flag(value, where):
    if not isinstance(value, bool):
        raise Invalid(f"{where} must be boolean")
    return value


def natural(value, where):
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise Invalid(f"{where} must be a nonnegative integer")
    return value


def identifier(value, where):
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", value):
        raise Invalid(f"{where} must be a valid identifier")
    return value


def unique(values, size, where):
    if not isinstance(values, list):
        raise Invalid(f"{where} must be an array")
    if len(values) < size:
        raise Incomplete(f"{where} has missing entries")
    if len(values) != size or len(set(values)) != size:
        raise Invalid(f"{where} has extra or duplicate entries")


def validate_manifest(manifest, pin):
    exact(manifest, {"format", "histories"}, "registered manifest")
    if manifest["format"] != "hypertrial-calibration-manifest/1":
        raise Invalid("unsupported manifest")
    canonical = json.dumps(
        manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True
    ).encode()
    if (
        not isinstance(pin, str)
        or not re.fullmatch(r"[0-9a-f]{64}", pin)
        or hashlib.sha256(canonical).hexdigest() != pin
    ):
        raise Invalid("registered manifest digest mismatch")
    registered = {}
    registered_questions = {}
    if not isinstance(manifest["histories"], list) or len(manifest["histories"]) != 2:
        raise Invalid("manifest must register two histories")
    for history in manifest["histories"]:
        exact(history, {"id", "revisions", "questions"}, "registered history")
        name = identifier(history["id"], "registered history")
        revisions = history["revisions"]
        if name in registered or not isinstance(revisions, list) or len(revisions) != 7:
            raise Invalid("invalid registered history or revision count")
        for index, rev in enumerate(revisions):
            exact(rev, {"change", "revision", "sound", "present_causes"}, "registered revision")
            if (
                type(rev["change"]) is not int
                or rev["change"] != index
                or not isinstance(rev["revision"], str)
                or not re.fullmatch(r"[0-9a-f]{40,64}", rev["revision"])
            ):
                raise Invalid("invalid registered revision identity")
            sound = flag(rev["sound"], "registered sound status")
            present = rev["present_causes"]
            if not isinstance(present, list):
                raise Invalid("present causes must be an array")
            for cause in present:
                identifier(cause, "registered present cause")
            if len(present) != len(set(present)) or (sound and present):
                raise Invalid("invalid registered cause presence")
        if (
            not any(r["sound"] for r in revisions[1:])
            or len({r["revision"] for r in revisions}) != 7
        ):
            raise Invalid("manifest requires a sound control and unique revisions")
        change_causes = {
            cause for revision in revisions[1:] for cause in revision["present_causes"]
        }
        all_causes = {cause for revision in revisions for cause in revision["present_causes"]}
        if len(change_causes) != 2 or all_causes != change_causes:
            raise Invalid("manifest must register exactly two causes on change revisions")
        questions = history["questions"]
        if not isinstance(questions, list) or len(questions) != 4:
            raise Invalid("four registered questions are required")
        for i, question in enumerate(questions, 3):
            exact(question, {"change", "id", "text_sha256", "rubric_sha256"}, "registered question")
            if type(question["change"]) is not int or question["change"] != i:
                raise Invalid("registered questions are out of order")
            identifier(question["id"], "registered question id")
            for key in ("text_sha256", "rubric_sha256"):
                if not isinstance(question[key], str) or not re.fullmatch(
                    r"[0-9a-f]{64}", question[key]
                ):
                    raise Invalid("invalid registered question digest")
        if len({q["id"] for q in questions}) != 4:
            raise Invalid("duplicate registered question")
        registered_questions[name] = questions
        registered[name] = revisions

    return registered, registered_questions


def score(data, manifest, pin):
    registered, registered_questions = validate_manifest(manifest, pin)
    exact(
        data,
        {
            "format",
            "methods_valid",
            "identities_verified",
            "independent_judgments",
            "material_disputes_resolved",
            "histories",
            "runs",
        },
        "study",
    )
    if data["format"] != "hypertrial-calibration/1":
        raise Invalid("unsupported study format")
    for key in (
        "methods_valid",
        "identities_verified",
        "independent_judgments",
        "material_disputes_resolved",
    ):
        if not flag(data[key], key):
            raise Incomplete(f"{key} is not established")
    histories = data["histories"]
    if not isinstance(histories, list):
        raise Invalid("histories must be an array")
    if len(histories) < 2:
        raise Incomplete("histories are missing")
    if len(histories) != 2:
        raise Invalid("exactly two histories are required")
    known = {}
    study_ids = set()
    for h in histories:
        exact(h, {"id", "causes", "questions", "sound_changes"}, "history")
        name = identifier(h["id"], "history id")
        for key, size in (("causes", 2), ("questions", 4)):
            if not isinstance(h[key], list):
                raise Invalid(f"{key} must be an array")
            for item in h[key]:
                identifier(item, key)
            unique(h[key], size, key)
        sound = h["sound_changes"]
        if (
            not isinstance(sound, list)
            or any(type(n) is not int or n not in range(1, 7) for n in sound)
            or len(sound) != len(set(sound))
        ):
            raise Invalid("invalid sound change identities")
        for item in [name, *h["causes"], *h["questions"]]:
            if item in study_ids:
                raise Invalid("history, cause and question identifiers must be unique")
            study_ids.add(item)
        if name not in registered or sound != [
            r["change"] for r in registered[name][1:] if r["sound"]
        ]:
            raise Invalid("sound controls do not match the registered manifest")
        present = {cause for r in registered[name] for cause in r["present_causes"]}
        regressions = {cause for r in registered[name][1:] for cause in r["present_causes"]}
        if present != set(h["causes"]) or regressions != set(h["causes"]):
            raise Invalid("manifest must register both planted causes on change revisions")
        if h["questions"] != [q["id"] for q in registered_questions[name]]:
            raise Invalid("questions differ from registered order")
        known[name] = h

    runs = data["runs"]
    if not isinstance(runs, list):
        raise Invalid("runs must be an array")
    if len(runs) < 8:
        raise Incomplete("runs are missing")
    if len(runs) != 8:
        raise Invalid("exactly eight runs are required")
    indexed = {}
    session_ids = set()
    totals = {
        w: {"microdollars": 0, "owner_seconds": 0, "false_findings": 0, "wrong": 0}
        for w in ("baseline", "hypertrial")
    }
    sound_false = 0
    superseded = False
    for run in runs:
        exact(
            run, {"history", "workflow", "repeat", "complete", "base", "reviews", "answers"}, "run"
        )
        history = run["history"]
        workflow = run["workflow"]
        repeat = run["repeat"]
        if (
            history not in known
            or workflow not in totals
            or isinstance(repeat, bool)
            or repeat not in (1, 2)
        ):
            raise Invalid("run identity is invalid")
        key = (history, workflow, repeat)
        if key in indexed:
            raise Invalid("duplicate run identity")
        if not flag(run["complete"], "run complete"):
            raise Incomplete("a run is incomplete")
        if not isinstance(run["reviews"], list) or not isinstance(run["answers"], list):
            raise Invalid("reviews and answers must be arrays")
        if len(run["reviews"]) < 6 or len(run["answers"]) < 4:
            raise Incomplete("a session is missing")
        if len(run["reviews"]) != 6 or len(run["answers"]) != 4:
            raise Invalid("incorrect session count")
        base = run["base"]
        sessions = [(base, "base", {"revision", "false_findings", "false_accusations"})]
        sessions += [
            (
                r,
                "review",
                {
                    "change",
                    "revision",
                    "detections",
                    "false_findings",
                    "sound_change",
                    "false_accusations",
                    "superseded_rejection",
                },
            )
            for r in run["reviews"]
        ]
        sessions += [
            (
                a,
                "answer",
                {
                    "question",
                    "text_sha256",
                    "rubric_sha256",
                    "change",
                    "revision",
                    "false_findings",
                    "false_accusations",
                    "correct",
                    "materially_wrong",
                    "useful_earlier_record",
                },
            )
            for a in run["answers"]
        ]
        for entry, kind, extra in sessions:
            exact(
                entry,
                {"id", "complete", "microdollars", "owner_seconds", "superseded_rejection"} | extra,
                kind,
            )
            session_id = identifier(entry["id"], "session id")
            if session_id in session_ids or session_id in study_ids:
                raise Invalid("duplicate session identity")
            session_ids.add(session_id)
            if not flag(entry["complete"], "session complete"):
                raise Incomplete("a session is incomplete")
            for field in ("microdollars", "owner_seconds"):
                totals[workflow][field] += natural(entry[field], field)
        for entry, kind, _ in sessions:
            change = 0 if kind == "base" else entry["change"]
            if (
                type(change) is not int
                or change not in range(7)
                or entry["revision"] != registered[history][change]["revision"]
            ):
                raise Invalid("session revision does not match the registered manifest")
            superseded |= flag(entry["superseded_rejection"], "superseded rejection")
            false = natural(entry["false_findings"], "false findings")
            accusations = natural(entry["false_accusations"], "false accusations")
            if accusations > false:
                raise Invalid("false accusations exceed false findings")
            totals[workflow]["false_findings"] += false
            if registered[history][change]["sound"]:
                sound_false += accusations
        detected = set()
        for index, review in enumerate(run["reviews"], 1):
            if type(review["change"]) is not int or review["change"] != index:
                raise Invalid("review changes are not in order")
            detections = review["detections"]
            if not isinstance(detections, list):
                raise Invalid("detections must be an array")
            for cause in detections:
                identifier(cause, "detection")
            if len(detections) != len(set(detections)) or not set(detections) <= set(
                known[history]["causes"]
            ):
                raise Invalid("unknown or duplicate detection")
            if not set(detections) <= set(registered[history][index]["present_causes"]):
                raise Invalid("detection recorded when the cause is absent")
            detected.update(detections)
            sound = flag(review["sound_change"], "sound change")
            if sound != (index in known[history]["sound_changes"]):
                raise Invalid("sound change identity does not match the history")
        answers = {}
        for index, answer in enumerate(run["answers"]):
            if (
                type(answer["change"]) is not int
                or answer["change"] != index + 3
                or answer["question"] != known[history]["questions"][index]
            ):
                raise Invalid("answer identity or order does not match history")
            question = registered_questions[history][index]
            if (
                answer["text_sha256"] != question["text_sha256"]
                or answer["rubric_sha256"] != question["rubric_sha256"]
            ):
                raise Invalid("question text or rubric differs from registered digest")
            correct = flag(answer["correct"], "correct")
            wrong = flag(answer["materially_wrong"], "materially wrong")
            useful = flag(answer["useful_earlier_record"], "useful earlier record")
            if (correct and wrong) or (useful and not correct):
                raise Invalid("inconsistent answer adjudication")
            totals[workflow]["wrong"] += int(wrong)
            answers[answer["question"]] = (correct, useful)
        indexed[key] = (detected, answers)

    expected = {(h, w, r) for h in known for w in totals for r in (1, 2)}
    if set(indexed) != expected:
        raise Incomplete("one or more registered runs are missing")
    per_history = {}
    extra_detection = False
    for history in known:
        row = {}
        for workflow in totals:
            one, two = [indexed[(history, workflow, repeat)] for repeat in (1, 2)]
            reliable = one[0] & two[0]
            answers = {q for q in known[history]["questions"] if one[1][q][0] and two[1][q][0]}
            useful = {q for q in answers if one[1][q][1] and two[1][q][1]}
            row[workflow] = {
                "detections": sorted(reliable),
                "answers": sorted(answers),
                "useful_earlier_records": sorted(useful),
            }
        base_seen = indexed[(history, "baseline", 1)][0] | indexed[(history, "baseline", 2)][0]
        extra_detection |= bool(set(row["hypertrial"]["detections"]) - base_seen)
        per_history[history] = row
    b, h = totals["baseline"], totals["hypertrial"]
    base_detect = sum(len(v["baseline"]["detections"]) for v in per_history.values())
    ht_detect = sum(len(v["hypertrial"]["detections"]) for v in per_history.values())
    base_answers = sum(len(v["baseline"]["answers"]) for v in per_history.values())
    ht_answers = sum(len(v["hypertrial"]["answers"]) for v in per_history.values())
    checks = {
        "retains_baseline_detections": all(
            set(v["baseline"]["detections"]) <= set(v["hypertrial"]["detections"])
            for v in per_history.values()
        ),
        "at_least_three_detections": ht_detect >= 3,
        "no_false_accusations_on_sound_changes": sound_false == 0,
        "no_superseded_rejection": not superseded,
        "no_increase_false_findings": h["false_findings"] <= b["false_findings"],
        "no_increase_wrong_answers": h["wrong"] <= b["wrong"],
        "extra_model_cost_within_limit": max(0, h["microdollars"] - b["microdollars"]) <= 2_400_000,
        "extra_owner_time_within_limit": max(0, h["owner_seconds"] - b["owner_seconds"]) <= 1440,
    }
    answers_signal = (
        ht_answers >= 6
        and ht_answers >= base_answers + 2
        and all(
            len(v["hypertrial"]["answers"]) > len(v["baseline"]["answers"])
            and v["hypertrial"]["useful_earlier_records"]
            for v in per_history.values()
        )
    )
    detection_signal = extra_detection and all(
        len(v["hypertrial"]["answers"]) >= len(v["baseline"]["answers"])
        for v in per_history.values()
    )
    qualifying = all(checks.values()) and (answers_signal or detection_signal)
    return {
        "outcome": "qualifying_signal" if qualifying else "no_advantage",
        "better_answers": bool(answers_signal),
        "better_detection": bool(detection_signal),
        "safeguards": checks,
        "histories": per_history,
        "totals": totals,
        "reliable_detections": {"baseline": base_detect, "hypertrial": ht_detect},
        "reliable_answers": {"baseline": base_answers, "hypertrial": ht_answers},
        "full_benchmark_blocked_by_result": False,
    }


def strict_pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise Invalid("duplicate JSON key")
        result[key] = value
    return result


def main():
    if len(sys.argv) != 4:
        print("usage: score.py input.json manifest.json manifest-sha256", file=sys.stderr)
        return 2
    try:
        with open(sys.argv[1], encoding="utf-8") as source:
            data = json.load(source, object_pairs_hook=strict_pairs)
        with open(sys.argv[2], encoding="utf-8") as source:
            manifest = json.load(source, object_pairs_hook=strict_pairs)
        result = score(data, manifest, sys.argv[3])
    except Incomplete as exc:
        result = {
            "outcome": "inconclusive",
            "reason": str(exc),
            "full_benchmark_blocked_by_result": False,
        }
    except (Invalid, OSError, ValueError, TypeError) as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
