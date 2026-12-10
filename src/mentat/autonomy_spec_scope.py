"""Immutable, record-level authority for SCL review corrections."""

import hashlib
import itertools
import json
import re
import subprocess
import uuid
from bisect import bisect_right
from collections import Counter
from collections.abc import Callable
from pathlib import Path
from typing import Any

from . import gitio
from .project import safe_relative_path

AREAS = ("product", "functional", "nonfunctional", "architecture", "data-api", "acceptance")
FAS_PATH = ".mentat/fas.json"
MAX_ARTIFACT = 1_000_000
CITED_CONTENT_LIMIT = 240_000
CITED_KEYS = frozenset({"cited_content", "cited_records"})
CITED_RECORD_DEPTH = 64
# Read by the local report: intent questions arrive as findings, not as a schema field (see docs/decisions).
INTENT_QUESTION_INSTRUCTION = " Raise a question only the repository owner can answer about intended behaviour as a finding with severity 'intent_question', its summary the question and requirement_ids the related requirement IDs."


GENERATION_INSTRUCTIONS = f"In OpenSpec documents, write a JSON citation object for each cited file, for example {{\"path\":\"app.py\",\"revision\":\"<full task input SHA>\",\"source\":\"request routing\"}}; use its actual repository path and observed full immutable revision. Do not write task input revision plus a SHA in prose outside such an object. Cite the immutable task input revision and actual observed file blobs or content for observations. For requirement and claim observations and revision evidence, use a citation object {{path: actual repository path, revision: full immutable task input commit SHA, source: precise observed scope}}. For a mapped surface, write observations in the string field note; to cite a revision, use the exact phrase task input revision followed by the full SHA. When changing a surface note, replace a disputed assertion with a current-source observation grounded in the included file and cite exactly one task input revision, the actual input revision for that observation. Do not add a retrospective claim about an earlier proposal, observation, or review unless the actual historical evidence is supplied to later reviewers. Preserve the surface path, supported requirement links, unrelated records and unchanged citations. Preserve existing citations and provenance unless the record actually changes; never invent an observed revision or claim to have inspected external material. Continuity descriptors compare endpoints and do not establish semantic correspondence or review acceptance. A resulting proposal commit is created after generation, so never require a document to cite its own resulting commit hash. Work incrementally on the INCLUDED files in this batch. Preserve all existing records and IDs; map only facts supported by included files and keep omitted surfaces unexamined or gap. Leave newly created CAS/FAS paths unexamined or gap until observed in committed context; the controller adds missing inventory rows for new paths and for tracked paths the committed FAS omits. Do not defer the whole batch solely because files are omitted: the controller queues remaining batches. Write OpenSpec CAS documents under openspec/specs/*/spec.md and {FAS_PATH}. For small edits to an existing committed FAS, prefer operation patch_fas when the bounded patch fits; do not defer solely because a complete FAS response would not fit. A new FAS requires a full write; genuine capacity limits, unsafe changes, or missing evidence remain explicit gaps. Use patch_fas only at exactly {FAS_PATH}, with content a JSON string containing {{schema_version: 1, expected_sha256: fas_sha256, edits: [{{collection: requirements/claims/surfaces, key: UUID or exact surface path, expected_digest: null for insertion or patch_record_digest_index digest for update, record: complete replacement object}}]}}. Include only changed records, at most 128 edits; no deletions. The complete resulting FAS and all changes together must fit 300000 bytes. Use prior_revision_index for requirement and claim revision lineage (its digest differs from patch_record_digest_index). FAS JSON exact keys schema_version=1, requirements, claims, surfaces. Every requirement has persistent UUID id, area in {AREAS}, nonempty statement, origin observed/intended/inferred/uncertain, citations, spec_path set to exactly the plain OpenSpec document path openspec/specs/<name>/spec.md with no HTML comment or other text; that document must contain each requirement id verbatim in the block form <!-- mentat:requirement-id=<uuid>; area=<area> -->. Preserve existing IDs and lineage. For every changed existing requirement or claim, add revision {{version: previous version plus one (initial version 1), previous_digest: SHA-256 canonical digest of previous JSON record, reason: nonempty explanation, evidence: nonempty citations}}; do not remove prior IDs or weaken established intent. Every claim has UUID id, requirement_ids, statement, assumptions (a list of strings, [] when none), status (unattempted/unsupported/inconclusive only; the controller derives proof status), formal_meaning. Every surface has path, status mapped/gap/unsupported/unexamined and requirement_ids. A mapped surface lists at least one requirement_id, and every id it lists is the id of a requirement in this same FAS; otherwise leave the surface unexamined or gap. Account for all six areas, including unknown requirements explicitly. Do not change application code. Flag actual established defects separately; uncertainty is not a defect." + INTENT_QUESTION_INSTRUCTION


def surface_observation(surface: dict) -> str:
    """Keep distinct observation fields from forming a revision token together."""
    return " | ".join(value for key in ("note", "notes")
                      if isinstance(value := surface.get(key), str))


def ordinary_review(job: dict) -> bool:
    payload = job["payload"]
    return (payload.get("kind") == "review_spec" and not payload.get("source_cycle_id")
            and not isinstance(payload.get("repair"), dict))


def superseded_spec(repo: Path, job: dict, head: str, snapshot: dict, git) -> bool:
    """Require repair work to retain checkpoints and later ordinary work to retain repairs."""
    payload = job["payload"]
    if payload.get("source_cycle_id"):
        return False
    repair = isinstance(payload.get("repair"), dict)
    heads = [event["payload"].get("head") for event in snapshot["events"]
             if event["kind"] == "fas_reviewed" and (repair or event["payload"].get("repair_backed") is True)]
    if not repair:
        heads = heads[-1:]
    for checkpoint in heads:
        if not isinstance(checkpoint, str) or not checkpoint:
            raise ValueError("invalid specification review checkpoint")
        if git(repo, "merge-base", checkpoint, head) != checkpoint:
            return True
    return False


