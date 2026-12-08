"""The witness dry run: each plan command runs once at the saved scope's HEAD, and each obligation's verdict is predicted.

The record is stored under the Gate A subject digest. An edit moves the subject on, so the record is no longer
read for it, and approval needs a new run.
"""

from pathlib import Path

from . import canonical, decisions, evidence, gitio, scope, worker_docker, workspace
from .audit_scope import _native_result
from .autonomy_config import validate_config
from .autonomy_policy import worker_profile

TIMEOUT_SECONDS = 600
TAIL_CHARACTERS = 4096
REASON_CHARACTERS = 2000


def _failed_line(stdout: str) -> str | None:
    return next((line for line in stdout.splitlines() if line.startswith("FAILED")), None)


def _check(head: str, command: tuple[str, ...], result: dict) -> tuple[dict, dict]:
    """The check record, and the native row the audit's verdict rule reads for the same run."""
    code = result.get("returncode")
    code = code if type(code) is int else None
    stdout = result["stdout"] if isinstance(result.get("stdout"), str) else ""
    if result.get("status") == "succeeded" and code == 0 and result.get("revision") == head and result.get("tools"):
        status = "passed"
    elif result.get("status") == "failed" and result.get("revision") == head and code not in (None, 0):
        status = "failed"
    else:
        status = "incomplete"
    check = {"command": list(command), "status": status, "exitCode": code, "stdoutTail": stdout[-TAIL_CHARACTERS:]}
    line = _failed_line(stdout)
    reason = line if line is not None else result.get("reason")
    if isinstance(reason, str):
        check["reason"] = reason[:REASON_CHARACTERS]
    row = {"base": head, "head": head, "status": status, "returncode": code, "worker_result": result}
    return check, row


def run(state: Path, wid: str, operation_id: str, *, worker=None) -> dict:
    """Run the plan once at the saved scope's HEAD, store the record and return the counts.

    operation_id is not recorded: the bridge operation result has no operation field.
    """
    subject = scope.approval_subject(state, wid)
    subject_digest = canonical.digest(canonical.json_bytes(subject))
    if any(entry["kind"] == decisions.SCOPE_APPROVAL and entry["subjectDigest"] == subject_digest
           for entry in decisions.read(state)):
        raise workspace.WorkspaceError("conflict", "The scope is approved; its dry run is final")
    copy, head = Path(subject["copy"]), subject["revision"]
    config = validate_config(canonical.decode_json(gitio.read_file(copy, head, workspace.CONFIG)))
    worker_docker.runner_ready(config)
    if worker is None:
        worker = worker_docker.DockerWorker(worker_profile(config))
    audit = scope._load(scope._scope_path(state, wid), copy, head, config["worker_checks"])

    started = evidence.now()
    commands = list(dict.fromkeys(audit.commands))
    results = {command: worker.run(copy, head, list(command), timeout_seconds=TIMEOUT_SECONDS) for command in commands}
    rows = {}
    checks = []
    for command in commands:
        check, rows[command] = _check(head, command, results[command])
        checks.append(check)
    obligations = [
        {"id": item.id, "checks": [{"command": list(command), "predicted": _native_result(
            rows.get(command), base=head, head=head,
            witness=item.witness if item.witness and item.witness.command == command else None,
        )} for command in item.checks]}
        for item in audit.obligations
    ]

    try:
        current = scope.approval_subject(state, wid)
    except workspace.WorkspaceError:
        current = None
    if current != subject:
        raise workspace.WorkspaceError("invalid_request", "The scope changed during the dry run; run it again")
    record = {
        "version": 1, "workspaceId": wid, "subjectDigest": subject_digest, "revision": head,
        "imageId": subject["imageId"], "scopeDigest": subject["scopeDigest"], "startedAt": started,
        "finishedAt": evidence.now(), "checks": checks, "obligations": obligations,
    }
    scope.store_dry_run(state, wid, record)
    statuses = [check["status"] for check in checks]
    return {"workspaceId": wid, "subjectDigest": subject_digest, "passed": statuses.count("passed"),
            "failed": statuses.count("failed"), "incomplete": statuses.count("incomplete")}
