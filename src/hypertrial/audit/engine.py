"""The audit engine: the status state machine, the shared stop conditions, crash recovery and the Start node.

run() dispatches the audit's status to its step, persists the result with an event, and stops at a status that waits for a
person, at a terminal status, or when a stop condition holds the audit. A step is a function of its Context, so later nodes
register in the steps mapping without changing the loop. meter.json beside the records holds what the records do not: spend,
elapsed time, rounds used, the status a held or interrupted audit resumes from, the running marker and the pinned inventory.
"""

import fcntl
import os
import secrets
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Literal

from pydantic import AwareDatetime, BaseModel, ConfigDict, Field

from .. import gitio
from ..canonical import decode_json, json_bytes
from ..runtime import git
from ..state import write_record
from . import inventory
from .agents import AgentStop, Backend
from .records import Audit, AuditStatus, Budget, Digest, Record, Scope
from .store import Store

METER = "meter.json"
LOCK = ".run.lock"  # in the audits directory: one run at a time per state directory
NO_PROGRESS_LIMIT = 2  # consecutive steps that return the same status and record nothing new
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


class AuditBusy(RuntimeError):
    """Another audit run holds this state directory's run lock."""

    code = "conflict"  # the wire code the bridge reports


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
    resume_from: AuditStatus | None = None  # the status a held or interrupted audit continues from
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


@dataclass
class Context:
    """What a step works with. Writing a record counts as progress, so a step that writes nothing new is a stall."""

    store: Store
    backend: Backend
    audit: Audit
    meter: Meter
    recorded: bool = False

    def put(self, record: Record) -> str:
        self.recorded = True
        return self.store.put(record)

    def use_round(self) -> None:
        loop = LOOPS.get(self.audit.status)
        if loop is None:
            raise ValueError(f"{self.audit.status} is not a loop that counts rounds")
        self.meter.rounds[loop] += 1


@dataclass(frozen=True)
class Hold:
    """A step's own reason to hold the audit, in plain words."""

    reason: str


Step = Callable[[Context], AuditStatus | Hold]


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
        backend: Backend,
        *,
        clock: Callable[[], float],
        cancelled: Callable[[], bool],
        steps: Mapping[str, Step] = DEFAULT_STEPS,
    ) -> None:
        """clock is a monotonic time in seconds. cancelled reports a request to stop; the run checks it before every step."""
        self.store = store
        self.backend = backend
        self._clock = clock
        self._cancelled = cancelled
        self._steps = steps
        # Spend and time of earlier runs are kept in meter.json; the backend and clock count from this run's start.
        self._spent_base = 0.0
        self._elapsed_base = 0.0

    def run(self) -> Audit:
        """Run the audit from its current status until it rests. A held or interrupted audit resumes where it stopped."""
        with _run_lock(self.store):
            return self._run()

    def _run(self) -> Audit:
        meter = read_meter(self.store)
        meter.spent = settled_spend(self.store, meter)
        self._spent_base = meter.spent - self.backend.spent_dollars
        self._elapsed_base = meter.elapsed - self._clock()
        audit = self._audit()
        if (
            meter.running is not None
        ):  # the lock is ours, so the run that wrote this marker has gone
            pid, meter.running = meter.running.pid, None
            if audit.status not in REST and audit.status is not AuditStatus.INTERRUPTED:
                meter.resume_from = audit.status
                reason = f"Run stopped before it finished (process {pid} is gone)"
                audit = self._commit(
                    _with(audit, status=AuditStatus.INTERRUPTED, hold_reason=reason),
                    meter,
                    "interrupted",
                    reason,
                )
        if audit.status in (AuditStatus.HELD, AuditStatus.INTERRUPTED):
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
            reason = self._stop_reason(audit, meter)
            if reason is None:
                ctx = Context(self.store, self.backend, audit, meter)
                try:
                    result = self._steps.get(_key(audit, meter), _unbuilt)(ctx)
                except AgentStop as exc:
                    reason = CANCELLED if self._cancelled() else exc.reason
                else:
                    if isinstance(result, Hold):
                        reason = result.reason
                    else:
                        stalls = 0 if ctx.recorded or result != audit.status else stalls + 1
                        audit = self._advance(audit, meter, result)
                        if stalls >= NO_PROGRESS_LIMIT and audit.status not in REST:
                            reason = (
                                f"No progress: {NO_PROGRESS_LIMIT} steps in a row returned "
                                f"{audit.status} and recorded nothing new"
                            )
            if reason is not None:
                audit = self._hold(audit, meter, reason)
        return audit

    def _stop_reason(self, audit: Audit, meter: Meter) -> str | None:
        budget: Budget = audit.budget
        if self._cancelled():
            return CANCELLED
        spent = self._spent_base + self.backend.spent_dollars
        if spent >= budget.dollars:
            return f"Dollar budget reached: ${spent:.2f} of ${budget.dollars:.2f} spent"
        elapsed = self._elapsed_base + self._clock()
        if elapsed >= budget.wall_clock_seconds:
            return (
                f"Wall-clock budget reached: {elapsed:.0f} of "
                f"{budget.wall_clock_seconds:.0f} seconds used"
            )
        loop = LOOPS.get(_key(audit, meter))
        if loop is not None:
            cap = budget.scl_rounds if loop == "scl" else budget.ivl_rounds
            if meter.rounds[loop] >= cap:
                return f"{loop.upper()} round cap reached: {cap} rounds used"
        return None

    def _resume(self, audit: Audit, meter: Meter) -> Audit:
        if meter.resume_from is None:
            raise ValueError(f"audit is {audit.status} but records no status to resume from")
        target, meter.resume_from = meter.resume_from, None
        return self._commit(
            _with(audit, status=target, hold_reason=None), meter, "resumed", str(target)
        )

    def _advance(self, audit: Audit, meter: Meter, status: AuditStatus) -> Audit:
        return self._commit(
            _with(audit, status=status, hold_reason=None),
            meter,
            "step",
            f"{audit.status} -> {status}",
        )

    def _hold(self, audit: Audit, meter: Meter, reason: str) -> Audit:
        meter.resume_from = audit.status
        return self._commit(
            _with(audit, status=AuditStatus.HELD, hold_reason=reason), meter, "held", reason
        )

    def _commit(self, audit: Audit, meter: Meter, kind: str, note: str) -> Audit:
        """Write the meter, then the audit as a new record, the head and an event. The meter goes first: a crash between
        the two leaves the audit at its old status with the meter's newer side state, which the next run reconciles."""
        self._sync(meter)
        digest = self.store.put(audit)
        self.store.set_head(audit=digest)
        self.store.record_event(kind, digest, note)
        return audit

    def _sync(self, meter: Meter) -> None:
        meter.spent = self._spent_base + self.backend.spent_dollars
        meter.elapsed = self._elapsed_base + self._clock()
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
        digest = store.put(changed)
        store.set_head(audit=digest)
        store.record_event("budget", digest, "budget raised or kept")
        return changed
