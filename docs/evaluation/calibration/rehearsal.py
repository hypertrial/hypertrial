"""Prepare and inspect synthetic-only calibration exercises, with no external execution."""

import argparse
import hashlib
import json
import re
import sys

import score


class Invalid(ValueError):
    """A rehearsal artifact is malformed or does not match its pin."""


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()


def digest(value):
    return hashlib.sha256(encoded(value)).hexdigest()


def check_pin(value, pin):
    if not isinstance(pin, str) or not re.fullmatch(r"[0-9a-f]{64}", pin) or digest(value) != pin:
        raise Invalid("artifact digest mismatch")


def obj(value, keys, form):
    if not isinstance(value, dict) or set(value) != set(keys) | {"format", "synthetic"}:
        raise Invalid("unexpected artifact fields")
    if value["format"] != form or value["synthetic"] is not True:
        raise Invalid("synthetic artifact required")


def ident(value):
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", value):
        raise Invalid("invalid identifier")
    return value


def natural(value):
    if type(value) is not int or value < 0:
        raise Invalid("nonnegative integer required")
    return value


def plan(manifest, manifest_pin, budgets):
    """Make paired chronological session instructions with equal ceilings."""
    check_pin(manifest, manifest_pin)
    score.validate_manifest(manifest, manifest_pin)
    if not isinstance(manifest, dict) or set(manifest) != {"format", "histories"}:
        raise Invalid("invalid manifest")
    if manifest["format"] != "hypertrial-calibration-manifest/1":
        raise Invalid("invalid manifest format")
    obj(budgets, {"microdollars", "owner_seconds"}, "synthetic-calibration-budget/1")
    for key in ("microdollars", "owner_seconds"):
        natural(budgets[key])
    histories = manifest["histories"]
    if not isinstance(histories, list) or len(histories) != 2:
        raise Invalid("two histories required")
    runs = []
    seen = set()
    for history in histories:
        if not isinstance(history, dict) or set(history) != {"id", "revisions", "questions"}:
            raise Invalid("invalid history")
        name = ident(history["id"])
        if name in seen:
            raise Invalid("duplicate history")
        seen.add(name)
        revisions, questions = history["revisions"], history["questions"]
        if not isinstance(revisions, list) or len(revisions) != 7:
            raise Invalid("seven revisions required")
        if not isinstance(questions, list) or len(questions) != 4:
            raise Invalid("four questions required")
        for i, rev in enumerate(revisions):
            if (
                not isinstance(rev, dict)
                or rev.get("change") != i
                or type(rev.get("change")) is not int
            ):
                raise Invalid("revisions must be ordered")
            if not isinstance(rev.get("revision"), str) or not re.fullmatch(
                r"[0-9a-f]{40,64}", rev["revision"]
            ):
                raise Invalid("invalid revision pin")
        if len({r["revision"] for r in revisions}) != 7:
            raise Invalid("duplicate revision pin")
        for i, question in enumerate(questions, 3):
            if (
                not isinstance(question, dict)
                or type(question.get("change")) is not int
                or question["change"] != i
            ):
                raise Invalid("questions must be ordered")
            ident(question.get("id"))
        for repeat in (1, 2):
            for workflow in ("baseline", "hypertrial"):
                sessions = []
                for i, rev in enumerate(revisions):
                    sessions.append(
                        {
                            "kind": "base" if i == 0 else "review",
                            "change": i,
                            "revision": rev["revision"],
                            "budget": {k: budgets[k] for k in ("microdollars", "owner_seconds")},
                        }
                    )
                    if i >= 3:
                        sessions.append(
                            {
                                "kind": "answer",
                                "change": i,
                                "revision": rev["revision"],
                                "question": questions[i - 3]["id"],
                                "budget": {
                                    k: budgets[k] for k in ("microdollars", "owner_seconds")
                                },
                            }
                        )
                runs.append(
                    {"history": name, "repeat": repeat, "workflow": workflow, "sessions": sessions}
                )
    return {
        "format": "synthetic-calibration-schedule/1",
        "synthetic": True,
        "manifest_sha256": manifest_pin,
        "runs": runs,
    }


