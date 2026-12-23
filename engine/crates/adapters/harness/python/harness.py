#!/usr/bin/env python3
"""Trace harness: runs one structured trace against a target package and reports what each step did.

Pinned and reviewed. The `hypertrial-adapters` crate embeds these exact bytes, records their SHA-256 with every result,
and refuses a report whose digest differs. Standard library only. Read `engine/crates/adapters/README.md` for the trace
semantics, the report format and the threat model.

Two roles in one file:

- The parent runs as `python3 -I -B harness.py <trace.json>` in the runner container. It reads a nonce from standard
  input, makes itself non-dumpable, starts the executor in a child process, judges the child's facts and prints the one
  report on standard output. The parent never imports the target, so nothing the target does (monkeypatching json,
  print or builtins) can change the verdict or the report.
- The executor (`--executor-fd N`) imports the target and makes the calls. The facts travel on descriptor N, a file the
  parent created and unlinked, so no path to them exists. The executor runs target code in its own process, so the
  target can reach descriptor N and write its own facts: the facts channel is not a defence against a target that
  deliberately forges them. Anything the target does to its own process is a fact the target chose.

A trace may carry `replace: {symbol, with}`, a stubbed run. Before its first step the executor replaces the named subject
with one of five fixed stubs (`STUB_KINDS`), whose bodies are in this file. No caller or trace code runs as a stub. The
parent echoes the stub in the report as `stub` (its kind, subject, status and the number of calls the stub received), and
only in a stubbed run, so a normal report has no such field.

Options that the crate never passes exist for host logic tests only: `--no-isolation` (the parent does not make itself
non-dumpable), `--snapshot DIR` (default `/snapshot`), `--step-seconds N` and `--total-seconds N`. The crate refuses any
report whose isolation is not `non-dumpable`, so a run with `--no-isolation` can never be read as evidence.
"""

import argparse
import builtins
import contextlib
import hashlib
import importlib
import inspect
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import types

REPORT_KIND = "hypertrial-trace-report"
REPORT_VERSION = 2
TRACE_FORMAT = "hypertrial-trace/2"
PURPOSES = ("base", "changed")
MAX_WRITTEN_STEPS = 200
MAX_RUN_STEPS = 10000
MAX_VALUE_DEPTH = 16
MAX_TEXT = 256
MAX_REPORT_VALUE_BYTES = 1024
MAX_REPORT_BYTES = 1024 * 1024
MAX_FILE_BYTES = 4 * 1024 * 1024
MAX_FACTS_BYTES = 32 * 1024 * 1024
MAX_NONCE_BYTES = 256
SAFE_INTEGER = 2**53 - 1
DEFAULT_SNAPSHOT = "/snapshot"
DEFAULT_STEP_SECONDS = 10
DEFAULT_TOTAL_SECONDS = 60
KILL_GRACE_SECONDS = 5
PR_SET_DUMPABLE = 4
CO_OPTIMIZED = 0x1  # set on function bodies, not on module or class bodies
STUB_KINDS = ("empty", "constant", "identity", "always_reject", "always_abort")
STUB_CONSTANT = 0
STUBS = []  # the stub functions this process installed; they count as the target's, so the trace may call them
STUB_STATES = []  # the state of each installed stub, whose call counts the executor reports

NONCE = re.compile(r"[0-9a-f]{32,128}\Z")
IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")
PUBLIC_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_]*\Z")
FIELD_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_]*\Z")
SAVE_NAME = re.compile(r"[a-z][a-z0-9_]*\Z")
EXCEPTION_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*\Z")
SYMBOL = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*\Z")
_MISSING = object()
# Captured before any target code runs, so a target that replaces json.dumps cannot break the facts the executor writes.
_DUMPS = json.dumps
# The judgements of one outcome, most serious first: a step has the first of them that any of its rounds has.
STATUS_ORDER = ("unattempted", "mismatched", "skipped", "matched")


class Refused(BaseException):
    """The trace asks for something the harness does not do, or reaches outside the target. The run is an error. A
    BaseException, so a target's `except Exception` cannot turn it into an observation."""


class StepTimeout(BaseException):
    """A step ran past its time limit. A BaseException, so target code's `except Exception` does not swallow it."""


class Refusal(Exception):
    """A trace the parent refuses before any target code runs. Its message is the report's reason."""


class Unloadable(BaseException):
    """A target module that did not import while a name was resolved: a syntax error, an exception at import time, or a
    missing dependency. The run is an error. It is never a raise by the target, since no target callable ran. A
    BaseException, so the target's `except Exception` cannot turn it into an observation."""


class StubAbort(BaseException):
    """What the `always_abort` stub raises. It is not an Exception, so a trace's `raises: Exception` does not match it and
    the target's `except Exception` cannot catch it. A trace matches it only by naming BaseException."""


class Inapplicable(Exception):
    """A subject the harness cannot replace with a stub. The stub is not applied, and no step runs."""


class Lost(Exception):
    """A value that needs a result or an instance an earlier step left absent, because that step mismatched or was skipped.
    The step that needs it is skipped."""


class Missing(Exception):
    """An attribute or field that is missing from an object that exists. The step is `missing`: an error at `base`."""


class Unresolved(Exception):
    """A value that cannot be resolved for another reason: a name no earlier step keeps, or a field served by a dynamic
    lookup. The step is unattempted."""


class NoForm(Exception):
    """A value that has no form: its type, depth, keys or content is outside the forms a trace may carry."""


