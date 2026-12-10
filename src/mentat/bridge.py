"""Local versioned JSONL bridge for Duke: project verification, evidence and decisions."""

import fcntl
import os
import re
import secrets
import shutil
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path

from . import (
    audit_run,
    autonomy_run,
    claims_notion,
    colima,
    decision,
    decisions,
    evidence,
    evidence_projection,
    image,
    proof,
    proof_checker,
    reaper,
    runqueue,
    scope_dry_run,
    service,
    verification,
    worker_docker,
    workspace,
)
from .autonomy_claude import claude_status, forget_claude_status
from .autonomy_runtime import Cancellable, codex_status
from .canonical import decode_json, json_bytes
from .gitio import verify_revision
from .image_templates import TEMPLATES
from .project import load_project
from .project_formal import run_formal, tool_info
from .runner import docker, run_behavior, runner_info
from .service import MAX_MESSAGE

PROTOCOL = 2
ACTOR = "duke_local_operator"
_SCOPE = {"repo", "base"}
_CANDIDATE = _SCOPE | {"revision"}
_CLAIMS = _SCOPE | {"operationId", "notion"}
_CLAIMS_KINDS = ("claims.check", "claims.publish")  # they make no runner or queue calls, so runner operations do not block them
_TARGET_KEYS = {"workspaceId", "auditId", "obligationId"}
_ALLOWED = {
    "initialize": {"protocol"},
    "system.status": set(),
    "project.inspect": _SCOPE, "spec.check": _SCOPE | {"against"}, "spec.importOpenspec": _SCOPE,
    "verification.start": _CANDIDATE | {"operationId", "proofCampaigns"},
    "verification.cancel": {"operationId"}, "operation.get": {"operationId"},
    "runner.start": {"operationId", "recreate"}, "runner.stop": set(),
    "runner.image.build": {"operationId", "repo", "revision", "pin"},
    "proof.image.build": {"operationId"},
    "proof.prepare": {"operationId", "repo", "base", "revision", "out", "targets"},
    "proof.check": {"operationId", "campaignId", "submission"},
    "proof.get": {"campaignId"}, "proof.list": {"repo", "base", "revision"},
    "runs.list": _SCOPE, "runs.get": _SCOPE | {"runId", "revision"},
    "evidence.export": {"runId", "out", "campaignId", "cohortId"},
    "evidence.verify": {"path"},
    "evidence.compare": {"repo", "before", "after", "acrossContracts"},
    "evidence.inspect": _SCOPE | {"runId", "revision", "contractDigest"},
    "decision.prepare": _CANDIDATE | {"kind", "runId", "action", "reason", "requestId", "questionId"} | _TARGET_KEYS,
    "decision.commit": {"token", "requestId"},
    "decision.get": {"requestId"},
    "decision.list": {"kind", "subjectDigest", "limit"},
    "workspace.create": {"operationId", "repo", "template"},
    "workspace.get": {"workspaceId"}, "workspace.list": {"repo"},
    "scope.get": {"workspaceId"},
    "scope.save": {"workspaceId", "summary", "plan", "manifest", "requirements"},
    "scope.draft": {"operationId", "workspaceId"}, "scope.dryRun": {"operationId", "workspaceId"},
    "scope.diff": {"workspaceId", "against"},
    "audit.start": {"auditId", "workspaceId", "backend", "seconds", "costCap", "againOf"}, "audit.get": {"auditId"},
    "audit.events": {"auditId", "after", "limit"}, "audit.log": {"auditId", "after", "limit"},
    "audit.cancel": {"auditId"}, "audit.result": {"auditId"}, "audit.list": {"workspaceId"},
    "campaign.get": {"campaignId"},
    "cohort.import": {"cohortId", "workspaceId", "folder"}, "cohort.start": {"cohortId", "backend", "seconds", "costCap"},
    "cohort.get": {"cohortId"}, "cohort.list": {"workspaceId"},
    "claims.render": _SCOPE, "claims.check": _CLAIMS, "claims.publish": _CLAIMS,
    "queue.list": set(), "settings.setApiKey": {"key"}, "settings.clearApiKey": set(),
    "settings.setNotionToken": {"token"}, "settings.clearNotionToken": set(), "settings.claudeSignIn": set(),
    "autonomy.init": {"repo", "mergePolicy", "trustConfiguredChecks"},
    "autonomy.run": {"runId", "repo", "backend", "seconds", "costCap", "specSurface"},
    "autonomy.resume": {"runId", "repo", "sessionId", "backend", "seconds", "costCap"},
    "autonomy.get": {"runId"}, "autonomy.events": {"runId", "after", "limit"}, "autonomy.log": {"runId", "after", "limit"},
    "autonomy.cancel": {"runId"}, "autonomy.list": {"repo"}, "autonomy.status": {"repo", "sessionId"},
    "autonomy.records": {"repo", "sessionId", "resource", "offset", "limit", "revision"},
    "autonomy.feedback": {"repo", "sessionId", "requestId", "message"},
}
# The keys of each decision kind that names a target. reason is optional, except for intent.answers, where the service
# refuses a missing reason.
_TARGET_DECISION_KEYS = {
    decisions.SCOPE_APPROVAL: {"kind", "workspaceId", "requestId"},
    decisions.RULE_DECISION: {"kind", "auditId", "obligationId", "action", "reason", "requestId"},
    decisions.INTENT_ANSWER: {"kind", "auditId", "questionId", "reason", "requestId"},
}
METHODS = tuple(_ALLOWED)


def _string(params, key, *, maximum=4096):
    value = params.get(key)
    if not isinstance(value, str) or not value or len(value) > maximum or "\x00" in value:
        raise ValueError(f"Invalid {key}")
    return value


def _path(params, key):
    value = Path(_string(params, key))
    if not value.is_absolute():
        raise ValueError(f"{key} must be an absolute path")
    return value


def _targets(params):
    targets = params.get("targets")
    if targets is not None and (not isinstance(targets, list) or not all(isinstance(item, str) and item for item in targets)):
        raise ValueError("Invalid targets")
    return targets


