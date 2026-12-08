"""Evidence bundles: export writes one campaign's, cohort's or run's files to a new directory, and verify checks it.

export reads STATE: the journal's complete lines, then for a campaign or cohort the approval files, the campaign or
cohort records and each member's audit files, or for a run its manifest, artifacts and receipt, then a canonical
manifest.json. verify reads only that directory and runs the checks of the M8 and M10 amendments in
docs/specifications/duke-bridge-v2.md. It never writes, so it needs no STATE.
"""

import os
import re
import shutil
import stat
from pathlib import Path

from . import audit_run, decision, decisions, evidence, gitio, scope, workspace
from .canonical import decode_json, digest, json_bytes
from .cohort import audit_id as cohort_audit_id

KINDS = ("campaign", "cohort", "run")
_CAMPAIGN_ID = re.compile(r"[a-f0-9]{64}")
_COHORT_ID = re.compile(r"[a-f0-9]{32}")
_IDS = {"campaign": _CAMPAIGN_ID, "cohort": _COHORT_ID, "run": evidence.RUN_ID}
_RUN_BYTES = 32 * 1024 * 1024  # the most a run's files may total, as the bridge's run export allowed
_SHA256 = re.compile(r"[a-f0-9]{64}")
_SLOT = re.compile(r"control|[a-f0-9]{8,64}")
_RECEIPT = re.compile(r"audits/([a-f0-9]{32})/receipt\.json")
_COMPOSITION = re.compile(r"audits/([a-f0-9]{32})/composition\.json")
_CONTENT = re.compile(r"(?:cohorts/[^/]+/files|audits/[^/]+/reviewed)/([a-f0-9]{64})")
_AUDIT_FILES = ("composition.json", "audit-scope.json", "report.json", "cost.json")
_NOT_CHECKED = "Not checked: the journal did not verify."


def export(state: Path, kind: str, id: str, out: Path) -> dict:
    """Write the bundle of one campaign or cohort into out, a new absolute directory, and return its manifest summary."""
    out = Path(out)
    if not out.is_absolute():
        raise workspace.WorkspaceError("invalid_request", "out must be an absolute path")
    if os.path.lexists(out):
        raise workspace.WorkspaceError("invalid_request", "out already exists")
    if not out.parent.is_dir():
        raise workspace.WorkspaceError("invalid_request", "The parent of out must be an existing directory")
    state = Path(state).expanduser().resolve()
    if any(_overlaps(out.parent.resolve() / out.name, path) for path in _reserved(state)):
        raise workspace.WorkspaceError("invalid_request", "out must not be inside or contain Mentat state, its copies, "
                                                          "a workspace copy or a cohort folder")
    entries = decisions.read(state)
    if kind == "campaign":
        files, approvals = _campaign(state, entries, id)
    elif kind == "cohort":
        files, approvals = _cohort(state, entries, id)
    elif kind == "run":
        files, approvals = _run_files(state, id), []
    else:
        raise workspace.WorkspaceError("invalid_request", "kind must be campaign, cohort or run")
    for entry in approvals:
        files.update(_approval(state, entry))
    files["decisions/journal.jsonl"] = _journal(state)
    rows = [{"path": name, "sha256": digest(data), "bytes": len(data)} for name, data in sorted(files.items())]
    # Imported here: service will call export, so a module-level import would be circular.
    from . import service

    manifest = json_bytes({"version": 1, "kind": kind, "id": id, "exportedAt": evidence.now(),
                           "mentat": service.identity(), "files": rows})
    out.mkdir(mode=0o700)  # fails if another export has made out since the check above
    try:
        for name, data in {**files, "manifest.json": manifest}.items():
            evidence.write_record(out / name, data)
    except BaseException:
        shutil.rmtree(out, ignore_errors=True)
        raise
    return {"path": str(out), "kind": kind, "id": id, "manifestDigest": digest(manifest), "files": len(rows)}


