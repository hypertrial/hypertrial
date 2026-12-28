"""Bind synthetic calibration inputs and adjudications to one offline report."""

import argparse
import base64
import binascii
import hashlib
import hmac
import json
import re
import sys

import rehearsal
import score


def blob(value):
    """Decode a canonical base64 encoding of the exact retained bytes."""
    if not isinstance(value, str):
        raise rehearsal.Invalid("expected base64 bytes")
    try:
        raw = base64.b64decode(value, validate=True)
    except (binascii.Error, ValueError) as exc:
        raise rehearsal.Invalid("invalid base64 bytes") from exc
    if base64.b64encode(raw).decode("ascii") != value:
        raise rehearsal.Invalid("noncanonical base64 bytes")
    return raw


def sha(data):
    return hashlib.sha256(data).hexdigest()


def shape(bundle):
    rehearsal.obj(
        bundle,
        {
            "manifest",
            "budget",
            "schedule",
            "assignments",
            "study",
            "questions",
            "submissions",
            "ledger",
            "salt",
            "first",
            "second",
            "third",
        },
        "synthetic-bound-calibration/2",
    )
    if not isinstance(bundle["salt"], str) or not re.fullmatch(r"[0-9a-f]{64}", bundle["salt"]):
        raise rehearsal.Invalid("private 32-byte salt must be lowercase hex")


def sessions(bundle, manifest_pin):
    """Check each scorer session against its registered chronological position."""
    manifest, study = bundle["manifest"], bundle["study"]
    # score validates all scorer fields, including completeness and both repeats.
    score.score(study, manifest, manifest_pin)
    schedule = rehearsal.plan(manifest, manifest_pin, bundle["budget"])
    if rehearsal.encoded(bundle["schedule"]) != rehearsal.encoded(schedule):
        raise rehearsal.Invalid("schedule differs from the registered plan")
    runs = {(r["history"], r["workflow"], r["repeat"]): r for r in study["runs"]}
    indexed = {}
    assigned = []
    for run in schedule["runs"]:
        key = (run["history"], run["workflow"], run["repeat"])
        actual = runs[key]
        for planned in run["sessions"]:
            kind, change = planned["kind"], planned["change"]
            session = (
                actual["base"]
                if kind == "base"
                else actual["reviews"][change - 1]
                if kind == "review"
                else actual["answers"][change - 3]
            )
            if session["revision"] != planned["revision"] or (
                kind == "answer" and session["question"] != planned["question"]
            ):
                raise rehearsal.Invalid("session differs from registered plan")
            slot = {
                "manifest_sha256": manifest_pin,
                "history": key[0],
                "workflow": key[1],
                "repeat": key[2],
                "kind": kind,
                "change": change,
                "revision": planned["revision"],
                "session": session["id"],
            }
            assigned.append(slot)
            indexed[session["id"]] = (key, planned, session, slot)
    expected = {
        "format": "synthetic-calibration-assignments/1",
        "synthetic": True,
        "schedule_sha256": rehearsal.digest(schedule),
        "slots": assigned,
    }
    if rehearsal.encoded(bundle["assignments"]) != rehearsal.encoded(expected):
        raise rehearsal.Invalid("session differs from its assigned schedule slot")
    return indexed


def question_bytes(bundle):
    rows = bundle["questions"]
    if not isinstance(rows, list):
        raise rehearsal.Invalid("question bytes must be an array")
    registered = {
        (history["id"], q["id"]): q
        for history in bundle["manifest"]["histories"]
        for q in history["questions"]
    }
    seen = set()
    for row in rows:
        score.exact(row, {"history", "question", "text", "rubric"}, "question bytes")
        key = (row["history"], row["question"])
        if key not in registered or key in seen:
            raise rehearsal.Invalid("unregistered or duplicate question bytes")
        seen.add(key)
        for field in ("text", "rubric"):
            if sha(blob(row[field])) != registered[key][field + "_sha256"]:
                raise rehearsal.Invalid("question or rubric bytes differ from registration")
    if seen != set(registered):
        raise rehearsal.Invalid("question or rubric bytes missing")


