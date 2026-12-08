"""The per-user runner queue: FIFO tickets for the work that uses the runner VM, shared by every STATE.

A ticket is live while its owner lock is flock-held, so a dead owner drops out on the next listing. The live ticket with
the lowest seq is the head, and only the head takes runner.lock. Every ticket change happens under Q/.lock. This module
must not import the journal writer (decisions, decision_store, service, bridge or cli).
"""

import fcntl
import json
import os
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

from . import canonical, evidence

POLL_SECONDS = 0.2
# Owner locks that enqueue created for CLI tickets (owner=None), held until turn drops the ticket.
_owned: dict[int, int] = {}


class Canceled(Exception):
    """A cancel arrived while the ticket waited for its turn, or the ticket was dropped before it ran."""


def _root() -> Path:
    root = Path.home() / "Library" / "Application Support" / "Hypertrial" / "queue"
    (root / "owners").mkdir(parents=True, exist_ok=True, mode=0o700)
    return root


@contextmanager
def _locked() -> Iterator[Path]:
    root = _root()
    fd = os.open(root / ".lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield root
    finally:
        os.close(fd)


def _path(root: Path, seq: int) -> Path:
    return root / f"{seq:010d}.json"


def _owner_live(owner: Path) -> bool:
    """True while some process holds the owner lock. The probe takes and drops the lock only when nobody holds it."""
    try:
        fd = os.open(owner, os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return False
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    finally:
        os.close(fd)
    return False


def _live(root: Path) -> list[dict]:
    """The live tickets in seq order. Tickets whose owner is gone are unlinked. Call under Q/.lock."""
    live = []
    for path in sorted(root.glob("*.json")):  # zero-padded names sort by seq
        ticket = json.loads(path.read_bytes())
        if _owner_live(Path(ticket["owner"])):
            live.append(ticket)
        else:
            path.unlink()
    return live


def enqueue(kind: str, ref: str, state: Path, label: str, owner: Path | None) -> int:
    """Allocate the next seq for a ticket and return it. owner is the owner lock the caller holds, or None for a CLI
    ticket: this module then creates owners/<seq>.lock, holds it until turn drops the ticket, and the process's
    death releases it."""
    with _locked() as root:
        counter = root / "next"
        seq = (int(counter.read_text()) if counter.exists() else 0) + 1
        evidence.write_record(counter, str(seq).encode())
        if owner is None:
            owner = root / "owners" / f"{seq}.lock"
            fd = os.open(owner, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
            fcntl.flock(fd, fcntl.LOCK_EX)
            _owned[seq] = fd
        ticket = {"version": 1, "seq": seq, "kind": kind, "ref": ref, "state": str(state), "label": label,
                  "owner": str(owner), "createdAt": evidence.now()}
        evidence.write_record(_path(root, seq), canonical.json_bytes(ticket))
    return seq


def _take(seq: int, runner: int) -> bool:
    """Start the ticket if it is the head and runner.lock is free. Under Q/.lock, so no ticket can join ahead of it."""
    with _locked() as root:
        live = _live(root)
        if all(ticket["seq"] != seq for ticket in live):
            raise Canceled("The queue ticket was dropped before it ran")
        if live[0]["seq"] != seq:
            return False
        try:
            fcntl.flock(runner, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        live[0]["startedAt"] = evidence.now()
        evidence.write_record(_path(root, seq), canonical.json_bytes(live[0]))
        return True


def drop(seq: int) -> None:
    """Remove a ticket and release the owner lock this process took for it."""
    with _locked() as root:
        _path(root, seq).unlink(missing_ok=True)
        fd = _owned.pop(seq, None)
        if fd is not None:
            os.close(fd)
            (root / "owners" / f"{seq}.lock").unlink(missing_ok=True)


@contextmanager
def turn(seq: int, cancelled: Callable[[], bool]) -> Iterator[None]:
    """Wait until seq is the head, hold runner.lock while the block runs, then drop the ticket.

    Raises Canceled while waiting when cancelled() is true. The ticket and runner.lock are released on every exit.
    """
    runner = os.open(_root() / "runner.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        while True:
            if cancelled():
                raise Canceled("Canceled while waiting for the runner")
            if _take(seq, runner):
                break
            time.sleep(POLL_SECONDS)
        yield
    finally:
        try:
            drop(seq)
        finally:
            os.close(runner)


def entries() -> list[dict]:
    """The live tickets in order, with 1-based positions. Dead tickets are unlinked on the way."""
    if not (Path.home() / "Library" / "Application Support" / "Hypertrial" / "queue").is_dir():
        return []  # a read never creates the queue; only enqueue does
    with _locked() as root:
        live = _live(root)
    return [{"seq": ticket["seq"], "position": position, "kind": ticket["kind"], "ref": ticket["ref"],
             "state": ticket["state"], "label": ticket["label"], "running": "startedAt" in ticket,
             "createdAt": ticket["createdAt"]} for position, ticket in enumerate(live, 1)]


def position(seq: int) -> int | None:
    return next((entry["position"] for entry in entries() if entry["seq"] == seq), None)
