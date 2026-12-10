"""The agent's scope draft: one Claude generator job that proposes a scope form, kept as the workspace's draft.

Mentat never applies or approves a draft. The agent answers with one write change to .mentat/scope-draft.json whose
content is the form, and Mentat decodes and validates it here. The agent cannot read the repository, so the prompt
inlines the tracked files.
"""

import json
import os
import time
from pathlib import Path

from . import canonical, evidence, gitio, pricing, scope, workspace
from .autonomy_claude import ClaudeAgent, claude_status
from .autonomy_spec_scope import AREAS

PATH = ".mentat/scope-draft.json"
TIMEOUT_SECONDS = 900
BUDGET = 400_000  # bytes of file text in the prompt
FILE_LIMIT = 100_000  # a larger file is named in the prompt, not inlined
BUILD_FILES = frozenset({"Makefile", "Cargo.toml", "package.json", "pyproject.toml"})
NO_DRAFT = "The agent returned no usable draft"
ERROR_LIMIT = 200  # the stored draft holds at most this many errors; the last one counts the rest
EXAMPLE = {
    "summary": "Order book coverage audit",
    "plan": [["sh", "scripts/run-suite.sh", "book"]],
    "manifest": {
        "version": 1,
        "notes_path": "openspec/specs/order-book/spec.md",
        "components": [
            {"id": "contract", "paths": ["docs/contract.md"]},
            {"id": "book", "paths": ["src/book.rs"]},
        ],
        "obligations": [
            {
                "id": "BOOK-001",
                "statement": "Cancels remove only resting orders.",
                "source": "docs/contract.md",
                "components": ["book"],
                "depends_on": [],
                "assumptions": [],
                "checks": [["sh", "scripts/run-suite.sh", "book"]],
                "witness": {
                    "command": ["sh", "scripts/run-suite.sh", "book"],
                    "exit_code": 1,
                    "stdout_line": "FAILED book: cancels remove only resting orders",
                },
            }
        ],
    },
    "requirements": [],
}
RULES = (
    "One obligation per rule. Give each rule its own id (letters, digits, '.', '_' or '-', for example BOOK-001) "
    "and its own check.",
    "Each statement is copied verbatim from exactly one place in its source: it occurs exactly once in that file. "
    "Do not paraphrase, merge rules or add words.",
    "source is a path listed in one of the components. Components list tracked files from the list below only.",
    "Each check and witness command is an argv list taken from plan. Every plan command must exit 0 on healthy code.",
    "notes_path is openspec/specs/<capability>/spec.md, with a lowercase, hyphenated capability name.",
    "Propose a witness only when the source names a test whose FAILED line is certain. A witness gives the check's "
    "command, the exit code from 1 to 125 that the check returns when the rule is broken, and the exact stdout line "
    "that the failing test prints. Leave witness out otherwise. Healthy code exits 0, so a witness never describes "
    "healthy code.",
    f"requirements holds only stated non-functional, data or acceptance requirements that no obligation covers. "
    f"Each has an area from {', '.join(AREAS)}, an origin of intended, observed, inferred or uncertain, a verbatim "
    "statement and, when a tracked file states it, that file as source.",
    "depends_on names only obligations listed earlier in the same list.",
    "Give each obligation exactly one component where you can. An obligation that lists several components must name in "
    "depends_on, for each of them, an earlier obligation whose components is that single component.",
)


def _sizes(copy: Path, head: str) -> dict[str, int]:
    """The size of each tracked regular file at head, so a large file is never read."""
    listing = gitio.run(copy, "ls-tree", "-r", "-l", "-z", head, limit=gitio.MAX_LISTING_BYTES)
    sizes = {}
    for entry in listing.split(b"\0"):
        meta, _, name = entry.partition(b"\t")
        fields = meta.split()
        if name and fields[0] in (b"100644", b"100755"):
            sizes[os.fsdecode(name)] = int(fields[3])
    return sizes


def _listing(lines: list[str], room: int) -> tuple[str, int]:
    """The lines that fit in room bytes, one per line, and the room left. Lines past the budget are counted, not named."""
    kept = []
    for line in lines:
        cost = len(line.encode()) + 1
        if cost > room:
            break
        kept.append(line)
        room -= cost
    if len(kept) < len(lines):
        kept.append(f"... and {len(lines) - len(kept)} more not listed")
    return "\n".join(kept), room


def _inline(
    copy: Path, head: str, tracked: list[str], sizes: dict[str, int], room: int
) -> tuple[list[tuple[str, str]], list[str], int]:
    """The text of the files that fit in room, in priority order, the files left out with the reason, and the room left.

    A blob is read only when its size fits, so reading stops once the budget is spent.
    """

    def rank(path: str) -> tuple:
        # Markdown and docs first, then build files, then other sources, smallest first.
        if path.lower().endswith(".md") or path.startswith("docs/"):
            group = 0
        elif path.rsplit("/", 1)[-1] in BUILD_FILES or path.startswith("scripts/"):
            group = 1
        else:
            group = 2
        return (group, sizes[path] if group == 2 else 0, path)

    skipped, attempt = [], []
    for path in sorted(tracked, key=rank):
        if sizes[path] > FILE_LIMIT:
            skipped.append(f"{path} (over 100 KB)")
        elif sizes[path] <= room:
            attempt.append(path)
            room -= sizes[path]
        else:
            skipped.append(f"{path} (over the 400,000-byte budget)")
    shown = []
    for path, data in gitio.read_files(copy, head, attempt):
        if isinstance(data, ValueError):
            skipped.append(f"{path} (unreadable)")
            continue
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            skipped.append(f"{path} (not UTF-8 text)")
            continue
        shown.append((path, text))
    return shown, skipped, room


