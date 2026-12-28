"""Score invented Gate 2A records against an independently pinned registration."""

import hashlib
import json
import re
import sys


class Invalid(ValueError):
    """The input contradicts the registered design or has an invalid shape."""


ARMS = ("engine", "reader", "agent")
TYPES = {"defect": 8, "healthy": 3, "gap": 1}
GO_TYPES = {"defect": 8, "healthy": 3}
GO_PROJECTS = {"scheduler", "table-store"}
STATUSES = {"complete", "incomplete", "sources_cut_off", "unresolved"}
VERDICTS = {"confirmed", "none", "question", "unchecked", "step_changed"}


def exact(value, keys, label):
    if not isinstance(value, dict) or set(value) != set(keys):
        raise Invalid(f"{label} must contain exactly {sorted(keys)}")


def identifier(value, label):
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", value):
        raise Invalid(f"invalid {label}")
    return value


def digest(value, label):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{64}", value):
        raise Invalid(f"invalid {label}")
    return value


def boolean(value, label):
    if type(value) is not bool:
        raise Invalid(f"{label} must be boolean")
    return value


def natural(value, label):
    if type(value) is not int or value < 0:
        raise Invalid(f"{label} must be a nonnegative integer")
    return value


def registration_hash(manifest):
    data = json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
    return hashlib.sha256(data).hexdigest()


def registration(manifest, pin):
    exact(
        manifest, {"format", "synthetic", "seed", "candidate_sha256", "arms", "cases"}, "manifest"
    )
    formats = {
        "hypertrial-gate2a-registration/1": TYPES,
        "hypertrial-go-registration/1": GO_TYPES,
    }
    if (
        not isinstance(manifest["format"], str)
        or manifest["format"] not in formats
        or manifest["synthetic"] is not True
    ):
        raise Invalid("only tagged synthetic Gate 2A and Go registrations are supported")
    is_go = manifest["format"] == "hypertrial-go-registration/1"
    case_types = formats[manifest["format"]]
    digest(pin, "registration digest")
    if pin != registration_hash(manifest):
        raise Invalid("registration digest mismatch")
    identifier(manifest["seed"], "seed")
    digest(manifest["candidate_sha256"], "candidate digest")
    arms = manifest["arms"]
    exact(arms, ARMS, "registered arms")
    for arm in ARMS:
        exact(arms[arm], {"setup_sha256"}, f"{arm} setup")
        digest(arms[arm]["setup_sha256"], "setup digest")
    if not isinstance(manifest["cases"], list) or len(manifest["cases"]) != sum(
        case_types.values()
    ):
        raise Invalid("incorrect registered case count")
    cases = {}
    counts = dict.fromkeys(case_types, 0)
    projects = set()
    source_pins = set()
    expected_ids = set()
    for case in manifest["cases"]:
        case_fields = {"id", "kind", "input_sha256", "expected_id"}
        if is_go:
            case_fields.add("project")
        exact(case, case_fields, "case")
        if is_go:
            project = case["project"]
            if not isinstance(project, str) or project not in GO_PROJECTS:
                raise Invalid("unknown Go project")
            projects.add(project)
        name = identifier(case["id"], "case id")
        kind = case["kind"]
        if not isinstance(kind, str) or kind not in case_types or name in cases:
            raise Invalid("unknown case kind or duplicate case id")
        pin = digest(case["input_sha256"], "case input digest")
        if pin in source_pins:
            raise Invalid("case input digest is reused")
        source_pins.add(pin)
        expected = case["expected_id"]
        if kind == "healthy":
            if expected is not None:
                raise Invalid("healthy cases cannot register a seeded finding")
        else:
            identifier(expected, "seeded cause or requirement")
            if expected in expected_ids:
                raise Invalid("seeded cause or requirement is reused")
            expected_ids.add(expected)
        cases[name] = {"kind": kind, "expected_id": expected}
        counts[kind] += 1
    if counts != case_types:
        raise Invalid("incorrect case-kind counts")
    if is_go and projects != GO_PROJECTS:
        raise Invalid("Go registration must cover scheduler and table-store")
    return cases


