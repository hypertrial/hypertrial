"""Score fabricated matched replay judgments against pinned synthetic records."""

import hashlib
import json
import re
import sys


class Invalid(ValueError):
    """The submitted records cannot represent the registered replay."""


ARMS = ("G1", "G2", "G3", "G4")
COMPONENTS = ("setup", "maintenance", "provider", "failures", "retries", "compute", "human_review")
FILES = {"types.go", "literals.go", "transforms.go", "partitions.go", "schema.go"}
JUDGMENTS = {"confirmed", "false", "unresolved"}


def exact(obj, keys, label):
    if not isinstance(obj, dict) or set(obj) != set(keys):
        raise Invalid(f"{label} has missing or extra fields")


def name(value, label):
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", value):
        raise Invalid(f"invalid {label}")
    return value


def sha(value, label, pattern=r"[0-9a-f]{64}"):
    if not isinstance(value, str) or not re.fullmatch(pattern, value):
        raise Invalid(f"invalid {label}")
    return value


def integer(value, label):
    if type(value) is not int or value < 0:
        raise Invalid(f"invalid {label}")
    return value


def flag(value, label):
    if type(value) is not bool:
        raise Invalid(f"invalid {label}")
    return value


def pin(value):
    return hashlib.sha256(
        json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()
    ).hexdigest()


def registration(manifest, supplied_pin):
    exact(
        manifest,
        {
            "format",
            "synthetic",
            "sampling_rule_sha256",
            "bugfix_range",
            "seed",
            "source_sha256",
            "rates_sha256",
            "arms",
            "pull_requests",
            "causes",
        },
        "registration",
    )
    if (
        manifest["format"] != "hypertrial-replay-registration/1"
        or manifest["synthetic"] is not True
    ):
        raise Invalid("only synthetic registrations are supported")
    sha(supplied_pin, "registration digest")
    if pin(manifest) != supplied_pin:
        raise Invalid("registration digest mismatch")
    for key in ("sampling_rule_sha256", "source_sha256", "rates_sha256"):
        sha(manifest[key], key)
    name(manifest["seed"], "sampling seed")
    exact(manifest["arms"], ARMS, "registered arms")
    for arm in ARMS:
        config = manifest["arms"][arm]
        exact(
            config,
            {"budget_microdollars", "agent_sha256", "source_sha256", "exposure_reviewed"},
            "arm",
        )
        integer(config["budget_microdollars"], "budget")
        sha(config["agent_sha256"], "agent digest")
        if config["source_sha256"] != manifest["source_sha256"]:
            raise Invalid("arms must have the same registered source")
        flag(config["exposure_reviewed"], "exposure review")
    if len({manifest["arms"][a]["budget_microdollars"] for a in ("G2", "G3", "G4")}) != 1:
        raise Invalid("G2 through G4 budgets must match")
    if manifest["arms"]["G3"]["agent_sha256"] != manifest["arms"]["G4"]["agent_sha256"]:
        raise Invalid("G3 and G4 must use the same registered agent")
    prs = manifest["pull_requests"]
    if not isinstance(prs, list) or not 20 <= len(prs) <= 30:
        raise Invalid("register 20 to 30 pull requests")
    exact(manifest["bugfix_range"], {"min", "max"}, "bugfix range")
    minimum = integer(manifest["bugfix_range"]["min"], "minimum bugfix count")
    maximum = integer(manifest["bugfix_range"]["max"], "maximum bugfix count")
    # The synthetic protocol interprets roughly half as 40–60%. The
    # registered bounds may be narrower but must include the halfway point.
    if not (
        minimum >= (2 * len(prs) + 4) // 5
        and minimum <= len(prs) // 2
        and maximum >= (len(prs) + 1) // 2
        and maximum <= 3 * len(prs) // 5
    ):
        raise Invalid("bugfix range must include half and stay within 40–60 percent")
    revisions = set()
    bugfixes = 0
    for pr in prs:
        exact(pr, {"revision", "files", "bugfix"}, "pull request")
        rev = sha(pr["revision"], "revision", r"[0-9a-f]{40,64}")
        if rev in revisions:
            raise Invalid("duplicate revision")
        revisions.add(rev)
        if (
            not isinstance(pr["files"], list)
            or not pr["files"]
            or any(not isinstance(f, str) or f not in FILES for f in pr["files"])
        ):
            raise Invalid("invalid registered file list")
        if len(set(pr["files"])) != len(pr["files"]):
            raise Invalid("duplicate file")
        bugfixes += flag(pr["bugfix"], "bugfix")
    if not isinstance(manifest["causes"], list):
        raise Invalid("causes must be an array")
    causes = {}
    for cause in manifest["causes"]:
        exact(cause, {"id", "active_revisions"}, "cause")
        cid = name(cause["id"], "cause id")
        active = cause["active_revisions"]
        if cid in causes or not isinstance(active, list) or not active:
            raise Invalid("invalid or duplicate cause")
        if any(not isinstance(rev, str) or rev not in revisions for rev in active) or len(
            set(active)
        ) != len(active):
            raise Invalid("cause names invalid active revisions")
        causes[cid] = set(active)
    return revisions, causes, bugfixes, minimum <= bugfixes <= maximum