def digest(value: Any) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, allow_nan=False).encode()).hexdigest()


def _nesting_depth(value: Any) -> int:
    """Deepest container nesting, computed iteratively so hostile input cannot exhaust the stack."""
    deepest, pending = 0, [(value, 1)]
    while pending:
        node, depth = pending.pop()
        if isinstance(node, dict):
            children = node.values()
        elif isinstance(node, list):
            children = node
        else:
            continue
        deepest = max(deepest, depth)
        pending.extend((child, depth + 1) for child in children)
    return deepest


def cited_records(raw: bytes) -> dict:
    """Predecessor requirements and claims only; surfaces and indexes do not bear on provenance."""
    if len(raw) > MAX_ARTIFACT:
        raise ValueError("oversized cited FAS")
    value = json.loads(raw)
    if not isinstance(value, dict):
        raise ValueError("cited FAS is not an object")
    records = {key: value.get(key) for key in ("requirements", "claims")}
    if not all(isinstance(rows, list) and all(isinstance(row, dict) for row in rows) for rows in records.values()):
        raise ValueError("cited FAS lacks requirement or claim records")
    # Later json.dumps over the continuity list recurses; FAS records are shallow, so bound them here.
    if _nesting_depth(records) > CITED_RECORD_DEPTH:
        raise ValueError("cited FAS nests too deeply")
    return records


def attach_cited_content(repo: Path, continuity: list[dict], payload: dict, room: int) -> None:
    """Attach cited text or FAS records to changed review_spec and review_final_source entries; never raise for size.

    room is the context budget left before continuity metadata is charged. Entries
    that are over the cap, unreadable, or dropped for budget become unverified.
    """
    if payload.get("kind") not in {"review_spec", "review_final_source"}:
        return
    if payload["kind"] == "review_final_source" and isinstance(payload.get("source_batch"), dict):
        # The source batch is carried in the context but is charged to neither the caller's used nor reserved.
        room -= len(json.dumps(payload["source_batch"], ensure_ascii=True))
    for item in continuity:
        path = item["path"]
        if (item["status"] != "changed" or item.get("ancestor") is not True
                or not (path == FAS_PATH or path.startswith("openspec/specs/"))):
            continue
        safe_relative_path(path)
        try:
            raw = gitio.read_file(repo, item["cited_revision"], path)
            if path == FAS_PATH:
                if len(raw) > MAX_ARTIFACT:
                    item.update(status="unverified", reason=f"cited content exceeds {MAX_ARTIFACT}-byte limit")
                    continue
                key, value = "cited_records", cited_records(raw)
                size = len(json.dumps(value, ensure_ascii=True))
            else:
                key, value = "cited_content", raw.decode("utf-8")
                size = len(raw)
            if size > CITED_CONTENT_LIMIT:
                item.update(status="unverified", reason=f"cited content exceeds {CITED_CONTENT_LIMIT}-byte limit")
            else:
                item[key] = value
        except (OSError, ValueError, UnicodeError, RecursionError, subprocess.SubprocessError):
            item.update(status="unverified", reason="cited content unavailable")
    total = len(json.dumps(continuity, ensure_ascii=True))
    held = sorted(((len(json.dumps(item, ensure_ascii=True)), item) for item in continuity
                   if CITED_KEYS & item.keys()), key=lambda pair: pair[0], reverse=True)
    for size, item in held:
        if total + 64 <= room:
            break
        for key in CITED_KEYS:
            item.pop(key, None)
        item.update(status="unverified", reason="context budget exhausted")
        total += len(json.dumps(item, ensure_ascii=True)) - size


CITED_REFERENCE_LIMIT = 64
DOCUMENT_CITATION_LIMIT = 256  # per document
DOCUMENT_SCAN_LIMIT = 4_096  # objects with a path key tried per document
DOCUMENT_WINDOW = 4_096  # characters decoded per candidate object
DOCUMENT_PATH_LIMIT = 256  # keeps each continuity entry small
# A candidate is an object whose own body (up to the next brace) names both a path and a revision key.
DOCUMENT_OPENING = re.compile(r'\{(?=[^{}]*"path"\s*:)(?=[^{}]*"revision"\s*:)')
CONTEXT_JSON_LIMIT = 500_000  # the context JSON, not the whole prompt


def document_citations(text: str, gaps: list[str] | None = None, *, spans: list[tuple[int, int]] | None = None) -> list[dict]:
    """Citation objects in OpenSpec text: JSON objects with string path and revision, backticked or bare.

    Only objects whose body names both a path and a revision key are candidates, so other JSON examples and
    braces are skipped silently. A candidate that does not decode, or whose path is not a string, is recorded in
    gaps as malformed; a candidate with a revision that is not a string is recorded as not a citation. Exceeding
    a limit is recorded as well. http(s) paths are not citations and duplicate (path, revision) pairs collapse.
    Never raises.
    """
    gaps = [] if gaps is None else gaps
    decoder = json.JSONDecoder()
    starts = [match.start() for match in itertools.islice(DOCUMENT_OPENING.finditer(text), DOCUMENT_SCAN_LIMIT + 1)]
    if len(starts) > DOCUMENT_SCAN_LIMIT:
        del starts[DOCUMENT_SCAN_LIMIT:]
        gaps.append("document scan limit reached; later objects are not evaluated")
    found: dict[tuple[str, str], dict] = {}
    for start in starts:
        try:
            value, end = decoder.raw_decode(text[start:start + DOCUMENT_WINDOW])
        except (ValueError, RecursionError):
            value = None
        if not isinstance(value, dict) or not isinstance(value.get("path"), str):
            gaps.append("malformed document citation")
            continue
        if "revision" not in value:
            continue
        if not isinstance(value["revision"], str):
            gaps.append("not a citation: missing or non-string revision")
            continue
        path, revision = value["path"], value["revision"]
        if path.startswith(("http://", "https://")):
            continue
        if len(path) > DOCUMENT_PATH_LIMIT:
            gaps.append("malformed document citation")
            continue
        if spans is not None:
            spans.append((start, start + end))
        found.setdefault((path, revision), value)
        if len(found) == DOCUMENT_CITATION_LIMIT:
            gaps.append("document citation limit reached; later citations are not evaluated")
            break
    return list(found.values())


