#!/usr/bin/env python3
"""Trace harness: runs one structured trace against a target package and reports what each step did.

Pinned and reviewed. The `hypertrial-adapters` crate embeds these exact bytes, records their SHA-256 with every result,
and refuses a report whose digest differs. Standard library only. Read `engine/crates/adapters/README.md` for the trace
semantics, the report format and the threat model.

Two roles in one file:

- The parent runs as `python3 -I -B harness.py <trace.json>` in the runner container. It reads a nonce from standard
  input, makes itself non-dumpable, starts the executor in a child process, judges the child's facts and prints the one
  report on standard output. The parent never imports the target, so nothing the target does (monkeypatching json,
  print or builtins, writing to a file descriptor) can change the verdict or the report.
- The executor (`--executor FACTS`) imports the target and makes the calls. It runs target code in its own process, so
  it reports facts only: what each call returned or raised. Anything the target does to its own process is a fact the
  target chose.

Options that the crate never passes exist for host logic tests only: `--no-isolation` (the parent does not make itself
non-dumpable), `--snapshot DIR` (default `/snapshot`), `--step-seconds N` and `--total-seconds N`. The crate refuses any
report whose isolation is not `non-dumpable`, so a run with `--no-isolation` can never be read as evidence.
"""

import argparse
import contextlib
import hashlib
import importlib
import inspect
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile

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


def validate_trace(doc):
    """The trace document, checked for shape and names. Raises Refusal. Target code is not run to check it."""
    if not isinstance(doc, dict) or set(doc) != {"format", "package", "steps"}:
        raise Refusal("the trace must hold exactly format, package and steps")
    if doc["format"] != TRACE_FORMAT:
        raise Refusal(f"the trace format is not {TRACE_FORMAT}")
    package = doc["package"]
    if not isinstance(package, str) or not IDENTIFIER.match(package) or package.startswith("_"):
        raise Refusal("the package is not a public identifier")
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
    """The class name a raise is matched by: bare for a builtin, module-qualified otherwise."""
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


def raised(exc):
    return {"status": "raised", "name": exception_name(exc), "message": message(exc)}


def unattempted(reason):
    return {"status": "unattempted", "reason": reason[:MAX_TEXT]}


def attempt(action):
    """Run one action. Returns ("returned", value) or ("raised", exception). An exception that is not an Exception, such
    as SystemExit or a step timeout, is not caught here: it ends the run."""
    try:
        return "returned", action()
    except Exception as exc:
        return "raised", exc


def outcome_of(kind, payload):
    return returned(payload) if kind == "returned" else raised(payload)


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


def owned(obj, package):
    """Whether a module, class or function is the target's own: its name or module is the package or under it."""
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
                child = importlib.import_module(dotted)
            except ModuleNotFoundError as exc:
                if exc.name == dotted:
                    return None
                raise
        if (inspect.ismodule(child) or inspect.isclass(child) or inspect.isroutine(child)) and not owned(child, package):
            raise Refused(f"{'.'.join(parts[: index + 1])} is outside the target package")
        obj = child
        index += 1
    return obj, parts[index:]


def invoke(operation, args, package, bound):
    """Make one call. A class is constructed by `Class.__init__`, which binds the instance under the class's name for
    the rest of the trace. `Class.method` calls a public method on that instance. A function is called directly."""
    located = attempt(lambda: locate(operation.split("."), package))
    if located[0] == "raised":
        return raised(located[1])
    found = located[1]
    if found is None:
        return unattempted(f"{operation} names nothing in the target package")
    obj, rest = found
    if inspect.isclass(obj):
        if rest == ["__init__"]:
            bound.pop(obj.__name__, None)
            kind, payload = attempt(lambda: obj(*args))
            if kind == "returned":
                bound[obj.__name__] = payload
                return {"status": "returned", "value": None}
            return raised(payload)
        if len(rest) == 1 and PUBLIC_NAME.match(rest[0]):
            if obj.__name__ not in bound:
                return unattempted(f"no {obj.__name__} has been constructed in this trace")
            instance = bound[obj.__name__]
            kind, member = attempt(lambda: getattr(instance, rest[0]))
            if kind == "raised":
                return raised(member)
            if not callable(member):
                return unattempted(f"{rest[0]} is not a method")
            kind, payload = attempt(lambda: member(*args))
            return outcome_of(kind, payload)
        return unattempted(f"{operation} names no method of a class")
    if inspect.isfunction(obj) and not rest:
        kind, payload = attempt(lambda: obj(*args))
        return outcome_of(kind, payload)
    return unattempted(f"{operation} does not name a class or a function")


