"""Operator-pinned source groups and native evidence for a scoped local Audit."""

import os
import re
import stat
import tempfile
import unicodedata
import uuid
from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from . import canonical, gitio
from .autonomy_spec_scope import digest as specification_digest
from .project import safe_relative_path

_LIMIT = 65_536
_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,79}")
_SHA = re.compile(r"(?:[a-f0-9]{40}|[a-f0-9]{64})")
_MUTABLE_AUDIT_FILES = frozenset({".mentat/fas.json", ".mentat/workspace.json"})
_REGISTRATION_KEYS = frozenset({"audit_scope_digest", "audit_plan_digest", "audit_selection"})


@dataclass(frozen=True)
class Component:
    id: str
    paths: tuple[str, ...]


@dataclass(frozen=True)
class Witness:
    command: tuple[str, ...]
    exit_code: int
    stdout_line: str


@dataclass(frozen=True)
class Obligation:
    id: str
    requirement_id: str
    statement: str
    source: str
    components: tuple[str, ...]
    dependencies: tuple[str, ...]
    assumptions: tuple[str, ...]
    checks: tuple[tuple[str, ...], ...]
    witness: Witness | None


@dataclass(frozen=True)
class AuditScope:
    source: str
    components: tuple[Component, ...]
    obligations: tuple[Obligation, ...]
    commands: tuple[tuple[str, ...], ...]
    document: bytes
    digest: str
    plan_digest: str
    notes_path: str | None = None

    @property
    def paths(self) -> tuple[str, ...]:
        return tuple(path for batch in self.batches for path in batch)

    @property
    def batches(self) -> tuple[tuple[str, ...], ...]:
        return tuple(component.paths for component in self.components)


def _object(value: Any, keys: set[str], *, optional: frozenset[str] = frozenset()) -> dict:
    if not isinstance(value, dict) or not keys <= value.keys() or value.keys() - keys - optional:
        raise ValueError(f"expected Audit scope fields: {', '.join(sorted(keys))}")
    return value


def _rows(value: Any, name: str) -> list:
    if not isinstance(value, list) or not value:
        raise ValueError(f"{name} must be a nonempty list")
    return value


def _label(value: Any) -> str:
    if not isinstance(value, str) or not _ID.fullmatch(value):
        raise ValueError("invalid Audit scope identifier")
    return value


def _strings(value: Any, name: str, *, empty: bool = False) -> tuple[str, ...]:
    if not isinstance(value, list) or (not value and not empty):
        raise ValueError(f"{name} must be a list of strings")
    if any(not isinstance(item, str) or not item.strip() or "\0" in item for item in value):
        raise ValueError(f"invalid string in {name}")
    return tuple(value)


def _unique(values: tuple, name: str) -> tuple:
    if len(set(values)) != len(values):
        raise ValueError(f"duplicate entry in {name}")
    return values


def _witness(value: Any, checks: tuple[tuple[str, ...], ...]) -> Witness:
    item = _object(value, {"command", "exit_code", "stdout_line"})
    command = _strings(item["command"], "witness command")
    code = item["exit_code"]
    line = item["stdout_line"]
    if (command not in checks or type(code) is not int or not 1 <= code <= 125
            or not isinstance(line, str) or not line.strip() or len(line) > 1024
            or line.splitlines() != [line] or "\0" in line):
        raise ValueError("invalid registered native witness")
    return Witness(command, code, line)


def _path_key(path: str) -> str:
    return unicodedata.normalize("NFC", path).casefold()


