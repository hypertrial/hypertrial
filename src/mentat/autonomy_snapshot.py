"""Source-claim projection of an autonomy snapshot against reviewed contracts."""

import copy

from .autonomy_spec_scope import digest


def project_snapshot(snapshot: dict, *, identity: dict | None = None) -> dict:
    """Derive conditional source claims from reviewed contracts and exact-head evidence."""
    projected = copy.deepcopy(snapshot)
    session = projected["session"]
    stale = session.get("status") == "invalidated"
    events = projected.get("events", [])
    reviewed = [e["payload"] for e in events if e.get("kind") == "fas_reviewed"]
    scopes = [e["payload"] for e in events if e.get("kind") == "claim_source_scope"]
    config_checks = session.get("policy", {}).get("source_checks", [])
    evidence = {e.get("id"): e for e in projected.get("evidence", [])}
    scopes_by_claim: dict = {}
    for scope in scopes:
        ev = evidence.get(scope.get("evidence_id"))
        if isinstance(ev, dict):
            scopes_by_claim.setdefault(ev.get("claim_id"), []).append(scope)
    reviewed_claims = {
        (review.get("head"), claim_id, claim_digest)
        for review in reviewed
        for claim_id, claim_digest in review.get("claims", {}).items()
    }
    final_jobs = [
        j
        for j in projected.get("jobs", [])
        if j.get("payload", {}).get("kind") in {"pre_review_checks", "final_checks"}
    ]
    latest_head = (
        final_jobs[-1]["payload"].get("target_head")
        if final_jobs
        else (scopes[-1].get("head") if scopes else None)
    )
    for claim in projected.get("claims", []):
        is_stale_claim = claim.get("freshness") == "stale"
        claim_digest = digest({k: v for k, v in claim.items() if k != "freshness"})
        declared = claim.get("status", "unattempted")
        claim["declared_status"] = declared
        claim["status"] = (
            declared
            if declared in {"unattempted", "unsupported", "inconclusive"}
            else "unattempted"
        )
        claim["evidence_ids"] = []
        contract = claim.get("formal_contract")
        if (
            stale
            or is_stale_claim
            or not isinstance(contract, dict)
            or not isinstance(identity, dict)
        ):
            continue
        matched = []
        unproved = []
        for scope in scopes_by_claim.get(claim.get("id"), []):
            if scope.get("head") != latest_head:
                continue
            ev = evidence.get(scope.get("evidence_id"))
            if (
                not isinstance(ev, dict)
                or ev.get("freshness") == "stale"
                or ev.get("claim_id") != claim.get("id")
            ):
                continue
            if (scope.get("fas_head"), claim["id"], claim_digest) not in reviewed_claims:
                continue
            source_identity = ev.get("source_identity", {})
            if (
                not isinstance(source_identity, dict)
                or source_identity.get("revision") != scope.get("head")
                or source_identity.get("path") != contract.get("path")
                or source_identity.get("function") != contract.get("function")
            ):
                continue
            if not source_identity.get("blob_oid") or not source_identity.get("source_sha256"):
                continue
            if ev.get("contract_origin") != "reviewed-fas" and not any(
                isinstance(check, dict)
                and check.get("claim_id") == claim["id"]
                and {k: v for k, v in check.items() if k not in {"claim_id", "requirement_id", "counterexample_cases", "timeout_ms"}}
                == contract
                for check in config_checks
            ):
                continue
            if ev.get("contract") != {
                key: contract.get(key) for key in ("inputs", "requires", "ensures")
            }:
                continue
            if ev.get("method") != "source-proof":
                continue
            if ev.get("status") != "proved":
                unproved.append(ev)
                continue
            if (
                ev.get("status") != "proved"
                or ev.get("precondition") != "sat"
                or ev.get("violation") != "unsat"
                or not isinstance(ev.get("assumptions"), list)
                or not ev["assumptions"]
            ):
                continue
            if not all(
                ev.get(key)
                for key in (
                    "frontend_sha256",
                    "contract_sha256",
                    "solver_version",
                    "solver_library_sha256",
                    "python_version",
                )
            ):
                continue
            if any(
                not identity.get(key) or ev.get(key) != identity[key]
                for key in (
                    "frontend_sha256",
                    "python_version",
                    "python_implementation",
                    "solver_version",
                    "solver_binding_sha256",
                    "solver_library_sha256",
                )
            ):
                continue
            matched.append(ev)
        if not matched and unproved:
            claim["status"] = (
                "unconfirmed-counterexample"
                if any(ev.get("status") == "counterexample" for ev in unproved)
                else "inconclusive"
            )
            claim["evidence_ids"] = [ev["id"] for ev in unproved]
        if matched:
            claim["status"] = "established-within-scope"
            claim["evidence_ids"] = [ev["id"] for ev in matched]
            claim["proof_scope"] = {
                "method": "source-proof",
                "revision": matched[-1]["source_identity"]["revision"],
                "assumptions": matched[-1]["assumptions"],
                "claim_assumptions": claim.get("assumptions", []),
                "qualification": "Conditional on the reviewed contract, exact source identity, and stated translator, runtime and solver assumptions.",
            }
    return projected
