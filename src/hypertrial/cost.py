"""The dollar cap on Claude calls. An in-flight call holds a reservation, so settled spend plus reservations never exceeds the cap."""

import json
import threading
from collections.abc import Callable
from fractions import Fraction

from . import pricing
from .agent_claude import ClaudeAgent, Effort

_FRAMING_BYTES = 4096  # the API adds framing and structured-output instructions to the input; a fixed allowance covers them


def _reservation(model: str, system: str, prompt: str, schema: dict, max_tokens: int) -> int:
    """The most one call can cost. A token is at least one byte, so the system, prompt and schema bytes bound the input tokens."""
    prompt_bound = (
        len(system.encode("utf-8"))
        + len(prompt.encode("utf-8"))
        + len(json.dumps(schema).encode("utf-8"))
        + _FRAMING_BYTES
    )
    return pricing.claude_worst_case_units(model, prompt_bound, max_tokens)


def _billed(model: str, result: dict) -> int:
    """Cost in billing units of every billed usage in one call; a call without usage raises ValueError."""
    usages = [event.get("usage") for event in result.get("events", [])]
    if result.get("usage") is not None:  # a billed response whose call failed afterwards
        usages.append(result["usage"])
    return sum(pricing.claude_units(model, usage) for usage in usages)


def _outcome(
    model: str, result: dict, reserve: int, stopping: Callable[[], bool]
) -> tuple[int | Fraction, str | None]:
    """What a finished call costs, and why the run must stop if it must. A call settles at most one reservation:
    the agent retries only attempts that are provably unbilled, so an unknown outcome is the call's only attempt."""
    if result.get("usage_unknown"):
        # Billed but not readable, and partial usage is only a lower bound: it settles at the reservation.
        # A call cut short by our own stop ends the run as that stop; it is not an unmetered call.
        if result.get("cancelled") is True and stopping():
            return reserve, None
        return reserve, "usage unknown"
    try:
        return _billed(model, result), None
    except ValueError:
        return reserve, "usage not reported"


class CostCap:
    def __init__(
        self,
        agent: ClaudeAgent,
        cap: float,
        stop: Callable[[], object],
        stopping: Callable[[], bool],
        spent: float = 0,
    ) -> None:
        """cap and spent are dollars; spent is the settled spend of an earlier run being resumed."""
        if spent < 0:
            raise ValueError("spent must not be negative")
        self._agent, self._stop, self._stopping = agent, stop, stopping
        self._cap_units = Fraction(str(cap)) * pricing.UNITS_PER_DOLLAR
        self._idle = threading.Condition()
        self._spent_units: int | Fraction = Fraction(str(spent)) * pricing.UNITS_PER_DOLLAR
        self._reserved_units = 0  # the reservations of in-flight calls, released when they settle
        self._in_flight = 0
        self.reason: str | None = None  # why new calls stop

    @property
    def spent_dollars(self) -> float:
        """Settled spend in dollars, for display and for persisting so a run can resume."""
        with self._idle:
            return float(self._spent_units / pricing.UNITS_PER_DOLLAR)

    def _fits(self, reserve: int) -> bool:
        """Whether a reservation fits under the cap beside settled spend and the other in-flight reservations."""
        return self._spent_units + self._reserved_units + reserve <= self._cap_units

    def run(
        self,
        system: str,
        prompt: str,
        schema: dict,
        *,
        timeout_seconds: int,
        max_tokens: int,
        effort: Effort,
    ) -> dict:
        reserve = _reservation(self._agent.model, system, prompt, schema, max_tokens)
        with self._idle:
            # A call starts only when its reservation fits. Waiting for in-flight calls to settle can make room for it.
            self._idle.wait_for(
                lambda: self.reason is not None or self._fits(reserve) or self._in_flight == 0
            )
            halted = self.reason is None and not self._fits(
                reserve
            )  # nothing in flight can free room: the cap stops the session
            if halted:
                # With nothing spent yet, the refusal is about this call's size, not about spend.
                if self._spent_units:
                    self.reason = "cost cap reached"
                else:
                    remaining = (
                        max(0, self._cap_units - self._reserved_units) / pricing.UNITS_PER_DOLLAR
                    )
                    self.reason = (
                        f"The call's worst case (${reserve / pricing.UNITS_PER_DOLLAR:.4f}) "
                        f"does not fit the remaining budget (${float(remaining):.4f})"
                    )
            refusal = self.reason
            if refusal is None:
                self._in_flight += 1
                self._reserved_units += reserve
        if halted:
            self._stop()
        if refusal is not None:
            return _refused(refusal, self._agent.model)
        cost: int | Fraction = (
            reserve  # a call that raises may have been sent, so it is charged its reservation
        )
        reason: str | None = "agent call raised"
        try:
            result = self._agent.run(
                system,
                prompt,
                schema,
                timeout_seconds=timeout_seconds,
                max_tokens=max_tokens,
                effort=effort,
            )
            cost, reason = _outcome(self._agent.model, result, reserve, self._stopping)
        finally:
            self._settle(cost, reason, reserve)
        # The call's own cost: the shared total also moves with the calls that overlap it.
        settled = result if reason is None else _refused(reason, self._agent.model)
        return {**settled, "cost_dollars": float(cost / pricing.UNITS_PER_DOLLAR)}

    def _settle(self, cost: int | Fraction, reason: str | None, reserve: int) -> None:
        with self._idle:
            self._in_flight -= 1
            self._reserved_units -= reserve
            self._spent_units += cost
            stop = reason or ("cost cap reached" if self._spent_units >= self._cap_units else None)
            newly_stopped = self.reason is None and stop is not None
            if newly_stopped:
                self.reason = stop
            self._idle.notify_all()
        if newly_stopped:
            self._stop()

    def worst_case_dollars(
        self, model: str, system: str, prompt: str, schema: dict, max_tokens: int
    ) -> float:
        """The most one call with this prompt can cost, in dollars: what its reservation holds."""
        return _reservation(model, system, prompt, schema, max_tokens) / pricing.UNITS_PER_DOLLAR

    def cancel_all(self) -> None:
        self._stop()  # the stop is recorded first, so a call cut by this cancel is not judged a model failure
        self._agent.cancel_all()


def _refused(error: str, model: str) -> dict:
    return {
        "status": "failed",
        "error": error,
        "events": [],
        "session_id": None,
        "model": model,
        "backend": "claude",
        "cost_dollars": 0.0,
    }
