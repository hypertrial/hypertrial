"""Local versioned JSONL bridge for Cockpit: project verification, evidence and decisions."""

import fcntl
import os
import re
import secrets
import stat
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path

from . import decision, decisions, evidence, evidence_projection, service, verification
from .canonical import decode_json, json_bytes
from .gitio import verify_revision
from .project import load_project
from .project_formal import run_formal, tool_info
from .runner import run_behavior, runner_info
from .service import MAX_MESSAGE

PROTOCOL = 2
ACTOR = "cockpit_local_operator"
_SCOPE = {"repo", "base", "runner"}
_CANDIDATE = _SCOPE | {"revision"}
_ALLOWED = {
    "initialize": {"protocol"},
    "project.inspect": _SCOPE, "specification.get": _SCOPE,
    "verification.start": _CANDIDATE | {"operationId", "hostConsent"},
    "verification.cancel": {"operationId"}, "operation.get": {"operationId"},
    "runs.list": _SCOPE, "runs.get": _SCOPE | {"runId", "revision"},
    "evidence.export": _SCOPE | {"runId", "out"},
    "evidence.compare": _SCOPE | {"before", "after"},
    "evidence.inspect": _SCOPE | {"runId", "revision", "contractDigest"},
    "evidence.compareScoped": {"repo", "before", "after", "acrossContracts"},
    "decision.prepare": _CANDIDATE | {"kind", "runId", "action", "reason", "requestId", "hostConsent"},
    "decision.commit": {"token", "requestId"},
    "decision.get": {"requestId"},
    "decision.list": {"kind", "subjectDigest", "limit"},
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


def _sync_cancel(directory):
    fd = os.open(directory / "cancel", os.O_RDONLY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    evidence.sync_directory(directory)


def _export(bundle, record, manifest, out):
    # Open files relative to the verified directory without following replacement symlinks.
    directory = os.open(bundle, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    files = {}
    remaining = 32 * 1024 * 1024
    try:
        for name, expected in {"manifest.json": manifest, **record["artifacts"]}.items():
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
            with os.fdopen(fd, "rb") as stream:
                if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
                    raise ValueError("Export contains a non-regular file")
                data = stream.read(remaining + 1)
            if len(data) > remaining:
                raise ValueError("Evidence export exceeds size limit")
            remaining -= len(data)
            if evidence.digest(data) != expected:
                raise ValueError("Evidence changed during export")
            files[name] = data
    finally:
        os.close(directory)
    out.mkdir(mode=0o700)
    for name, data in files.items():
        with (out / name).open("xb") as stream:
            stream.write(data)


@contextmanager
def _operation_transition(directory):
    with (directory / "transition.lock").open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


class Bridge:
    def __init__(self, state, *, docker_context=None, notify=None, defer_notifications=False):
        self.state = Path(state)
        self.instance = secrets.token_hex(16)
        self.docker_context = docker_context
        self.notify = notify or (lambda snapshot: None)
        self.workers = {}
        self.worker_lock = threading.RLock()
        self.closing = False
        self.defer_notifications = defer_notifications
        self.notification_gates = {}

    def state_directory(self, project=None):
        return evidence.state_directory(self.state, candidate_root=project.root if project else None)

    def project(self, params):
        repo, base, runner = _path(params, "repo"), _string(params, "base", maximum=64), _string(params, "runner", maximum=16)
        return load_project(repo, base, runner)

    def saved(self, params):
        state = self.state_directory()
        run_id = _string(params, "runId", maximum=32)
        bundle, record, manifest = decision.saved_run_snapshot(state, run_id)
        if record.get("kind") != "project-verification":
            raise ValueError("Run is not a project verification")
        if any(key in params for key in ("repo", "base", "runner")):
            project = self.project(params)
            self.state_directory(project)
            if any(record.get(k) != v for k, v in decision.scope(project).items() if k != "contract_digest"):
                raise ValueError("Run does not match project scope")
        return state, bundle, record, manifest

    def decision_prepare(self, params):
        project = self.project(params)
        state = self.state_directory(project)
        kind = _string(params, "kind", maximum=32)
        if kind in (decisions.ACCEPTANCE, decisions.REVIEW) and "revision" not in params:
            raise ValueError("revision is required for this decision kind")
        return service.prepare(
            state, project, kind,
            request_id=params.get("requestId"), host_consent=params.get("hostConsent", False),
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
        snapshot = {key: receipt[key] for key in ("operationId", "status", "runId", "error") if key in receipt}
        if receipt.get("status") == "completed" and "runId" in receipt:
            # Errors propagate: a completed operation never reports as complete without its assurance.
            scope = receipt["scope"]
            state = directory.parent.parent
            _, record, manifest = decision.saved_run_snapshot(state, receipt["runId"])
            if (record.get("kind") != "project-verification"
                    or any(record.get(key) != scope[key] for key in
                           ("repo", "base", "runner", "contract_digest", "revision"))):
                raise ValueError("Operation evidence does not match its scope")
            assurance = service.assurance(state, record, manifest, scope["revision"])
            if len(json_bytes(assurance)) > MAX_MESSAGE // 2:
                raise ValueError("Assurance exceeds the message limit")
            snapshot["assurance"] = assurance
        return snapshot

    def operation_get(self, params):
        operation_id, _, directory = self.operation_path(params)
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
            with self.worker_lock, _operation_transition(directory):
                return self.operation_snapshot(operation_id, directory)

    def operation_start(self, params):
        operation_id, state, directory = self.operation_path(params)
        project = self.project(params)
        self.state_directory(project)
        revision = verify_revision(project.root, _string(params, "revision", maximum=64))
        consent = params.get("hostConsent", False)
        if project.runner == "host" and consent is not True:
            raise ValueError("Host execution requires explicit consent")
        binding = {**decision.scope(project), "revision": revision, "state": str(state),
                   "hostConsent": consent, "dockerContext": self.docker_context}
        evidence.durable_directory(directory.parent)
        with (directory.parent / ".reservation.lock").open("a+b") as reservation:
            fcntl.flock(reservation, fcntl.LOCK_EX)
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
                    approved = decision.approval(state, project)
                    receipt = {"operationId": operation_id, "scope": binding, "status": "running"}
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
                            {"operationId": operation_id, "scope": binding, "status": "failed",
                             "error": "Verification could not be started"}))
                    finally:
                        owner.close()
                    raise
        return {"operationId": operation_id}

    def operation_run(self, directory, receipt, approved, owner):
        scope = receipt["scope"]
        state = Path(scope["state"])

        def checkpoint():
            if (directory / "cancel").exists():
                raise InterruptedError("Verification cancellation requested")

        def approval(current_state, project):
            checkpoint()
            current = decision.approval(current_state, project)
            if decision.scope(project) != {key: scope[key] for key in ("repo", "base", "runner", "contract_digest")} or current != approved:
                raise ValueError("Approved verification scope changed")
            return current

        def checked(function):
            def invoke(*args, **kwargs):
                checkpoint()
                return function(*args, **kwargs)
            return invoke

        try:
            record = verification.verify(
                Path(scope["repo"]), scope["base"], scope["revision"], scope["runner"], None,
                state_root=state, docker_context=scope["dockerContext"], read_approval=approval,
                scope=decision.scope, tool_info=checked(tool_info), run_formal=checked(run_formal),
                runner_info=checked(runner_info), run_behavior=checked(run_behavior),
                checkpoint=checkpoint,
            )
            run_id = record["run_id"]
            _, verified, _ = decision.saved_run_snapshot(state, run_id)
            if verified.get("kind") != "project-verification":
                raise ValueError("Unsupported saved verification record")
            outcome = {"status": "completed", "runId": run_id}
        except Exception as exc:
            outcome = {"status": "failed", "error": (str(exc) or "Verification failed")[:1000]}
        try:
            with self.worker_lock, _operation_transition(directory):
                current = evidence.read_json(directory / "receipt.json")
                if current.get("status") in ("interrupted", "incomplete"):
                    return
                if (directory / "cancel").exists():
                    outcome = {"status": "incomplete", "error": "Cancellation requested; check termination is not established"}
                current.update(outcome)
                evidence.write_record(directory / "receipt.json", json_bytes(current))
                should_notify = not self.closing
            if should_notify:
                self.notification_gates[(str(state), receipt["operationId"])].wait()
                if not self.closing:
                    self.notify(self.operation_get({"operationId": receipt["operationId"]}))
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
                if snapshot["status"] in ("running", "cancel_requested"):
                    try:
                        fd = os.open(directory / "cancel", os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
                    except FileExistsError:
                        pass
                    else:
                        os.close(fd)
                    _sync_cancel(directory)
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
        for (_, operation_id), _ in workers:
            self.operation_cancel({"operationId": operation_id})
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
                            receipt.update(status="incomplete", error="Bridge closed before verification stopped")
                            evidence.write_record(path, json_bytes(receipt))

    def call(self, method, params):
        if method not in _ALLOWED:
            raise NotImplementedError("Unsupported method")
        if set(params) - _ALLOWED[method]:
            raise ValueError("Unexpected method parameters")
        if "hostConsent" in params and not isinstance(params["hostConsent"], bool):
            raise ValueError("Invalid host consent")
        if method == "initialize":
            if type(params.get("protocol")) is not int or params["protocol"] != PROTOCOL:
                raise ValueError("Unsupported protocol version")
            return {"protocol": PROTOCOL, "instanceId": self.instance, "mentat": service.identity()}
        if method == "verification.start":
            return self.operation_start(params)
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
                return {"status": "unconfigured" if str(exc) == "base has no .mentat/contract.json" else "error", "claims": [], "runner": params.get("runner") if params.get("runner") in ("host", "docker") else "docker",
                        "detail": str(exc)[:1000]}
        if method == "specification.get":
            return service.specification(self.project(params))
        if method == "runs.list":
            state = self.state_directory()
            runs = []
            project = self.project(params) if any(k in params for k in ("repo", "base", "runner")) else None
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
                        keys = ("repo", "base", "runner")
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
        if method in ("runs.get", "evidence.export"):
            state, bundle, record, manifest = self.saved(params)
            if method == "runs.get":
                revision = params.get("revision")
                if revision is not None:
                    revision = verify_revision(Path(record["repo"]), _string(params, "revision", maximum=64))
                return {"assurance": service.assurance(state, record, manifest, revision), "record": record}
            out = _path(params, "out")
            _export(bundle, record, manifest, out)
            return {"path": str(out.resolve()), "runId": record["run_id"]}
        if method == "evidence.inspect":
            ref = {key: params.get(key) for key in evidence_projection.REF_KEYS}
            return evidence_projection.inspect(self.state_directory(), _string(params, "repo"), ref)
        if method == "evidence.compareScoped":
            return evidence_projection.compare(self.state_directory(), _string(params, "repo"),
                                               params.get("before"), params.get("after"),
                                               params.get("acrossContracts", False))
        if method == "evidence.compare":
            before, after = _string(params, "before", maximum=32), _string(params, "after", maximum=32)
            _, before_path, before_record, _ = self.saved({**params, "runId": before})
            _, after_path, after_record, _ = self.saved({**params, "runId": after})
            return evidence.compare_saved_runs(before_path, before_record, after_path, after_record)
        raise NotImplementedError("Unsupported method")


def serve(state, stdin=None, stdout=None, *, docker_context=None):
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

    def notify(snapshot):
        try:
            send({"method": "operation.updated", "params": snapshot})
        except (OSError, ValueError):
            pass

    bridge = Bridge(state, docker_context=docker_context, notify=notify, defer_notifications=True)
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
                code = "unsupported" if isinstance(exc, NotImplementedError) else getattr(exc, "code", "invalid_request")
                message = str(exc)[:1000] or "Request failed"
                encoded = json_bytes({"id": request_id, "error": {"code": code, "message": message}})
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
        bridge.close()