def _sync_cancel(directory):
    fd = os.open(directory / "cancel", os.O_RDONLY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    evidence.sync_directory(directory)


_RUNNER_KINDS = ("runner.start", "runner.image.build", "proof.image.build", "workspace.create", "scope.draft", "scope.dryRun")
_QUEUED_KINDS = ("verification", "proof.prepare", "proof.check")  # these take a runner queue turn
_PROOF_KINDS = ("proof.prepare", "proof.check")  # their Lean step containers carry the operation label
_LABELLED_KINDS = (*_PROOF_KINDS, "verification")  # a verification's rechecks run Lean steps under the same label


class BridgeConflict(ValueError):
    """A runner change refused while another runner or image operation runs; `operation_id` names it."""

    code = "conflict"

    def __init__(self, message: str, operation_id: str) -> None:
        super().__init__(message)
        self.operation_id = operation_id


def _unreadable(receipt):
    return BridgeConflict(f"unreadable operation receipt {receipt['operationId']}; inspect or remove it",
                          receipt["operationId"])


class BridgeInternal(RuntimeError):
    """A failure of the runner itself; it is not the caller's fault, so it is not an invalid request."""

    code = "internal"


@contextmanager
def _operation_transition(directory):
    with (directory / "transition.lock").open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


@contextmanager
def _reserved(state):
    """The reservation lock that serialises runner changes, image builds, workspace creation and audit.start."""
    (state / "bridge-operations").mkdir(parents=True, exist_ok=True)
    with (state / "bridge-operations" / ".reservation.lock").open("a+b") as reservation:
        fcntl.flock(reservation, fcntl.LOCK_EX)
        yield


def _workspace_source(params, state):
    """The repo and template of a workspace.create. Refuses what workspace.create refuses, before its operation exists."""
    template = _string(params, "template", maximum=16)
    if template not in TEMPLATES:
        raise ValueError("template must be rust, python or node")
    return workspace.check_source(state, _path(params, "repo")), template


def _clear_termination_markers(state):
    """A recreated runner has no containers left, so the markers that refuse autonomy runs are cleared."""
    for marker in (state / "workspaces").glob("*/state.termination-unconfirmed"):
        marker.unlink(missing_ok=True)


def _kill_proof_steps(operation_id):
    """Kill the Lean step containers of a proof operation by label; each killed step fails, so its check is incomplete."""
    try:
        _, out, _ = docker(colima.CONTEXT, "ps", "-aq", "--filter",
                           f"label={proof_checker.OPERATION_LABEL}={operation_id}", timeout=20)
        ids = out.decode("ascii").split()
        if ids:
            docker(colima.CONTEXT, "kill", *ids, timeout=20)
    except ValueError as exc:  # runner.docker wraps every failure in ValueError
        raise BridgeInternal("Proof step containers could not be stopped") from exc


def _queued_position(seq):
    """The 1-based queue position of a ticket that has not started yet, or None once it runs or is gone."""
    waiting = [entry for entry in runqueue.entries() if entry["seq"] == seq and not entry["running"]]
    return waiting[0]["position"] if waiting else None


class Bridge:
    def __init__(self, state, *, notify=None, defer_notifications=False):
        self.state = Path(state)
        self.instance = secrets.token_hex(16)
        self.notify = notify or (lambda snapshot: None)
        self.workers = {}
        self.worker_lock = threading.RLock()
        self.closing = False
        self.defer_notifications = defer_notifications
        self.notification_gates = {}
        self.api_key = None  # system.status's apiKey; None until read, and after a change that failed
        self.notion_token = None  # system.status's notionToken, cached the same way

    def state_directory(self, project=None, *, create=True):
        return evidence.state_directory(self.state, create=create, candidate_root=project.root if project else None)

    def project(self, params):
        return load_project(_path(params, "repo"), _string(params, "base", maximum=64))

    def saved(self, params):
        state = self.state_directory()
        run_id = _string(params, "runId", maximum=32)
        bundle, record, manifest = decision.saved_run_snapshot(state, run_id)
        if record.get("kind") != "project-verification":
            raise ValueError("Run is not a project verification")
        if any(key in params for key in ("repo", "base")):
            project = self.project(params)
            self.state_directory(project)
            if any(record.get(k) != v for k, v in decision.scope(project).items() if k != "contract_digest"):
                raise ValueError("Run does not match project scope")
        return state, bundle, record, manifest

    def evidence_export(self, params):
        """One of three disjoint shapes: {runId, out}, {campaignId, out} or {cohortId, out}."""
        sources = [key for key in ("runId", "campaignId", "cohortId") if key in params]
        if len(sources) != 1:
            raise ValueError("Unexpected method parameters")
        out = _path(params, "out")
        state = self.state_directory()
        if sources[0] == "runId":
            run_id = _string(params, "runId", maximum=32)
            return service.evidence_export(state, run_id=run_id, out=out)
        if sources[0] == "campaignId":
            return service.evidence_export(state, campaign_id=_string(params, "campaignId", maximum=64), out=out)
        return service.evidence_export(state, cohort_id=_string(params, "cohortId", maximum=64), out=out)

    def pinned_state(self, params):
        """The state for a call that names a repository: the state lies outside that repository."""
        root = evidence_projection.repo_root(_string(params, "repo"))
        return evidence.state_directory(self.state, candidate_root=root)

    def decision_prepare(self, params):
        kind = _string(params, "kind", maximum=32)
        if kind.startswith("polaris."):
            raise ValueError("Polaris decisions are made in the terminal")
        if kind in _TARGET_DECISION_KEYS:
            keys = _TARGET_DECISION_KEYS[kind]
            if set(params) - keys or keys - {"reason"} - set(params):
                raise ValueError("Unexpected method parameters")
            if kind == decisions.SCOPE_APPROVAL:
                target = {"workspaceId": _string(params, "workspaceId", maximum=64)}
            elif kind == decisions.INTENT_ANSWER:
                target = {"auditId": _string(params, "auditId", maximum=64),
                          "questionId": _string(params, "questionId", maximum=16)}
            else:
                target = {"auditId": _string(params, "auditId", maximum=64),
                          "obligationId": _string(params, "obligationId", maximum=256)}
            return service.prepare(self.state_directory(), None, kind, request_id=params.get("requestId"),
                                   action=params.get("action"), reason=params.get("reason"), target=target)
        if _TARGET_KEYS & set(params):
            raise ValueError("Unexpected method parameters")
        project = self.project(params)
        state = self.state_directory(project)
        if kind in (decisions.ACCEPTANCE, decisions.REVIEW) and "revision" not in params:
            raise ValueError("revision is required for this decision kind")
        return service.prepare(
            state, project, kind,
            request_id=params.get("requestId"),
            run_id=_string(params, "runId", maximum=32) if "runId" in params else None,
            revision=_string(params, "revision", maximum=64) if "revision" in params else None,
            action=params.get("action"), reason=params.get("reason"),
        )

    def operation_path(self, params):
        operation_id = _string(params, "operationId", maximum=128)
        if not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", operation_id):
            raise ValueError("Invalid operationId")
        state = self.state_directory()
        return operation_id, state, state / "bridge-operations" / operation_id

    def operation_snapshot(self, operation_id, directory):
        path = directory / "receipt.json"
        if not path.exists():
            evidence.write_record(path, json_bytes({"operationId": operation_id,
                "status": "interrupted", "error": "Operation reservation has unknown scope"}))
        receipt = evidence.read_json(path)
        if receipt.get("operationId") != operation_id:
            raise ValueError("Invalid operation receipt")
        status = receipt.get("status")
        if status in ("running", "cancel_requested"):
            with (directory / "owner.lock").open("rb") as owner:
                try:
                    fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    if (directory / "cancel").exists():
                        _sync_cancel(directory)
                        receipt["status"] = "cancel_requested"
                else:
                    receipt.update(status="interrupted", error="Bridge stopped before verification finished")
                    evidence.write_record(path, json_bytes(receipt))
        if receipt.get("status") not in ("running", "cancel_requested"):
            evidence.sync_directory(directory.parent)
            evidence.sync_directory(directory)
        snapshot = {key: receipt[key] for key in ("operationId", "kind", "status", "runId", "error", "next", "result") if key in receipt}
        if receipt.get("status") == "running" and "queueSeq" in receipt:
            position = _queued_position(receipt["queueSeq"])
            if position is not None:
                snapshot["queuePosition"] = position
        if receipt.get("status") == "completed" and "runId" in receipt:
            # Errors propagate: a completed operation never reports as complete without its assurance.
            scope = receipt["scope"]
            state = directory.parent.parent
            _, record, manifest = decision.saved_run_snapshot(state, receipt["runId"])
            if (record.get("kind") != "project-verification"
                    or any(record.get(key) != scope[key] for key in
                           ("repo", "base", "contract_digest", "revision"))):
                raise ValueError("Operation evidence does not match its scope")
            assurance = service.assurance(state, record, manifest, scope["revision"])
            if len(json_bytes(assurance)) > MAX_MESSAGE // 2:
                raise ValueError("Assurance exceeds the message limit")
            snapshot["assurance"] = assurance
        return snapshot

    def active_operations(self, state):
        """Receipts still in progress, read raw. An unreadable receipt appears with kind None: it counts as busy."""
        active = []
        root = state / "bridge-operations"
        if not root.is_dir():
            return active
        for directory in sorted(root.iterdir()):
            if directory.is_symlink() or not (directory / "receipt.json").is_file():
                continue
            try:
                with self.worker_lock, _operation_transition(directory):
                    receipt = evidence.read_json(directory / "receipt.json")
                    if receipt.get("status") in ("running", "cancel_requested"):
                        # Only live-looking receipts are snapshotted, which marks one whose owner has gone as interrupted.
                        status = self.operation_snapshot(directory.name, directory)["status"]
                        receipt = {**receipt, "status": status}
            except (OSError, ValueError, KeyError):
                active.append({"operationId": directory.name, "kind": None})
                continue
            if receipt.get("status") in ("running", "cancel_requested"):
                active.append(receipt)
        return active

    def runner_operations(self, state):
        """Runner and image operations still in progress, for system.status."""
        found = {}
        for receipt in self.active_operations(state):
            if receipt.get("kind") == "proof.image.build":
                found["leanImage"] = receipt["operationId"]
            elif receipt.get("kind") in _RUNNER_KINDS and not receipt["kind"].startswith("scope."):
                if receipt["kind"] == "runner.start":
                    found["runner"] = receipt["operationId"]
                else:
                    found["image"] = {"operationId": receipt["operationId"], "repo": receipt["scope"]["repo"]}
        return found

    def scope_running(self, state, wid):
        """The operation IDs of the draft and dry run in progress for one workspace, as scope.get reports them."""
        names = {"scope.draft": "draft", "scope.dryRun": "dryRun"}
        return {names[receipt["kind"]]: receipt["operationId"] for receipt in self.active_operations(state)
                if receipt.get("kind") in names and receipt["scope"]["workspaceId"] == wid}

    def ensure_no_runner_operation(self, state):
        """Refuse while a runner or image operation runs or its receipt is unreadable; the message names it."""
        for receipt in self.active_operations(state):
            if receipt.get("kind") is None:
                raise _unreadable(receipt)
            if receipt["kind"] in _RUNNER_KINDS:
                raise BridgeConflict(f"Runner operation {receipt['operationId']} is in progress; "
                                     "attach to it with operation.get", receipt["operationId"])

    def ensure_no_verification(self, state):
        """Refuse a runner change while a verification runs, so the VM is not changed under it."""
        for receipt in self.active_operations(state):
            if receipt.get("kind") is None:
                raise _unreadable(receipt)
            if receipt["kind"] == "verification":
                raise BridgeConflict(f"Verification {receipt['operationId']} is in progress; "
                                     "cancel it or wait before changing the runner", receipt["operationId"])

    @contextmanager
    def runner_change(self):
        """The one guard for every runner change, from the bridge and the CLI: holds the reservation while it runs."""
        state = self.state_directory()
        with _reserved(state):
            self.ensure_no_runner_operation(state)
            self.ensure_no_verification(state)
            service.ensure_queue_empty()
            yield

    @contextmanager
    def proof_reservation(self):
        """Held while a CLI proof ticket is enqueued, as a bridge proof start holds it: refuses while a runner operation runs."""
        state = self.state_directory()
        with _reserved(state):
            self.ensure_no_runner_operation(state)
            yield

    @contextmanager
    def audit_guard(self):
        """Entered by audit.start for its preflight and reservation: refuses while a runner-kind operation runs.

        Lock order: bridge-operations/.reservation.lock, then audits/.lock, then a receipt.lock; never in reverse.
        """
        state = self.state_directory()
        with _reserved(state):
            for receipt in self.active_operations(state):
                if receipt.get("kind") is None:
                    raise _unreadable(receipt)
                if receipt["kind"] in _RUNNER_KINDS:
                    raise BridgeConflict("Wait for the runner operation to finish", receipt["operationId"])
            yield

    def api_key_status(self) -> dict:
        """The Keychain is read once, then kept current by api_key_change, so a status poll never runs security."""
        if self.api_key is None:
            self.api_key = service.secret_status("openai")
        return self.api_key

    def api_key_change(self, change) -> dict:
        self.api_key = None  # unknown until the change returns; a failed change leaves it to be read again
        self.api_key = change()
        return self.api_key

    def notion_token_status(self) -> dict:
        """Cached like api_key_status, so a status poll never runs security."""
        if self.notion_token is None:
            self.notion_token = service.notion_token_status()
        return self.notion_token

    def notion_token_change(self, change) -> dict:
        self.notion_token = None
        self.notion_token = change()
        return self.notion_token

    def runner_stop(self):
        with self.runner_change():
            try:
                return colima.stop()
            except (ValueError, OSError, subprocess.SubprocessError) as exc:
                # colima.stop raises plain ValueError; RunnerError is a ValueError too.
                raise BridgeInternal(str(exc)[:1000] or "runner stop failed") from exc

    def operation_get(self, params):
        operation_id, _, directory = self.operation_path(params)
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
            with self.worker_lock, _operation_transition(directory):
                return self.operation_snapshot(operation_id, directory)

    def operation_scope(self, kind, params, state):
        """The project (verification only) and the scope an operation binds at start."""
        if kind == "verification":
            project = self.project(params)
            self.state_directory(project)
            revision = verify_revision(project.root, _string(params, "revision", maximum=64))
            return project, {**decision.scope(project), "kind": kind, "revision": revision, "state": str(state),
                             "proofCampaigns": service.proof_campaign_ids(params.get("proofCampaigns"))}
        if kind in _CLAIMS_KINDS:
            repo = _path(params, "repo")
            base = verify_revision(repo, _string(params, "base", maximum=64))
            page = claims_notion.page_id(_string(params, "notion", maximum=2048))
            return None, {"kind": kind, "state": str(state), "repo": str(repo), "base": base, "pageId": page}
        if kind == "runner.start":
            if type(params.get("recreate", False)) is not bool:
                raise ValueError("recreate must be boolean")
            return None, {"kind": kind, "state": str(state), "recreate": params.get("recreate", False)}
        if kind == "workspace.create":
            repo, template = _workspace_source(params, state)
            return None, {"kind": kind, "state": str(state), "repo": str(repo), "template": template}
        if kind == "scope.draft":
            wid = _string(params, "workspaceId", maximum=64)
            return None, {"kind": kind, "state": str(state), "workspaceId": wid,
                          "revision": workspace.get(state, wid)["head"]}
        if kind == "scope.dryRun":
            wid = _string(params, "workspaceId", maximum=64)
            _, subject_digest = scope_dry_run.dry_run_subject(state, wid)
            return None, {"kind": kind, "state": str(state), "workspaceId": wid, "subjectDigest": subject_digest}
        if kind == "proof.image.build":
            return None, {"kind": kind, "state": str(state)}
        if kind == "proof.prepare":
            project = self.project(params)
            prepared_state = self.state_directory(project)
            out = _path(params, "out")
            if out.exists():
                raise ValueError("out must not exist")
            decision.approval(prepared_state, project)  # refused before any operation exists
            targets = _targets(params)
            proof.prepare_refusals(prepared_state, project, out, targets)
            return None, {"kind": kind, "state": str(prepared_state), "repo": str(project.root), "base": project.base,
                          "revision": verify_revision(project.root, _string(params, "revision", maximum=64)),
                          "out": str(out), "targets": targets}
        if kind == "proof.check":
            campaign_id, submission = _string(params, "campaignId", maximum=64), _path(params, "submission")
            service.proof_check_refusals(state, campaign_id, str(submission))  # refused before any operation exists
            return None, {"kind": kind, "state": str(state), "campaignId": campaign_id, "submission": str(submission)}
        repo = _path(params, "repo")
        revision = image.resolve_revision(repo, _string(params, "revision", maximum=64) if "revision" in params else None)
        if kind == "runner.image.build":
            if type(params.get("pin", False)) is not bool:
                raise ValueError("pin must be boolean")
            return None, {"kind": kind, "state": str(state), "repo": str(repo), "revision": revision,
                          "pin": params.get("pin", False)}
        return None, {"kind": kind, "state": str(state), "repo": str(repo), "revision": revision}

    def operation_start(self, params, kind):
        operation_id, state, directory = self.operation_path(params)
        project, binding = self.operation_scope(kind, params, state)
        if kind in _CLAIMS_KINDS and not directory.exists():  # a replay returns its receipt without the token
            service.claims_notion_preflight(binding["pageId"])
        evidence.durable_directory(directory.parent)
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
            if not directory.exists() and kind not in _CLAIMS_KINDS:
                self.ensure_no_runner_operation(state)
                if kind in _RUNNER_KINDS:
                    self.ensure_no_verification(state)
                    service.ensure_queue_empty()
            try:
                directory.mkdir(mode=0o700)
                evidence.sync_directory(directory.parent)
                created = True
            except FileExistsError:
                created = False
            with self.worker_lock, _operation_transition(directory):
                path = directory / "receipt.json"
                if not created or path.exists():
                    if not path.exists():
                        self.operation_snapshot(operation_id, directory)
                    receipt = evidence.read_json(path)
                    if receipt.get("operationId") != operation_id or receipt.get("scope") != binding:
                        raise ValueError("Operation ID is already bound to a different scope or its scope is unknown")
                    evidence.sync_directory(directory.parent)
                    evidence.sync_directory(directory)
                    return {"operationId": operation_id}
                owner = (directory / "owner.lock").open("x+b")
                fcntl.flock(owner, fcntl.LOCK_EX)
                try:
                    approved = decision.approval(state, project) if project is not None else None
                    receipt = {"operationId": operation_id, "kind": kind, "scope": binding, "status": "running"}
                    if kind in _QUEUED_KINDS:
                        receipt["queueSeq"] = runqueue.enqueue(kind, operation_id, state,
                                                               binding.get("repo") or binding.get("campaignId", ""),
                                                               directory / "owner.lock")
                    evidence.write_record(path, json_bytes(receipt))
                    gate = threading.Event()
                    if not self.defer_notifications:
                        gate.set()
                    self.notification_gates[(str(state), operation_id)] = gate
                    worker = threading.Thread(target=self.operation_run,
                                              args=(directory, receipt, approved, owner), daemon=True)
                    self.workers[(str(state), operation_id)] = worker
                    worker.start()
                except Exception:
                    self.workers.pop((str(state), operation_id), None)
                    self.notification_gates.pop((str(state), operation_id), None)
                    try:
                        evidence.write_record(path, json_bytes(
                            {"operationId": operation_id, "kind": kind, "scope": binding, "status": "failed",
                             "error": "Operation could not be started"}))
                    finally:
                        owner.close()
                    raise
        return {"operationId": operation_id}

    def operation_run(self, directory, receipt, approved, owner):
        scope = receipt["scope"]
        state = Path(scope["state"])

        def checkpoint():
            if (directory / "cancel").exists():
                raise proof_checker.Cancelled("Verification cancellation requested")

        def approval(current_state, project):
            checkpoint()
            current = decision.approval(current_state, project)
            if decision.scope(project) != {key: scope[key] for key in ("repo", "base", "contract_digest")} or current != approved:
                raise ValueError("Approved verification scope changed")
            return current

        def checked(function):
            def invoke(*args, **kwargs):
                checkpoint()
                return function(*args, **kwargs)
            return invoke

        try:
            if scope["kind"] == "runner.start":
                result = colima.start(recreate=scope["recreate"])
                if scope["recreate"]:
                    _clear_termination_markers(state)
                outcome = {"status": "completed", "result": result}
            elif scope["kind"] == "runner.image.build":
                built = image.build(Path(scope["repo"]), scope["revision"])
                outcome = {"status": "completed", "result": built}
                if scope["pin"]:  # as `mentat image build --pin`: the built image ID goes into the workspace configuration
                    try:
                        image.pin(Path(scope["repo"]), built["imageId"])
                    except Exception as exc:  # the built image is still reported when its pin fails
                        outcome = {"status": "failed", "error": str(exc)[:1000], "result": built}
            elif scope["kind"] == "workspace.create":
                worker_docker.runner_unshared()
                result = service.workspace_create(state, Path(scope["repo"]), scope["template"])
                outcome = {"status": "completed", "result": result}
            elif scope["kind"] == "scope.draft":
                result = service.scope_draft(state, scope["workspaceId"], receipt["operationId"])
                outcome = {"status": "completed", "result": result}
            elif scope["kind"] == "scope.dryRun":
                result = service.scope_dry_run(state, scope["workspaceId"], receipt["operationId"],
                                               subject_digest=scope["subjectDigest"])
                outcome = {"status": "completed", "result": result}
            elif scope["kind"] in _CLAIMS_KINDS:
                result = service.claims_sync(Path(scope["repo"]), scope["base"], scope["pageId"],
                                             publish=scope["kind"] == "claims.publish")
                outcome = {"status": "completed", "result": result}
            elif scope["kind"] == "proof.image.build":
                outcome = {"status": "completed", "result": service.lean_image_build()}
            elif scope["kind"] in _PROOF_KINDS:
                with runqueue.turn(receipt["queueSeq"], cancelled=lambda: (directory / "cancel").exists()), \
                        proof_checker.operation_scope(receipt["operationId"], checkpoint):
                    if scope["kind"] == "proof.prepare":
                        result = service.proof_prepare(state, Path(scope["repo"]), scope["base"], scope["revision"],
                                                       scope["out"], scope["targets"])
                    else:
                        result = service.proof_check(state, scope["campaignId"], scope["submission"])
                checkpoint()  # a cancel during the check leaves the operation incomplete, as a verification does
                outcome = {"status": "completed", "result": result}
            else:
                with runqueue.turn(receipt["queueSeq"], cancelled=lambda: (directory / "cancel").exists()):
                    guard = reaper.start(os.getpid())  # if the bridge dies, the reaper ends this verification's grandchildren
                    Cancellable.tracker = guard.track
                    try:
                        with proof_checker.operation_scope(receipt["operationId"], checkpoint):
                            record = verification.verify(
                                Path(scope["repo"]), scope["base"], scope["revision"], scope["proofCampaigns"],
                                state_root=state, read_approval=approval,
                                scope=decision.scope, tool_info=checked(tool_info), run_formal=checked(run_formal),
                                runner_info=checked(runner_info), run_behavior=checked(run_behavior),
                                checkpoint=checkpoint,
                            )
                    finally:
                        Cancellable.tracker = None
                        guard.finish()  # a clean exit, as audit_run: the reaper kills nothing and removes no containers
                run_id = record["run_id"]
                _, verified, _ = decision.saved_run_snapshot(state, run_id)
                if verified.get("kind") != "project-verification":
                    raise ValueError("Unsupported saved verification record")
                outcome = {"status": "completed", "runId": run_id}
        except runqueue.Canceled as exc:  # cancelled before it ran: nothing started, so nothing is left running
            outcome = {"status": "canceled", "error": str(exc)}
        except (Exception, proof_checker.Cancelled) as exc:  # a cancel is a failure whose receipt reads incomplete
            outcome = {"status": "failed", "error": (str(exc) or "Operation failed")[:1000]}
            next_action = getattr(exc, "next", None)
            if next_action in colima.NEXT_ACTIONS:
                outcome["next"] = next_action
        try:
            with self.worker_lock, _operation_transition(directory):
                current = evidence.read_json(directory / "receipt.json")
                if current.get("status") in ("interrupted", "incomplete"):
                    return
                if outcome["status"] not in ("completed", "canceled") and (directory / "cancel").exists():
                    outcome = {"status": "incomplete", "error": "Cancellation requested; check termination is not established"}
                current.update(outcome)
                evidence.write_record(directory / "receipt.json", json_bytes(current))
                should_notify = not self.closing
            if should_notify:
                self.notification_gates[(str(state), receipt["operationId"])].wait()
                if not self.closing:
                    try:
                        snapshot = self.operation_get({"operationId": receipt["operationId"]})
                    except Exception as exc:  # the caller must still learn that the operation ended
                        snapshot = {"operationId": receipt["operationId"], "kind": receipt["kind"],
                                    "status": "failed", "error": (str(exc) or "Operation snapshot failed")[:1000]}
                    self.notify(snapshot)
        finally:
            owner.close()
            with self.worker_lock:
                self.workers.pop((str(state), receipt["operationId"]), None)
                self.notification_gates.pop((str(state), receipt["operationId"]), None)

    def operation_cancel(self, params):
        operation_id, _, directory = self.operation_path(params)
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
            with self.worker_lock, _operation_transition(directory):
                snapshot = self.operation_snapshot(operation_id, directory)
                if snapshot.get("kind") in _RUNNER_KINDS:
                    raise ValueError("Runner operations cannot be cancelled; wait for them to finish")
                if snapshot["status"] in ("running", "cancel_requested"):
                    try:
                        fd = os.open(directory / "cancel", os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
                    except FileExistsError:
                        pass
                    else:
                        os.close(fd)
                    _sync_cancel(directory)
                    if snapshot.get("kind") in _LABELLED_KINDS:
                        _kill_proof_steps(operation_id)
                    snapshot["status"] = "cancel_requested"
                    if not self.closing:
                        self.notify(snapshot)
                return snapshot

    def close(self):
        with self.worker_lock:
            self.closing = True
            for gate in self.notification_gates.values():
                gate.set()
            workers = list(self.workers.items())
        for (state, operation_id), _ in workers:
            try:
                receipt = evidence.read_json(Path(state) / "bridge-operations" / operation_id / "receipt.json")
                # Runner operations cannot be cancelled; they are joined or abandoned below.
                if receipt.get("kind") not in _RUNNER_KINDS:
                    self.operation_cancel({"operationId": operation_id})
            except (OSError, ValueError, KeyError):
                # One failed cancel must not stop the others; the abandon step below records it.
                continue
        deadline = time.monotonic() + 2
        for _, worker in workers:
            worker.join(timeout=max(0, deadline - time.monotonic()))
        with self.worker_lock:
            for (state, operation_id), worker in workers:
                if worker.is_alive():
                    path = Path(state) / "bridge-operations" / operation_id / "receipt.json"
                    with _operation_transition(path.parent):
                        receipt = evidence.read_json(path)
                        if receipt.get("status") in ("running", "cancel_requested"):
                            receipt.update(status="incomplete", error="Bridge closed before the operation stopped")
                            evidence.write_record(path, json_bytes(receipt))

    def call(self, method, params):
        if method not in _ALLOWED:
            raise NotImplementedError("Unsupported method")
        if set(params) - _ALLOWED[method]:
            raise ValueError("Unexpected method parameters")
        if method == "initialize":
            if type(params.get("protocol")) is not int or params["protocol"] != PROTOCOL:
                raise ValueError("Unsupported protocol version")
            return {"protocol": PROTOCOL, "instanceId": self.instance, "mentat": service.identity()}
        if method == "system.status":
            state = self.state_directory()
            return {"mentat": service.identity(), "codex": codex_status(), "claude": claude_status(),
                    "runner": colima.status(), "lean": service.lean_status(),
                    "operations": self.runner_operations(state), "apiKey": self.api_key_status(),
                    "notionToken": self.notion_token_status(),
                    "queue": {"length": len(service.queue_list(state)["entries"])}}
        if method == "runner.stop":
            return self.runner_stop()
        if method in ("verification.start", "runner.start", "runner.image.build", "workspace.create",
                      "scope.draft", "scope.dryRun", "proof.image.build", "proof.prepare", "proof.check",
                      "claims.check", "claims.publish"):
            return self.operation_start(params, {"verification.start": "verification"}.get(method, method))
        if method == "queue.list":
            return service.queue_list(self.state_directory())
        if method == "settings.setApiKey":
            return self.api_key_change(lambda: service.set_secret("openai", _string(params, "key", maximum=4096)))
        if method == "settings.clearApiKey":
            return self.api_key_change(lambda: service.clear_secret("openai"))
        if method == "settings.setNotionToken":
            return self.notion_token_change(lambda: service.set_secret("notion", _string(params, "token", maximum=4096)))
        if method == "settings.clearNotionToken":
            return self.notion_token_change(lambda: service.clear_secret("notion"))
        if method == "settings.claudeSignIn":
            return claude_sign_in()
        if method == "claims.render":
            return service.claims_render(_path(params, "repo"), _string(params, "base", maximum=64))
        if method == "workspace.get":
            return service.workspace_get(self.state_directory(), _string(params, "workspaceId", maximum=64))
        if method == "workspace.list":
            state = self.state_directory()
            repo = _path(params, "repo") if "repo" in params else None
            creating = [{"operationId": receipt["operationId"], "repo": receipt["scope"]["repo"]}
                        for receipt in self.active_operations(state)
                        if receipt.get("kind") == "workspace.create"
                        and (repo is None or receipt["scope"]["repo"] == str(repo.resolve()))]
            return {"workspaces": service.workspace_list(state, repo), "creating": creating}
        if method == "scope.get":
            state = self.state_directory()
            wid = _string(params, "workspaceId", maximum=64)
            return {**service.scope_get(state, wid), "running": self.scope_running(state, wid)}
        if method == "scope.save":
            form = {key: params.get(key) for key in ("summary", "plan", "manifest", "requirements")}
            return service.scope_save(self.state_directory(), _string(params, "workspaceId", maximum=64), form)
        if method == "scope.diff":
            return service.scope_diff(self.state_directory(), _string(params, "workspaceId", maximum=64),
                                      _string(params, "against", maximum=16))
        if method == "audit.start":
            again_of = _string(params, "againOf", maximum=64) if "againOf" in params else None
            return service.audit_start(self.state_directory(), _string(params, "auditId", maximum=64),
                                       _string(params, "workspaceId", maximum=64), params.get("seconds"),
                                       backend=params.get("backend"), cost_cap=params.get("costCap"),
                                       again_of=again_of, runner_guard=self.audit_guard)
        if method == "campaign.get":
            return service.campaign_get(self.state_directory(), _string(params, "campaignId", maximum=64))
        if method == "audit.list":
            return {"audits": service.audit_list(self.state_directory(), _string(params, "workspaceId", maximum=64))}
        if method == "audit.get":
            return service.audit_get(self.state_directory(), _string(params, "auditId", maximum=64))
        if method == "audit.events":
            return service.audit_events(self.state_directory(), _string(params, "auditId", maximum=64),
                                        params.get("after", 0), params.get("limit", 1000))
        if method == "audit.log":
            return service.audit_log(self.state_directory(), _string(params, "auditId", maximum=64),
                                     params.get("after"), params.get("limit", 65536))
        if method == "audit.cancel":
            return service.audit_cancel(self.state_directory(), _string(params, "auditId", maximum=64))
        if method == "audit.result":
            return service.audit_result(self.state_directory(), _string(params, "auditId", maximum=64))
        if method == "autonomy.init":
            trust = params.get("trustConfiguredChecks", False)
            if type(trust) is not bool:
                raise ValueError("trustConfiguredChecks must be boolean")
            with self.audit_guard():
                return service.autonomy_init(self.state_directory(), _path(params, "repo"),
                                             params.get("mergePolicy", "github-protected"), trust)
        if method in ("autonomy.run", "autonomy.resume"):
            session = _string(params, "sessionId", maximum=32) if method == "autonomy.resume" else None
            return service.autonomy_start(self.state_directory(), _string(params, "runId", maximum=32), _path(params, "repo"),
                                          session=session, spec_surface=params.get("specSurface"),
                                          seconds=params.get("seconds"), backend=params.get("backend"),
                                          cost_cap=params.get("costCap"), runner_guard=self.audit_guard)
        if method == "autonomy.get":
            return service.autonomy_get(self.state_directory(), _string(params, "runId", maximum=32))
        if method == "autonomy.events":
            return service.autonomy_events(self.state_directory(), _string(params, "runId", maximum=32),
                                           params.get("after", 0), params.get("limit", 1000))
        if method == "autonomy.log":
            return service.autonomy_log(self.state_directory(), _string(params, "runId", maximum=32),
                                        params.get("after"), params.get("limit", 65536))
        if method == "autonomy.cancel":
            return service.autonomy_cancel(self.state_directory(), _string(params, "runId", maximum=32))
        if method == "autonomy.list":
            return service.autonomy_list(self.state_directory(), _path(params, "repo"))
        if method == "autonomy.status":
            return service.autonomy_status(self.state_directory(), _path(params, "repo"),
                                           _string(params, "sessionId", maximum=32))
        if method == "autonomy.records":
            revision = params.get("revision")
            if revision is not None and (isinstance(revision, bool) or type(revision) is not int):
                raise ValueError("revision must be an integer")
            return service.autonomy_records(self.state_directory(), _path(params, "repo"),
                                            _string(params, "sessionId", maximum=32),
                                            _string(params, "resource", maximum=32), params.get("offset", 0),
                                            params.get("limit", 25), revision)
        if method == "autonomy.feedback":
            return service.autonomy_feedback(self.state_directory(), _path(params, "repo"),
                                             _string(params, "sessionId", maximum=32),
                                             _string(params, "requestId", maximum=128),
                                             _string(params, "message", maximum=32768))
        if method == "verification.cancel":
            return self.operation_cancel(params)
        if method == "operation.get":
            return self.operation_get(params)
        if method == "decision.prepare":
            return self.decision_prepare(params)
        if method == "decision.commit":
            return service.commit(self.state_directory(), _string(params, "token", maximum=256),
                                  _string(params, "requestId", maximum=128), actor=ACTOR)
        if method == "decision.get":
            return service.get(self.state_directory(), _string(params, "requestId", maximum=128))
        if method == "decision.list":
            return service.list_entries(self.state_directory(), kind=params.get("kind"),
                                        subject_digest=params.get("subjectDigest"),
                                        limit=params.get("limit", 500))
        if method == "project.inspect":
            try:
                project = self.project(params)
                return service.inspect(self.state_directory(project), project)
            except (ValueError, OSError) as exc:
                return {"status": "unconfigured" if str(exc) == "base has no .mentat/contract.json" else "error", "claims": [],
                        "detail": str(exc)[:1000]}
        if method == "spec.check":
            project = self.project(params)
            against = _string(params, "against", maximum=64) if "against" in params else None
            return service.spec_check(self.state_directory(project, create=False), project, against)
        if method == "spec.importOpenspec":
            return service.spec_import_openspec(_path(params, "repo"), _string(params, "base", maximum=64))
        if method == "runs.list":
            state = self.state_directory()
            runs = []
            project = self.project(params) if any(k in params for k in ("repo", "base")) else None
            if project:
                self.state_directory(project)
            directory = state / "runs"
            for path in sorted(directory.iterdir()) if directory.exists() else []:
                if not evidence.RUN_ID.fullmatch(path.name):
                    continue
                if project:
                    _, metadata, _ = evidence.read_run_manifest(state, path.name)
                    kind = metadata.get("kind")
                    if not isinstance(kind, str) or not kind:
                        raise ValueError("Invalid saved evidence scope")
                    if kind == "project-verification":
                        keys = ("repo", "base")
                        if any(not isinstance(metadata.get(k), str) or not metadata[k] for k in keys):
                            raise ValueError("Invalid saved evidence scope")
                        if any(metadata[k] != decision.scope(project)[k] for k in keys):
                            continue
                    else:
                        continue
                _, record = decision.saved_run(state, path.name)
                if record.get("kind") != "project-verification":
                    continue
                if project and any(record.get(k) != v for k, v in decision.scope(project).items() if k != "contract_digest"):
                    continue
                runs.append({"runId": path.name, "revision": record["revision"], "status": record["status"]})
                if len(runs) > 1000:
                    raise ValueError("Too many runs to list")
            return {"runs": runs}
        if method == "evidence.export":
            return self.evidence_export(params)
        if method == "evidence.verify":
            return service.evidence_verify(_path(params, "path"))
        if method == "runs.get":
            state, _, record, manifest = self.saved(params)
            revision = params.get("revision")
            if revision is not None:
                revision = verify_revision(Path(record["repo"]), _string(params, "revision", maximum=64))
            return {"assurance": service.assurance(state, record, manifest, revision), "record": record}
        if method == "cohort.import":
            return service.cohort_import(self.state_directory(), _string(params, "cohortId", maximum=64),
                                         _string(params, "workspaceId", maximum=64), _path(params, "folder"))
        if method == "cohort.start":
            return service.cohort_start(self.state_directory(), _string(params, "cohortId", maximum=64),
                                        params.get("backend"), params.get("seconds"),
                                        cost_cap=params.get("costCap"), runner_guard=self.audit_guard)
        if method == "cohort.get":
            return service.cohort_get(self.state_directory(), _string(params, "cohortId", maximum=64))
        if method == "cohort.list":
            return service.cohort_list(self.state_directory(), _string(params, "workspaceId", maximum=64))
        if method == "evidence.inspect":
            repo = _string(params, "repo")
            ref = {key: params.get(key) for key in evidence_projection.REF_KEYS}
            return service.evidence_inspect(self.pinned_state(params), ref["runId"],
                                            pin={"repo": repo, "ref": ref})
        if method == "proof.get":
            return service.proof_get(self.state_directory(), _string(params, "campaignId", maximum=64))
        if method == "proof.list":
            optional = {key: _string(params, key, maximum=64) for key in ("base", "revision") if key in params}
            return service.proof_list(self.pinned_state(params), _path(params, "repo"),
                                      optional.get("base"), optional.get("revision"))
        if method == "evidence.compare":
            repo, before, after = _string(params, "repo"), params.get("before"), params.get("after")
            if not isinstance(before, dict) or not isinstance(after, dict):
                raise ValueError("Invalid run reference")
            across = params.get("acrossContracts", False)
            comparison = service.evidence_compare(
                self.pinned_state(params), _string(before, "runId", maximum=32), _string(after, "runId", maximum=32),
                across_contracts=across, pins={"repo": repo, "before": before, "after": after})
            return evidence_projection.compare_view(comparison, across)
        raise NotImplementedError("Unsupported method")


class AuditWatcher:
    """Pushes audit.updated, autonomy.updated and queue.updated from stat polls. Only serve() runs one; Bridge itself never
    pushes these."""

    def __init__(self, bridge, push, interval=0.5):
        self.bridge = bridge
        self.push = push
        self.interval = interval
        self.sent = {}  # (method, runId) -> the fields of its last push
        self.active = {}  # method -> the run IDs active on the previous tick
        self.queue = {"entries": []}  # the queue as an empty bridge starts, so an empty queue is not pushed
        self.stopping = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)

    def push_runs(self, state, method, listed, status):
        previous = self.active.get(method, set())
        try:
            active = set(listed(state))
        except Exception:  # a bad receipt among the runs: keep the last set and list again on the next tick
            active = previous
        # The first tick pushes every active run, which is how a restarted bridge reattaches.
        for run_id in sorted(active | previous):
            try:
                snapshot = status(state, run_id)
                key = tuple(snapshot.get(field) for field in ("status", "sessionId", "progressBytes", "logBytes"))
                if self.sent.get((method, run_id)) != key:
                    self.sent[(method, run_id)] = key
                    self.push({"method": method, "params": snapshot})
            except Exception:  # one bad receipt is skipped; it is polled again on the next tick
                continue
        self.active[method] = active

    def tick(self):
        state = self.bridge.state_directory()
        self.push_runs(state, "audit.updated", audit_run.active, audit_run.status)
        self.push_runs(state, "autonomy.updated", autonomy_run.active, autonomy_run.status)
        try:
            queue = service.queue_list(state)
            if queue != self.queue:
                self.queue = queue
                self.push({"method": "queue.updated", "params": queue})
        except Exception:  # the queue push is retried on the next tick
            pass

    def run(self):
        while True:
            try:
                self.tick()
            except Exception:  # the watcher thread must outlive any one tick
                pass
            if self.stopping.wait(self.interval):
                return


_sign_in_lock = threading.Lock()
_sign_in_child: subprocess.Popen | None = None  # the live `ant auth login`; a start while it runs starts no other


def claude_sign_in() -> dict:
    """Start `ant auth login` detached: it opens the browser and finishes there, so nothing here waits for it."""
    global _sign_in_child
    ant = shutil.which("ant")
    if ant is None:
        raise ValueError("ant is not installed; install Mentat's tools, then sign in to Claude")
    forget_claude_status()
    with _sign_in_lock:
        if _sign_in_child is None:
            env = {name: value for name, value in os.environ.items() if name not in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")}
            try:
                proc = subprocess.Popen([ant, "auth", "login"], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL, start_new_session=True)
            except OSError as exc:
                raise ValueError("could not start ant auth login") from exc
            _sign_in_child = proc
            threading.Thread(target=_finish_sign_in, args=(proc,), daemon=True).start()
    return {"started": True}


def _finish_sign_in(proc: subprocess.Popen) -> None:
    """Reap the login when it ends, so it is not a zombie, and re-check the sign-in on the next status read."""
    global _sign_in_child
    proc.wait()
    with _sign_in_lock:
        _sign_in_child = None
    forget_claude_status()


def serve(state, stdin=None, stdout=None):
    stdin = stdin or sys.stdin.buffer
    stdout = stdout or sys.stdout.buffer
    output_lock = threading.Lock()

    def send(data):
        encoded = json_bytes(data)
        if len(encoded) > MAX_MESSAGE:
            raise ValueError("Notification exceeds size limit")
        with output_lock:
            stdout.write(encoded)
            stdout.flush()

    def push(message):
        try:
            send(message)
        except (OSError, ValueError):
            pass

    def notify(snapshot):
        push({"method": "operation.updated", "params": snapshot})

    bridge = Bridge(state, notify=notify, defer_notifications=True)
    watcher = AuditWatcher(bridge, push)
    watcher.thread.start()
    try:
        while True:
            line = stdin.readline(MAX_MESSAGE + 1)
            if not line:
                return
            request_id = None
            try:
                if len(line) > MAX_MESSAGE or not line.endswith(b"\n"):
                    if len(line) > MAX_MESSAGE:
                        while line and not line.endswith(b"\n"):
                            line = stdin.readline(MAX_MESSAGE + 1)
                    raise ValueError("Invalid or oversized request")
                request = decode_json(line.decode("utf-8"))
                if not isinstance(request, dict) or set(request) != {"id", "method", "params"}:
                    raise ValueError("Invalid request envelope")
                request_id = request["id"]
                if (not isinstance(request_id, (str, int)) or isinstance(request_id, bool)
                        or isinstance(request_id, str) and len(request_id) > 256
                        or not isinstance(request["method"], str)
                        or not isinstance(request["params"], dict)):
                    raise ValueError("Invalid request envelope")
                result = bridge.call(request["method"], request["params"])
                response = {"id": request_id, "result": result}
                encoded = json_bytes(response)
                if len(encoded) > MAX_MESSAGE:
                    raise ValueError("Response exceeds size limit")
            except Exception as exc:
                if isinstance(exc, NotImplementedError):
                    code = "unsupported"
                else:
                    code = getattr(exc, "code", None) or ("invalid_request" if isinstance(exc, ValueError) else "internal")
                message = str(exc)[:1000] or "Request failed"
                error = {"code": code, "message": message}
                next_action = getattr(exc, "next", None)
                if next_action in colima.NEXT_ACTIONS:
                    error["next"] = next_action
                if isinstance(exc, BridgeConflict):
                    error["operationId"] = exc.operation_id
                encoded = json_bytes({"id": request_id, "error": error})
            with output_lock:
                stdout.write(encoded)
                stdout.flush()
            if isinstance(request_id, (str, int)) and "result" in locals() and isinstance(result, dict):
                operation_id = result.get("operationId")
                if operation_id is not None:
                    with bridge.worker_lock:
                        for (_, known_id), gate in bridge.notification_gates.items():
                            if known_id == operation_id:
                                gate.set()
            result = None
    finally:
        watcher.stopping.set()
        watcher.thread.join()
        bridge.close()
