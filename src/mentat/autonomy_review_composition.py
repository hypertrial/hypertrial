"""Reconstruct review correspondence from durable reviews and Git, never agent receipts."""

import hashlib
import json
from pathlib import Path
from typing import Any

from . import autonomy_final_review, autonomy_source_corrections, gitio
from .autonomy_runtime import git, git_paths
from .autonomy_spec_scope import FAS_PATH, digest
from .project import safe_relative_path


def inventory(repo: Path, revision: str) -> list[dict]:
    """Account for every tracked surface without calling it specified or proved."""
    result = []
    paths = git_paths(repo, "ls-tree", "-r", "--name-only", "-z", revision)
    for path in paths:
        category = "application"
        if path.startswith(("tests/", "test_", "scripts/", ".github/")):
            category = "verification-infrastructure"
        elif path.startswith(("docs/", "openspec/", ".mentat/")) or path.endswith(".md"):
            category = "specification"
        result.append(
            {"path": path, "category": category, "status": "unmapped", "revision": revision}
        )
    return result


def canonical_diff(repo: Path, base: str, head: str) -> bytes:
    """Canonical Git patch bytes bound to the reviewed commit pair."""
    return gitio.run(
        repo,
        "-c",
        "core.hooksPath=/dev/null",
        "diff",
        "--binary",
        "--no-ext-diff",
        "--no-textconv",
        base,
        head,
        limit=1_000_000,
    )


def review_records(controller: Any, rev: str) -> dict[str, dict[str, dict]]:
    paths = {x["path"] for x in inventory(controller.repo, rev)}
    fas = json.loads(gitio.read_file(controller.repo, rev, FAS_PATH)) if FAS_PATH in paths else {}
    result = {}
    for collection in ("requirements", "claims", "surfaces"):
        items = fas.get(collection, [])
        field = "path" if collection == "surfaces" else "id"
        if not isinstance(items, list):
            raise ValueError("invalid specification review records")
        mapping = {}
        for item in items:
            if (
                not isinstance(item, dict)
                or not isinstance(item.get(field), str)
                or item[field] in mapping
            ):
                raise ValueError("ambiguous specification review records")
            mapping[item[field]] = item
        result[collection] = mapping
    return result


def review_blob(controller: Any, rev: str, path: str) -> str:
    safe_relative_path(path)
    return hashlib.sha256(gitio.read_file(controller.repo, rev, path)).hexdigest()


def check_sibling_specification(controller: Any, head: str, revision: str, common: str) -> None:
    # A sibling review cannot authorize the candidate, but its accepted
    # specification changes must not disappear during a concurrent repair.
    old, sibling, candidate = (controller._review_records(rev) for rev in (common, head, revision))
    for collection in ("requirements", "claims", "surfaces"):
        for key in set(old[collection]) | set(sibling[collection]):
            if old[collection].get(key) != sibling[collection].get(key) and sibling[
                collection
            ].get(key) != candidate[collection].get(key):
                raise ValueError("accepted sibling specification requires reconciliation")
    sibling_paths = {x["path"] for x in inventory(controller.repo, head)}
    candidate_paths = {x["path"] for x in inventory(controller.repo, revision)}
    for path in git_paths(
        controller.repo,
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        common,
        head,
    ):
        if not path.startswith("openspec/specs/"):
            continue
        sibling_blob = controller._review_blob(head, path) if path in sibling_paths else None
        candidate_blob = controller._review_blob(revision, path) if path in candidate_paths else None
        if sibling_blob != candidate_blob:
            raise ValueError("accepted sibling CAS requires reconciliation")