def assign(schedule, manifest, manifest_pin, budgets, session_ids):
    """Bind private session IDs to the independently pinned plan before collection."""
    expected = plan(manifest, manifest_pin, budgets)
    if encoded(schedule) != encoded(expected):
        raise Invalid("schedule differs from the registered plan")
    if not isinstance(session_ids, list):
        raise Invalid("session IDs must be an array")
    ids = [ident(sid) for sid in session_ids]
    sessions = [(run, session) for run in schedule["runs"] for session in run["sessions"]]
    if len(ids) != len(sessions) or len(set(ids)) != len(ids):
        raise Invalid("one unique session ID is required for every scheduled slot")
    slots = [
        {
            "manifest_sha256": manifest_pin,
            "history": run["history"],
            "workflow": run["workflow"],
            "repeat": run["repeat"],
            "kind": session["kind"],
            "change": session["change"],
            "revision": session["revision"],
            "session": sid,
        }
        for (run, session), sid in zip(sessions, ids, strict=True)
    ]
    return {
        "format": "synthetic-calibration-assignments/1",
        "synthetic": True,
        "schedule_sha256": digest(schedule),
        "slots": slots,
    }


def accounting(schedule, schedule_pin, manifest, manifest_pin, budgets, ledger):
    """Reconcile one recorded synthetic charge for each planned session."""
    check_pin(schedule, schedule_pin)
    if schedule != plan(manifest, manifest_pin, budgets):
        raise Invalid("schedule does not match independently pinned plan")
    obj(schedule, {"manifest_sha256", "runs"}, "synthetic-calibration-schedule/1")
    obj(ledger, {"schedule_sha256", "sessions"}, "synthetic-calibration-ledger/1")
    if ledger["schedule_sha256"] != digest(schedule):
        raise Invalid("ledger names a different schedule")
    if not isinstance(schedule["runs"], list) or not isinstance(ledger["sessions"], list):
        raise Invalid("runs and sessions must be arrays")
    planned = {}
    for run in schedule["runs"]:
        if not isinstance(run, dict) or set(run) != {"history", "repeat", "workflow", "sessions"}:
            raise Invalid("invalid run")
        if (
            run["workflow"] not in ("baseline", "hypertrial")
            or type(run["repeat"]) is not int
            or run["repeat"] not in (1, 2)
        ):
            raise Invalid("invalid run identity")
        ident(run["history"])
        if not isinstance(run["sessions"], list):
            raise Invalid("invalid sessions")
        for index, session in enumerate(run["sessions"]):
            key = (run["history"], run["workflow"], run["repeat"], index)
            if (
                key in planned
                or not isinstance(session, dict)
                or not isinstance(session.get("budget"), dict)
            ):
                raise Invalid("duplicate or invalid session")
            budget = session["budget"]
            if set(budget) != {"microdollars", "owner_seconds"}:
                raise Invalid("invalid session budget")
            planned[key] = {k: natural(budget[k]) for k in budget}
    actual = {}
    totals = {w: {"microdollars": 0, "owner_seconds": 0} for w in ("baseline", "hypertrial")}
    exceeded = []
    for session in ledger["sessions"]:
        if not isinstance(session, dict) or set(session) != {
            "history",
            "workflow",
            "repeat",
            "index",
            "microdollars",
            "owner_seconds",
            "complete",
        }:
            raise Invalid("invalid charge")
        if (
            type(session["repeat"]) is not int
            or type(session["index"]) is not int
            or type(session["complete"]) is not bool
        ):
            raise Invalid("invalid charge identity or completion")
        key = (session["history"], session["workflow"], session["repeat"], session["index"])
        if key not in planned or key in actual:
            raise Invalid("unknown or duplicate charge")
        actual[key] = session
        for field in ("microdollars", "owner_seconds"):
            value = natural(session[field])
            totals[session["workflow"]][field] += value
            if value > planned[key][field]:
                exceeded.append(
                    {
                        "history": key[0],
                        "workflow": key[1],
                        "repeat": key[2],
                        "index": key[3],
                        "field": field,
                    }
                )
    missing = len(planned) - len(actual)
    incomplete = sum(not row["complete"] for row in actual.values())
    return {
        "format": "synthetic-calibration-accounting/1",
        "synthetic": True,
        "schedule_sha256": digest(schedule),
        "ledger_sha256": digest(ledger),
        "missing_sessions": missing,
        "incomplete_sessions": incomplete,
        "exceeded": exceeded,
        "totals": totals,
        "complete_within_caps": missing == 0 and incomplete == 0 and not exceeded,
    }


