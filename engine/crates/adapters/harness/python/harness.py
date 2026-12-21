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
REPORT_VERSION = 1
TRACE_FORMAT = "hypertrial-trace/1"
MAX_STEPS = 200
MAX_TEXT = 256
MAX_FILE_BYTES = 4 * 1024 * 1024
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
EXCEPTION_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*\Z")
SYMBOL = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*\Z")
_MISSING = object()
# Captured before any target code runs, so a target that replaces json.dumps cannot break the facts the executor writes.
_DUMPS = json.dumps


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


def canonical(value):
    """The one JSON text a value has: sorted keys, no spaces, no NaN or infinity."""
    return _DUMPS(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def refuse_constant(name):
    raise Refusal(f"input contains {name}, which is not JSON")


def is_scalar(value):
    """A JSON scalar the trace may carry: null, a boolean, a string, or an integer in the I-JSON safe range. Floats and
    containers are not scalars; a bool is never an integer here."""
    if value is None or isinstance(value, (bool, str)):
        return True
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


def validate_trace(doc):
    """The trace document, checked for shape and names. Raises Refusal. Target code is not run to check it."""
    keys = set(doc) if isinstance(doc, dict) else None
    if keys not in ({"format", "package", "steps"}, {"format", "package", "steps", "replace"}):
        raise Refusal("the trace must hold format, package and steps, and may hold replace")
    if doc["format"] != TRACE_FORMAT:
        raise Refusal(f"the trace format is not {TRACE_FORMAT}")
    package = doc["package"]
    if not isinstance(package, str) or not IDENTIFIER.match(package) or package.startswith("_"):
        raise Refusal("the package is not a public identifier")
    if "replace" in doc:
        validate_replace(doc["replace"], package)
    steps = doc["steps"]
    if not isinstance(steps, list) or not 1 <= len(steps) <= MAX_STEPS:
        raise Refusal(f"a trace has 1 to {MAX_STEPS} steps")
    for step in steps:
        if not isinstance(step, dict) or set(step) != {"call", "expect", "observations"}:
            raise Refusal("every step holds call, expect and observations")
        call = step["call"]
        if (
            not isinstance(call, dict)
            or set(call) != {"operation", "args"}
            or not isinstance(call["operation"], str)
            or not operation_name_ok(call["operation"], constructor_allowed=True)
            or not isinstance(call["args"], list)
            or not all(is_scalar(arg) for arg in call["args"])
        ):
            raise Refusal("a call holds an operation of public names and a list of scalar args")
        expect = step["expect"]
        if not isinstance(expect, dict) or len(expect) != 1:
            raise Refusal("an expectation is exactly one of returns or raises")
        if "returns" in expect:
            if not is_scalar(expect["returns"]):
                raise Refusal("an expected return value is a scalar")
        elif "raises" in expect:
            if not isinstance(expect["raises"], str) or not EXCEPTION_NAME.match(expect["raises"]):
                raise Refusal("an expected exception is a qualified class name")
        else:
            raise Refusal("an expectation is exactly one of returns or raises")
        observations = step["observations"]
        if not isinstance(observations, list):
            raise Refusal("observations is a list")
        for observation in observations:
            if (
                not isinstance(observation, dict)
                or set(observation) != {"name", "value"}
                or not isinstance(observation["name"], str)
                or "." not in observation["name"]
                or not operation_name_ok(observation["name"], constructor_allowed=False)
                or not is_scalar(observation["value"])
            ):
                raise Refusal("an observation names Class.attribute and holds a scalar")
    return doc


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
    try:
        return str(exc)[:MAX_TEXT]
    except Exception:
        return ""


def encode_value(value):
    """A returned value as the executor reports it: a scalar as itself, anything else as an object marker."""
    if is_scalar(value):
        return value
    return {"object": type(value).__qualname__[:MAX_TEXT]}


def returned(value):
    return {"status": "returned", "value": encode_value(value)}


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


def unattempted(reason):
    return {"status": "unattempted", "reason": reason[:MAX_TEXT]}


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


def outcome_of(kind, payload, classes):
    return returned(payload) if kind == "returned" else raised(payload, classes)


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


def invoke(operation, args, package, bound, classes):
    """Make one call. A class is constructed by `Class.__init__`, which binds the instance to that class object for the
    rest of the trace. `Class.method` calls a package-owned method on that instance. A function is called directly."""
    located = attempt(lambda: locate(operation.split("."), package))
    if located[0] == "raised":
        return raised(located[1], classes)
    found = located[1]
    if found is None:
        return unattempted(f"{operation} names nothing in the target package")
    obj, rest = found
    if inspect.isclass(obj):
        if rest == ["__init__"]:
            bound.pop(obj, None)
            if not constructor_owned(obj, package):
                raise Refused(f"{obj.__name__} is constructed by code outside the target package")
            kind, payload = attempt(lambda: obj(*args))
            if kind == "returned":
                bound[obj] = payload
                return {"status": "returned", "value": None}
            return raised(payload, classes)
        if len(rest) == 1 and PUBLIC_NAME.match(rest[0]):
            if obj not in bound:
                return unattempted(f"no {obj.__name__} has been constructed in this trace")
            instance = bound[obj]
            if inspect.getattr_static(instance, rest[0], _MISSING) is _MISSING:
                return unattempted(f"{obj.__name__} has no member {rest[0]}")
            kind, member = attempt(lambda: getattr(instance, rest[0]))
            if kind == "raised":
                return raised(member, classes)
            if not callable(member):
                return unattempted(f"{rest[0]} is not a method")
            function = member.__func__ if inspect.ismethod(member) else member
            if not (inspect.isfunction(function) and owned(function, package)):
                raise Refused(f"{rest[0]} is not a function of the target package")
            kind, payload = attempt(lambda: member(*args))
            return outcome_of(kind, payload, classes)
        return unattempted(f"{operation} names no method of a class")
    if inspect.isfunction(obj) and not rest:
        kind, payload = attempt(lambda: obj(*args))
        return outcome_of(kind, payload, classes)
    return unattempted(f"{operation} does not name a class or a function")


def read_attribute(name, package, bound):
    """One observation: the attribute named by `Class.attribute` on the instance bound to Class."""
    parts = name.split(".")
    located = attempt(lambda: locate(parts[:-1], package))
    if located[0] == "raised":
        return raised(located[1], {})
    found = located[1]
    if found is None or not inspect.isclass(found[0]) or found[1]:
        return unattempted(f"{name} does not name a class attribute")
    cls = found[0]
    if cls not in bound:
        return unattempted(f"no {cls.__name__} has been constructed in this trace")
    instance = bound[cls]
    if inspect.getattr_static(instance, parts[-1], _MISSING) is _MISSING:
        return unattempted(f"{name} names no attribute")
    kind, value = attempt(lambda: getattr(instance, parts[-1]))
    if kind == "raised" and isinstance(value, AttributeError):
        if isinstance(
            inspect.getattr_static(instance, parts[-1], None), types.MemberDescriptorType
        ):
            return unattempted(f"{name} is declared but not set")
    if kind == "returned" and callable(value):
        return unattempted(f"{name} is a method, not an attribute")
    return outcome_of(kind, value, {})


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


def expectation_classes(doc, package):
    """The classes the trace's `raises` names stand for, and the names that stand for none."""
    names = sorted(
        {step["expect"]["raises"] for step in doc["steps"] if "raises" in step["expect"]}
    )
    classes = {}
    unresolved = []
    for name in names:
        cls = resolve_exception(name, package)
        if cls is None:
            unresolved.append(name)
        else:
            classes[name] = cls
    return classes, unresolved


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


def run_steps(doc, snapshot, step_seconds, facts):
    """The executor's work: import the package, then make each step's calls. Fills `facts` as it goes. Each step records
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
    tracer = Tracer(package, roots)
    bound = {}
    for step in doc["steps"]:
        call = step["call"]
        tracer.names = set()
        sys.settrace(tracer)
        try:
            with step_alarm(step_seconds):
                call_outcome = invoke(call["operation"], call["args"], package, bound, classes)
                observations = [
                    read_attribute(item["name"], package, bound) for item in step["observations"]
                ]
        finally:
            sys.settrace(None)
        facts["steps"].append(
            {"call": call_outcome, "observations": observations, "reached": sorted(tracer.names)}
        )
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
        "steps": [],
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
        facts["reached"] = sorted({name for step in facts["steps"] for name in step["reached"]})
        write_facts(args.executor_fd, canonical(facts).encode("utf-8"))
    return 0


def verdict(outcome, expected):
    """One outcome against its expectation: matched, mismatched, or unattempted with a reason. A return is matched by
    canonical JSON, so 1 and true differ and no value is coerced. A raise is matched when the expected name is one of
    the classes the raise is an instance of (the class itself or a subclass; see the README)."""
    status = outcome["status"]
    if status == "unattempted":
        return "unattempted", outcome["reason"]
    if status == "raised":
        if "raises" in expected and expected["raises"] in outcome["matches"]:
            return "matched", None
        return "mismatched", None
    if "raises" in expected:
        return "mismatched", None
    value = outcome["value"]
    if not is_scalar(value):
        return "unattempted", "it returned a value that is not a scalar"
    return ("matched" if canonical(value) == canonical(expected["returns"]) else "mismatched"), None


def facts_problem(facts, doc):
    """Why the executor's facts cannot be judged, or None. Facts that are malformed, incomplete or aborted are an error
    of the run, never a verdict on the code."""
    steps = doc["steps"]
    if not isinstance(facts, dict):
        return "the executor's facts are not an object"
    if facts.get("abort"):
        return str(facts["abort"])
    if facts.get("import") != "ok":
        return f"the target package did not import: {facts.get('import')}"
    facts_steps = facts.get("steps")
    if (
        not facts.get("complete")
        or not isinstance(facts_steps, list)
        or len(facts_steps) != len(steps)
    ):
        return "the executor did not finish every step"
    unresolved = facts.get("unresolved")
    if not isinstance(unresolved, list) or not all(isinstance(name, str) for name in unresolved):
        return "the executor's expectations are malformed"
    for step, fact in zip(steps, facts_steps, strict=True):
        if not isinstance(fact, dict) or not isinstance(fact.get("observations"), list):
            return "a step's facts are malformed"
        if len(fact["observations"]) != len(step["observations"]):
            return "a step's observation facts do not match its observations"
        for outcome in [fact.get("call"), *fact["observations"]]:
            if not isinstance(outcome, dict) or outcome.get("status") not in (
                "returned",
                "raised",
                "unattempted",
            ):
                return "a step's facts are malformed"
            if outcome["status"] == "raised" and not isinstance(outcome.get("matches"), list):
                return "a step's facts are malformed"
    reached = facts.get("reached")
    if not isinstance(reached, list) or not all(
        isinstance(name, str) and SYMBOL.match(name) for name in reached
    ):
        return "the executor's reached symbols are malformed"
    for fact in facts_steps:
        entered = fact.get("reached")
        if not isinstance(entered, list) or not all(
            isinstance(name, str) and SYMBOL.match(name) for name in entered
        ):
            return "a step's reached symbols are malformed"
    return None


def judge(doc, facts):
    """(outcome, reason, step reports) for a trace and the executor's facts. Pure: it reads no target code.

    The run is `error` when any step, or any observation, could not be attempted or judged. Otherwise it is `failed`
    when any expectation mismatched, and `passed` when every one matched."""
    steps = doc["steps"]
    problem = facts_problem(facts, doc)
    if problem:
        return "error", problem, []
    unresolved = set(facts["unresolved"])
    reports = []
    gap = None
    for index, (step, fact) in enumerate(zip(steps, facts["steps"], strict=True)):
        expected = step["expect"]
        if "raises" in expected and expected["raises"] in unresolved:
            call = (
                "unattempted",
                f"{expected['raises']} names no exception class in the package or builtins",
            )
        else:
            call = verdict(fact["call"], expected)
        observed = []
        judged = [call]
        for item, read in zip(step["observations"], fact["observations"], strict=True):
            read_verdict = verdict(read, {"returns": item["value"]})
            observed.append({"name": item["name"], "status": read_verdict[0], "outcome": read})
            judged.append(read_verdict)
        if any(status == "unattempted" for status, _ in judged):
            status = "unattempted"
            if gap is None:
                reason = next(reason for status, reason in judged if status == "unattempted")
                gap = f"step {index} could not be judged: {reason}"
        elif any(status == "mismatched" for status, _ in judged):
            status = "mismatched"
        else:
            status = "matched"
        reports.append(
            {
                "index": index,
                "status": status,
                "call": fact["call"],
                "observations": observed,
                "reached": fact["reached"],
            }
        )
    if gap is not None:
        return "error", gap, reports
    if any(report["status"] == "mismatched" for report in reports):
        return "failed", None, reports
    return "passed", None, reports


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
    data = handle.read(MAX_FILE_BYTES + 1)
    if not data or len(data) > MAX_FILE_BYTES:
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

    def finish(outcome, reason, reached=(), steps=(), target=None):
        report = {
            **base,
            "outcome": outcome,
            "reason": reason,
            "reached": sorted(set(reached)),
            "steps": list(steps),
            "target": target,
        }
        if echo is not None:
            report["stub"] = echo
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
        outcome, reason, steps = judge(doc, facts_read)
        reached = facts_read.get("reached", []) if isinstance(facts_read, dict) else []
        if not isinstance(reached, list):
            reached = []
        return finish(
            outcome,
            reason,
            reached=[name for name in reached if isinstance(name, str)],
            steps=steps,
            target=target,
        )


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