def read_attribute(name, package, bound):
    """One observation: the attribute named by `Class.attribute` on the instance bound to Class."""
    parts = name.split(".")
    located = attempt(lambda: locate(parts[:-1], package))
    if located[0] == "raised":
        return raised(located[1])
    found = located[1]
    if found is None or not inspect.isclass(found[0]) or found[1]:
        return unattempted(f"{name} does not name a class attribute")
    obj = found[0]
    if obj.__name__ not in bound:
        return unattempted(f"no {obj.__name__} has been constructed in this trace")
    instance = bound[obj.__name__]
    kind, value = attempt(lambda: getattr(instance, parts[-1]))
    if kind == "returned" and callable(value):
        return unattempted(f"{name} is a method, not an attribute")
    return outcome_of(kind, value)


def target_roots(snapshot):
    """The directories a target package may be imported from: its src directory, then the snapshot root."""
    return [root for root in (os.path.join(snapshot, "src"), snapshot) if os.path.isdir(root)]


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
    """The executor's work: import the package, then make each step's calls. Fills `facts` as it goes."""
    package = doc["package"]
    roots = target_roots(snapshot)
    for root in roots:
        if root not in sys.path:
            sys.path.append(root)
    with step_alarm(step_seconds):
        try:
            importlib.import_module(package)
            facts["import"] = "ok"
        except Exception as exc:
            facts["import"] = f"failed: {exception_name(exc)}: {message(exc)}"
            return
    bound = {}
    for step in doc["steps"]:
        call = step["call"]
        with step_alarm(step_seconds):
            call_outcome = invoke(call["operation"], call["args"], package, bound)
            observations = [read_attribute(item["name"], package, bound) for item in step["observations"]]
        facts["steps"].append({"call": call_outcome, "observations": observations})
    facts["complete"] = True


def executor(args):
    """Writes the executor's facts to args.executor. Every path ends in the facts file, so the parent can tell an
    aborted run from a finished one."""
    facts = {"complete": False, "abort": None, "import": "not attempted", "steps": [], "reached": []}
    tracer = None
    try:
        doc = validate_trace(read_json_file(args.trace))
        tracer = Tracer(doc["package"], target_roots(args.snapshot))
        sys.settrace(tracer)
        run_steps(doc, args.snapshot, args.step_seconds, facts)
    except Refused as exc:
        facts["abort"] = f"refused: {exc.args[0] if exc.args else 'a name is outside the target'}"
    except Refusal as exc:
        facts["abort"] = f"refused: {exc}"
    except BaseException as exc:
        facts["abort"] = f"the run ended early: {type(exc).__name__}"
    finally:
        sys.settrace(None)
        if tracer is not None:
            facts["reached"] = sorted(tracer.names)
        with open(args.executor, "x", encoding="utf-8") as handle:
            handle.write(canonical(facts))
    return 0


def verdict(outcome, expected):
    """One outcome against its expectation: matched, mismatched, unattempted or not_comparable. `expected` is
    {"returns": value} or {"raises": name}; a raise is matched by its qualified class name, a return by canonical JSON,
    so 1 and true differ and no value is coerced."""
    status = outcome["status"]
    if status == "unattempted":
        return "unattempted"
    if status == "raised":
        if "raises" in expected and outcome["name"] == expected["raises"]:
            return "matched"
        return "mismatched"
    if "raises" in expected:
        return "mismatched"
    value = outcome["value"]
    if not is_scalar(value):
        return "not_comparable"
    return "matched" if canonical(value) == canonical(expected["returns"]) else "mismatched"


def facts_problem(facts, step_count):
    """Why the executor's facts cannot be judged, or None. Facts that are malformed, incomplete or aborted are an error
    of the run, never a verdict on the code."""
    if not isinstance(facts, dict):
        return "the executor's facts are not an object"
    if facts.get("abort"):
        return str(facts["abort"])
    if facts.get("import") != "ok":
        return f"the target package did not import: {facts.get('import')}"
    steps = facts.get("steps")
    if not facts.get("complete") or not isinstance(steps, list) or len(steps) != step_count:
        return "the executor did not finish every step"
    for step in steps:
        if not isinstance(step, dict) or not isinstance(step.get("observations"), list):
            return "a step's facts are malformed"
        for outcome in [step.get("call"), *step["observations"]]:
            if not isinstance(outcome, dict) or outcome.get("status") not in ("returned", "raised", "unattempted"):
                return "a step's facts are malformed"
    reached = facts.get("reached")
    if not isinstance(reached, list) or not all(isinstance(name, str) and SYMBOL.match(name) for name in reached):
        return "the executor's reached symbols are malformed"
    return None


def first_gap(outcomes):
    """Why the first outcome that could not be judged could not be: its reason, or that its value is not a scalar."""
    for outcome in outcomes:
        if outcome["status"] == "unattempted":
            return outcome["reason"]
        if outcome["status"] == "returned" and not is_scalar(outcome["value"]):
            return "it returned a value that is not a scalar"
    return "a step could not be attempted"


