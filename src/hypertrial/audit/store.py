"""One audit's directory: content-addressed records, an event journal, head pointers and a staleness index.

Layout under <state>/audits/<audit id>/: records/<digest>.json (canonical JSON; the digest is the SHA-256 of those bytes),
events.jsonl (append-only), head.json (the current pointers) and stale.json (digests downstream of a changed input).
Records are never rewritten. Every file is created with owner-only permissions and written atomically.
"""

import os
import secrets
import shutil
import threading
from collections import deque
from collections.abc import Iterable
from datetime import UTC, datetime
from pathlib import Path

from pydantic import BaseModel, ConfigDict

from ..canonical import decode_json, digest, json_bytes
from ..state import durable_directory, full_sync, state_directory, sync_directory, write_record
from .records import (
    DIGEST,
    ID,
    Assumption,
    Audit,
    CasVersion,
    Check,
    Claim,
    Digest,
    Event,
    FasVersion,
    Finding,
    FindingState,
    Gap,
    Guidance,
    Handoff,
    Head,
    Inventory,
    MutationControl,
    MutationRun,
    Obligation,
    Proposal,
    Record,
    RelationBody,
    Replay,
    Report,
    ReportState,
    RunRecord,
    Verdict,
)

AUDITS = "audits"
RECORDS = "records"
EVENTS = "events.jsonl"
HEAD = "head.json"
STALE = "stale.json"
REPLAY = (
    "replay"  # the journal's event kind for a replay of a run; the event's record is the Replay
)
MAX_RECORD = 16_000_000  # bytes; a report can hold many rows
# Head pointers and the record kind each must name. The audit pointer is always set.
POINTERS = (
    ("audit", Audit),
    ("cas", CasVersion),
    ("fas", FasVersion),
    ("report", Report),
    ("approved_cas", CasVersion),
)


