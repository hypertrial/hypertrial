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
from collections import Counter
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, Literal, Protocol

from pydantic import AwareDatetime, BaseModel, ConfigDict, Field

from .. import gitio
from ..canonical import decode_json, digest, json_bytes
from ..runtime import git
from ..state import write_record
from . import inventory
from .agents import TIMEOUT_SECONDS, AgentStop, Backend, Role, Source, build_prompt, parse_answer
from .records import (
    RESUMABLE,
    AgentAnswer,
    Audit,
    AuditStatus,
    Budget,
    CasVersion,
    Digest,
    Inventory,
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
START = "start"  # the Start node, which runs before any status step until the inventory is pinned
CANCELLED = "Cancelled by the user"
Loop = Literal["scl", "ivl"]
LOOPS: Mapping[str, Loop] = {
    AuditStatus.DRAFTING_CAS: "scl",
    AuditStatus.DERIVING_FAS: "scl",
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
    AuditStatus.DERIVING_FAS: frozenset({AuditStatus.DERIVING_FAS, AuditStatus.VERIFYING}),
    AuditStatus.VERIFYING: frozenset({AuditStatus.VERIFYING, AuditStatus.AWAITING_REVIEW}),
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
    rounds: dict[Loop, int] = Field(default_factory=lambda: {"scl": 0, "ivl": 0})
    running: Running | None = (
        None  # set while a run is in progress; left set only when a run never returned
    )
    inventory: Digest | None = None  # the pinned Inventory record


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


class StoreApprovals:
    """Decisions as journal events: kind "approval", the decided digest in record, the decision kind in note."""

    def __init__(self, store: Store) -> None:
        self._store = store

    def has_approval(self, kind: str, digest: str) -> bool:
        return any(
            event.kind == "approval" and event.record == digest and event.note == kind
            for event in self._store.events()
        )


def _round_cap(budget: Budget, loop: Loop) -> int:
    return budget.scl_rounds if loop == "scl" else budget.ivl_rounds


def _cap_reason(loop: Loop, cap: int) -> str:
    return f"{loop.upper()} round cap reached: {cap} rounds used"


def _note(text: str) -> dict[str, Any]:
    try:
        value = decode_json(text)
    except ValueError:
        return {}
    return value if isinstance(value, dict) else {}


@dataclass
class Context:
    """What a step works with. A step counts as progress when it stores a new record or uses a round."""

    store: Store
    backend: Backend
    audit: Audit
    meter: Meter
    gate: Callable[[], str | None]  # the stop reason for cancel, dollars and wall clock, or None
    seconds_left: Callable[[], float]
    sync: Callable[[], None]  # persists spend and elapsed time
    recorded: bool = False
    rounded: bool = False
    _asked: Counter[tuple[str, str]] = field(default_factory=Counter)

    def put(self, record: Record) -> str:
        fresh = not self.store.has(digest(json_bytes(record.model_dump(mode="json"))))
        name = self.store.put(record)
        self.recorded = self.recorded or fresh
        return name

    def use_round(self) -> None:
        loop = LOOPS.get(self.audit.status)
        if loop is None:
            raise ValueError(f"{self.audit.status} is not a loop that counts rounds")
        cap = _round_cap(self.audit.budget, loop)
        if self.meter.rounds[loop] >= cap:
            raise AgentStop(_cap_reason(loop, cap))
        self.meter.rounds[loop] += 1
        self.rounded = True
        self.sync()

    def source(self, path: str, lines: tuple[int, int] | None = None) -> Source:
        """Text of a file at the pinned revision. Only paths in the pinned inventory can be read."""
        if self.meter.inventory is None:
            raise ValueError("the inventory is not pinned")
        pinned = self.store.get(self.meter.inventory, Inventory)
        if not any(item.path == path for item in pinned.items):
            raise ValueError(f"path is not in the pinned inventory: {path}")
        text = gitio.read_file(Path(self.audit.repo), self.audit.revision, path).decode("utf-8")
        if lines is not None:
            first, last = lines
            text = "\n".join(text.split("\n")[first - 1 : last])
        return Source(path, text, lines)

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
    ) -> T:
        """One model call. A replayed answer from an earlier attempt of this step costs nothing; a stop raises AgentStop."""
        if role == "discriminator" and notes is not None:
            raise ValueError("A discriminator is given only the artifact and its sources")
        system, prompt = build_prompt(role, task, artifact, sources, notes)
        prompt_digest = digest(prompt.encode())
        replayed = self._journaled(role, task, prompt_digest)
        if replayed is not None:
            self.store.record_event("agent.replay", replayed[0], task)
            text = replayed[1].answer
        else:
            text = self._send(role, task, system, prompt, prompt_digest, schema)
        return parse_answer(task, text, parse)

    def _send(
        self, role: Role, task: str, system: str, prompt: str, prompt_digest: str, schema: dict
    ) -> str:
        reason = self.gate()
        if reason is not None:
            raise AgentStop(reason)
        timeout = max(1, int(min(TIMEOUT_SECONDS, self.seconds_left())))
        settled = self.backend.send(role, task, system, prompt, schema, timeout)
        self.sync()
        answer_digest = digest(settled.answer.encode()) if settled.answer else ""
        record = ""
        if settled.status == "succeeded":
            record = self.put(
                AgentAnswer(
                    role=role,
                    task=task,
                    prompt=prompt_digest,
                    model=settled.model,
                    cost=settled.cost,
                    answer=settled.answer,
                )
            )
        note = {
            "role": role,
            "task": task,
            "model": settled.model,
            "cost": settled.cost,
            "status": settled.status,
            "system": digest(system.encode()),
            "prompt": prompt_digest,
            "answer": answer_digest,
        }
        if settled.error is not None:
            note["error"] = settled.error
        self.store.record_event("agent.call", record, json_bytes(note).decode())
        if settled.status != "succeeded":
            raise AgentStop(settled.error or f"The {task} call failed")
        return settled.answer

    def _journaled(
        self, role: Role, task: str, prompt_digest: str
    ) -> tuple[str, AgentAnswer] | None:
        """The journaled answer for this step's nth identical ask, where n counts asks in this attempt. Earlier attempts
        of the step settled those answers, so the journal holds them in the same order."""
        matches = [
            event.record
            for event in self.store.events()
            if event.kind == "agent.call"
            and event.record
            and _note(event.note).get("role") == role
            and _note(event.note).get("task") == task
            and _note(event.note).get("prompt") == prompt_digest
            and _note(event.note).get("status") == "succeeded"
        ]
        key = (task, prompt_digest)
        index = self._asked[key]
        self._asked[key] += 1
        if index >= len(matches):
            return None
        return matches[index], self.store.get(matches[index], AgentAnswer)


@dataclass(frozen=True)
class Hold:
    """A step's own reason to hold the audit, in plain words."""

    reason: str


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
            return Hold(f"Scope path is not in the pinned revision: {path}")
    ctx.meter.inventory = ctx.put(pinned)
    return AuditStatus.DRAFTING_CAS


def _unbuilt(ctx: Context) -> Hold:
    return Hold("This step is not built yet")


DEFAULT_STEPS: Mapping[str, Step] = {START: pin_inventory}


def _with(audit: Audit, **changes: object) -> Audit:
    return Audit.model_validate({**audit.model_dump(), **changes})


def _key(audit: Audit, meter: Meter) -> str:
    return START if meter.inventory is None else audit.status


@contextmanager
def _run_lock(store: Store) -> Iterator[None]:
    """The one-run-at-a-time lock of a state directory, held by a run and by a budget change."""
    with (store.path.parent / LOCK).open("a+b") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise AuditBusy("Another audit is running in this state directory") from exc
        yield


def settled_spend(store: Store, meter: Meter) -> float:
    """Dollars already spent. A call is journaled as it settles, which can be after the last meter write when a run
    crashes; the journal then holds the larger total, so the larger figure is the spend."""
    journaled = 0.0
    for event in store.events():
        if event.kind == "agent.call":
            journaled += decode_json(event.note)["cost"]
    return max(meter.spent, journaled)


class Engine:
    def __init__(
        self,
        store: Store,
        *,
        clock: Callable[[], float],
        cancelled: Callable[[], str | None],
        steps: Mapping[str, Step] = DEFAULT_STEPS,
        approvals: Approvals | None = None,
    ) -> None:
        """clock is a monotonic time in seconds. cancelled returns the reason for a request to stop, or None; the run
        checks it before every step and before every model call."""
        self.store = store
        self.backend: Backend | None = None  # set by run, once the run lock is held
        self._clock = clock
        self._cancelled = cancelled
        self._steps = steps
        self._approvals: Approvals = approvals or StoreApprovals(store)
        # Spend and time of earlier runs are kept in meter.json; the backend and clock count from this run's start.
        self._spent_base = 0.0
        self._elapsed_base = 0.0

    def run(self, make_backend: Callable[[Audit, float], Backend]) -> Audit:
        """Run the audit from its current status until it rests. make_backend is called under the run lock with the
        audit as stored and the dollars already spent, so its budget cannot be stale."""
        with _run_lock(self.store):
            return self._run(make_backend)

    def _run(self, make_backend: Callable[[Audit, float], Backend]) -> Audit:
        if self.store.torn_tail():
            # A torn final journal line is an interrupted write: it is not counted, and the next event cuts it off.
            self.store.record_event("journal.torn", note="Ignored a torn final journal line")
        meter = read_meter(self.store)
        spent = settled_spend(self.store, meter)
        audit = self._audit()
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
        audit = self._loop(audit, meter)
        meter.running = None
        self._sync(meter)
        return audit

    def _loop(self, audit: Audit, meter: Meter) -> Audit:
        stalls = 0
        while audit.status not in REST:
            key = _key(audit, meter)
            reason = self._limit_reason(audit) or self._round_reason(audit, meter, key)
            if reason is None:
                ctx = self._context(audit, meter)
                try:
                    result = self._steps.get(key, _unbuilt)(ctx)
                except AgentStop as exc:
                    reason = self._cancelled() or exc.reason
                except Exception as exc:  # a bug or an I/O error in a step holds the audit; it must not lose the run
                    reason = f"Step failed: {type(exc).__name__}: {str(exc)[:300]}"
                else:
                    if isinstance(result, Incomplete):
                        return self._commit(
                            _with(
                                audit,
                                status=AuditStatus.INCOMPLETE,
                                hold_reason=result.reason,
                                resume_from=None,
                            ),
                            meter,
                            "incomplete",
                            result.reason,
                        )
                    if isinstance(result, Hold):
                        reason = result.reason
                    else:
                        reason = self._refusal(key, audit, result)
                    if reason is None and isinstance(result, AuditStatus):
                        stalls = 0 if ctx.recorded or ctx.rounded else stalls + 1
                        audit = self._advance(audit, meter, result)
                        if stalls >= NO_PROGRESS_LIMIT and audit.status not in REST:
                            reason = (
                                f"No progress: {NO_PROGRESS_LIMIT} steps in a row recorded "
                                f"nothing new and used no round, last at {audit.status}"
                            )
            if reason is not None:
                audit = self._hold(audit, meter, reason)
        return audit

    def _context(self, audit: Audit, meter: Meter) -> Context:
        assert self.backend is not None
        return Context(
            store=self.store,
            backend=self.backend,
            audit=audit,
            meter=meter,
            gate=lambda: self._limit_reason(audit),
            seconds_left=lambda: audit.budget.wall_clock_seconds - self._elapsed(),
            sync=lambda: self._sync(meter),
        )

    def _refusal(self, key: str, audit: Audit, status: AuditStatus | Hold) -> str | None:
        """Why a step's status cannot be applied, or None when it can."""
        if (
            not isinstance(status, AuditStatus)
            or status in (AuditStatus.HELD, AuditStatus.INTERRUPTED, AuditStatus.INCOMPLETE)
            or status not in TRANSITIONS.get(key, frozenset())
        ):
            return INVALID_TRANSITION
        return self._gate(status) if status != audit.status else None

    def _gate(self, status: AuditStatus) -> str | None:
        """Entering a status needs the human decisions it rests on, checked against the head at the time."""
        head = self.store.head()
        if status is AuditStatus.DERIVING_FAS:
            if head.cas is None or head.approved_cas != head.cas:
                return "Cannot derive FAS: the CAS version is not approved"
            if (
                self.store.get(head.cas, CasVersion).qualification.status
                is not QualStatus.QUALIFIED
            ):
                return "Cannot derive FAS: the CAS version is not qualified"
            if head.cas in self.store.stale():
                return "Cannot derive FAS: the CAS version is stale"
            if not self._approvals.has_approval("cas.approval", head.cas):
                return "Cannot derive FAS: the CAS approval is not recorded"
        if status is AuditStatus.PUBLISHED:
            if (
                head.report is None
                or self.store.get(head.report, Report).state is not ReportState.PUBLISHED
            ):
                return "Cannot publish: there is no published report at head"
            if not self._approvals.has_approval("review.complete", head.report):
                return "Cannot publish: the review is not complete"
        return None

    def _limit_reason(self, audit: Audit) -> str | None:
        """Cancel, dollar and wall-clock limits: the stops that apply at any point in a step."""
        budget: Budget = audit.budget
        cancelled = self._cancelled()
        if cancelled is not None:
            return cancelled
        spent = self._spent_base + self.backend_spent()
        if spent >= budget.dollars:
            return f"Dollar budget reached: ${spent:.2f} of ${budget.dollars:.2f} spent"
        elapsed = self._elapsed()
        if elapsed >= budget.wall_clock_seconds:
            return (
                f"Wall-clock budget reached: {elapsed:.0f} of "
                f"{budget.wall_clock_seconds:.0f} seconds used"
            )
        return None

    def _round_reason(self, audit: Audit, meter: Meter, key: str) -> str | None:
        loop = LOOPS.get(key)
        if loop is not None and meter.rounds[loop] >= _round_cap(audit.budget, loop):
            return _cap_reason(loop, _round_cap(audit.budget, loop))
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
            _with(audit, status=audit.resume_from, hold_reason=None, resume_from=None),
            meter,
            "resumed",
            str(audit.resume_from),
        )

    def _advance(self, audit: Audit, meter: Meter, status: AuditStatus) -> Audit:
        return self._commit(
            _with(audit, status=status, hold_reason=None, resume_from=None),
            meter,
            "step",
            f"{audit.status} -> {status}",
        )

    def _hold(self, audit: Audit, meter: Meter, reason: str) -> Audit:
        return self._commit(
            _with(audit, status=AuditStatus.HELD, hold_reason=reason, resume_from=audit.status),
            meter,
            "held",
            reason,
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
    )
    Store.create(state, audit)
    return audit


def set_budget(store: Store, budget: Budget) -> Audit:
    """Replace the audit's budget with one that is raised or kept, as a new Audit record. Refused while a run holds
    the lock. A held audit stays held until it is run again, and then it continues past the cap it was held on."""
    with _run_lock(store):
        audit = store.get(store.head().audit, Audit)
        meter = read_meter(store)
        spent = settled_spend(store, meter)
        current = audit.budget
        for name, new, old, used in (
            ("dollar", budget.dollars, current.dollars, spent),
            ("wall-clock", budget.wall_clock_seconds, current.wall_clock_seconds, meter.elapsed),
            ("SCL round", budget.scl_rounds, current.scl_rounds, meter.rounds["scl"]),
            ("IVL round", budget.ivl_rounds, current.ivl_rounds, meter.rounds["ivl"]),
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
