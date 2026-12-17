"""Trace harness: interprets one declarative trace against a Python package.

Stdlib only, one file. execute.py copies this file into the sandbox and runs it with the target's own interpreter,
so it must not import hypertrial and must parse on every version the target may use (the test parses it as 3.10). The trace is data: `construct` binds an object from a
dotted path under an allow-listed package, and `call` invokes a public method or reads a public attribute on a bound
object, or applies one of OPERATIONS to it (len, bool, iteration, repr, `in`, ==, setting or deleting a public
attribute) with the built-in. Each step's expectation is compared with what it returned or raised, and every step runs unless it depends on
an object that never got built.

The audited code runs in this process: a target that deliberately forges its results is out of scope for v1.

Input: one JSON document, on stdin or as the single argument when run with `-c`:
    {"allow": ["<top-level package>", ...], "steps": [<step>, ...]}
    step: {"op": "construct", "id", "target", "args", "expect"}
          {"op": "call", "id", "receiver", "method", "args", "expect"}, and optionally "repeat": <int of at least 1>
          {"op": "loop", "id", "times": <int of at least 1>, "steps": [<call step with no repeat>, ...], "expect"}
    an argument {"$ref": <id of an earlier construct step>} is the object that step built; a step whose built object is
    missing is unattempted. In a loop's steps, an argument or an expected returned value {"$i": <int k>} is the
    iteration number, from 0, plus k.
    expect: {"observation": <id>, "obligations": [<ref>, ...] (ignored here),
             "outcome": {"kind": "returns", "value": <json>}
                                             | {"kind": "raises", "exception": <class name>}}
A returned value JSON cannot carry is not comparable: a construct step still matches on its summary, but a call step
with an expected value is left unattempted rather than judged. So is a step the harness cannot carry out: a construct
whose target is not a class or function, a call that gives arguments to an attribute that is not callable, or len,
iteration or `in`, expected to return, on an object whose class defines none of the methods the built-in uses.
A setup call, one that names no obligation, may repeat: it runs that many times with the same arguments and gives one
observation, the first run that does not match, after which it stops, or else the last run. A loop is setup too: its
steps run in order `times` times, and it gives one observation the same way, which also names the iteration and the
inner step; its own expectation is always to return null and names no obligation.
A refusal by the harness itself (an allow-list, source-tree or foreign-callable refusal) ends the whole run as an error;
an exception raised by the target's own code is an observation.
Output: one JSON document on stdout, with no trailing newline:
    {"observations": [{"step", "observation", "observed", "matched"}, plus "iteration" and "inner" for a loop],
     "unattempted": [{"step", "reason"}],
     "outcome": "passed" | "failed" | "stopped" | "error", "interpreter": <version>}, plus "reason" when the outcome
     is "error".
    observed: {"returned": <json, or the summary of a large value>, "sha256": <digest of the full canonical value, or
              null when JSON cannot carry it>} or {"raised": <fully qualified class name>, "message": <text>}
Outcome: failed if any observation mismatched, else stopped if any step is unattempted, else passed. error means the
trace was refused or the harness failed; no step then counts as attempted.
"""

from __future__ import annotations

import contextlib
import copy
import hashlib
import importlib
import inspect
import itertools
import json
import math
import os
import re
import signal
import sys

# The image's Python does not put the target on its path, so the harness adds the target roots itself, after its own
# imports: a root-level json.py in the target then cannot shadow the stdlib module the harness already uses.
TARGET_PATHS = ("/work/src", "/work")
sys.path.extend(path for path in TARGET_PATHS if path not in sys.path)

MAX_STEPS = 500
MAX_CALLS = 10_000  # calls one trace may run, each repeat of a step counted
MAX_OUTPUT = 512 * 1024  # bytes of stdout; a larger document is replaced by an error document
MAX_VALUE = 1024  # bytes of canonical JSON kept for one returned value; a larger one is summarised by its repr
MAX_MESSAGE = 512
STEP_SECONDS = 10  # wall-clock limit for one construct or call
_NAME = re.compile(
    r"[A-Za-z][A-Za-z0-9_]*\Z"
)  # a path part, method or attribute name: no leading underscore, so no dunders (OPERATIONS names the allowed ones)
_OPS = ("construct", "call", "loop")
LOOP_OUTCOME = {
    "kind": "returns",
    "value": None,
}  # a loop's own expectation; its steps carry the real ones
_ADDRESS = re.compile(r" at 0x[0-9A-Fa-f]+")  # memory addresses differ between runs