def load_scope(
    path: Path, *, source: str, paths: Iterable[str], commands: Sequence[Sequence[str]],
) -> AuditScope:
    """Validate a small operator-provided manifest against the captured inputs."""
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("Audit scope manifest must be a regular file")
        raw = _object(canonical.decode_json(stream.read(_LIMIT + 1), limit=_LIMIT),
                      {"version", "source_revision", "components", "obligations"},
                      optional=frozenset({"notes_path"}))
    if type(raw["version"]) is not int or raw["version"] != 1:
        raise ValueError("unsupported Audit scope version")
    if not _SHA.fullmatch(source) or raw["source_revision"] != source:
        raise ValueError("Audit scope source revision does not match the checkout")
    tracked = set(paths)
    declared_paths: set[str] = set()
    components: dict[str, Component] = {}
    for row in _rows(raw["components"], "components"):
        component = _object(row, {"id", "paths"})
        name = _label(component["id"])
        files = _unique(_strings(component["paths"], "component paths"), "component paths")
        if name in components or declared_paths.intersection(files):
            raise ValueError("duplicate Audit component or component path")
        for file in files:
            if safe_relative_path(file) != file or file not in tracked:
                raise ValueError(f"Audit component path is not a tracked regular file: {file}")
        declared_paths.update(files)
        components[name] = Component(name, files)

    plan = tuple(tuple(command) for command in commands)
    obligations: dict[str, Obligation] = {}
    registered_ids: set[str] = set()
    for row in _rows(raw["obligations"], "obligations"):
        entry = _object(row, {"id", "requirement_id", "statement", "source", "components", "depends_on", "assumptions", "checks"},
                        optional=frozenset({"witness"}))
        name = _label(entry["id"])
        rid, statement = entry["requirement_id"], entry["statement"]
        if not isinstance(rid, str) or str(uuid.UUID(rid)) != rid or rid in registered_ids:
            raise ValueError("obligations need distinct canonical requirement UUIDs")
        if not isinstance(statement, str) or not statement.strip() or "\0" in statement:
            raise ValueError("obligation needs the approved requirement statement")
        spec_path = entry["source"]
        if not isinstance(spec_path, str) or spec_path not in declared_paths:
            raise ValueError("obligation source must be a declared component path")
        if _path_key(spec_path) in _MUTABLE_AUDIT_FILES:
            raise ValueError("obligation source must be separate from mutable Audit state")
        owners = _unique(_strings(entry["components"], "obligation components"), "obligation components")
        dependencies = _unique(_strings(entry["depends_on"], "depends_on", empty=True), "depends_on")
        if name in obligations or set(owners) - components.keys() or set(dependencies) - obligations.keys():
            raise ValueError("duplicate obligation or unknown component or preceding dependency")
        if len(owners) > 1:
            covered = {
                owner for dep in dependencies for owner in obligations[dep].components
                if len(obligations[dep].components) == 1
            }
            if set(owners) - covered:
                raise ValueError("a boundary obligation needs a preceding obligation for each component")
        checks = _unique(tuple(_strings(item, "check argument vector")
                               for item in _rows(entry["checks"], "obligation checks")), "obligation checks")
        if set(checks) - set(plan):
            raise ValueError("obligation check is outside the configured check plan")
        assumptions = _strings(entry["assumptions"], "assumptions", empty=True)
        witness = _witness(entry["witness"], checks) if "witness" in entry else None
        obligations[name] = Obligation(name, rid, statement, spec_path, owners, dependencies, assumptions, checks, witness)
        registered_ids.add(rid)

    notes_path = raw.get("notes_path")
    if "notes_path" in raw:
        if (not isinstance(notes_path, str) or safe_relative_path(notes_path) != notes_path
                or not re.fullmatch(r"openspec/specs/[^/]+/spec\.md", notes_path)):
            raise ValueError("notes_path must be an OpenSpec capability spec.md")
        normalized = _path_key(notes_path)
        sources = {_path_key(item.source) for item in obligations.values()}
        if any(source == normalized or source.startswith(normalized + "/") or normalized.startswith(source + "/")
               for source in sources):
            raise ValueError("notes_path must be separate from every approved obligation source")

    document = canonical.json_bytes(raw)
    return AuditScope(source, tuple(components.values()), tuple(obligations.values()), plan, document,
                      canonical.digest(document), canonical.digest(canonical.json_bytes(plan)), notes_path)