def review_composition(controller: Any, revision: str) -> dict:
    """Reconstruct correspondence evidence from durable reviews and Git, never agent receipts."""
    assert controller.session_id
    snapshot = controller.store.snapshot(controller.session_id)
    base = snapshot["session"]["base"]
    jobs = {j["id"]: j for j in snapshot["jobs"]}
    decisions = {d["id"]: d for d in snapshot["decisions"]}
    events = [e["payload"] for e in snapshot["events"] if e["kind"] == "fas_reviewed"]
    covered: dict[str, dict[str, str]] = {k: {} for k in ("requirements", "claims", "surfaces")}
    cas: dict[str, str | None] = {}
    sources: dict[str, str] = {}
    cohorts = []
    excluded_heads = []
    checkpoint = base

    records = controller._review_records
    blob = controller._review_blob

    def ancestor(older: str, newer: str) -> None:
        if git(controller.repo, "merge-base", older, newer) != older:
            raise ValueError("specification review checkpoint is not an ancestor")

    for event in events:
        head = event.get("head")
        if not isinstance(head, str):
            raise ValueError("invalid specification review checkpoint")
        common = git(controller.repo, "merge-base", head, revision)
        if common != head:
            controller._check_sibling_specification(head, revision, common)
            excluded_heads.append(head)
            continue  # A sibling review cannot confer correspondence on this candidate.
        ids = event.get("decision_ids")
        if not isinstance(ids, list) or len(ids) < 2 or len(set(ids)) != len(ids):
            raise ValueError("invalid specification review receipt")
        ancestor(checkpoint, head)
        ds = [decisions.get(i) for i in ids]
        if any(not isinstance(d, dict) for d in ds):
            raise ValueError("missing specification review decision")
        ds = [d for d in ds if isinstance(d, dict)]
        review_jobs = [jobs.get(d["job_id"]) for d in ds]
        if any(not isinstance(j, dict) or j.get("status") != "succeeded" for j in review_jobs):
            raise ValueError("missing successful specification review job")
        review_jobs = [j for j in review_jobs if isinstance(j, dict)]
        first = review_jobs[0]["payload"]
        proposal = first.get("proposal", {})
        parent = proposal.get("parent")
        if not isinstance(parent, str):
            raise ValueError("specification review lacks base")
        ancestor(base, parent)
        ancestor(parent, head)
        diff_digest = hashlib.sha256(canonical_diff(controller.repo, parent, head)).hexdigest()
        cohort = first.get("review_cohort")
        reviewers = set()
        for d, j in zip(ds, review_jobs, strict=True):
            payload, outcome = j["payload"], j.get("outcome") or {}
            if (
                payload.get("kind") != "review_spec"
                or payload.get("proposal") != proposal
                or payload.get("review_cohort") != cohort
                or payload.get("correspondence_refresh") != first.get("correspondence_refresh")
                or controller._review_cohort("review_spec", proposal, payload, None, None) != cohort
                or not cohort
                or d.get("review_cohort") != cohort
                or d.get("review_kind") != "review_spec"
                or d.get("status") != "passed"
                or d.get("decision") != "accept"
                or d.get("base") != base
                or d.get("head") != head
                or d.get("diff_digest") != diff_digest
                or proposal.get("head") != head
                or proposal.get("diff_digest") != diff_digest
                or outcome.get("status") != "succeeded"
                or outcome.get("head") != head
                or outcome.get("diff_digest") != diff_digest
                or outcome.get("author_id") != d.get("reviewer_id")
                or (outcome.get("result") or {}).get("decision") != "accept"
                or d.get("author_id") != proposal.get("author_id")
                or d.get("reviewer_id")
                in [proposal.get("author_id"), *proposal.get("prior_authors", [])]
            ):
                raise ValueError("inconsistent specification review receipt")
            reviewers.add(d.get("reviewer_id"))
        if len(reviewers) < 2 or None in reviewers or "" in reviewers:
            raise ValueError("specification review requires two independent reviewers")
        if controller._review_cohort("review_spec", proposal, first, None, None) != cohort:
            raise ValueError("invalid specification review cohort")
        before, after = records(parent), records(head)
        if event.get("claims") != {
            key: digest(value) for key, value in after["claims"].items()
        }:
            raise ValueError("specification review event does not match Git")
        changed_reqs = set()
        for collection in covered:
            for key in set(before[collection]) | set(after[collection]):
                old, new = before[collection].get(key), after[collection].get(key)
                if old != new:
                    if new is None:
                        raise ValueError("reviewed specification record was removed")
                    covered[collection][key] = digest(new)
                    if collection == "requirements":
                        changed_reqs.add(key)
                    elif collection == "claims":
                        changed_reqs.update(new.get("requirement_ids", []))
        for collection in ("requirements", "claims"):
            for key, record in after[collection].items():
                if before[collection].get(key) == record and not changed_reqs.intersection(
                    record.get("requirement_ids", [])
                ):
                    continue
                contract = record.get("formal_contract")
                if isinstance(contract, dict) and isinstance(contract.get("path"), str):
                    sources[contract["path"]] = blob(head, contract["path"])
                if before[collection].get(key) == record:
                    continue
                for citation in record.get("citations", []):
                    citation = (
                        citation.get("path", citation.get("url"))
                        if isinstance(citation, dict)
                        else citation
                    )
                    if not isinstance(citation, str) or not citation:
                        raise ValueError("invalid specification citation")
                    if citation.startswith(("http://", "https://")):
                        continue
                    path = autonomy_final_review.citation_path(
                        citation, {x["path"] for x in inventory(controller.repo, head)}
                    )
                    sources[path] = blob(head, path)
        changed_paths = set(
            git_paths(
                controller.repo,
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                parent,
                head,
            )
        )
        refresh = first.get("correspondence_refresh")
        if refresh is not None:
            drift = set(
                git_paths(
                    controller.repo,
                    "diff",
                    "--name-only",
                    "-z",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    checkpoint,
                    head,
                )
            )
            mapped = {
                path
                for path, surface in after["surfaces"].items()
                if surface.get("status") == "mapped"
            }
            if refresh != {"checkpoint": checkpoint, "source_paths": sorted(drift & mapped)}:
                raise ValueError("invalid specification source refresh")
            for path in refresh["source_paths"]:
                sources[path] = blob(head, path)
        for path, surface in after["surfaces"].items():
            if surface.get("status") == "mapped" and (
                before["surfaces"].get(path) != surface
                or path in changed_paths
                or changed_reqs.intersection(surface.get("requirement_ids", []))
            ):
                sources[path] = blob(head, path)
        head_paths = {x["path"] for x in inventory(controller.repo, head)}
        for path in changed_paths:
            if path.startswith("openspec/specs/"):
                cas[path] = blob(head, path) if path in head_paths else None
        cohorts.append(
            {
                "head": head,
                "base": parent,
                "diff_digest": diff_digest,
                "decision_ids": ids,
                "reviewer_ids": sorted(reviewers),
            }
        )
        checkpoint = head

    # Reconstruct controller-created inventory rows from successful jobs,
    # including generations preceding a later repair and SCL checkpoint.
    def generation_rows(parent: str, head: str) -> set[str]:
        ancestor(parent, head)
        previous_paths = {x["path"] for x in inventory(controller.repo, parent)}
        next_paths = {x["path"] for x in inventory(controller.repo, head)}
        changed_paths = git_paths(
            controller.repo,
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            parent,
            head,
        )
        if any(
            path != FAS_PATH and not autonomy_source_corrections.allowed_path("generate_verification", path)
            for path in changed_paths
        ):
            raise ValueError("verification generation changed an unauthorized path")
        old_records, new_records = records(parent), records(head)
        added = next_paths - previous_paths - set(old_records["surfaces"])
        for path in added:
            if not autonomy_source_corrections.allowed_path("generate_verification", path) or new_records["surfaces"].get(
                path
            ) != {"path": path, "status": "unexamined", "requirement_ids": []}:
                raise ValueError("invalid controller inventory addition")
        for collection in covered:
            expected = dict(old_records[collection])
            if collection == "surfaces":
                expected.update({path: new_records[collection][path] for path in added})
            if expected != new_records[collection]:
                raise ValueError("verification generation changed specification records")
        return added

    controller_rows: set[str] = set()
    generations = []
    for candidate in snapshot["jobs"]:
        outcome = candidate.get("outcome") or {}
        parent, head = outcome.get("observed_source_revision"), outcome.get("head")
        if (
            candidate.get("status") != "succeeded"
            or candidate.get("payload", {}).get("kind") != "generate_verification"
            or outcome.get("status") != "succeeded"
            or not isinstance(parent, str)
            or not isinstance(head, str)
            or parent == head
        ):
            continue
        try:
            ancestor(head, revision)
        except (ValueError, RuntimeError):
            continue
        controller_rows.update(generation_rows(parent, head))
        generations.append((parent, head))
    cursor = checkpoint
    while cursor != revision:
        candidates = [head for parent, head in generations if parent == cursor]
        if len(candidates) != 1:
            raise ValueError("post-review inventory lacks unique controller generation")
        cursor = candidates[0]
    baseline, reviewed, current = records(base), records(checkpoint), records(revision)
    for collection in covered:
        for key, expected in covered[collection].items():
            if key not in reviewed[collection] or digest(reviewed[collection][key]) != expected:
                raise ValueError("reviewed specification record changed without review")
        for key in set(baseline[collection]) | set(reviewed[collection]):
            if baseline[collection].get(key) != reviewed[collection].get(key) and covered[
                collection
            ].get(key) != digest(reviewed[collection].get(key)):
                if not (
                    collection == "surfaces"
                    and key in controller_rows
                    and baseline[collection].get(key) is None
                    and reviewed[collection].get(key)
                    == {"path": key, "status": "unexamined", "requirement_ids": []}
                ):
                    raise ValueError("changed specification lacks correspondence review")
        for key in set(reviewed[collection]) | set(current[collection]):
            old, new = reviewed[collection].get(key), current[collection].get(key)
            if old == new:
                continue
            if not (
                collection == "surfaces"
                and old is None
                and new == {"path": key, "status": "unexamined", "requirement_ids": []}
                and key in controller_rows
            ):
                raise ValueError("specification changed after correspondence review")
    changed_cas = [
        p
        for p in git_paths(
            controller.repo,
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            base,
            checkpoint,
        )
        if p.startswith("openspec/specs/")
    ]
    for path in changed_cas:
        if path not in cas:
            raise ValueError("changed CAS lacks correspondence review")
    for path, expected in cas.items():
        paths = {x["path"] for x in inventory(controller.repo, revision)}
        if (blob(revision, path) if path in paths else None) != expected:
            raise ValueError("reviewed CAS changed after correspondence review")
    for path, expected in sources.items():
        if blob(revision, path) != expected:
            raise ValueError("reviewed source changed after correspondence review")
    if any(
        p.startswith("openspec/specs/")
        for p in git_paths(
            controller.repo,
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            checkpoint,
            revision,
        )
    ):
        raise ValueError("CAS changed after correspondence review")
    return {
        "checkpoint": checkpoint,
        "cohorts": cohorts,
        "excluded_sibling_heads": excluded_heads,
        "covered_records": covered,
        "cas_blobs_sha256": cas,
        "source_blobs_sha256": sources,
        "baseline": "unreviewed unless covered",
        "meaning": "reviewed correspondence, not proof",
    }