_ABSENT = object()


def _special(obj, name: str):
    """A special method as the interpreter finds it: on the object's class and its bases, never on its metaclass or the
    object itself. _ABSENT when no class in the line defines the name."""
    return next((vars(cls)[name] for cls in type(obj).__mro__ if name in vars(cls)), _ABSENT)


def _listed(obj) -> list:
    items = list(itertools.islice(iter(obj), MAX_CALLS + 1))
    if len(items) > MAX_CALLS:
        raise _CannotAttempt(f"it yields more than {MAX_CALLS} items")
    return items


# The operations a call step may name as its method, each with its number of arguments. The harness applies each with
# the built-in, so Python's own fallbacks hold (bool falls back to len, `in` to iteration). __setattr__ and __delattr__
# take a public attribute name first. The object must be the target's own or a builtin value, never a foreign one.
OPERATIONS = {
    "__len__": (0, len),
    "__bool__": (0, bool),
    "__iter__": (0, _listed),
    "__repr__": (0, lambda obj: _ADDRESS.sub("", repr(obj))),
    "__contains__": (
        1,
        # Without its own __contains__, `in` iterates, so it is bounded as __iter__ is.
        lambda obj, value: (
            value in (obj if _special(obj, "__contains__") is not _ABSENT else _listed(obj))
        ),
    ),
    "__eq__": (1, lambda obj, value: obj == value),
    "__setattr__": (2, setattr),
    "__delattr__": (1, delattr),
}
# The methods the built-in looks for on the object's class, in its order. The first one a class in the line defines
# decides: None switches the operation off, as does defining none, and the interpreter then raises TypeError itself.
# No other operation needs a method of the class.
_DEFINED_BY = {
    "__len__": ("__len__",),
    "__iter__": ("__iter__", "__getitem__"),
    "__contains__": ("__contains__", "__iter__", "__getitem__"),
}


class RefusedTrace(Exception):
    """A refusal by the harness itself, never a target's exception: the trace is refused before any step runs, or a step
    reaches outside the allowed packages. The whole run is an error, so a refusal can never be read as an observation."""


class _CannotAttempt(Exception):
    """A step the harness cannot carry out. The target did nothing, so the step is unattempted, never an observation."""


class _StepTimeout(BaseException):
    """Raised by the step alarm. A BaseException, so a target's `except Exception` does not swallow it."""


class _NotJson(Exception):
    pass


