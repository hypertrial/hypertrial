"""Decision and assurance service shared by the CLI and the Duke bridge.

Callers parse input, call these functions and print the result. Every human decision is
prepared, rechecked and committed here, and recorded through mentat.decisions.
"""

import fcntl
import functools
import hashlib
import json
import os
import re
import secrets
import shutil
import sqlite3
import subprocess
import sys
from collections.abc import Callable, Iterator
from contextlib import AbstractContextManager, contextmanager
from datetime import UTC, datetime, timedelta
from importlib.metadata import version
from pathlib import Path

from . import (
    audit_run,
    autonomy_run,
    campaign,
    claims_notion,
    cohort,
    colima,
    decision,
    decision_store,
    decisions,
    evidence,
    evidence_bundle,
    evidence_projection,
    gitio,
    image,
    keychain,
    proof,
    proof_checker,
    runqueue,
    scope,
    spec_review,
    worker_docker,
    workspace,
)
from . import scope_draft as draft_job
from . import scope_dry_run as dry_run_job
from .autonomy import initialize, load_config, state_path
from .autonomy_claude import ClaudeAgent, claude_status
from .autonomy_config import validate_config
from .autonomy_policy import check_policy, load_policy_path, merge_authority, pin_policy
from .autonomy_projection import project
from .autonomy_runtime import CODEX_VERSION, codex_status, git
from .autonomy_spec_scope import FAS_PATH
from .autonomy_state import IntegrationCapacityError, Store
from .canonical import decode_json, digest, json_bytes
from .claims import checked_claims, render_claims, write_claims
from .decisions import (
    ACCEPTANCE,
    APPROVAL,
    INTENT_ANSWER,
    POLARIS_ACCEPTANCE,
    POLARIS_APPROVAL,
    REVIEW,
    RULE_DECISION,
    SCOPE_APPROVAL,
    DecisionError,
)
from .gitio import git_env, repo_root, verify_revision
from .project import Project, contract_inputs, load_project, safe_relative_path, snapshot

MAX_MESSAGE = 1_000_000
MAX_REVIEW = 900_000  # the most one spec_check result may be, in bytes of canonical JSON
PACKAGE = Path(__file__).resolve().parent
CHILD = (sys.executable, "-I", "-m", "mentat.audit_run")
AUTONOMY_CHILD = (sys.executable, "-I", "-m", "mentat.autonomy_run")
MERGE_POLICIES = ("github-protected", "controller-private")
AUTONOMY_SECONDS = 7200
SESSION_ID = re.compile(r"[a-f0-9]{32}")
REQUEST_ID = re.compile(r"[A-Za-z0-9._~-]{1,128}")
RESOURCES = ("requirements", "claims", "jobs", "findings", "decisions", "evidence", "inventory")
PAGE_BYTES = 512 * 1024  # the bound on one autonomy.records result
PROOF_ID = re.compile(r"[0-9a-f]{32}")
PROOF_CAMPAIGNS = 8  # the most campaigns one verification rechecks
ACTIVE_RUN = "An autonomy run is already active for this repository"
_SCOPE_KEYS = ("repo", "base", "contract_digest")
_TARGET = {SCOPE_APPROVAL: ("workspaceId",), RULE_DECISION: ("auditId", "obligationId"),
           INTENT_ANSWER: ("auditId", "questionId"), **decisions.POLARIS_TARGET}
_CHILD_ENV = ("PATH", "HOME", "TMPDIR", "LANG", "CODEX_HOME", "DOCKER_CONFIG", "DOCKER_HOST")
_AUTONOMY_ENV = (*_CHILD_ENV, "SSH_AUTH_SOCK")  # git push and the controller-private merge authenticate over SSH
_CHILD_ENV_PREFIX = "XDG_"  # the XDG base directories, which Codex reads
_DETAIL = {
    APPROVAL: "Approve the reviewed contract and execution scope",
    ACCEPTANCE: "Accept the reviewed saved verification run",
    SCOPE_APPROVAL: "Approve the audit scope for this copy",
    RULE_DECISION: "Record the decision for this rule of the completed audit",
    INTENT_ANSWER: "Record the answer to this question of the completed audit",
    POLARIS_APPROVAL: "Approve the Polaris contract for verification",
    POLARIS_ACCEPTANCE: "Accept the reviewed Polaris verification run",
}
_STALE = "Reviewed scope, evidence or approval changed"


@functools.cache
def identity() -> dict:
    """The Mentat identity Duke pins: the package version and a digest of its Python sources."""
    files = sorted(PACKAGE.rglob("*.py"), key=lambda path: path.relative_to(PACKAGE).as_posix())
    package = hashlib.sha256()
    for path in files:
        data = path.read_bytes()
        name = path.relative_to(PACKAGE).as_posix().encode()
        package.update(name + b"\0" + str(len(data)).encode() + b"\0" + data)
    return {"version": version("hypertrial-mentat"), "packageDigest": package.hexdigest(), "codex": CODEX_VERSION}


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
    result = {**specification(project), "status": "approved" if current else "needs-approval"}
    if current:
        result["approvedSource"] = current["actor"]
    return result


def _approved_base(entries: list[dict], project: Project) -> str | None:
    """The base of the newest contract.approval for this repository whose base is not this one."""
    repo = decision.scope(project)["repo"]
    return next((entry["subject"]["base"] for entry in reversed(entries) if entry["kind"] == APPROVAL
                 and entry["subject"]["repo"] == repo and entry["subject"]["base"] != project.base), None)


def spec_check(state: Path, project: Project, against: str | None) -> dict:
    """The contract review of project, and its delta from against: a commit, "approved" for the last approved base, or None."""
    result = {**decision.scope(project), **spec_review.summary(project), "delta": None}
    if against == "approved":
        against = _approved_base(decisions.read(state), project)
    if against is not None:
        result["delta"] = spec_review.compare(project, result, load_project(project.root, against))
    if len(json_bytes(result)) > MAX_REVIEW:
        raise ValueError("Contract review exceeds the size limit")
    return result


def spec_import_openspec(repo: Path, base: str) -> dict:
    from .openspec import import_spec  # lazy, as the CLI imported it: openspec needs markdown_it

    return import_spec(repo, base)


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
    details = {"claims_and_checks": summary["review"]}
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
    if kind in (POLARIS_APPROVAL, POLARIS_ACCEPTANCE):
        if any(value is not None for value in (run_id, revision, action, reason)):
            raise ValueError("Polaris decisions take only their target")
        return decisions.CHOICES[kind][0], None
    if kind == SCOPE_APPROVAL:
        if any(value is not None for value in (run_id, revision, action, reason)):
            raise ValueError("scope.approval takes only the workspace")
        return "approve", None
    if kind == RULE_DECISION:
        if run_id is not None or revision is not None:
            raise ValueError("rule.decision takes no runId or revision")
        if action not in decisions.CHOICES[RULE_DECISION]:
            raise ValueError("Invalid rule decision action")
        reason = "" if reason is None else reason
        if (not isinstance(reason, str) or len(reason) > 2000 or "\x00" in reason
                or (action == "suggest" and not reason.strip())):
            raise ValueError("Invalid rule decision reason")
        return action, reason
    if kind == INTENT_ANSWER:
        if any(value is not None for value in (run_id, revision, action)):
            raise ValueError("intent.answers takes no runId, revision or action")
        if not isinstance(reason, str) or not reason.strip() or len(reason) > 2000 or "\x00" in reason:
            raise ValueError("Invalid answer reason")
        return "answer", reason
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


def _target(kind: str, target: dict | None) -> dict | None:
    """The workspace or audit an S1 decision names. Contract kinds take none."""
    if kind not in _TARGET:
        if target is not None:
            raise ValueError("This decision kind takes no workspace or audit")
        return None
    if (not isinstance(target, dict) or set(target) != set(_TARGET[kind])
            or not all(isinstance(value, str) and value for value in target.values())):
        raise ValueError("Invalid decision target")
    return target


def _text(path: str, data: bytes) -> dict:
    """One reviewed file as text the reviewer can read in full, or refuse the approval."""
    try:
        content = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValueError("Approval requires every reviewed file to be valid UTF-8") from exc
    if any(not ch.isprintable() and ch not in "\n\r\t" for ch in content):
        raise ValueError("Approval requires fully visible text files")
    return {"path": path, "content": content}


def _scope_artifacts(state: Path, subject: dict) -> list[dict]:
    """The Gate A review: the approved manifest, the committed FAS, workspace config and spec file, then the dry run."""
    copy, revision = Path(subject["copy"]), subject["revision"]
    manifest = scope.get(state, subject["workspaceId"])["manifest"]
    notes = manifest["notes_path"]
    record = scope.dry_run(state, subject["workspaceId"], digest(json_bytes(subject)))
    return [
        _text("audit-scope.json", json.dumps(manifest, ensure_ascii=False, indent=2).encode()),
        _text(FAS_PATH, gitio.read_file(copy, revision, FAS_PATH)),
        _text(workspace.CONFIG, gitio.read_file(copy, revision, workspace.CONFIG)),
        _text(notes, gitio.read_file(copy, revision, notes)),
        # ensure_ascii escapes the control characters of stdoutTail, so _text accepts the record.
        _text("dry-run.json", json.dumps(record, indent=2).encode()),
    ]


