"""Trace harness: interprets one declarative trace against a Python package.

Stdlib only, Python 3.10 or newer, one file. execute.py copies this file into the sandbox and runs it with the
target's own interpreter, so it must not import hypertrial. The trace is data: `construct` binds an object from a
dotted path under an allow-listed package, and `call` invokes a public method or reads a public attribute on a bound
object. Each step's expectation is compared with what it returned or raised, and every step runs unless it depends on
an object that never got built.

Input: one JSON document, on stdin or as the single argument when run with `-c`:
    {"allow": ["<top-level package>", ...], "steps": [<step>, ...]}
    step: {"op": "construct", "id", "target", "args", "expect"}
          {"op": "call", "id", "receiver", "method", "args", "expect"}
    expect: {"observation": <id>, "obligations": [<ref>, ...] (ignored here),
             "outcome": {"kind": "returns", "value": <json>}
                                             | {"kind": "raises", "exception": <class name>}}
Output: one JSON document on stdout, with no trailing newline:
    {"observations": [{"step", "observation", "observed", "matched"}], "unattempted": [{"step", "reason"}],
     "outcome": "passed" | "failed" | "stopped" | "error"}, plus "reason" when the outcome is "error".
    observed: {"returned": <json>} or {"raised": <class name>, "message": <text>}
Outcome: failed if any observation mismatched, else stopped if any step is unattempted, else passed. error means the
trace was refused or the harness failed; no step then counts as attempted.
"""

from __future__ import annotations

import contextlib
import importlib
import inspect
import json
import math
import os
import re
import signal
import sys

MAX_STEPS = 500
MAX_OUTPUT = 512 * 1024  # bytes of stdout; a larger document is replaced by an error document
MAX_VALUE = 1024  # bytes of canonical JSON kept for one returned value; a larger one is summarised by its repr
MAX_MESSAGE = 512
STEP_SECONDS = 10  # wall-clock limit for one construct or call
_NAME = re.compile(
    r"[A-Za-z][A-Za-z0-9_]*\Z"
)  # a path part or method: no leading underscore, so no dunders
_OPS = ("construct", "call")


class RefusedTrace(Exception):
    """The trace is refused before any step runs; the whole run is an error."""


class _StepTimeout(BaseException):
    """Raised by the step alarm. A BaseException, so a target's `except Exception` does not swallow it."""


class _NotJson(Exception):
    pass


