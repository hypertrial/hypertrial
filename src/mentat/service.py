"""Decision and assurance service shared by the CLI and the Cockpit bridge.

Callers parse input, call these functions and print the result. Every human decision is
prepared, rechecked and committed here, and recorded through mentat.decisions.
"""

import functools
import hashlib
import json
import re
import secrets
import subprocess
from datetime import UTC, datetime, timedelta
from importlib.metadata import version
from pathlib import Path

from . import decision, decision_store, decisions, evidence, spec_review
from .canonical import digest, json_bytes
from .decisions import ACCEPTANCE, APPROVAL, REVIEW, DecisionError
from .gitio import verify_revision
from .project import Project, load_project

MAX_MESSAGE = 1_000_000
PACKAGE = Path(__file__).resolve().parent
_SCOPE_KEYS = ("repo", "base", "runner", "contract_digest")
_DETAIL = {
    APPROVAL: "Approve the reviewed contract and execution scope",
    ACCEPTANCE: "Accept the reviewed saved verification run",
}
_STALE = "Reviewed scope, evidence or approval changed"


@functools.cache
def identity() -> dict:
    """The Mentat identity Cockpit pins: the package version and a digest of its Python sources."""
    files = sorted(PACKAGE.rglob("*.py"), key=lambda path: path.relative_to(PACKAGE).as_posix())
    package = hashlib.sha256()
    for path in files:
        data = path.read_bytes()
        name = path.relative_to(PACKAGE).as_posix().encode()
        package.update(name + b"\0" + str(len(data)).encode() + b"\0" + data)
    return {"version": version("hypertrial-mentat"), "packageDigest": package.hexdigest()}


def _head(repo: Path) -> str:
    result = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "--verify", "HEAD^{commit}"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        timeout=10, check=True,
    )
    return result.stdout.decode("ascii").strip()


def _claims(claims: list) -> list[dict]:
    return [{"id": item["id"], "statement": item["statement"],
             "assumptions": item.get("assumptions", [])} for item in claims]


def specification(project: Project) -> dict:
    claims = [claim.model_dump(mode="json") for claim in project.contract.claims]
    return {"claims": _claims(claims), "files": sorted(project.files), "digest": project.fingerprint}


def inspect(state: Path, project: Project) -> dict:
    current = decision.current_approval(decisions.read(state), project)
    result = {**specification(project), "status": "approved" if current else "needs-approval",
              "runner": project.runner}
    if current:
        result["approvedSource"] = current["actor"]
    return result


def _approval_artifacts(project: Project) -> list[dict]:
    """Every committed verification input as bounded review text, or refuse the approval."""
    artifacts = []
    base_paths = {f"base/{path}": path for path in project.contract.base_files}
    try:
        for name, data in sorted(project.files.items()):
            path = base_paths.get(name, ".mentat/" + name)
            content = data.decode("utf-8")
            if any(not ch.isprintable() and ch not in "\n\r\t" for ch in content):
                raise ValueError("Approval requires fully visible text files")
            artifacts.append({"path": path, "content": content})
    except UnicodeDecodeError as exc:
        raise ValueError("Approval requires every contract file to be valid UTF-8") from exc
    summary = spec_review.summary(project)
    details = {"runner": project.runner, "lean_runs_on_host": summary["lean_runs_on_host"],
               "host_requirements": summary["contract"].get("host_requirements"),
               "claims_and_checks": summary["review"]}
    artifacts.append({"path": "Execution summary (derived)",
                      "content": json.dumps(details, ensure_ascii=False, indent=2)})
    if len(json_bytes(artifacts)) > MAX_MESSAGE - 100_000:
        raise ValueError("Approval review exceeds the full-content size limit")
    return artifacts


def _choice(kind, run_id, revision, action, reason) -> tuple[str, str | None]:
    """Map a request to the journal choice and reason, refusing parameters the kind does not take."""
    if kind == APPROVAL:
        if any(value is not None for value in (run_id, revision, action, reason)):
            raise ValueError("contract.approval takes only the project scope")
        return "approve", None
    if kind not in (ACCEPTANCE, REVIEW):
        raise ValueError("Unknown decision kind")
    if run_id is None:
        raise ValueError("runId is required")
    if kind == ACCEPTANCE:
        if action is not None or reason is not None:
            raise ValueError("acceptance takes no action or reason")
        return "accept", None
    if action not in decisions.CHOICES[REVIEW]:
        raise ValueError("Invalid review action")
    reason = "" if reason is None else reason
    if (not isinstance(reason, str) or len(reason) > 2000 or "\x00" in reason
            or (action != "resume" and not reason.strip())):
        raise ValueError("Invalid review reason")
    return action, reason