_PROSE_REVISION = re.compile(r"\btask\s+input\s+revision\s+`?[0-9a-fA-F]{40}(?![0-9A-Za-z_])`?")


def staged_citation_feedback(repo: Path, staged: list[str]) -> str | None:
    """Detect newly introduced prose revision references from staged regular Git blobs."""
    paths = {path for path in staged if path.startswith("openspec/specs/") and path.endswith("/spec.md")}
    if not paths:
        return None
    raw = gitio.run(repo, "diff", "--cached", "--raw", "-z", "--no-abbrev", "--no-renames",
                    "--no-ext-diff", "--no-textconv", "--", "openspec/specs", limit=1_000_000)
    parts = raw.split(b"\0")
    if parts[-1] != b"" or len(parts) % 2 != 1:
        raise ValueError("invalid staged Git diff")
    entries = {}
    selected = []
    for header, path_bytes in zip(parts[::2], parts[1::2], strict=False):
        path = path_bytes.decode("utf-8")
        if path not in paths:
            continue
        match = re.fullmatch(rb":([0-7]{6}) ([0-7]{6}) ([0-9a-f]{40,64}) ([0-9a-f]{40,64}) [A-Z]", header)
        if match is None:
            raise ValueError("invalid staged Git diff entry")
        old_mode, new_mode, old_oid, new_oid = match.groups()
        if new_mode not in (b"100644", b"100755"):
            continue
        selected.append(path)
        entries[path + "\0new"] = (int(new_mode, 8), new_oid)
        if old_mode in (b"100644", b"100755"):
            entries[path + "\0old"] = (int(old_mode, 8), old_oid)
    blobs = gitio.read_blobs(repo, entries)
    for path in sorted(selected):
        before = blobs.get(path + "\0old", (0, b""))[1].decode("utf-8")
        after = blobs[path + "\0new"][1].decode("utf-8")
        def unsupported_blocks(text: str):
            spans: list[tuple[int, int]] = []
            document_citations(text, spans=spans)
            line_starts = [0, *(match.end() for match in re.finditer("\n", text))]
            for match in _PROSE_REVISION.finditer(text):
                if any(match.start() >= left and match.end() <= right for left, right in spans):
                    continue
                first = bisect_right(line_starts, match.start()) - 1
                last = bisect_right(line_starts, match.end() - 1) - 1
                end = line_starts[last + 1] if last + 1 < len(line_starts) else len(text)
                yield first + 1, text[line_starts[first]:end].rstrip("\r\n")

        remaining = Counter(block for _, block in unsupported_blocks(before))
        for number, block in unsupported_blocks(after):
            if remaining[block]:
                remaining[block] -= 1
            else:
                return f"OpenSpec document {json.dumps(path, ensure_ascii=True)} line {number}: replace prose task input revision with a per-path JSON citation object"
    return None


def document_references(included: dict[str, str], references: set,
                        cite: Callable[..., tuple[str, str | None, str | None] | None]) -> dict[tuple, tuple[str, ...]]:
    """Register citations written in included OpenSpec specifications without loading any file.

    cite registers one citation without reserving its file, normalizing its path as cited_record does, and returns
    the key it registered (None when it registered nothing; the keys it newly added are then attributed instead).
    Returns each key this call added, mapped to every specification that wrote it, in the order they were read. A
    key that FAS or surface citations already hold keeps their continuity rules and is not returned. Several
    revisions for one normalized path are each registered and judged on their own, as FAS citations are.
    """
    added: dict[tuple, tuple[str, ...]] = {}

    def cite_again(key: tuple, spec_path: str) -> None:
        # a later document that cites a key this call added is owed that key too
        if key in added and spec_path not in added[key]:
            added[key] = (*added[key], spec_path)

    def mark(key: tuple, spec_path: str) -> None:
        if len(references) >= CITED_REFERENCE_LIMIT:
            key = (spec_path, None, "document citations beyond the reference limit are not evaluated")
        if key in references:
            cite_again(key, spec_path)
        else:
            references.add(key)
            added[key] = (spec_path,)

    for spec_path in sorted(included):
        if spec_path.startswith("openspec/specs/") and spec_path.endswith("/spec.md"):
            gaps: list[str] = []
            citations = document_citations(included[spec_path], gaps)
            for reason in dict.fromkeys(gaps):
                mark((spec_path, None, reason), spec_path)
            for citation in citations:
                raw = (citation["path"], citation["revision"], None)
                if raw in references:  # held as written, so no normalization is needed
                    cite_again(raw, spec_path)
                    continue
                if len(references) >= CITED_REFERENCE_LIMIT:
                    mark((citation["path"], None, "document citations beyond the reference limit are not evaluated"), spec_path)
                    continue
                before = set(references)
                key = None
                try:
                    key = cite(citation, reserve=False)
                except ValueError:
                    mark((citation["path"], None, "unsafe citation path"), spec_path)
                fresh = references - before
                # a normalized key may already be held: the same file, or the same malformed revision, cited again
                for new in ({key} if key is not None else fresh):
                    if new in fresh:
                        added[new] = (spec_path,)
                    else:
                        cite_again(new, spec_path)
    return added