def inputs(bundle, indexed):
    """Bind input, configuration and actual output bytes to each planned session."""
    rows = bundle["submissions"]
    if not isinstance(rows, list):
        raise rehearsal.Invalid("submissions must be an array")
    seen = {}
    for row in rows:
        score.exact(
            row, {"session", "input", "config", "output", "baseline_receipts"}, "session submission"
        )
        sid = row["session"]
        if sid not in indexed or sid in seen:
            raise rehearsal.Invalid("unregistered or duplicate submission")
        raw = {name: blob(row[name]) for name in ("input", "config", "output")}
        try:
            raw["output"].decode("utf-8")
        except UnicodeDecodeError as exc:
            raise rehearsal.Invalid("review output must be UTF-8") from exc
        receipts = row["baseline_receipts"]
        if indexed[sid][0][1] == "baseline":
            if not isinstance(receipts, list) or len(receipts) != 2:
                raise rehearsal.Invalid("two baseline receipts required for every session")
            for envelope in receipts:
                score.exact(envelope, {"session", "schedule_sha256", "receipt"}, "receipt")
                if envelope["session"] != sid or envelope["schedule_sha256"] != rehearsal.digest(
                    bundle["schedule"]
                ):
                    raise rehearsal.Invalid("baseline receipt names a different session or plan")
            pair = [entry["receipt"] for entry in receipts]
            if not rehearsal.baseline(*pair)["matching_recorded_bytes"]:
                raise rehearsal.Invalid("baseline receipts differ or are incomplete")
            for receipt in pair:
                if any(
                    receipt[name + "_sha256"] != sha(raw[name])
                    for name in ("input", "config", "output")
                ):
                    raise rehearsal.Invalid("baseline receipt differs from submitted bytes")
        elif receipts != []:
            raise rehearsal.Invalid("baseline receipt attached to another workflow")
        seen[sid] = raw
    if set(seen) != set(indexed):
        raise rehearsal.Invalid("submitted session bytes missing")
    return seen


def attempts(bundle, indexed):
    """Include every recorded attempt in the exact session cost and time."""
    ledger = bundle["ledger"]
    rehearsal.obj(ledger, {"schedule_sha256", "sessions"}, "synthetic-attempt-ledger/1")
    if ledger["schedule_sha256"] != rehearsal.digest(bundle["schedule"]):
        raise rehearsal.Invalid("attempt ledger names a different schedule")
    rows = ledger["sessions"]
    if not isinstance(rows, list):
        raise rehearsal.Invalid("attempt sessions must be an array")
    seen, attempt_ids, exceeded = set(), set(), []
    for row in rows:
        score.exact(row, {"session", "attempts"}, "attempt session")
        sid = row["session"]
        if sid not in indexed or sid in seen:
            raise rehearsal.Invalid("unregistered or duplicate attempt session")
        seen.add(sid)
        if not isinstance(row["attempts"], list) or not row["attempts"]:
            raise rehearsal.Invalid("session has no recorded attempt")
        totals = {"microdollars": 0, "owner_seconds": 0}
        for attempt in row["attempts"]:
            score.exact(attempt, {"id", "microdollars", "owner_seconds", "complete"}, "attempt")
            aid = rehearsal.ident(attempt["id"])
            if aid in attempt_ids or type(attempt["complete"]) is not bool:
                raise rehearsal.Invalid("duplicate or invalid attempt")
            attempt_ids.add(aid)
            for field in totals:
                totals[field] += rehearsal.natural(attempt[field])
        session, planned = indexed[sid][2], indexed[sid][1]
        if row["attempts"][-1]["complete"] != session["complete"]:
            raise rehearsal.Invalid("attempt completion differs from scorer session")
        for field, value in totals.items():
            if value != session[field]:
                raise rehearsal.Invalid("attempt totals differ from scorer input")
            if value > planned["budget"][field]:
                exceeded.append({"session": sid, "field": field})
    if seen != set(indexed):
        raise rehearsal.Invalid("attempt session missing")
    return exceeded


