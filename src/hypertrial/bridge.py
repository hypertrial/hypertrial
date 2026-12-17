"""Local versioned JSONL bridge for Duke: the Docker runner, its image builds, the Claude API key and operation receipts."""

import fcntl
import re
import secrets
import shlex
import subprocess
import sys
import threading
import time
from collections import Counter
from contextlib import contextmanager
from pathlib import Path

from . import colima, gitio, identity, image, image_templates, keychain, process, proof_checker
from .agent_claude import MODELS, ClaudeAgent, claude_status
from .audit import cas, chat, engine, execute, export, human, ivl
from .audit.agents import Backend, ClaudeBackend
from .audit.engine import AuditBusy
from .audit.records import (
    Audit,
    AuditStatus,
    Budget,
    CasVersion,
    Check,
    Claim,
    FasVersion,
    Finding,
    Gap,
    Guidance,
    Inventory,
    NativeRun,
    Obligation,
    Replay,
    Report,
    ReportState,
    ResultKind,
    ResultRow,
    RunRecord,
    Scope,
)
from .audit.report import ranked_gaps
from .audit.store import REPLAY, Store, list_audits
from .canonical import decode_json, json_bytes
from .cost import CostCap
from .runtime import git
from .state import durable_directory, read_json, state_directory, sync_directory, write_record

PROTOCOL = 3
MAX_MESSAGE = 1_000_000
_ALLOWED = {
    "initialize": {"protocol"},
    "system.status": set(),
    "runner.status": set(),
    "runner.start": {"operationId", "recreate"},
    "runner.stop": set(),
    "runner.image.build": {"operationId", "template", "repo", "revision"},
    "operation.get": {"operationId"},
    "settings.setApiKey": {"key"},
    "settings.clearApiKey": set(),
    "repo.refs": {"repo"},
    "audit.create": {
        "repo",
        "revision",
        "scope",
        "model",
        "budget",
        "priorAuditId",
        "nativeCommand",
    },
    "audit.list": set(),
    "audit.get": {"auditId"},
    "audit.run": {"operationId", "auditId"},
    "audit.cancel": {"auditId"},
    "audit.setBudget": {"auditId", "budget"},
    "audit.delete": {"auditId"},
    "inventory.get": {"auditId", "offset", "limit"},
    "record.get": {"auditId", "digest"},
    "cas.get": {"auditId", "digest"},
    "cas.history": {"auditId"},
    "report.view": {"auditId", "digest", "offset", "limit"},
    "report.evidence": {"auditId", "digest", "run"},
    "report.replay": {"auditId", "digest", "run"},
    "source.excerpt": {"auditId", "digest", "path", "first", "last"},
    "audit.progress": {"auditId"},
    "cas.edit": {"auditId", "baseDigest", "edits"},
    "decision.prepare": {"auditId", "kind", "digest"},
    "decision.commit": {"token", "requestId"},
    "repo.tree": {"repo", "revision"},
    "chat.send": {"auditId", "message"},
    "chat.history": {"auditId"},
}
_RUNNER_KINDS = ("runner.start", "runner.image.build")
_LIST_LIMIT = 50  # repo.refs lists, newest first
_INVENTORY_PAGE = 1000  # inventory.get items per page
_EVENT_LIMIT = 200  # audit.get returns the last events
_TREE_LIMIT = 500  # repo.tree entries: the top two levels of a revision's tree
_BUDGET_KEYS = {"dollars", "wallClockSeconds", "sclRounds", "ivlRounds"}
_API_KEY_SECONDS = 30  # a key set or cleared by another process shows up within this long
_TEMPLATES = (
    "python",
    "lean",
    "z3",
)  # python builds the committed .hypertrial/Dockerfile; lean and z3 build the Hypertrial-owned checker images


class BridgeConflict(ValueError):
    """A runner change refused while another runner or image operation runs; `operation_id` names it.
    For an audit run, `audit_id` names the audit that holds the run."""

    code = "conflict"

    def __init__(
        self, message: str, operation_id: str | None = None, audit_id: str | None = None
    ) -> None:
        super().__init__(message)
        self.operation_id = operation_id
        self.audit_id = audit_id


class BridgeInternal(RuntimeError):
    """A failure of the runner itself; it is not the caller's fault, so it is not an invalid request."""

    code = "internal"


class TooLarge(ValueError):
    code = "too_large"  # a response over MAX_MESSAGE: the caller asks for a smaller page


class BridgeNotFound(LookupError):
    code = "not_found"


def _string(params, key, *, maximum=4096):
    value = params.get(key)
    if not isinstance(value, str) or not value or len(value) > maximum or "\x00" in value:
        raise ValueError(f"Invalid {key}")
    return value


def _native_command(params) -> list[str]:
    """The target's own test command as an argv. It is split the way a shell splits words, and never run by a shell."""
    if "nativeCommand" not in params:
        return []
    return shlex.split(_string(params, "nativeCommand", maximum=2000))


def _path(params, key):
    value = Path(_string(params, key))
    if not value.is_absolute():
        raise ValueError(f"{key} must be an absolute path")
    return value


def _template(params) -> str:
    template = params.get("template", "python")
    if template not in _TEMPLATES:
        raise ValueError("template must be python, lean or z3")
    return template


def _unreadable(receipt):
    return BridgeConflict(
        f"unreadable operation receipt {receipt['operationId']}; inspect or remove it",
        receipt["operationId"],
    )


@contextmanager
def _operation_transition(directory):
    with (directory / "transition.lock").open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


@contextmanager
def _reserved(state):
    """The reservation lock that serialises runner changes and image builds."""
    (state / "bridge-operations").mkdir(parents=True, exist_ok=True)
    with (state / "bridge-operations" / ".reservation.lock").open("a+b") as reservation:
        fcntl.flock(reservation, fcntl.LOCK_EX)
        yield


def secret_status() -> dict:
    """Whether the Claude API key is set, its last four characters, and the Keychain error when it could not be read.
    The key itself is never returned."""
    status = keychain.status(keychain.ANTHROPIC)
    value = {"set": status["present"], "last4": status["last4"]}
    if "error" in status:
        value["error"] = status["error"]
    return value


def set_secret(value: str) -> dict:
    try:
        keychain.store(keychain.ANTHROPIC, value)
    except keychain.KeychainError as exc:
        raise BridgeInternal(str(exc)) from exc
    return {"set": True, "last4": value[-4:]}


def clear_secret() -> dict:
    try:
        keychain.delete(keychain.ANTHROPIC)
    except keychain.KeychainError as exc:
        raise BridgeInternal(str(exc)) from exc
    return {"set": False, "last4": None}