def attach_document_entries(context: dict, continuity: list[dict], documents: list[dict],
                            keys: dict[tuple, tuple[str, ...]], revision: str) -> str:
    """Append document-only continuity entries and return the encoded context.

    keys maps each dropped document citation to the specifications that wrote it. Runs after the final file
    selection. Identical endpoints are unchanged only if the candidate file is in the final context; otherwise
    they are unverified. They are never charged against the budget of the other context, so they are the last to
    be admitted: if they would exceed the context limit, they are replaced by one unverified gap per specification
    document; failing that, by one gap for all documents (path openspec/specs); failing that, by the continuity
    entries alone.
    """
    for item in documents:
        if item["status"] == "unchanged" and item["path"] not in context["files"]:
            item.update(status="unverified", reason="endpoints identical; candidate content not included")

    def gap(path: str) -> dict:
        return {"path": path, "cited_revision": None, "candidate_revision": revision, "status": "unverified",
                "cited_blob": None, "candidate_blob": None, "cited_mode": None, "candidate_mode": None,
                "ancestor": None, "reason": "document citations dropped: context budget"}

    gaps = [gap(spec) for spec in sorted({spec for specs in keys.values() for spec in specs})]
    entries = next((candidate for candidate in ([*continuity, *documents], [*continuity, *gaps],
                                                [*continuity, gap("openspec/specs")], continuity)
                    if len(json.dumps({**context, "cited_source_continuity": candidate},
                                      ensure_ascii=True)) <= CONTEXT_JSON_LIMIT), continuity)
    if entries:
        context["cited_source_continuity"] = entries
    return json.dumps(context, ensure_ascii=True)


def _bounded_json(path: Path) -> dict:
    if path.is_symlink() or not path.is_file() or path.stat().st_size > MAX_ARTIFACT:
        raise ValueError("missing, linked, or oversized specification artifact")
    value = json.loads(path.read_text())
    if not isinstance(value, dict):
        raise ValueError("specification artifact must be an object")
    return value