def _refusal(record: dict) -> str:
    message = "Only a complete passing run under the current approval can be accepted"
    if "source_qualification_status" in record:
        message += "; any source qualification must also pass"
    return message


def _build(state: Path, project: Project, kind: str, entries: list[dict], *,
           run_id: str | None = None, revision: str | None = None,
           approved_at: str | None = None) -> dict:
    """Derive the subject a decision reviews from the committed state, and what to recheck at commit."""
    revalidate = {"head": _head(project.root), "base": project.base, "runner": project.runner,
                  "fingerprint": project.fingerprint, "verifier": project.verifier_digest}
    if kind == APPROVAL:
        return {"subject": {**decision.scope(project), "approved_at": approved_at}, "revalidate": revalidate}
    current = decision.current_approval(entries, project)
    if current is None:
        raise ValueError(decision.NOT_APPROVED)
    approved = current["subject"]
    if run_id is None:
        raise ValueError("runId is required")
    _, record, manifest = decision.saved_run_snapshot(state, run_id)
    if record.get("kind") != "project-verification":
        raise ValueError("Run is not a project verification")
    revision = record["revision"] if revision is None else verify_revision(project.root, revision)
    if kind == ACCEPTANCE and not decision.acceptable(project, approved, record):
        raise ValueError(_refusal(record))
    if (record["revision"] != revision or record.get("approval") != approved
            or any(record.get(key) != value for key, value in decision.scope(project).items())):
        raise ValueError("Run does not match current approval and scope")
    subject = {"runId": record["run_id"], "manifest": manifest, "revision": record["revision"],
               "scope": decision.scope(project), "approval": approved}
    revalidate.update(candidate=record["revision"], manifest=manifest)
    return {"subject": subject, "revalidate": revalidate}


def _replayed(prior: dict, wanted: tuple) -> dict:
    """A repeated requestId returns its entry for identical content and conflicts for anything else."""
    if decisions.subject_identity(prior["kind"], prior["subject"], prior["choice"], prior.get("reason")) != wanted:
        raise DecisionError("conflict", "Request ID already used for another decision")
    return {"entry": prior}


def _check_under_lock(entries: list[dict], project: Project, kind: str, subject: dict, choice: str) -> None:
    """The journal checks made under the lock: the standing approval and the review transition."""
    standing_approval = decision.current_approval(entries, project)
    if kind == APPROVAL:
        if standing_approval is not None:
            raise DecisionError("conflict", "Contract is already approved")
        return
    if standing_approval is None or standing_approval["subject"] != subject["approval"]:
        raise DecisionError("stale", _STALE)
    if not decisions.allowed(decisions.standing(entries, subject), kind, choice):
        raise DecisionError("conflict", "Decision is not valid for the current review state")


def prepare(state: Path, project: Project, kind: str, *, request_id: str, host_consent: bool = False,
            run_id: str | None = None, revision: str | None = None, action: str | None = None,
            reason: str | None = None) -> dict:
    """Validate a decision now and return a token to commit, or the existing entry for an identical request."""
    decisions.check_request_id(request_id)
    if project.runner == "host" and host_consent is not True:
        raise ValueError("Host execution requires explicit consent")
    choice, reason = _choice(kind, run_id, revision, action, reason)
    wanted = decisions.request_identity(kind, decision.scope(project), run_id, choice, reason)
    entries = decisions.read(state)
    prior = decisions.find(entries, request_id)
    if prior is not None:
        return _replayed(prior, wanted)
    # Git and artifact work runs outside the lock; only the journal checks and the write run under it.
    built = _build(state, project, kind, entries, run_id=run_id, revision=revision,
                   approved_at=evidence.now())
    subject = built["subject"]
    token = secrets.token_urlsafe(32)
    expires = (datetime.now(UTC) + timedelta(seconds=decision_store.TOKEN_SECONDS)).isoformat()
    result = {"token": token, "kind": kind, "subject": subject,
              "subjectDigest": digest(json_bytes(subject)), "choice": choice,
              "detail": _DETAIL.get(kind, f"Record {choice} for the reviewed saved verification run")
              + ("; reviewed code may execute on this host" if project.runner == "host" else ""),
              "artifacts": _approval_artifacts(project) if kind == APPROVAL else [],
              "files": sorted(project.files), "expiresAt": expires}
    if len(json_bytes(result)) > MAX_MESSAGE - 1024:
        raise ValueError("Decision review exceeds the full-content size limit")
    pending = {"kind": kind, "subject": subject, "subjectDigest": result["subjectDigest"],
               "choice": choice, "requestId": request_id, "expiresAt": expires,
               "revalidate": built["revalidate"]}
    if kind == REVIEW:
        pending["reason"] = reason
    with decision_store.locked(state):
        entries = decisions.read(state)
        prior = decisions.find(entries, request_id)
        if prior is not None:
            return _replayed(prior, wanted)
        _check_under_lock(entries, project, kind, subject, choice)
        if decision_store.pending_count(state) >= decision_store.MAX_PENDING:
            raise DecisionError("conflict", "Too many pending decisions")
        decision_store.store_pending(state, token, pending)
    return result