def canonical(value) -> str:
    """The one JSON text a value has: sorted keys, no spaces, no NaN or infinity."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def digest(value) -> str:
    return hashlib.sha256(canonical(value).encode("utf-8")).hexdigest()


def matches(expected: dict, observed: dict) -> bool:
    """Whether an observed outcome meets an expected one. A returned value matches by the digest of its full canonical
    JSON, so 1 and true differ and a value too large to display still compares. A raise matches by qualified name."""
    if expected["kind"] == "returns":
        if observed.get("sha256") is not None:
            return observed["sha256"] == digest(expected["value"])
        # A value JSON cannot carry is shown by its summary, and matches an expected summary as it always has.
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
        return _ADDRESS.sub("", repr(value))
    except Exception:  # a target's __repr__ may fail; the observation still records the type
        return "<unrepresentable>"


def _summary(value) -> dict:
    return {"repr": _repr(value)[:MAX_VALUE], "type": type(value).__qualname__}


def returned(value) -> dict:
    """The observed return: the value as JSON when it is small, else its summary, with the digest of its full canonical
    JSON so a large value still matches. A value JSON cannot carry has no digest."""
    try:
        plain = _plain(value)
        text = canonical(plain)
    except (_NotJson, RecursionError, ValueError):  # ValueError: an int past Python's digit limit
        return {"returned": _summary(value), "sha256": None}
    shown = plain if len(text) <= MAX_VALUE else _summary(value)
    return {"returned": shown, "sha256": hashlib.sha256(text.encode("utf-8")).hexdigest()}


def _exception_name(exc: BaseException) -> str:
    """The class name a raise is matched by: bare for a builtin, else module-qualified, so a class that shadows a builtin
    name is not mistaken for it."""
    cls = type(exc)
    return (
        cls.__qualname__ if cls.__module__ == "builtins" else f"{cls.__module__}.{cls.__qualname__}"
    )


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


def is_ref(arg) -> bool:
    """Whether a top-level argument is {"$ref": ...}, which names a built object. So a literal dict with the single key
    $ref cannot be passed."""
    return isinstance(arg, dict) and set(arg) == {"$ref"}


def is_counter(value) -> bool:
    """Whether a value is {"$i": ...}: in a loop, the iteration number plus an int. So a literal dict with the single key
    $i cannot be passed or expected."""
    return isinstance(value, dict) and set(value) == {"$i"}


def counted(value, iteration: int):
    """A loop argument or expected value for one iteration: {"$i": k} is the iteration plus k; any other value is itself."""
    return iteration + value["$i"] if is_counter(value) else value


def nested_marker(value) -> bool:
    """Whether a value holds a {"$ref": ...} or {"$i": ...} inside a list or dict: each is a whole value only."""
    stack = [value]  # a stack, not recursion: an argument may nest deeper than the recursion limit
    while stack:
        current = stack.pop()
        items = (
            current.values()
            if isinstance(current, dict)
            else current
            if isinstance(current, list)
            else ()
        )
        for item in items:
            if is_ref(item) or is_counter(item):
                return True
            stack.append(item)
    return False


def built_ref(arg) -> object:
    """The step id a top-level argument {"$ref": <id>} names, or None when the argument is a plain value."""
    return arg["$ref"] if is_ref(arg) else None


def method_problem(method: str, args: list) -> str | None:
    """Why a call step's method and args are refused: a name that is not public, or an operation given the wrong
    arguments. None when they are fine."""
    if method not in OPERATIONS:
        return None if _NAME.match(method) else f"method {method!r} is not a public name"
    count = OPERATIONS[method][0]
    if len(args) != count:
        return f"{method} takes {count} arguments"
    if method in ("__setattr__", "__delattr__") and not (
        isinstance(args[0], str) and _NAME.match(args[0])
    ):
        return f"{method} needs a public attribute name"
    return None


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
    calls = 0

    def checked(step, in_loop: bool) -> dict:
        """The step's expectation, once its shape, IDs, arguments and markers are checked."""
        if not isinstance(step, dict) or not isinstance(step.get("id"), str):
            raise RefusedTrace("every step is an object with an id")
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
        if in_loop and expect.get("obligations"):
            raise RefusedTrace(
                f"step {step['id']} is in a loop, which is setup, so it tests nothing"
            )
        args = step.get("args", [])
        if not isinstance(args, list):
            raise RefusedTrace(f"step {step['id']} has no list of args")
        value = expect["outcome"].get("value")
        if any(map(nested_marker, [*args, value])):
            raise RefusedTrace(f"step {step['id']} nests a $ref or $i: each is a whole value only")
        for item in [*args, value]:
            if is_counter(item) and not (in_loop and type(item["$i"]) is int):
                raise RefusedTrace(
                    f"step {step['id']} counts with $i, which only a loop's steps may, with an int"
                )
        for arg in filter(is_ref, args):
            ref = arg["$ref"]
            if not (isinstance(ref, str) and ref in built):
                raise RefusedTrace(
                    f"step {step['id']} passes {ref!r}, which no earlier construct step built"
                )
        return expect

    def call(step) -> None:
        if set(step) - {"repeat"} != {
            "op",
            "id",
            "receiver",
            "method",
            "args",
            "expect",
        }:
            raise RefusedTrace(f"step {step['id']} is malformed")
        method, args = step["method"], step["args"]
        if not isinstance(method, str):
            raise RefusedTrace(f"step {step['id']} is malformed")
        problem = method_problem(method, args)
        if problem:
            raise RefusedTrace(problem)
        if not isinstance(step["receiver"], str) or step["receiver"] not in built:
            raise RefusedTrace(f"step {step['id']} calls an object no earlier step built")

    for step in steps:
        op = step.get("op") if isinstance(step, dict) else None
        if op not in _OPS:
            raise RefusedTrace("every step is a construct, call or loop object")
        expect = checked(step, in_loop=False)
        if op == "construct":
            if set(step) != {"op", "id", "target", "args", "expect"} or not isinstance(
                step["target"], str
            ):
                raise RefusedTrace(f"step {step['id']} is malformed")
            parts = step["target"].split(".")
            if parts[0] not in allowed or not all(_NAME.match(part) for part in parts):
                raise RefusedTrace(f"{step['target']} is outside the allowed packages")
            built.add(step["id"])
        elif op == "call":
            repeat = step.get("repeat", 1)
            if type(repeat) is not int or repeat < 1:
                raise RefusedTrace(f"step {step['id']} repeats a number of times below 1")
            if repeat > 1 and expect.get("obligations"):
                raise RefusedTrace(f"step {step['id']} tests an obligation, so it may not repeat")
            call(step)
            calls += repeat
        else:
            times, inner = step.get("times"), step.get("steps")
            if (
                set(step) != {"op", "id", "times", "steps", "expect"}
                or type(times) is not int
                or times < 1
                or not isinstance(inner, list)
                or not inner
            ):
                raise RefusedTrace(f"loop {step['id']} is malformed")
            if expect.get("obligations") or expect["outcome"] != LOOP_OUTCOME:
                raise RefusedTrace(f"loop {step['id']} is setup: it tests nothing and expects null")
            for item in inner:
                if (
                    not isinstance(item, dict)
                    or item.get("op") != "call"
                    or (type(item.get("repeat", 1)) is not int or item.get("repeat", 1) != 1)
                ):
                    raise RefusedTrace(
                        f"loop {step['id']} holds only call steps that do not repeat"
                    )
                checked(item, in_loop=True)
                call(item)
            calls += times * len(inner)
        if calls > MAX_CALLS:
            raise RefusedTrace(f"a trace runs at most {MAX_CALLS} calls")
    return allowed, steps