def validate_specification(
    repo: Path, *, tracked: list[str] | None = None, prior: dict | None = None,
    accepted: dict | None = None, adopt_inherited: bool = False,
) -> dict:
    """Validate identifiers and complete area accounting, not English truth.

    prior is the parent draft and governs lineage; accepted is the accepted FAS and
    alone governs origin downgrades (None means no established intent exists yet).
    adopt_inherited lets the controller add tracked paths that prior never listed.
    """
    fas = _bounded_json(repo / FAS_PATH)
    if (
        set(fas) != {"schema_version", "requirements", "claims", "surfaces"}
        or fas["schema_version"] != 1
    ):
        raise ValueError("unsupported FAS inventory")
    for field in ("requirements", "claims", "surfaces"):
        if not isinstance(fas[field], list) or len(fas[field]) > 4096:
            raise ValueError(f"invalid {field} inventory")
    ids = set()
    areas = set()
    for requirement in fas["requirements"]:
        if not isinstance(requirement, dict):
            raise ValueError("invalid requirement")
        rid = requirement.get("id")
        try:
            uuid.UUID(rid)
        except (ValueError, AttributeError, TypeError) as exc:
            raise ValueError("requirements need persistent UUIDs") from exc
        if (
            rid in ids
            or requirement.get("area") not in AREAS
            or requirement.get("origin") not in {"observed", "intended", "inferred", "uncertain"}
        ):
            raise ValueError("duplicate or invalid requirement")
        statement = requirement.get("statement")
        if not isinstance(statement, str) or not statement.strip():
            raise ValueError("empty requirement")
        spec_path = requirement.get("spec_path")
        if not isinstance(spec_path, str) or not spec_path.startswith("openspec/specs/"):
            raise ValueError("requirement must reference its repository OpenSpec document")
        safe_relative_path(spec_path)
        spec = repo / spec_path
        # The echo is bounded: rid parsed as a UUID above, and the path is cut. The id is shown as written, since that is what is searched for.
        if spec.is_symlink() or not spec.is_file():
            raise ValueError(f"OpenSpec document {spec_path[:120]} does not exist; spec_path must be its plain path")
        if not isinstance(rid, str) or rid not in spec.read_text():
            raise ValueError(f"OpenSpec document {spec_path[:120]} does not contain persistent requirement ID {rid}")
        ids.add(rid)
        areas.add(requirement["area"])
    if areas != set(AREAS):
        raise ValueError("CAS must account for all six areas, including explicit uncertainty")
    claim_ids = set()
    for claim in fas["claims"]:
        if not isinstance(claim, dict):
            raise ValueError("invalid formal claim")
        try:
            uuid.UUID(claim.get("id"))
        except (ValueError, AttributeError, TypeError) as exc:
            raise ValueError("formal claims need persistent UUIDs") from exc
        refs = claim.get("requirement_ids")
        if (
            claim["id"] in claim_ids
            or not isinstance(refs, list)
            or not refs
            or not set(refs) <= ids
        ):
            raise ValueError("invalid claim traceability")
        if not isinstance(claim.get("statement"), str) or not claim["statement"].strip():
            raise ValueError("empty formal claim")
        if not isinstance(claim.get("assumptions", []), list):
            raise ValueError("claim assumptions must be explicit")
        if claim.get("status", "unattempted") not in {"unattempted", "unsupported", "inconclusive"}:
            raise ValueError("claim status must not assert an agent-authored proof")
        contract = claim.get("formal_contract")
        if "formal_contract" in claim:
            if not isinstance(contract, dict) or set(contract) != {
                "path",
                "function",
                "inputs",
                "requires",
                "ensures",
            }:
                raise ValueError("invalid source formal contract")
            if (
                not isinstance(contract["path"], str)
                or not isinstance(contract["function"], str)
                or not contract["function"].isidentifier()
            ):
                raise ValueError("invalid source formal contract identity")
            safe_relative_path(contract["path"])
            if not isinstance(contract["inputs"], dict) or any(
                not isinstance(k, str) or not k.isidentifier() or v not in ("int", "bool")
                for k, v in contract["inputs"].items()
            ):
                raise ValueError("invalid source formal contract inputs")
            if not all(
                isinstance(contract[key], str) and contract[key] for key in ("requires", "ensures")
            ):
                raise ValueError("invalid source formal contract predicates")
        claim_ids.add(claim["id"])
    for surface in fas["surfaces"]:
        if not isinstance(surface, dict) or surface.get("status") not in {
            "mapped",
            "gap",
            "unsupported",
            "unexamined",
        }:
            raise ValueError("every inventoried surface needs a mapping or explicit gap")
        if not isinstance(surface.get("path"), str) or not isinstance(surface.get("requirement_ids", []), list) or any(
                not isinstance(item, str) for item in surface.get("requirement_ids", [])):
            raise ValueError("surface path and requirement_ids must be a string and a list of strings")
        safe_relative_path(surface["path"])
        if surface.get("status") == "mapped" and (
            not surface.get("requirement_ids") or not set(surface.get("requirement_ids", [])) <= ids
        ):  # the path and unknown ids go into the retry feedback, so the generator can fix them
            unknown = sorted(item[:80] for item in set(surface.get("requirement_ids") or []) - ids)[:5]
            raise ValueError(f"surface references unknown requirements: {surface['path']} "
                             f"{'lists no requirement_ids' if not surface.get('requirement_ids') else unknown}")
    surface_paths = [surface["path"] for surface in fas["surfaces"]]
    if len(surface_paths) != len(set(surface_paths)):
        raise ValueError("duplicate surface inventory path")
    if tracked is not None:
        omitted = set(tracked) - set(surface_paths)
        if adopt_inherited and prior is not None:
            omitted &= {item["path"] for item in prior.get("surfaces", [])}
        if omitted:
            raise ValueError("surface inventory omits tracked paths")
    if prior is not None:
        for key in ("requirements", "claims"):
            current = {item["id"]: item for item in fas[key]}
            for old in prior[key]:
                new = current.get(old["id"])
                if new is None:
                    raise ValueError("existing identifiers cannot be removed")
                if new == old:
                    continue
                lineage = new.get("revision")
                previous_revision = old.get("revision", {})
                old_version = (
                    previous_revision.get("version", 1)
                    if isinstance(previous_revision, dict)
                    else 1
                )
                if (
                    not isinstance(lineage, dict)
                    or type(lineage.get("version")) is not int
                    or lineage["version"] != old_version + 1
                    or lineage.get("previous_digest") != digest(old)
                    or not isinstance(lineage.get("reason"), str)
                    or not lineage["reason"].strip()
                    or not isinstance(lineage.get("evidence"), list)
                    or not lineage["evidence"]
                ):
                    raise ValueError(
                        "revised records require versioned lineage, rationale and evidence"
                    )
    if accepted is not None:
        current = {item["id"]: item for item in fas["requirements"]}
        for old in accepted["requirements"]:
            new = current.get(old["id"])
            if (
                new is not None
                and old.get("origin") in {"observed", "intended"}
                and new.get("origin") not in {"observed", "intended"}
            ):
                raise ValueError("established intent cannot be downgraded")
    return fas



def _index(fas: dict, collection: str) -> dict:
    key = "path" if collection == "surfaces" else "id"
    records = fas.get(collection)
    if not isinstance(records, list):
        raise ValueError("invalid correction FAS collection")
    result = {}
    for record in records:
        if not isinstance(record, dict) or not isinstance(record.get(key), str):
            raise ValueError("invalid correction FAS record")
        name = record[key]
        if name in result:
            raise ValueError("duplicate correction FAS record")
        result[name] = record
    return result


def derive(before: dict, after: dict, changed_paths: list[str], binding: dict) -> dict:
    """Derive editable records only from the admitted draft's actual delta."""
    if not isinstance(binding, dict) or set(binding) != {
        "accepted", "draft", "review_base", "cohort", "decision_id", "review_job_id"
    } or any(not isinstance(v, str) or not v for v in binding.values()):
        raise ValueError("invalid correction binding")
    allowed = {}
    indexes = {}
    for collection in ("requirements", "claims", "surfaces"):
        old, new = _index(before, collection), _index(after, collection)
        indexes[collection] = (old, new)
        allowed[collection] = sorted(k for k in old.keys() | new.keys() if old.get(k) != new.get(k))
    files = set()
    for path in changed_paths:
        safe_relative_path(path)
        if path == FAS_PATH:
            continue
        if not path.startswith("openspec/specs/"):
            raise ValueError("correction draft changes non-specification file")
        files.add(path)
    for record_id in allowed["requirements"]:
        for index in indexes["requirements"]:
            record = index.get(record_id)
            if record is not None:
                path = record.get("spec_path")
                safe_relative_path(path)
                if not path.startswith("openspec/specs/"):
                    raise ValueError("invalid correction specification path")
                files.add(path)
    value = {"schema_version": 1, "binding": dict(binding), "records": allowed, "files": sorted(files)}
    return {**value, "id": digest(value)}


