"""The `.mentat/report.json` written after each local `mentat` run: bugs, questions, requirements and gaps."""

import hashlib
import json
import os
import re
import stat
import subprocess
import tempfile
from collections.abc import Iterable, Mapping
from datetime import UTC, datetime
from pathlib import Path, PurePosixPath
from typing import Any

from . import gitio, report_html
from .autonomy_claude import MODEL as CLAUDE_MODEL

SCHEMA_VERSION = 1
# the statuses that block a session (autonomy_final_review.GAP_FINDING_STATUSES), then with the two intermediate ones
_BLOCKING_FINDINGS = frozenset({"inconclusive", "unsupported", "gap"})
_OPEN_FINDINGS = _BLOCKING_FINDINGS | {"awaiting-context", "revision-requested"}
INTENT_LIMIT = 64 * 1024
MESSAGE_LIMIT = 8192
_SECRET_TOKEN = re.compile(r"(?<![A-Za-z0-9])sk-[A-Za-z0-9_-]{20,}")
_BODY = r"[^\s'\"`,;()\[\]]*"
# host paths never reach the report; a path may continue over one space into a token that contains a slash
_ABSOLUTE = re.compile(rf"(?:^|(?<=[\s'\"`(\[<=,])|(?<=:)(?!//))(?:~[\w.-]*)?/{_BODY}(?: (?=[^\s'\"`,;()\[\]]*/){_BODY})*")
_EXCLUDES = (".mentat/report.json", ".mentat/report.html", ".mentat/.report.json.*",
             ".mentat/.report.html.*")
_FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
_HEADING = re.compile(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$")
_CLOSING = re.compile(r"(?:^|[ \t]+)#+$")


def _hosts(value: object, hosts: tuple[str, ...]) -> str:
    """Replace the known host roots only; IDs are hashed from this text, so distinct bugs and questions stay distinct."""
    if not isinstance(value, str):
        return ""
    for host in hosts:
        value = value.replace(host, "<path>")
    return value


def _text(value: object, hosts: tuple[str, ...]) -> str:
    """Scrub one display string: host roots, then a key-shaped token, then any other absolute path."""
    return _ABSOLUTE.sub("<path>", _SECRET_TOKEN.sub("<omitted>", _hosts(value, hosts)))


def _scrub_tree(value: Any, hosts: tuple[str, ...]) -> Any:
    if isinstance(value, dict):
        return {key: _scrub_tree(item, hosts) for key, item in value.items()}
    if isinstance(value, list):
        return [_scrub_tree(item, hosts) for item in value]
    return _text(value, hosts) if isinstance(value, str) else value


def _norm(text: str) -> str:
    return " ".join(text.lower().split())


def _digest(answer: str) -> str:
    return hashlib.sha256(_norm(answer).encode()).hexdigest()


def _plural(count: int, word: str) -> str:
    return f"{count} {word}" + ("" if count == 1 else "s")


def _git(repo: Path, *args: str) -> bytes:
    done = subprocess.run(["git", "-C", str(repo), *args], env=gitio.git_env(), capture_output=True, timeout=60,
                          check=False)
    if done.returncode:
        raise ValueError(f"git {args[0]} failed")  # git's stderr is never shown: it can name a host path
    return done.stdout


def _safe_relative(path: str) -> bool:
    parsed = PurePosixPath(path)
    return (bool(path) and str(parsed) == path and not parsed.is_absolute() and "\\" not in path
            and "\0" not in path and all(part not in ("..", ".git") for part in parsed.parts))


def _location(checkout: Path, commit: str, value: object) -> str | None:
    """Return path:line when the path is a blob of the snapshot commit and the line is inside it; else None."""
    if not isinstance(value, str):
        return None
    path, _, line = value.rpartition(":")
    if not line.isdecimal() or len(line) > 9 or not _safe_relative(path):
        return None
    try:
        mode, kind = _git(checkout, "ls-tree", commit, "--", path).split()[:2]  # a tracked symlink is mode 120000
        if kind != b"blob" or mode not in (b"100644", b"100755"):
            return None
        count = len(_git(checkout, "cat-file", "blob", f"{commit}:{path}").splitlines())
    except (ValueError, subprocess.SubprocessError):
        return None
    return f"{path}:{int(line)}" if 1 <= int(line) <= count else None


def _bug_id(location: str | None, summary: str) -> str:
    # shortcut: rewording the summary changes the ID; a canonical defect key from the agent would keep it stable.
    key = _norm(summary) if location is None else f"{location.rpartition(':')[0]}\n{_norm(summary)}"
    return "B-" + hashlib.sha256(key.encode()).hexdigest()[:10]


def _question_id(requirement_id: str | None, question: str) -> str:
    return "Q-" + hashlib.sha256(f"{requirement_id or ''}\n{_norm(question)}".encode()).hexdigest()[:10]


def _deferral_text(text: str) -> str:
    """A reviewer's deferral in plain words: the text itself, or the `findings` prose of a structured one."""
    try:
        value = json.loads(text)
    except (ValueError, RecursionError):
        return text
    if not isinstance(value, dict):
        return text
    return value["findings"] if isinstance(value.get("findings"), str) else ""


def build(raw: dict | None, projection: dict | None, *, toplevel: Path, head: str, uncommitted: bool,
          checkout: Path, snapshot: str, stop: str | None, cost: dict, gaps: list[tuple[str, str]],
          answers: dict[str, tuple[str, str]], messages: dict[str, str], hosts: Iterable[Path],
          backend: str = "claude", model: str = CLAUDE_MODEL) -> dict:
    """Build the report from the stored session (raw), its bounded projection, and the run's facts.

    gaps are (source, summary) pairs from the caller. answers maps a question ID to (answer, digest); messages
    maps the IDs sent in this run to their feedback. backend and model name the agent that made the calls.
    """
    roots = tuple(sorted({str(host) for host in hosts if str(host) not in ("", "/")}, key=len, reverse=True))

    def text(value: object) -> str:
        return _text(value, roots)

    if stop is None and raw is None:
        stop = "session did not start"
    if stop is None and projection is None:
        stop = "projection unavailable"
    projection = projection or {}
    events = [e for e in (raw or {}).get("events", []) if isinstance(e, dict)]
    payloads = [e["payload"] if isinstance(e.get("payload"), dict) else {} for e in events]
    gaps = list(gaps)

    # A bug is confirmed only when a different reviewer adjudicated its domain after a trusted reproduction.
    confirmed = {p["defect"].get("evidence_id") for e, p in zip(events, payloads, strict=True)
                 if e.get("kind") == "domain_adjudicated" and isinstance(p.get("defect"), dict)}
    bugs: dict[str, dict] = {}
    for event, payload in zip(events, payloads, strict=True):
        if event.get("kind") != "domain_adjudicated" or not isinstance(payload.get("defect"), dict):
            continue
        defect = payload["defect"]
        plain = _hosts(defect.get("summary"), roots).strip()
        location = _location(checkout, snapshot, defect.get("location"))
        bug_id = _bug_id(location, plain)
        if bug_id in bugs:
            continue
        bugs[bug_id] = {"id": bug_id, "summary": text(plain), "requirement_id": defect.get("requirement_id"),
                        "location": location, "evidence_id": defect.get("evidence_id")}
        if location is None:
            gaps.append(("unverified_location", f"bug location not verified: {bug_id}"))
    for event, payload in zip(events, payloads, strict=True):
        if event.get("kind") == "defect_adjudicated" and payload.get("evidence_id") not in confirmed:
            gaps.append(("unreproduced_bug", f"suspected bug, not confirmed: {text(payload.get('summary')).strip()}"))
        if event.get("kind") == "formal_gaps":
            gaps.append(("formal_gaps", f"formal gap: {text(payload.get('reason'))}"))

    # An answer counts as delivered only when this run's session consumed the feedback message that carried it.
    seqs: dict[str, list] = {}
    for event, payload in zip(events, payloads, strict=True):
        if event.get("kind") == "human_feedback" and isinstance(payload.get("message"), str):
            seqs.setdefault(payload["message"], []).append(event.get("seq"))
    consumed = {p.get("seq") for e, p in zip(events, payloads, strict=True) if e.get("kind") == "feedback_consumed"}
    sent: list[dict] = []
    for qid, message in messages.items():
        if any(seq in consumed for seq in seqs.get(message, [])):
            sent.append({"id": qid, "digest": answers[qid][1]})
        else:
            gaps.append(("answer", f"answer to {qid[:64]} was not delivered; it will be sent next run"))
    answer_for = {entry["id"]: text(answers[entry["id"]][0]) for entry in sent}

    requirements = [{"id": r.get("id"), "area": r.get("area"), "statement": text(r.get("statement")),
                     "origin": r.get("origin"),
                     "citations": [text(c.get("path")) for c in r.get("citations") or []
                                   if isinstance(c, dict) and isinstance(c.get("path"), str) and c.get("path")]}
                    for r in projection.get("requirements", []) if isinstance(r, dict)]
    questions: dict[str, dict] = {}

    def ask(source: str, question: object, requirement_id: str | None) -> None:
        plain = _hosts(question, roots).strip()
        qid = _question_id(requirement_id, plain)
        if plain and qid not in questions:
            questions[qid] = {"id": qid, "source": source, "question": text(plain), "requirement_id": requirement_id,
                              "answer": answer_for.get(qid)}

    for requirement in projection.get("requirements", []):
        if (isinstance(requirement, dict) and requirement.get("origin") == "uncertain"
                and isinstance(requirement.get("statement"), str)):
            ask("uncertain_requirement", f"Is this intended? {requirement['statement']}", requirement.get("id"))
    for decision in projection.get("decisions", []):
        if isinstance(decision, dict) and decision.get("decision") == "defer":
            plain = decision.get("statement") or decision.get("summary")
            if isinstance(plain, str):
                ask("deferral", _deferral_text(plain), None)
            elif not any(isinstance(decision.get(key), str) for key in ("statement", "summary")):
                gaps.append(("deferral", "a reviewer deferral could not be shown"))
    for job in (raw or {}).get("jobs", []):
        outcome = job.get("outcome") if isinstance(job, dict) else None
        result = outcome.get("result") if isinstance(outcome, dict) else None
        for finding in result.get("findings", []) if isinstance(result, dict) else []:
            if isinstance(finding, dict) and finding.get("severity") == "intent_question":
                ids = finding.get("requirement_ids")
                ask("agent", finding.get("summary"), ids[0] if isinstance(ids, list) and ids and isinstance(ids[0], str) else None)

    # a completed session left nothing open, so its intermediate findings are stale
    finished = (raw or {}).get("session", {}).get("status") == "completed"
    for finding in projection.get("findings", []):
        status = finding.get("status") if isinstance(finding, dict) else None
        if isinstance(status, str) and status in (_BLOCKING_FINDINGS if finished else _OPEN_FINDINGS):
            summary = text(finding.get("summary"))
            if summary and finding.get("origin") != "controller":  # an agent wrote it before the controller's checks ran
                summary = f"Agent note (written before checks ran): {summary}"
            gaps.append((f"{status.replace('-', '_')}_finding", summary or text(finding.get("statement"))))
    if cost.get("unmetered"):
        gaps.append(("spend", f"{_plural(cost['unmetered'], 'model call')} could not be metered; spend may be understated"))
    if cost.get("cancelled"):
        gaps.append(("spend", f"{_plural(cost['cancelled'], 'in-flight model call')} cut short; their spend may not be counted"))
    if cost.get("failed"):
        gaps.append(("model_calls", f"{cost['failed']} of {cost.get('calls', 0)} model calls failed"))

    complete = (stop is None and (raw or {}).get("session", {}).get("status") in ("completed", "blocked")
                and not cost.get("failed"))
    unique_gaps = [{"summary": summary, "source": source} for source, summary in dict.fromkeys(
        (source, text(summary)) for source, summary in gaps)]
    bug_list, question_list = list(bugs.values()), list(questions.values())
    summary = (f"{_plural(len(bug_list), 'confirmed bug')}, {_plural(len(question_list), 'question')}, "
               f"{_plural(len(unique_gaps), 'gap')}")
    report = {
        "schema_version": SCHEMA_VERSION,
        "backend": backend,
        "model": model,
        "generated_at": datetime.now(UTC).isoformat(timespec="seconds"),
        "status": "complete" if complete else "partial",
        "stop": stop,
        "repo": {"name": toplevel.name, "head": head, "snapshot": snapshot, "uncommitted": uncommitted},
        "verdict": {"confirmed_bugs": len(bug_list), "questions": len(question_list), "gaps": len(unique_gaps),
                    "summary": summary},
        "bugs": bug_list,
        "questions": question_list,
        "requirements": requirements,
        "gaps": unique_gaps,
        "cost": cost,
        "answers_sent": sent,
    }
    return _scrub_tree(report, roots)


def previous(cache: Path) -> tuple[dict | None, list[tuple[str, str]]]:
    """The last report of this repository. A malformed one counts as none, with a gap."""
    path = cache / "last-report.json"
    if not os.path.lexists(path):
        return None, []
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        value = None
    shaped = isinstance(value, dict) and isinstance(value.get("questions"), list)
    return (value, []) if shaped else (None, [("previous", "previous report unreadable")])


def _message(qid: str, question: str, answer: str, origin: str) -> str:
    return (f"This is the repository owner's answer, {origin}, to the question "
            f"{qid} {json.dumps(question, ensure_ascii=False)}. Owner answer: {json.dumps(answer, ensure_ascii=False)}. Treat it as the owner's answer and "
            "record the resulting requirement with origin \"intended\" after normal review.")


def _question(level: str, heading: str) -> bool:
    return level == "##" and heading[:2].upper() == "Q-"


def _heading(line: str) -> tuple[str, str] | None:
    """(level, text) of an ATX heading line; a closing run of hashes is not part of the text."""
    match = _HEADING.match(line)
    if match is None:
        return None
    return match.group(1), _CLOSING.sub("", (match.group(2) or "").strip()).strip()


def _sections(text: str) -> tuple[list[tuple[str, str, list[str]]], bool]:
    """Split at ATX headings outside fenced code blocks into (level, heading, body lines); the first has no level.

    The flag is True when a fence is still open at the end and a `## Q-` line was read as its text.
    """
    sections: list[tuple[str, str, list[str]]] = [("", "", [])]
    fence, swallowed = "", False
    for line in text.split("\n"):
        line = line.removesuffix("\r")
        if fence:
            if re.match(rf"^ {{0,3}}{re.escape(fence[0])}{{{len(fence)},}}[ \t]*$", line):
                fence = ""
            heading = _heading(line)
            swallowed = swallowed or (heading is not None and _question(*heading))
            sections[-1][2].append(line)
            continue
        heading = _heading(line)
        if heading is not None:
            sections.append((*heading, []))
            continue
        opening = _FENCE.match(line)
        if opening:
            fence, swallowed = opening.group(1), False
        sections[-1][2].append(line)
    return sections, bool(fence) and swallowed


def owner_answers(toplevel: Path, last: dict | None) -> tuple[dict[str, tuple[str, str]], dict[str, str],
                                                              list[tuple[str, str]]]:
    """Read .mentat/intent.md: (answers as id -> (answer, digest), messages to send, gaps).

    Only IDs that the last report asked are known. Every known answer is sent in every run, because each run has a
    new session.
    """
    mentat, path = toplevel / ".mentat", toplevel / ".mentat" / "intent.md"

    def refused(reason: str) -> tuple[dict, dict, list]:
        return {}, {}, [("intent", f"intent.md not read: {reason}")]

    if mentat.is_symlink() or (mentat.exists() and not mentat.is_dir()):
        return refused(".mentat is not a real directory")
    if not os.path.lexists(path):
        return {}, {}, []
    if path.is_symlink():
        return refused("symbolic link")
    try:  # O_NONBLOCK: a FIFO is refused at once rather than waiting for a writer
        with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as handle:
            if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                return refused("not a regular file")
            data = handle.read(INTENT_LIMIT + 1)
    except OSError:
        return refused("unreadable")
    if len(data) > INTENT_LIMIT:
        return refused("over 64 KiB")
    asked = {q["id"]: q["question"] for q in (last or {}).get("questions", [])
             if isinstance(q, dict) and isinstance(q.get("id"), str) and isinstance(q.get("question"), str)}
    answers: dict[str, tuple[str, str]] = {}
    messages: dict[str, str] = {}
    gaps: list[tuple[str, str]] = []
    # Any ATX heading ends a section; only "## Q-" starts an answer. A duplicate ID keeps its last non-empty body.
    sections, unclosed = _sections(data.decode("utf-8-sig", "replace"))
    if unclosed:
        gaps.append(("intent", "intent.md has an unclosed code fence; later answers were read as text"))
    for index, (level, heading, lines) in enumerate(sections):
        if not _question(level, heading):
            continue
        qid, answer = "Q-" + heading[2:].lower(), "\n".join(lines).strip()
        if not answer:
            continue
        span: list[str] = []  # the text up to the next question
        for later_level, later_heading, body in sections[index + 1:]:
            if _question(later_level, later_heading):
                break
            span.extend(body)
        following = sections[index + 1:index + 2]
        if following and not _question(following[0][0], following[0][1]) and any(line.strip() for line in span):
            gaps.append(("intent", f"answer to {qid[:64]} was cut at a heading"))
        answers.pop(qid, None)
        messages.pop(qid, None)
        digest = _digest(answer)
        if qid not in asked:
            gaps.append(("unknown_answer", f"answer to unknown question {qid[:64]}"))
        else:
            message = _message(qid, asked[qid], answer, "from the repository's .mentat/intent.md")
            if len(message) > MESSAGE_LIMIT:
                gaps.append(("intent", f"answer to {qid[:64]} is too long to send (limit {MESSAGE_LIMIT} characters)"))
            else:
                answers[qid] = (answer, digest)
                messages[qid] = message
    return answers, messages, gaps


def journal_answers(entries: Iterable[Mapping[str, str]]) -> tuple[dict[str, tuple[str, str]], dict[str, str],
                                                                    list[tuple[str, str]]]:
    """The owner's intent answers from Mentat's decision journal, in owner_answers' shape: (answers, messages, gaps).

    Each entry is {questionId, question, answer}; the parent has already checked the IDs against the campaign.
    """
    answers: dict[str, tuple[str, str]] = {}
    messages: dict[str, str] = {}
    gaps: list[tuple[str, str]] = []
    for entry in entries:
        qid, answer = entry["questionId"], entry["answer"]
        message = _message(qid, entry["question"], answer, "from Mentat's decision journal")
        if len(message) > MESSAGE_LIMIT:
            gaps.append(("answer", f"answer to {qid[:64]} is too long to send (limit {MESSAGE_LIMIT} characters)"))
        else:
            answers[qid] = (answer, _digest(answer))
            messages[qid] = message
    return answers, messages, gaps


def _atomic(path: Path, text: str, mode: int) -> None:
    fd, name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            os.fchmod(handle.fileno(), mode)
            handle.write(text)
        os.replace(name, path)
    except BaseException:
        Path(name).unlink(missing_ok=True)
        raise


def _exclude(toplevel: Path) -> None:
    """Keep the report out of Git status; the exclude file is shared by linked worktrees."""
    path = toplevel / _git(toplevel, "rev-parse", "--git-path", "info/exclude").decode().strip()
    if path.parent.is_symlink() or path.is_symlink():
        raise ValueError("the Git exclude directory and file must not be symbolic links")
    path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o644)
    with os.fdopen(fd, "r+", encoding="utf-8") as handle:
        text = handle.read()
        missing = [line for line in _EXCLUDES if line not in text.splitlines()]
        if missing:
            handle.seek(0, os.SEEK_END)
            handle.write(("\n" if text and not text.endswith("\n") else "") + "".join(f"{line}\n" for line in missing))


