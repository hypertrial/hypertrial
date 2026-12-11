"""The agents an audit calls: each ask is one fresh context, answered by a schema and checked by the caller's parse.

Generators draft and Discriminators judge. Callers pass only the artifact, its sources and the task, so a Discriminator never
sees a Generator's reasoning. ClaudeBackend makes the real calls through CostCap; FakeBackend answers from a script for tests.
"""

from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Any, Literal, Protocol

from ..canonical import decode_json, json_bytes
from ..cost import CostCap

Role = Literal["generator", "discriminator"]
TIMEOUT_SECONDS = 900
MAX_TOKENS = 32_000  # output, thinking included: a call that runs out of tokens is an AgentStop, not a partial answer

PREAMBLES: dict[Role, str] = {
    "generator": "You are a Generator in an audit of existing software. Produce the artifact the task asks for from the payload alone. Answer only with JSON that matches the schema.",
    "discriminator": "You are an independent Discriminator. You see only the artifact, its sources and this task. Judge the artifact against its sources, not against any other reasoning. Answer only with JSON that matches the schema.",
}


class AgentStop(Exception):
    """A call that cannot be made or failed: the engine holds the audit with this plain reason."""

    def __init__(self, reason: str) -> None:
        super().__init__(reason)
        self.reason = reason


class Backend(Protocol):
    @property
    def spent_dollars(self) -> float: ...

    def ask[T](
        self,
        role: Role,
        task: str,
        payload: dict[str, Any],
        schema: dict[str, Any],
        parse: Callable[[dict[str, Any]], T] = dict,
    ) -> T:
        """Return the answer parsed by `parse`; raise AgentStop when no valid answer can be had."""
        ...

    def cancel_all(self) -> None: ...


def _prompt(role: Role, task: str, payload: dict[str, Any]) -> str:
    return f"{PREAMBLES[role]}\n\nTask: {task}\n\nPayload:\n{json_bytes(payload).decode()}"


def _parsed[T](task: str, answer: object, parse: Callable[[dict[str, Any]], T]) -> T:
    if not isinstance(answer, dict):
        raise AgentStop(f"invalid answer for {task}")
    try:
        return parse(answer)
    except ValueError as exc:  # a pydantic ValidationError is a ValueError
        raise AgentStop(f"invalid answer for {task}") from exc


class ClaudeBackend:
    def __init__(
        self,
        model: str,
        cost_cap: CostCap,
        *,
        on_call: Callable[[dict[str, Any]], object] | None = None,
    ) -> None:
        """on_call receives each call that reached the API or was refused: role, task, model, cost in dollars, status."""
        self.model = model
        self._cost = cost_cap
        self._on_call = on_call

    @property
    def spent_dollars(self) -> float:
        return self._cost.spent_dollars

    def cancel_all(self) -> None:
        self._cost.cancel_all()

    def ask[T](
        self,
        role: Role,
        task: str,
        payload: dict[str, Any],
        schema: dict[str, Any],
        parse: Callable[[dict[str, Any]], T] = dict,
    ) -> T:
        before = self._cost.spent_dollars
        result = self._cost.run(
            _prompt(role, task, payload),
            schema,
            timeout_seconds=TIMEOUT_SECONDS,
            max_tokens=MAX_TOKENS,
        )
        if self._on_call is not None:
            self._on_call(
                {
                    "role": role,
                    "task": task,
                    "model": self.model,
                    "cost": self._cost.spent_dollars - before,
                    "status": result["status"],
                }
            )
        if result["status"] != "succeeded":
            raise AgentStop(result.get("error") or f"{task} call failed")
        try:
            answer: object = decode_json(result["answer"])
        except ValueError as exc:
            raise AgentStop(f"invalid answer for {task}") from exc
        return _parsed(task, answer, parse)


@dataclass(frozen=True)
class Call:
    role: Role
    task: str
    payload: dict[str, Any]
    schema: dict[str, Any]


class FakeBackend:
    """Answers from a script keyed by task. A list is consumed in order, a dict answers every call, and an AgentStop entry raises."""

    def __init__(
        self,
        script: Mapping[str, dict[str, Any] | list[dict[str, Any] | AgentStop]],
        *,
        spent: float = 0.0,
        cost_per_call: float = 0.0,
    ) -> None:
        self._script = {
            task: list(answers) if isinstance(answers, list) else answers
            for task, answers in script.items()
        }
        self._spent = spent
        self._cost_per_call = cost_per_call
        self.calls: list[Call] = []  # what the backend received, so tests can check each payload
        self.cancelled = False

    @property
    def spent_dollars(self) -> float:
        return self._spent

    def cancel_all(self) -> None:
        self.cancelled = True

    def ask[T](
        self,
        role: Role,
        task: str,
        payload: dict[str, Any],
        schema: dict[str, Any],
        parse: Callable[[dict[str, Any]], T] = dict,
    ) -> T:
        self.calls.append(Call(role, task, payload, schema))
        if self.cancelled:
            raise AgentStop("operation cancelled")
        self._spent += self._cost_per_call
        scripted = self._script.get(task)
        if scripted is None:
            raise AssertionError(f"FakeBackend has no scripted answer for {task!r}")
        if isinstance(scripted, list):
            if not scripted:
                raise AssertionError(f"FakeBackend has no scripted answer left for {task!r}")
            answer = scripted.pop(0)
        else:
            answer = scripted
        if isinstance(answer, AgentStop):
            raise answer
        return _parsed(task, answer, parse)