def validate_delta(scope: dict, before: dict, after: dict, changed_paths: list[str]) -> None:
    """Reject decoded edits to records or files outside an authenticated envelope."""
    for collection in ("requirements", "claims", "surfaces"):
        old, new = _index(before, collection), _index(after, collection)
        allowed = set(scope["records"][collection])
        if collection == "surfaces":
            allowed.update(
                path for path in changed_paths
                if path in scope["files"] and path not in old
                and new.get(path) == {"path": path, "status": "unexamined", "requirement_ids": []}
            )
        unexpected = sorted(k for k in old.keys() | new.keys() if old.get(k) != new.get(k) and k not in allowed)
        if unexpected:
            raise ValueError(f"correction scope excludes {collection}: {unexpected[0]}")
    for path in changed_paths:
        if path != FAS_PATH and path not in scope["files"]:
            raise ValueError(f"correction scope excludes file: {path}")



def _endpoint(controller: Any, revision: str, inventory: Any, *, allow_absent: bool = False, complete: bool = True) -> dict:
    """Read a FAS endpoint; complete=False skips inventory completeness for an un-adopted base."""
    import tempfile

    from . import gitio

    tracked = [item["path"] for item in inventory(controller.repo, revision)]
    if allow_absent and FAS_PATH not in tracked:
        import time

        deadline = time.monotonic() + 60
        top = list(gitio.ls_tree(controller.repo, revision, "-z", [], deadline))
        rows = list(gitio.ls_tree(controller.repo, revision, "-rzt", [], deadline))
        gitio.verify_listing(controller.repo, revision, rows, {b"", b".mentat"}, top=top)
        paths = {row.split(b"\t", 1)[1].decode("utf-8", "strict") for row in rows}
        if not any(path == FAS_PATH or path.startswith(FAS_PATH + "/") for path in paths):
            return {"schema_version": 1, "requirements": [], "claims": [], "surfaces": []}
    raw = gitio.read_file(controller.repo, revision, FAS_PATH)
    if len(raw) > MAX_ARTIFACT:
        raise ValueError("oversized correction FAS")
    value = json.loads(raw)
    with tempfile.TemporaryDirectory(prefix="mentat-scope-") as directory:
        root = Path(directory)
        dest = root / FAS_PATH
        dest.parent.mkdir(parents=True)
        dest.write_bytes(raw)
        if not isinstance(value, dict) or not isinstance(value.get("requirements"), list):
            raise ValueError("invalid correction FAS")
        paths = {}
        for requirement in value["requirements"]:
            if not isinstance(requirement, dict):
                raise ValueError("invalid correction requirement")
            path = requirement.get("spec_path")
            if not isinstance(path, str):
                raise ValueError("invalid correction specification path")
            safe_relative_path(path)
            if not path.startswith("openspec/specs/"):
                raise ValueError("invalid correction specification path")
            paths[path] = None
        for path, content in gitio.read_files(controller.repo, revision, paths):
            if isinstance(content, ValueError):
                raise content
            target = root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)
        return validate_specification(root, tracked=tracked if complete else None)


def validate_seeded_surface(controller: Any, base: str, head: str, path: str, inventory: Any, git: Any) -> None:
    import time

    from . import gitio

    if not isinstance(path, str):
        raise ValueError("invalid selected surface path")
    safe_relative_path(path)
    if base == head or git(controller.repo, "merge-base", base, head) != base:
        raise ValueError("selected surface requires a distinct descendant of the pinned base")
    trees = []
    for revision in (base, head):
        deadline = time.monotonic() + 60
        top = list(gitio.ls_tree(controller.repo, revision, "-z", [], deadline))
        rows = list(gitio.ls_tree(controller.repo, revision, "-rzt", [], deadline))
        gitio.verify_listing(controller.repo, revision, rows, {b""}, top=top)
        trees.append({name: meta for row in rows for meta, name in [row.split(b"\t", 1)]})
    fas = [tree.pop(FAS_PATH.encode(), b"") for tree in trees]
    for tree in trees:
        tree.pop(b".mentat", None)
    if trees[0] != trees[1] or not fas[0] or fas[0] == fas[1]:
        raise ValueError("selected surface requires a FAS-only committed change")
    modes = [entry.split(b" ", 1)[0] for entry in fas]
    if modes[0] not in {b"100644", b"100755"} or modes[0] != modes[1]:
        raise ValueError("selected surface requires an unchanged regular FAS mode")
    gitio.read_file(controller.repo, head, path)
    before = _endpoint(controller, base, inventory)
    after = _endpoint(controller, head, inventory)
    old = {row["path"]: row for row in before["surfaces"]}
    new = {row["path"]: row for row in after["surfaces"]}
    if (before["requirements"] != after["requirements"] or before["claims"] != after["claims"]
            or list(old) != list(new) or path not in old or new[path]["status"] != "mapped"
            or [key for key in old if old[key] != new[key]] != [path]):
        raise ValueError("selected surface must be the only changed mapped FAS record")