def _revalidate(state: Path, pending: dict, entries: list[dict]) -> tuple[Project, dict]:
    """Recompute the reviewed subject from the committed state. Transient failures raise OSError or SubprocessError."""
    kind, subject = pending["kind"], pending["subject"]
    scope = subject if kind == APPROVAL else subject["scope"]
    project = load_project(Path(scope["repo"]), scope["base"], scope["runner"])
    current = _build(state, project, kind, entries, run_id=subject.get("runId"),
                     revision=subject.get("revision"), approved_at=subject.get("approved_at"))
    return project, current


def _write(state: Path, project: Project, pending: dict, current: dict, request_id: str, actor: str) -> dict:
    """Check the claimed decision still matches and append it under the lock, or return the entry it wrote."""
    kind, subject, choice = pending["kind"], pending["subject"], pending["choice"]
    reason = pending.get("reason")
    if current["subject"] != subject or current["revalidate"] != pending["revalidate"]:
        raise DecisionError("stale", _STALE)
    entry = None
    try:
        with decision_store.locked(state):
            entries = decisions.read(state)
            prior = decisions.find(entries, request_id)
            if prior is not None:
                return _replayed(prior, decisions.subject_identity(kind, subject, choice, reason))
            _check_under_lock(entries, project, kind, subject, choice)
            entry = decision_store.append(state, entries, kind=kind, subject=subject, choice=choice,
                                          request_id=request_id, actor=actor, reason=reason)
    except OSError as exc:
        if entry is None:  # raised before the append, so nothing was written
            raise
        # Raised once the entry was appended, while the lock was released: the entry may be durable.
        raise DecisionError("internal", decision_store.UNKNOWN) from exc
    return {"entry": entry}


def commit(state: Path, token: str, request_id: str, *, actor: str) -> dict:
    """Commit a prepared decision once. A repeated commit after a lost reply returns the entry it wrote.

    A token is burned by any refusal after it is claimed, and by an outcome-unknown write. It is
    returned to pending only when a transient failure happened before anything was written.
    """
    decisions.check_request_id(request_id)
    entries = decisions.read(state)
    prior = decisions.find(entries, request_id)
    if prior is not None:
        record = decision_store.pending_record(state, token)
        if record is not None and (record["requestId"] != request_id or decisions.subject_identity(
                record["kind"], record["subject"], record["choice"], record.get("reason"))
                != decisions.subject_identity(prior["kind"], prior["subject"], prior["choice"], prior.get("reason"))):
            raise DecisionError("conflict", "Request ID already used for another decision")
        return {"entry": prior}
    try:
        pending, claimed = decision_store.claim(state, token, request_id)
    except DecisionError:
        # The token is used or unknown. If the commit that used it wrote this requestId, that entry is the answer.
        prior = decisions.find(decisions.read(state), request_id)
        if prior is None:
            raise
        return {"entry": prior}
    try:
        project, current = _revalidate(state, pending, entries)
    except (OSError, subprocess.SubprocessError) as exc:
        decision_store.release(claimed)
        raise DecisionError("internal", decision_store.RETRY) from exc
    except ValueError as exc:
        decision_store.discard(claimed)
        raise DecisionError("stale", _STALE) from exc
    try:
        result = _write(state, project, pending, current, request_id, actor)
    except OSError as exc:  # raised before the append starts, so nothing was written
        decision_store.release(claimed)
        raise DecisionError("internal", decision_store.RETRY) from exc
    except BaseException:
        decision_store.discard(claimed)
        raise
    decision_store.discard(claimed)
    return result


def get(state: Path, request_id: str) -> dict:
    decisions.check_request_id(request_id)
    entry = decisions.find(decisions.read(state), request_id)
    if entry is None:
        raise DecisionError("not_found", "Decision not found")
    return {"entry": entry}