def verify(path: Path) -> dict:
    """Run the amendment's checks on the bundle at path. It reads the bundle only and creates nothing."""
    root = Path(path)
    if not root.is_absolute():
        raise workspace.WorkspaceError("invalid_request", "path must be absolute")
    if not (root / "manifest.json").is_file():
        raise workspace.WorkspaceError("invalid_request", "The path has no evidence bundle manifest")
    try:
        manifest = decode_json((root / "manifest.json").read_bytes(), limit=None)
    except ValueError as exc:
        raise workspace.WorkspaceError("invalid_request", "The bundle manifest is not valid") from exc
    if (not isinstance(manifest, dict) or manifest.get("version") != 1 or manifest.get("kind") not in KINDS
            or not isinstance(manifest.get("files"), list)):
        raise workspace.WorkspaceError("invalid_request", "The bundle manifest is not valid")
    kind, cid, rows = manifest["kind"], manifest.get("id"), manifest["files"]
    # The ID names a directory below, so it is checked before any path is built from it.
    if not isinstance(cid, str) or _IDS[kind].fullmatch(cid) is None:
        raise workspace.WorkspaceError("invalid_request", "The bundle manifest is not valid")
    data, found = _tree(root)
    checks = [_run("files", _files, rows, data, found)]
    try:
        entries = decisions.read(root)
        checks.append({"name": "journal", "status": "pass", "detail": f"{len(entries)} entries verify"})
    except (ValueError, OSError) as exc:  # OSError: the journal is unreadable, which the files check reports too
        entries = None
        checks.append({"name": "journal", "status": "violation", "detail": str(exc)})
    if kind == "run":
        checks += [
            _run("run", _saved_run, root, cid),
            _run("approved_contract", _approved_contract, data, entries, cid),
            _run("decisions", _run_decisions, data, entries, cid),
        ]
    else:
        checks += [
            _run("approved_scope", _approved_scope, data, entries, kind, cid),
            _run("gate_b", _gate_b, data, entries),
            _run("inputs", _inputs, data, kind, cid),
            _deviations(data, kind, cid),
        ]
    status = "pass" if all(check["status"] == "pass" for check in checks[:5]) else "violation"
    counts = {"audits": sum(1 for name in data if _RECEIPT.fullmatch(name)),
              "entries": 0 if entries is None else len(entries), "files": len(rows)}
    return {"status": status, "kind": kind, "id": cid, "checks": checks, "counts": counts}


# export

def _overlaps(a: Path, b: Path) -> bool:
    return a.is_relative_to(b) or b.is_relative_to(a)


def _reserved(state: Path) -> list[Path]:
    """What an export's out must not overlap: STATE, its copies, every workspace copy and every cohort's source folder."""
    copies = [record["copy"] for record in workspace.list(state)]
    folders = [evidence.read_json(path)["folder"] for path in (state / "cohorts").glob("*/cohort.json")]
    return [state, workspace.copies_root(state), *(Path(item).resolve() for item in [*copies, *folders])]


def _include(files: dict[str, bytes], name: str, path: Path) -> None:
    """Add a file that exists. A missing file is left out, which is not a failure."""
    if path.is_file():
        files[name] = path.read_bytes()


def _journal(state: Path) -> bytes:
    """The journal's complete lines. A line still being written has no newline yet."""
    raw = (decisions.directory(state) / decisions.JOURNAL).read_bytes()
    return raw[: raw.rfind(b"\n") + 1]


def _approval(state: Path, entry: dict) -> dict[str, bytes]:
    """The saved form, and the FAS and config at the approved revision, under approvals/<subjectDigest>/."""
    subject, prefix = entry["subject"], f"approvals/{entry['subjectDigest']}/"
    form = scope.saved_form(state, subject["workspaceId"], entry["subjectDigest"])
    if form is None:
        raise workspace.WorkspaceError("invalid_request", "The approval has no saved form")
    copy, revision = Path(subject["copy"]), subject["revision"]
    return {prefix + "form.json": json_bytes(form),
            prefix + "fas.json": gitio.read_file(copy, revision, scope.FAS_PATH),
            prefix + "workspace.json": gitio.read_file(copy, revision, workspace.CONFIG)}