def lean_status() -> dict:
    """The Lean version and the current image ID, or the next action that gets one. Reads only."""
    version_ = proof_checker.LEAN_VERSION
    try:
        return {"version": version_, "imageId": proof_checker.lean_image(), "next": "none"}
    except colima.RunnerError as exc:
        if exc.next == "build_lean_image":
            return {"version": version_, "imageId": None, "next": "build_lean_image"}
        # The runner is not running, so no image can be read; install_colima is shown as starting the runner.
        return {
            "version": version_,
            "imageId": None,
            "next": "recreate_runner" if exc.next == "recreate_runner" else "start_runner",
        }
    except ValueError as exc:  # not Apple silicon: no runner exists and no action creates one
        return {"version": version_, "imageId": None, "next": "none", "detail": str(exc)}


def z3_status() -> dict:
    """The z3 version and the current image ID, or the next action that gets one. Reads only."""
    version_ = image_templates.Z3_VERSION
    try:
        return {"version": version_, "imageId": execute.z3_image(), "next": "none"}
    except colima.RunnerError as exc:
        if exc.next == "build_z3_image":
            return {"version": version_, "imageId": None, "next": "build_z3_image"}
        return {
            "version": version_,
            "imageId": None,
            "next": "recreate_runner" if exc.next == "recreate_runner" else "start_runner",
        }
    except ValueError as exc:  # not Apple silicon: no runner exists and no action creates one
        return {"version": version_, "imageId": None, "next": "none", "detail": str(exc)}


def claude_audit_backend(audit: Audit, spent: float) -> Backend:
    """The real agents: Claude, with every call charged to the audit's dollar budget."""
    stopped = threading.Event()
    cost = CostCap(
        ClaudeAgent(audit.model),
        audit.budget.dollars,
        stopped.set,
        stopped.is_set,
        spent=spent,
    )
    return ClaudeBackend(audit.model, cost)


class _AuditRun:
    """A running audit: why it was asked to stop, and the backend whose in-flight calls cancel_all stops."""

    def __init__(self, audit_id):
        self.audit_id = audit_id
        self.reason = (
            None  # the stop reason the engine reports; None while the run is not asked to stop
        )
        self._backend = None

    def attach(self, backend):
        self._backend = backend

    def cancel(self, reason=engine.CANCELLED):
        self.reason = self.reason or reason
        if self._backend is not None:
            self._backend.cancel_all()


def _audit_id(params):
    return _string(params, "auditId", maximum=64)


def _open_audit(state, audit_id):
    try:
        return Store.open(state, audit_id)
    except FileNotFoundError as exc:
        raise BridgeNotFound("Unknown audit") from exc


def _audit_summary(audit, meter):
    return {
        "id": audit.id,
        "repo": audit.repo,
        "revision": audit.revision,
        "status": audit.status,
        "holdReason": audit.hold_reason,
        "holdAction": audit.hold_action or "none",
        "model": audit.model,
        "created": audit.created.isoformat(),
        "spentDollars": meter.spent,
    }


def _html_path(state, audit_id, report):
    """The exported page of a published report, or None while it is unpublished or not exported."""
    page = export.html_path(state, audit_id)
    return str(page) if report.state is ReportState.PUBLISHED and page.exists() else None


def _prior_of(store):
    """The audit this one re-audits, or None."""
    return store.get(store.head().audit, Audit).prior


def _store_summary(store, state):
    head = store.head()
    audit = store.get(head.audit, Audit)
    summary = {
        **_audit_summary(audit, engine.read_meter(store)),
        "stoppedByUser": audit.status is AuditStatus.HELD and audit.hold_reason == engine.CANCELLED,
    }
    if _needs_recheck(store, head, audit):
        summary["needsRecheck"] = True
    if head.report is not None:
        report = store.get(head.report, Report)
        if report.state is ReportState.PUBLISHED:
            counts = Counter(row.result for row in report.results)
            summary["counts"] = {
                "bugs": counts[ResultKind.BUG],
                "established": counts[ResultKind.ESTABLISHED],
                "modelResults": counts[ResultKind.MODEL_RESULT_WITH_GAP],
                "gaps": counts[ResultKind.GAP],
            }
            page = _html_path(state, audit.id, report)
            if page is not None:
                summary["htmlPath"] = page
    return summary


def _needs_recheck(store, head, audit):
    if head.cas is None or audit.status is not AuditStatus.DRAFTING_CAS:
        return False
    if engine.read_meter(store).running is not None:
        return False
    return any(event.kind == "cas.edit" and event.record == head.cas for event in store.events())


@contextmanager
def _run_lock(store):
    """The state directory's run lock, as a refusal: a run or a human decision holds it."""
    try:
        with engine.run_lock(store):
            yield
    except AuditBusy as exc:
        raise BridgeConflict(str(exc), exc.operation_id) from exc


def _budget(params) -> Budget:
    value = params.get("budget")
    if type(value) is not dict or set(value) != _BUDGET_KEYS:
        raise ValueError("Invalid budget")
    dollars, seconds = value["dollars"], value["wallClockSeconds"]
    rounds = (value["sclRounds"], value["ivlRounds"])
    if type(dollars) not in (int, float) or type(seconds) not in (int, float):
        raise ValueError("Invalid budget")
    if any(type(count) is not int for count in rounds):
        raise ValueError("Invalid budget")
    return Budget(
        dollars=dollars,
        wall_clock_seconds=seconds,
        scl_rounds=rounds[0],
        ivl_rounds=rounds[1],
    )


def _model(params) -> str:
    model = _string(params, "model", maximum=64)
    if model not in MODELS:
        raise ValueError("Unsupported model")
    return model


def _budget_wire(budget):
    return {
        "dollars": budget.dollars,
        "wallClockSeconds": budget.wall_clock_seconds,
        "sclRounds": budget.scl_rounds,
        "ivlRounds": budget.ivl_rounds,
    }


def _meter_wire(meter):
    running = meter.running
    return {
        "spentDollars": meter.spent,
        "elapsedSeconds": meter.elapsed,
        "rounds": dict(meter.rounds),
        "running": None
        if running is None
        else {"pid": running.pid, "since": running.since.isoformat()},
        "inventory": meter.inventory,
    }


def _refs(repo, namespace):
    rows = git(
        repo,
        "for-each-ref",
        f"--count={_LIST_LIMIT}",
        "--sort=-committerdate",
        # The name comes last: git strips the whole output, so a trailing empty field would be lost.
        "--format=%(objectname)\t%(*objectname)\t%(refname:lstrip=2)",
        namespace,
    ).split("\n")
    # An annotated tag names its tagged commit in %(*objectname); a branch or lightweight tag names itself.
    return [
        {"name": name, "commit": peeled or commit}
        for commit, peeled, name in (row.split("\t", 2) for row in rows if row)
    ]


