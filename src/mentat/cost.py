"""The dollar cap on Claude calls. An in-flight call holds a reservation, so settled spend plus reservations never exceeds the cap."""

import threading
from collections.abc import Callable
from fractions import Fraction

from . import pricing
from .agent_claude import MAX_TOKENS, MODEL, ClaudeAgent

_CALL_RESERVE_UNITS = pricing.claude_worst_case_units(
    MAX_TOKENS
)  # a full context and the output limit


def _billed(result: dict) -> int:
    """Cost in billing units of every billed usage in one call; a call without usage raises ValueError."""
    usages = [event.get("usage") for event in result.get("events", [])]
    if result.get("usage") is not None:  # a billed response whose call failed afterwards
        usages.append(result["usage"])
    return sum(pricing.claude_units(usage) for usage in usages)


class CostCap:
    def __init__(
        self,
        agent: ClaudeAgent,
        cap: float,
        stop: Callable[[], object],
        stopping: Callable[[], bool],
    ) -> None:
        self._agent, self._stop, self._stopping = agent, stop, stopping
        self._cap_units = Fraction(str(cap)) * pricing.UNITS_PER_DOLLAR
        self._idle = threading.Condition()
        self._spent_units: int | Fraction = 0
        self._reserved_units = 0  # the reservations of in-flight calls, released when they settle
        self._in_flight = 0
        self.reason: str | None = None  # why new calls stop

    def _fits(self) -> bool:
        """Whether a call's reservation fits under the cap beside settled spend and the other in-flight reservations."""
        return self._spent_units + self._reserved_units + _CALL_RESERVE_UNITS <= self._cap_units

    def run(self, prompt: str, schema: dict, *, timeout_seconds: int) -> dict:
        with self._idle:
            # A call starts only when its reservation fits. Waiting for in-flight calls to settle can make room for it.
            self._idle.wait_for(
                lambda: self.reason is not None or self._fits() or self._in_flight == 0
            )
            halted = (
                self.reason is None and not self._fits()
            )  # nothing in flight can free room: the cap stops the session
            if halted:
                self.reason = "cost cap reached"
            refusal = self.reason
            if refusal is None:
                self._in_flight += 1
                self._reserved_units += _CALL_RESERVE_UNITS
        if halted:
            self._stop()
        if refusal is not None:
            return _refused(refusal)
        try:
            result = self._agent.run(prompt, schema, timeout_seconds=timeout_seconds)
        except Exception:
            self._settle(0, "agent call raised")
            raise
        if result.get(
            "usage_unknown"
        ):  # billed but unreadable: settles at the worst case, so the cap still holds
            cost = _CALL_RESERVE_UNITS
            # A call cut short by our own stop ends the run as that stop; it is not an unmetered call.
            cancelled = result.get("cancelled") is True and self._stopping()
            reason = None if cancelled else "usage unknown"
        else:
            try:
                cost, reason = _billed(result), None
            except ValueError:
                cost, reason = 0, "usage not reported"
        self._settle(cost, reason)
        if reason is not None:
            return _refused(reason)
        return result

    def _settle(self, cost: int | Fraction, reason: str | None) -> None:
        with self._idle:
            self._in_flight -= 1
            self._reserved_units -= _CALL_RESERVE_UNITS
            self._spent_units += cost
            stop = reason or ("cost cap reached" if self._spent_units >= self._cap_units else None)
            newly_stopped = self.reason is None and stop is not None
            if newly_stopped:
                self.reason = stop
            self._idle.notify_all()
        if newly_stopped:
            self._stop()

    def cancel_all(self) -> None:
        self._stop()  # the stop is recorded first, so a call cut by this cancel is not judged a model failure
        self._agent.cancel_all()


def _refused(error: str) -> dict:
    return {
        "status": "failed",
        "error": error,
        "events": [],
        "session_id": None,
        "model": MODEL,
        "backend": "claude",
    }