def _inside(module: str | None, allowed: set[str]) -> bool:
    """Whether a module name is an allowed package or one of its submodules."""
    return module is not None and any(
        module == name or module.startswith(name + ".") for name in allowed
    )


def _from_target(module, package: str) -> None:
    """Refuse a module of an allowed package that is not in the package's own directory under a target root. A
    repository package named like a standard library module is shadowed by it, and the trace would judge the wrong code.
    A namespace package has no __file__, so each of its directories must be the package's own under a root."""
    roots = [*TARGET_PATHS, *filter(None, os.environ.get("PYTHONPATH", "").split(os.pathsep))]
    file = getattr(module, "__file__", None)
    paths = [file] if file else list(getattr(module, "__path__", []))
    if not paths or not all(
        any(
            path in (os.path.join(root, package + ".py"), os.path.join(root, package))
            or path.startswith(os.path.join(root, package) + os.sep)
            for root in map(os.path.abspath, roots)
        )
        for path in map(os.path.abspath, paths)
    ):
        raise RefusedTrace(f"{package} is not the package in the target's source tree")


def _resolve(target: str, allowed: set[str]):
    """The class or function at a dotted path under an allowed package. Imports happen here, inside the step.

    A module reached on the way (a package's own import of os or importlib) or a class or function defined outside the
    allowed packages is refused: the allow-list names where code may come from, not only where the path starts.
    """
    parts = target.split(".")
    if parts[0] not in allowed:
        raise RefusedTrace(f"{target} is outside the allowed packages")
    obj = importlib.import_module(parts[0])
    _from_target(obj, parts[0])
    for index in range(2, len(parts) + 1):
        name = parts[index - 1]
        if hasattr(obj, name):
            obj = getattr(obj, name)
        elif inspect.ismodule(obj):
            obj = importlib.import_module(".".join(parts[:index]))
            _from_target(obj, parts[0])
        else:
            raise AttributeError(f"{'.'.join(parts[: index - 1])} has no attribute {name}")
        if inspect.ismodule(obj) and not _inside(obj.__name__, allowed):
            raise RefusedTrace(f"{target} is outside the allowed packages")
    if not (inspect.isclass(obj) or inspect.isfunction(obj)):
        raise _CannotAttempt(f"{target} is not a class or function")
    if not _inside(obj.__module__, allowed):
        raise RefusedTrace(f"{target} is outside the allowed packages")
    return obj