def review_cohort(
    controller: Any, kind: str, proposal: dict, payload: dict, check_id: str | None, check_key: str | None
) -> str:
    assert controller.session_id
    return digest(
        {
            "kind": kind,
            "proposal": proposal,
            "base": controller.store.session(controller.session_id)["base"],
            "targetfiles": payload.get("targetfiles"),
            "chunk": payload.get("chunk", 0),
            "batch_limit": payload.get("batch_limit"),
            "revisit_files": payload.get("revisit_files", []),
            **({"correspondence_refresh": payload["correspondence_refresh"]} if payload.get("correspondence_refresh") is not None else {}),
            "unavailable_files": payload.get("unavailable_files", []),
            **({"correction_scope": payload["correction_scope"]} if "correction_scope" in payload else {}),
            "check_evidence_id": check_id,
            "check_key": check_key,
            "authority_digest": controller.authority_digest,
            "tool_identity": controller.tool_identity,
            **({"human_feedback": payload["human_feedback"]} if "human_feedback" in payload else {}),
            **({"source_batch": payload["source_batch"]} if payload.get("source_batch") is not None else {}),
            **{key: payload[key] for key in ("source_cycle_id", "source_cycle_round", "source_epoch") if key in payload},
            **({"source_coverage": payload["source_coverage"]} if payload.get("source_coverage") is not None else {}),
        }
    )