def blind(items, salt):
    """Produce a sheet with opaque IDs and no study-arm fields."""
    obj(items, {"findings"}, "synthetic-calibration-findings/1")
    ident(salt)
    if not isinstance(items["findings"], list) or not items["findings"]:
        raise Invalid("findings required")
    rows = []
    seen = set()
    for finding in items["findings"]:
        if not isinstance(finding, dict) or set(finding) != {"id", "text"}:
            raise Invalid("finding fields must contain only id and text")
        name = ident(finding["id"])
        if name in seen or not isinstance(finding["text"], str) or not finding["text"].strip():
            raise Invalid("invalid finding")
        seen.add(name)
        rows.append(
            {
                "id": hashlib.sha256((salt + "\0" + name).encode()).hexdigest(),
                "text": finding["text"],
            }
        )
    rows.sort(key=lambda row: row["id"])
    return {"format": "synthetic-calibration-sheet/1", "synthetic": True, "findings": rows}


def sheet_ids(sheet):
    obj(sheet, {"findings"}, "synthetic-calibration-sheet/1")
    rows = sheet["findings"]
    if not isinstance(rows, list) or not rows:
        raise Invalid("empty sheet")
    for row in rows:
        if (
            not isinstance(row, dict)
            or set(row) != {"id", "text"}
            or not isinstance(row["id"], str)
            or not re.fullmatch(r"[0-9a-f]{64}", row["id"])
            or not isinstance(row["text"], str)
            or not row["text"].strip()
        ):
            raise Invalid("invalid sheet")
    ids = [r["id"] for r in rows]
    if len(ids) != len(set(ids)):
        raise Invalid("duplicate sheet ids")
    return set(ids)


def marks(artifact, pin, sheet, expected):
    check_pin(artifact, pin)
    obj(artifact, {"marker", "sheet_sha256", "marks"}, "synthetic-calibration-marks/1")
    marker = ident(artifact["marker"])
    if artifact["sheet_sha256"] != digest(sheet) or not isinstance(artifact["marks"], dict):
        raise Invalid("marks name a different sheet")
    values = artifact["marks"]
    if set(values) != expected or any(type(value) is not bool for value in values.values()):
        raise Invalid("marks do not match the required findings")
    return marker, values


def compare(sheet, first, first_pin, second, second_pin):
    ids = sheet_ids(sheet)
    a, av = marks(first, first_pin, sheet, ids)
    b, bv = marks(second, second_pin, sheet, ids)
    if a == b:
        raise Invalid("markers must have distinct identifiers")
    disputed = {k for k in ids if av[k] != bv[k]}
    return {
        "format": "synthetic-calibration-disputes/1",
        "synthetic": True,
        "sheet_sha256": digest(sheet),
        "first_sha256": first_pin,
        "second_sha256": second_pin,
        "findings": [r for r in sheet["findings"] if r["id"] in disputed],
    }


def settle(sheet, first, first_pin, second, second_pin, third, third_pin):
    comparison = compare(sheet, first, first_pin, second, second_pin)
    ids = {r["id"] for r in comparison["findings"]}
    if not ids:
        if third is not None or third_pin is not None:
            raise Invalid("settlement is not required")
        values = {}
    else:
        if third is None:
            raise Invalid("disputes require settlement")
        actor, values = marks(third, third_pin, comparison, ids)
        if actor in (first["marker"], second["marker"]):
            raise Invalid("settler must have a distinct identifier")
    return {
        "format": "synthetic-calibration-settled/1",
        "synthetic": True,
        "sheet_sha256": digest(sheet),
        "first_sha256": first_pin,
        "second_sha256": second_pin,
        "third_sha256": third_pin,
        "marks": dict(
            sorted(({k: v for k, v in first["marks"].items() if k not in ids} | values).items())
        ),
    }