def _run_files(state: Path, run_id: str) -> dict[str, bytes]:
    """A run's manifest and artifacts under runs/<id>/, and its receipt. Each file is read through an O_NOFOLLOW
    descriptor and checked against its digest, as the bridge's run export read them."""
    if not isinstance(run_id, str) or evidence.RUN_ID.fullmatch(run_id) is None:
        raise workspace.WorkspaceError("invalid_request", "runId must be 32 lowercase hexadecimal characters")
    if not (state / "runs" / run_id).is_dir():
        raise workspace.WorkspaceError("not_found", "Run not found")
    try:
        bundle, record, manifest = decision.saved_run_snapshot(state, run_id)
    except OSError as exc:
        raise workspace.WorkspaceError("invalid_request", "Run failed its integrity check") from exc
    except ValueError as exc:
        raise workspace.WorkspaceError("invalid_request", str(exc)) from exc
    if record.get("kind") != "project-verification":
        raise workspace.WorkspaceError("invalid_request", "Only a project verification run can be exported")
    files, remaining = {}, _RUN_BYTES
    directory = os.open(bundle, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for name, expected in {"manifest.json": manifest, **record["artifacts"]}.items():
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
            with os.fdopen(fd, "rb") as stream:
                if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
                    raise workspace.WorkspaceError("invalid_request", "Export contains a non-regular file")
                data = stream.read(remaining + 1)
            if len(data) > remaining:
                raise workspace.WorkspaceError("invalid_request", "Evidence export exceeds size limit")
            if digest(data) != expected:
                raise workspace.WorkspaceError("invalid_request", "Evidence changed during export")
            remaining -= len(data)
            files[f"runs/{run_id}/{name}"] = data
    finally:
        os.close(directory)
    files[f"receipts/{run_id}"] = manifest.encode()  # the receipt is the manifest digest, which was just checked
    return files


def _campaign(state: Path, entries: list[dict], cid: str) -> tuple[dict[str, bytes], list[dict]]:
    if not isinstance(cid, str) or _CAMPAIGN_ID.fullmatch(cid) is None:
        raise workspace.WorkspaceError("invalid_request", "campaignId must be 64 lowercase hexadecimal characters")
    approval = next((entry for entry in entries if entry["kind"] == decisions.SCOPE_APPROVAL
                     and entry["subjectDigest"] == cid), None)
    if approval is None:
        raise workspace.WorkspaceError("not_found", "Campaign not found")
    record = state / "campaigns" / cid / "campaign.json"
    if not record.is_file():
        raise workspace.WorkspaceError("invalid_request", "The campaign has no audits yet")
    files = {f"campaigns/{cid}/campaign.json": record.read_bytes()}
    for member in audit_run.members(state, evidence.read_json(record)["workspaceId"], cid):
        files.update(_audit(state, member["auditId"], full=True))
    return files, [approval]


def _cohort(state: Path, entries: list[dict], cid: str) -> tuple[dict[str, bytes], list[dict]]:
    if not isinstance(cid, str) or _COHORT_ID.fullmatch(cid) is None:
        raise workspace.WorkspaceError("invalid_request", "cohortId must be 32 lowercase hexadecimal characters")
    root = state / "cohorts" / cid
    if not (root / "cohort.json").is_file():
        raise workspace.WorkspaceError("not_found", "Cohort not found")
    cohort = evidence.read_json(root / "cohort.json")
    request = cohort["approval"]["requestId"]
    approval = next((entry for entry in entries if entry["kind"] == decisions.SCOPE_APPROVAL
                     and entry["requestId"] == request), None)
    if approval is None:
        raise workspace.WorkspaceError("internal", "The cohort's approval is not in the journal")
    applied = cohort["applied"]
    files = {f"cohorts/{cid}/cohort.json": (root / "cohort.json").read_bytes()}
    for case in cohort["cases"]:
        _include(files, f"cohorts/{cid}/cases/{case['slot']}/scope.json", root / "cases" / case["slot"] / "scope.json")
        aid = cohort_audit_id(cid, case["slot"])
        if (state / "audits" / aid / "receipt.json").is_file():
            files.update(_audit(state, aid, full=True))
    for item in [applied["config"], *applied["files"]]:
        _include(files, f"cohorts/{cid}/files/{item['sha256']}", root / "files" / item["sha256"])
    if applied["fas"]["fromAudit"] is not None:  # provenance: its receipt and reviewed/ only
        files.update(_audit(state, applied["fas"]["fromAudit"], full=False))
    return files, [approval]


def _audit(state: Path, aid: str, *, full: bool) -> dict[str, bytes]:
    """One audit's files. A provenance member (full False) contributes its receipt and reviewed/ only."""
    base, prefix = state / "audits" / aid, f"audits/{aid}/"
    receipt = evidence.read_json(base / "receipt.json")
    files = {prefix + "receipt.json": (base / "receipt.json").read_bytes()}
    if full:
        _include(files, prefix + "owner-context.json", base / "owner-context.json")
        if "runDir" in receipt:
            for name in _AUDIT_FILES:
                _include(files, prefix + name, Path(receipt["runDir"]) / name)
    reviewed = base / "reviewed"
    if (reviewed / "manifest.json").is_file():
        files[prefix + "reviewed/manifest.json"] = (reviewed / "manifest.json").read_bytes()
        for item in evidence.read_json(reviewed / "manifest.json")["files"]:
            _include(files, f"{prefix}reviewed/{item['sha256']}", reviewed / item["sha256"])
    return files


# verify

def _run(name: str, check, *args) -> dict:
    """One check: pass with its detail, or violation with the reason. A malformed bundle fails its check, not verify."""
    try:
        return {"name": name, "status": "pass", "detail": check(*args)}
    except (ValueError, KeyError, TypeError, AttributeError, IndexError, OSError) as exc:
        detail = str(exc) if isinstance(exc, ValueError) else f"malformed bundle: {exc!r}"
        return {"name": name, "status": "violation", "detail": detail}


def _tree(root: Path) -> tuple[dict[str, bytes], list[str]]:
    """Every readable regular file except manifest.json, by relative path, and the problems found with the others:
    entries that are not regular files, and files that cannot be read. Symlinks are reported and never followed."""
    data, problems = {}, []
    for current, dirnames, filenames in os.walk(root):
        for name in [*dirnames, *filenames]:
            path = Path(current) / name
            relative = path.relative_to(root).as_posix()
            if path.is_symlink():
                problems.append(f"unexpected entry {relative}")
            elif path.is_file():
                try:
                    data[relative] = path.read_bytes()
                except OSError:
                    problems.append(f"unreadable {relative}")
            elif not path.is_dir():
                problems.append(f"unexpected entry {relative}")
    data.pop("manifest.json", None)
    return data, problems


def _saved_run(root: Path, cid: str) -> str:
    """The bundle's run is a project verification whose receipt, artifacts and record pass the saved-run checks."""
    _, record, _ = decision.saved_run_snapshot(root, cid)
    if record.get("kind") != "project-verification":
        raise ValueError("The run is not a project verification")
    return f"run {cid} passes its receipt, artifact and record checks"


def _approved_contract(data: dict[str, bytes], entries: list[dict] | None, cid: str) -> str:
    if entries is None:
        raise ValueError(_NOT_CHECKED)
    record = _load(data, f"runs/{cid}/manifest.json")
    scope_of = {key: record[key] for key in ("repo", "base", "contract_digest")}
    entry = next((item for item in entries if item["kind"] == decisions.APPROVAL
                  and item["subject"] == record["approval"]), None)
    if entry is None or {key: entry["subject"][key] for key in scope_of} != scope_of:
        raise ValueError("no contract approval entry matches the run's approval and scope")
    return f"contract approval {entry['requestId']} matches the run"


def _run_decisions(data: dict[str, bytes], entries: list[dict] | None, cid: str) -> str:
    if entries is None:
        raise ValueError(_NOT_CHECKED)
    record = _load(data, f"runs/{cid}/manifest.json")
    receipt = _bytes(data, f"receipts/{cid}").decode()
    counts, problems = {decisions.ACCEPTANCE: 0, decisions.REVIEW: 0}, []
    for entry in entries:
        subject = entry["subject"]
        if entry["kind"] not in counts or subject.get("runId") != cid:
            continue
        counts[entry["kind"]] += 1
        if subject["manifest"] != receipt or subject["approval"] != record["approval"]:
            problems.append(f"{entry['requestId']} names another manifest or approval")
    if problems:
        raise ValueError("; ".join(problems))
    return f"accepted {counts[decisions.ACCEPTANCE]}, reviews {counts[decisions.REVIEW]}"


def _bytes(data: dict[str, bytes], name: str) -> bytes:
    if name not in data:
        raise ValueError(f"missing {name}")
    return data[name]


def _load(data: dict[str, bytes], name: str):
    return decode_json(_bytes(data, name), limit=None)


def _approval_files(data: dict[str, bytes], subject_digest: str) -> tuple[dict, bytes, bytes]:
    """form.json, fas.json and workspace.json of one approval directory, as the bundle holds them."""
    if not isinstance(subject_digest, str) or _SHA256.fullmatch(subject_digest) is None:
        raise ValueError("an approval names a malformed subject digest")
    prefix = f"approvals/{subject_digest}/"
    return _load(data, prefix + "form.json"), _bytes(data, prefix + "fas.json"), _bytes(data, prefix + "workspace.json")


def _receipts(data: dict[str, bytes]) -> dict[str, dict]:
    return {match.group(1): decode_json(data[name], limit=None) for name in data if (match := _RECEIPT.fullmatch(name))}


def _reviewed_fas(data: dict[str, bytes], aid: str) -> str | None:
    """The sha256 of the FAS in an audit's reviewed/ manifest, or None when it carries none."""
    if audit_run.AUDIT_ID.fullmatch(aid) is None:
        raise ValueError("a provenance names a malformed auditId")
    manifest = _load(data, f"audits/{aid}/reviewed/manifest.json")
    return next((item["sha256"] for item in manifest["files"] if item["path"] == scope.FAS_PATH), None)


def _files(rows: list, data: dict[str, bytes], found: list[str]) -> str:
    problems = list(found)
    listed = {row["path"] for row in rows}
    for row in rows:
        content = data.get(row["path"])
        if content is None:
            problems.append(f"missing {row['path']}")
        elif digest(content) != row["sha256"] or len(content) != row["bytes"]:
            problems.append(f"changed {row['path']}")
    problems += [f"extra {name}" for name in sorted(set(data) - listed)]
    for name, content in data.items():
        match = _CONTENT.fullmatch(name)
        if match and digest(content) != match.group(1):
            problems.append(f"{name} does not hash to its name")
    if problems:
        raise ValueError("; ".join(problems))
    return f"{len(rows)} files match the manifest"


def _scope_entry(entries: list[dict], approval: dict) -> dict | None:
    """The scope.approval journal entry that an approval names, or None when it names none."""
    return next((item for item in entries if item["kind"] == decisions.SCOPE_APPROVAL
                 and item["requestId"] == approval["requestId"] and item["digest"] == approval["entryDigest"]
                 and item["subjectDigest"] == approval["subjectDigest"]), None)


def _approved_scope(data: dict[str, bytes], entries: list[dict] | None, kind: str, cid: str) -> str:
    if entries is None:
        raise ValueError(_NOT_CHECKED)
    problems, approvals = [], {}
    receipts = _receipts(data)
    record = _load(data, f"cohorts/{cid}/cohort.json") if kind == "cohort" else None
    for aid, receipt in receipts.items():
        entry = _scope_entry(entries, receipt["approval"])
        if entry is None:
            problems.append(f"{aid} names no scope approval entry")
        else:
            approvals.setdefault(receipt["approval"]["subjectDigest"], entry["subject"])
    if record is not None:
        entry = _scope_entry(entries, record["approval"])
        if entry is None:
            problems.append("cohort.json names no scope approval entry")
        else:
            approvals.setdefault(record["approval"]["subjectDigest"], entry["subject"])
    forms = {}
    for subject_digest, approved in approvals.items():
        form, fas, config = _approval_files(data, subject_digest)
        forms[subject_digest] = form["manifest"]
        if digest(json_bytes({**form["manifest"], "source_revision": approved["revision"]})) != approved["scopeDigest"]:
            problems.append(f"approval {subject_digest} has a scope that differs from its saved form")
        if digest(fas) != approved["fasDigest"]:
            problems.append(f"approval {subject_digest} has a FAS that differs from its subject")
        if digest(config) != approved["workspaceDigest"]:
            problems.append(f"approval {subject_digest} has a config that differs from its subject")
        if decode_json(config, limit=None)["runner"]["image"] != approved["imageId"]:
            problems.append(f"approval {subject_digest} has an image that differs from its config")
    for aid, receipt in receipts.items():
        subject_digest = receipt["approval"]["subjectDigest"]
        if subject_digest not in approvals:
            continue
        subject = receipt["subject"]
        if receipt.get("cohortId") is None:  # a campaign member, which includes a cohort's provenance
            if digest(json_bytes(subject)) != subject_digest:
                problems.append(f"{aid} subject is not the approved subject")
        elif receipt["cohortId"] != cid:
            problems.append(f"{aid} names another cohort")
        else:
            approved = approvals[subject_digest]
            if (subject["workspaceDigest"] != approved["workspaceDigest"] or subject["imageId"] != approved["imageId"]
                    or receipt["workspaceId"] != approved["workspaceId"]):
                problems.append(f"{aid} case subject differs from the approved subject")
            if _SLOT.fullmatch(receipt["slot"]) is None:
                problems.append(f"{aid} names a malformed slot")
            else:
                case = _load(data, f"cohorts/{cid}/cases/{receipt['slot']}/scope.json")
                revision = case.pop("source_revision", None)
                if case != forms[subject_digest] or revision != subject["revision"]:
                    problems.append(f"{aid} case scope differs from the approved scope beyond source_revision")
    if record is not None:
        problems += _cohort_binding(data, record, cid, receipts, forms)
    if problems:
        raise ValueError("; ".join(problems))
    return f"{len(receipts)} receipts name their approval"


def _cohort_binding(data: dict[str, bytes], record: dict, cid: str, receipts: dict[str, dict],
                    forms: dict[str, dict]) -> list[str]:
    """cohort.json agrees with the approved obligations, each case's scope and each case receipt."""
    problems = []
    approved = forms.get(record["approval"]["subjectDigest"])
    if approved is not None and record["obligations"] != [item["id"] for item in approved["obligations"]]:
        problems.append("cohort.json obligations differ from the approved form")
    for case in record["cases"]:
        slot = case["slot"]
        raw = data.get(f"cohorts/{cid}/cases/{slot}/scope.json")
        if raw is None or digest(raw) != case["scopeDigest"]:
            problems.append(f"case {slot} scope differs from cohort.json")
        aid = cohort_audit_id(cid, slot)
        receipt = receipts.get(aid)
        if receipt is None:  # a case not yet run has no receipt
            continue
        if receipt["approval"] != record["approval"]:
            problems.append(f"{aid} approval differs from cohort.json")
        if receipt["subject"]["revision"] != case["revision"] or receipt["subject"]["scopeDigest"] != case["scopeDigest"]:
            problems.append(f"{aid} revision or scope differs from its case in cohort.json")
    return problems


def _gate_b(data: dict[str, bytes], entries: list[dict] | None) -> str:
    if entries is None:
        raise ValueError(_NOT_CHECKED)
    bundled = {}  # auditId -> (sha256 of composition.json, obligation IDs in it)
    for name in data:
        match = _COMPOSITION.fullmatch(name)
        if match:
            composition = decode_json(data[name], limit=None)
            bundled[match.group(1)] = (digest(data[name]), {item["id"] for item in composition["obligations"]})
    problems, rules, answers, outside = [], 0, 0, 0
    for entry in entries:
        subject = entry["subject"]
        if entry["kind"] == decisions.RULE_DECISION:
            if subject["auditId"] not in bundled:
                outside += 1
                continue
            rules += 1
            composition_digest, obligations = bundled[subject["auditId"]]
            if subject["compositionDigest"] != composition_digest or subject["obligationId"] not in obligations:
                problems.append(f"rule decision {entry['requestId']} does not match its composition")
        elif entry["kind"] == decisions.INTENT_ANSWER:
            if subject["auditId"] not in bundled:
                outside += 1
                continue
            answers += 1
            report = data.get(f"audits/{subject['auditId']}/report.json")
            if report is None or digest(report) != subject["reportDigest"]:
                problems.append(f"answer {entry['requestId']} does not match its report")
    if problems:
        raise ValueError("; ".join(problems))
    return f"{rules} rule decisions and {answers} answers checked; {outside} entries are for audits outside the bundle"


def _inputs(data: dict[str, bytes], kind: str, cid: str) -> str:
    problems = []
    cohort = _load(data, f"cohorts/{cid}/cohort.json") if kind == "cohort" else None
    provenance = None if cohort is None else cohort["applied"]["fas"]["fromAudit"]
    receipts = _receipts(data)
    for aid, receipt in receipts.items():
        _, fas, config = _approval_files(data, receipt["approval"]["subjectDigest"])
        if receipt["subject"]["imageId"] != decode_json(config, limit=None)["runner"]["image"]:
            problems.append(f"{aid} image differs from the approved image")
        raw = data.get(f"audits/{aid}/owner-context.json")
        if raw is None:  # the provenance member has only its receipt and reviewed/ in the bundle
            if aid != provenance:
                problems.append(f"{aid} has no owner context")
        elif digest(raw) != receipt["ownerContextDigest"]:
            problems.append(f"{aid} owner context does not match its receipt")
        else:
            problems += _used_files(data, kind, cid, aid, receipt, decode_json(raw, limit=None), cohort, digest(fas))
        if f"audits/{aid}/composition.json" in data:
            problems += _scope_inputs(data, aid, receipt)
    if problems:
        raise ValueError("; ".join(problems))
    return f"{len(receipts)} receipts match their owner contexts, files and images"


def _scope_inputs(data: dict[str, bytes], aid: str, receipt: dict) -> list[str]:
    """For a bundled audit, the scope it ran, its composition and its receipt name the same digest."""
    composition = decode_json(data[f"audits/{aid}/composition.json"], limit=None)
    scope_raw = data.get(f"audits/{aid}/audit-scope.json")
    if (scope_raw is None or digest(scope_raw) != composition["scope_digest"]
            or composition["scope_digest"] != receipt["subject"]["scopeDigest"]):
        return [f"{aid} scope differs from its composition or receipt"]
    return []


def _used_files(data: dict[str, bytes], kind: str, cid: str, aid: str, receipt: dict, context: dict,
                cohort: dict | None, approved_fas: str) -> list[str]:
    """The files a run was given must be in the bundle, and the FAS it used must be the one its provenance names."""
    if receipt.get("cohortId") is not None:
        if cohort is None:  # a cohort audit inside a campaign bundle, which export never writes
            return [f"{aid} is a cohort audit in a campaign bundle"]
        applied = context["applied"]
        shas = [applied["config"], *(item["sha256"] for item in applied["files"])]
        fas_sha = next((item["sha256"] for item in applied["files"] if item["path"] == scope.FAS_PATH), None)
        from_audit = cohort["applied"]["fas"]["fromAudit"]
        expected = approved_fas if from_audit is None else _reviewed_fas(data, from_audit)
        base = f"cohorts/{cid}/files/"
        problems = [] if fas_sha == expected == receipt["subject"]["fasDigest"] else [f"{aid} used a FAS that differs from its cohort"]
        if applied != {"config": cohort["applied"]["config"]["sha256"], "files": cohort["applied"]["files"]}:
            problems.append(f"{aid} applied files differ from cohort.json")
    else:
        if context["carried"] is None:
            return []
        from_audit = context["carried"]["fromAudit"]
        shas = [item["sha256"] for item in context["carried"]["files"]]
        fas_sha = next((item["sha256"] for item in context["carried"]["files"] if item["path"] == scope.FAS_PATH), None)
        base = f"audits/{from_audit}/reviewed/"
        problems = [] if fas_sha == _reviewed_fas(data, from_audit) else [f"{aid} used a FAS that its provenance does not name"]
    problems += [f"{aid} is missing {base}{sha}" for sha in shas if f"{base}{sha}" not in data]
    return problems


def _deviations(data: dict[str, bytes], kind: str, cid: str) -> dict:
    """Informational: it always passes, and lists what a cohort replaced."""
    if kind == "campaign":
        return {"name": "deviations", "status": "pass", "detail": "No deviations."}
    try:
        cases = _load(data, f"cohorts/{cid}/cohort.json")["cases"]
        detail = f"source_revision_replaced for each of {len(cases)} cases, the control included"
    except (ValueError, KeyError, TypeError):
        detail = "The cohort record could not be read"
    return {"name": "deviations", "status": "pass", "detail": detail}