def canonical(value):
    """The one JSON text a value has: sorted keys, no spaces, no NaN or infinity."""
    return _DUMPS(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def refuse_constant(name):
    raise Refusal(f"input contains {name}, which is not JSON")


def valid_number(value):
    """An integer in the I-JSON safe range. A bool is never an integer here."""
    return type(value) is int and abs(value) <= SAFE_INTEGER


def operation_name_ok(name, constructor_allowed):
    """Whether a dotted name is made of public identifiers. `__init__` is the one private name allowed, as the last part
    of an operation, so a class can be constructed. Every other part must start with a letter."""
    parts = name.split(".")
    for index, part in enumerate(parts):
        if part == "__init__":
            if not (constructor_allowed and index == len(parts) - 1 and index > 0):
                return False
        elif not PUBLIC_NAME.match(part):
            return False
    return True


def parse_saved(text):
    """The name and the field of a saved reference, `name` or `name.field`. Raises Refusal when the text is not one."""
    name, dot, field = text.partition(".")
    if not SAVE_NAME.match(name) or (dot and not FIELD_NAME.match(field)):
        raise Refusal("a saved reference is a saved name, or a saved name and one public field")
    return name, (field if dot else None)


def validate_replace(replace, package):
    """The stub a trace asks for: exactly a dotted name in the target package and one of the five kinds. Raises Refusal."""
    if not isinstance(replace, dict) or set(replace) != {"symbol", "with"}:
        raise Refusal("replace holds exactly symbol and with")
    symbol = replace["symbol"]
    if (
        not isinstance(symbol, str)
        or not SYMBOL.match(symbol)
        or "." not in symbol
        or symbol.split(".")[0] != package
    ):
        raise Refusal("replace.symbol is a dotted name in the target package")
    if replace["with"] not in STUB_KINDS:
        raise Refusal(f"replace.with is not one of {', '.join(STUB_KINDS)}")


def check_value(value, rounds, kept):
    """One value as the trace carries it, checked for form, depth, saved names and rounds. Returns its height: a scalar is
    0, and a list or a map is one more than its tallest value. `rounds` is the repeat's count, or None outside one. `kept`
    holds the names the earlier written steps keep. Raises Refusal."""
    if value is None or isinstance(value, (bool, str)):
        return 0
    if type(value) is int:
        if not valid_number(value):
            raise Refusal("an integer lies within ±(2^53 - 1)")
        return 0
    if type(value) is list:
        height = 1 + max((check_value(item, rounds, kept) for item in value), default=0)
    elif type(value) is dict:
        if any(key.startswith("$") for key in value):
            return check_tagged(value, rounds, kept)
        height = 1 + max((check_value(item, rounds, kept) for item in value.values()), default=0)
    else:
        raise Refusal(
            "a value is null, a boolean, an integer, a string, a list, a map or a tagged form"
        )
    if height > MAX_VALUE_DEPTH:
        raise Refusal("a value is nested deeper than 16 levels")
    return height


def check_tagged(value, rounds, kept):
    """An object whose key starts with `$`: exactly one of `$bytes`, `$saved` and `$round`. Raises Refusal."""
    if len(value) != 1:
        raise Refusal("a key that starts with $ stands alone, as $bytes, $saved or $round")
    ((key, inner),) = value.items()
    if key == "$bytes":
        if type(inner) is not str or any(ord(character) > 0xFF for character in inner):
            raise Refusal("$bytes is text whose characters lie from U+0000 to U+00FF")
    elif key == "$saved":
        if type(inner) is not str:
            raise Refusal("$saved is text")
        name, _ = parse_saved(inner)
        if name not in kept:
            raise Refusal("a saved value names a result an earlier step keeps")
    elif key == "$round":
        if rounds is None:
            raise Refusal("a round stands only inside a repeat")
        if (
            type(inner) is not dict
            or set(inner) != {"plus", "times"}
            or not valid_number(inner["plus"])
            or not valid_number(inner["times"])
        ):
            raise Refusal("a round holds plus and times, both integers")
        for index in (0, rounds - 1):
            if abs(inner["times"] * index + inner["plus"]) > SAFE_INTEGER:
                raise Refusal("a round is a safe integer in every round of its repeat")
    else:
        raise Refusal("a key that starts with $ is $bytes, $saved or $round")
    return 0


def check_expectation(expect, rounds, kept, allow_completes):
    """An expectation: exactly one of returns, raises and completes. Returns its kind. Raises Refusal."""
    if not isinstance(expect, dict) or len(expect) != 1:
        raise Refusal("an expectation is exactly one of returns, raises or completes")
    if "returns" in expect:
        check_value(expect["returns"], rounds, kept)
        return "returns"
    if "raises" in expect:
        if not isinstance(expect["raises"], str) or not EXCEPTION_NAME.match(expect["raises"]):
            raise Refusal("an expected exception is a qualified class name")
        return "raises"
    if "completes" in expect and expect["completes"] is True and allow_completes:
        return "completes"
    raise Refusal("an expectation is exactly one of returns, raises or completes")


def check_observations(observations, rounds, kept):
    """The observations of a step, each reading exactly one of an attribute, a saved reference or a length. Raises Refusal."""
    if not isinstance(observations, list):
        raise Refusal("observations is a list")
    for observation in observations:
        if not isinstance(observation, dict) or "value" not in observation:
            raise Refusal("an observation holds a value and one of name, saved or length")
        forms = [key for key in ("name", "saved", "length") if key in observation]
        if len(forms) != 1 or set(observation) != {forms[0], "value"}:
            raise Refusal("an observation holds a value and exactly one of name, saved or length")
        form = forms[0]
        text = observation[form]
        if not isinstance(text, str):
            raise Refusal("an observation names its subject in text")
        if form == "name" and (
            "." not in text or not operation_name_ok(text, constructor_allowed=False)
        ):
            raise Refusal("an observation names Class.attribute with public names")
        if form == "saved":
            name, _ = parse_saved(text)
            if name not in kept:
                raise Refusal(
                    "a saved observation names a result an earlier step keeps, or its own step"
                )
        if form == "length" and not operation_name_ok(text, constructor_allowed=False):
            raise Refusal("a length names a class with public names")
        check_value(observation["value"], rounds, kept)


def check_call(step, rounds, kept):
    """A call step, checked in written order. The save is kept after the arguments and the expectation are checked."""
    if not {"call", "expect", "observations"} <= set(step) or set(step) - {
        "call",
        "expect",
        "observations",
        "save",
    }:
        raise Refusal("a call holds call, expect and observations, and may hold save")
    call = step["call"]
    if (
        not isinstance(call, dict)
        or set(call) != {"operation", "args"}
        or not isinstance(call["operation"], str)
        or not operation_name_ok(call["operation"], constructor_allowed=True)
        or not isinstance(call["args"], list)
    ):
        raise Refusal("a call holds an operation of public names and a list of arguments")
    for argument in call["args"]:
        check_value(argument, rounds, kept)
    kind = check_expectation(step["expect"], rounds, kept, allow_completes=True)
    if "save" in step:
        if not isinstance(step["save"], str) or not SAVE_NAME.match(step["save"]):
            raise Refusal("a save names a result with a lowercase name")
        kept.add(step["save"])
    elif kind == "completes":
        raise Refusal("a call that completes keeps its result, so it names a save")
    check_observations(step["observations"], rounds, kept)


def check_assign(step, rounds, kept):
    """An assignment step: a public attribute of a class, set to a value, which expects null or a raise."""
    if set(step) != {"assign", "expect", "observations"}:
        raise Refusal("an assignment holds assign, expect and observations")
    body = step["assign"]
    if not isinstance(body, dict) or set(body) != {"name", "value"}:
        raise Refusal("an assignment holds a name and a value")
    name = body["name"]
    if (
        not isinstance(name, str)
        or "." not in name
        or not operation_name_ok(name, constructor_allowed=False)
    ):
        raise Refusal("an assignment names Class.attribute with public names")
    check_value(body["value"], rounds, kept)
    kind = check_expectation(step["expect"], rounds, kept, allow_completes=False)
    if kind == "returns" and step["expect"]["returns"] is not None:
        raise Refusal("an assignment expects returns null or a raise")
    check_observations(step["observations"], rounds, kept)


def validate_trace(doc):
    """The trace document, checked for shape, names, forms and limits. Raises Refusal. Target code is not run to check it."""
    keys = set(doc) if isinstance(doc, dict) else None
    required = {"format", "package", "purpose", "steps"}
    if keys not in (required, required | {"replace"}):
        raise Refusal(
            "the trace must hold format, package, purpose and steps, and may hold replace"
        )
    if doc["format"] != TRACE_FORMAT:
        raise Refusal(f"the trace format is not {TRACE_FORMAT}")
    if doc["purpose"] not in PURPOSES:
        raise Refusal("the purpose is base or changed")
    package = doc["package"]
    if not isinstance(package, str) or not IDENTIFIER.match(package) or package.startswith("_"):
        raise Refusal("the package is not a public identifier")
    if "replace" in doc:
        validate_replace(doc["replace"], package)
    steps = doc["steps"]
    if not isinstance(steps, list) or not steps:
        raise Refusal("a trace has at least one step")
    kept = set()
    written = 0
    run = 0
    for step in steps:
        if isinstance(step, dict) and "repeat" in step:
            body = step["repeat"]
            if (
                set(step) != {"repeat"}
                or not isinstance(body, dict)
                or set(body) != {"times", "steps"}
            ):
                raise Refusal("a repeat holds times and steps, and nothing else")
            times = body["times"]
            if type(times) is not int or not 1 <= times <= MAX_RUN_STEPS:
                raise Refusal("a repeat runs at least once")
            inner = body["steps"]
            if not isinstance(inner, list) or not inner:
                raise Refusal("a repeat holds at least one step")
            for item in inner:
                if not isinstance(item, dict) or "repeat" in item:
                    raise Refusal("a repeat holds calls and assignments, not a repeat")
                check_item(item, times, kept)
            written += len(inner)
            run += times * len(inner)
        else:
            check_item(step, None, kept)
            written += 1
            run += 1
    if written > MAX_WRITTEN_STEPS:
        raise Refusal(
            f"a trace writes at most {MAX_WRITTEN_STEPS} steps, counting those in a repeat once"
        )
    if run > MAX_RUN_STEPS:
        raise Refusal(f"a trace makes at most {MAX_RUN_STEPS} steps when it runs")
    return doc


def check_item(item, rounds, kept):
    if not isinstance(item, dict):
        raise Refusal("a step is an object")
    if "assign" in item:
        check_assign(item, rounds, kept)
    else:
        check_call(item, rounds, kept)


def read_json_file(path):
    with open(path, "rb") as handle:
        data = handle.read(MAX_FILE_BYTES + 1)
    if len(data) > MAX_FILE_BYTES:
        raise Refusal("a file is larger than the harness reads")
    return json.loads(data, parse_constant=refuse_constant)


def sha256_hex(data):
    return hashlib.sha256(data).hexdigest()


def own_sha256():
    with open(os.path.abspath(__file__), "rb") as handle:
        return sha256_hex(handle.read())


def exception_name(exc):
    """The class name a raise is reported by: bare for a builtin, module-qualified otherwise."""
    cls = type(exc)
    module = getattr(cls, "__module__", None)
    qualname = getattr(cls, "__qualname__", cls.__name__)
    if not isinstance(module, str) or module == "builtins":
        return qualname
    return f"{module}.{qualname}"


def message(exc):
    """The text of an exception, cut to MAX_TEXT. A lone surrogate in it is replaced, so the report still parses."""
    try:
        return str(exc)[:MAX_TEXT].encode("utf-8", "replace").decode("utf-8")
    except Exception:
        return ""


def raised(exc, classes):
    """A raise as the executor reports it. `matches` lists the expectations' exception names the raise is an instance
    of, decided here, where the target's classes are loaded."""
    matches = sorted(name for name, cls in classes.items() if isinstance(exc, cls))
    return {
        "status": "raised",
        "name": exception_name(exc),
        "matches": matches,
        "message": message(exc),
    }


def attempt(action):
    """Run one action. Returns ("returned", value) or ("raised", exception). An exception that is not an Exception, such
    as SystemExit or a step timeout, is not caught here: it ends the run. So are MemoryError and RecursionError, which
    say the run ran out of resources, not what the target did. StubAbort is the one BaseException a trace observes: a
    stub raises it on purpose."""
    try:
        return "returned", action()
    except (MemoryError, RecursionError):
        raise
    except (StubAbort, Exception) as exc:
        return "raised", exc


@contextlib.contextmanager
def step_alarm(seconds):
    """Limits one step's wall-clock time. The first alarm raises StepTimeout inside the target. If the target catches it
    and goes on, the second alarm ends the executor, so no step can hold the run past its limit."""
    fired = []

    def alarm(signum, frame):
        if fired:
            os._exit(3)
        fired.append(True)
        raise StepTimeout()

    previous = signal.signal(signal.SIGALRM, alarm)
    signal.setitimer(signal.ITIMER_REAL, seconds, 1)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


@contextlib.contextmanager
def untraced():
    """Stops the tracer while the harness imports a target module, so calls made at import time are not counted as the
    step's."""
    previous = sys.gettrace()
    sys.settrace(None)
    try:
        yield
    finally:
        sys.settrace(previous)


def owned(obj, package):
    """Whether a module, class or function is the target's own: its name or module is the package or under it, or it is
    a stub this process installed."""
    if any(obj is stub for stub in STUBS):
        return True
    if inspect.ismodule(obj):
        name = obj.__name__
    else:
        name = getattr(obj, "__module__", None)
    return isinstance(name, str) and (name == package or name.startswith(package + "."))


def locate(parts, package):
    """The class or function a dotted name reaches under the target package, with the names after it, or None when a
    name does not exist. Submodules are imported only from inside the package. Reaching a module, class or function
    the package does not own refuses the whole run."""
    if parts and parts[0] == package:
        parts = parts[1:]
    if not parts:
        return None
    obj = sys.modules[package]
    index = 0
    while index < len(parts) and inspect.ismodule(obj):
        name = parts[index]
        child = getattr(obj, name, _MISSING)
        if child is _MISSING:
            dotted = f"{obj.__name__}.{name}"
            try:
                with untraced():
                    child = importlib.import_module(dotted)
            except ModuleNotFoundError as exc:
                if exc.name == dotted:
                    return None
                raise Unloadable(
                    f"{dotted} did not import: {exception_name(exc)}: {message(exc)}"
                ) from exc
            except Exception as exc:
                raise Unloadable(
                    f"{dotted} did not import: {exception_name(exc)}: {message(exc)}"
                ) from exc
        is_target_object = (
            inspect.ismodule(child) or inspect.isclass(child) or inspect.isroutine(child)
        )
        if is_target_object and not owned(child, package):
            raise Refused(f"{'.'.join(parts[: index + 1])} is outside the target package")
        obj = child
        index += 1
    return obj, parts[index:]


def constructor_owned(cls, package):
    """Whether constructing `cls` runs only the target's own code: its `__init__` and `__new__` are the target's, or the
    base object's. An inherited stdlib constructor is refused."""
    init = inspect.getattr_static(cls, "__init__")
    if init is not object.__init__ and not (inspect.isfunction(init) and owned(init, package)):
        return False
    new = inspect.getattr_static(cls, "__new__")
    if isinstance(new, staticmethod):
        new = new.__func__
    return new is object.__new__ or (inspect.isfunction(new) and owned(new, package))


def refuse_routine(value, what):
    """A kept result or a field that is a function, a method, a builtin, a module or a class refuses the run. A callable
    instance, such as a database connection, is not one of these: it is kept and passed back, and never called here."""
    if inspect.isroutine(value) or inspect.ismodule(value) or inspect.isclass(value):
        raise Refused(
            f"{what} is a function, a method, a builtin, a module or a class, which a trace cannot hold"
        )


def encode(value):
    """The form of a value, as canonical JSON would write it, or a NoForm. A list and a tuple are the same form; a map has
    text keys that do not start with `$`; bytes are `{"$bytes": text}`; nothing else has a form. A value nested deeper
    than 16 levels, or one that contains itself, has none."""
    return _encode(value, 0, set())


def well_formed(text):
    """Whether text can be written as UTF-8. A lone surrogate cannot, and the report must parse."""
    try:
        text.encode("utf-8")
    except UnicodeEncodeError:
        return False
    return True


def _encode(value, level, active):
    if value is None or type(value) is bool:
        return value
    if type(value) is str:
        if not well_formed(value):
            raise NoForm("text with a lone surrogate")
        return value
    if type(value) is int:
        if valid_number(value):
            return value
        raise NoForm("an integer outside the safe range")
    if type(value) not in (list, tuple, dict, bytes):
        raise NoForm(f"a {type(value).__qualname__} has no form")
    if type(value) is bytes:
        return {"$bytes": "".join(chr(byte) for byte in value)}
    if level + 1 > MAX_VALUE_DEPTH:
        raise NoForm("nested deeper than 16 levels")
    if id(value) in active:
        raise NoForm("a value that contains itself")
    active.add(id(value))
    try:
        if type(value) is dict:
            encoded = {}
            for key, item in value.items():
                if type(key) is not str or key.startswith("$"):
                    raise NoForm("a map key is text that does not start with $")
                if not well_formed(key):
                    raise NoForm("a map key with a lone surrogate")
                encoded[key] = _encode(item, level + 1, active)
            return encoded
        return [_encode(item, level + 1, active) for item in value]
    finally:
        active.discard(id(value))


def form_or_reason(value):
    """`{"form": true, "value": ...}` for a value with a form, else `{"form": false, "type": ..., "reason": ...}`."""
    try:
        return {"form": True, "value": encode(value)}
    except NoForm as exc:
        return {"form": False, "type": type(value).__qualname__[:MAX_TEXT], "reason": str(exc)}


class Tracer:
    """Records the symbols of target functions entered while it is installed."""

    def __init__(self, package, roots):
        self.package = package
        self.roots = roots
        self.names = set()
        self.by_code = {}

    def __call__(self, frame, event, arg):
        if event == "call":
            code = frame.f_code
            if code not in self.by_code:
                self.by_code[code] = symbol_for(code, self.package, self.roots)
            name = self.by_code[code]
            if name is not None:
                self.names.add(name)
        return None


def symbol_for(code, package, roots):
    """The qualified symbol of a function's code, as the repository crate names it, or None. Only function bodies count
    (module and class bodies are not functions), and only code in the package's own files."""
    if not code.co_flags & CO_OPTIMIZED:
        return None
    filename = code.co_filename
    for root in roots:
        if filename.startswith(root + os.sep):
            relative = filename[len(root) + 1 :]
            break
    else:
        return None
    if not relative.endswith(".py"):
        return None
    parts = relative[:-3].split(os.sep)
    if parts[-1] == "__init__":
        parts = parts[:-1]
    if not parts or parts[0] != package or not all(IDENTIFIER.match(part) for part in parts):
        return None
    qualified = [part for part in code.co_qualname.split(".") if part != "<locals>"]
    if not qualified or not all(IDENTIFIER.match(part) for part in qualified):
        return None
    return ".".join(parts + qualified)


class StubState:
    """What one installed stub has seen: the subject it replaces, and how many times it was called."""

    def __init__(self, subject):
        self.subject = subject
        self.hits = 0


def make_stub(kind, state, receiver):
    """The stub for `kind`. `receiver` is True for a method, whose first argument is the instance: identity skips it. The
    five bodies are fixed here. empty returns None; constant returns STUB_CONSTANT; identity returns its first positional
    argument after the receiver, or None when there is none (keyword arguments are ignored); always_reject raises
    RuntimeError; always_abort raises StubAbort. Every call counts in `state.hits`, whatever the arguments."""

    def stub(*args, **kwargs):
        state.hits += 1
        arguments = args[1:] if receiver else args
        if kind == "empty":
            return None
        if kind == "constant":
            return STUB_CONSTANT
        if kind == "identity":
            return arguments[0] if arguments else None
        if kind == "always_reject":
            raise RuntimeError("stub: always_reject")
        raise StubAbort("stub: always_abort")

    return stub


def refuse_definition(found, symbol):
    """Raises Inapplicable when a function is not one a stub can replace: a coroutine function, a generator, an async
    generator, or a value that carries `__wrapped__`, which functools.wraps sets. A decorator that leaves no such marker
    is not detectable: its result is replaced as a whole, as an undecorated function would be."""
    if (
        inspect.iscoroutinefunction(found)
        or inspect.isgeneratorfunction(found)
        or inspect.isasyncgenfunction(found)
    ):
        raise Inapplicable(
            f"{symbol} is a coroutine function, a generator or an async generator, which cannot be stubbed"
        )
    if hasattr(found, "__wrapped__"):
        raise Inapplicable(
            f"{symbol} is decorated, and the attribute holds the decorator's result, which cannot be stubbed"
        )


def stub_owner(symbol, package):
    """The owner, the name and whether it is a method, for a subject a stub can replace: a plain function defined in its
    own module, or a public plain method defined in its class body. Anything else raises Inapplicable with the reason.
    A name that reaches outside the package raises Refused, as it does for a call."""
    *owner_parts, name = symbol.split(".")
    if not PUBLIC_NAME.match(name):
        raise Inapplicable(f"{name} is not a public name, so no trace can call it")
    if owner_parts == [package]:
        owner = sys.modules[package]
    else:
        located = locate(owner_parts, package)
        if located is None or located[1]:
            raise Inapplicable(f"{symbol} names nothing in the target package")
        owner = located[0]
    if inspect.ismodule(owner):
        found = vars(owner).get(name, _MISSING)
        if found is _MISSING:
            raise Inapplicable(f"{symbol} names nothing in the target package")
        if inspect.isclass(found):
            raise Inapplicable(f"{symbol} is a class, and a class cannot be stubbed")
        if (
            not inspect.isfunction(found)
            or found.__module__ != owner.__name__
            or found.__qualname__ != name
        ):
            raise Inapplicable(f"{symbol} is not a function defined in its own module")
        refuse_definition(found, symbol)
        return owner, name, False
    if inspect.isclass(owner):
        found = vars(owner).get(name, _MISSING)
        if found is _MISSING:
            if inspect.getattr_static(owner, name, _MISSING) is _MISSING:
                raise Inapplicable(f"{symbol} names nothing in the target package")
            raise Inapplicable(
                f"{name} is inherited by {owner.__qualname__}, and an inherited method cannot be stubbed"
            )
        if not inspect.isfunction(found) or found.__qualname__ != f"{owner.__qualname__}.{name}":
            raise Inapplicable(f"{symbol} is not a plain method defined in its class body")
        refuse_definition(found, symbol)
        return owner, name, True
    raise Inapplicable(f"{symbol} names nothing in the target package")


def install_stub(replace, package):
    """Replaces the subject named by a trace's `replace` with the stub for its kind, and returns the stub's state. Raises
    Inapplicable when the subject cannot be replaced; then nothing is replaced. Only the owner's attribute named by the
    subject is replaced: a copy of the function held under another name keeps the real code."""
    owner, name, receiver = stub_owner(replace["symbol"], package)
    state = StubState(replace["symbol"])
    stub = make_stub(replace["with"], state, receiver)
    STUBS.append(stub)
    STUB_STATES.append(state)
    setattr(owner, name, stub)
    return state


def defining_class(instance, attribute):
    """The class that defines an attribute of an instance: the first class of its order whose own dictionary holds the
    name, or the instance's class when only the instance holds it."""
    for cls in type(instance).__mro__:
        if attribute in vars(cls):
            return cls
    return type(instance)


def expectation_facts(expect):
    """The kind of an expectation, and the exception name a raise names. The value of a return is judged by the parent,
    against the trace, so the executor does not read it."""
    if "returns" in expect:
        return {"kind": "returns"}
    if "raises" in expect:
        return {"kind": "raises", "name": expect["raises"]}
    return {"kind": "completes"}


def dynamic_lookup(obj):
    """Whether the class of `obj` may serve a name it does not hold, through a `__getattr__` it or a base defines, or a
    `__getattribute__` the package's code or a Python base writes. A builtin's `__getattribute__` does not count, and nor
    does a metaclass's `__getattr__`. Such a name is not read by the trace: it is unattempted at both purposes."""
    cls = type(obj)
    return any("__getattr__" in vars(base) for base in cls.__mro__) or inspect.isfunction(
        inspect.getattr_static(cls, "__getattribute__", None)
    )


def unset_slot(obj, field, exc):
    """Whether an AttributeError came from a slot the class declares and the instance has not set."""
    return isinstance(exc, AttributeError) and isinstance(
        inspect.getattr_static(obj, field, None), types.MemberDescriptorType
    )


def saved_refs(value):
    """The `$saved` references of a trace value, in the order a walk of it meets them. The walk is the one `resolve` makes,
    and `compose` takes the executor's forms in the same order."""
    if isinstance(value, list):
        for item in value:
            yield from saved_refs(item)
    elif isinstance(value, dict):
        if "$bytes" in value:
            return
        if "$saved" in value:
            yield value["$saved"]
            return
        if "$round" in value:
            return
        for item in value.values():
            yield from saved_refs(item)


def depth_of(value):
    """The number of nested lists and maps in a form, counted as `encode` counts them. A `$bytes` form is not one."""
    if isinstance(value, list):
        return 1 + max((depth_of(item) for item in value), default=0)
    if isinstance(value, dict):
        if "$bytes" in value:
            return 0
        return 1 + max((depth_of(item) for item in value.values()), default=0)
    return 0


def compose(tree, forms, rnd):
    """The form a trace's expected value has in round `rnd`: its literals, `$bytes` and `$round` as the trace writes them,
    and each `$saved` as the executor's form of the kept value, taken in the order `saved_refs` walks. Raises NoForm when
    the value has none: a saved value with no form, or a value nested deeper than 16 levels."""
    leaves = iter(forms)
    value = _compose(tree, leaves, rnd)
    if depth_of(value) > MAX_VALUE_DEPTH:
        raise NoForm("nested deeper than 16 levels")
    return value


def _compose(tree, leaves, rnd):
    if tree is None or isinstance(tree, (bool, str, int)):
        return tree
    if isinstance(tree, list):
        return [_compose(item, leaves, rnd) for item in tree]
    if "$bytes" in tree:
        return tree
    if "$saved" in tree:
        leaf = next(leaves, None)
        if leaf is None:
            raise NoForm("the executor reported no form for a saved value")
        if not leaf["form"]:
            raise NoForm(leaf["reason"])
        return leaf["value"]
    if "$round" in tree:
        number = tree["$round"]
        return number["times"] * rnd + number["plus"]
    return {key: _compose(item, leaves, rnd) for key, item in tree.items()}


def expected_of(tree, forms, rnd):
    """A trace value as its expectation in round `rnd`: `{"form": true, "value": ...}`, or `{"form": false, "reason": ...}`."""
    try:
        return {"form": True, "value": compose(tree, forms, rnd)}
    except NoForm as exc:
        return {"form": False, "reason": str(exc)}


def expectation_of(expect, forms, rnd):
    """A call's or assignment's expectation as the parent judges it: its kind and its exception name come from the trace,
    and the value of a return is composed."""
    if "returns" in expect:
        return {"kind": "returns", **expected_of(expect["returns"], forms, rnd)}
    if "raises" in expect:
        return {"kind": "raises", "name": expect["raises"]}
    return {"kind": "completes"}


def constructor_of(located):
    """The class that a located `Class.__init__` names, or None. `located` is what `attempt(locate)` returned."""
    if located[0] != "returned" or located[1] is None:
        return None
    obj, rest = located[1]
    return obj if inspect.isclass(obj) and rest == ["__init__"] else None


class Run:
    """What one executor keeps across the steps of a trace: the bound instances, the kept results, what a mismatch or a
    skip left absent, and the facts of every step that ran, in the order they ran."""

    def __init__(self, package, roots, classes, step_seconds, changed):
        self.package = package
        self.changed = changed
        self.roots = roots
        self.classes = classes
        self.step_seconds = step_seconds
        self.tracer = Tracer(package, roots)
        self.bound = {}
        self.lost_classes = set()
        self.kept = {}
        self.lost_names = set()
        self.round = None
        self.items = []

    # Values --------------------------------------------------------------------------------------------------------

    def resolve(self, value):
        """A value of the trace, as the target sees it for one round: fresh lists and maps, bytes, the kept objects
        themselves, and the rounds' numbers. Raises Lost, Missing or Unresolved."""
        if value is None or isinstance(value, (bool, str, int)):
            return value
        if isinstance(value, list):
            return [self.resolve(item) for item in value]
        if "$bytes" in value:
            return bytes(ord(character) for character in value["$bytes"])
        if "$saved" in value:
            return self.saved(value["$saved"])
        if "$round" in value:
            number = value["$round"]
            return number["times"] * self.round + number["plus"]
        return {key: self.resolve(item) for key, item in value.items()}

    def saved(self, reference):
        name, field = parse_saved(reference)
        if name in self.kept:
            found = self.kept[name]
        elif name in self.lost_names:
            raise Lost(
                f"{name} is not kept, because the step that keeps it mismatched or was skipped"
            )
        else:
            raise Unresolved(f"no earlier step keeps {name}")
        if field is None:
            return found
        if inspect.getattr_static(found, field, _MISSING) is _MISSING:
            if dynamic_lookup(found):
                raise Unresolved(
                    f"{name}.{field} is served by a dynamic lookup, which the trace does not read"
                )
            raise Missing(f"{name}.{field} names no field of the kept result")
        kind, value = attempt(lambda: getattr(found, field))
        if kind == "raised":
            # A read that raises is a mismatch at changed, as in an observation, since the base read it (O92).
            if unset_slot(found, field, value):
                raise Missing(f"{name}.{field} is declared but not set")
            raise Missing(f"reading {name}.{field} raised {exception_name(value)}")
        refuse_routine(value, f"the field {name}.{field}")
        return value

    def saved_forms(self, tree):
        """The forms of the `$saved` references of a trace value, in the order `saved_refs` walks them. Raises Lost,
        Missing or Unresolved as `saved` does."""
        return [form_or_reason(self.saved(reference)) for reference in saved_refs(tree)]

    # Steps ---------------------------------------------------------------------------------------------------------

    def execute(self, step, written, rnd):
        """Runs one written step in one round, and appends its facts."""
        self.round = rnd
        if "assign" in step:
            self.run_assign(step, written, rnd)
        else:
            self.run_call(step, written, rnd)

    def leave_empty(self, save, ctor):
        """A step that did not produce its result: its save name is empty, and a constructor's class has no instance."""
        if save is not None:
            self.kept.pop(save, None)
            self.lost_names.add(save)
        if ctor is not None:
            self.bound.pop(ctor, None)
            self.lost_classes.add(ctor)

    def prepare(self, values, expect):
        """Resolves a step's values, and the forms of the saved values its expectation names. Returns (early, values, forms):
        `early` is the facts of a step that cannot run, or None. It runs inside the tracer and the step's alarm."""
        try:
            resolved = [self.resolve(value) for value in values]
            forms = self.saved_forms(expect.get("returns"))
        except Lost as exc:
            return {"status": "skipped", "reason": str(exc)}, [], []
        except Missing as exc:
            return {"status": "missing", "reason": str(exc)}, [], []
        except Unresolved as exc:
            return {"status": "unattempted", "reason": str(exc)}, [], []
        return None, resolved, forms

    def skip_observations(self, step):
        """The facts of a step's reads when the step did not run: each is skipped, and has no forms."""
        facts = [
            {"status": "skipped", "reason": "the step did not run"} for _ in step["observations"]
        ]
        return facts, [[] for _ in facts]

    def run_call(self, step, written, rnd):
        call = step["call"]
        save = step.get("save")
        names = set()
        with self.traced(names):
            with step_alarm(self.step_seconds):
                located = attempt(lambda: locate(call["operation"].split("."), self.package))
                ctor = constructor_of(located)
                early, args, forms = self.prepare(call["args"], step["expect"])
                if early is not None:
                    self.leave_empty(save, ctor)
                    outcome = early
                    observations, observation_forms = self.skip_observations(step)
                else:
                    if save is not None:
                        self.kept.pop(save, None)
                        self.lost_names.add(save)
                    outcome, produced = self.invoke(call["operation"], args, located)
                    ended = expected_way(outcome, expectation_facts(step["expect"]))
                    if ctor is not None:
                        # A constructor that made an instance keeps it, whatever it was expected to do: the mismatch is
                        # judged on that instance. A constructor that made none leaves its class without one, unless
                        # the raise it was expected to make happened, which is no mismatch.
                        if outcome["status"] == "returned" or ended:
                            self.lost_classes.discard(ctor)
                        else:
                            self.bound.pop(ctor, None)
                            self.lost_classes.add(ctor)
                    if save is not None and ended:
                        refuse_routine(produced, f"the kept result {save}")
                        self.kept[save] = produced
                        self.lost_names.discard(save)
                    if outcome["status"] == "skipped":
                        observations, observation_forms = self.skip_observations(step)
                    else:
                        observations, observation_forms = self.observe_all(
                            step["observations"], names
                        )
        self.finish(written, rnd, outcome, names, observations, forms, observation_forms)

    def run_assign(self, step, written, rnd):
        body = step["assign"]
        names = set()
        with self.traced(names):
            with step_alarm(self.step_seconds):
                early, values, forms = self.prepare([body["value"]], step["expect"])
                if early is not None:
                    outcome = early
                    observations, observation_forms = self.skip_observations(step)
                else:
                    outcome = self.assign(body["name"], values[0], names)
                    if outcome["status"] == "skipped":
                        observations, observation_forms = self.skip_observations(step)
                    else:
                        observations, observation_forms = self.observe_all(
                            step["observations"], names
                        )
        self.finish(written, rnd, outcome, names, observations, forms, observation_forms)

    @contextlib.contextmanager
    def traced(self, names):
        """The tracer is installed for one step's calls and observations. The names it sees are the step's."""
        self.tracer.names = names
        sys.settrace(self.tracer)
        try:
            yield
        finally:
            sys.settrace(None)
            names.update(self.tracer.names)
            self.tracer.names = set()

    def invoke(self, operation, args, located):
        """One call, and the object it produces: the instance for a constructor, the result otherwise. The operation was
        located once, by the caller, and the object it produces is returned with the outcome, raised or not."""
        package = self.package
        if located[0] == "raised":
            return raised(located[1], self.classes), located[1]
        found = located[1]
        if found is None:
            return {
                "status": "unattempted",
                "reason": f"{operation} names nothing in the target package",
            }, None
        obj, rest = found
        if inspect.isclass(obj):
            if rest == ["__init__"]:
                self.bound.pop(obj, None)
                if not constructor_owned(obj, package):
                    raise Refused(
                        f"{obj.__name__} is constructed by code outside the target package"
                    )
                kind, payload = attempt(lambda: obj(*args))
                if kind == "returned":
                    self.bound[obj] = payload
                    return returned(None), payload
                return raised(payload, self.classes), payload
            if len(rest) == 1 and PUBLIC_NAME.match(rest[0]):
                if obj not in self.bound:
                    if obj in self.lost_classes:
                        return {
                            "status": "skipped",
                            "reason": f"the {obj.__name__} instance was left absent by a mismatch",
                        }, None
                    return {
                        "status": "unattempted",
                        "reason": f"no {obj.__name__} has been constructed in this trace",
                    }, None
                instance = self.bound[obj]
                if inspect.getattr_static(instance, rest[0], _MISSING) is _MISSING:
                    return {
                        "status": "unattempted",
                        "reason": f"{obj.__name__} has no member {rest[0]}",
                    }, None
                kind, member = attempt(lambda: getattr(instance, rest[0]))
                if kind == "raised":
                    return raised(member, self.classes), member
                if not callable(member):
                    return {"status": "unattempted", "reason": f"{rest[0]} is not a method"}, None
                function = member.__func__ if inspect.ismethod(member) else member
                if not (inspect.isfunction(function) and owned(function, package)):
                    raise Refused(f"{rest[0]} is not a function of the target package")
                kind, payload = attempt(lambda: member(*args))
                return outcome_of(kind, payload, self.classes), payload
            return {
                "status": "unattempted",
                "reason": f"{operation} names no method of a class",
            }, None
        if inspect.isfunction(obj) and not rest:
            kind, payload = attempt(lambda: obj(*args))
            return outcome_of(kind, payload, self.classes), payload
        return {
            "status": "unattempted",
            "reason": f"{operation} does not name a class or a function",
        }, None

    def assign(self, name, value, names):
        """One assignment to a public attribute of the bound instance. The attribute it enters is named in `names`. The
        instance must be of a class the package defines: an object another package made is refused."""
        parts = name.split(".")
        package = self.package
        located = attempt(lambda: locate(parts[:-1], package))
        if located[0] == "raised":
            return raised(located[1], self.classes)
        found = located[1]
        if found is None or not inspect.isclass(found[0]) or found[1]:
            return {"status": "unattempted", "reason": f"{name} does not name a class attribute"}
        cls = found[0]
        if cls not in self.bound:
            if cls in self.lost_classes:
                return {
                    "status": "skipped",
                    "reason": f"the {cls.__name__} instance was left absent by a mismatch",
                }
            return {
                "status": "unattempted",
                "reason": f"no {cls.__name__} has been constructed in this trace",
            }
        instance = self.bound[cls]
        if not owned(type(instance), package):
            raise Refused(
                f"{name} is set on a {type(instance).__qualname__}, which the target package does not define"
            )
        attribute = parts[-1]
        if inspect.getattr_static(instance, attribute, _MISSING) is _MISSING:
            if dynamic_lookup(instance):
                return {
                    "status": "unattempted",
                    "reason": f"{name} is served by a dynamic lookup, which the trace does not write",
                }
            if not self.changed:
                raise Refused(
                    f"{name} is not an attribute of the instance, so the trace refuses the run"
                )
            return {"status": "missing", "reason": f"{name} names no attribute of the instance"}
        owner = defining_class(instance, attribute)
        if owner.__module__ == package or str(owner.__module__).startswith(package + "."):
            qualified = [part for part in owner.__qualname__.split(".") if part != "<locals>"]
            names.add(".".join([owner.__module__, *qualified, attribute]))
        kind, payload = attempt(lambda: setattr(instance, attribute, value))
        if kind == "raised":
            return raised(payload, self.classes)
        return returned(None)

    def observe_all(self, observations, names):
        """The reads of one step, in order, and the forms of each read's expectation. A read after a step that did not run
        is skipped."""
        facts, forms = [], []
        for observation in observations:
            try:
                fact, leaf_forms = self.observe(observation, names)
            except Lost as exc:
                fact, leaf_forms = {"status": "skipped", "reason": str(exc)}, []
            except Missing as exc:
                fact, leaf_forms = {"status": "missing", "reason": str(exc)}, []
            except Unresolved as exc:
                fact, leaf_forms = {"status": "unattempted", "reason": str(exc)}, []
            facts.append(fact)
            forms.append(leaf_forms)
        return facts, forms

    def observe(self, observation, names):
        """One read, and the forms of the saved values its expected value names, when the read gave a value."""
        if "name" in observation:
            fact = self.read_attribute(observation["name"], names)
        elif "saved" in observation:
            fact = self.read_saved(observation["saved"])
        else:
            fact = self.read_length(observation["length"], names)
        forms = (
            self.saved_forms(observation["value"])
            if fact["status"] in ("returned", "raised")
            else []
        )
        return fact, forms

    def read_attribute(self, name, names):
        """`Class.attribute` on the instance bound to Class."""
        parts = name.split(".")
        package = self.package
        located = attempt(lambda: locate(parts[:-1], package))
        if located[0] == "raised":
            return raised(located[1], {})
        found = located[1]
        if found is None or not inspect.isclass(found[0]) or found[1]:
            return {"status": "unattempted", "reason": f"{name} does not name a class attribute"}
        cls = found[0]
        if cls not in self.bound:
            if cls in self.lost_classes:
                return {
                    "status": "skipped",
                    "reason": f"the {cls.__name__} instance was left absent by a mismatch",
                }
            return {
                "status": "unattempted",
                "reason": f"no {cls.__name__} has been constructed in this trace",
            }
        instance = self.bound[cls]
        if inspect.getattr_static(instance, parts[-1], _MISSING) is _MISSING:
            if dynamic_lookup(instance):
                return {
                    "status": "unattempted",
                    "reason": f"{name} is served by a dynamic lookup, which the trace does not read",
                }
            return {"status": "missing", "reason": f"{name} names no attribute"}
        kind, value = attempt(lambda: getattr(instance, parts[-1]))
        if kind == "raised" and unset_slot(instance, parts[-1], value):
            return {"status": "missing", "reason": f"{name} is declared but not set"}
        if kind == "returned" and callable(value):
            return {"status": "missing", "reason": f"{name} is a method, not an attribute"}
        return outcome_of(kind, value, {})

    def read_saved(self, reference):
        """A kept result, or one public field of it, read as an observation. A field that raises is a mismatch."""
        name, field = parse_saved(reference)
        if name in self.kept:
            found = self.kept[name]
        elif name in self.lost_names:
            return {
                "status": "skipped",
                "reason": f"{name} is not kept, because the step that keeps it mismatched or was skipped",
            }
        else:
            return {"status": "unattempted", "reason": f"no earlier step keeps {name}"}
        if field is None:
            return returned(found)
        if inspect.getattr_static(found, field, _MISSING) is _MISSING:
            if dynamic_lookup(found):
                return {
                    "status": "unattempted",
                    "reason": f"{name}.{field} is served by a dynamic lookup, which the trace does not read",
                }
            return {
                "status": "missing",
                "reason": f"{name}.{field} names no field of the kept result",
            }
        kind, value = attempt(lambda: getattr(found, field))
        if kind == "raised" and unset_slot(found, field, value):
            return {"status": "missing", "reason": f"{name}.{field} is declared but not set"}
        if kind == "returned":
            refuse_routine(value, f"the field {name}.{field}")
        return outcome_of(kind, value, {})

    def read_length(self, class_name, names):
        """The `len()` of the instance bound to a class. It runs the class's `__len__`, which must be the package's."""
        located = attempt(lambda: locate(class_name.split("."), self.package))
        if located[0] == "raised":
            return raised(located[1], {})
        found = located[1]
        if found is None or not inspect.isclass(found[0]) or found[1]:
            return {"status": "unattempted", "reason": f"{class_name} does not name a class"}
        cls = found[0]
        if cls not in self.bound:
            if cls in self.lost_classes:
                return {
                    "status": "skipped",
                    "reason": f"the {cls.__name__} instance was left absent by a mismatch",
                }
            return {
                "status": "unattempted",
                "reason": f"no {cls.__name__} has been constructed in this trace",
            }
        instance = self.bound[cls]
        length = inspect.getattr_static(type(instance), "__len__", _MISSING)
        if length is _MISSING:
            return {"status": "unattempted", "reason": f"{class_name} has no __len__"}
        if not (inspect.isfunction(length) and owned(length, self.package)):
            raise Refused(f"{class_name}.__len__ is not a function of the target package")
        kind, value = attempt(lambda: len(instance))
        return outcome_of(kind, value, {})

    def finish(self, written, rnd, call, names, observations, expect_forms, observation_forms):
        """Appends the facts of one executed item: its outcome, the symbols it entered, and the forms the parent composes
        its expectations from. The parent judges against the trace, not against these."""
        self.items.append(
            {
                "written": written,
                "round": rnd,
                "call": call,
                "expect_forms": expect_forms,
                "observations": observations,
                "observation_forms": observation_forms,
                "reached": sorted(names),
            }
        )


def expected_way(outcome, expect):
    """Whether a call ended the way its expectation names: it returned, for `returns` and `completes`, or raised the expected
    exception. Only then is its result kept, even when the value mismatched."""
    if expect is None:
        return False
    if outcome["status"] == "returned":
        return expect["kind"] in ("returns", "completes")
    if outcome["status"] == "raised":
        return expect["kind"] == "raises" and expect["name"] in outcome["matches"]
    return False


def returned(value):
    """A returned value as the executor reports it: whether it has a form, and the form."""
    return {"status": "returned", **form_or_reason(value)}


def outcome_of(kind, payload, classes):
    return returned(payload) if kind == "returned" else raised(payload, classes)


def expectation_classes(doc, package):
    """The classes the trace's `raises` names stand for, and the names that stand for none."""
    names = set()
    for item in trace_items(doc):
        expect = item["expect"]
        if "raises" in expect:
            names.add(expect["raises"])
    classes = {}
    unresolved = []
    for name in sorted(names):
        cls = resolve_exception(name, package)
        if cls is None:
            unresolved.append(name)
        else:
            classes[name] = cls
    return classes, unresolved


def trace_items(doc):
    """Every call and assignment of the trace, in written order, with the repeats' items once each."""
    for step in doc["steps"]:
        if "repeat" in step:
            yield from step["repeat"]["steps"]
        else:
            yield step


def resolve_exception(name, package):
    """The exception class a `raises` name stands for, or None. A bare name is a builtin. A dotted name is resolved
    inside the target package, so a re-export names the class it re-exports. Anything else, including a name outside
    the package, is not resolved."""
    if "." not in name:
        found = getattr(builtins, name, _MISSING)
    else:
        try:
            located = locate(name.split("."), package)
        except (Refused, Exception):
            return None
        if located is None or located[1]:
            return None
        found = located[0]
    if isinstance(found, type) and issubclass(found, BaseException):
        return found
    return None


def target_roots(snapshot):
    """The directories a target package may be imported from: its src directory, then the snapshot root."""
    return [root for root in (os.path.join(snapshot, "src"), snapshot) if os.path.isdir(root)]


def imported_from_snapshot(package, roots):
    """Whether the package the harness imported is a file under the snapshot. A name that resolves to the standard
    library or anywhere else is not the target."""
    path = getattr(sys.modules.get(package), "__file__", None)
    if not isinstance(path, str):
        return False
    real = os.path.realpath(path)
    return any(real.startswith(os.path.realpath(root) + os.sep) for root in roots)


def run_steps(doc, snapshot, step_seconds, facts):
    """The executor's work: import the package, then make each step's calls. Fills `facts` as it goes. Each item records
    the symbols it entered while it ran; the import and the name resolution before the first step record none."""
    package = doc["package"]
    roots = target_roots(snapshot)
    for root in roots:
        if root not in sys.path:
            sys.path.append(root)
    with step_alarm(step_seconds):
        try:
            importlib.import_module(package)
            if imported_from_snapshot(package, roots):
                facts["import"] = "ok"
            else:
                facts["import"] = (
                    "failed: the name resolves outside the snapshot, not to the target"
                )
                return
        except Exception as exc:
            facts["import"] = f"failed: {exception_name(exc)}: {message(exc)}"
            return
    with step_alarm(step_seconds):
        classes, unresolved = expectation_classes(doc, package)
    facts["unresolved"] = unresolved
    if "replace" in doc:
        try:
            with step_alarm(step_seconds):
                install_stub(doc["replace"], package)
        except Inapplicable as exc:
            facts["abort"] = f"the stub is not applicable: {exc}"
            facts["stub"] = "not_applicable"
            return
        facts["stub"] = "applied"
    run = Run(package, roots, classes, step_seconds, doc["purpose"] == "changed")
    written = 0
    for step in doc["steps"]:
        if "repeat" in step:
            body = step["repeat"]
            for rnd in range(body["times"]):
                for offset, item in enumerate(body["steps"]):
                    run.execute(item, written + offset, rnd)
            written += len(body["steps"])
        else:
            run.execute(step, written, None)
            written += 1
    facts["items"] = run.items
    facts["complete"] = True


def write_facts(fd, data):
    """Replaces the facts on descriptor `fd` with `data`."""
    os.ftruncate(fd, 0)
    offset = 0
    while offset < len(data):
        offset += os.pwrite(fd, data[offset:], offset)


def executor(args):
    """Writes the executor's facts to args.executor_fd. Every path ends in the facts, so the parent can tell an aborted
    run from a finished one."""
    facts = {
        "complete": False,
        "abort": None,
        "import": "not attempted",
        "stub": "not_run",
        "stub_calls": 0,
        "unresolved": [],
        "items": [],
        "reached": [],
    }
    try:
        doc = validate_trace(read_json_file(args.trace))
        run_steps(doc, args.snapshot, args.step_seconds, facts)
    except Refused as exc:
        facts["abort"] = f"refused: {exc.args[0] if exc.args else 'a name is outside the target'}"
    except Refusal as exc:
        facts["abort"] = f"refused: {exc}"
    except Unloadable as exc:
        facts["abort"] = (
            f"the target did not import: {exc.args[0] if exc.args else 'a module failed'}"
        )
    except BaseException as exc:
        facts["abort"] = f"the run ended early: {type(exc).__name__}"
    finally:
        sys.settrace(None)
        facts["stub_calls"] = sum(state.hits for state in STUB_STATES)
        facts["reached"] = sorted({name for item in facts["items"] for name in item["reached"]})
        write_facts(args.executor_fd, canonical(facts).encode("utf-8"))
    return 0


def judge_outcome(outcome, expected, kind, unresolved, changed):
    """One outcome against its expectation: `matched`, `mismatched`, `skipped` or `unattempted`, with a reason for the last.
    A return is matched by canonical JSON, so 1 and true differ and no value is coerced. A raise is matched when the
    expected name is one of the classes the raise is an instance of (the class itself or a subclass; see the README).
    `expected` is the expectation of a call, or the expected value of an observation, composed from the trace.

    At `changed` (O92) a value with no form, an attribute or field missing from an object that exists, and a saved value
    that has no form to compare with are mismatches, since the base run had them and so would have passed. At `base` they
    are not attempted."""
    status = outcome["status"]
    if kind == "call" and expected["kind"] == "raises" and expected["name"] in unresolved:
        return (
            "unattempted",
            f"{expected['name']} names no exception class in the package or builtins",
        )
    if status == "unattempted":
        return "unattempted", outcome["reason"]
    if status == "skipped":
        return "skipped", outcome["reason"]
    if status == "missing":
        return ("mismatched", None) if changed else ("unattempted", outcome["reason"])
    if status == "raised":
        if (
            kind == "call"
            and expected["kind"] == "raises"
            and expected["name"] in outcome["matches"]
        ):
            return "matched", None
        return "mismatched", None
    if kind == "call" and expected["kind"] == "raises":
        return "mismatched", None
    if kind == "call" and expected["kind"] == "completes":
        return "matched", None
    if not outcome["form"]:
        if changed:
            return "mismatched", None
        return "unattempted", f"it returned a value that has no form: {outcome['reason']}"
    if not expected["form"]:
        if changed:
            return "mismatched", None
        return "unattempted", f"the expected value has no form: {expected['reason']}"
    same = canonical(outcome["value"]) == canonical(expected["value"])
    return ("matched" if same else "mismatched"), None


def judge_item(item, step, unresolved, changed):
    """One executed item judged against its step in the trace: its status, the judgement of each outcome, and the first
    reason it could not be judged. The expectations are composed here, from the trace and the executor's forms."""
    expected = expectation_of(step["expect"], item["expect_forms"], item["round"])
    call_status, call_reason = judge_outcome(item["call"], expected, "call", unresolved, changed)
    verdicts = [(call_status, call_reason)]
    observed = []
    for spec, fact, forms in zip(
        step["observations"], item["observations"], item["observation_forms"], strict=True
    ):
        wanted = expected_of(spec["value"], forms, item["round"])
        status, reason = judge_outcome(fact, wanted, "observation", unresolved, changed)
        verdicts.append((status, reason))
        observed.append({"verdict": status, "fact": {**fact, "expected": wanted}})
    status = next(
        (name for name in STATUS_ORDER if any(verdict == name for verdict, _ in verdicts)),
        "matched",
    )
    gap = next((reason for verdict, reason in verdicts if verdict == "unattempted"), None)
    return {
        "written": item["written"],
        "round": item["round"],
        "status": status,
        "call": {"verdict": call_status, "fact": item["call"]},
        "observations": observed,
        "reached": item["reached"],
        "gap": gap,
    }


def trace_sequence(doc):
    """Every item the trace writes, in the order the executor runs them, as (written index, round, step). A repeat's items
    run once in each round, and each keeps its written index."""
    written = 0
    for step in doc["steps"]:
        if "repeat" in step:
            body = step["repeat"]
            for rnd in range(body["times"]):
                for offset, item in enumerate(body["steps"]):
                    yield written + offset, rnd, item
            written += len(body["steps"])
        else:
            yield written, None, step
            written += 1


FACT_STATUSES = ("returned", "raised", "unattempted", "skipped", "missing")


def forms_fit(forms, refs, judged):
    """Whether the executor's forms are one for each `$saved` reference of the value, when the value was judged. When it
    was not, they are none, or one for each: the executor may have stopped after composing them."""
    if not isinstance(forms, list):
        return False
    for form in forms:
        if not isinstance(form, dict) or not isinstance(form.get("form"), bool):
            return False
        if form["form"] and "value" not in form:
            return False
        if not form["form"] and not isinstance(form.get("reason"), str):
            return False
    if judged:
        return len(forms) == refs
    return len(forms) in (0, refs)


def facts_problem(facts, doc):
    """Why the executor's facts cannot be judged, or None. Facts that are malformed, incomplete or aborted are an error
    of the run, never a verdict on the code. The facts must follow the trace: the same items, in the same order, with the
    same observations."""
    if not isinstance(facts, dict):
        return "the executor's facts are not an object"
    if facts.get("abort"):
        return str(facts["abort"])
    if facts.get("import") != "ok":
        return f"the target package did not import: {facts.get('import')}"
    items = facts.get("items")
    sequence = list(trace_sequence(doc))
    if not facts.get("complete") or not isinstance(items, list) or len(items) != len(sequence):
        return "the executor did not finish every step"
    unresolved = facts.get("unresolved")
    if not isinstance(unresolved, list) or not all(isinstance(name, str) for name in unresolved):
        return "the executor's expectations are malformed"
    for item, (written, rnd, step) in zip(items, sequence, strict=True):
        if not isinstance(item, dict) or item.get("written") != written or item.get("round") != rnd:
            return "the executor's steps do not follow the trace"
        call = item.get("call")
        if not isinstance(call, dict) or call.get("status") not in FACT_STATUSES:
            return "a step's facts are malformed"
        judged = call["status"] in ("returned", "raised")
        if not forms_fit(
            item.get("expect_forms"), len(list(saved_refs(step["expect"].get("returns")))), judged
        ):
            return "a step's expected forms are malformed"
        observations = item.get("observations")
        observation_forms = item.get("observation_forms")
        if (
            not isinstance(observations, list)
            or not isinstance(observation_forms, list)
            or len(observations) != len(step["observations"])
            or len(observation_forms) != len(observations)
        ):
            return "a step's facts are malformed"
        for fact, spec, forms in zip(
            observations, step["observations"], observation_forms, strict=True
        ):
            if not isinstance(fact, dict) or fact.get("status") not in FACT_STATUSES:
                return "a step's facts are malformed"
            if fact["status"] == "raised" and not isinstance(fact.get("matches"), list):
                return "a step's facts are malformed"
            refs = len(list(saved_refs(spec["value"])))
            if not forms_fit(forms, refs, fact["status"] in ("returned", "raised")):
                return "a step's expected forms are malformed"
        reached = item.get("reached")
        if not isinstance(reached, list) or not all(
            isinstance(name, str) and SYMBOL.match(name) for name in reached
        ):
            return "a step's reached symbols are malformed"
    return None


def judge(doc, facts):
    """(outcome, reason, judged items, entered) for a trace and the executor's facts. Pure: it reads no target code.

    The run is `error` when any step, or any observation, could not be attempted or judged. Otherwise it is `failed`
    when any expectation mismatched or a step was skipped, and `passed` when every one matched."""
    problem = facts_problem(facts, doc)
    if problem:
        return "error", problem, [], {}
    unresolved = set(facts["unresolved"])
    changed = doc["purpose"] == "changed"
    judged = [
        judge_item(item, step, unresolved, changed)
        for item, (_, _, step) in zip(facts["items"], trace_sequence(doc), strict=True)
    ]
    entered = {}
    for position, item in enumerate(judged):
        for name in item["reached"]:
            entered.setdefault(name, position)
    gap = next((item for item in judged if item["gap"] is not None), None)
    if gap is not None:
        return "error", f"step {gap['written']} could not be judged: {gap['gap']}", judged, entered
    if any(item["status"] in ("mismatched", "skipped") for item in judged):
        return "failed", None, judged, entered
    return "passed", None, judged, entered


def steps_report(judged, count):
    """One entry for each written step, in written order. Its rounds are the items of the step; its status is the first
    that any round had; its call and observations are those of the first round that mismatched, or of the last round.
    `reached` is every symbol the step entered, and `mismatch_reached` those entered in the rounds that mismatched. The
    positions count the items in the order they ran, so `last_mismatch` is the position of the step's last mismatch."""
    entries = []
    for index in range(count):
        rounds = [position for position, item in enumerate(judged) if item["written"] == index]
        items = [judged[position] for position in rounds]
        status = next(
            (name for name in STATUS_ORDER if any(item["status"] == name for item in items)),
            "matched",
        )
        mismatched = [position for position in rounds if judged[position]["status"] == "mismatched"]
        shown = judged[mismatched[0]] if mismatched else judged[rounds[-1]]
        reached = set()
        for position in rounds:
            reached.update(judged[position]["reached"])
        mismatch_reached = set()
        for position in mismatched:
            mismatch_reached.update(judged[position]["reached"])
        entries.append(
            {
                "index": index,
                "rounds": len(rounds),
                "round": shown["round"],
                "status": status,
                "call": shown["call"]["fact"],
                "observations": [
                    {"status": observed["verdict"], "outcome": observed["fact"]}
                    for observed in shown["observations"]
                ],
                "reached": sorted(reached),
                "mismatch_reached": sorted(mismatch_reached),
                "last_mismatch": mismatched[-1] if mismatched else None,
            }
        )
    return entries


def shrink(form, force):
    """A form ({"form": true, "value": ...}) with its value replaced by its length and digest when the canonical text is
    above 1 KiB, or always when `force`, and only when the replacement is shorter than the value. A form that has no value
    is returned as it is."""
    if not form.get("form"):
        return form
    text = canonical(form["value"]).encode("utf-8")
    if not force and len(text) <= MAX_REPORT_VALUE_BYTES:
        return form
    replacement = {"truncated": {"length": len(text), "digest": sha256_hex(text)}}
    if len(canonical(replacement).encode("utf-8")) >= len(text):
        return form
    return {"form": True, "value": replacement}


def truncated(fact, force):
    """A fact with its values shrunk (see `shrink`): the outcome's value and the value an observation expected."""
    shown = dict(fact)
    if "value" in fact and fact.get("form"):
        shown = {**shown, **shrink(fact, force)}
    if "expected" in fact:
        shown["expected"] = shrink(fact["expected"], force)
    return shown


def shaped(entries, force):
    """The report's steps with their values shrunk (see `truncated`)."""
    return [
        {
            **entry,
            "call": truncated(entry["call"], force),
            "observations": [
                {**observed, "outcome": truncated(observed["outcome"], force)}
                for observed in entry["observations"]
            ],
        }
        for entry in entries
    ]


def make_non_dumpable():
    """Makes this process non-dumpable, so a same-user process cannot read its memory or open its file descriptors
    through /proc. Returns False where the kernel call is not available."""
    import ctypes

    try:
        libc = ctypes.CDLL(None, use_errno=True)
        prctl = libc.prctl
    except (OSError, AttributeError):
        return False
    return prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) == 0


