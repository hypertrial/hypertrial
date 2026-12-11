"""Local versioned JSONL bridge for Duke: the Docker runner, its image builds, the Claude API key and operation receipts."""

import fcntl
import functools
import re
import secrets
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from importlib.metadata import version
from pathlib import Path

from . import colima, image, keychain, package_digest, process, proof_checker
from .agent_claude import claude_status
from .canonical import decode_json, json_bytes
from .state import durable_directory, read_json, state_directory, sync_directory, write_record

PROTOCOL = 2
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
}
_RUNNER_KINDS = ("runner.start", "runner.image.build")
_API_KEY_SECONDS = 30  # a key set or cleared by another process shows up within this long
_TEMPLATES = (
    "python",
    "lean",
)  # python builds the committed .hypertrial/Dockerfile; lean builds the Hypertrial Lean image


class BridgeConflict(ValueError):
    """A runner change refused while another runner or image operation runs; `operation_id` names it."""

    code = "conflict"

    def __init__(self, message: str, operation_id: str) -> None:
        super().__init__(message)
        self.operation_id = operation_id


class BridgeInternal(RuntimeError):
    """A failure of the runner itself; it is not the caller's fault, so it is not an invalid request."""

    code = "internal"


class BridgeNotFound(LookupError):
    code = "not_found"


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


def _template(params) -> str:
    template = params.get("template", "python")
    if template not in _TEMPLATES:
        raise ValueError("template must be python or lean")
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


@functools.cache
def identity() -> dict:
    """The Hypertrial identity Duke pins: the package version and the digest of its Python sources."""
    return {"version": version("hypertrial"), "packageDigest": package_digest()}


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
        self.api_key = None  # (monotonic time of the read, status) of the last Keychain read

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
                else:
                    found["image"] = {
                        "operationId": receipt["operationId"],
                        "repo": receipt["scope"]["repo"],
                    }
        return found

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
        if kind == "runner.start":
            if type(params.get("recreate", False)) is not bool:
                raise ValueError("recreate must be boolean")
            return {"kind": kind, "state": str(state), "recreate": params.get("recreate", False)}
        if _template(params) == "lean":
            return {"kind": kind, "state": str(state), "template": "lean"}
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
            elif scope["template"] == "lean":
                outcome = {"status": "completed", "result": image.build_lean()}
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

    def close(self):
        with self.worker_lock:
            self.closing = True
            for gate in self.notification_gates.values():
                gate.set()
            workers = list(self.workers.items())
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
                "operations": self.runner_operations(state_directory(self.state)),
                "apiKey": self.api_key_status(),
            }
        if method == "runner.status":
            return colima.status()
        if method == "runner.stop":
            return self.runner_stop()
        if method in ("runner.start", "runner.image.build"):
            return self.operation_start(params, method)
        if method == "operation.get":
            return self.operation_get(params)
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
                    raise ValueError("Response exceeds size limit")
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
