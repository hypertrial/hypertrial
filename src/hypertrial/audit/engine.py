"""The audit engine: the status state machine, the shared stop conditions, crash recovery and the Start node.

run() dispatches the audit's status to its step, persists the result with an event, and stops at a status that waits for a
person, at a terminal status, or when a stop condition holds the audit. A step is a function of its Context, so later nodes
register in the steps mapping without changing the loop. A step's return is checked against TRANSITIONS and the gates before
it is applied. meter.json beside the records holds what the records do not: spend, elapsed time, rounds used, the running
marker and the pinned inventory. The resume point is on the Audit record itself.
"""

import fcntl
import os
import secrets
import threading
from collections import Counter
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager, suppress
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from queue import SimpleQueue
from typing import Any, Literal, Protocol

from pydantic import AwareDatetime, BaseModel, ConfigDict, Field

from .. import decisions, gitio
from ..canonical import decode_json, digest, json_bytes
from ..runtime import git
from ..state import write_record
from . import inventory
from .agents import (
    MAX_PROMPT_BYTES,
    TASKS,
    TIMEOUT_SECONDS,
    AgentStop,
    Backend,
    OutOfTokens,
    Role,
    Settled,
    Source,
    build_prompt,
    parse_answer,
)
from .records import (
    RESUMABLE,
    AgentAnswer,
    Audit,
    AuditStatus,
    Budget,
    CasVersion,
    Digest,
    Event,
    FasVersion,
    Head,
    HoldAction,
    Inventory,
    InventoryItem,
    QualStatus,
    Record,
    Report,
    ReportState,
    Scope,
)
from .store import Store

METER = "meter.json"
LOCK = ".run.lock"  # in the audits directory: one run at a time per state directory
NO_PROGRESS_LIMIT = 2  # consecutive steps that record nothing new and use no round
STAGE_LIMIT = 10  # open obligations a budget hold lists by name; the rest are counted
START = "start"  # the Start node, which runs before any status step until the inventory is pinned
CANCELLED = "Cancelled by the user"
Loop = Literal["cas", "fas", "reentry", "ivl"]
LOOPS: Mapping[str, Loop] = {
    AuditStatus.DRAFTING_CAS: "cas",
    AuditStatus.DERIVING_FAS: "fas",
    AuditStatus.VERIFYING: "ivl",
}
# No step runs here: a person's turn, a finished audit, or a hold, which runs again only when the audit is resumed.
REST = frozenset(
    {
        AuditStatus.AWAITING_CAS_APPROVAL,
        AuditStatus.AWAITING_REVIEW,
        AuditStatus.PUBLISHED,
        AuditStatus.INCOMPLETE,
        AuditStatus.HELD,
    }
)
# The statuses a step may move to, keyed by the step that runs. Held, interrupted and incomplete are never step results.
# Approval moves an audit out of REST; no step runs there.
TRANSITIONS: Mapping[str, frozenset[AuditStatus]] = {
    START: frozenset({AuditStatus.DRAFTING_CAS}),
    AuditStatus.DRAFTING_CAS: frozenset(
        {AuditStatus.DRAFTING_CAS, AuditStatus.AWAITING_CAS_APPROVAL}
    ),
    AuditStatus.DERIVING_FAS: frozenset(
        {AuditStatus.DERIVING_FAS, AuditStatus.VERIFYING, AuditStatus.DRAFTING_CAS}
    ),
    AuditStatus.VERIFYING: frozenset(
        {
            AuditStatus.VERIFYING,
            AuditStatus.AWAITING_REVIEW,
            AuditStatus.DERIVING_FAS,  # a fidelity issue in the FAS returns to SCL
            AuditStatus.DRAFTING_CAS,  # a CAS issue goes through the amendment entry
        }
    ),
}
INVALID_TRANSITION = "Step returned an invalid transition"


class AuditBusy(RuntimeError):
    """Another audit run holds this state directory's run lock."""

    code = "conflict"  # the wire code the bridge reports

    def __init__(self, message: str, operation_id: str | None = None) -> None:
        super().__init__(message)
        self.operation_id = operation_id  # the running operation, when the bridge knows it