def _tree_level(repo, commit, path=None):
    """One level of a tree: the root's entries, or a directory's children, as (path, kind)."""
    rows = git(repo, "ls-tree", "-z", commit, *([path + "/"] if path else [])).split("\0")
    entries = []
    for row in filter(None, rows):
        meta, name = row.split("\t", 1)
        entries.append((name, "dir" if meta.split()[1] == "tree" else "file"))
    return entries


def repo_tree(repo, revision):
    """The top two levels of the tree at a revision, read from its commit, for the scope picker. Never the working tree.
    Each level is listed on its own, and the second level stops once the listing is at its limit."""
    if revision.startswith("-"):
        raise ValueError("Invalid revision")
    try:
        commit = git(repo, "rev-parse", "--verify", "--quiet", f"{revision}^{{commit}}")
        root = _tree_level(repo, commit)
        kinds = dict(root)
        for name, kind in sorted(root):
            if kind == "dir" and len(kinds) < _TREE_LIMIT:
                kinds.update(_tree_level(repo, commit, name))
    except RuntimeError as exc:
        raise ValueError("Not a readable Git repository with that revision") from exc
    entries = [{"path": path, "kind": kind} for path, kind in sorted(kinds.items())[:_TREE_LIMIT]]
    return {"commit": commit, "entries": entries}


def repo_refs(repo):
    """Branches, tags and recent commits for the revision picker; a repository without a commit is refused."""
    try:
        head = git(repo, "rev-parse", "--verify", "--quiet", "HEAD^{commit}")
        recent = git(repo, "log", f"-n{_LIST_LIMIT}", "--format=%H%x00%s%x00%cI").split("\n")
        return {
            "head": head,
            "branches": _refs(repo, "refs/heads"),
            "tags": _refs(repo, "refs/tags"),
            "recent": [
                {"commit": commit, "subject": subject, "date": date}
                for commit, subject, date in (row.split("\x00") for row in recent)
            ],
        }
    except RuntimeError as exc:
        raise ValueError("Not a readable Git repository with a commit") from exc


def _differences(recorded, replayed):
    """A proof whose status differs (a row with no step, first). Then a run whose outcome differs (a row with the field
    outcome). Then the observations whose observed value or match differ, the steps attempted in one run and not the other,
    as rows with a step. Then each image or tool identity field the runs record differently, as a row with a field and no step."""
    before = {item.step: item for item in recorded.observations}
    after = {item.step: item for item in replayed.observations}
    rows = []
    if recorded.proof is not None and replayed.proof is not None:
        if recorded.proof.status != replayed.proof.status:
            rows.append(
                {
                    "step": None,
                    "observation": None,
                    "field": None,
                    "recorded": recorded.proof.status.value,
                    "replayed": replayed.proof.status.value,
                }
            )
    if recorded.outcome != replayed.outcome:
        rows.append(
            {
                "step": None,
                "observation": None,
                "field": "outcome",
                "recorded": recorded.outcome.value,
                "replayed": replayed.outcome.value,
            }
        )
    for step in dict.fromkeys([*before, *after]):
        old, new = before.get(step), after.get(step)
        if old is not None and new is not None:
            if (old.observed, old.sha256, old.matched, old.iteration, old.inner) == (
                new.observed,
                new.sha256,
                new.matched,
                new.iteration,
                new.inner,
            ):
                continue
        rows.append(
            {
                "step": step,
                "observation": next(item.observation for item in (old, new) if item is not None),
                "field": None,
                "recorded": None if old is None else old.model_dump(mode="json"),
                "replayed": None if new is None else new.model_dump(mode="json"),
            }
        )
    environment = {"image": (recorded.image, replayed.image)}
    old_tool = recorded.tool.model_dump(mode="json")
    new_tool = replayed.tool.model_dump(mode="json")
    environment.update({f"tool.{name}": (old_tool[name], new_tool[name]) for name in old_tool})
    for field, (old, new) in environment.items():
        if old != new:
            rows.append(
                {
                    "step": None,
                    "observation": None,
                    "field": field,
                    "recorded": old,
                    "replayed": new,
                }
            )
    return rows


def _replays(store, run):
    """The stored replays of a run, newest last, each with its digest."""
    return [
        {**replay.model_dump(mode="json"), "digest": name}
        for name, replay in store.replays()
        if replay.run == run
    ]