def compare(detected, false_counts, costs, uncertain):
    outputs = {}
    g4 = detected["G4"]
    joint = g4 - (detected["G2"] | detected["G3"])
    for other in ("G2", "G3"):
        other_set = detected[other]
        won = len(g4 - other_set)
        lost = len(other_set - g4)
        price_ok = None
        if len(g4) and len(other_set):
            price_ok = costs["G4"] * len(other_set) <= costs[other] * len(g4)
        passes = (
            None
            if uncertain or price_ok is None
            else (won > lost and false_counts["G4"] <= false_counts[other] and price_ok)
        )
        outputs[other] = {
            "shared": len(g4 & other_set),
            "g4_exclusive": won,
            "other_exclusive": lost,
            "false_findings_ok": false_counts["G4"] <= false_counts[other],
            "cost_per_confirmed_bug_ok": price_ok if not uncertain else None,
            "passes": passes,
        }
    decision = (
        "inconclusive"
        if uncertain or any(v["passes"] is None for v in outputs.values())
        else ("pass" if joint and all(v["passes"] for v in outputs.values()) else "fail")
    )
    return {"decision": decision, "joint_g4_exclusive": len(joint), "comparisons": outputs}


def score(study, manifest, supplied_pin):
    revisions, causes, bugfixes, sample_valid = registration(manifest, supplied_pin)
    exact(
        study,
        {
            "format",
            "synthetic",
            "registration_sha256",
            "methods_valid",
            "independent_blind_judges",
            "owner_blinded",
            "g4_deep_sweeps",
            "reports",
            "costs",
            "metrics",
            "workflow_complete",
            "causes_finalized",
        },
        "study",
    )
    if study["format"] != "hypertrial-replay-synthetic/2" or study["synthetic"] is not True:
        raise Invalid("only synthetic studies are supported")
    if sha(study["registration_sha256"], "study registration digest") != supplied_pin:
        raise Invalid("study registration digest mismatch")
    attestations = [
        flag(study[k], k) for k in ("methods_valid", "independent_blind_judges", "owner_blinded")
    ]
    exact(study["workflow_complete"], ARMS, "workflow completion")
    complete_flags = [flag(study["workflow_complete"][arm], "workflow completion") for arm in ARMS]
    causes_finalized = flag(study["causes_finalized"], "cause inventory finalization")
    conditions = all(attestations) and all(complete_flags) and causes_finalized and sample_valid
    if not isinstance(study["g4_deep_sweeps"], list) or any(
        not isinstance(x, str) for x in study["g4_deep_sweeps"]
    ):
        raise Invalid("invalid G4 sweep list")
    if len(set(study["g4_deep_sweeps"])) != len(study["g4_deep_sweeps"]) or not set(
        study["g4_deep_sweeps"]
    ).issubset({"start", "middle", "end"}):
        raise Invalid("unknown or duplicate sweep")
    conditions = conditions and set(study["g4_deep_sweeps"]) == {"start", "middle", "end"}
    conditions = conditions and all(manifest["arms"][a]["exposure_reviewed"] for a in ARMS)
    exact(study["costs"], ARMS, "costs")
    costs = {}
    overhead = {}
    for arm in ARMS:
        item = study["costs"][arm]
        exact(item, {"workflow", "study_overhead"}, "arm cost")
        exact(item["workflow"], COMPONENTS, "workflow cost")
        costs[arm] = sum(integer(item["workflow"][c], c) for c in COMPONENTS)
        overhead[arm] = integer(item["study_overhead"], "study overhead")
        if arm != "G1" and costs[arm] > manifest["arms"][arm]["budget_microdollars"]:
            conditions = False
    exact(study["metrics"], ARMS, "metrics")
    metrics = {}
    fields = (
        "review_seconds",
        "latency_seconds",
        "orphaned_claims",
        "approvals_retained",
        "approvals_total",
        "actions",
    )
    for arm in ARMS:
        item = study["metrics"][arm]
        exact(item, fields, "arm metrics")
        metrics[arm] = {
            field: None if item[field] is None else integer(item[field], field) for field in fields
        }
        retained, total = metrics[arm]["approvals_retained"], metrics[arm]["approvals_total"]
        if retained is not None and total is not None and retained > total:
            raise Invalid("retained approvals exceed total approvals")
        metrics[arm]["approval_retention"] = (
            None
            if retained is None or total in (None, 0)
            else {"retained": retained, "total": total}
        )
    if not isinstance(study["reports"], list):
        raise Invalid("reports must be an array")
    detected = {arm: set() for arm in ARMS}
    strict = {arm: set() for arm in ARMS}
    false_counts = dict.fromkeys(ARMS, 0)
    unresolved = dict.fromkeys(ARMS, 0)
    stale = dict.fromkeys(ARMS, 0)
    report_ids = set()
    for report in study["reports"]:
        exact(
            report,
            {
                "id",
                "arm",
                "revision",
                "cause",
                "reproducible",
                "delegated",
                "judgments",
                "owner_settlement",
            },
            "report",
        )
        rid = name(report["id"], "report id")
        if rid in report_ids:
            raise Invalid("duplicate report id")
        report_ids.add(rid)
        arm, rev, cause = report["arm"], report["revision"], report["cause"]
        if (
            not isinstance(arm, str)
            or arm not in ARMS
            or not isinstance(rev, str)
            or rev not in revisions
        ):
            raise Invalid("report is outside registered scope")
        if cause is not None and (not isinstance(cause, str) or cause not in causes):
            raise Invalid("report names unknown cause")
        reproducible = flag(report["reproducible"], "reproducibility")
        delegated = flag(report["delegated"], "delegation")
        judgments = report["judgments"]
        if (
            not isinstance(judgments, list)
            or len(judgments) != 2
            or any(not isinstance(j, str) or j not in JUDGMENTS for j in judgments)
        ):
            raise Invalid("exactly two judgments are required")
        settle = report["owner_settlement"]
        if settle is not None and (not isinstance(settle, str) or settle not in JUDGMENTS):
            raise Invalid("invalid owner settlement")
        if judgments[0] == judgments[1] and judgments[0] != "unresolved":
            if settle is not None:
                raise Invalid("owner settlement is reserved for disagreements")
            verdict = judgments[0]
        else:
            verdict = settle or "unresolved"
        if verdict == "unresolved":
            unresolved[arm] += 1
        elif verdict == "false":
            false_counts[arm] += 1
        elif cause is None or not reproducible:
            raise Invalid("a confirmed finding needs a registered reproducible cause")
        elif rev not in causes[cause]:
            stale[arm] += 1
            false_counts[arm] += 1
        else:
            detected[arm].add(cause)
            if not delegated:
                strict[arm].add(cause)
    uncertain = not conditions or sum(unresolved.values()) > 0
    base = compare(detected, false_counts, costs, uncertain)
    sensitivity = compare(strict, false_counts, costs, uncertain)
    ratios = {
        arm: None
        if uncertain or not detected[arm]
        else {"microdollars": costs[arm], "confirmed_bugs": len(detected[arm])}
        for arm in ARMS
    }
    patterns = {}
    for cause in causes:
        pattern = "+".join(a for a in ARMS if cause in detected[a]) or "missed_by_all"
        patterns[pattern] = patterns.get(pattern, 0) + 1
    return {
        "format": "hypertrial-replay-synthetic-result/2",
        "registration_sha256": supplied_pin,
        "synthetic": True,
        "registered_pull_requests": len(revisions),
        "registered_bugfixes": bugfixes,
        "bugfix_sample_within_registered_range": sample_valid,
        "registered_causes": len(causes),
        "methods_established": conditions,
        "unresolved_reports": unresolved,
        "stale_confirmations": stale,
        "workflow_microdollars": costs,
        "study_overhead_microdollars": overhead,
        "cost_per_confirmed_bug": ratios,
        "metrics": metrics,
        "detection_patterns": patterns,
        "false_findings": false_counts,
        "detected": {a: sorted(detected[a]) for a in ARMS},
        "missed": {a: sorted(set(causes) - detected[a]) for a in ARMS},
        "comparison": base,
        "without_delegated_approvals": sensitivity,
    }


def no_duplicates(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise Invalid("duplicate JSON key")
        obj[key] = value
    return obj


def main(argv):
    if len(argv) != 4:
        raise Invalid("usage: score.py STUDY REGISTRATION REGISTRATION_SHA256")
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