def _initial_pair(controller: Any, snapshot: dict, review: dict, proposal: dict, cohort: str) -> tuple[list[str], int]:
    """Authenticate the original scheduling boundary for the complete review pair."""
    root, round_number = proposal.get("root_item"), proposal.get("round", 0)
    if not isinstance(root, str) or not root or type(round_number) is not int or round_number < 0:
        raise ValueError("invalid initial specification review identity")
    jobs = snapshot["jobs"]
    events = snapshot["events"]
    pair = []
    sequences = []
    for slot in (1, 2):
        item = f"{root}.review_spec..{round_number}.{slot}"
        matches = [j for j in jobs if j.get("item_id") == item
                   and j.get("payload", {}).get("review_cohort") == cohort]
        if len(matches) != 1:
            raise ValueError("initial specification review pair is missing or ambiguous")
        member = matches[0]
        payload = member.get("payload", {})
        enqueued = [e for e in events if e.get("kind") == "job_enqueued"
                    and e.get("payload", {}).get("job_id") == member.get("id")]
        if (member.get("session_id") != controller.session_id or member.get("loop") != "scl"
            or member.get("role") != "code-reviewer" or payload != review["payload"]
            or payload.get("proposal") != proposal or payload.get("kind") != "review_spec"
            or controller._review_cohort("review_spec", proposal, payload, None, None) != cohort
            or len(enqueued) != 1):
            raise ValueError("initial specification review pair is inconsistent")
        event = enqueued[0]
        recorded = event.get("payload", {})
        if (type(event.get("seq")) is not int or recorded.get("loop") != "scl"
            or recorded.get("role") != "code-reviewer" or recorded.get("item_id") != item
            or recorded.get("payload") != payload
            or recorded.get("input_digest") != member.get("input_digest")):
            raise ValueError("initial specification review scheduling is inconsistent")
        pair.append(member["id"])
        sequences.append(event["seq"])
    if len(set(pair)) != 2 or review["id"] not in pair:
        raise ValueError("initial specification review slots are not distinct")
    return pair, max(sequences)


def derive_for_review(controller: Any, review_job_id: str, decision_id: str, inventory: Any, git_paths: Any, *, legacy: bool = False) -> dict:
    """Reconstruct scope from the durable review and validated immutable endpoint trees."""
    from . import gitio
    from .autonomy_runtime import git

    snapshot = controller.store.snapshot(controller.session_id)
    reviews = [j for j in snapshot["jobs"] if j["id"] == review_job_id]
    decisions = [d for d in snapshot["decisions"] if d["id"] == decision_id]
    if len(reviews) != 1 or len(decisions) != 1:
        raise ValueError("correction review authority is missing")
    review, decision = reviews[0], decisions[0]
    payload, outcome = review["payload"], review.get("outcome") or {}
    proposal = payload.get("proposal")
    if not isinstance(proposal, dict):
        raise ValueError("correction review proposal is missing")
    cohort = payload.get("review_cohort")
    if (review.get("status") != "succeeded" or payload.get("kind") != "review_spec"
        or decision.get("job_id") != review_job_id or decision.get("review_cohort") != cohort
        or decision.get("review_kind") != "review_spec" or decision.get("decision") != "revise"
        or outcome.get("status") != "succeeded" or outcome.get("result", {}).get("decision") != "revise"
        or outcome.get("author_id") != decision.get("reviewer_id")
        or outcome.get("head") != proposal.get("head") or outcome.get("diff_digest") != proposal.get("diff_digest")
        or decision.get("head") != proposal.get("head") or decision.get("diff_digest") != proposal.get("diff_digest")
        or controller._review_cohort("review_spec", proposal, payload, None, None) != cohort):
        raise ValueError("correction review authority is inconsistent")
    binding = {"accepted": proposal.get("accepted_spec_base"), "draft": proposal.get("head"),
               "review_base": proposal.get("parent"), "cohort": cohort,
               "decision_id": decision_id, "review_job_id": review_job_id}
    for revision in (binding["accepted"], binding["draft"], binding["review_base"]):
        if not isinstance(revision, str) or gitio.verify_revision(controller.repo, revision) != revision:
            raise ValueError("invalid correction endpoint")
    if (git(controller.repo, "merge-base", binding["accepted"], binding["draft"]) != binding["accepted"]
        or git(controller.repo, "merge-base", binding["review_base"], binding["accepted"]) != binding["review_base"]):
        raise ValueError("correction endpoints are not ancestral")

    delta_base = binding["accepted"]
    initial = None
    if not legacy and binding["review_base"] == snapshot["session"]["base"] and delta_base != binding["review_base"]:
        pair, cutoff = _initial_pair(controller, snapshot, review, proposal, cohort)
        if not any(e.get("kind") == "fas_reviewed" and e.get("seq", 0) <= cutoff
                   for e in snapshot["events"]):
            delta_base = binding["review_base"]
            initial = {"basis": "initial", "delta_base": delta_base,
                       "review_jobs": pair, "cutoff": cutoff}
    old = _endpoint(controller, delta_base, inventory, allow_absent=True, complete=False)
    new = _endpoint(controller, binding["draft"], inventory)
    paths = git_paths(controller.repo, "diff", "--name-only", "-z", "--no-renames",
                       "--no-ext-diff", "--no-textconv", delta_base, binding["draft"])
    if initial is not None:
        paths = [p for p in paths if p == FAS_PATH or p.startswith("openspec/specs/")]
    result = derive(old, new, paths, binding)
    if initial is not None:
        value = {**{k: v for k, v in result.items() if k != "id"},
                 "schema_version": 2, "binding": {**binding, **initial}}
        return {**value, "id": digest(value)}
    return result