def _check_rows(scope: AuditScope, records: list, base: str, head: str, session_id: str) -> tuple[str, dict]:
    for record in reversed(records):
        if (record.get("method") != "local-audit-configured-checks" or record.get("base") != base
                or record.get("head") != head or record.get("freshness") == "stale"):
            continue
        evidence_id = record.get("id")
        checks = record.get("checks")
        if not isinstance(evidence_id, str) or not isinstance(checks, list):
            continue
        if any(not isinstance(row, dict) or not isinstance(row.get("command"), list) for row in checks):
            continue
        commands = tuple(tuple(row["command"]) for row in checks)
        if commands != scope.commands or record.get("session_id", session_id) != session_id:
            continue
        return evidence_id, dict(zip(commands, checks, strict=True))
    return "", {}


def native_result(
    row: dict | None, *, base: str, head: str, witness: Witness | None,
) -> tuple[str, int | None, str | None]:
    """The check's status, then its exitCode (the worker's returncode) and failedLine (the witness line it printed)."""
    if not row or row.get("base") != base or row.get("head") != head:
        return "incomplete", None, None
    result = row.get("worker_result")
    if not isinstance(result, dict):
        return "incomplete", None, None
    code = result.get("returncode")
    stdout = result.get("stdout")
    lines = stdout.splitlines() if isinstance(stdout, str) else []
    exit_code = code if type(code) is int else None
    failed_line = witness.stdout_line if witness and witness.stdout_line in lines else None
    if result.get("revision") != head or not result.get("tools") or exit_code is None or row.get("returncode") != code:
        return "incomplete", exit_code, failed_line
    if row.get("status") == "passed" and result.get("status") == "succeeded" and code == 0:
        return "pass", exit_code, failed_line
    if (witness is not None and failed_line is not None and row.get("status") == "failed" and result.get("status") == "failed"
            and code == witness.exit_code):
        return "violation", exit_code, failed_line
    return "incomplete", exit_code, failed_line


def matches_selection(scope: AuditScope, start: dict, selection: str) -> bool:
    """Check session registration, including the historical unregistered baseline."""
    if selection == "baseline":
        return scope.notes_path is None and not _REGISTRATION_KEYS.intersection(start)
    if selection not in {"scoped", "whole-repo"}:
        raise ValueError("invalid Audit selection")
    return (start.get("audit_scope_digest") == scope.digest
            and start.get("audit_plan_digest") == scope.plan_digest
            and start.get("audit_selection", "scoped") == selection)