def list_entries(state: Path, *, kind: str | None = None, subject_digest: str | None = None,
                 limit: int = 500) -> dict:
    """Newest first. Stops at limit, or once the entries would pass half the message limit, and says so."""
    if kind is not None and kind not in decisions.CHOICES:
        raise ValueError("Unknown decision kind")
    if subject_digest is not None and not re.fullmatch(r"[a-f0-9]{64}", subject_digest):
        raise ValueError("Invalid subjectDigest")
    if type(limit) is not int or not 1 <= limit <= 500:
        raise ValueError("limit must be between 1 and 500")
    matches = [entry for entry in reversed(decisions.read(state))
               if (kind is None or entry["kind"] == kind)
               and (subject_digest is None or entry["subjectDigest"] == subject_digest)]
    entries, size = [], 0
    for entry in matches:
        size += len(json_bytes(entry))
        if len(entries) == limit or size > MAX_MESSAGE // 2:
            return {"entries": entries, "truncated": True}
        entries.append(entry)
    return {"entries": entries, "truncated": False}


def _recorded_evaluation(record: dict, manifest: str) -> dict | None:
    """The evaluation a saved run was made under, as the journal records it."""
    if "approval" not in record:
        return None
    return {"runId": record["run_id"], "manifest": manifest, "revision": record["revision"],
            "scope": {key: record.get(key) for key in _SCOPE_KEYS}, "approval": record["approval"]}


def assurance(state: Path, record: dict, manifest: str, revision: str | None = None) -> dict:
    entries = decisions.read(state)
    qualification = record.get("source_qualification_status")
    status = {"pass": "pass", "violation": "fail", "incomplete": "incomplete"}.get(
        record.get("status", ""), "incomplete"
    )
    if qualification == "violation":
        status = "fail"
    elif qualification in ("incomplete", "skipped") and status == "pass":
        status = "incomplete"
    evaluation = _recorded_evaluation(record, manifest)
    standing = decisions.standing(entries, evaluation) if evaluation is not None else None
    eligible = False
    review = None
    freshness = "historical" if revision is not None and revision != record["revision"] else "unknown"
    try:
        project = load_project(Path(record["repo"]), record["base"], record["runner"])
        if revision is not None:
            verify_revision(project.root, revision)
        same_scope = all(record.get(key) == value for key, value in decision.scope(project).items())
        if not same_scope:
            freshness = "historical" if revision is not None else "unknown"
        else:
            current = decision.current_approval(entries, project)
            if current is None:
                freshness = "historical" if revision is not None else "unknown"
            else:
                approved = current["subject"]
                same_approval = record.get("approval") == approved
                eligible = revision == record["revision"] and decision.acceptable(project, approved, record)
                if revision is not None:
                    freshness = "current" if revision == record["revision"] and same_approval else "historical"
                if revision == record["revision"] and same_approval and standing is not None:
                    review = standing
                    eligible = eligible and review["review"] == "pending" and review["acceptance"] is None
    except (OSError, ValueError, subprocess.SubprocessError):
        eligible = False
    acceptance = standing["acceptance"] if standing is not None else None
    result = {
        "status": status, "runId": record["run_id"], "revision": record["revision"],
        "base": record["base"], "contractDigest": record["contract_digest"],
        "eligible": eligible, "accepted": acceptance is not None,
        "freshness": freshness,
        "claims": _claims(record.get("claims", [])),
        "method": "Approved formal and behavior checks",
        "detail": f"Product checks: {record['status']}" + (
            f"; source qualification: {qualification}" if qualification is not None else ""),
    }
    checks = [*record.get("model_checks", []),
              *(check for case in record.get("cases", []) for check in case.get("checks", []))]
    if record.get("behavior_skipped"):
        checks.extend({**item, "kind": "behavior", "status": "skipped",
                       "detail": "Behavior check did not run"}
                      for item in record.get("behavior_checks", []))
    for claim in result["claims"]:
        claim_checks = [{"id": check["id"], "kind": check.get("kind", "behavior"),
                         "status": check["status"], "detail": check.get("detail", "")}
                        for check in checks if check.get("claim") == claim["id"]]
        if claim_checks:
            claim["checks"] = claim_checks
            states = {check["status"] for check in claim_checks}
            claim["status"] = ("fail" if "violation" in states else
                               "incomplete" if states & {"incomplete", "skipped"} else "pass")
    if review is not None:
        result["review"] = {"status": review["review"],
                            **({"entry": review["entry"]} if review["entry"] is not None else {})}
    if acceptance is not None:
        result["acceptance"] = acceptance
    if qualification is not None:
        result["qualification"] = qualification
    return result