def authenticate(controller: Any, job: dict, inventory: Any, git_paths: Any) -> dict | None:
    """Re-derive the envelope from its durable review; never trust model-supplied scope."""
    payload = job["payload"]
    snapshot = controller.store.snapshot(controller.session_id)
    events = [e["payload"] for e in snapshot["events"] if e.get("kind") == "job_enqueued" and e.get("payload", {}).get("job_id") == job["id"]]
    scope = payload.get("correction_scope")
    if scope is None and not any("correction_scope" in event.get("payload", {}) for event in events):
        return None
    if len(events) != 1 or events[0].get("payload") != payload:
        raise ValueError("correction job differs from durable input")
    if scope is None:
        raise ValueError("durable correction scope is missing")
    if not isinstance(scope, dict) or not isinstance(scope.get("binding"), dict):
        raise ValueError("invalid correction scope")
    binding = scope["binding"]
    version = scope.get("schema_version")
    if version not in (1, 2):
        raise ValueError("unsupported correction scope version")
    expected = derive_for_review(controller, binding.get("review_job_id"), binding.get("decision_id"), inventory, git_paths, legacy=version == 1)
    if scope != expected or payload.get("review_base") != binding["review_base"]:
        raise ValueError("correction scope or review baseline changed")
    from .autonomy_runtime import git

    parent = payload.get("target_head")
    if not isinstance(parent, str) or git(controller.repo, "merge-base", binding["accepted"], parent) != binding["accepted"]:
        raise ValueError("correction input is not an authorized descendant")
    original = _endpoint(controller, binding["accepted"], inventory, allow_absent=True, complete=False)
    current = _endpoint(controller, parent, inventory, allow_absent=parent == binding["accepted"],
                        complete=parent != binding["accepted"])
    changed = git_paths(controller.repo, "diff", "--name-only", "-z", "--no-renames",
                        "--no-ext-diff", "--no-textconv", binding["accepted"], parent)
    validate_delta(scope, original, current, changed)
    return scope


def validate_live_frontier(controller: Any, scope: dict, head: str) -> None:
    """Do not let an initial correction discard a later accepted checkpoint."""
    if scope.get("schema_version") != 2:
        return
    from .autonomy_runtime import git

    cutoff = scope["binding"]["cutoff"]
    for event in controller.store.snapshot(controller.session_id)["events"]:
        if event.get("kind") != "fas_reviewed" or event.get("seq", 0) <= cutoff:
            continue
        accepted = event.get("payload", {}).get("head")
        if not isinstance(accepted, str) or not accepted or git(controller.repo, "merge-base", accepted, head) != accepted:
            raise ValueError("initial correction does not retain a newer accepted specification")


def accepted_fas(controller: Any, payload: dict, inventory: Any) -> dict:
    """Established origins: observed or intended in any reviewed checkpoint.

    Before the first checkpoint the job's accepted base, then the start head, is the only baseline.
    The result lists only established requirements, so an empty list means none are protected.
    """
    from . import gitio

    snapshot = controller.store.snapshot(controller.session_id)
    heads = [event["payload"].get("head") for event in snapshot["events"] if event["kind"] == "fas_reviewed"]
    if any(not isinstance(head, str) or not head for head in heads):
        raise ValueError("invalid specification review checkpoint")
    revisions = list(dict.fromkeys(heads)) or [payload.get("accepted_spec_base") or snapshot["session"]["head"]]
    established: dict[str, str] = {}
    for revision in revisions:
        if FAS_PATH not in [entry["path"] for entry in inventory(controller.repo, revision)]:
            if heads:
                raise ValueError("accepted specification checkpoint has no FAS")
            return {"requirements": []}
        fas = json.loads(gitio.read_file(controller.repo, revision, FAS_PATH))
        for record in fas["requirements"]:
            if record.get("origin") in {"observed", "intended"}:
                established[record["id"]] = record["origin"]
    return {"requirements": [{"id": rid, "origin": origin} for rid, origin in established.items()]}


def unexamined_mapping_error(surface: dict, prior: dict | None, fas: dict) -> str:
    """Name a rejected mapped surface and the linked records that differ from the prior FAS."""
    message = "unexamined source cannot be marked mapped: surface " + json.dumps(surface["path"], ensure_ascii=True)
    old = prior or {}
    refs = set(surface.get("requirement_ids", []))
    old_requirements = {item["id"]: item for item in old.get("requirements", [])}
    new_requirements = {item["id"]: item for item in fas["requirements"]}
    old_claims = {item["id"]: item for item in old.get("claims", []) if set(item.get("requirement_ids", [])) & refs}
    new_claims = {item["id"]: item for item in fas["claims"] if set(item.get("requirement_ids", [])) & refs}
    all_old_claims = {item["id"]: item for item in old.get("claims", [])}
    new_all_claims = {item["id"]: item for item in fas["claims"]}
    changed = [
        sorted(ref for ref in refs if ref in old_requirements and old_requirements[ref] != new_requirements.get(ref)),
        sorted(cid for cid in old_claims.keys() | new_claims.keys()
               if cid in all_old_claims and all_old_claims[cid] != new_all_claims.get(cid)),
    ]
    added = any(ref not in old_requirements and ref in new_requirements for ref in refs) or any(
        cid not in all_old_claims for cid in new_claims)
    if not any(changed) and not added:
        return message
    head = []
    if any(changed):
        head.append("leave the changed linked records unchanged")
    if added:
        head.append("do not link new records to this surface unless it is examined in this batch or marked gap")
    lists = [f"{label} " + json.dumps(ids[:5], ensure_ascii=True) + (f" and {len(ids) - 5} more" if len(ids) > 5 else "")
             for label, ids in (("requirements", changed[0]), ("claims", changed[1])) if ids]
    return message + "; " + " and ".join(head) + (": " + "; ".join(lists) if lists else "")
