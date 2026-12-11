"""Decision journal reads: the chain rules and request IDs.

Every decision is one line of STATE/decisions/journal.jsonl. A line is valid only when it is the canonical
JSON of its entry, its digest is correct, and the chain of sequence numbers, previous digests and request
IDs holds. A malformed journal blocks every decision. The journal is kind-agnostic: a kind names what was
decided, and its subject is any JSON object whose digest the entry records. This module only reads;
decision_store.py is the only writer.
"""

import fcntl
import os
import re
import stat
from datetime import datetime, timedelta
from pathlib import Path

from .canonical import decode_json, digest, json_bytes

ACTORS = frozenset({"cli_tty", "duke_local_operator"})
GENESIS = "0" * 64
JOURNAL = "journal.jsonl"
_KIND = re.compile(r"[a-z][a-z0-9._-]{0,63}")
_CHOICE = re.compile(r"[a-z][a-z0-9_-]{0,63}")
_REQUEST_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
_ENTRY_KEYS = {
    "seq",
    "prev",
    "at",
    "kind",
    "subject",
    "subjectDigest",
    "choice",
    "requestId",
    "actor",
    "digest",
}


class DecisionError(ValueError):
    """A refused decision. code is the wire error code: invalid_request, conflict, stale, not_found or internal."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def check_request_id(value) -> str:
    if not isinstance(value, str) or not _REQUEST_ID.fullmatch(value):
        raise ValueError("Invalid requestId")
    return value


def directory(state: Path) -> Path:
    return state / "decisions"


def digest_of(entry: dict) -> str:
    """The digest that names an entry: sha256 of its canonical JSON without the digest field."""
    return digest(json_bytes({key: value for key, value in entry.items() if key != "digest"}))


def parse(line: bytes) -> dict:
    """Decode one journal line and refuse anything that is not exactly the canonical entry."""
    entry = decode_json(line, limit=None)
    if not isinstance(entry, dict) or json_bytes(entry) != line:
        raise ValueError("line is not canonical JSON")
    if set(entry) != _ENTRY_KEYS:
        raise ValueError("unexpected entry keys")
    if not isinstance(entry["kind"], str) or not _KIND.fullmatch(entry["kind"]):
        raise ValueError("invalid kind")
    if not isinstance(entry["choice"], str) or not _CHOICE.fullmatch(entry["choice"]):
        raise ValueError("invalid choice")
    if type(entry["seq"]) is not int or not isinstance(entry["prev"], str):
        raise ValueError("invalid sequence or previous hash")
    stamp = datetime.fromisoformat(entry["at"])
    if stamp.utcoffset() != timedelta(0):
        raise ValueError("time is not UTC")
    if entry["actor"] not in ACTORS:
        raise ValueError("unknown actor")
    check_request_id(entry["requestId"])
    if not isinstance(entry["subject"], dict):
        raise ValueError("subject must be an object")
    if entry["subjectDigest"] != digest(json_bytes(entry["subject"])):
        raise ValueError("subject digest mismatch")
    if entry["digest"] != digest_of(entry):
        raise ValueError("entry digest mismatch")
    return entry


class Chain:
    """Checks entries in order against the chain rules. The reader and the writer both run it."""

    def __init__(self):
        self.count = 0
        self.prev = GENESIS
        self.request_ids = set()

    def check(self, entry: dict) -> None:
        """Raise ValueError unless entry may follow the entries already checked, then record it."""
        if entry["seq"] != self.count + 1 or entry["prev"] != self.prev:
            raise ValueError("sequence or chain broken")
        if entry["requestId"] in self.request_ids:
            raise ValueError("Request ID already used for another decision")
        self.count += 1
        self.prev = entry["digest"]
        self.request_ids.add(entry["requestId"])


def read_journal(data: bytes) -> tuple[list[dict], int, Chain]:
    """Check the journal's bytes. Return the entries, the length through the last newline and the chain they end in.

    A final line that does not parse is a write that never completed: it is not an entry, and the next append cuts it
    off. A final line that parses lost only its newline, so it is altered data: it blocks the journal and is never cut.
    """
    lines = data.split(b"\n")
    tail = lines.pop()  # the bytes after the last newline; empty when the journal ends with one
    entries, chain = [], Chain()
    for line in lines:
        try:
            entry = parse(line + b"\n")
            chain.check(entry)
        except (ValueError, TypeError, KeyError) as exc:
            raise ValueError(
                f"Decision journal is invalid at entry {chain.count + 1}: {exc}"
            ) from None
        entries.append(entry)
    if not tail:
        return entries, len(data), chain
    try:
        decode_json(tail, limit=None)
    except ValueError:
        return entries, len(data) - len(tail), chain
    raise ValueError(
        f"Decision journal is invalid at entry {chain.count + 1}: the final entry has no newline"
    )


def read(state: Path) -> list[dict]:
    """Return every entry after validating the whole chain. An absent journal is empty."""
    try:
        fd = os.open(directory(state) / JOURNAL, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return []
    except OSError as exc:
        raise ValueError("Decision journal is unreadable") from exc
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("Decision journal is not a regular file")
        fcntl.flock(stream, fcntl.LOCK_SH)  # waits for an append in progress
        entries, _, _ = read_journal(stream.read())
    return entries


def find(entries: list[dict], request_id: str) -> dict | None:
    return next((entry for entry in entries if entry["requestId"] == request_id), None)