def canonical(value) -> str:
    """The one JSON text a value has: sorted keys, no spaces, no NaN or infinity."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def matches(expected: dict, observed: dict) -> bool:
    """Whether an observed outcome meets an expected one. Returned values compare as canonical JSON, so 1 and true differ."""
    if expected["kind"] == "returns":
        return "returned" in observed and canonical(observed["returned"]) == canonical(
            expected["value"]
        )
    return observed.get("raised") == expected["exception"]


def _plain(value):
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, int):
        return int(value)
    if isinstance(value, float):
        if not math.isfinite(value):
            raise _NotJson
        return float(value)
    if isinstance(value, str):
        return str(value)
    if isinstance(value, (list, tuple)):
        return [_plain(item) for item in value]
    if isinstance(value, dict) and all(isinstance(key, str) for key in value):
        return {str(key): _plain(item) for key, item in value.items()}
    raise _NotJson


def _repr(value) -> str:
    try:
        # Memory addresses differ between runs, so they are dropped: the same object always has the same summary.
        return re.sub(r" at 0x[0-9A-Fa-f]+", "", repr(value))
    except Exception:  # a target's __repr__ may fail; the observation still records the type
        return "<unrepresentable>"


def normalise(value):
    """The returned value as JSON. A value JSON cannot carry, or one too large, becomes {"repr", "type"}."""
    try:
        plain = _plain(value)
        if len(canonical(plain)) <= MAX_VALUE:
            return plain
    except (_NotJson, RecursionError):
        pass
    return {"repr": _repr(value)[:MAX_VALUE], "type": type(value).__qualname__}


def _message(exc: BaseException) -> str:
    try:
        return str(exc)[:MAX_MESSAGE]
    except Exception:
        return ""


def _refuse_constant(name: str):
    raise RefusedTrace(f"input contains {name}, which is not JSON")


def _is_outcome(value) -> bool:
    if not isinstance(value, dict) or value.get("kind") not in ("returns", "raises"):
        return False
    if value["kind"] == "returns":
        return set(value) == {"kind", "value"}
    return set(value) == {"kind", "exception"} and isinstance(value["exception"], str)


def _validate(doc) -> tuple[set[str], list[dict]]:
    """Refuse the whole trace on any structural fault, including a path outside the allow-listed packages."""
    if not isinstance(doc, dict) or set(doc) != {"allow", "steps"}:
        raise RefusedTrace("input must be an object with exactly allow and steps")
    allow, steps = doc["allow"], doc["steps"]
    if (
        not isinstance(allow, list)
        or not allow
        or not all(isinstance(name, str) and _NAME.match(name) for name in allow)
    ):
        raise RefusedTrace("allow must list top-level package names")
    if not isinstance(steps, list) or not 1 <= len(steps) <= MAX_STEPS:
        raise RefusedTrace(f"a trace has 1 to {MAX_STEPS} steps")
    allowed = set(allow)
    built: set[str] = set()
    ids: set[str] = set()
    observations: set[str] = set()
    for step in steps:
        if not isinstance(step, dict) or step.get("op") not in _OPS:
            raise RefusedTrace("every step is a construct or call object")
        if not isinstance(step.get("id"), str) or not isinstance(step.get("args"), list):
            raise RefusedTrace("every step has an id and a list of args")
        expect = step.get("expect")
        if (
            not isinstance(expect, dict)
            or not set(expect) <= {"observation", "obligations", "outcome"}
            or not {"observation", "outcome"} <= set(expect)
            or not isinstance(expect["observation"], str)
            or not _is_outcome(expect["outcome"])
        ):
            raise RefusedTrace(f"step {step['id']} has no valid expectation")
        if step["id"] in ids or expect["observation"] in observations:
            raise RefusedTrace(f"step {step['id']} repeats an id")
        ids.add(step["id"])
        observations.add(expect["observation"])
        if step["op"] == "construct":
            if set(step) != {"op", "id", "target", "args", "expect"} or not isinstance(
                step["target"], str
            ):
                raise RefusedTrace(f"step {step['id']} is malformed")
            parts = step["target"].split(".")
            if parts[0] not in allowed or not all(_NAME.match(part) for part in parts):
                raise RefusedTrace(f"{step['target']} is outside the allowed packages")
            built.add(step["id"])
        else:
            if set(step) != {"op", "id", "receiver", "method", "args", "expect"}:
                raise RefusedTrace(f"step {step['id']} is malformed")
            if not _NAME.match(str(step["method"])):
                raise RefusedTrace(f"method {step['method']!r} is not a public name")
            if not isinstance(step["receiver"], str) or step["receiver"] not in built:
                raise RefusedTrace(f"step {step['id']} calls an object no earlier step built")
    return allowed, steps


def _resolve(target: str, allowed: set[str]):
    """The class or function at a dotted path under an allowed package. Imports happen here, inside the step."""
    parts = target.split(".")
    if parts[0] not in allowed:
        raise RefusedTrace(f"{target} is outside the allowed packages")
    obj = importlib.import_module(parts[0])
    for index in range(2, len(parts) + 1):
        name = parts[index - 1]
        if hasattr(obj, name):
            obj = getattr(obj, name)
        elif inspect.ismodule(obj):
            obj = importlib.import_module(".".join(parts[:index]))
        else:
            raise AttributeError(f"{'.'.join(parts[: index - 1])} has no attribute {name}")
    if not (inspect.isclass(obj) or inspect.isfunction(obj)):
        raise TypeError(f"{target} is not a class or function")
    return obj


def _call(obj, method: str, args: list):
    attribute = getattr(obj, method)
    if callable(attribute):
        return attribute(*args)
    if args:
        raise TypeError(f"{method} is an attribute, not a method, and takes no arguments")
    return attribute


def _attempt(action) -> tuple[dict, object, bool]:
    """Run one action under the step alarm; return (observed outcome, its value, whether it returned)."""

    def alarm(signum, frame):
        raise _StepTimeout()

    previous = signal.signal(signal.SIGALRM, alarm)
    signal.setitimer(signal.ITIMER_REAL, STEP_SECONDS)
    try:
        value = action()
        return {"returned": normalise(value)}, value, True
    except _StepTimeout:
        return (
            {"raised": "StepTimeout", "message": f"step exceeded {STEP_SECONDS} seconds"},
            None,
            False,
        )
    except BaseException as exc:  # a target's failure is an observation, whatever its class
        return {"raised": type(exc).__name__, "message": _message(exc)}, None, False
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def _run(steps: list[dict], allowed: set[str]) -> tuple[list[dict], list[dict]]:
    bound: dict[str, object] = {}
    observations: list[dict] = []
    unattempted: list[dict] = []
    for step in steps:
        if step["op"] == "construct":
            observed, value, ok = _attempt(
                lambda step=step: _resolve(step["target"], allowed)(*step["args"])
            )
            if ok:
                bound[step["id"]] = value
        elif step["receiver"] not in bound:
            unattempted.append(
                {"step": step["id"], "reason": f"receiver {step['receiver']} was not constructed"}
            )
            continue
        else:
            observed, _, _ = _attempt(
                lambda step=step: _call(bound[step["receiver"]], step["method"], step["args"])
            )
        expect = step["expect"]
        observations.append(
            {
                "step": step["id"],
                "observation": expect["observation"],
                "observed": observed,
                "matched": matches(expect["outcome"], observed),
            }
        )
    return observations, unattempted


def _error(reason: str) -> dict:
    return {
        "observations": [],
        "unattempted": [],
        "outcome": "error",
        "reason": reason[:MAX_MESSAGE],
    }


def interpret(payload: str) -> dict:
    """Run the trace in `payload` and return its output document. RefusedTrace when the trace is refused."""
    try:
        doc = json.loads(payload, parse_constant=_refuse_constant)
    except ValueError as exc:
        raise RefusedTrace("input is not JSON") from exc
    allowed, steps = _validate(doc)
    # The target's own output would corrupt the document, so it is discarded.
    with open(os.devnull, "w") as sink:
        with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
            observations, unattempted = _run(steps, allowed)
    if any(not item["matched"] for item in observations):
        outcome = "failed"
    elif unattempted:
        outcome = "stopped"
    else:
        outcome = "passed"
    return {"observations": observations, "unattempted": unattempted, "outcome": outcome}


def harness_output(payload: str) -> str:
    """The output document for `payload` as text, never raising: a refused or failed run is an error document."""
    try:
        result = interpret(payload)
    except RefusedTrace as exc:
        result = _error(str(exc))
    except Exception as exc:  # the harness itself failed; the trace is not judged
        result = _error(f"harness failed: {type(exc).__name__}")
    text = canonical(result)
    if len(text.encode("utf-8")) > MAX_OUTPUT:
        text = canonical(_error("output exceeded the size limit"))
    return text


def main(argv: list[str]) -> int:
    payload = argv[1] if len(argv) > 1 else sys.stdin.read()
    sys.stdout.write(harness_output(payload))
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