def _rule_subject(state: Path, target: dict) -> dict:
    """The Gate B subject: a completed audit's composition, with the obligation in its result."""
    aid = target["auditId"]
    if audit_run.get(state, aid)["status"] != "completed":
        raise workspace.WorkspaceError("invalid_request", "The audit is not completed")
    found = audit_run.result(state, aid)
    if target["obligationId"] not in {rule["obligationId"] for rule in found["rules"]}:
        raise workspace.WorkspaceError("invalid_request", "The obligation is not in this audit's result")
    return {"auditId": aid, "obligationId": target["obligationId"], "compositionDigest": found["compositionDigest"]}


def _answer_subject(state: Path, target: dict) -> dict:
    """The intent.answers subject: one question of a completed audit, bound to the digest of its report.json."""
    aid = target["auditId"]
    if audit_run.get(state, aid)["status"] != "completed":
        raise workspace.WorkspaceError("invalid_request", "The audit is not completed")
    found = audit_run.result(state, aid)
    if target["questionId"] not in {question["questionId"] for question in found["questions"]}:
        raise workspace.WorkspaceError("invalid_request", "The question is not in this audit's report")
    return {"auditId": aid, "questionId": target["questionId"], "reportDigest": found["reportDigest"]}


def _require_project(project: Project | None) -> Project:
    """The project a contract or review decision reviews. Only the workspace and audit kinds run without one."""
    if project is None:
        raise ValueError("This decision kind needs the project")
    return project