def sheet(bundle, manifest_pin):
    """Derive one blinded judgment per exact output and scored session."""
    shape(bundle)
    indexed = sessions(bundle, manifest_pin)
    question_bytes(bundle)
    submitted = inputs(bundle, indexed)
    attempts(bundle, indexed)
    items = []
    for sid, (_, planned, session, slot) in indexed.items():
        # Exclude names, workflow and billing from the sheet. The custodian
        # must still check the source output for identifying information.
        fields = {
            k: v
            for k, v in session.items()
            if k not in {"id", "revision", "microdollars", "owner_seconds", "complete"}
        }
        body = {
            "kind": planned["kind"],
            "change": planned["change"],
            "output": submitted[sid]["output"].decode("utf-8"),
            "scored": fields,
        }
        # The assessor sees neither the private slot nor its session ID. Bind
        # both to the opaque identity so marks cannot move across repeats.
        commitment = hmac.new(
            bytes.fromhex(bundle["salt"]), rehearsal.encoded(slot), hashlib.sha256
        ).hexdigest()
        items.append({"id": commitment, "text": rehearsal.encoded(body).decode("ascii")})
    return rehearsal.blind(
        {"format": "synthetic-calibration-findings/1", "synthetic": True, "findings": items},
        bundle["salt"],
    )


def report(bundle, bundle_pin, manifest_pin):
    rehearsal.check_pin(bundle, bundle_pin)
    blinded = sheet(bundle, manifest_pin)
    first, second, third = bundle["first"], bundle["second"], bundle["third"]
    if third is not None and not isinstance(third, dict):
        raise rehearsal.Invalid("invalid settlement")
    settled = rehearsal.settle(
        blinded,
        first,
        rehearsal.digest(first),
        second,
        rehearsal.digest(second),
        third,
        rehearsal.digest(third) if third is not None else None,
    )
    indexed = sessions(bundle, manifest_pin)
    exceeded = attempts(bundle, indexed)
    if exceeded or not all(settled["marks"].values()):
        result = {
            "outcome": "inconclusive",
            "reason": "session cap or adjudication unresolved",
            "full_benchmark_blocked_by_result": False,
        }
    else:
        result = score.score(bundle["study"], bundle["manifest"], manifest_pin)
    return {
        "format": "synthetic-bound-calibration-report/2",
        "synthetic": True,
        "bundle_sha256": bundle_pin,
        "manifest_sha256": manifest_pin,
        "study_sha256": rehearsal.digest(bundle["study"]),
        "ledger_sha256": rehearsal.digest(bundle["ledger"]),
        "assignments_sha256": rehearsal.digest(bundle["assignments"]),
        "sheet_sha256": rehearsal.digest(blinded),
        "settled_sha256": rehearsal.digest(settled),
        "exceeded": exceeded,
        "calibration": result,
        "owner_release_decision": "not assessed",
        "limitations": [
            "synthetic rehearsal only",
            "authorship, identity, timing, independence, "
            "blinding and attempt completeness require independent verification",
            "matching recorded bytes do not establish model determinism",
        ],
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("sheet", "report"))
    parser.add_argument("bundle")
    parser.add_argument("manifest_sha256")
    parser.add_argument("bundle_sha256", nargs="?")
    args = parser.parse_args(argv)
    try:
        with open(args.bundle, encoding="utf-8") as source:
            bundle = json.load(source, object_pairs_hook=rehearsal.strict_pairs)
        if args.operation == "sheet":
            if args.bundle_sha256 is not None:
                raise rehearsal.Invalid("sheet does not accept a bundle digest")
            value = sheet(bundle, args.manifest_sha256)
        else:
            if not args.bundle_sha256 or not re.fullmatch(r"[0-9a-f]{64}", args.bundle_sha256):
                raise rehearsal.Invalid("report requires an external bundle digest")
            value = report(bundle, args.bundle_sha256, args.manifest_sha256)
        print(json.dumps(value, sort_keys=True))
    except (
        rehearsal.Invalid,
        score.Invalid,
        score.Incomplete,
        OSError,
        ValueError,
        TypeError,
        KeyError,
    ) as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