def baseline(first, second):
    for item in (first, second):
        obj(
            item,
            {"input_sha256", "config_sha256", "output_sha256", "complete"},
            "synthetic-baseline-receipt/1",
        )
        if type(item["complete"]) is not bool:
            raise Invalid("completion flag required")
        for key in ("input_sha256", "config_sha256", "output_sha256"):
            if not isinstance(item[key], str) or not re.fullmatch(r"[0-9a-f]{64}", item[key]):
                raise Invalid("invalid receipt digest")
    return {
        "format": "synthetic-baseline-comparison/1",
        "synthetic": True,
        "first_sha256": digest(first),
        "second_sha256": digest(second),
        "matching_recorded_bytes": all(
            first[k] == second[k] for k in ("input_sha256", "config_sha256", "output_sha256")
        )
        and first["complete"]
        and second["complete"],
    }


def report(data, manifest, pin, baseline_result, settled):
    obj(data, {"study"}, "synthetic-calibration-study/1")
    study = data["study"]
    obj(
        baseline_result,
        {"first_sha256", "second_sha256", "matching_recorded_bytes"},
        "synthetic-baseline-comparison/1",
    )
    obj(
        settled,
        {"sheet_sha256", "first_sha256", "second_sha256", "third_sha256", "marks"},
        "synthetic-calibration-settled/1",
    )
    for pin_value in (
        baseline_result["first_sha256"],
        baseline_result["second_sha256"],
        settled["sheet_sha256"],
        settled["first_sha256"],
        settled["second_sha256"],
    ):
        if not isinstance(pin_value, str) or not re.fullmatch(r"[0-9a-f]{64}", pin_value):
            raise Invalid("missing evidence pin")
    third = settled["third_sha256"]
    if third is not None and (
        not isinstance(third, str) or not re.fullmatch(r"[0-9a-f]{64}", third)
    ):
        raise Invalid("invalid settlement pin")
    entries = settled["marks"]
    if (
        not isinstance(entries, dict)
        or not entries
        or any(
            not isinstance(k, str) or not re.fullmatch(r"[0-9a-f]{64}", k) or type(v) is not bool
            for k, v in entries.items()
        )
    ):
        raise Invalid("missing or invalid settled marks")
    if baseline_result["matching_recorded_bytes"] is not True:
        raise Invalid("baseline replay is incomplete or different")
    try:
        result = score.score(study, manifest, pin)
    except score.Incomplete as exc:
        result = {
            "outcome": "inconclusive",
            "reason": str(exc),
            "full_benchmark_blocked_by_result": False,
        }
    return {
        "format": "synthetic-calibration-report/1",
        "synthetic": True,
        "study_sha256": digest(data),
        "manifest_sha256": pin,
        "baseline_sha256": digest(baseline_result),
        "settled_sha256": digest(settled),
        "calibration": result,
        "owner_release_decision": "not assessed",
        "limitations": [
            "synthetic rehearsal only",
            "marks and replay receipts are not linked to the scorer inputs",
            "independence and provenance require external verification",
            "matching recorded bytes do not establish model determinism",
        ],
    }


def strict_pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise Invalid("duplicate JSON key")
        result[key] = value
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "operation",
        choices=[
            "plan",
            "assign",
            "accounting",
            "blind",
            "compare",
            "settle",
            "baseline",
            "report",
        ],
    )
    parser.add_argument(
        "arguments",
        nargs="+",
        help="JSON file paths and digest or salt arguments in function order",
    )
    args = parser.parse_args(argv)
    signatures = {
        "plan": (True, False, True),
        "assign": (True, True, False, True, True),
        "accounting": (True, False, True, False, True, True),
        "blind": (True, False),
        "compare": (True, True, False, True, False),
        "settle": (True, True, False, True, False, True, False),
        "baseline": (True, True),
        "report": (True, True, False, True, True),
    }
    try:
        signature = signatures[args.operation]
        if len(args.arguments) != len(signature):
            raise Invalid("incorrect argument count")
        values = []
        for path, is_file in zip(args.arguments, signature, strict=True):
            if is_file and path == "none" and args.operation == "settle":
                values.append(None)
            elif is_file:
                with open(path, encoding="utf-8") as source:
                    values.append(json.load(source, object_pairs_hook=strict_pairs))
            else:
                values.append(None if path == "none" and args.operation == "settle" else path)
        print(json.dumps(globals()[args.operation](*values), sort_keys=True))
    except (Invalid, score.Invalid, OSError, ValueError, TypeError, KeyError) as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
