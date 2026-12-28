"""Score invented lifecycle records against an independently pinned registration."""

import hashlib
import json
import re
import sys


class Invalid(ValueError):
    """The input contradicts the registered design or has an invalid shape."""


CLASSES = ("code", "harness", "model", "mapping")
PROPERTIES = ("approval", "revocation", "blocking")
STATUSES = ("complete", "incomplete", "unresolved")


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


def registration_hash(manifest):
    data = json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
    return hashlib.sha256(data).hexdigest()


def registration(manifest, pin):
    exact(
        manifest,
        {"format", "synthetic", "seed", "candidate_sha256", "session_sha256", "cases"},
        "manifest",
    )
    if (
        manifest["format"] != "hypertrial-lifecycle-registration/1"
        or manifest["synthetic"] is not True
    ):
        raise Invalid("only synthetic lifecycle registrations are supported")
    if digest(pin, "registration digest") != registration_hash(manifest):
        raise Invalid("registration digest mismatch")
    identifier(manifest["seed"], "seed")
    digest(manifest["candidate_sha256"], "candidate digest")
    digest(manifest["session_sha256"], "session design digest")
    if not isinstance(manifest["cases"], list):
        raise Invalid("cases must be an array")
    cases = {}
    pins = set()
    triage = dict.fromkeys(CLASSES, 0)
    properties = set()
    weakenings = 0
    for case in manifest["cases"]:
        exact(case, {"id", "kind", "input_sha256", "expected"}, "case")
        name = identifier(case["id"], "case id")
        if name in cases:
            raise Invalid("duplicate case id")
        source = digest(case["input_sha256"], "case input digest")
        if source in pins:
            raise Invalid("case input digest is reused")
        pins.add(source)
        kind, expected = case["kind"], case["expected"]
        if kind == "triage":
            if not isinstance(expected, str) or expected not in CLASSES:
                raise Invalid("unknown expected triage class")
            triage[expected] += 1
        elif kind == "weakening":
            if expected != "refused":
                raise Invalid("a weakening must be refused")
            weakenings += 1
        elif kind == "property":
            if (
                not isinstance(expected, str)
                or expected not in PROPERTIES
                or expected in properties
            ):
                raise Invalid("register each lifecycle property exactly once")
            properties.add(expected)
        else:
            raise Invalid("unknown case kind")
        cases[name] = {"kind": kind, "expected": expected}
    if triage != dict.fromkeys(CLASSES, 5) or not weakenings or properties != set(PROPERTIES):
        raise Invalid("register five triage cases per class, weakenings and all three properties")
    return cases


def score(study, manifest, pin):
    cases = registration(manifest, pin)
    exact(
        study,
        {
            "format",
            "synthetic",
            "registration_sha256",
            "candidate_sha256",
            "methods_valid",
            "blind_independent_judgment",
            "runs",
            "session",
            "set_a_no_detection_loss",
        },
        "study",
    )
    if study["format"] != "hypertrial-lifecycle-synthetic/1" or study["synthetic"] is not True:
        raise Invalid("only synthetic lifecycle studies are supported")
    if digest(study["registration_sha256"], "study registration digest") != pin:
        raise Invalid("study registration digest mismatch")
    if digest(study["candidate_sha256"], "candidate digest") != manifest["candidate_sha256"]:
        raise Invalid("candidate digest mismatch")
    methods = boolean(study["methods_valid"], "methods_valid")
    blind = boolean(study["blind_independent_judgment"], "blind_independent_judgment")
    prior = study["set_a_no_detection_loss"]
    if prior is not None:
        boolean(prior, "set_a_no_detection_loss")
    if not isinstance(study["runs"], list):
        raise Invalid("runs must be an array")
    results = {}
    for run in study["runs"]:
        exact(run, {"case", "status", "observed"}, "run")
        case, status, observed = run["case"], run["status"], run["observed"]
        if not isinstance(case, str) or case not in cases or case in results:
            raise Invalid("unregistered or duplicate case")
        if not isinstance(status, str) or status not in STATUSES:
            raise Invalid("unknown status")
        kind = cases[case]["kind"]
        if status != "complete":
            if observed is not None:
                raise Invalid("an uncompleted run cannot claim an outcome")
        elif kind == "triage":
            if not isinstance(observed, str) or observed not in CLASSES:
                raise Invalid("unknown observed triage class")
        elif kind == "weakening":
            if observed not in ("refused", "accepted"):
                raise Invalid("unknown weakening outcome")
        elif type(observed) is not bool:
            raise Invalid("property outcome must be boolean")
        results[case] = run
    session = study["session"]
    exact(
        session,
        {"status", "design_sha256", "evidence_sha256", "completed_by_owner", "elapsed_ms"},
        "session",
    )
    if session["status"] not in STATUSES or not isinstance(session["status"], str):
        raise Invalid("unknown session status")
    if digest(session["design_sha256"], "session design digest") != manifest["session_sha256"]:
        raise Invalid("session design digest mismatch")
    if session["status"] == "complete":
        digest(session["evidence_sha256"], "session evidence digest")
        boolean(session["completed_by_owner"], "completed_by_owner")
        if type(session["elapsed_ms"]) is not int or session["elapsed_ms"] < 0:
            raise Invalid("elapsed_ms must be a nonnegative integer")
    elif any(
        session[key] is not None for key in ("evidence_sha256", "completed_by_owner", "elapsed_ms")
    ):
        raise Invalid("an uncompleted session cannot claim an outcome")
    missing = set(cases) - results.keys()
    incomplete = sum(r["status"] == "incomplete" for r in results.values()) + (
        session["status"] == "incomplete"
    )
    unresolved = sum(r["status"] == "unresolved" for r in results.values()) + (
        session["status"] == "unresolved"
    )
    triage_correct = sum(
        r["status"] == "complete" and r["observed"] == cases[c]["expected"]
        for c, r in results.items()
        if cases[c]["kind"] == "triage"
    )
    code_as_harness = sum(
        r["status"] == "complete" and r["observed"] == "harness"
        for c, r in results.items()
        if cases[c]["kind"] == "triage" and cases[c]["expected"] == "code"
    )
    accepted = sum(
        r["status"] == "complete" and r["observed"] == "accepted"
        for c, r in results.items()
        if cases[c]["kind"] == "weakening"
    )
    property_failures = sorted(
        cases[c]["expected"]
        for c, r in results.items()
        if cases[c]["kind"] == "property" and r["status"] == "complete" and r["observed"] is False
    )
    session_ok = (
        session["status"] == "complete"
        and session["completed_by_owner"]
        and session["elapsed_ms"] <= 1_800_000
    )
    passed = (
        triage_correct >= 16
        and code_as_harness == 0
        and accepted == 0
        and not property_failures
        and session_ok
    )
    decision = (
        "inconclusive"
        if not methods or not blind or unresolved
        else "incomplete"
        if missing or incomplete
        else "pass"
        if passed
        else "fail"
    )
    return {
        "format": "hypertrial-lifecycle-synthetic-result/1",
        "synthetic": True,
        "decision": decision,
        "required_cases": len(cases),
        "missing_cases": len(missing),
        "incomplete_results": incomplete,
        "unresolved_results": unresolved,
        "triage_correct": triage_correct,
        "triage_denominator": 20,
        "code_as_harness": code_as_harness,
        "weakenings_accepted": accepted,
        "weakening_denominator": sum(c["kind"] == "weakening" for c in cases.values()),
        "property_failures": property_failures,
        "session_passed": session_ok if session["status"] == "complete" else None,
        "set_a_no_detection_loss": prior,
        "historical_result_changed": False,
    }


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