def read_nonce():
    data = sys.stdin.buffer.read(MAX_NONCE_BYTES + 1)
    text = data.decode("ascii", errors="replace").rstrip("\n")
    if len(data) > MAX_NONCE_BYTES or not NONCE.match(text):
        return None
    return text


def read_facts(handle):
    """The facts the executor wrote to the unlinked file, or None when there are none that parse."""
    handle.seek(0)
    data = handle.read(MAX_FACTS_BYTES + 1)
    if not data or len(data) > MAX_FACTS_BYTES:
        return None
    try:
        return json.loads(data, parse_constant=refuse_constant)
    except ValueError:
        return None


def kill_group(proc):
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(proc.pid, signal.SIGKILL)
    with contextlib.suppress(ProcessLookupError, PermissionError):
        proc.kill()


def run_executor(args, trace_path, facts_fd):
    """Runs the executor in its own session, with its output on pipes the parent reads and the facts descriptor passed
    through. Returns (exit code, stdout, stderr, timed out)."""
    command = [
        sys.executable,
        "-I",
        "-B",
        os.path.abspath(__file__),
        "--executor-fd",
        str(facts_fd),
        "--snapshot",
        args.snapshot,
        "--step-seconds",
        str(args.step_seconds),
        trace_path,
    ]
    proc = subprocess.Popen(
        command,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={},
        pass_fds=(facts_fd,),
        start_new_session=True,
        close_fds=True,
    )
    try:
        out, err = proc.communicate(timeout=args.total_seconds)
        timed_out = False
    except subprocess.TimeoutExpired:
        timed_out = True
        kill_group(proc)
        try:
            out, err = proc.communicate(timeout=KILL_GRACE_SECONDS)
        except subprocess.TimeoutExpired:
            out, err = b"", b""
    return proc.returncode, out, err, timed_out


