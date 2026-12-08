"""The witness dry run: each plan command runs once at the saved scope's HEAD, and each obligation's verdict is predicted.

The record is stored under the Gate A subject digest. An edit moves the subject on, so the record is no longer
read for it, and approval needs a new run.
"""

import time
from pathlib import Path

from . import canonical, decision_store, decisions, evidence, gitio, scope, worker_docker, workspace
from .audit_scope import native_result
from .autonomy_config import validate_config
from .autonomy_policy import worker_profile

TIMEOUT_SECONDS = 600
TOTAL_SECONDS = 3600  # commands not started by then are recorded as incomplete
TAIL_UNITS = 4096  # the contract's stdoutTail bound, in UTF-16 code units
LIMIT_REASON = "Dry run time limit reached"
CHANGED = "The scope changed during the dry run; run it again"


def _tail(text: str) -> str:
    """The last TAIL_UNITS UTF-16 code units of text."""
    kept, size = [], 0
    for char in reversed(text):
        size += 2 if ord(char) > 0xFFFF else 1
        if size > TAIL_UNITS:
            break
        kept.append(char)
    return "".join(reversed(kept))


def _approved(state: Path, subject_digest: str) -> bool:
    return any(entry["kind"] == decisions.SCOPE_APPROVAL and entry["subjectDigest"] == subject_digest
               for entry in decisions.read(state))


def dry_run_subject(state: Path, wid: str) -> tuple[dict, str]:
    """The Gate A subject and its digest, which a dry run binds. An approved subject is refused: its dry run is final."""
    subject = scope.approval_subject(state, wid)
    subject_digest = canonical.digest(canonical.json_bytes(subject))
    if _approved(state, subject_digest):
        raise workspace.WorkspaceError("conflict", "Scope is already approved; its dry run is final")
    return subject, subject_digest


def _check(head: str, command: tuple[str, ...], result: dict, witnesses: list) -> tuple[dict, dict]:
    """The check record, and the native row the audit's verdict rule reads for the same run.

    reason is the witness line that the prediction matched, so a passing or unmatched check has none.
    """
    code = result.get("returncode")
    code = code if type(code) is int else None
    stdout = result["stdout"] if isinstance(result.get("stdout"), str) else ""
    if result.get("status") == "succeeded" and code == 0 and result.get("revision") == head and result.get("tools"):
        status = "passed"
    elif result.get("status") == "failed" and result.get("revision") == head and code not in (None, 0):
        status = "failed"
    else:
        status = "incomplete"
    check = {"command": list(command), "status": status, "exitCode": code, "stdoutTail": _tail(stdout)}
    row = {"base": head, "head": head, "status": status, "returncode": code, "worker_result": result}
    matched = [witness for witness in witnesses if witness.command == command
               and native_result(row, base=head, head=head, witness=witness)[0] == "violation"]
    if matched:
        check["reason"] = matched[0].stdout_line
    return check, row


def run(state: Path, wid: str, operation_id: str, *, subject_digest: str | None = None, worker=None) -> dict:
    """Run the plan once at the saved scope's HEAD, store the record and return the counts.

    subject_digest is the subject the bridge bound when the operation started; a different subject is refused.
    operation_id is not recorded: the bridge operation result has no operation field.
    """
    subject, digest = dry_run_subject(state, wid)
    if subject_digest is not None and digest != subject_digest:
        raise workspace.WorkspaceError("invalid_request", CHANGED)
    copy, head = Path(subject["copy"]), subject["revision"]
    config = validate_config(canonical.decode_json(gitio.read_file(copy, head, workspace.CONFIG)))
    worker_docker.runner_ready(config)
    if worker is None:
        worker = worker_docker.DockerWorker(worker_profile(config))
    audit = scope.load(scope.scope_path(state, wid), copy, head, config["worker_checks"])

    started = evidence.now()
    deadline = time.monotonic() + TOTAL_SECONDS
    witnesses = [item.witness for item in audit.obligations if item.witness is not None]
    checks, rows = [], {}
    for command in dict.fromkeys(audit.commands):
        if time.monotonic() >= deadline:
            checks.append({"command": list(command), "status": "incomplete", "exitCode": None,
                           "stdoutTail": "", "reason": LIMIT_REASON})
            continue
        result = worker.run(copy, head, list(command), timeout_seconds=TIMEOUT_SECONDS)
        check, rows[command] = _check(head, command, result, witnesses)
        checks.append(check)
    obligations = [
        {"id": item.id, "checks": [{"command": list(command), "predicted": native_result(
            rows.get(command), base=head, head=head,
            witness=item.witness if item.witness and item.witness.command == command else None,
        )[0]} for command in item.checks]}
        for item in audit.obligations
    ]

    try:
        current = scope.approval_subject(state, wid)
    except workspace.WorkspaceError:
        current = None
    if current != subject:
        raise workspace.WorkspaceError("invalid_request", CHANGED)
    record = {
        "version": 1, "workspaceId": wid, "subjectDigest": digest, "revision": head,
        "imageId": subject["imageId"], "scopeDigest": subject["scopeDigest"], "startedAt": started,
        "finishedAt": evidence.now(), "checks": checks, "obligations": obligations,
    }
    with decision_store.locked(state):  # an approval that lands during the run must not be followed by a record
        if _approved(state, digest):
            raise workspace.WorkspaceError("conflict", "The scope was approved while the dry run ran")
        scope.store_dry_run(state, wid, record)
    statuses = [check["status"] for check in checks]
    return {"workspaceId": wid, "subjectDigest": digest, "passed": statuses.count("passed"),
            "failed": statuses.count("failed"), "incomplete": statuses.count("incomplete")}