class _StaleIndex(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    digests: list[Digest]


def _distinct(values: Iterable[str], what: str) -> None:
    listed = list(values)
    if len(set(listed)) != len(listed):
        raise ValueError(f"duplicate {what}")


def _within(names: Iterable[str], known: set[str], what: str) -> None:
    unknown = sorted(set(names) - known)
    if unknown:
        raise ValueError(f"{what} names {unknown}, which this version does not contain")


def _ref(obligation: Obligation) -> str:
    return f"{obligation.id}@{obligation.version}"


def _parse_events(data: bytes) -> tuple[list[Event], int]:
    """The events, and the length of the journal through the last one. A final line that parses but lost its newline is
    kept, since it may record a paid call; an unparseable final line is a torn write, which the next event cuts off."""
    lines = data.split(b"\n")
    tail = lines.pop()
    events = []
    for line in lines:
        event = Event.model_validate(decode_json(line))
        if json_bytes(event.model_dump(mode="json")) != line + b"\n":
            raise ValueError("event journal line is not canonical")
        events.append(event)
    if not tail:
        return events, len(data)
    try:
        event = Event.model_validate(decode_json(tail))
        if json_bytes(event.model_dump(mode="json")) != tail + b"\n":
            raise ValueError("event journal line is not canonical")
    except ValueError:
        return events, len(data) - len(tail)
    return [*events, event], len(data)


class Store:
    """One audit's directory. Use create() for a new audit and open() for an existing one."""

    def __init__(self, path: Path) -> None:
        self.path = path
        # The journal as this Store last left it: (inode, size). record_event trusts it only while the file still matches.
        self._journal: tuple[int, int] | None = None
        self._journal_lock = threading.Lock()
        # Records are content-addressed, so a digest's depends never changes: (stat key, depends) by digest.
        self._depends: dict[str, tuple[tuple[int, int, int, int], list[str]]] = {}

    @classmethod
    def create(cls, state: Path, audit: Audit) -> "Store":
        """Build the audit's directory under a staging name, then rename it into place."""
        if not ID.fullmatch(audit.id):
            raise ValueError(f"invalid audit ID: {audit.id!r}")
        audits = state_directory(state) / AUDITS
        final = audits / audit.id
        if final.exists():
            raise FileExistsError(f"audit already exists: {audit.id}")
        staging = (
            audits / f".create-{secrets.token_hex(8)}"
        )  # not an audit ID, so list_audits skips it
        durable_directory(staging / RECORDS)
        try:
            store = cls(staging)
            audit_digest = store.put(audit)
            store.record_event("created", audit_digest)
            store.set_head(audit=audit_digest)
            if final.exists():
                raise FileExistsError(f"audit already exists: {audit.id}")
            staging.rename(final)
        except BaseException:
            shutil.rmtree(staging, ignore_errors=True)
            raise
        sync_directory(audits)
        return cls(final)

    def delete(self) -> None:
        """Remove the audit's directory. The caller refuses a live run and a published report first. The directory is
        renamed out of the listing before it is removed, so an interrupted removal leaves no half-deleted audit listed."""
        hidden = self.path.with_name(
            f".delete-{secrets.token_hex(8)}"
        )  # not an audit ID, so list_audits skips it
        os.rename(self.path, hidden)
        sync_directory(self.path.parent)
        shutil.rmtree(hidden)

    @classmethod
    def open(cls, state: Path, audit_id: str) -> "Store":
        if not ID.fullmatch(audit_id):
            raise ValueError(f"invalid audit ID: {audit_id!r}")
        path = state_directory(state, create=False) / AUDITS / audit_id
        if not path.is_dir():
            raise FileNotFoundError(f"no audit: {audit_id}")
        return cls(path)

    def put(self, record: Record) -> str:
        """Store a record and return its digest.

        The record's dependencies must already be stored, be the kinds the record rests on, and agree with
        the record's own names (see _verify). Nothing is written when a check fails.
        """
        data = json_bytes(record.model_dump(mode="json"))
        name = digest(data)
        self._verify(record)
        if not self.has(name):
            write_record(self._file(name), data)
        return name

    def has(self, record_digest: str) -> bool:
        return self._file(record_digest).exists()

    def torn_tail(self) -> bool:
        """True when the journal ends in a torn write. events() ignores it and record_event cuts it off."""
        try:
            data = (self.path / EVENTS).read_bytes()
        except FileNotFoundError:
            return False
        return _parse_events(data)[1] < len(data)

    def get[T: Record](self, record_digest: str, kind: type[T]) -> T:
        """Load a record as `kind`. Raises FileNotFoundError for an unknown digest and ValueError when the content
        does not match its digest or does not validate."""
        return kind.model_validate(decode_json(self._read(record_digest), limit=MAX_RECORD))

    def read_json(self, record_digest: str) -> dict:
        """The raw record as a JSON object, after the digest check. Raises FileNotFoundError for an unknown digest
        and ValueError when the content does not match its digest or is not a JSON object."""
        value = decode_json(self._read(record_digest), limit=MAX_RECORD)
        if not isinstance(value, dict):
            raise ValueError(f"record is not a JSON object: {record_digest}")
        return value

    def head(self) -> Head:
        """The current pointers. Raises FileNotFoundError when a pointer names a record that is not stored."""
        head = Head.model_validate(decode_json((self.path / HEAD).read_bytes()))
        self._check_pointers(head)
        return head

    def set_head(
        self,
        *,
        audit: str | None = None,
        cas: str | None = None,
        fas: str | None = None,
        report: str | None = None,
        approved_cas: str | None = None,
    ) -> Head:
        """Move the named pointers; a pointer passed as None keeps its current value."""
        current = self.head().model_dump() if (self.path / HEAD).exists() else {}
        changes = {
            "audit": audit,
            "cas": cas,
            "fas": fas,
            "report": report,
            "approved_cas": approved_cas,
        }
        head = Head.model_validate(
            {**current, **{k: v for k, v in changes.items() if v is not None}}
        )
        self._check_pointers(head)
        write_record(self.path / HEAD, json_bytes(head.model_dump(mode="json")))
        if cas is not None and current.get("cas") != cas:
            self.record_event("cas.head", cas)
        return head

    def record_event(self, kind: str, record_digest: str = "", note: str = "") -> Event:
        event = Event(at=datetime.now(UTC), kind=kind, record=record_digest, note=note)
        line = json_bytes(event.model_dump(mode="json"))
        with self._journal_lock:
            fd = os.open(self.path / EVENTS, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
            try:
                status = os.fstat(fd)
                # Precondition: every event writer holds run_lock (engine.py), so an unchanged journal was not written by another run. _journal_lock only orders threads sharing this Store.
                known = self._journal == (status.st_ino, status.st_size)
                self._journal = None
                if known:
                    committed, terminator = status.st_size, b""
                else:
                    os.lseek(fd, 0, os.SEEK_SET)
                    data = b"".join(iter(lambda: os.read(fd, 65536), b""))
                    # A torn final line from an interrupted write is cut off; a complete one that lost its newline is terminated.
                    _, committed = _parse_events(data)
                    os.ftruncate(fd, committed)
                    terminator = (
                        b"\n" if committed and not data[:committed].endswith(b"\n") else b""
                    )
                os.lseek(fd, committed, os.SEEK_SET)
                view = memoryview(terminator + line)
                while view:
                    view = view[os.write(fd, view) :]
                full_sync(fd)
            finally:
                os.close(fd)
            # Only the full path can have created the file, so only it makes the directory entry durable: an append onto this
            # Store's own last write changes the file's data and size, never a directory entry.
            if not known:
                sync_directory(self.path)
            self._journal = (status.st_ino, committed + len(terminator) + len(line))
        return event

    def events(self) -> list[Event]:
        try:
            data = (self.path / EVENTS).read_bytes()
        except FileNotFoundError:
            return []
        return _parse_events(data)[0]

    def replays(self) -> list[tuple[str, Replay]]:
        """Every stored replay, newest last. A replay made again with the same content is listed at its latest event."""
        ordered: dict[str, None] = {}
        for event in self.events():
            if event.kind == REPLAY:
                ordered.pop(event.record, None)
                ordered[event.record] = None
        return [(name, self.get(name, Replay)) for name in ordered]

    def stale(self) -> frozenset[str]:
        try:
            data = (self.path / STALE).read_bytes()
        except FileNotFoundError:
            return frozenset()
        return frozenset(_StaleIndex.model_validate(decode_json(data)).digests)

    def dependents(self) -> dict[str, list[str]]:
        """Each stored digest mapped to the digests of the records that list it in depends, in digest order."""
        dependents: dict[str, list[str]] = {}
        for name in self._names():
            # A record is read again only when its file has changed since it was last read and verified.
            info = self._file(name).stat()
            key = (info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)
            cached = self._depends.get(name)
            if cached is None or cached[0] != key:
                depends = decode_json(self._read(name), limit=MAX_RECORD).get("depends", [])
                cached = self._depends[name] = (key, depends)
            for dependency in cached[1]:
                dependents.setdefault(dependency, []).append(name)
        return dependents

    def mark_stale(self, record_digest: str) -> set[str]:
        """Mark every record downstream of `record_digest` stale and return the digests newly marked.

        The input itself is not marked: it is the changed cause, and its dependents are what go stale.
        """
        self._read(record_digest)
        dependents = self.dependents()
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

    def _verify(self, record: Record) -> None:
        """Check a record's dependencies against what they are and against the names the record states.

        Staleness walks `depends`, so the two must agree: a claim's obligation depends on exactly the claims it names,
        a check on exactly the obligations it names, a finding's obligation must be tested by one of its runs' checks,
        and a gap's ref must name one of its dependencies.
        """
        dependencies = getattr(record, "depends", [])
        _distinct(dependencies, "dependency digest")
        for dependency in dependencies:
            if not self._file(dependency).is_file():
                raise ValueError(f"record depends on an unknown digest: {dependency}")
        match record:
            case Assumption():
                for dependency in record.depends:
                    self._load(dependency, Assumption)
            case Claim():
                for assumption in record.assumptions:
                    self._load(assumption, Assumption)
            case CasVersion():
                ids = [self._load(claim, Claim).id for claim in record.claims]
                _distinct(ids, "claim ID")
                _distinct(
                    [self._load(assumption, Assumption).id for assumption in record.assumptions],
                    "assumption ID",
                )
                known = set(ids)
                assumed = set(record.assumptions)
                for claim in record.claims:
                    _within(self._load(claim, Claim).assumptions, assumed, "claim assumption")
                for coverage in record.coverage.values():
                    _within(coverage.claim_ids, known, "coverage")
                for intent in record.held:
                    _within(intent.affected_claim_ids, known, "held intent")
                for targets in record.merges.values():
                    _within(targets, known, "claim merge")
            case Obligation():
                named = {self._load(claim, Claim).id for claim in record.depends}
                if named != set(record.claim_ids):
                    raise ValueError("an obligation depends on exactly the claims it names")
            case FasVersion():
                self._load(record.cas, CasVersion)
                refs = {
                    _ref(self._load(obligation, Obligation)) for obligation in record.obligations
                }
                for targets in record.merges.values():
                    _within(targets, refs, "obligation merge")
            case Check():
                refs = {_ref(self._load(obligation, Obligation)) for obligation in record.depends}
                if refs != set(record.obligations):
                    raise ValueError("a check depends on exactly the obligations it names")
            case Proposal():
                for obligation in record.obligations:
                    self._load(obligation, Obligation)
                for check in record.checks:
                    self._load(check, Check)
            case MutationControl():
                for item in record.outcomes:
                    self._load(item.check, Check)
            case MutationRun():
                if not self._load(record.control, MutationControl).healthy:
                    raise ValueError("a mutation is compared with a healthy control")
                for item in record.outcomes:
                    self._load(item.check, Check)
            case RunRecord():
                check = self._load(record.check, Check)
                if isinstance(check.body, RelationBody) and record.pairs != check.body.equal:
                    raise ValueError("a relation run has the pairs its check names")
            case Finding():
                covered: set[str] = set()
                for run in record.runs:
                    covered.update(self._load(self._load(run, RunRecord).check, Check).obligations)
                if record.obligation not in covered:
                    raise ValueError(f"no check of the finding's runs tests {record.obligation}")
            case Guidance():
                finding = self._load(record.finding, Finding)
                if record.witness != (finding.reduced or finding.reproduction):
                    raise ValueError(
                        "guidance's witness is its finding's smallest reproduction or reproduction"
                    )
                if _ref(self._load(record.obligation, Obligation)) != finding.obligation:
                    raise ValueError("guidance is for the obligation its finding is on")
                if (
                    finding.state is not FindingState.CORROBORATED
                    or finding.verdict is not Verdict.CONTRADICTS
                ):
                    raise ValueError("guidance is for a corroborated contradiction")
            case Gap():
                known = set().union(*(self._keys(dependency) for dependency in record.depends))
                if record.ref not in known:
                    raise ValueError(f"gap ref {record.ref} is not one of its dependencies")
            case Replay():
                recorded = self._load(record.run, RunRecord)
                if record.replayed is not None and record.replayed.check != recorded.check:
                    raise ValueError("a replay runs the check its recorded run ran")
            case Handoff():
                self._load(record.inventory, Inventory)
                self._load(record.cas, CasVersion)
                self._load(record.fas, FasVersion)
            case Report():
                for finding in [*record.findings, *record.rejected]:
                    self._load(finding, Finding)
                for gap in record.gaps:
                    self._load(gap, Gap)
                self._load(record.cas, CasVersion)
                self._load(record.fas, FasVersion)
                for row in record.results:
                    for run in row.replay:
                        self._load(run, RunRecord)
                    for guidance in row.guidance:
                        self._load(guidance, Guidance)
                if record.frozen_digest is not None:
                    frozen = self._load(record.frozen_digest, Report)
                    if frozen.state is not ReportState.DRAFT:
                        raise ValueError("a published report freezes a draft report")
            case _:
                pass

    def _keys(self, dependency: str) -> set[str]:
        """The claim ID or obligation ref that a gap's dependency is known by; none for evidence, which a conflict gap names."""
        try:
            return {self._load(dependency, Claim).id}
        except ValueError:
            pass
        try:
            return {_ref(self._load(dependency, Obligation))}
        except ValueError:
            return set()

    def _load[T: Record](self, record_digest: str, kind: type[T]) -> T:
        """Load a dependency as `kind`, reporting a missing or wrong-kind record as a ValueError."""
        try:
            return self.get(record_digest, kind)
        except (OSError, ValueError) as exc:
            raise ValueError(f"{record_digest} is not a stored {kind.__name__}") from exc

    def _check_pointers(self, head: Head) -> None:
        for field, kind in POINTERS:
            pointer = getattr(head, field)
            if pointer is not None:
                self.get(pointer, kind)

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