def _own(obj, allowed: set[str]) -> bool:
    """Whether an object is the target's own or a builtin value: a module of the allowed packages, a class or function
    defined in them, or an instance of one of their classes or of a builtin type."""
    if inspect.ismodule(obj):
        return _inside(obj.__name__, allowed)  # never the builtins module
    if inspect.isclass(obj) or inspect.isroutine(obj):
        # Where it is defined, not its type's module; a bound builtin method has none, so its object's type decides.
        owner = getattr(obj, "__module__", None) or type(getattr(obj, "__self__", obj)).__module__
    else:
        owner = getattr(type(obj), "__module__", None)
    return owner == "builtins" or _inside(owner, allowed)


def _call(obj, method: str, args: list, allowed: set[str], returns: bool):
    """Apply an operation, or invoke or read a public name, on a bound object. A module, or a callable defined outside the
    allowed packages, is refused; a plain value is read as it is. An operation expected to return (`returns`) that the
    object's class does not define, or sets to None, cannot be attempted: the interpreter's TypeError would say nothing about the state
    the step meant to read. Where a raise is expected, it is applied and judged as usual."""
    if method in OPERATIONS:
        # An operation runs the methods of its object and its operands (== may dispatch to either), so each must be the
        # target's own or a builtin value. A JSON argument always is; a built object passed by $ref may not be.
        if not all(_own(value, allowed) for value in (obj, *args)):
            raise RefusedTrace(
                f"{method} applies to an object defined outside the allowed packages"
            )
        needs = _DEFINED_BY.get(method, ())
        found = next((m for name in needs if (m := _special(obj, name)) is not _ABSENT), None)
        if returns and needs and found is None:
            raise _CannotAttempt(
                f"its class {type(obj).__name__} defines no {' or '.join(needs)}, "
                f"so {method} runs none of its code"
            )
        return OPERATIONS[method][1](obj, *args)
    attribute = getattr(obj, method)
    if inspect.ismodule(attribute):
        raise RefusedTrace(f"{method} is a module, outside the allowed packages")
    if callable(attribute):
        owner = getattr(attribute, "__module__", None) or type(obj).__module__
        if not _inside(owner, allowed):
            raise RefusedTrace(f"{method} is defined outside the allowed packages")
        return attribute(*args)
    if args:
        raise _CannotAttempt(f"{method} is an attribute, not a method, and takes no arguments")
    return attribute


def _attempt(action) -> tuple[dict, object, bool]:
    """Run one action under the step alarm; return (observed outcome, its value, whether it returned).

    The alarm repeats each second once it has fired. A target that catches the timeout and goes on is ended by the second
    alarm, so a step cannot hold the harness past its limit.
    """
    fired: list[bool] = []

    def alarm(signum, frame):
        if fired:
            os._exit(3)
        fired.append(True)
        raise _StepTimeout()

    previous = signal.signal(signal.SIGALRM, alarm)
    signal.setitimer(signal.ITIMER_REAL, STEP_SECONDS, 1)
    try:
        value = action()
        return returned(value), value, True
    except (RefusedTrace, _CannotAttempt):
        raise
    except _StepTimeout:
        return (
            {"raised": "StepTimeout", "message": f"step exceeded {STEP_SECONDS} seconds"},
            None,
            False,
        )
    except BaseException as exc:  # a target's failure is an observation, whatever its class
        return {"raised": _exception_name(exc), "message": _message(exc)}, None, False
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def _arguments(args: list, bound: dict) -> list:
    """A step's arguments for one run: a {"$ref": <id>} is the object that construct step built, the same object every
    run; any other value is a fresh copy, as separate steps would get, since the target may change or keep it."""
    return [
        bound[ref] if (ref := built_ref(arg)) is not None else copy.deepcopy(arg) for arg in args
    ]