def score(study, manifest, pin):
    cases = registration(manifest, pin)
    exact(
        study,
        {
            "format",
            "synthetic",
            "registration_sha256",
            "methods_valid",
            "blind_independent_judgment",
            "runs",
        },
        "study",
    )
    is_go = manifest["format"] == "hypertrial-go-registration/1"
    expected_format = "hypertrial-go-synthetic/2" if is_go else "hypertrial-gate2a-synthetic/2"
    if study["format"] != expected_format or study["synthetic"] is not True:
        raise Invalid("study and synthetic registration formats must match")
    if digest(study["registration_sha256"], "study registration digest") != pin:
        raise Invalid("study registration digest mismatch")
    methods_valid = boolean(study["methods_valid"], "methods_valid")
    independent = boolean(study["blind_independent_judgment"], "blind_independent_judgment")
    if not isinstance(study["runs"], list):
        raise Invalid("runs must be an array")
    results = {}
    costs = dict.fromkeys(ARMS, 0)
    unknown_cost = set()
    accusations = dict.fromkeys(ARMS, 0)
    unresolved = 0
    for run in study["runs"]:
        run_fields = {
            "arm",
            "case",
            "repeat",
            "status",
            "verdict",
            "finding_id",
            "reproducible",
            "violates_rule",
            "unsupported_accusations",
            "microdollars",
        }
        if not is_go:
            run_fields.add("gap_identified")
        exact(run, run_fields, "run")
        arm, case, repeat = run["arm"], run["case"], run["repeat"]
        if (
            not isinstance(arm, str)
            or arm not in ARMS
            or not isinstance(case, str)
            or case not in cases
        ):
            raise Invalid("run uses an unregistered arm or case")
        if type(repeat) is not int or repeat not in (1, 2, 3):
            raise Invalid("repeat must be 1, 2 or 3")
        key = (arm, case, repeat)
        if key in results:
            raise Invalid("duplicate arm, case and repeat")
        status = run["status"]
        if not isinstance(status, str) or status not in STATUSES:
            raise Invalid("unknown run status")
        if not isinstance(run["verdict"], str) or run["verdict"] not in VERDICTS:
            raise Invalid("unknown verdict")
        finding_id = run["finding_id"]
        if finding_id is not None:
            identifier(finding_id, "adjudicated finding")
        if run["verdict"] in ("confirmed", "step_changed") and finding_id is None:
            raise Invalid("confirmed findings and step changes need an adjudicated finding id")
        gap = run.get("gap_identified")
        if gap is not None:
            identifier(gap, "adjudicated requirement")
            if cases[case]["kind"] != "gap" or status != "complete":
                raise Invalid("gap identification requires a completed gap case")
        reproducible = boolean(run["reproducible"], "reproducible")
        violates = boolean(run["violates_rule"], "violates_rule")
        count = natural(run["unsupported_accusations"], "unsupported_accusations")
        accusations[arm] += count
        cost = run["microdollars"]
        if cost is None:
            unknown_cost.add(arm)
        else:
            costs[arm] += natural(cost, "microdollars")
        if status == "unresolved":
            unresolved += 1
        if status != "complete" and (run["verdict"] != "none" or reproducible or violates):
            raise Invalid("an uncompleted run cannot claim an adjudicated verdict")
        if run["verdict"] != "step_changed" and (reproducible or violates):
            raise Invalid("step-change flags require a step-change verdict")
        if (
            cases[case]["kind"] == "healthy"
            and count == 0
            and (
                run["verdict"] == "confirmed"
                or (run["verdict"] == "step_changed" and reproducible and violates)
            )
        ):
            raise Invalid("a credited accusation on healthy code is unsupported")
        results[key] = run

    required = {(arm, case, repeat) for arm in ARMS for case in cases for repeat in (1, 2, 3)}
    missing = required - results.keys()
    unknown_cost.update(arm for arm, _, _ in missing)
    arms = {}
    for arm in ARMS:
        defect_counts = {}
        healthy_clean = 0
        gap_count = 0
        for case, registered in cases.items():
            kind = registered["kind"]
            for repeat in (1, 2, 3):
                run = results.get((arm, case, repeat))
                if run is None or run["status"] != "complete":
                    continue
                verdict = run["verdict"]
                if kind == "defect":
                    hit = verdict == "confirmed" or (
                        verdict == "step_changed" and run["reproducible"] and run["violates_rule"]
                    )
                    if hit and run["finding_id"] == registered["expected_id"]:
                        defect_counts[case] = defect_counts.get(case, 0) + 1
                elif kind == "gap":
                    if run["gap_identified"] == registered["expected_id"]:
                        gap_count += 1
                elif run["unsupported_accusations"] == 0 and verdict != "confirmed":
                    healthy_clean += 1
        reliable = sum(n >= 2 for n in defect_counts.values())
        arm_unresolved = any(
            run["arm"] == arm and run["status"] == "unresolved" for run in results.values()
        )
        arms[arm] = {
            "reliable_defects": reliable,
            "defect_denominator": 8,
            "clean_healthy_runs": healthy_clean,
            "healthy_denominator": 9,
            "unsupported_accusations": accusations[arm],
            "total_microdollars": None if arm in unknown_cost else costs[arm],
            "cost_per_confirmed_defect": None
            if arm in unknown_cost
            or reliable == 0
            or arm_unresolved
            or not methods_valid
            or not independent
            else {"microdollars": costs[arm], "defects": reliable},
        }
        if not is_go:
            arms[arm].update(gap_identifications=gap_count, gap_denominator=3)
    engine, reader = arms["engine"], arms["reader"]
    complete = not missing and not unresolved and methods_valid and independent
    detected = (
        engine["reliable_defects"] >= 6 and engine["reliable_defects"] >= reader["reliable_defects"]
    )
    clean = engine["clean_healthy_runs"] >= 8
    outcome = "inconclusive" if not complete else ("pass" if detected and clean else "fail")
    cost_comparison = None
    trusted = methods_valid and independent
    relevant_unresolved = any(
        run["status"] == "unresolved" and run["arm"] in ("engine", "reader")
        for run in results.values()
    )
    if (
        trusted
        and not relevant_unresolved
        and engine["cost_per_confirmed_defect"]
        and reader["cost_per_confirmed_defect"]
    ):
        cost_comparison = (
            costs["engine"] * reader["reliable_defects"]
            <= costs["reader"] * engine["reliable_defects"]
        )
    output = {
        "format": "hypertrial-go-synthetic-result/2"
        if is_go
        else "hypertrial-gate2a-synthetic-result/2",
        "synthetic": True,
        "decision": outcome,
        "required_runs": len(required),
        "missing_runs": len(missing),
        "unresolved_runs": unresolved,
        "methods_valid": methods_valid,
        "blind_independent_judgment": independent,
        "arms": arms,
        "engine_cost_per_defect_matches_or_beats_reader": cost_comparison,
        "historical_result_changed": False,
    }
    if not is_go:
        gap_case = next(case for case, registered in cases.items() if registered["kind"] == "gap")
        gap_unresolved = any(
            (run := results.get(("engine", gap_case, repeat))) is None
            or run["status"] == "unresolved"
            for repeat in (1, 2, 3)
        )
        output["gap_requirement_met"] = (
            engine["gap_identifications"] >= 2 if trusted and not gap_unresolved else None
        )
    return output


def no_duplicates(pairs):
    value = {}
    for key, item in pairs:
        if key in value:
            raise Invalid(f"duplicate JSON key {key}")
        value[key] = item
    return value


def main(argv):
    if len(argv) != 4:
        raise Invalid("usage: score.py STUDY MANIFEST MANIFEST_SHA256")
    with open(argv[1], encoding="utf-8") as source:
        study = json.load(source, object_pairs_hook=no_duplicates)
    with open(argv[2], encoding="utf-8") as source:
        manifest = json.load(source, object_pairs_hook=no_duplicates)
    print(json.dumps(score(study, manifest, argv[3]), sort_keys=True, indent=2))


if __name__ == "__main__":
    try:
        main(sys.argv)
    except (Invalid, ValueError, OSError) as exc:
        print(json.dumps({"status": "invalid", "error": str(exc)}), file=sys.stderr)
        sys.exit(2)