def judge(doc, facts):
    """(outcome, reason, step reports) for a trace and the executor's facts. Pure: it reads no target code."""
    steps = doc["steps"]
    problem = facts_problem(facts, len(steps))
    if problem:
        return "error", problem, []
    reports = []
    gap = None
    for index, (step, fact) in enumerate(zip(steps, facts["steps"])):
        call_verdict = verdict(fact["call"], step["expect"])
        observed = []
        for item, read in zip(step["observations"], fact["observations"]):
            read_verdict = verdict(read, {"returns": item["value"]})
            observed.append({"name": item["name"], "status": read_verdict, "outcome": read})
        verdicts = [call_verdict, *(entry["status"] for entry in observed)]
        outcomes = [fact["call"], *(entry["outcome"] for entry in observed)]
        if "mismatched" in verdicts:
            status = "mismatched"
        elif any(item in ("unattempted", "not_comparable") for item in verdicts):
            status = "unattempted"
            if gap is None:
                gap = f"step {index} could not be judged: {first_gap(outcomes)}"
        else:
            status = "matched"
        reports.append({"index": index, "status": status, "call": fact["call"], "observations": observed})
    if any(report["status"] == "mismatched" for report in reports):
        return "failed", None, reports
    if gap is not None:
        return "error", gap, reports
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


def read_facts(path):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        status = os.fstat(fd)
        if not stat.S_ISREG(status.st_mode):
            return None
        data = os.read(fd, MAX_FILE_BYTES + 1)
    finally:
        os.close(fd)
    if len(data) > MAX_FILE_BYTES:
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


def run_executor(args, trace_path, facts_dir):
    """Runs the executor in its own session, with its output on pipes the parent reads. Returns (exit code, stdout,
    stderr, timed out)."""
    facts_path = os.path.join(facts_dir, "facts.json")
    command = [
        sys.executable,
        "-I",
        "-B",
        os.path.abspath(__file__),
        "--executor",
        facts_path,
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
        cwd=facts_dir,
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
    return proc.returncode, out, err, timed_out, facts_path


def emit(report):
    sys.stdout.write(canonical(report) + "\n")
    sys.stdout.flush()


def parent(args):
    nonce = read_nonce()
    if nonce is None:
        return 2  # without a nonce there is no report the crate would accept
    isolation = "none" if args.no_isolation else "non-dumpable" if make_non_dumpable() else "unavailable"
    base = {
        "report": REPORT_KIND,
        "version": REPORT_VERSION,
        "nonce": nonce,
        "harness_sha256": own_sha256(),
        "isolation": isolation,
        "interpreter": sys.version.split()[0],
    }

    def finish(outcome, reason, reached=(), steps=(), target=None):
        emit({**base, "outcome": outcome, "reason": reason, "reached": sorted(set(reached)), "steps": list(steps),
              "target": target})
        return 0

    if isolation == "unavailable":
        return finish("error", "the harness could not make itself non-dumpable, so it refuses to run the target")
    try:
        doc = validate_trace(read_json_file(args.trace))
    except Refusal as exc:
        return finish("error", f"the trace is refused: {exc}")
    except (OSError, ValueError, RecursionError) as exc:
        return finish("error", f"the trace cannot be read: {exc}")
    facts_dir = tempfile.mkdtemp(prefix="facts-")
    try:
        code, out, err, timed_out, facts_path = run_executor(args, args.trace, facts_dir)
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
            return finish("error", f"the target did not finish within {args.total_seconds} seconds", target=target)
        facts = read_facts(facts_path)
        if facts is None:
            return finish("error", f"the executor left no facts (exit status {code})", target=target)
        outcome, reason, steps = judge(doc, facts)
        reached = facts.get("reached", []) if isinstance(facts, dict) else []
        if not isinstance(reached, list):
            reached = []
        return finish(outcome, reason, reached=[name for name in reached if isinstance(name, str)], steps=steps,
                      target=target)
    finally:
        shutil.rmtree(facts_dir, ignore_errors=True)


def main(argv):
    parser = argparse.ArgumentParser(prog="harness.py", add_help=False)
    parser.add_argument("trace")
    parser.add_argument("--executor", metavar="FACTS")
    parser.add_argument("--snapshot", default=DEFAULT_SNAPSHOT)
    parser.add_argument("--step-seconds", type=int, default=DEFAULT_STEP_SECONDS)
    parser.add_argument("--total-seconds", type=int, default=DEFAULT_TOTAL_SECONDS)
    parser.add_argument("--no-isolation", action="store_true")
    try:
        args = parser.parse_args(argv[1:])
    except SystemExit:
        return 2
    args.trace = os.path.abspath(args.trace)
    if args.executor is not None:
        args.executor = os.path.abspath(args.executor)
        return executor(args)
    return parent(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