def _missing(step: dict, bound: dict) -> str | None:
    """Why a step cannot run because an object it uses was never built: a receiver or a $ref argument, of the step or of
    any step in its loop. None when everything it uses was built."""
    for item in step["steps"] if step["op"] == "loop" else [step]:
        if item["op"] == "call" and item["receiver"] not in bound:
            return f"receiver {item['receiver']} was not constructed"
        for ref in map(built_ref, item["args"]):
            if ref is not None and ref not in bound:
                return f"argument {ref} was not constructed"
    return None


def _counted_outcome(outcome: dict, iteration: int) -> dict:
    if outcome["kind"] != "returns":
        return outcome
    return {"kind": "returns", "value": counted(outcome["value"], iteration)}


def _not_comparable(expected: dict, observed: dict) -> bool:
    """A call expected to return gave a value JSON cannot carry, so it is left unattempted rather than judged."""
    return expected["kind"] == "returns" and "returned" in observed and observed["sha256"] is None


def _loop(step: dict, bound: dict, allowed: set[str]) -> tuple[dict, dict, dict]:
    """Run a loop's calls in order, `times` times, each with $i counted for its iteration. Returns the first call that does
    not match, after which the loop stops, or else the last call: what it observed, what it expected, and where it was."""
    for iteration in range(step["times"]):
        for inner in step["steps"]:
            expected = _counted_outcome(inner["expect"]["outcome"], iteration)
            args = _arguments([counted(arg, iteration) for arg in inner["args"]], bound)
            where = {"iteration": iteration, "inner": inner["id"]}
            try:
                observed, _, _ = _attempt(
                    lambda inner=inner, args=args, returns=expected["kind"] == "returns": _call(
                        bound[inner["receiver"]], inner["method"], args, allowed, returns
                    )
                )
            except _CannotAttempt as exc:
                raise _CannotAttempt(f"iteration {iteration}, step {inner['id']}: {exc}") from exc
            if not matches(expected, observed) or _not_comparable(expected, observed):
                return observed, expected, where
    return observed, expected, where


def _run(steps: list[dict], allowed: set[str]) -> tuple[list[dict], list[dict]]:
    bound: dict[str, object] = {}
    observations: list[dict] = []
    unattempted: list[dict] = []
    for step in steps:
        expected = step["expect"]["outcome"]
        reason = _missing(step, bound)
        if reason:
            unattempted.append({"step": step["id"], "reason": reason})
            continue
        where: dict = {}
        try:
            if step["op"] == "construct":
                args = _arguments(step["args"], bound)
                observed, value, ok = _attempt(
                    lambda step=step, args=args: _resolve(step["target"], allowed)(*args)
                )
                if ok:
                    bound[step["id"]] = value
            elif step["op"] == "call":
                for _ in range(step.get("repeat", 1)):
                    args = _arguments(step["args"], bound)
                    observed, _, _ = _attempt(
                        lambda step=step, args=args, returns=expected["kind"] == "returns": _call(
                            bound[step["receiver"]], step["method"], args, allowed, returns
                        )
                    )
                    if not matches(expected, observed):
                        break
            else:
                observed, expected, where = _loop(step, bound, allowed)
        except _CannotAttempt as exc:
            unattempted.append({"step": step["id"], "reason": str(exc)})
            continue
        if step["op"] != "construct" and _not_comparable(expected, observed):
            at = f"iteration {where['iteration']}, step {where['inner']}: " if where else ""
            unattempted.append(
                {
                    "step": step["id"],
                    "reason": at + "its returned value is not JSON, so it is not comparable",
                }
            )
            continue
        observations.append(
            {
                "step": step["id"],
                "observation": step["expect"]["observation"],
                "observed": observed,
                "matched": matches(expected, observed),
                **where,
            }
        )
    return observations, unattempted


def _error(reason: str) -> dict:
    return {
        "observations": [],
        "unattempted": [],
        "outcome": "error",
        "reason": reason[:MAX_MESSAGE],
        "interpreter": sys.version.split()[0],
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
    return {
        "observations": observations,
        "unattempted": unattempted,
        "outcome": outcome,
        "interpreter": sys.version.split()[0],
    }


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