def composition_report(
    scope: AuditScope, *, snapshot: dict, base: str, session_id: str | None,
    repo: Path | None = None, require_pinned_scope: bool = True, registered_selection: str | None = None,
) -> dict:
    """Project exact-checkpoint native results from the durable Audit ledger."""
    events = snapshot.get("events", [])
    checkpoint = next((event["payload"] for event in reversed(events) if event["kind"] == "fas_reviewed"), {})
    head = checkpoint.get("head")
    session = snapshot.get("session", {})
    starts = [event["payload"] for event in events if event["kind"] == "session_started"]
    fenced = any(decision.get("head") == head and decision.get("decision") in {"revise", "defer"}
                 and decision.get("source_batch_id") for decision in snapshot.get("decisions", []))
    selection = registered_selection if registered_selection is not None else ("scoped" if require_pinned_scope else "baseline")
    pinned = len(starts) == 1 and matches_selection(scope, starts[0], selection)
    mapped: dict[str, set[str]] = {}
    grounded: dict[str, dict] = {}
    fixed_sources: set[str] = set()
    rows: dict = {}
    evidence_id = ""
    if (pinned and not fenced and session_id and session.get("id") == session_id and session.get("base") == base
            and isinstance(head, str) and _SHA.fullmatch(head) and session.get("status") != "invalidated"
            and len(set(checkpoint.get("decision_ids", []))) >= 2 and repo is not None):
        try:
            fas = canonical.decode_json(gitio.read_file(repo, head, ".mentat/fas.json"))
            approved = checkpoint.get("requirements", {})
            grounded = {
                item["id"]: item for item in fas["requirements"]
                if approved.get(item["id"]) == specification_digest(item)
            }
            mapped = {item["path"]: set(item["requirement_ids"]) for item in fas["surfaces"] if item["status"] == "mapped"}
            files = {item.source for item in scope.obligations}
            before = dict(gitio.read_files(repo, base, sorted(files)))
            after = dict(gitio.read_files(repo, head, sorted(files)))
            fixed_sources = {path for path in files if isinstance(before.get(path), bytes) and before[path] == after.get(path)}
        except (OSError, RuntimeError, ValueError, TypeError, KeyError):
            pass
        else:
            evidence_id, rows = _check_rows(scope, snapshot.get("evidence", []), base, head, session_id)

    components = {component.id: component.paths for component in scope.components}
    results: dict[str, str] = {}
    obligations = []
    for item in scope.obligations:
        gaps = []
        requirement = grounded.get(item.requirement_id, {})
        citations = requirement.get("citations")
        cites_source = isinstance(citations, list) and any(
            isinstance(citation, dict) and citation.get("path") == item.source for citation in citations
        )
        if (requirement.get("statement") != item.statement or requirement.get("origin") != "intended"
                or item.source not in fixed_sources
                or (item.source != requirement.get("spec_path") and not cites_source)):
            gaps.append({"unestablished_requirement": item.requirement_id})
        needed_paths = components[item.components[0]] if len(item.components) == 1 else (item.source,)
        missing_paths = sorted(path for path in needed_paths if item.requirement_id not in mapped.get(path, set()))
        if missing_paths:
            gaps.append({"unmapped_paths": missing_paths})
        missing_dependencies = [dep for dep in item.dependencies if results.get(dep) != "pass"]
        if missing_dependencies:
            gaps.append({"unestablished_dependencies": missing_dependencies})
        checks = []
        for command in item.checks:
            witness = item.witness if item.witness and item.witness.command == command else None
            status, exit_code, failed_line = (
                native_result(rows.get(command), base=base, head=head, witness=witness)
                if isinstance(head, str) else ("incomplete", None, None))
            checks.append({"command": command, "status": status, "exitCode": exit_code, "failedLine": failed_line})
        if any(check["status"] == "incomplete" for check in checks):
            gaps.append({"reason": "required native check evidence is absent, stale, or inconclusive"})
        # A fired witness outranks an unmapped path only; any other gap still blocks the verdict.
        fired = any(check["status"] == "violation" for check in checks)
        status = ("violation" if fired and all(set(gap) == {"unmapped_paths"} for gap in gaps)
                  else "incomplete" if gaps else canonical.status(checks))
        results[item.id] = status
        obligations.append({"id": item.id, "requirement_id": item.requirement_id, "source": item.source,
                            "components": item.components,
                            "depends_on": item.dependencies, "assumptions": item.assumptions, "checks": checks,
                            "evidence_id": evidence_id or None, "status": status, "gaps": gaps})
    return {"version": 1, "source_revision": scope.source, "snapshot_revision": base, "checkpoint": head,
            "session_id": session_id, "scope_digest": scope.digest, "check_plan_digest": scope.plan_digest,
            "selection": selection,
            "components": [{"id": item.id, "paths": item.paths} for item in scope.components],
            "obligations": obligations}


def write_composition(
    path: Path, scope: AuditScope, *, snapshot: dict, base: str, session_id: str | None,
    repo: Path | None = None, selection: str = "scoped",
) -> None:
    report = composition_report(scope, snapshot=snapshot, base=base, session_id=session_id, repo=repo,
                                registered_selection=selection)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temp = Path(stream.name)
        try:
            stream.write(canonical.json_bytes(report))
            stream.flush()
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)