class Bridge:
    def __init__(
        self,
        state,
        *,
        notify=None,
        defer_notifications=False,
        audit_backend=claude_audit_backend,
        runner=ivl.DOCKER,
    ):
        self.state = Path(state)
        self.instance = secrets.token_hex(16)
        self.notify = notify or (lambda snapshot: None)
        self.workers = {}
        self.worker_lock = threading.RLock()
        self.closing = False
        self.defer_notifications = defer_notifications
        self.notification_gates = {}
        self.api_key = None  # (monotonic time of the read, status) of the last Keychain read
        self.audit_backend = audit_backend  # (store, audit, spent) -> Backend; tests replace it
        self.runner = runner  # the trusted runner report.replay calls; tests replace it
        self.audit_runs = {}  # operation ID -> _AuditRun, while an audit.run operation is live

    def operation_path(self, params):
        operation_id = _string(params, "operationId", maximum=128)
        if not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", operation_id):
            raise ValueError("Invalid operationId")
        state = state_directory(self.state)
        return operation_id, state, state / "bridge-operations" / operation_id

    def operation_snapshot(self, operation_id, directory):
        path = directory / "receipt.json"
        if not path.exists():
            write_record(
                path,
                json_bytes(
                    {
                        "operationId": operation_id,
                        "status": "interrupted",
                        "error": "Operation reservation has unknown scope",
                    }
                ),
            )
        receipt = read_json(path)
        if receipt.get("operationId") != operation_id:
            raise ValueError("Invalid operation receipt")
        if receipt.get("status") == "running":
            with (directory / "owner.lock").open("rb") as owner:
                try:
                    fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    pass  # the owner is alive, so the operation is still running
                else:
                    receipt.update(
                        status="interrupted", error="Bridge stopped before the operation finished"
                    )
                    write_record(path, json_bytes(receipt))
        if receipt.get("status") != "running":
            sync_directory(directory.parent)
            sync_directory(directory)
        return {
            key: receipt[key]
            for key in ("operationId", "kind", "status", "error", "next", "result")
            if key in receipt
        }

    def active_operations(self, state):
        """Receipts still running, read raw. An unreadable receipt appears with kind None: it counts as busy."""
        active = []
        root = state / "bridge-operations"
        if not root.is_dir():
            return active
        for directory in sorted(root.iterdir()):
            if directory.is_symlink() or not (directory / "receipt.json").is_file():
                continue
            try:
                with self.worker_lock, _operation_transition(directory):
                    receipt = read_json(directory / "receipt.json")
                    if receipt.get("status") == "running":
                        # Only a running receipt is snapshotted, which marks one whose owner has gone as interrupted.
                        status = self.operation_snapshot(directory.name, directory)["status"]
                        receipt = {**receipt, "status": status}
            except (OSError, ValueError, KeyError):
                active.append({"operationId": directory.name, "kind": None})
                continue
            if receipt.get("status") == "running":
                active.append(receipt)
        return active

    def runner_operations(self, state):
        """Runner and image operations still in progress, for system.status."""
        found = {}
        for receipt in self.active_operations(state):
            if receipt.get("kind") == "runner.start":
                found["runner"] = receipt["operationId"]
            elif receipt.get("kind") == "runner.image.build":
                if receipt["scope"]["template"] == "lean":
                    found["leanImage"] = receipt["operationId"]
                elif receipt["scope"]["template"] == "z3":
                    found["z3Image"] = receipt["operationId"]
                else:
                    found["image"] = {
                        "operationId": receipt["operationId"],
                        "repo": receipt["scope"]["repo"],
                    }
        return found

    def ensure_no_audit_run(self, state):
        """Refuse while an audit run is in progress or its receipt is unreadable; the message names the run."""
        for receipt in self.active_operations(state):
            if receipt.get("kind") is None:
                raise _unreadable(receipt)
            if receipt["kind"] == "audit.run":
                raise BridgeConflict(
                    f"Audit run {receipt['operationId']} is in progress; attach to it with operation.get",
                    receipt["operationId"],
                    receipt["scope"]["auditId"],
                )

    def ensure_no_runner_operation(self, state):
        """Refuse while a runner or image operation runs or its receipt is unreadable; the message names it."""
        for receipt in self.active_operations(state):
            if receipt.get("kind") is None:
                raise _unreadable(receipt)
            if receipt["kind"] in _RUNNER_KINDS:
                raise BridgeConflict(
                    f"Runner operation {receipt['operationId']} is in progress; "
                    "attach to it with operation.get",
                    receipt["operationId"],
                )

    @contextmanager
    def runner_change(self):
        """The one guard for every runner change, from the bridge and the CLI: holds the reservation while it runs."""
        state = state_directory(self.state)
        with _reserved(state):
            self.ensure_no_runner_operation(state)
            yield

    def runner_stop(self):
        with self.runner_change():
            try:
                return colima.stop()
            except (ValueError, OSError, subprocess.SubprocessError) as exc:
                # colima.stop raises plain ValueError; RunnerError is a ValueError too.
                raise BridgeInternal(str(exc)[:1000] or "runner stop failed") from exc

    def operation_get(self, params):
        operation_id, _, directory = self.operation_path(params)
        if not directory.is_dir():  # checked first: the lock files below would leak the state path
            raise BridgeNotFound("Unknown operation")
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
            with self.worker_lock, _operation_transition(directory):
                return self.operation_snapshot(operation_id, directory)

    def operation_scope(self, kind, params, state):
        """The scope an operation binds at start: what its receipt must keep to be the same operation."""
        if kind == "audit.run":
            audit_id = _audit_id(params)
            _open_audit(state, audit_id)  # an unknown audit is refused before the operation starts
            return {"kind": kind, "state": str(state), "auditId": audit_id}
        if kind == "runner.start":
            if type(params.get("recreate", False)) is not bool:
                raise ValueError("recreate must be boolean")
            return {"kind": kind, "state": str(state), "recreate": params.get("recreate", False)}
        if _template(params) in ("lean", "z3"):
            return {"kind": kind, "state": str(state), "template": _template(params)}
        repo = _path(params, "repo")
        revision = image.resolve_revision(
            repo, _string(params, "revision", maximum=64) if "revision" in params else None
        )
        return {
            "kind": kind,
            "state": str(state),
            "template": "python",
            "repo": str(repo),
            "revision": revision,
        }

    def operation_start(self, params, kind):
        operation_id, state, directory = self.operation_path(params)
        binding = self.operation_scope(kind, params, state)
        durable_directory(directory.parent)
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
            if not directory.exists():
                if kind == "audit.run":
                    self.ensure_no_audit_run(state)
                else:
                    self.ensure_no_runner_operation(state)
            try:
                directory.mkdir(mode=0o700)
                sync_directory(directory.parent)
                created = True
            except FileExistsError:
                created = False
            with self.worker_lock, _operation_transition(directory):
                path = directory / "receipt.json"
                if not created or path.exists():
                    if not path.exists():
                        self.operation_snapshot(operation_id, directory)
                    receipt = read_json(path)
                    if (
                        receipt.get("operationId") != operation_id
                        or receipt.get("scope") != binding
                    ):
                        raise ValueError(
                            "Operation ID is already bound to a different scope or its scope is unknown"
                        )
                    sync_directory(directory.parent)
                    sync_directory(directory)
                    return {"operationId": operation_id}
                owner = (directory / "owner.lock").open("x+b")
                fcntl.flock(owner, fcntl.LOCK_EX)
                started = False
                try:
                    receipt = {
                        "operationId": operation_id,
                        "kind": kind,
                        "scope": binding,
                        "status": "running",
                    }
                    write_record(path, json_bytes(receipt))
                    gate = threading.Event()
                    if not self.defer_notifications:
                        gate.set()
                    self.notification_gates[(str(state), operation_id)] = gate
                    if kind == "audit.run":
                        self.audit_runs[operation_id] = _AuditRun(binding["auditId"])
                    worker = threading.Thread(
                        target=self.operation_run, args=(directory, receipt, owner), daemon=True
                    )
                    self.workers[(str(state), operation_id)] = worker
                    worker.start()
                    started = True  # from here the worker owns the receipt and the owner lock
                except BaseException as exc:
                    if not started:
                        status = "failed" if isinstance(exc, Exception) else "interrupted"
                        self.workers.pop((str(state), operation_id), None)
                        self.notification_gates.pop((str(state), operation_id), None)
                        self.audit_runs.pop(operation_id, None)
                        try:
                            write_record(
                                path,
                                json_bytes(
                                    {
                                        "operationId": operation_id,
                                        "kind": kind,
                                        "scope": binding,
                                        "status": status,
                                        "error": "Operation could not be started",
                                    }
                                ),
                            )
                        finally:
                            owner.close()
                    raise
        return {"operationId": operation_id}

    def operation_run(self, directory, receipt, owner):
        scope = receipt["scope"]
        state = Path(scope["state"])
        try:
            if scope["kind"] == "runner.start":
                outcome = {
                    "status": "completed",
                    "result": colima.start(recreate=scope["recreate"]),
                }
            elif scope["kind"] == "audit.run":
                outcome = {
                    "status": "completed",
                    "result": self.audit_run(state, scope["auditId"], receipt["operationId"]),
                }
            elif scope["template"] == "lean":
                outcome = {"status": "completed", "result": image.build_lean()}
            elif scope["template"] == "z3":
                outcome = {"status": "completed", "result": image.build_z3()}
            else:
                outcome = {
                    "status": "completed",
                    "result": image.build(Path(scope["repo"]), scope["revision"]),
                }
        except Exception as exc:
            if self.closing:  # close() caused this failure, so it names no next action
                outcome = {
                    "status": "interrupted",
                    "error": "Bridge closed before the operation stopped",
                }
            else:
                outcome = {"status": "failed", "error": (str(exc) or "Operation failed")[:1000]}
                next_action = getattr(exc, "next", None)
                if next_action in colima.NEXT_ACTIONS:
                    outcome["next"] = next_action
        try:
            with self.worker_lock, _operation_transition(directory):
                current = read_json(directory / "receipt.json")
                current.update(outcome)
                write_record(directory / "receipt.json", json_bytes(current))
                should_notify = not self.closing
            if should_notify:
                gate = self.notification_gates.get((str(state), receipt["operationId"]))
                if gate is not None:
                    gate.wait()
                if not self.closing:
                    try:
                        snapshot = self.operation_get({"operationId": receipt["operationId"]})
                    except Exception as exc:  # the caller must still learn that the operation ended
                        snapshot = {
                            "operationId": receipt["operationId"],
                            "kind": receipt["kind"],
                            "status": "failed",
                            "error": (str(exc) or "Operation snapshot failed")[:1000],
                        }
                    self.notify(snapshot)
        finally:
            owner.close()
            with self.worker_lock:
                self.workers.pop((str(state), receipt["operationId"]), None)
                self.notification_gates.pop((str(state), receipt["operationId"]), None)
                self.audit_runs.pop(receipt["operationId"], None)

    def close(self):
        with self.worker_lock:
            self.closing = True
            for gate in self.notification_gates.values():
                gate.set()
            workers = list(self.workers.items())
            runs = list(self.audit_runs.values())
        for (
            run
        ) in runs:  # an audit's in-flight model calls stop now, so its worker ends with the bridge
            run.cancel("Hypertrial closed while the audit was running")
        # Kill first: a runner child left running would race the next bridge's runner change.
        process.kill_all()
        deadline = time.monotonic() + 2
        for _, worker in workers:
            worker.join(timeout=max(0, deadline - time.monotonic()))
        with self.worker_lock:
            for (state, operation_id), worker in workers:
                if worker.is_alive():
                    # An operation that outlives the bridge reads as interrupted.
                    path = Path(state) / "bridge-operations" / operation_id / "receipt.json"
                    with _operation_transition(path.parent):
                        receipt = read_json(path)
                        if receipt.get("status") == "running":
                            receipt.update(
                                status="interrupted",
                                error="Bridge closed before the operation stopped",
                            )
                            write_record(path, json_bytes(receipt))

    def audit_create(self, params):
        try:
            audit = engine.create_audit(
                self.state,
                _path(params, "repo"),
                _string(params, "revision", maximum=256),
                Scope.model_validate(params.get("scope")),
                _model(params),
                _budget(params),
                _string(params, "priorAuditId", maximum=64) if "priorAuditId" in params else None,
                _native_command(params),
            )
        except FileNotFoundError as exc:
            raise BridgeNotFound("Unknown prior audit") from exc
        return _store_summary(Store.open(self.state, audit.id), state_directory(self.state))

    def audit_list(self):
        state = state_directory(self.state, create=False)
        return {
            "audits": [
                _store_summary(Store.open(self.state, audit_id), state)
                for audit_id in list_audits(self.state)
            ]
        }

    def audit_get(self, params):
        store = _open_audit(self.state, _audit_id(params))
        head = store.head()
        audit = store.get(head.audit, Audit)
        meter = engine.read_meter(store)
        state = state_directory(self.state)
        report = None
        if head.report is not None:
            record = store.get(head.report, Report)
            report = {"digest": head.report, "state": str(record.state)}
            page = _html_path(state, audit.id, record)
            if page is not None:
                report["htmlPath"] = page
        prior = None
        if audit.prior is not None:
            prior_store = Store.open(state, audit.prior)
            prior_head = prior_store.head()
            prior = {
                "auditId": audit.prior,
                "revision": prior_store.get(prior_head.audit, Audit).revision,
            }
            if prior_head.report is not None:
                prior["reportDigest"] = prior_head.report
        return {
            **_audit_summary(audit, meter),
            **({"needsRecheck": True} if _needs_recheck(store, head, audit) else {}),
            "report": report,
            "prior": prior,
            "head": {
                "audit": head.audit,
                "cas": head.cas,
                "fas": head.fas,
                "report": head.report,
                "approvedCas": head.approved_cas,
            },
            "budget": _budget_wire(audit.budget),
            "meter": {**_meter_wire(meter), "resumeFrom": audit.resume_from},
            "events": [event.model_dump(mode="json") for event in store.events()[-_EVENT_LIMIT:]],
        }

    def audit_cancel(self, params):
        audit_id = _audit_id(params)
        store = _open_audit(self.state, audit_id)
        with self.worker_lock:
            runs = [run for run in self.audit_runs.values() if run.audit_id == audit_id]
        if not runs:
            raise BridgeConflict("No audit run is in progress for this audit", None)
        for run in runs:
            run.cancel()
        return {**_store_summary(store, state_directory(self.state)), "cancelRequested": True}

    def audit_set_budget(self, params):
        audit_id = _audit_id(params)
        store = _open_audit(self.state, audit_id)
        self.ensure_no_audit_run(
            state_directory(self.state)
        )  # refuses while a run is in progress, and names it
        try:
            engine.set_budget(store, _budget(params))
        except AuditBusy as exc:
            raise BridgeConflict(str(exc), exc.operation_id) from exc
        return _store_summary(store, state_directory(self.state))

    def audit_delete(self, params):
        audit_id = _audit_id(params)
        state = state_directory(self.state)
        store = _open_audit(self.state, audit_id)
        # The reservation and the run lock stop a run from starting between the checks and the removal.
        with _reserved(state), _run_lock(store):
            for receipt in self.active_operations(state):
                if receipt.get("kind") is None:
                    raise _unreadable(receipt)
                if receipt["kind"] == "audit.run" and receipt["scope"]["auditId"] == audit_id:
                    raise BridgeConflict(
                        f"Audit run {receipt['operationId']} is in progress; stop it before deleting the audit",
                        receipt["operationId"],
                    )
            head = store.head()
            if (
                head.report is not None
                and store.get(head.report, Report).state is ReportState.PUBLISHED
            ):
                raise BridgeConflict("A published audit cannot be deleted", None)
            for other in list_audits(self.state):
                if other != audit_id and _prior_of(Store.open(self.state, other)) == audit_id:
                    raise BridgeConflict(
                        f"This audit is the basis of another audit ({other}) and cannot be deleted",
                        None,
                    )
            export.remove(state, audit_id)
            store.delete()

    def audit_run(self, state, audit_id, operation_id):
        """The audit.run operation's work: run the engine with the audit's backend until the run rests."""
        store = _open_audit(state, audit_id)
        run = self.audit_runs[operation_id]

        def make_backend(
            audit, spent
        ):  # called under the run lock, so the budget it reads is current
            backend = self.audit_backend(audit, spent)
            run.attach(backend)
            return backend

        try:
            engine.Engine(
                store,
                clock=time.monotonic,
                cancelled=lambda: run.reason,
                approvals=engine.JournalApprovals(state, audit_id),
            ).run(make_backend)
        except AuditBusy as exc:
            raise BridgeConflict(str(exc), exc.operation_id) from exc
        return _store_summary(store, state_directory(self.state))

    def inventory_get(self, params):
        store = _open_audit(self.state, _audit_id(params))
        digest = engine.read_meter(store).inventory
        if digest is None:
            raise BridgeNotFound("The inventory is not pinned yet")
        pinned = store.get(digest, Inventory)
        offset = params.get("offset", 0)
        limit = params.get("limit", _INVENTORY_PAGE)
        if type(offset) is not int or offset < 0:
            raise ValueError("offset must be a non-negative integer")
        if type(limit) is not int or not 1 <= limit <= _INVENTORY_PAGE:
            raise ValueError(f"limit must be an integer from 1 to {_INVENTORY_PAGE}")
        return {
            "revision": pinned.revision,
            "total": len(pinned.items),
            "items": [
                {"path": item.path, "kind": item.kind, "blobDigest": item.blob_digest}
                for item in pinned.items[offset : offset + limit]
            ],
        }

    def record_get(self, params):
        store = _open_audit(self.state, _audit_id(params))
        try:
            return store.read_json(_string(params, "digest", maximum=64))
        except FileNotFoundError as exc:
            raise BridgeNotFound("Unknown record") from exc

    def cas_get(self, params):
        store = _open_audit(self.state, _audit_id(params))
        digest = _string(params, "digest", maximum=64) if "digest" in params else store.head().cas
        if digest is None:
            raise BridgeNotFound("The audit has no CAS yet")
        try:
            return cas.view(store, digest)
        except FileNotFoundError as exc:
            raise BridgeNotFound("Unknown CAS version") from exc

    def _workspace_report(self, store, digest):
        try:
            report = store.get(digest, Report)
        except (FileNotFoundError, ValueError) as exc:
            raise BridgeNotFound("Unknown report") from exc
        if report.audit != store.get(store.head().audit, Audit).id:
            raise BridgeNotFound("Unknown report")
        return report

    def report_view(self, params):
        store = _open_audit(self.state, _audit_id(params))
        digest = _string(params, "digest", maximum=64)
        report = self._workspace_report(store, digest)
        offset, limit = params.get("offset", 0), params.get("limit", 50)
        if type(offset) is not int or offset < 0:
            raise ValueError("offset must be a non-negative integer")
        if type(limit) is not int or not 1 <= limit <= 100:
            raise ValueError("limit must be an integer from 1 to 100")
        entries = (
            [("result", row) for row in report.results]
            + [("finding", name) for name in report.findings]
            + [("gap", row) for row in ranked_gaps(store, report)]
            + [("rejected", name) for name in report.rejected]
        )
        base = {
            "digest": digest,
            "revision": report.revision,
            "scope": report.scope.model_dump(mode="json"),
            "cas": report.cas,
            "fas": report.fas,
            "summary": report.summary,
            "suspected": [item.model_dump(mode="json") for item in report.suspected],
            "native": report.native,
            "unattributed": report.unattributed.model_dump(mode="json"),
            "state": report.state,
            "total": len(entries),
            "offset": offset,
        }

        def make(count):
            value = {
                **base,
                "next": offset + count if offset + count < len(entries) else None,
                "results": [],
                "guidance": [],
                "obligations": [],
                "findings": [],
                "rejected": [],
                "gaps": [],
                "missing": [],
            }
            refs = set()
            for kind, item in entries[offset : offset + count]:
                if isinstance(item, ResultRow):
                    value["results"].append(item.model_dump(mode="json"))
                    refs.add(item.obligation)
                    for name in item.guidance:
                        try:
                            record = store.get(name, Guidance)
                            value["guidance"].append(
                                {**record.model_dump(mode="json"), "digest": name}
                            )
                        except (OSError, ValueError):
                            value["missing"].append(name)
                elif isinstance(item, tuple):  # a gap, with its rank
                    name, cornerstone, affected = item
                    try:
                        record = store.get(name, Gap)
                        value["gaps"].append(
                            {
                                **record.model_dump(mode="json"),
                                "digest": name,
                                "cornerstone": cornerstone,
                                "affected_claims": affected,
                            }
                        )
                    except (OSError, ValueError):
                        value["missing"].append(name)
                else:
                    try:
                        record = store.get(item, Finding)
                        key = {"finding": "findings", "rejected": "rejected"}[kind]
                        value[key].append({**record.model_dump(mode="json"), "digest": item})
                    except (OSError, ValueError):
                        value["missing"].append(item)
            if refs:
                # Replaced obligations are linked by the report's gap and finding records,
                # rather than by its current FAS. Follow only report-owned links.
                candidates = []
                try:
                    candidates.extend(store.get(report.fas, FasVersion).obligations)
                except (OSError, ValueError):
                    value["missing"].append(report.fas)
                for name in report.gaps:
                    try:
                        gap = store.get(name, Gap)
                        if gap.ref in refs:
                            # The obligation comes first; a conflict gap then names its evidence.
                            candidates.extend(gap.depends[:1])
                    except (OSError, ValueError):
                        value["missing"].append(name)
                for name in report.findings:
                    try:
                        finding = store.get(name, Finding)
                        if finding.obligation not in refs:
                            continue
                        for run_name in finding.runs:
                            try:
                                run = store.get(run_name, RunRecord)
                            except (OSError, ValueError):
                                value["missing"].append(run_name)
                                continue
                            try:
                                candidates.extend(store.get(run.check, Check).depends)
                            except (OSError, ValueError):
                                value["missing"].append(run.check)
                    except (OSError, ValueError):
                        value["missing"].append(name)
                resolved = set()
                for name in dict.fromkeys(candidates):
                    try:
                        obligation = store.get(name, Obligation)
                        ref = f"{obligation.id}@{obligation.version}"
                        if ref in refs:
                            value["obligations"].append(
                                {**obligation.model_dump(mode="json"), "digest": name}
                            )
                            resolved.add(ref)
                    except (OSError, ValueError):
                        value["missing"].append(name)
                value["missing"].extend(f"obligation:{ref}" for ref in sorted(refs - resolved))
                value["missing"] = list(dict.fromkeys(value["missing"]))
            return value

        count = min(limit, max(0, len(entries) - offset))
        while True:
            value = make(count)
            if len(json_bytes({"id": "x" * 256, "result": value})) <= MAX_MESSAGE:
                return value
            if count <= 1:
                raise TooLarge("A report entry exceeds the frame limit")
            count //= 2

    def _report_runs(self, params):
        """The store, the report, and the runs it links for replay: its replay runs and its findings' runs, rejected ones too."""
        store = _open_audit(self.state, _audit_id(params))
        report = self._workspace_report(store, _string(params, "digest", maximum=64))
        linked = {name for row in report.results for name in row.replay}
        for name in [*report.findings, *report.rejected]:
            try:
                linked.update(store.get(name, Finding).runs)
            except (OSError, ValueError):
                pass
        return store, report, linked

    def _linked_run(self, params):
        """The run a report links for replay, its check, and the store. A conflict is not replayed."""
        store, _, linked = self._report_runs(params)
        run = _string(params, "run", maximum=64)
        if run not in linked:
            raise BridgeNotFound("Run is not linked from this report")
        try:
            record = store.get(run, RunRecord)
            check = store.get(record.check, Check)
        except (OSError, ValueError) as exc:
            raise BridgeNotFound("Evidence is unavailable") from exc
        return store, record, check

    def report_evidence(self, params):
        """A run or native run the report links, either for replay or as a conflict; a conflict is shown, not replayed."""
        store, report, linked = self._report_runs(params)
        run = _string(params, "run", maximum=64)
        conflicts = {name for row in report.results for name in row.conflicts}
        if run not in linked | conflicts:
            raise BridgeNotFound("Run is not linked from this report")
        try:
            if run == report.native:
                return {"native": store.get(run, NativeRun).model_dump(mode="json")}
            record = store.get(run, RunRecord)
            check = store.get(record.check, Check)
        except (OSError, ValueError) as exc:
            raise BridgeNotFound("Evidence is unavailable") from exc
        return {
            "run": record.model_dump(mode="json"),
            "check": check.model_dump(mode="json"),
            "replays": _replays(store, run),
        }

    def report_replay(self, params):
        """A fresh run of a linked run's check, beside the recorded one. The replay is stored under its run, whether it ran
        or not; missing material is a gap, which the replay names."""
        store, record, check = self._linked_run(params)
        run = _string(params, "run", maximum=64)
        audit = store.get(store.head().audit, Audit)
        self.ensure_no_audit_run(state_directory(self.state))
        # Refused while a run holds the lock; none starts until the replay ends.
        with _run_lock(store):
            replayed, missing = ivl.replay(self.runner, audit, record, check)
            differences = [] if replayed is None else _differences(record, replayed)
            name = store.put(
                Replay(
                    run=run,
                    replayed=replayed,
                    unavailable=missing,
                    differences=differences,
                    depends=[run],
                )
            )
            store.record_event(REPLAY, name)
        return {
            "recorded": record.model_dump(mode="json"),
            "check": check.model_dump(mode="json"),
            "replayed": None if replayed is None else replayed.model_dump(mode="json"),
            "differences": differences,
            "missing": missing,
            "replay": name,
        }

    def source_excerpt(self, params):
        store = _open_audit(self.state, _audit_id(params))
        digest, path = _string(params, "digest", maximum=64), _string(params, "path")
        first, last = params.get("first"), params.get("last")
        if (
            type(first) is not int
            or type(last) is not int
            or first < 1
            or last < first
            or last - first >= 200
        ):
            raise ValueError("first and last must name at most 200 inclusive lines")
        try:
            version = store.get(digest, CasVersion)
            if not any(
                source.path == path
                for name in version.claims
                for source in store.get(name, Claim).sources
            ):
                raise BridgeNotFound("Source is not cited by this CAS")
            audit = store.get(store.head().audit, Audit)
            meter = engine.read_meter(store)
            if meter.inventory is None:
                raise BridgeNotFound("Pinned inventory is unavailable")
            inventory = store.get(meter.inventory, Inventory)
            items = [
                item
                for item in engine.in_scope(inventory, audit.scope.paths)
                if item.path == path and not item.symlink
            ]
            if inventory.revision != audit.revision or len(items) != 1:
                raise BridgeNotFound("Source is not in the pinned scope")
            _, blob, data = gitio.read_file_entry(Path(audit.repo), audit.revision, path)
            if blob != items[0].blob_digest:
                raise BridgeNotFound("Pinned source identity changed")
            text = data.decode("utf-8")
            lines = text.split("\n")
            if lines[-1] == "":
                lines.pop()
            if last > len(lines):
                raise ValueError("line range exceeds source length")
            return {
                "revision": audit.revision,
                "path": path,
                "first": first,
                "last": last,
                "total": len(lines),
                "text": "\n".join(lines[first - 1 : last])
                + ("\n" if last < len(lines) or text.endswith("\n") else ""),
            }
        except (FileNotFoundError, UnicodeDecodeError) as exc:
            raise BridgeNotFound("Source is unavailable") from exc

    def cas_history(self, params):
        store = _open_audit(self.state, _audit_id(params))
        # Prefer actual head transitions, even when the legacy inventory scan
        # must stop early. Older stores may only contain recoverable snapshots.
        head = store.head()
        known = [name for name in (head.cas, head.approved_cas) if name]
        known.extend(
            event.record
            for event in reversed(store.events())
            if event.kind in {"cas.head", "cas.edit"} and event.record
        )
        names = list(dict.fromkeys([*known, *store._names()]))
        partial = len(names) > 5000
        versions = []
        for name in names[:5000]:
            try:
                version = store.get(name, CasVersion)
            except (OSError, ValueError):
                continue
            versions.append(
                {"digest": name, "version": version.version, "status": version.qualification.status}
            )
        versions.sort(key=lambda item: (item["version"], item["digest"]), reverse=True)
        if len(versions) > 200:
            partial = True
            versions = versions[:200]
        return {"versions": versions, "partial": partial}

    def audit_progress(self, params):
        store = _open_audit(self.state, _audit_id(params))
        head = store.head()
        stale = store.stale()
        cas = store.get(head.cas, CasVersion) if head.cas and head.cas not in stale else None
        fas = store.get(head.fas, FasVersion) if head.fas and head.fas not in stale else None
        # A new CAS may be awaiting qualification while the old FAS is still at head.
        if not cas or (fas and fas.cas != head.cas):
            fas = None
        claims = len(cas.claims) if cas else None
        obligations = len(fas.obligations) if fas else None
        settled = None
        if fas and head.report and head.report not in stale:
            report = store.get(head.report, Report)
            if report.cas == head.cas and report.fas == head.fas:
                try:
                    current = {
                        f"{obligation.id}@{obligation.version}": name
                        for name in fas.obligations
                        for obligation in [store.get(name, Obligation)]
                    }
                    settled = sum(
                        1
                        for row in report.results
                        if row.fresh
                        and row.obligation in current
                        and current[row.obligation] not in stale
                    )
                except (OSError, ValueError):
                    pass  # An incomplete FAS cannot provide an authoritative count.
        # No head pointer identifies all checks in progress.
        return {"claims": claims, "obligations": obligations, "checks": None, "settled": settled}

    def cas_edit(self, params):
        store = _open_audit(self.state, _audit_id(params))
        digest = human.edit_cas(
            store, _string(params, "baseDigest", maximum=64), params.get("edits")
        )
        return cas.view(store, digest)

    def chat_send(self, params):
        store = _open_audit(self.state, _audit_id(params))
        return chat.send(
            state_directory(self.state),
            store,
            _string(params, "message", maximum=4000),
            self.audit_backend,
        )

    def chat_history(self, params):
        return {"turns": chat.history(_open_audit(self.state, _audit_id(params)))}

    def decision_prepare(self, params):
        store = _open_audit(self.state, _audit_id(params))
        token, expires, summary = human.prepare_decision(
            state_directory(self.state),
            store,
            _string(params, "kind", maximum=64),
            _string(params, "digest", maximum=64),
        )
        return {"token": token, "expiresAt": expires.isoformat(), "summary": summary}

    def decision_commit(self, params):
        audit_id = human.commit_decision(
            state_directory(self.state),
            _string(params, "token", maximum=256),
            _string(params, "requestId", maximum=128),
        )
        return _store_summary(_open_audit(self.state, audit_id), state_directory(self.state))

    def api_key_status(self) -> dict:
        """The key status from a Keychain read at most _API_KEY_SECONDS old; a set or clear drops it."""
        if self.api_key is None or time.monotonic() - self.api_key[0] >= _API_KEY_SECONDS:
            self.api_key = (time.monotonic(), secret_status())
        return self.api_key[1]

    def call(self, method, params):
        if method not in _ALLOWED:
            raise NotImplementedError("Unsupported method")
        if set(params) - _ALLOWED[method]:
            raise ValueError("Unexpected method parameters")
        if method == "initialize":
            if type(params.get("protocol")) is not int or params["protocol"] != PROTOCOL:
                raise ValueError("Unsupported protocol version")
            return {"protocol": PROTOCOL, "instanceId": self.instance, "core": identity()}
        if method == "system.status":
            return {
                "core": identity(),
                "claude": claude_status(),
                "runner": colima.status(),
                "lean": lean_status(),
                "z3": z3_status(),
                "operations": self.runner_operations(state_directory(self.state)),
                "apiKey": self.api_key_status(),
            }
        if method == "runner.status":
            return colima.status()
        if method == "runner.stop":
            return self.runner_stop()
        if method in ("runner.start", "runner.image.build", "audit.run"):
            return self.operation_start(params, method)
        if method == "operation.get":
            return self.operation_get(params)
        if method == "repo.refs":
            return repo_refs(_path(params, "repo"))
        if method == "repo.tree":
            return repo_tree(_path(params, "repo"), _string(params, "revision", maximum=256))
        if method == "audit.create":
            return self.audit_create(params)
        if method == "audit.list":
            return self.audit_list()
        if method == "audit.get":
            return self.audit_get(params)
        if method == "audit.cancel":
            return self.audit_cancel(params)
        if method == "audit.setBudget":
            return self.audit_set_budget(params)
        if method == "audit.delete":
            return self.audit_delete(params)
        if method == "inventory.get":
            return self.inventory_get(params)
        if method == "record.get":
            return self.record_get(params)
        if method == "cas.get":
            return self.cas_get(params)
        if method == "cas.history":
            return self.cas_history(params)
        if method == "report.view":
            return self.report_view(params)
        if method == "report.evidence":
            return self.report_evidence(params)
        if method == "report.replay":
            return self.report_replay(params)
        if method == "source.excerpt":
            return self.source_excerpt(params)
        if method == "audit.progress":
            return self.audit_progress(params)
        if method == "cas.edit":
            return self.cas_edit(params)
        if method == "decision.prepare":
            return self.decision_prepare(params)
        if method == "decision.commit":
            return self.decision_commit(params)
        if method == "chat.send":
            return self.chat_send(params)
        if method == "chat.history":
            return self.chat_history(params)
        if method in ("settings.setApiKey", "settings.clearApiKey"):
            self.api_key = None  # the next status reads the Keychain again
            if method == "settings.setApiKey":
                return set_secret(_string(params, "key", maximum=4096))
            return clear_secret()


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
                if (
                    not isinstance(request_id, (str, int))
                    or isinstance(request_id, bool)
                    or isinstance(request_id, str)
                    and len(request_id) > 256
                    or not isinstance(request["method"], str)
                    or not isinstance(request["params"], dict)
                ):
                    raise ValueError("Invalid request envelope")
                result = bridge.call(request["method"], request["params"])
                response = {"id": request_id, "result": result}
                encoded = json_bytes(response)
                if len(encoded) > MAX_MESSAGE:
                    raise TooLarge("Response exceeds size limit")
            except Exception as exc:
                if isinstance(exc, NotImplementedError):
                    code = "unsupported"
                else:
                    code = getattr(exc, "code", None) or (
                        "invalid_request" if isinstance(exc, ValueError) else "internal"
                    )
                message = str(exc)[:1000] or "Request failed"
                error = {"code": code, "message": message}
                next_action = getattr(exc, "next", None)
                if next_action in colima.NEXT_ACTIONS:
                    error["next"] = next_action
                if isinstance(exc, BridgeConflict):
                    error["operationId"] = exc.operation_id
                    if exc.audit_id is not None:
                        error["auditId"] = exc.audit_id
                encoded = json_bytes({"id": request_id, "error": error})
            with output_lock:
                stdout.write(encoded)
                stdout.flush()
            if (
                isinstance(request_id, (str, int))
                and "result" in locals()
                and isinstance(result, dict)
            ):
                operation_id = result.get("operationId")
                if operation_id is not None:
                    with bridge.worker_lock:
                        for (_, known_id), gate in bridge.notification_gates.items():
                            if known_id == operation_id:
                                gate.set()
            result = None
    finally:
        bridge.close()