class Running(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    pid: int = Field(gt=0)
    since: AwareDatetime


class Meter(BaseModel):
    """The side state in meter.json. The engine rewrites it after every step, and before every status change."""

    model_config = ConfigDict(extra="forbid")
    spent: float = Field(default=0.0, ge=0)  # dollars, across every run of the audit
    elapsed: float = Field(default=0.0, ge=0)  # wall-clock seconds, across every run
    rounds: dict[Loop, int] = Field(
        default_factory=lambda: {"cas": 0, "fas": 0, "reentry": 0, "ivl": 0}
    )
    running: Running | None = (
        None  # set while a run is in progress; left set only when a run never returned
    )
    inventory: Digest | None = None  # the pinned Inventory record
    image: str | None = (
        None  # the target's runner image ID, prepared once for the verification loop
    )


def read_meter(store: Store) -> Meter:
    try:
        data = (store.path / METER).read_bytes()
    except FileNotFoundError:
        return Meter()
    return Meter.model_validate(decode_json(data))


def _write_meter(store: Store, meter: Meter) -> None:
    write_record(store.path / METER, json_bytes(meter.model_dump(mode="json")))


class Approvals(Protocol):
    """Human decisions the gates check. A decision is recorded once and stays committed."""

    def has_approval(self, kind: str, digest: str) -> bool: ...


# The choice a decision of each kind journals: an approval of a CAS, or the completion of a review of a report.
DECISION_CHOICES = {"cas.approval": "approve", "review.complete": "complete"}


class JournalApprovals:
    """Decisions from the decision journal. A decision's subject names its audit and the digest it is about."""

    def __init__(self, state: Path, audit_id: str) -> None:
        self._state = state
        self._audit_id = audit_id

    def has_approval(self, kind: str, digest: str) -> bool:
        return any(
            entry["kind"] == kind
            and entry["choice"] == DECISION_CHOICES.get(kind)
            and entry["subject"] == {"auditId": self._audit_id, "digest": digest}
            for entry in decisions.read(self._state)
        )


def loop_of(status: str, meter: Meter) -> Loop | None:
    """The loop a status's round counts toward. Once verification has used a round, a CAS or FAS round is a re-entry."""
    loop = LOOPS.get(status)
    return "reentry" if loop in ("cas", "fas") and meter.rounds["ivl"] > 0 else loop


def _round_cap(budget: Budget, loop: Loop) -> int:
    return budget.ivl_rounds if loop == "ivl" else budget.scl_rounds


LOOP_NAMES: dict[Loop, str] = {
    "cas": "Claims",
    "fas": "Obligations",
    "reentry": "Specification re-entry",
    "ivl": "Verification",
}


def _cap_reason(loop: Loop, cap: int) -> str:
    return f"{LOOP_NAMES[loop]} round limit reached: {cap} rounds used"


def _note(text: str) -> dict[str, Any]:
    try:
        value = decode_json(text)
    except ValueError:
        return {}
    return value if isinstance(value, dict) else {}


CallKey = tuple[str, str, str, str]  # role, task, prompt digest, schema digest


class CallIndex:
    """The agent calls a step attempt may replay: the answers journaled since the last committed step, each under its role,
    task, prompt and schema digests. Also why each call of the audit that ran out of tokens failed. Built once per run from the journal, then kept current as calls settle."""

    def __init__(self, store: Store) -> None:
        self._answers: list[tuple[CallKey, str]] = []
        # Kept across steps: the same prompt would run out again.
        self.out_of_tokens: dict[CallKey, str] = {}
        for event in store.events():
            if event.kind == "step":
                self.reset()
            elif event.kind == "agent.call":
                note = _note(event.note)
                if note.get("out_of_tokens"):
                    self.out_of_tokens[_call_key(note)] = str(note.get("error"))
                elif event.record and note.get("status") == "succeeded":
                    self._answers.append((_call_key(note), event.record))

    def matches(self, key: CallKey) -> list[str]:
        return [record for known, record in self._answers if known == key]

    def add(self, key: CallKey, record: str) -> None:
        self._answers.append((key, record))

    def reset(self) -> None:
        """A committed step ends its attempt: the next attempt makes its calls again."""
        self._answers = []


def _call_key(note: dict[str, Any]) -> CallKey:
    return (
        str(note.get("role")),
        str(note.get("task")),
        str(note.get("prompt")),
        str(note.get("schema")),
    )


def _line_total(text: str) -> int:
    return text.count("\n") + (0 if not text or text.endswith("\n") else 1)


def pinned_text(audit: Audit, path: str) -> str:
    """The text of a file at the pinned revision. Raises ValueError when the file is not UTF-8 text."""
    try:
        return gitio.read_file(Path(audit.repo), audit.revision, path).decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValueError(f"{path} is not UTF-8 text") from exc


def in_scope(inventory: Inventory, scope: Sequence[str]) -> list[InventoryItem]:
    """The inventory items inside the scope paths; an empty scope is the whole revision."""
    return [
        item
        for item in inventory.items
        if not scope or any(item.path == p or item.path.startswith(f"{p}/") for p in scope)
    ]


@dataclass(frozen=True)
class Request:
    """One model call to make, with what ask takes."""

    role: Role
    task: str
    artifact: dict[str, Any]
    schema: dict[str, Any]
    sources: Sequence[Source] = ()
    notes: str | None = None
    parse: Callable[[dict[str, Any]], Any] = dict
    obligations: Sequence[str] = ()
    # The caller asks for less when the answer runs out of tokens: it is given OutOfTokens, and is given it again,
    # without the call being sent, whenever it makes the same request in this audit.
    divisible: bool = False


@dataclass(frozen=True)
class _Call:
    """A request ready to send, at its place among the requests it was asked with."""

    index: int
    request: Request
    system: str
    prompt: str
    key: CallKey
    name: str  # its ID in the journal


@dataclass
class Context:
    """What a step works with: read access to the audit's records, and the narrow writes a step may make. A step counts
    as progress when it stores a new record or uses a round. The Store is private: a step cannot move the audit's own
    pointer or the approved CAS, and only the decision commit sets approval."""

    _store: Store
    backend: Backend
    audit: Audit
    meter: Meter
    gate: Callable[[], "Hold | None"]  # the stop for cancel, dollars and wall clock, or None
    seconds_left: Callable[[], float]
    dollars_left: Callable[[], float]
    sync: Callable[[], None]  # persists spend and elapsed time
    calls: CallIndex
    recorded: bool = False
    rounded: bool = False
    charge: Loop | None = None  # the specification round to count when the step completes
    _asked: Counter[CallKey] = field(default_factory=Counter)
    _issued: dict[int, Source] = field(
        default_factory=dict
    )  # the sources source() returned, by identity

    def head(self) -> Head:
        return self._store.head()

    def get[T: Record](self, record_digest: str, kind: type[T]) -> T:
        return self._store.get(record_digest, kind)

    def stale(self) -> frozenset[str]:
        return self._store.stale()

    def prior_store(self) -> Store | None:
        """The store of the audit this one re-audits, read only; None for a first audit."""
        if self.audit.prior is None:
            return None
        return Store.open(self._store.path.parent.parent, self.audit.prior)

    def put(self, record: Record) -> str:
        fresh = not self._store.has(digest(json_bytes(record.model_dump(mode="json"))))
        name = self._store.put(record)
        self.recorded = self.recorded or fresh
        return name

    def set_cas(self, record_digest: str) -> None:
        self._store.set_head(cas=record_digest)

    def set_fas(self, record_digest: str) -> None:
        self._store.set_head(fas=record_digest)

    def set_report(self, record_digest: str) -> None:
        self._store.set_head(report=record_digest)

    def dependents(self) -> dict[str, list[str]]:
        return self._store.dependents()

    def events(self) -> list[Event]:
        return self._store.events()

    def mark_stale(self, record_digest: str) -> set[str]:
        return self._store.mark_stale(record_digest)

    def event(self, kind: str, record_digest: str = "", note: str = "") -> None:
        self._store.record_event(kind, record_digest, note)

    def use_round(self) -> bool:
        """Use a round of the status's loop. True when it is the last round the cap allows. A verification round counts at
        once, since its findings and proposals carry its number. A specification round counts when its step completes, so a
        step that stops and resumes is the same round, and the last one, or not, as it was before."""
        loop = loop_of(self.audit.status, self.meter)
        if loop is None:
            raise ValueError(f"{self.audit.status} is not a loop that counts rounds")
        cap = _round_cap(self.audit.budget, loop)
        if self.meter.rounds[loop] >= cap:
            raise AgentStop(_cap_reason(loop, cap), HoldAction.RAISE_BUDGET)
        self.rounded = True
        if loop != "ivl":
            self.charge = loop
            return self.meter.rounds[loop] + 1 == cap
        self.meter.rounds[loop] += 1
        self.sync()
        return self.meter.rounds[loop] == cap

    def source(self, path: str, lines: tuple[int, int] | None = None) -> Source:
        """Text of a file at the pinned revision. Only paths in the pinned inventory can be read, and a line range must lie
        within the file."""
        if self.meter.inventory is None:
            raise ValueError("the inventory is not pinned")
        pinned = self._store.get(self.meter.inventory, Inventory)
        if not any(item.path == path for item in pinned.items):
            raise ValueError(f"path is not in the pinned inventory: {path}")
        text = pinned_text(self.audit, path)
        if lines is not None:
            first, last = lines
            total = _line_total(text)
            if not 1 <= first <= last <= total:
                raise ValueError(f"lines {first}-{last} are not in {path}, which has {total} lines")
            text = "\n".join(text.split("\n")[first - 1 : last])
        source = Source(path, text, lines)
        self._issued[id(source)] = source
        return source

    def ask[T](
        self,
        role: Role,
        task: str,
        *,
        artifact: dict[str, Any],
        schema: dict[str, Any],
        sources: Sequence[Source] = (),
        notes: str | None = None,
        parse: Callable[[dict[str, Any]], T] = dict,
        obligations: Sequence[str] = (),
    ) -> T:
        """One model call. A replayed answer from this step attempt costs nothing; a stop raises AgentStop.

        The task must be registered for the role. A Discriminator takes no notes and only sources that source() returned.
        obligations are the digests of the obligations the call is made for; the journal keeps them, and the report
        attributes the call's cost to them.
        """
        return self.ask_all(
            [Request(role, task, artifact, schema, sources, notes, parse, obligations)]
        )[0]

    def ask_all(self, requests: Sequence[Request]) -> list[Any]:
        """Several model calls whose prompts do not depend on each other, sent together. The answers come back in request
        order. A replayed answer costs nothing, and the rest go out in groups: as many as the backend takes at once and
        the dollars left can reserve. When a call fails, the others of its group still finish and are journaled, no further
        group is sent, and the first failure in request order is raised, so a resume sends only what has no answer."""
        outcomes = self._exchange(requests, on_failure="stop")
        for outcome in outcomes:
            if isinstance(outcome, Exception):
                raise outcome
        return outcomes

    def ask_each(self, requests: Sequence[Request]) -> list[Any]:
        """ask_all for calls whose answers are each worth keeping without the others. A call that failed has its exception
        in its answer's place, and the calls after it are still sent, until a limit or a cancel stops them all. The caller
        raises what it was given once it has stored the rest."""
        return self._exchange(requests, on_failure="go on")

    def _exchange(
        self, requests: Sequence[Request], on_failure: Literal["stop", "go on"]
    ) -> list[Any]:
        """The answer to each request, or the exception that kept it from one."""
        outcomes: dict[int, Any] = {}
        waiting: list[_Call] = []
        for index, request in enumerate(requests):
            try:
                call = self._prepare(index, request)
            except AgentStop as exc:  # the prompt is too large, or is known to run out of tokens
                if on_failure == "stop":
                    raise
                outcomes[index] = exc
                continue
            asked = self._asked[call.key]
            self._asked[call.key] += 1
            matches = self.calls.matches(call.key)
            if asked < len(matches):
                self._store.record_event("agent.replay", matches[asked], request.task)
                answer = self._store.get(matches[asked], AgentAnswer)
                outcomes[index] = parse_answer(request.task, answer.answer, request.parse)
            else:
                waiting.append(call)
        stop: Exception | None = None
        while waiting and stop is None:
            try:
                group = self._admit(waiting)
            except AgentStop as exc:
                stop = exc
                break
            waiting = waiting[len(group) :]
            for call, outcome in self._deliver(group):
                try:
                    if isinstance(outcome, BaseException):
                        raise outcome
                    outcomes[call.index] = self._record(call, outcome)
                except Exception as exc:  # kept, so the rest of the group is journaled
                    outcomes[call.index] = exc
                    if on_failure == "stop":
                        stop = exc
        for call in waiting:
            outcomes[call.index] = stop
        return [outcomes[index] for index in range(len(requests))]

    def _prepare(self, index: int, request: Request) -> _Call:
        """Check a request and build its prompt."""
        role, task = request.role, request.task
        known = TASKS.get(task)
        if known is None or known[0] != role:
            raise ValueError(f"{task} is not a {role} task")
        if role == "discriminator":
            if request.notes is not None:
                raise ValueError("A discriminator is given only the artifact and its sources")
            if any(self._issued.get(id(source)) is not source for source in request.sources):
                raise ValueError("A discriminator is given only sources that the engine read")
        system, prompt = build_prompt(task, request.artifact, request.sources, request.notes)
        if len(system.encode()) + len(prompt.encode()) > MAX_PROMPT_BYTES:
            raise AgentStop(
                f"The {task} prompt is {len(prompt) // 1000} KB, over the {MAX_PROMPT_BYTES // 1000} KB one call "
                "may send: start a new audit with a narrower scope",
                HoldAction.NEW_AUDIT,
            )
        key: CallKey = (role, task, digest(prompt.encode()), digest(json_bytes(request.schema)))
        if request.divisible and key in self.calls.out_of_tokens:
            raise OutOfTokens(self.calls.out_of_tokens[key])
        return _Call(index, request, system, prompt, key, secrets.token_hex(8))

    def _admit(self, waiting: Sequence[_Call]) -> list[_Call]:
        """The next calls to send together. Each start and reservation is journaled before any of them is sent, so a
        process that dies mid-call still has the reservations counted."""
        stop = self.gate()
        if stop is not None:
            raise AgentStop(stop.reason, stop.action)
        left = self.dollars_left()
        held = 0.0
        group: list[tuple[_Call, float]] = []
        for call in waiting[: self.backend.overlap]:
            reserve = self.backend.reservation(
                call.request.task, call.system, call.prompt, call.request.schema
            )
            if held + reserve > left:
                if not group:
                    raise AgentStop(
                        f"One {call.request.task} call may cost up to ${reserve:.2f}, more than the ${left:.2f} left of the budget: "
                        "raise the budget or narrow the scope",
                        HoldAction.RAISE_BUDGET,
                    )
                break
            held += reserve
            group.append((call, reserve))
        for call, reserve in group:
            start = {
                "call": call.name,
                "reserve": reserve,
                "role": call.request.role,
                "task": call.request.task,
                "obligations": list(call.request.obligations),
            }
            self._store.record_event("agent.start", note=json_bytes(start).decode())
        self.sync()
        return [call for call, _ in group]

    def _deliver(self, group: Sequence[_Call]) -> Iterator[tuple[_Call, Settled | BaseException]]:
        """Send the calls, each on its own thread when there are several, and yield each as it settles. A thread only sends:
        the store and the journal stay on this one."""
        timeout = max(1, int(min(TIMEOUT_SECONDS, self.seconds_left())))
        settled: SimpleQueue[tuple[_Call, Settled | BaseException]] = SimpleQueue()

        def send(call: _Call) -> None:
            request = call.request
            try:
                outcome: Settled | BaseException = self.backend.send(
                    request.role, request.task, call.system, call.prompt, request.schema, timeout
                )
            except BaseException as exc:  # handed over, so the main thread does not wait forever
                outcome = exc
            settled.put((call, outcome))

        if len(group) == 1:
            send(group[0])
        else:
            for call in group:
                # A daemon, so a call that is slow to stop cannot keep the process from exiting.
                threading.Thread(target=send, args=(call,), daemon=True).start()
        for _ in group:
            yield settled.get()

    def _record(self, call: _Call, settled: Settled) -> Any:
        """Journal a settled call and return its parsed answer. An answer that fails parse is journaled as rejected, never
        replayed."""
        request, key = call.request, call.key
        self.sync()
        status: str = settled.status
        error = settled.error
        value: Any = None
        record = ""
        if settled.status == "succeeded":
            record = self.put(
                AgentAnswer(
                    role=request.role,
                    task=request.task,
                    prompt=key[2],
                    model=settled.model,
                    cost=settled.cost,
                    answer=settled.answer,
                )
            )
            try:
                value = parse_answer(request.task, settled.answer, request.parse)
            except AgentStop as exc:
                status, error = "rejected", exc.reason
        note: dict[str, Any] = {
            "call": call.name,
            "role": request.role,
            "task": request.task,
            "model": settled.model,
            "cost": settled.cost,
            "status": status,
            "system": digest(call.system.encode()),
            "prompt": key[2],
            "schema": key[3],
            "answer": digest(settled.answer.encode()) if settled.answer else "",
            "obligations": list(request.obligations),
        }
        if error is not None:
            note["error"] = error
        if settled.out_of_tokens:
            note["out_of_tokens"] = True
        # Only what a backend reports: a fake call keeps the note it always had.
        measured = {
            "effort": settled.effort,
            "input_tokens": settled.input_tokens,
            "output_tokens": settled.output_tokens,
            "first_delta_seconds": settled.first_delta_seconds,
        }
        note.update({name: value for name, value in measured.items() if value is not None})
        kept = record if status == "succeeded" else ""
        self._store.record_event("agent.call", kept, json_bytes(note).decode())
        if status != "succeeded":
            reason = error or f"The {request.task} call failed"
            if settled.out_of_tokens:
                self.calls.out_of_tokens[key] = reason
                if request.divisible:
                    raise OutOfTokens(reason, settled.action)
            # A billed call is not replayed, so resuming pays for it again: the hold says so.
            if settled.cost > 0:
                reason += "; resuming sends this call again"
            raise AgentStop(reason, settled.action)
        self.calls.add(key, record)
        return value


@dataclass(frozen=True)
class Hold:
    """A step's own reason to hold the audit, in plain words, and what fixes it."""

    reason: str
    action: HoldAction = HoldAction.RESUME


@dataclass(frozen=True)
class Incomplete:
    """A terminal stop that is not a failure: the audit cannot finish as specified, in plain words."""

    reason: str


Step = Callable[[Context], AuditStatus | Hold | Incomplete]


def pin_inventory(ctx: Context) -> AuditStatus | Hold:
    """Pin Revision and Inventory Evidence. Every scope path must exist in the revision; SCL marks the rest out of scope."""
    audit = ctx.audit
    try:
        pinned = inventory.build(Path(audit.repo), audit.revision)
    except (OSError, RuntimeError, ValueError) as exc:
        return Hold(f"The revision could not be inventoried: {str(exc)[:300]}")
    for path in audit.scope.paths:
        if not any(item.path == path or item.path.startswith(f"{path}/") for item in pinned.items):
            return Hold(f"Scope path is not in the pinned revision: {path}", HoldAction.NEW_AUDIT)
    ctx.meter.inventory = ctx.put(pinned)
    return AuditStatus.DRAFTING_CAS


def _unbuilt(ctx: Context) -> Hold:
    return Hold("This step is not built yet")


def _with(audit: Audit, **changes: object) -> Audit:
    return Audit.model_validate({**audit.model_dump(), **changes})


def _key(audit: Audit, meter: Meter) -> str:
    return START if meter.inventory is None else audit.status


def publish_refusal(store: Store, approvals: Approvals) -> str | None:
    """Why the audit cannot be published, or None. Publication is the published report at head, frozen from a draft that
    the human review completed: the review decision names the draft's digest, not the published one."""
    head = store.head()
    report = store.get(head.report, Report) if head.report is not None else None
    if report is None or report.state is not ReportState.PUBLISHED or report.frozen_digest is None:
        return "Cannot publish: there is no published report at head"
    if not approvals.has_approval("review.complete", report.frozen_digest):
        return "Cannot publish: the review is not complete"
    return None


@contextmanager
def run_lock(store: Store) -> Iterator[None]:
    """The one-run-at-a-time lock of a state directory, held by a run and by a human decision on the audit."""
    with (store.path.parent / LOCK).open("a+b") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise AuditBusy("Another audit is running in this state directory") from exc
        yield


def settled_spend(store: Store, meter: Meter) -> float:
    """Dollars already spent: each journaled call's cost, plus the reservation of every call that started and never
    settled, since its outcome is unknown. A call is journaled as it settles, which can be after the last meter write
    when a run crashes; the larger of the meter and the journal is the spend."""
    open_calls: dict[str, float] = {}
    journaled = 0.0
    for event in store.events():
        if event.kind == "agent.start":
            start = decode_json(event.note)
            open_calls[start["call"]] = start["reserve"]
        elif event.kind == "agent.call":
            note = decode_json(event.note)
            open_calls.pop(note.get("call"), None)
            journaled += note["cost"]
    return max(meter.spent, journaled + sum(open_calls.values()))


class Engine:
    def __init__(
        self,
        store: Store,
        *,
        clock: Callable[[], float],
        cancelled: Callable[[], str | None],
        approvals: Approvals,
        steps: Mapping[str, Step] | None = None,
    ) -> None:
        """clock is a monotonic time in seconds. cancelled returns the reason for a request to stop, or None; the run
        checks it before every step and before every model call."""
        self.store = store
        self.backend: Backend | None = None  # set by run, once the run lock is held
        self._clock = clock
        self._cancelled = cancelled
        self._steps = DEFAULT_STEPS if steps is None else steps
        self._approvals = approvals
        # Spend and time of earlier runs are kept in meter.json; the backend and clock count from this run's start.
        self._spent_base = 0.0
        self._elapsed_base = 0.0

    def run(self, make_backend: Callable[[Audit, float], Backend]) -> Audit:
        """Run the audit from its current status until it rests. make_backend is called under the run lock with the
        audit as stored and the dollars already spent, so its budget cannot be stale."""
        with run_lock(self.store):
            return self._run(make_backend)

    def _run(self, make_backend: Callable[[Audit, float], Backend]) -> Audit:
        if self.store.torn_tail():
            # A torn final journal line is an interrupted write: it is not counted, and the next event cuts it off.
            self.store.record_event("journal.torn", note="Ignored a torn final journal line")
        meter = read_meter(self.store)
        spent = settled_spend(self.store, meter)
        audit = self._audit()
        self._calls = CallIndex(self.store)
        self.backend = make_backend(audit, spent)
        if abs(self.backend.spent_dollars - spent) > 1e-9:
            raise RuntimeError("The backend's spend does not match the journal")
        self._spent_base = spent - self.backend.spent_dollars
        self._elapsed_base = meter.elapsed - self._clock()
        meter.spent = spent
        if (
            meter.running is not None
        ):  # the lock is ours, so the run that wrote this marker has gone
            pid, meter.running = meter.running.pid, None
            if audit.status not in REST and audit.status is not AuditStatus.INTERRUPTED:
                reason = f"Run stopped before it finished (process {pid} is gone)"
                audit = self._commit(
                    _with(
                        audit,
                        status=AuditStatus.INTERRUPTED,
                        hold_reason=reason,
                        hold_action=HoldAction.RESUME,
                        resume_from=audit.status,
                    ),
                    meter,
                    "interrupted",
                    reason,
                )
        if audit.status in RESUMABLE:
            audit = self._resume(audit, meter)
        if audit.status in REST:
            self._sync(meter)
            return audit
        meter.running = Running(pid=os.getpid(), since=datetime.now(UTC))
        self._sync(meter)
        try:
            audit = self._loop(audit, meter)
        except Exception:
            # A failure the loop could not turn into a hold: the run is over, so its marker must not outlive it.
            with suppress(Exception):
                meter.running = None
                self._sync(meter)
            raise
        meter.running = None
        self._sync(meter)
        return audit

    def _loop(self, audit: Audit, meter: Meter) -> Audit:
        stalls = 0
        while audit.status not in REST:
            try:
                key = _key(audit, meter)
                # Every step call is preceded by the checks for its status, so entry, resume, recovery and self-loops all
                # meet the same gate: a decision the status rests on must still hold.
                reason = (
                    self._limit_reason(audit)
                    or self._round_reason(audit, meter, key)
                    or self._gate(audit.status)
                )
                if reason is None:
                    ctx = self._context(audit, meter)
                    try:
                        result = self._steps.get(key, _unbuilt)(ctx)
                    except AgentStop as exc:
                        cancelled = self._cancelled()
                        reason = Hold(cancelled) if cancelled else Hold(exc.reason, exc.action)
                    except Exception as exc:  # a bug or an I/O error in a step holds the audit; it must not lose the run
                        reason = Hold(f"Step failed: {type(exc).__name__}: {str(exc)[:300]}")
                    else:
                        if isinstance(result, Incomplete):
                            return self._commit(
                                _with(
                                    audit,
                                    status=AuditStatus.INCOMPLETE,
                                    hold_reason=result.reason,
                                    hold_action=HoldAction.NEW_AUDIT,
                                    resume_from=None,
                                ),
                                meter,
                                "incomplete",
                                result.reason,
                            )
                        if isinstance(result, Hold):
                            reason = result
                        else:
                            reason = self._refusal(key, audit, result)
                        if reason is None and isinstance(result, AuditStatus):
                            stalls = 0 if ctx.recorded or ctx.rounded else stalls + 1
                            if ctx.charge is not None:
                                meter.rounds[ctx.charge] += 1
                            audit = self._advance(audit, meter, result)
                            if stalls >= NO_PROGRESS_LIMIT and audit.status not in REST:
                                reason = Hold(
                                    f"No progress: {NO_PROGRESS_LIMIT} steps in a row recorded "
                                    f"nothing new and used no round, last at {audit.status}"
                                )
                if reason is not None:
                    audit = self._hold(audit, meter, self._budget_hold(audit, meter, reason))
            except Exception as exc:  # the engine's own failure (a checked read, a write) holds the audit with its reason
                audit = self._hold(
                    audit, meter, Hold(f"Engine failed: {type(exc).__name__}: {str(exc)[:300]}")
                )
        return audit

    def context_for(self, audit: Audit, meter: Meter, backend: Backend) -> Context:
        """A context for work outside the loop, such as a chat answer. Its calls are metered and gated like a step's, and
        the caller holds the run lock while it uses the context."""
        spent = settled_spend(self.store, meter)
        self.backend = backend
        self._calls = CallIndex(self.store)
        self._spent_base = spent - backend.spent_dollars
        self._elapsed_base = meter.elapsed - self._clock()
        return self._context(audit, meter)

    def _context(self, audit: Audit, meter: Meter) -> Context:
        assert self.backend is not None
        return Context(
            _store=self.store,
            backend=self.backend,
            audit=audit,
            meter=meter,
            gate=lambda: self._limit_reason(audit),
            seconds_left=lambda: audit.budget.wall_clock_seconds - self._elapsed(),
            dollars_left=lambda: audit.budget.dollars - (self._spent_base + self.backend_spent()),
            sync=lambda: self._sync(meter),
            calls=self._calls,
        )

    def _refusal(self, key: str, audit: Audit, status: AuditStatus | Hold) -> Hold | None:
        """Why a step's status cannot be applied, or None when it can."""
        if (
            not isinstance(status, AuditStatus)
            or status in (AuditStatus.HELD, AuditStatus.INTERRUPTED, AuditStatus.INCOMPLETE)
            or status not in TRANSITIONS.get(key, frozenset())
        ):
            return Hold(INVALID_TRANSITION)
        return self._gate(status)

    def _gate(self, status: AuditStatus) -> Hold | None:
        """Entering a status needs the human decisions it rests on, checked against the head at the time."""
        head = self.store.head()
        if status is AuditStatus.DERIVING_FAS:
            if head.cas is None or head.approved_cas != head.cas:
                return Hold("Cannot derive obligations: the specification version is not approved")
            if (
                self.store.get(head.cas, CasVersion).qualification.status
                is not QualStatus.QUALIFIED
            ):
                return Hold("Cannot derive obligations: the specification version is not qualified")
            if head.cas in self.store.stale():
                return Hold("Cannot derive obligations: the specification version is out of date")
            if not self._approvals.has_approval("cas.approval", head.cas):
                return Hold(
                    "Cannot derive obligations: the specification approval is not recorded, so the specification must be approved again in its review",
                    HoldAction.EDIT_SPECIFICATION,
                )
        if status is AuditStatus.VERIFYING:
            if head.fas is None:
                return Hold("Cannot verify: there are no obligations")
            if head.fas in self.store.stale():
                return Hold("Cannot verify: the obligations version is out of date")
            if self.store.get(head.fas, FasVersion).cas != head.approved_cas:
                return Hold(
                    "Cannot verify: the obligations do not derive from the approved specification"
                )
        if status is AuditStatus.PUBLISHED:
            refusal = publish_refusal(self.store, self._approvals)
            if refusal is not None:
                return Hold(refusal)
        return None

    def _limit_reason(self, audit: Audit) -> Hold | None:
        """Cancel, dollar and wall-clock limits: the stops that apply at any point in a step."""
        budget: Budget = audit.budget
        cancelled = self._cancelled()
        if cancelled is not None:
            return Hold(cancelled)
        spent = self._spent_base + self.backend_spent()
        if spent >= budget.dollars:
            return Hold(
                f"Dollar budget reached: ${spent:.2f} of ${budget.dollars:.2f} spent",
                HoldAction.RAISE_BUDGET,
            )
        elapsed = self._elapsed()
        if elapsed >= budget.wall_clock_seconds:
            return Hold(
                f"Wall-clock budget reached: {elapsed:.0f} of "
                f"{budget.wall_clock_seconds:.0f} seconds used",
                HoldAction.RAISE_BUDGET,
            )
        return None

    def _round_reason(self, audit: Audit, meter: Meter, key: str) -> Hold | None:
        loop = loop_of(key, meter)
        if loop == "ivl":
            return None  # use_round refuses a new round: a stopped one may be finished at the cap
        if loop is not None and meter.rounds[loop] >= _round_cap(audit.budget, loop):
            return Hold(_cap_reason(loop, _round_cap(audit.budget, loop)), HoldAction.RAISE_BUDGET)
        return None

    def backend_spent(self) -> float:
        assert self.backend is not None
        return self.backend.spent_dollars

    def _elapsed(self) -> float:
        return self._elapsed_base + self._clock()

    def _resume(self, audit: Audit, meter: Meter) -> Audit:
        assert (
            audit.resume_from is not None
        )  # the Audit validator requires it for a held or interrupted audit
        return self._commit(
            _with(
                audit,
                status=audit.resume_from,
                hold_reason=None,
                hold_action=None,
                resume_from=None,
            ),
            meter,
            "resumed",
            str(audit.resume_from),
        )

    def _advance(self, audit: Audit, meter: Meter, status: AuditStatus) -> Audit:
        advanced = self._commit(
            _with(audit, status=status, hold_reason=None, hold_action=None, resume_from=None),
            meter,
            "step",
            f"{audit.status} -> {status}",
        )
        self._calls.reset()  # a committed status ends the step attempt: its next attempt makes its calls again
        return advanced

    def _budget_hold(self, audit: Audit, meter: Meter, hold: Hold) -> Hold:
        """A budget stop during verification says how far each open obligation got. If that cannot be read, the hold
        keeps its own reason: the hold itself must not be lost."""
        if hold.action is not HoldAction.RAISE_BUDGET or audit.status is not AuditStatus.VERIFYING:
            return hold
        try:
            stages = open_stages(self._context(audit, meter))
        except Exception:  # a failed read must not lose the hold, so it keeps its plain reason
            return hold
        listed = "".join(f"; {stage}" for stage in stages[:STAGE_LIMIT])
        if len(stages) > STAGE_LIMIT:
            listed += f"; and {len(stages) - STAGE_LIMIT} more"
        return Hold(hold.reason + listed, hold.action)

    def _hold(self, audit: Audit, meter: Meter, hold: Hold) -> Audit:
        return self._commit(
            _with(
                audit,
                status=AuditStatus.HELD,
                hold_reason=hold.reason,
                hold_action=hold.action,
                resume_from=audit.status,
            ),
            meter,
            "held",
            hold.reason,
        )

    def _commit(self, audit: Audit, meter: Meter, kind: str, note: str) -> Audit:
        """Write the meter, then the audit as a new record, the head and an event. The meter goes first: a crash between
        the two leaves the audit at its old status with the meter's newer side state, which the next run reconciles."""
        self._sync(meter)
        digest_ = self.store.put(audit)
        self.store.set_head(audit=digest_)
        self.store.record_event(kind, digest_, note)
        return audit

    def _sync(self, meter: Meter) -> None:
        meter.spent = self._spent_base + self.backend_spent()
        meter.elapsed = self._elapsed()
        _write_meter(self.store, meter)

    def _audit(self) -> Audit:
        return self.store.get(self.store.head().audit, Audit)


def _resolves(repo: Path, ref: str) -> bool:
    try:
        git(repo, "rev-parse", "--verify", "--quiet", ref)
    except RuntimeError:
        return False
    return True


def _resolve(repo: Path, revision: str) -> str:
    """The full commit ID that a branch, tag or commit names. Refuses an unknown or ambiguous revision. The working
    tree is never read: an audit is of the pinned commit, so uncommitted changes do not matter."""
    unknown = ValueError(f"Unknown or ambiguous revision: {revision}")
    if not revision or revision.startswith("-"):
        raise unknown
    named = [
        ref
        for ref in (f"refs/heads/{revision}", f"refs/tags/{revision}", f"refs/remotes/{revision}")
        if _resolves(repo, ref)
    ]
    if len(named) > 1:
        raise ValueError(f"Ambiguous revision: {revision} names {' and '.join(named)}")
    try:
        commit = git(repo, "rev-parse", "--verify", "--quiet", revision + "^{commit}")
    except RuntimeError as exc:
        raise unknown from exc
    return gitio.verify_revision(repo, commit)


def create_audit(
    state: Path,
    repo: Path,
    revision: str,
    scope: Scope,
    model: str,
    budget: Budget,
    prior: str | None = None,
    native_command: list[str] | None = None,
) -> Audit:
    """Store a new audit of `revision`, pinned to its full commit ID. Its Start node has not run yet."""
    commit = _resolve(repo, revision)
    if prior is not None:
        Store.open(state, prior)  # raises FileNotFoundError for an unknown audit
    audit = Audit(
        id=f"audit-{secrets.token_hex(8)}",
        repo=str(repo),
        revision=commit,
        scope=scope,
        model=model,
        budget=budget,
        status=AuditStatus.DRAFTING_CAS,
        created=datetime.now(UTC),
        prior=prior,
        native_command=native_command or [],
    )
    Store.create(state, audit)
    return audit


def set_budget(store: Store, budget: Budget) -> Audit:
    """Replace the audit's budget with one that is raised or kept, as a new Audit record. Refused while a run holds
    the lock. A held audit stays held until it is run again, and then it continues past the cap it was held on."""
    with run_lock(store):
        audit = store.get(store.head().audit, Audit)
        meter = read_meter(store)
        spent = settled_spend(store, meter)
        current = audit.budget
        # The specification cap applies to each of the claims, obligations and re-entry loops, so the floor is the largest.
        spec_rounds = max(meter.rounds["cas"], meter.rounds["fas"], meter.rounds["reentry"])
        for name, new, old, used in (
            ("dollar", budget.dollars, current.dollars, spent),
            ("wall-clock", budget.wall_clock_seconds, current.wall_clock_seconds, meter.elapsed),
            ("specification round", budget.scl_rounds, current.scl_rounds, spec_rounds),
            ("verification round", budget.ivl_rounds, current.ivl_rounds, meter.rounds["ivl"]),
        ):
            floor = max(old, used)
            if new < floor:
                raise ValueError(
                    f"The {name} budget can only be raised or kept; it is already at {floor:g}"
                )
        changed = _with(audit, budget=budget)
        digest_ = store.put(changed)
        store.set_head(audit=digest_)
        store.record_event("budget", digest_, "budget raised or kept")
        return changed


# The SCL and IVL steps import this module's Context and Hold, so they are registered only once both are defined.
from .ivl import open_stages, verify  # noqa: E402
from .scl import derive_fas, draft_cas  # noqa: E402

DEFAULT_STEPS: Mapping[str, Step] = {
    START: pin_inventory,
    AuditStatus.DRAFTING_CAS: draft_cas,
    AuditStatus.DERIVING_FAS: derive_fas,
    AuditStatus.VERIFYING: verify,
}