def _build(state: Path, project: Project | None, kind: str, entries: list[dict], *,
           run_id: str | None = None, revision: str | None = None,
           approved_at: str | None = None, target: dict | None = None) -> dict:
    """Derive the subject a decision reviews from the committed state, and what to recheck at commit."""
    if target is not None:
        if kind == SCOPE_APPROVAL:
            subject = scope.approval_subject(state, target["workspaceId"])
            record = scope.dry_run(state, target["workspaceId"], digest(json_bytes(subject)))
            if record is None:
                raise workspace.WorkspaceError("invalid_request", "Run the dry run before approving this scope")
            return {"subject": subject, "revalidate": {"dryRun": digest(json_bytes(record))}}
        if kind == INTENT_ANSWER:
            return {"subject": _answer_subject(state, target), "revalidate": {}}
        if kind in (POLARIS_APPROVAL, POLARIS_ACCEPTANCE):
            from .showcases.polaris import model_evidence  # lazy: Polaris needs its optional extra

            spec = Path(target["spec"])
            subject = (model_evidence.approval_subject(spec) if kind == POLARIS_APPROVAL
                       else model_evidence.acceptance_subject(state, spec, target["runId"], entries))
            return {"subject": subject, "revalidate": {}}
        return {"subject": _rule_subject(state, target), "revalidate": {}}
    project = _require_project(project)
    revalidate = {"head": _head(project.root), "base": project.base,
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


def _identity(kind: str, subject: dict, choice: str, reason: str | None) -> tuple:
    """What a repeated requestId must match. A scope or rule request names its target, not the subject reviewed."""
    if kind in _TARGET:
        subject = {key: subject[key] for key in _TARGET[kind]}
    return decisions.subject_identity(kind, subject, choice, reason)


def _replayed(prior: dict, wanted: tuple) -> dict:
    """A repeated requestId returns its entry for identical content and conflicts for anything else."""
    if _identity(prior["kind"], prior["subject"], prior["choice"], prior.get("reason")) != wanted:
        raise DecisionError("conflict", "Request ID already used for another decision")
    return {"entry": prior}


def _scope_entry(entries: list[dict], subject_digest: str) -> dict | None:
    return next((entry for entry in entries
                 if entry["kind"] == SCOPE_APPROVAL and entry["subjectDigest"] == subject_digest), None)


def _approved_entry(entries: list[dict], wid: str) -> dict | None:
    """The newest scope.approval for one workspace, whichever subject it approved."""
    return next((entry for entry in reversed(entries) if entry["kind"] == SCOPE_APPROVAL
                 and entry["subject"]["workspaceId"] == wid), None)


def _rule_entry(entries: list[dict], subject: dict) -> dict | None:
    """The latest rule.decision for one obligation of one audit."""
    return next((entry for entry in reversed(entries) if entry["kind"] == RULE_DECISION
                 and entry["subject"]["auditId"] == subject["auditId"]
                 and entry["subject"]["obligationId"] == subject["obligationId"]), None)


def _polaris_approval(entries: list[dict], contract: str) -> dict | None:
    """The polaris.approval of one contract digest; the chain allows at most one."""
    return next((entry for entry in entries if entry["kind"] == POLARIS_APPROVAL
                 and entry["subject"]["contractDigest"] == contract), None)


def _check_under_lock(entries: list[dict], project: Project | None, kind: str, subject: dict, choice: str) -> None:
    """The journal checks made under the lock: the standing approval and the review transition."""
    if kind == POLARIS_APPROVAL:
        if _polaris_approval(entries, subject["contractDigest"]) is not None:
            raise DecisionError("conflict", "Contract is already approved")
        return
    if kind == POLARIS_ACCEPTANCE:
        if any(entry["kind"] == POLARIS_ACCEPTANCE and entry["subject"]["runId"] == subject["runId"]
               for entry in entries):
            raise DecisionError("conflict", "Run is already accepted")
        approved = _polaris_approval(entries, subject["contractDigest"])
        if approved is None or approved["digest"] != subject["approval"]:
            raise DecisionError("stale", _STALE)
        return
    if kind == SCOPE_APPROVAL:
        if _scope_entry(entries, digest(json_bytes(subject))) is not None:
            raise DecisionError("conflict", "Scope is already approved")
        return
    if kind == RULE_DECISION:
        last = _rule_entry(entries, subject)
        if last is not None and last["choice"] != "unresolved":
            raise DecisionError("conflict", "Rule already has a decision")
        return
    if kind == INTENT_ANSWER:
        if any(entry["kind"] == INTENT_ANSWER and entry["subject"]["auditId"] == subject["auditId"]
               and entry["subject"]["questionId"] == subject["questionId"] for entry in entries):
            raise DecisionError("conflict", "Question already answered for this run")
        return
    standing_approval = decision.current_approval(entries, _require_project(project))
    if kind == APPROVAL:
        if standing_approval is not None:
            raise DecisionError("conflict", "Contract is already approved")
        return
    if standing_approval is None or standing_approval["subject"] != subject["approval"]:
        raise DecisionError("stale", _STALE)
    if not decisions.allowed(decisions.standing(entries, subject), kind, choice):
        raise DecisionError("conflict", "Decision is not valid for the current review state")


def _polaris_artifacts(spec_path: Path) -> list[dict]:
    """The Polaris approval review: the contract and its formal checks, which must all pass. Commit does not rerun them."""
    from .showcases.polaris.formal import run_formal
    from .showcases.polaris.spec import PACK, load_cases, load_spec

    spec = load_spec(spec_path)
    load_cases(PACK / "public.json", spec)
    checks = run_formal(spec, PACK / "lean")
    if evidence.status(checks) != "pass":
        raise ValueError("Required formal checks must pass before approval")
    return [_text("contract.json", json_bytes(spec.as_dict())), _text("model-checks.json", json_bytes(checks))]


def _artifacts(state: Path, kind: str, project: Project | None, subject: dict) -> list[dict]:
    if kind == APPROVAL:
        return _approval_artifacts(_require_project(project))
    if kind == POLARIS_APPROVAL:
        return _polaris_artifacts(Path(subject["spec"]))
    return _scope_artifacts(state, subject) if kind == SCOPE_APPROVAL else []


def prepare(state: Path, project: Project | None, kind: str, *, request_id: str,
            run_id: str | None = None, revision: str | None = None, action: str | None = None,
            reason: str | None = None, target: dict | None = None) -> dict:
    """Validate a decision now and return a token to commit, or the existing entry for an identical request.

    Targeted kinds (scope.approval, rule.decision, intent.answers and the polaris.* kinds) take a target and no project.
    """
    decisions.check_request_id(request_id)
    choice, reason = _choice(kind, run_id, revision, action, reason)
    target = _target(kind, target)
    if target is not None:
        wanted = _identity(kind, target, choice, reason)
    else:
        wanted = decisions.request_identity(kind, decision.scope(_require_project(project)), run_id, choice, reason)
    entries = decisions.read(state)
    prior = decisions.find(entries, request_id)
    if prior is not None:
        return _replayed(prior, wanted)
    # Git and artifact work runs outside the lock; only the journal checks and the write run under it.
    built = _build(state, project, kind, entries, run_id=run_id, revision=revision,
                   approved_at=evidence.now(), target=target)
    subject = built["subject"]
    token = secrets.token_urlsafe(32)
    expires = (datetime.now(UTC) + timedelta(seconds=decision_store.TOKEN_SECONDS)).isoformat()
    result = {"token": token, "kind": kind, "subject": subject,
              "subjectDigest": digest(json_bytes(subject)), "choice": choice,
              "detail": _DETAIL.get(kind, f"Record {choice} for the reviewed saved verification run"),
              "artifacts": _artifacts(state, kind, project, subject),
              "files": [] if project is None else sorted(project.files), "expiresAt": expires}
    if len(json_bytes(result)) > MAX_MESSAGE - 1024:
        raise ValueError("Decision review exceeds the full-content size limit")
    pending = {"kind": kind, "subject": subject, "subjectDigest": result["subjectDigest"],
               "choice": choice, "requestId": request_id, "expiresAt": expires,
               "revalidate": built["revalidate"]}
    if kind in decisions.REASON_KINDS:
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


def _revalidate(state: Path, pending: dict, entries: list[dict]) -> tuple[Project | None, dict]:
    """Recompute the reviewed subject from the committed state. Transient failures raise OSError or SubprocessError."""
    kind, subject = pending["kind"], pending["subject"]
    if kind in _TARGET:
        return None, _build(state, None, kind, entries, target={key: subject[key] for key in _TARGET[kind]})
    reviewed = subject if kind == APPROVAL else subject["scope"]
    project = load_project(Path(reviewed["repo"]), reviewed["base"])
    current = _build(state, project, kind, entries, run_id=subject.get("runId"),
                     revision=subject.get("revision"), approved_at=subject.get("approved_at"))
    return project, current


def _write(state: Path, project: Project | None, pending: dict, current: dict, request_id: str, actor: str) -> dict:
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
                return _replayed(prior, _identity(kind, subject, choice, reason))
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
        if record is not None and (record["requestId"] != request_id or _identity(
                record["kind"], record["subject"], record["choice"], record.get("reason"))
                != _identity(prior["kind"], prior["subject"], prior["choice"], prior.get("reason"))):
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
    except ValueError as exc:  # a refusal of the reviewed subject
        decision_store.discard(claimed)
        raise DecisionError("stale", _STALE) from exc
    except Exception as exc:  # transient or unexpected, such as OSError or a git failure: nothing was written
        decision_store.release(claimed)
        raise DecisionError("internal", decision_store.RETRY) from exc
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
        project = load_project(Path(record["repo"]), record["base"])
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


def workspace_create(state: Path, repo: Path, template: str) -> dict:
    return workspace.create(state, repo, template)


def workspace_get(state: Path, wid: str) -> dict:
    return workspace.get(state, wid)


def workspace_list(state: Path, repo: Path | None = None) -> list[dict]:
    return workspace.list(state, repo)


def scope_save(state: Path, wid: str, form: dict) -> dict:
    return scope.save(state, wid, form)


def scope_draft(state: Path, wid: str, operation_id: str, *, agent: ClaudeAgent | None = None) -> dict:
    return draft_job.run(state, wid, operation_id, agent=agent)


def scope_dry_run(state: Path, wid: str, operation_id: str, *, subject_digest: str | None = None,
                  worker: worker_docker.DockerWorker | None = None) -> dict:
    return dry_run_job.run(state, wid, operation_id, subject_digest=subject_digest, worker=worker)


def scope_diff(state: Path, wid: str, against: str) -> dict:
    """The changes from the saved form to the draft, or from the approved form to the saved form."""
    if against not in ("draft", "approved"):
        raise workspace.WorkspaceError("invalid_request", "against must be draft or approved")
    workspace.get(state, wid)  # not_found for an unknown workspace
    saved = scope.current_form(state, wid)
    if against == "draft":
        stored = scope.draft(state, wid)
        if stored is None:
            raise workspace.WorkspaceError("invalid_request", "There is no draft to compare")
        return {"changes": scope.diff(saved, stored["form"])}
    latest = _approved_entry(decisions.read(state), wid)
    if latest is None:
        raise workspace.WorkspaceError("invalid_request", "The scope is not approved")
    return {"changes": scope.diff(scope.saved_form(state, wid, latest["subjectDigest"]), saved)}


def scope_get(state: Path, wid: str) -> dict:
    """The saved scope, with its Gate A status and approved form. A refusal of the approval is reported as unavailable with its detail."""
    result = scope.get(state, wid)
    result.pop("subject", None)  # the approval carries the subject
    result.pop("subjectDigest", None)
    if result["status"] != "stale":
        result.pop("detail", None)
    entries = decisions.read(state)
    latest = _approved_entry(entries, wid)
    if latest is None:
        result["changes"]["approved"] = None
    else:
        form = scope.saved_form(state, wid, latest["subjectDigest"])
        if form is None:  # every approval has a saved form, written before Gate A, so this is corrupt state
            raise workspace.WorkspaceError("internal", "The approved scope has no saved form")
        result["approved"] = {"subjectDigest": latest["subjectDigest"], "requestId": latest["requestId"], "form": form}
        result["changes"]["approved"] = scope.diff(form, scope.current_form(state, wid))
    try:
        subject = scope.approval_subject(state, wid)
    except workspace.WorkspaceError as exc:
        return {**result, "approval": {"status": "unavailable", "detail": str(exc)}}
    subject_digest = digest(json_bytes(subject))
    entry = _scope_entry(entries, subject_digest)
    status = {"status": "approved", "entry": entry} if entry is not None else {"status": "needs-approval"}
    return {**result, "approval": {**status, "subject": subject, "subjectDigest": subject_digest}}


def audit_get(state: Path, aid: str) -> dict:
    return audit_run.get(state, aid)


def audit_events(state: Path, aid: str, after: int = 0, limit: int = 1000) -> dict:
    return audit_run.events(state, aid, after, limit)


def audit_cancel(state: Path, aid: str) -> dict:
    return audit_run.cancel(state, aid)


def audit_list(state: Path, wid: str) -> list[dict]:
    return audit_run.list(state, wid)


def audit_result(state: Path, aid: str) -> dict:
    """The composition, with each rule's latest rule.decision ("none" when it has none), and each question's answer.

    A question's answer is the campaign's latest intent.answers for its questionId, so it stands across the campaign's runs.
    A cohort audit has no campaign, so its answers are only its own.
    """
    result = audit_run.result(state, aid)
    # shortcut: Duke's auditResult schema is strict and has no carried field yet, so it stays off the wire until duke/ accepts it.
    result.pop("carried")
    entries = decisions.read(state)
    for rule in result["rules"]:
        entry = _rule_entry(entries, {"auditId": aid, "obligationId": rule["obligationId"]})
        rule["decision"] = {"status": entry["choice"], "entry": entry} if entry is not None else {"status": "none"}
    if result["campaignId"] is None:
        members = {aid}
    else:
        wid = audit_run.get(state, aid)["workspaceId"]
        members = {item["auditId"] for item in audit_run.members(state, wid, result["campaignId"])}
    answers = {}
    for entry in reversed(entries):
        if entry["kind"] == INTENT_ANSWER and entry["subject"]["auditId"] in members:
            answers.setdefault(entry["subject"]["questionId"], entry)
    for question in result["questions"]:
        entry = answers.get(question["questionId"])
        question["answer"] = ({"status": "answered", "entry": entry, "auditId": entry["subject"]["auditId"]}
                              if entry is not None else {"status": "none"})
    return result


def campaign_get(state: Path, campaign_id: str) -> dict:
    """The campaign of one approved scope, found by its subject digest in the journal."""
    if not isinstance(campaign_id, str) or re.fullmatch(r"[a-f0-9]{64}", campaign_id) is None:
        raise workspace.WorkspaceError("invalid_request", "campaignId must be 64 lowercase hexadecimal characters")
    entry = _scope_entry(decisions.read(state), campaign_id)
    if entry is None:
        raise workspace.WorkspaceError("not_found", "Campaign not found")
    return campaign.status(state, entry["subject"]["workspaceId"], campaign_id)


@contextmanager
def _locked(path: Path) -> Iterator[None]:
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def _replays(state: Path, aid: str, wid: str, seconds: int, backend: str, cost_cap: float | None,
             again_of: str | None) -> bool:
    """True when aid is already reserved with the same workspace, limits, backend and run. A different reservation is a conflict."""
    path = state / "audits" / aid / "receipt.json"
    if not path.is_file():
        return False
    receipt = evidence.read_json(path)
    if (receipt["workspaceId"], receipt["seconds"], receipt["backend"], receipt["costCap"], receipt["againOf"]) != (
            wid, seconds, backend, cost_cap, again_of):
        raise workspace.WorkspaceError("conflict", "Audit ID is already used for another audit")
    return True


def _owner_context(state: Path, campaign_id: str, aid: str, run: int, again_of: str | None) -> bytes:
    """owner-context.json for one run. Run 1 has no earlier run to carry from, so its lists are empty."""
    if again_of is None:
        body = {"version": 1, "campaignId": campaign_id, "againOf": None, "suggestions": [], "answers": [],
                "carried": None}
    else:
        body = campaign.owner_context(state, campaign_id, again_of)
    return json_bytes({**body, "auditId": aid, "run": run})


def _campaign_record(state: Path, campaign_id: str, wid: str, entry: dict) -> None:
    """campaign.json, written once with the campaign's first audit."""
    path = state / "campaigns" / campaign_id / "campaign.json"
    if path.is_file():
        return
    evidence.write_record(path, json_bytes({
        "version": 1, "campaignId": campaign_id, "workspaceId": wid,
        "approval": {"requestId": entry["requestId"], "entryDigest": entry["digest"], "subjectDigest": campaign_id},
        "cap": campaign.CAP, "createdAt": evidence.now(),
    }))


def _claim(path: Path, context: bytes | None) -> int:
    """Create the run's directory, lock its owner.lock and, for an audit, write its owner context. Returns the locked
    descriptor. A run with a receipt is refused."""
    if (path / "receipt.json").is_file():
        raise workspace.WorkspaceError("conflict", "Audit ID is already used for another audit")
    path.mkdir(mode=0o700, exist_ok=True)
    owner = os.open(path / "owner.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        # Locked before the ticket and the receipt exist: a ticket is live only while its owner lock is held.
        fcntl.flock(owner, fcntl.LOCK_EX)
        if context is not None:
            evidence.write_record(path / "owner-context.json", context)
    except BaseException:
        os.close(owner)
        raise
    return owner


def _reserve(path: Path, receipt: dict, enqueue: Callable[[Path], int], context: bytes | None) -> int:
    """Claim the run, take its queue ticket and write the queued receipt. Returns the locked descriptor."""
    owner = _claim(path, context)
    try:
        receipt["queueSeq"] = enqueue(path / "owner.lock")
        evidence.write_record(path / "receipt.json", json_bytes(receipt))
    except BaseException:
        os.close(owner)
        raise
    return owner


def _queue(path: Path, enqueue: Callable[[Path], int]) -> None:
    """Take the queue ticket of a claimed audit and record its seq on its receipt."""
    _amend(path, lambda receipt: receipt.update(queueSeq=enqueue(path / "owner.lock")))


def _amend(path: Path, change: Callable[[dict], object]) -> None:
    """Change the receipt under receipt.lock. Each caller sets only the fields it owns."""
    with _locked(path / "receipt.lock"):
        receipt = evidence.read_json(path / "receipt.json")
        change(receipt)
        evidence.write_record(path / "receipt.json", json_bytes(receipt))


def _spawn_failed(receipt: dict) -> None:
    what = "autonomy" if "runId" in receipt else "audit"  # the receipt's own key names its kind
    receipt.update(status="failed", finishedAt=evidence.now(), error=f"The {what} process could not be started")


def _spawn(state: Path, path: Path, cwd: str | Path, owner: int, child, env_keys: tuple[str, ...]) -> None:
    """Start the child for the run directory path, in its own session, holding owner.lock, and record its process group.
    The child's environment is the variables named in env_keys, and the XDG ones."""
    env = {key: value for key, value in os.environ.items()
           if key in env_keys or key.startswith(_CHILD_ENV_PREFIX)}
    try:
        with (path / "run.log").open("ab") as log:
            proc = subprocess.Popen(
                [*child, "--state", str(state), "--owner-fd", str(owner), path.name], cwd=cwd,
                start_new_session=True, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                pass_fds=(owner,), env=env,
            )
    except OSError:
        _amend(path, _spawn_failed)
        return
    # A new session leads its own group, so pgid is the pid. Only these two fields are set; the child owns status.
    _amend(path, lambda receipt: receipt.update(pid=proc.pid, pgid=proc.pid))


def _cost_cap(backend: str, cost_cap) -> float | None:
    """The stored cap in dollars: null on codex, which takes none; 2.00 on claude and responses when omitted.
    Claude takes at least $1.00, above the $0.82 worst case one call reserves; responses takes at least $0.50."""
    if backend == "codex":
        if cost_cap is not None:
            raise workspace.WorkspaceError("invalid_request", "costCap is only for the claude and responses backends")
        return None
    if cost_cap is None:
        return 2.0
    floor = 1.0 if backend == "claude" else 0.5
    if isinstance(cost_cap, bool) or not isinstance(cost_cap, int | float) or not floor <= cost_cap <= 50:
        raise workspace.WorkspaceError("invalid_request", f"costCap must be from {floor:.2f} to 50 dollars")
    return float(cost_cap)


def _backend_preflight(backend: str) -> None:
    """Codex must be ready. The responses key is checked by _key_preflight, outside the runner guard."""
    if backend == "codex":
        status = codex_status()
        if not status["ready"]:
            raise colima.RunnerError(status["detail"], status["next"])


def _key_preflight(backend: str) -> None:
    """The responses backend needs the API key in the Keychain. Read outside runner_guard, so a Keychain prompt holds no runner lock."""
    if backend != "responses":
        return
    key = keychain.status(keychain.OPENAI)
    if "error" in key:
        raise workspace.WorkspaceError("internal", key["error"])
    if not key["present"]:
        raise workspace.WorkspaceError("invalid_request", "Set the OpenAI API key in Setup")


def _claude_preflight(backend: str) -> None:
    """The claude backend needs an ant sign-in. Read outside runner_guard, as _key_preflight; ant runs with no API key variables."""
    if backend == "claude" and not claude_status()["signedIn"]:
        raise workspace.WorkspaceError("invalid_request", "Sign in to Claude in Setup")


def _limits(backend: str | None, seconds, cost_cap, maximum: int) -> tuple[str, float | None]:
    """Refuse a seconds or backend that no run may take, and return the backend and the cost cap to store for it."""
    if isinstance(seconds, bool) or type(seconds) is not int or not 60 <= seconds <= maximum:
        raise workspace.WorkspaceError("invalid_request", f"seconds must be an integer from 60 to {maximum}")
    if backend not in ("claude", "codex", "responses"):
        raise workspace.WorkspaceError("invalid_request", "backend must be claude, codex or responses")
    return backend, _cost_cap(backend, cost_cap)


def audit_start(state: Path, aid: str, wid: str, seconds: int | None = None, *, backend: str | None = None,
                cost_cap: float | None = None, again_of: str | None = None,
                runner_guard: Callable[[], AbstractContextManager], child=CHILD) -> dict:
    """Preflight, reserve, queue and spawn one audit, and return its snapshot. A refusal writes nothing.

    again_of is the audit to run again from. It takes its backend and cost cap from that audit, and seconds defaults to
    its value; otherwise seconds defaults to 1800. runner_guard() is entered for the preflight and the reservation. The
    bridge passes the context that refuses while a runner-kind operation runs. child is the argv that runs mentat.audit_run.
    """
    state = Path(state).expanduser().resolve()
    if not isinstance(aid, str) or audit_run.AUDIT_ID.fullmatch(aid) is None:
        raise workspace.WorkspaceError("invalid_request", "auditId must be 32 lowercase hexadecimal characters")
    if again_of is None:
        seconds = 1800 if seconds is None else seconds
    else:
        if backend is not None or cost_cap is not None:
            raise workspace.WorkspaceError("invalid_request", "Run Again takes its backend and costCap from the audit")
        parent = audit_run.get(state, again_of)
        backend, cost_cap = parent["backend"], parent["costCap"]
        seconds = parent["seconds"] if seconds is None else seconds
    backend, cost_cap = _limits(backend, seconds, cost_cap, 3600)
    if _replays(state, aid, wid, seconds, backend, cost_cap, again_of):
        return audit_run.get(state, aid)
    info = workspace.get(state, wid)
    _key_preflight(backend)
    _claude_preflight(backend)
    with runner_guard():
        subject = scope.approval_subject(state, wid)
        subject_digest = digest(json_bytes(subject))
        entry = _scope_entry(decisions.read(state), subject_digest)
        if entry is None:
            raise workspace.WorkspaceError("invalid_request", "Approve the current scope at Gate A")
        config = validate_config(decode_json(gitio.read_file(Path(info["copy"]), info["head"], workspace.CONFIG)))
        worker_docker.runner_ready(config)
        _backend_preflight(backend)
        audits = state / "audits"
        audits.mkdir(parents=True, exist_ok=True)
        with _locked(audits / ".lock"):
            if _replays(state, aid, wid, seconds, backend, cost_cap, again_of):
                return audit_run.get(state, aid)
            # A retry under a new auditId, after a timeout or error, must not start a second audit for this copy.
            if any(audit["status"] in audit_run.ACTIVE for audit in audit_run.list(state, wid)):
                raise workspace.WorkspaceError("conflict", "An audit is already active for this copy")
            run = campaign.admit(state, wid, subject_digest, again_of)
            _campaign_record(state, subject_digest, wid, entry)
            context = _owner_context(state, subject_digest, aid, run, again_of)
            owner = _reserve(audits / aid, {
                "version": 1, "auditId": aid, "workspaceId": wid, "copy": info["copy"], "seconds": seconds,
                "backend": backend, "costCap": cost_cap, "createdAt": evidence.now(),
                "approval": {"requestId": entry["requestId"], "entryDigest": entry["digest"],
                             "subjectDigest": subject_digest},
                "subject": subject, "status": "queued", "campaignId": subject_digest, "run": run,
                "againOf": again_of, "ownerContextDigest": digest(context),
            }, lambda owner_lock: runqueue.enqueue("audit", aid, state, info["copy"], owner_lock), context)
        try:
            _spawn(state, audits / aid, info["copy"], owner, child, _CHILD_ENV)
        finally:
            os.close(owner)
    return audit_run.get(state, aid)


def cohort_import(state: Path, cid: str, wid: str, folder: Path) -> dict:
    """Import a cohort folder for the workspace's current approved scope, and return the cohort. A stored cohort is
    replayed before the scope's current approval is looked at."""
    state = Path(state).expanduser().resolve()
    replayed = cohort.replay(state, cid, wid, folder)
    if replayed is not None:
        return replayed
    entry = _scope_entry(decisions.read(state), digest(json_bytes(scope.approval_subject(state, wid))))
    return cohort.create(state, cid, wid, folder, entry)


def _cohort_replay(started: dict, wanted: dict) -> dict:
    """A started cohort is returned for the same backend, seconds and costCap, and conflicts for any other."""
    if started["start"] != wanted:
        raise workspace.WorkspaceError("conflict", "The cohort is already started with other settings")
    return started


def _cohort_context(aid: str, cid: str, slot: str, applied: dict) -> bytes:
    """owner-context.json for one slot: the config and files the child reads by digest. A cohort run has no feedback or carry."""
    return json_bytes({"version": 1, "auditId": aid, "cohortId": cid, "slot": slot, "suggestions": [], "answers": [],
                       "carried": None, "applied": {"config": applied["config"]["sha256"], "files": applied["files"]}})


def _unreserved(state: Path, cid: str, record: dict) -> list[dict]:
    """The cases of a cohort that have no audit receipt yet, control first."""
    return [case for case in record["cases"]
            if not (state / "audits" / cohort.audit_id(cid, case["slot"]) / "receipt.json").is_file()]


def cohort_start(state: Path, cid: str, backend: str, seconds: int | None = None, cost_cap: float | None = None, *,
                 runner_guard: Callable[[], AbstractContextManager], child=CHILD) -> dict:
    """Preflight, then reserve the slots that have no receipt, the control first, and spawn one audit child per slot reserved.

    A refusal writes nothing. A start with the same backend, seconds and costCap returns the cohort; other values conflict.
    A replay reserves and spawns only the slots with no receipt, so a start interrupted part way is completed by its replay.
    runner_guard() is entered for the preflight and the reservation, as for audit_start.
    """
    state = Path(state).expanduser().resolve()
    seconds = 1800 if seconds is None else seconds
    backend, cost_cap = _limits(backend, seconds, cost_cap, 3600)
    wanted = {"backend": backend, "seconds": seconds, "costCap": cost_cap}
    started = cohort.status(state, cid)
    if started["start"] is not None:
        _cohort_replay(started, wanted)
    record = evidence.read_json(state / "cohorts" / cid / "cohort.json")
    if not _unreserved(state, cid, record):
        return started
    _key_preflight(backend)
    _claude_preflight(backend)
    with runner_guard():
        subjects = {case["slot"]: cohort.case_subject(state, cid, case["slot"])
                    for case in _unreserved(state, cid, record)}
        config = validate_config(decode_json(
            (state / "cohorts" / cid / "files" / record["applied"]["config"]["sha256"]).read_bytes()))
        worker_docker.runner_ready(config)
        _backend_preflight(backend)
        audits = state / "audits"
        audits.mkdir(parents=True, exist_ok=True)
        with _locked(audits / ".lock"):
            started = cohort.status(state, cid)
            if started["start"] is not None:
                _cohort_replay(started, wanted)
            missing = _unreserved(state, cid, record)
            if not missing:
                return started
            paths = [audits / cohort.audit_id(cid, case["slot"]) for case in missing]
            owners, seqs = [], []
            try:
                # Every receipt is written before any queue ticket, and the tickets follow in slot order, so the control
                # has the lowest seq. A failure part way removes the receipts it wrote, and a replay starts them again.
                for case, path in zip(missing, paths, strict=True):
                    slot, subject = case["slot"], subjects[case["slot"]]
                    context = _cohort_context(path.name, cid, slot, record["applied"])
                    owners.append(_claim(path, context))
                    evidence.write_record(path / "receipt.json", json_bytes({
                        "version": 1, "auditId": path.name, "workspaceId": record["workspaceId"], "cohortId": cid,
                        "slot": slot, "copy": subject["copy"], "seconds": seconds, "backend": backend,
                        "costCap": cost_cap, "createdAt": evidence.now(), "approval": record["approval"],
                        "subject": subject, "status": "queued", "queueSeq": None, "campaignId": None, "run": None,
                        "againOf": None, "ownerContextDigest": digest(context),
                    }))
                for case, path in zip(missing, paths, strict=True):
                    enqueue = functools.partial(runqueue.enqueue, "audit", path.name, state,
                                                subjects[case["slot"]]["copy"])
                    _queue(path, lambda owner, enqueue=enqueue: seqs.append(enqueue(owner)) or seqs[-1])
            except BaseException:
                # A ticket left behind would read as live once a replay re-claims its owner.lock, and block the queue.
                for seq in seqs:
                    runqueue.drop(seq)
                for owner in owners:
                    os.close(owner)
                for path in paths:
                    shutil.rmtree(path, ignore_errors=True)
                raise
            reserved = list(zip(missing, paths, owners, strict=True))
        try:
            for case, path, owner in reserved:
                _spawn(state, path, subjects[case["slot"]]["copy"], owner, child, _CHILD_ENV)
        finally:
            for _, _, owner in reserved:
                os.close(owner)
    return cohort.status(state, cid)


def cohort_get(state: Path, cid: str) -> dict:
    return cohort.status(Path(state).expanduser().resolve(), cid)


def cohort_list(state: Path, wid: str) -> dict:
    return {"cohorts": cohort.summaries(Path(state).expanduser().resolve(), wid)}


def evidence_export(state: Path, *, run_id: str | None = None, campaign_id: str | None = None,
                    cohort_id: str | None = None, out: Path) -> dict:
    """Write the evidence bundle of one run, campaign or cohort to the new directory out. Give exactly one of them."""
    given = [(kind, value) for kind, value in (("run", run_id), ("campaign", campaign_id), ("cohort", cohort_id))
             if value is not None]
    if len(given) != 1:
        raise workspace.WorkspaceError("invalid_request", "Give exactly one of runId, campaignId or cohortId")
    kind, value = given[0]
    return evidence_bundle.export(state, kind, value, out)


def evidence_check(state: Path, run_id: str) -> dict:
    """The local integrity check of one saved run, and where its bundle is. Nothing is copied."""
    bundle, record = decision.saved_run(state, run_id)
    with decision.saved_record():
        result = {"status": "pass", "run_status": record["status"], "run_id": run_id,
                  "bundle": str(bundle.resolve()), "manifest": str((bundle / "manifest.json").resolve())}
        if "source_qualification_status" in record:
            result["source_qualification_status"] = record["source_qualification_status"]
    return result


def evidence_verify(path: Path) -> dict:
    return evidence_bundle.verify(path)


def evidence_inspect(state: Path, run_id: str, pin: dict | None = None) -> dict:
    """One saved project verification's claims, checks and environment, without local paths, commands or logs.

    pin is {repo, ref}: the run must be the one that pinned reference names in that repository.
    """
    if pin is None:
        _, record, manifest = decision.saved_run_snapshot(state, run_id)
    else:
        _, record, manifest = evidence_projection.pin(state, pin["repo"], pin["ref"])
    if record.get("kind") != "project-verification" or record["run_id"] != run_id:
        raise ValueError("Unsupported saved verification record")
    return evidence_projection.inspect_view(record, manifest)


def evidence_compare(state: Path, before: str, after: str, *, across_contracts: bool, pins: dict | None = None) -> dict:
    """The full comparison of two saved runs, by run ID.

    pins is {repo, before, after}: each side must be the run its pinned reference names, and keeps that manifest.
    """
    if pins is None:
        before_path, before_record = evidence.read_run(state, before)
        after_path, after_record = evidence.read_run(state, after)
    else:
        before_path, before_record, before_manifest = evidence_projection.pin(state, pins["repo"], pins["before"])
        after_path, after_record, after_manifest = evidence_projection.pin(state, pins["repo"], pins["after"])
        if (before_record["run_id"], after_record["run_id"]) != (before, after):
            raise ValueError("Run does not match pinned project reference")
    comparison = evidence.compare_saved_runs(before_path, before_record, after_path, after_record,
                                             across_contracts=across_contracts)
    if pins is not None:  # the race check: each run's manifest is still the one its pin named
        if comparison["before"]["manifest_digest"] != before_manifest or (
                comparison["after"]["manifest_digest"] != after_manifest):
            raise ValueError("Evidence changed during comparison")
    return comparison


_NOT_COMPARED = ("copy", "cohortId", "workspaceId")


def _verdicts(state: Path, aid: str) -> dict:
    """A completed audit's rules by obligation: each status, with its checks' exit codes and failed lines."""
    if audit_run.get(state, aid)["status"] != "completed":
        raise workspace.WorkspaceError("invalid_request", "The audit is not completed")
    return {rule["obligationId"]: {"status": rule["status"], "checks": [
                {"exitCode": check["exitCode"], "failedLine": check["failedLine"]} for check in rule["checks"]]}
            for rule in audit_run.result(state, aid)["rules"]}


def _inputs(state: Path, aid: str) -> dict:
    """The subject an audit ran on, without where it ran, plus the run's limits."""
    receipt = evidence.read_json(state / "audits" / aid / "receipt.json")
    subject = {key: value for key, value in receipt["subject"].items() if key not in _NOT_COMPARED}
    return {**subject, "seconds": receipt["seconds"], "backend": receipt["backend"], "costCap": receipt["costCap"]}


def audit_compare(state: Path, a: str, b: str) -> dict:
    """Compare two completed audits: each rule's status and checks, and whether their inputs match.

    rules has one entry per obligation of either audit, with its a and b verdicts (None when that audit has no such rule)
    and same. inputs lists the keys whose values differ.
    """
    state = Path(state).expanduser().resolve()
    left, right = _verdicts(state, a), _verdicts(state, b)
    rules = [{"obligationId": obligation, "same": left.get(obligation) == right.get(obligation),
              "a": left.get(obligation), "b": right.get(obligation)}
             for obligation in dict.fromkeys([*left, *right])]
    inputs_a, inputs_b = _inputs(state, a), _inputs(state, b)
    differences = sorted(key for key in {*inputs_a, *inputs_b} if inputs_a.get(key) != inputs_b.get(key))
    return {"rules": rules, "inputs": {"same": not differences, "differences": differences}}


def audit_log(state: Path, aid: str, after: int | None = None, limit: int = 65536) -> dict:
    return audit_run.log(state, aid, after, limit)


def _runs_dir(state: Path) -> Path:
    return state / "autonomy" / "runs"


def _policy_path(state: Path, repo: Path) -> Path:
    return state_path(repo, state).parent / "policy.json"


def _committed(repo: Path) -> bool:
    try:
        load_config(repo, "HEAD")
    except (ValueError, RuntimeError):
        return False
    return True


def _active(state: Path, repo: Path) -> bool:
    return any(run["status"] in autonomy_run.ACTIVE for run in autonomy_run.runs(state, str(repo)))


def _policy_view(policy: dict) -> dict:
    authority = merge_authority(policy)
    return {"mergePolicy": authority["mode"] if authority is not None else "github-protected",
            "autoMerge": policy["auto_merge"], "sessionSeconds": policy["session_seconds"],
            "concurrency": policy["concurrency"], "maxAttempts": policy["max_attempts"],
            "reviewRounds": policy["review_rounds"], "localChecks": policy["mandatory_local_checks"],
            "workerChecks": policy["mandatory_worker_checks"], "sourceChecks": policy["mandatory_source_checks"],
            "imageId": policy["worker_profile"]["image_id"]}


def _source(state: Path, repo: Path) -> Path:
    """The repository rule of the M9 amendment. A directory that is not a Git repository is refused here: check_source's
    filter check runs git config first, which fails there with an error instead of the refusal."""
    if subprocess.run(["git", "-C", str(repo), "rev-parse", "--show-toplevel"], stdin=subprocess.DEVNULL,
                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=git_env(), timeout=10).returncode != 0:
        raise workspace.WorkspaceError("invalid_request", "repo must be a Git repository")
    return workspace.check_source(state, repo)


def autonomy_init(state: Path, repo: Path, merge_policy: str = "github-protected", trust: bool = False) -> dict:
    """Write .mentat/workspace.json when it is missing, then pin the policy once per state, as `mentat init` does.
    Refused while a run of this repository is active, before anything is written."""
    state = Path(state).expanduser().resolve()
    repo = _source(state, repo)
    if merge_policy not in MERGE_POLICIES:
        raise workspace.WorkspaceError("invalid_request", "mergePolicy must be github-protected or controller-private")
    _runs_dir(state).mkdir(parents=True, exist_ok=True)
    with _locked(_runs_dir(state) / ".lock"):
        if _active(state, repo):
            raise workspace.WorkspaceError("conflict", ACTIVE_RUN)
        try:
            config = initialize(repo)
        except colima.RunnerError:
            raise
        except (ValueError, RuntimeError) as exc:
            raise workspace.WorkspaceError("invalid_request", str(exc)) from exc
        try:
            policy = pin_policy(repo, state, config, merge_policy=merge_policy, trust_configured_checks=trust)
        except colima.RunnerError:  # no pinned image: the runner's own next action
            raise
        except ValueError as exc:
            raise workspace.WorkspaceError("conflict", str(exc)) from exc
    return {"repo": str(repo), "configCommitted": _committed(repo), "policy": _policy_view(policy)}


def _sessions(store: Store) -> list[dict]:
    return [{"sessionId": row["id"], "status": row["status"], "head": row["head"], "base": row["base"],
             "createdAt": _iso(row["started_at"]), "deadline": _iso(row["deadline"])} for row in store.sessions(100)]


def _iso(seconds: float) -> str:
    return datetime.fromtimestamp(seconds, UTC).isoformat(timespec="seconds")


def autonomy_list(state: Path, repo: Path) -> dict:
    state = Path(state).expanduser().resolve()
    repo = _source(state, repo)
    path = state_path(repo, state)
    initialized = _policy_path(state, repo).is_file()
    policy, policy_error = None, None
    if initialized:
        try:
            policy = _policy_view(load_policy_path(path))
        except (OSError, ValueError, KeyError, TypeError) as exc:  # an unreadable or unsupported policy still lists the runs and sessions
            policy_error = (str(exc) or type(exc).__name__)[:1000]
    return {"initialized": initialized, "configCommitted": _committed(repo), "policy": policy,
            "policyError": policy_error, "runs": autonomy_run.runs(state, str(repo)),
            "sessions": _sessions(Store(path)) if path.is_file() else []}


def _surface(value: object) -> str:
    """A repo-relative tracked path of at most 1024 bytes."""
    try:
        if not isinstance(value, str) or len(value.encode()) > 1024:
            raise ValueError
        return safe_relative_path(value)
    except ValueError as exc:
        raise workspace.WorkspaceError("invalid_request", "specSurface must be a repo-relative path of at most 1024 bytes") from exc


def _run_replays(path: Path, identity: dict) -> bool:
    """True when the run ID already has a receipt with this identity. A receipt with other settings is a conflict."""
    if not (path / "receipt.json").is_file():
        return False
    receipt = evidence.read_json(path / "receipt.json")
    if {key: receipt[key] for key in identity} != identity:
        raise workspace.WorkspaceError("conflict", "The run ID was already used with other settings")
    return True


def autonomy_start(state: Path, rid: str, repo: Path, *, session: str | None = None, spec_surface: str | None = None,
                   seconds: int | None = None, backend: str | None = None, cost_cap: float | None = None,
                   runner_guard: Callable[[], AbstractContextManager], child=AUTONOMY_CHILD) -> dict:
    """Preflight, reserve, queue and spawn one autonomy run, and return its snapshot. session is resumed when given, and
    a new session is created otherwise. A refusal writes nothing. runner_guard() is entered for the runner check and the
    reservation, as for audit_start. child is the argv that runs mentat.autonomy_run.
    """
    state = Path(state).expanduser().resolve()
    path = autonomy_run.directory(state, rid)
    repo = _source(state, repo)
    if session is not None and (not isinstance(session, str) or SESSION_ID.fullmatch(session) is None):
        raise workspace.WorkspaceError("invalid_request", "sessionId must be 32 lowercase hexadecimal characters")
    if spec_surface is not None:
        if session is not None:
            raise workspace.WorkspaceError("invalid_request", "surface scope is inferred on resume")
        spec_surface = _surface(spec_surface)
    seconds = 3600 if seconds is None else seconds
    backend, cost_cap = _limits(backend, seconds, cost_cap, AUTONOMY_SECONDS)
    identity = {"repo": str(repo), "mode": "run" if session is None else "resume", "specSurface": spec_surface,
                "seconds": seconds, "backend": backend, "costCap": cost_cap}
    if session is not None:
        identity["sessionId"] = session  # a run's session is set by its child, so only a resume's is part of its identity
    if _run_replays(path, identity):
        return autonomy_run.get(state, rid)
    if not _policy_path(state, repo).is_file():
        raise workspace.WorkspaceError("invalid_request", "Initialize autonomy for this repository")
    head = git(repo, "rev-parse", "HEAD")
    try:
        config = load_config(repo, head)
    except (ValueError, RuntimeError) as exc:
        raise workspace.WorkspaceError("invalid_request", "Commit .mentat/workspace.json first") from exc
    if state_path(repo, state).with_suffix(".termination-unconfirmed").exists():
        raise workspace.WorkspaceError("invalid_request", "Restart the Runner in Setup, then resume")
    if git(repo, "status", "--porcelain"):
        raise workspace.WorkspaceError("invalid_request", "commit or preserve working-tree changes before running autonomous work")
    try:
        check_policy(config, load_policy_path(state_path(repo, state)))
    except colima.RunnerError:
        raise
    except ValueError as exc:
        raise workspace.WorkspaceError("invalid_request", str(exc)) from exc
    if session is not None:
        status = _session_store(state, repo, session).session(session)["status"]
        if status in ("completed", "invalidated"):
            raise workspace.WorkspaceError("invalid_request", f"The session is {status}; start a new session")
    _key_preflight(backend)
    _claude_preflight(backend)
    with runner_guard():
        worker_docker.runner_ready(config)
        _backend_preflight(backend)
        _runs_dir(state).mkdir(parents=True, exist_ok=True)
        with _locked(_runs_dir(state) / ".lock"):
            if _run_replays(path, identity):
                return autonomy_run.get(state, rid)
            if _active(state, repo):
                raise workspace.WorkspaceError("conflict", ACTIVE_RUN)
            receipt = {"version": 1, "runId": rid, "repo": str(repo), "mode": identity["mode"], "sessionId": session,
                       "specSurface": spec_surface, "seconds": seconds, "backend": backend, "costCap": cost_cap,
                       "head": head, "createdAt": evidence.now(), "status": "queued"}
            owner = _reserve(path, receipt, lambda owner_lock: runqueue.enqueue("autonomy", rid, state, str(repo), owner_lock), None)
        try:
            _spawn(state, path, repo, owner, child, _AUTONOMY_ENV)
        finally:
            os.close(owner)
    return autonomy_run.get(state, rid)


def autonomy_get(state: Path, rid: str) -> dict:
    return autonomy_run.get(state, rid)


def autonomy_events(state: Path, rid: str, after: int = 0, limit: int = 1000) -> dict:
    return autonomy_run.events(state, rid, after, limit)


def autonomy_log(state: Path, rid: str, after: int | None = None, limit: int = 65536) -> dict:
    return autonomy_run.log(state, rid, after, limit)


def autonomy_cancel(state: Path, rid: str) -> dict:
    return autonomy_run.cancel(state, rid)


def _session_store(state: Path, repo: Path, session: str) -> Store:
    """The repository's Store, which must hold the session. A read never creates a Store."""
    path = state_path(repo, state)
    if not path.is_file():
        raise workspace.WorkspaceError("not_found", "Session not found")
    store = Store(path)
    try:
        store.session(session)
    except ValueError as exc:  # the Store's unknown-session refusal
        raise workspace.WorkspaceError("not_found", "Session not found") from exc
    return store


def _projected(store: Store, session: str) -> tuple[dict, dict]:
    """The session's ledger snapshot and its bounded projection. A capacity refusal is a refusal of the session; a timeout
    or a failed projection is transient, so the caller retries."""
    try:
        raw = store.integration_snapshot(session)
        return raw, project(raw, store_path=store.path)
    except IntegrationCapacityError as exc:
        raise workspace.WorkspaceError("invalid_request", "The session is too large to read; start a new session") from exc
    except (OSError, RuntimeError, TimeoutError, ValueError, sqlite3.Error) as exc:
        raise workspace.WorkspaceError("internal", "Autonomy state is unavailable; try again") from exc


def _outcomes(events: list[dict], kind: str) -> list[dict]:
    """One entry per publication or merge event, in seq order: its head, its status and its URL when it has one."""
    entries = []
    for event in events:
        if event["kind"] == kind:
            result = event["payload"]["result"]
            entries.append({"head": event["payload"]["head"], "status": result["status"],
                            **({"url": result["url"]} if "url" in result else {})})
    return entries


def _blocked_by(events: list[dict]) -> list[str]:
    for event in reversed(events):
        if event["kind"] == "session_checkpoint":
            return sorted(event["payload"]["blocked_by"])
    return []


def autonomy_status(state: Path, repo: Path, session: str) -> dict:
    state = Path(state).expanduser().resolve()
    repo = _source(state, repo)
    store = _session_store(state, repo, session)
    raw, projection = _projected(store, session)
    return {"sessionId": session, "status": projection["session"]["status"], "head": projection["session"]["head"],
            "base": projection["session"]["base"], "revision": raw["revision"], "freshness": projection["freshness"],
            "counts": {key: len(projection[key]) for key in RESOURCES}, "blockedBy": _blocked_by(raw["events"]),
            "publications": _outcomes(raw["events"], "publication"), "merges": _outcomes(raw["events"], "merge"),
            "pendingFeedback": len(store.pending_feedback(session, limit=100))}


def _page(resource: str, items: list[dict], offset: int, limit: int, revision: int) -> dict:
    """One records page. An item that alone exceeds the bound is replaced by a marker; trailing items are dropped until
    the encoded result fits."""
    total = len(items)
    window = [item if len(json_bytes(item)) <= PAGE_BYTES else
              {"id": item["id"] if isinstance(item.get("id"), str) else "unavailable", "unavailable_fields": ["item"]}
              for item in items[offset:offset + limit]]
    count = len(window)
    while True:
        end = offset + count
        result = {"resource": resource, "offset": offset, "total": total, "next": end if end < total else None,
                  "revision": revision, "items": window[:count]}
        if count == 0 or len(json_bytes(result)) <= PAGE_BYTES:
            return result
        count -= 1


def autonomy_records(state: Path, repo: Path, session: str, resource: str, offset: int = 0, limit: int = 25,
                     revision: int | None = None) -> dict:
    state = Path(state).expanduser().resolve()
    repo = _source(state, repo)
    if resource not in RESOURCES:
        raise workspace.WorkspaceError("invalid_request", f"resource must be one of {', '.join(RESOURCES)}")
    if isinstance(offset, bool) or type(offset) is not int or offset < 0:
        raise workspace.WorkspaceError("invalid_request", "offset must be a nonnegative integer")
    if isinstance(limit, bool) or type(limit) is not int or not 1 <= limit <= 100:
        raise workspace.WorkspaceError("invalid_request", "limit must be from 1 to 100")
    store = _session_store(state, repo, session)
    raw, projection = _projected(store, session)
    if revision is not None and revision != raw["revision"]:
        raise workspace.WorkspaceError("conflict", "The session changed; reload from the first page")
    return _page(resource, projection[resource], offset, limit, raw["revision"])


def autonomy_feedback(state: Path, repo: Path, session: str, request_id: str, message: str) -> dict:
    """Record feedback in the session ledger, never in the decision journal. A replay of request_id returns its seq."""
    state = Path(state).expanduser().resolve()
    repo = _source(state, repo)
    if not isinstance(request_id, str) or REQUEST_ID.fullmatch(request_id) is None:
        raise workspace.WorkspaceError("invalid_request", "requestId must be 1 to 128 letters, digits, dots, underscores, tildes or hyphens")
    if not isinstance(message, str) or not message.strip() or len(message.encode()) > 8192:
        raise workspace.WorkspaceError("invalid_request", "message must be nonblank and at most 8192 bytes")
    store = _session_store(state, repo, session)
    try:  # the Store answers a replay before it checks the session, so a replay of a finished session returns its seq
        receipt, _ = store.integration_control(session, request_id, "feedback", {"message": message}, None, active=True)
    except ValueError as exc:
        if str(exc) == "control conflict":
            raise workspace.WorkspaceError("conflict", "The request ID was already used for another message") from exc
        if str(exc) == "control capacity":
            raise workspace.WorkspaceError("conflict", "The session has too many feedback messages") from exc
        if str(exc) == "control unavailable":  # completed or invalidated
            status = store.session(session)["status"]
            raise workspace.WorkspaceError("invalid_request", f"The session is {status}; start a new session") from exc
        raise
    return {"status": "recorded", "seq": receipt["event_seq"]}


def ensure_queue_empty() -> None:
    """Refuse a runner change while any queued or running ticket exists, in any STATE."""
    if runqueue.entries():
        raise workspace.WorkspaceError(
            "conflict", "The runner queue is not empty; wait for queued work to finish before changing the runner")


def _queue_entry(entry: dict, here: str) -> dict:
    """Another STATE's ticket shows only its kind, position and running state."""
    if entry["state"] != here:
        return {"position": entry["position"], "kind": entry["kind"], "running": entry["running"], "local": False}
    return {"position": entry["position"], "kind": entry["kind"], "ref": entry["ref"], "label": entry["label"],
            "local": True, "running": entry["running"], "createdAt": entry["createdAt"]}


def queue_list(state: Path) -> dict:
    here = str(Path(state).expanduser().resolve())
    return {"entries": [_queue_entry(entry, here) for entry in runqueue.entries()]}


_SECRETS = {"openai": keychain.OPENAI, "notion": keychain.NOTION}


def secret_status(name: str) -> dict:
    """Whether a Keychain secret is set, its last four characters, and the Keychain error when it could not be read.
    The secret itself is never returned."""
    status = keychain.status(_SECRETS[name])
    value = {"set": status["present"], "last4": status["last4"]}
    if "error" in status:
        value["error"] = status["error"]
    return value


def set_secret(name: str, value: str) -> dict:
    try:
        keychain.store(_SECRETS[name], value)
    except ValueError as exc:  # the format check; its message never echoes the value
        raise workspace.WorkspaceError("invalid_request", str(exc)) from exc
    except keychain.KeychainError as exc:
        raise workspace.WorkspaceError("internal", str(exc)) from exc
    return {"set": True, "last4": value[-4:]}


def clear_secret(name: str) -> dict:
    try:
        keychain.delete(_SECRETS[name])
    except keychain.KeychainError as exc:
        raise workspace.WorkspaceError("internal", str(exc)) from exc
    return {"set": False, "last4": None}


def lean_image_build() -> dict:
    """Build the Mentat Lean image. Network is used only by this build."""
    return image.build_lean()


def lean_status() -> dict:
    """The Lean version and the current image ID, or the next action that gets one. Reads only."""
    version = proof_checker.LEAN_VERSION
    try:
        return {"version": version, "imageId": proof_checker.lean_image(), "next": "none"}
    except colima.RunnerError as exc:
        if exc.next == "build_lean_image":
            return {"version": version, "imageId": None, "next": "build_lean_image"}
        # The runner is not running, so no image can be read; install_colima is shown as starting the runner.
        return {"version": version, "imageId": None,
                "next": "recreate_runner" if exc.next == "recreate_runner" else "start_runner"}


def _proof_campaign(state: Path, campaign_id) -> None:
    """Refuse a well-formed ID that names no campaign. A malformed ID is refused by proof as invalid."""
    if isinstance(campaign_id, str) and PROOF_ID.fullmatch(campaign_id) and not (
            state / "proof-campaigns" / campaign_id).exists():
        raise workspace.WorkspaceError("not_found", "Proof campaign not found")


def proof_prepare(state: Path, repo: Path, base: str, revision: str, out: str, targets: list[str] | None = None) -> dict:
    """Freeze the approved targets of a candidate into a new campaign and its task folder. A refusal writes nothing.

    The caller holds the runner queue turn. out is an absolute path that must not exist.
    """
    if not isinstance(out, str) or not Path(out).is_absolute():
        raise workspace.WorkspaceError("invalid_request", "out must be an absolute path")
    project = load_project(repo, base)
    state = evidence.state_directory(state, candidate_root=project.root)
    result = proof.prepare(state, project, snapshot(project.root, revision), decision.approval(state, project),
                           Path(out), targets=targets)
    return {**result, "task_directory": str(Path(out))}  # the manifest's form of out


def proof_check_refusals(state: Path, campaign_id: str, submission: str) -> None:
    """The refusals of proof_check that need no runner, so the bridge makes them before its operation exists."""
    state = evidence.state_directory(state, create=False)
    _proof_campaign(state, campaign_id)
    if not isinstance(submission, str) or not Path(submission).is_absolute():
        raise workspace.WorkspaceError("invalid_request", "submission must be an absolute directory")
    proof.check_refusals(state, campaign_id, Path(submission))


def proof_check(state: Path, campaign_id: str, submission: str) -> dict:
    """Check one submission directory against a campaign. The caller holds the runner queue turn."""
    proof_check_refusals(state, campaign_id, submission)
    return proof.check(evidence.state_directory(state, create=False), campaign_id, Path(submission))


def proof_get(state: Path, campaign_id: str) -> dict:
    state = evidence.state_directory(state, create=False)
    _proof_campaign(state, campaign_id)
    return proof.summary(state, campaign_id)


def proof_list(state: Path, repo: Path, base: str | None = None, revision: str | None = None) -> dict:
    state = evidence.state_directory(state, create=False)
    try:
        root = repo_root(repo)
    except ValueError as exc:
        raise workspace.WorkspaceError("invalid_request", "repo must be a Git repository") from exc
    return {"campaigns": proof.summaries(state, str(root), base, revision)}


def proof_campaign_ids(value: list[str] | None) -> list[str] | None:
    """The proofCampaigns of a verification: none, or from 1 to 8 distinct campaign IDs."""
    if value is None:
        return None
    if (not isinstance(value, list) or not 1 <= len(value) <= PROOF_CAMPAIGNS
            or not all(isinstance(item, str) and PROOF_ID.fullmatch(item) for item in value)
            or len(set(value)) != len(value)):
        raise workspace.WorkspaceError("invalid_request", "proofCampaigns must be 1 to 8 distinct campaign IDs")
    return value


def notion_token_status() -> dict:
    """system.status's notionToken: only set and last4. A Keychain error reads as unset, and its text stays out of the strict shape."""
    status = secret_status("notion")
    return {"set": status["set"], "last4": status["last4"]}


_NOTION_UNSET = "Set the Notion token in Setup or with mentat settings notion-token set"
_LOCAL_STALE = "missing or stale .mentat/claims.md; run mentat claims render"


def claims_render(repo: Path, base: str) -> dict:
    """The Claims Spec the contract at base renders to, and whether the committed .mentat/claims.md matches it."""
    _, _, contract, files = contract_inputs(repo, base)
    markdown = render_claims(contract)
    return {"base": base, "digest": hashlib.sha256(markdown).hexdigest(), "claims": len(contract.claims),
            "inSync": files.get("claims.md") == markdown, "markdown": markdown.decode()}


def claims_write(repo: Path) -> None:
    """The working tree's .mentat/claims.md: the only file the Claims Spec writes."""
    write_claims(repo)


def claims_notion_preflight(page: str) -> str:
    """The page ID a claims start binds. Refused before any Notion request, when the page or the token is missing."""
    try:
        target = claims_notion.page_id(page)
    except ValueError as exc:
        raise workspace.WorkspaceError("invalid_request", str(exc)) from exc
    try:
        present = keychain.present(keychain.NOTION)
    except keychain.KeychainError as exc:
        raise workspace.WorkspaceError("internal", str(exc)) from exc
    if not present:
        raise workspace.WorkspaceError("invalid_request", _NOTION_UNSET)
    return target


def claims_sync(repo: Path, base: str | None, page: str | None, *, publish: bool) -> dict:
    """Check the Claims Spec at base (the working tree when None) and, when page is given, its Notion copy.
    Notion is contacted only when the local copy passes, and the token is read only then, once."""
    if page is not None and base is None:
        raise workspace.WorkspaceError(
            "invalid_request", "Notion Claims Spec operations require --base with a full commit ID")
    target = None if page is None else claims_notion.page_id(page)
    content, local = checked_claims(repo, base)
    if not local:
        return {"local": "violation", "notion": None, "pageId": target, "detail": _LOCAL_STALE}
    if base is None or target is None:  # a page always comes with a base, so this is the local-only check
        return {"local": "pass", "notion": None, "pageId": None, "detail": ".mentat/claims.md is up to date"}
    try:
        token = keychain.read(keychain.NOTION)
    except keychain.KeychainError as exc:
        raise workspace.WorkspaceError("internal", str(exc)) from exc
    if token is None:
        raise workspace.WorkspaceError("invalid_request", _NOTION_UNSET)
    in_sync = claims_notion.notion_claims(target, content, base, token=token, publish=publish)
    detail = "Notion Claims Spec is in sync" if in_sync else "Notion Claims Spec is missing or stale"
    return {"local": "pass", "notion": "pass" if in_sync else "violation", "pageId": target, "detail": detail}