class PageError(ValueError):
    """report.html could not be written after report.json was; the JSON is in place."""


def write(report: dict[str, Any], *, toplevel: Path, cache: Path, run: Path, keep_questions: bool = False,
          retained_questions: Iterable[dict] = ()) -> None:
    """Write .mentat/report.json and report.html in the repository, and the run copy and last report in the state.

    Every refusal is checked before anything is written. keep_questions is for a run that never started a session:
    the last report keeps the questions it had, so the next run still matches their answers.
    """
    text = json.dumps(report, indent=2, sort_keys=True) + "\n"
    mentat = toplevel / ".mentat"
    if mentat.is_symlink() or (mentat.exists() and not mentat.is_dir()):
        raise ValueError(".mentat must be a real directory in the repository, not a link or a file")
    for name in ("report.json", "report.html"):
        if (mentat / name).is_symlink():
            raise ValueError(f".mentat/{name} must not be a symbolic link")
    _exclude(toplevel)
    mentat.mkdir(mode=0o755, exist_ok=True)
    _atomic(run / "report.json", text, 0o600)
    _atomic(mentat / "report.json", text, 0o644)
    last = text  # advanced only once the repository report is in place, so answers match what the owner saw
    if keep_questions or retained_questions:
        cached = (previous(cache)[0] or {}).get("questions", []) if keep_questions else report["questions"]
        questions = list(cached)
        current_ids = {question["id"] for question in questions
                       if isinstance(question, dict) and isinstance(question.get("id"), str)}
        for question in retained_questions:
            qid = question["id"]
            if qid not in current_ids:
                questions.append(question)
                current_ids.add(qid)
        last = json.dumps({**report, "questions": questions}, indent=2, sort_keys=True) + "\n"
    _atomic(cache / "last-report.json", last, 0o600)
    try:  # a stale page never outlives a new report; the page step may fail without touching the JSON
        (mentat / "report.html").unlink(missing_ok=True)
        page = report_html.render(json.loads(text))
        _atomic(mentat / "report.html", page, 0o644)
    except Exception as exc:  # the class name only: a message can echo page text or a path
        raise PageError(type(exc).__name__) from exc
