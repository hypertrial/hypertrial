"""One audit's directory: content-addressed records, an event journal, head pointers and a staleness index.

Layout under <state>/audits/<audit id>/: records/<digest>.json (canonical JSON; the digest is the SHA-256 of those bytes),
events.jsonl (append-only), head.json (the current pointers) and stale.json (digests downstream of a changed input).
Records are never rewritten. Every file is created with owner-only permissions and written atomically.
"""

import os
from collections import deque
from datetime import UTC, datetime
from pathlib import Path

from pydantic import BaseModel, ConfigDict

from ..canonical import decode_json, digest, json_bytes
from ..state import durable_directory, state_directory, sync_directory, write_record
from .records import DIGEST, ID, Audit, CasVersion, Digest, Event, FasVersion, Head, Record, Report

AUDITS = "audits"
RECORDS = "records"
EVENTS = "events.jsonl"
HEAD = "head.json"
STALE = "stale.json"
MAX_RECORD = 16_000_000  # bytes; a report can hold many rows


class _StaleIndex(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    digests: list[Digest]


class Store:
    """One audit's directory. Use create() for a new audit and open() for an existing one."""

    def __init__(self, path: Path) -> None:
        self.path = path

    @classmethod
    def create(cls, state: Path, audit: Audit) -> "Store":
        path = state_directory(state) / AUDITS / audit.id
        if path.exists():
            raise FileExistsError(f"audit already exists: {audit.id}")
        durable_directory(path / RECORDS)
        store = cls(path)
        audit_digest = store.put(audit)
        store.record_event("created", audit_digest)
        store.set_head(audit=audit_digest)
        return store

    @classmethod
    def open(cls, state: Path, audit_id: str) -> "Store":
        if not ID.fullmatch(audit_id):
            raise ValueError(f"invalid audit ID: {audit_id!r}")
        path = state_directory(state, create=False) / AUDITS / audit_id
        if not path.is_dir():
            raise FileNotFoundError(f"no audit: {audit_id}")
        return cls(path)

    def put(self, record: Record) -> str:
        """Store a record and return its digest. Every digest it depends on must already be stored."""
        data = json_bytes(record.model_dump(mode="json"))
        name = digest(data)
        for dependency in getattr(record, "depends", []):
            if not self._file(dependency).is_file():
                raise ValueError(f"record depends on an unknown digest: {dependency}")
        if not self._file(name).exists():
            write_record(self._file(name), data)
        return name

    def get[T: Record](self, record_digest: str, kind: type[T]) -> T:
        """Load a record as `kind`. Raises FileNotFoundError for an unknown digest and ValueError when the content
        does not match its digest or does not validate."""
        return kind.model_validate(decode_json(self._read(record_digest), limit=MAX_RECORD))

    def head(self) -> Head:
        return Head.model_validate(decode_json((self.path / HEAD).read_bytes()))

    def set_head(
        self,
        *,
        audit: str | None = None,
        cas: str | None = None,
        fas: str | None = None,
        report: str | None = None,
    ) -> Head:
        """Move the named pointers; a pointer passed as None keeps its current value."""
        current = self.head().model_dump() if (self.path / HEAD).exists() else {}
        changes = {"audit": audit, "cas": cas, "fas": fas, "report": report}
        head = Head.model_validate(
            {**current, **{k: v for k, v in changes.items() if v is not None}}
        )
        self.get(head.audit, Audit)
        for pointer, kind in (
            (head.cas, CasVersion),
            (head.fas, FasVersion),
            (head.report, Report),
        ):
            if pointer is not None:
                self.get(pointer, kind)
        write_record(self.path / HEAD, json_bytes(head.model_dump(mode="json")))
        return head

    def record_event(self, kind: str, record_digest: str = "", note: str = "") -> Event:
        event = Event(at=datetime.now(UTC), kind=kind, record=record_digest, note=note)
        line = json_bytes(event.model_dump(mode="json"))
        fd = os.open(
            self.path / EVENTS, os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW, 0o600
        )
        try:
            view = memoryview(line)
            while view:
                view = view[os.write(fd, view) :]
            os.fsync(fd)
        finally:
            os.close(fd)
        sync_directory(self.path)
        return event

    def events(self) -> list[Event]:
        try:
            data = (self.path / EVENTS).read_bytes()
        except FileNotFoundError:
            return []
        lines = data.split(b"\n")
        if (
            lines.pop()
        ):  # the journal ends with a newline; anything after the last one is a torn write
            raise ValueError("event journal ends in a partial line")
        events = []
        for line in lines:
            event = Event.model_validate(decode_json(line))
            if json_bytes(event.model_dump(mode="json")) != line + b"\n":
                raise ValueError("event journal line is not canonical")
            events.append(event)
        return events

    def stale(self) -> frozenset[str]:
        try:
            data = (self.path / STALE).read_bytes()
        except FileNotFoundError:
            return frozenset()
        return frozenset(_StaleIndex.model_validate(decode_json(data)).digests)

    def mark_stale(self, record_digest: str) -> set[str]:
        """Mark every record downstream of `record_digest` stale and return the digests newly marked.

        The input itself is not marked: it is the changed cause, and its dependents are what go stale.
        """
        self._read(record_digest)
        dependents: dict[str, list[str]] = {}
        for name in self._names():
            for dependency in decode_json(self._read(name), limit=MAX_RECORD).get("depends", []):
                dependents.setdefault(dependency, []).append(name)
        reached: set[str] = set()
        pending = deque([record_digest])
        while pending:
            for child in dependents.get(pending.popleft(), []):
                if child not in reached:
                    reached.add(child)
                    pending.append(child)
        already = self.stale()
        fresh = reached - already
        if fresh:
            index = _StaleIndex(digests=sorted(already | fresh))
            write_record(self.path / STALE, json_bytes(index.model_dump(mode="json")))
        return fresh

    def _file(self, record_digest: str) -> Path:
        if not DIGEST.fullmatch(record_digest):
            raise ValueError(f"invalid record digest: {record_digest!r}")
        return self.path / RECORDS / f"{record_digest}.json"

    def _read(self, record_digest: str) -> bytes:
        data = self._file(record_digest).read_bytes()
        if digest(data) != record_digest:
            raise ValueError(f"record content does not match its digest: {record_digest}")
        return data

    def _names(self) -> list[str]:
        return sorted(
            path.stem
            for path in (self.path / RECORDS).glob("*.json")
            if DIGEST.fullmatch(path.stem)
        )


def list_audits(state: Path) -> list[str]:
    """Audit IDs with a head pointer, sorted."""
    audits = state_directory(state, create=False) / AUDITS
    if not audits.is_dir():
        return []
    return sorted(
        path.name
        for path in audits.iterdir()
        if ID.fullmatch(path.name) and (path / HEAD).is_file()
    )