def prompt(copy: Path, head: str) -> str:
    """The draft prompt: the answer format, the form and its rules, the tracked files, their text and the omissions.

    The tracked list, the file text and the omitted names share the 400,000-byte budget.
    """
    tracked = scope.tracked_files(copy, head)
    names, room = _listing(tracked, BUDGET)
    shown, skipped, room = _inline(copy, head, tracked, _sizes(copy, head), room)
    omitted, _ = _listing(skipped, room)
    parts = [
        f"You propose the audit scope for one repository at {head}. Mentat keeps your proposal as a draft for the "
        "Owner to review. Nothing is saved, applied or approved. You cannot run commands or read files beyond those "
        "listed below.",
        'Answer in the agent answer format: schema_version 1, decision "accept", a one-line summary, empty arrays for '
        "requirements, claims, findings, verification_requests and defects, and changes holding exactly one item: "
        '{"path": "'
        + PATH
        + '", "operation": "write", "content": <the scope form as a JSON string>}.',
        "The scope form is a JSON object with exactly the keys summary (one line of 1 to 500 characters), plan (1 to "
        "32 check commands, each an argv list), manifest (version 1, notes_path, components and obligations, with no "
        "source_revision) and requirements (at most 64). Example:\n"
        + json.dumps(EXAMPLE, indent=2),
        "Rules:\n" + "\n".join(f"{number}. {rule}" for number, rule in enumerate(RULES, 1)),
        "Tracked files:\n" + names,
        "File text, Markdown and docs first, then build files, then other sources, smallest first:",
    ]
    parts += [f"=== {path} ===\n{text}" for path, text in shown]
    parts.append("Files not shown:\n" + omitted if skipped else "No file text was left out.")
    return "\n\n".join(parts)


def _answer_form(answer: dict) -> dict:
    """The form carried by the answer's one write change. Any other answer is not a usable draft."""

    def refuse(reason: str) -> ValueError:
        return ValueError(f"{NO_DRAFT}: {reason}")

    if answer.get("status") != "succeeded":
        raise refuse(str(answer.get("error", "the agent did not finish")))
    changes = answer["result"]["changes"]
    if len(changes) != 1 or changes[0]["path"] != PATH or changes[0]["operation"] != "write":
        raise refuse(f"the answer must hold exactly one write change to {PATH}")
    try:
        form = canonical.decode_json(changes[0]["content"])
    except (ValueError, RecursionError) as exc:
        raise refuse("the content is not JSON") from exc
    if not isinstance(form, dict) or set(form) != scope.FORM_KEYS:
        raise refuse(
            "the content is not an object with exactly summary, plan, manifest and requirements"
        )
    return form


def _requirement_bounds(form: dict) -> None:
    """Area and origin are enums, so a draft with one out of range is not stored."""
    if any(item["area"] not in AREAS or item["origin"] not in scope.ORIGINS for item in form["requirements"]):
        raise ValueError(f"{NO_DRAFT}: a requirement is outside the form schema")


def run(state: Path, wid: str, operation_id: str, *, agent: ClaudeAgent | None = None) -> dict:
    """Ask the agent for a scope form and keep it as the workspace's draft. Returns the operation result.

    Raises WorkspaceError for a dirty copy or a Claude sign-in that is missing. An unusable answer raises
    ValueError and keeps the previous draft. A form with validation errors is stored with status invalid.
    """
    info = workspace.get(state, wid)
    if not info["clean"]:
        raise workspace.WorkspaceError(
            "invalid_request",
            "The copy has uncommitted changes; discard them before drafting a scope",
        )
    readiness = claude_status()
    if not readiness["signedIn"]:
        raise workspace.WorkspaceError("invalid_request", readiness["detail"])
    copy, head = Path(info["copy"]), info["head"]
    job = {
        "id": operation_id,
        "kind": "scope_draft",
        "payload": {"prompt": prompt(copy, head), "purpose": "generator"},
    }
    output = workspace.record_path(state, wid).parent / "draft-agent" / operation_id
    started = time.monotonic()
    answer = (agent or ClaudeAgent()).run(copy, job, output, timeout_seconds=TIMEOUT_SECONDS)
    seconds = int(time.monotonic() - started)
    if workspace.get(state, wid)["head"] != head:  # the draft describes a copy that has moved on
        raise workspace.WorkspaceError("conflict", "The copy changed while the draft ran; draft again")
    form = _answer_form(answer)
    try:
        normalised, errors = scope.validate_form(state, wid, form)
    except workspace.WorkspaceError as exc:
        raise ValueError(f"{NO_DRAFT}: {exc}") from exc
    _requirement_bounds(form)
    if len(errors) > ERROR_LIMIT:
        errors = [*errors[: ERROR_LIMIT - 1], f"... and {len(errors) - ERROR_LIMIT + 1} more errors"]
    # The stored draft and the result carry integer tokens, so the meter counts the call's input and output tokens.
    tokens = sum(
        pricing.tokens(event.get("usage"))
        for event in answer["events"]
        if event.get("type") == "message.completed"
    )
    status = "invalid" if errors else "valid"
    scope.store_draft(
        state,
        wid,
        {
            "version": 1,
            "operationId": operation_id,
            "workspaceId": wid,
            "createdAt": evidence.now(),
            "revision": head,
            "status": status,
            "form": normalised,
            "errors": errors,
            "agent": {
                "backend": answer["backend"],
                "model": answer["model"],
                "tokens": tokens,
                "seconds": seconds,
            },
        },
    )
    return {
        "workspaceId": wid,
        "status": status,
        "errors": errors,
        "revision": head,
        "tokens": tokens,
    }