def emit(report):
    sys.stdout.write(canonical(report) + "\n")
    sys.stdout.flush()


def parent(args):
    nonce = read_nonce()
    if nonce is None:
        return 2  # without a nonce there is no report the crate would accept
    isolation = (
        "none" if args.no_isolation else "non-dumpable" if make_non_dumpable() else "unavailable"
    )
    base = {
        "report": REPORT_KIND,
        "version": REPORT_VERSION,
        "nonce": nonce,
        "harness_sha256": own_sha256(),
        "isolation": isolation,
        "interpreter": sys.version.split()[0],
    }

    echo = None  # the stub of a stubbed run, as the report names it, with what the executor did with it

    def finish(outcome, reason, reached=(), entered=None, steps=(), target=None):
        """Emits the report. Values are shaped to the output limit: each above 1 KiB, and then all, when the report
        would pass it."""
        report = {
            **base,
            "outcome": outcome,
            "reason": reason,
            "reached": sorted(set(reached)),
            "entered": dict(sorted((entered or {}).items())),
            "steps": shaped(list(steps), False),
            "target": target,
        }
        if echo is not None:
            report["stub"] = echo
        if len(canonical(report).encode("utf-8")) + 1 > MAX_REPORT_BYTES:
            report["steps"] = shaped(list(steps), True)
        if len(canonical(report).encode("utf-8")) + 1 > MAX_REPORT_BYTES:
            # The steps' reached lists are the last to go: the reader takes the entered positions and the mismatches.
            for entry in report["steps"]:
                entry.pop("reached", None)
        emit(report)
        return 0

    if isolation == "unavailable":
        return finish(
            "error",
            "the harness could not make itself non-dumpable, so it refuses to run the target",
        )
    try:
        doc = validate_trace(read_json_file(args.trace))
    except Refusal as exc:
        return finish("error", f"the trace is refused: {exc}")
    except (OSError, ValueError, RecursionError) as exc:
        return finish("error", f"the trace cannot be read: {exc}")
    if "replace" in doc:
        echo = {
            "kind": doc["replace"]["with"],
            "subject": doc["replace"]["symbol"],
            "status": "not_run",
            "calls": 0,
        }
    with tempfile.TemporaryFile() as facts:
        code, out, err, timed_out = run_executor(args, args.trace, facts.fileno())
        sys.stderr.buffer.write(out + err)  # the target's output, kept off the report channel
        sys.stderr.buffer.flush()
        target = {
            "exit_code": code,
            "stdout_bytes": len(out),
            "stderr_bytes": len(err),
            "stdout_sha256": sha256_hex(out),
            "stderr_sha256": sha256_hex(err),
        }
        if timed_out:
            return finish(
                "error",
                f"the target did not finish within {args.total_seconds} seconds",
                target=target,
            )
        if code != 0:
            return finish(
                "error",
                f"the executor exited with status {code}; its facts are not trusted",
                target=target,
            )
        facts_read = read_facts(facts)
        if facts_read is None:
            return finish(
                "error", f"the executor left no facts (exit status {code})", target=target
            )
        if echo is not None:
            status = facts_read.get("stub") if isinstance(facts_read, dict) else None
            echo["status"] = status if status in ("applied", "not_applicable") else "not_run"
            # The calls the stub received. A stub that was not applied was never called, so its count is 0.
            calls = facts_read.get("stub_calls") if isinstance(facts_read, dict) else None
            counted = (
                echo["status"] == "applied"
                and isinstance(calls, int)
                and not isinstance(calls, bool)
                and calls >= 0
            )
            echo["calls"] = calls if counted else 0
        outcome, reason, judged, entered = judge(doc, facts_read)
        reached = list(entered)
        steps = (
            steps_report(judged, count=len(trace_items_written(doc)))
            if not reason_is_facts(outcome, judged)
            else []
        )
        return finish(
            outcome,
            reason,
            reached=reached,
            entered=entered,
            steps=steps,
            target=target,
        )


def trace_items_written(doc):
    """The written steps of a trace: each call or assignment, with a repeat's items once each."""
    return list(trace_items(doc))


def reason_is_facts(outcome, judged):
    """Whether the judgement could not be made, so there are no judged steps to report."""
    return outcome == "error" and not judged


def main(argv):
    parser = argparse.ArgumentParser(prog="harness.py", add_help=False)
    parser.add_argument("trace")
    parser.add_argument("--executor-fd", type=int)
    parser.add_argument("--snapshot", default=DEFAULT_SNAPSHOT)
    parser.add_argument("--step-seconds", type=int, default=DEFAULT_STEP_SECONDS)
    parser.add_argument("--total-seconds", type=int, default=DEFAULT_TOTAL_SECONDS)
    parser.add_argument("--no-isolation", action="store_true")
    try:
        args = parser.parse_args(argv[1:])
    except SystemExit:
        return 2
    args.trace = os.path.abspath(args.trace)
    if args.executor_fd is not None:
        return executor(args)
    return parent(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
