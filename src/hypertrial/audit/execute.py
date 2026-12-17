"""Trusted runner and checker facade for the IVL: pins the image, runs traces, z3 and Lean checks, and maps their results.

Agents never write executed code. A trace is interpreted by trace_harness.py inside a network-less container against the
pinned commit. z3 and Lean run in Hypertrial-owned containers, never on the host. A failed check is a result, not an
exception; only programmer error raises. A cancelled operation raises proof_checker.Cancelled, as the Lean checker does.
"""

import contextlib
import contextvars
import hashlib
import json
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from .. import colima, identity, image, package_digest, proof_checker
from ..image_templates import Z3, Z3_ARCHIVE_SHA256, Z3_TAG, Z3_VERSION
from ..runner import docker, inspect_image, local_context
from ..runtime import redact
from ..worker_docker import DockerWorker
from . import trace_harness
from .records import (
    Check,
    CheckKind,
    Construct,
    Controls,
    Loop,
    NativeOutcome,
    Observation,
    Observed,
    ProofBody,
    Raises,
    Returns,
    RunOutcome,
    ToolIdentity,
    TraceBody,
)

HARNESS = Path(__file__).with_name("trace_harness.py")
# The venv that the Python template links at /work/.venv in every staged tree.
TARGET_PYTHON = "/work/.venv/bin/python"
TRACE_LIMITS = {"cpus": 2, "memory_mib": 3072, "pids": 128, "work_mib": 384, "tmp_mib": 128}
MAX_TRACE_ARGUMENT = 96 * 1024  # the trace travels as one argv string
# shortcut: one fixed limit for every target, make it an audit setting when a real suite needs longer
NATIVE_SECONDS = 300
NATIVE_OUTPUT = 4000  # characters of a native run's output a record keeps: the end, where a test run reports its result
# The target is importable as the trace harness makes it; the image's uv run uses its linked environment as built, with no sync.
NATIVE_ENV = {
    "PYTHONPATH": ":".join(trace_harness.TARGET_PATHS),
    "UV_NO_SYNC": "1",
    "UV_OFFLINE": "1",
}
MAX_SCRIPT = 64 * 1024
Z3_OPTIONS = frozenset({":random-seed", ":smt.random-seed", ":timeout"})
_OUTCOMES = {
    "passed": RunOutcome.PASSED,
    "failed": RunOutcome.FAILED,
    "stopped": RunOutcome.STOPPED,
    "error": RunOutcome.ERROR,
}
_BEHAVIORAL = "behavioral: covers only the steps of this trace"
_SAME_PROCESS = (
    "the audited code runs in the same process as the harness; a target that deliberately forges "
    "its results is out of scope for v1"
)
TRACE_LIMITS_TEXT = [_BEHAVIORAL, _SAME_PROCESS]


def prepare_image(repo: Path, revision: str) -> str:
    """The image ID for the pinned commit: its committed .hypertrial/Dockerfile, or the Python template when it has none."""
    return image.build(repo, image.resolve_revision(repo, revision))["imageId"]


def _tool(source: bytes, image: str, interpreter: str | None) -> ToolIdentity:
    """The identity of a trace run: the package, the harness bytes that run in the sandbox, the image and the target's
    interpreter version."""
    return ToolIdentity(
        package_version=identity()["version"],
        package_digest=package_digest(),
        harness_sha256=hashlib.sha256(source).hexdigest(),
        image_id=image,
        interpreter=interpreter,
    )


def _checker_tool(checker: dict) -> ToolIdentity:
    """The identity of a proof run: the package, and the checker that decided it."""
    return ToolIdentity(
        package_version=identity()["version"], package_digest=package_digest(), checker=checker
    )


def _expected(outcome: Returns | Raises) -> dict:
    if isinstance(outcome, Returns):
        return {"kind": "returns", "value": outcome.value}
    return {"kind": "raises", "exception": outcome.exception}


def _comparable(outcome: Returns | Raises) -> dict:
    """A record's outcome as the harness's matcher reads it: the digest of a returned value, computed here."""
    if isinstance(outcome, Returns):
        return {"returned": outcome.value, "sha256": trace_harness.digest(outcome.value)}
    return {"raised": outcome.exception}


def _observed(value: object) -> tuple[Returns | Raises, dict]:
    """An observed outcome from the harness document, and the comparable form the matcher reads; ValueError unless it
    has exactly one known shape. A returned value carries the digest of its full canonical JSON, or null when JSON
    cannot carry it."""
    if not isinstance(value, dict):
        raise ValueError("observed outcome is not an object")
    if set(value) == {"returned", "sha256"} and (
        value["sha256"] is None or isinstance(value["sha256"], str)
    ):
        return Returns(value=value["returned"]), {
            "returned": value["returned"],
            "sha256": value["sha256"],
        }
    if set(value) == {"raised", "message"} and isinstance(value["message"], str):
        return Raises(exception=value["raised"]), {"raised": value["raised"]}
    raise ValueError("observed outcome is neither returned nor raised")


def _loop_expected(loop: Loop, item: dict) -> tuple[Returns | Raises, dict]:
    """The outcome a loop's observation was held to: its inner step's expectation, with $i counted for its iteration, and
    where in the loop it was. ValueError when the harness names no iteration or step of the loop."""
    iteration, inner = item["iteration"], item["inner"]
    step = next((call for call in loop.steps if call.id == inner), None)
    if type(iteration) is not int or not 0 <= iteration < loop.times or step is None:
        raise ValueError(f"loop {loop.id} reports no iteration or step of its own")
    outcome = step.expect.outcome
    if isinstance(outcome, Returns):
        outcome = Returns(value=trace_harness.counted(outcome.value, iteration))
    return outcome, {"iteration": iteration, "inner": inner}


def _no_constant(name: str):
    raise ValueError(f"output contains {name}, which is not JSON")


def _list(value, what: str) -> list:
    if not isinstance(value, list):
        raise ValueError(f"{what} must be a list")
    return value


def parse_output(text: str, body: TraceBody) -> dict:
    """The RunRecord fields in a harness document, checked strictly against the trace. ValueError on any malformed,
    oversized or inconsistent document. Matches are recomputed here, so the sandbox cannot report one the trusted side
    does not see."""
    if len(text.encode("utf-8")) > trace_harness.MAX_OUTPUT:
        raise ValueError("output exceeds the size limit")
    try:
        doc = json.loads(text, parse_constant=_no_constant)
    except (ValueError, RecursionError) as exc:
        raise ValueError("output is not JSON") from exc
    if not isinstance(doc, dict) or not isinstance(doc.get("outcome"), str):
        raise ValueError("output has no outcome")
    if doc["outcome"] not in _OUTCOMES:
        raise ValueError("output has an unknown outcome")
    outcome = doc["outcome"]
    fields = {"observations", "unattempted", "outcome", "interpreter"} | (
        {"reason"} if outcome == "error" else set()
    )
    if set(doc) != fields:
        raise ValueError("output has unexpected fields")
    if not isinstance(doc["interpreter"], str):
        raise ValueError("output has no interpreter version")
    steps = {step.id: step for step in body.steps}
    observations: list[Observed] = []
    matched_all = True
    for item in _list(doc["observations"], "observations"):
        base = {"step", "observation", "observed", "matched"}
        named = item.get("step") if isinstance(item, dict) else None
        step = steps.get(named) if isinstance(named, str) else None
        if not isinstance(item, dict) or set(item) != base | (
            {"iteration", "inner"} if isinstance(step, Loop) else set()
        ):
            raise ValueError("an observation has unexpected fields")
        if step is None or any(o.step == item["step"] for o in observations):
            raise ValueError("an observation names no step of the trace, or names one twice")
        if item["observation"] != step.expect.observation or not isinstance(item["matched"], bool):
            raise ValueError(f"observation for step {step.id} disagrees with its expectation")
        expected, where = (
            _loop_expected(step, item) if isinstance(step, Loop) else (step.expect.outcome, {})
        )
        observed, comparable = _observed(item["observed"])
        if (
            isinstance(observed, Returns)
            and comparable["sha256"] is None
            and not isinstance(step, Construct)
            and isinstance(expected, Returns)
        ):
            raise ValueError(
                f"step {step.id} returned a value with no digest, which is not comparable"
            )
        # The trusted comparator decides the match; the harness's own flag must agree with it.
        matched = trace_harness.matches(_expected(expected), comparable)
        if item["matched"] != matched:
            raise ValueError(f"step {step.id} reports a match the trusted comparator does not")
        if (
            isinstance(step, Loop)
            and matched
            and where
            != {
                "iteration": step.times - 1,
                "inner": step.steps[-1].id,
            }
        ):
            raise ValueError(f"loop {step.id} reports a match before its last call")
        matched_all = matched_all and matched
        observations.append(
            Observed(
                step=step.id,
                observation=step.expect.observation,
                expected=expected,
                observed=observed,
                sha256=comparable.get("sha256"),
                matched=matched,
                **where,
            )
        )
    unattempted: list[str] = []
    limits: list[str] = []
    attempted = {observed.step for observed in observations}
    for item in _list(doc["unattempted"], "unattempted"):
        if not isinstance(item, dict) or set(item) != {"step", "reason"}:
            raise ValueError("an unattempted entry has unexpected fields")
        if not isinstance(item["step"], str) or item["step"] not in steps:
            raise ValueError("an unattempted entry names no step of the trace")
        if item["step"] in attempted | set(unattempted):
            raise ValueError("an unattempted entry names no pending step of the trace")
        if not isinstance(item["reason"], str) or not item["reason"]:
            raise ValueError("an unattempted entry has no reason")
        unattempted.append(item["step"])
        limits.append(f"step {item['step']} unattempted: {item['reason']}"[:512])
    if outcome == "error":
        if not isinstance(doc["reason"], str):
            raise ValueError("an error reason must be text")
        # A step that was never observed is unattempted, whatever the document listed.
        done = attempted | set(unattempted)
        unattempted.extend(step.id for step in body.steps if step.id not in done)
        limits.insert(0, f"harness error: {doc['reason']}"[:512])
    else:
        if attempted | set(unattempted) != set(steps):
            raise ValueError("the output does not account for every step")
        expected = "failed" if not matched_all else "stopped" if unattempted else "passed"
        if outcome != expected:
            raise ValueError(f"outcome {outcome} disagrees with the observations ({expected})")
    return {
        "observations": observations,
        "unattempted": unattempted,
        "outcome": _OUTCOMES[outcome],
        "limits": [*limits, *TRACE_LIMITS_TEXT],
        "interpreter": doc["interpreter"],
    }


def _errored(body: TraceBody, reason: str) -> dict:
    """RunRecord fields for a run that produced no usable observations: every step is unattempted."""
    return {
        "observations": [],
        "unattempted": [step.id for step in body.steps],
        "outcome": RunOutcome.ERROR,
        "limits": [reason[:512], *TRACE_LIMITS_TEXT],
    }


def _payload(body: TraceBody) -> str:
    # The top-level package of the entry point is the only one the trace may import from.
    allow = body.entry_point.partition(".")[0]
    steps = [step.model_dump(mode="json") for step in body.steps]
    return json.dumps({"allow": [allow], "steps": steps}, sort_keys=True, separators=(",", ":"))


def _cancel_when_operation_cancels(worker: DockerWorker, context, stop: threading.Event) -> None:
    # The checkpoint of the operation that started this run, read from its context in the watcher thread.
    while not stop.wait(0.5):
        try:
            context.run(proof_checker.checkpoint)
        except proof_checker.Cancelled:
            with contextlib.suppress(RuntimeError):  # the run reports its own incomplete result
                worker.cancel_all()
            return


def _run_worker(
    worker: DockerWorker, repo: Path, revision: str, argv: list[str], timeout: int, **options
) -> dict:
    stop = threading.Event()
    watcher = threading.Thread(
        target=_cancel_when_operation_cancels,
        args=(worker, contextvars.copy_context(), stop),
        daemon=True,
    )
    watcher.start()
    try:
        return worker.run(repo, revision, argv, timeout_seconds=timeout, **options)
    finally:
        stop.set()
        watcher.join()


def run_trace(repo: Path, revision: str, image: str, check: Check, *, timeout: int) -> dict:
    """Run a trace check in the image against the pinned commit; return the RunRecord fields (not check or depends).

    The harness runs with the target's own Python in the staged tree. A runner, harness or output failure is an error
    outcome with every step unattempted. Otherwise the outcome is passed, failed or stopped from the observations.
    """
    body = check.body
    if check.kind is not CheckKind.TRACE or not isinstance(body, TraceBody):
        raise ValueError("run_trace needs a trace check")
    proof_checker.checkpoint()
    source = HARNESS.read_bytes()
    base = {"revision": revision, "image": image, "entry_point": body.entry_point}
    payload = _payload(body)
    if len(payload) > MAX_TRACE_ARGUMENT:
        errored = _errored(body, "trace input exceeds the argument limit")
        return {**base, **errored, "tool": _tool(source, image, None)}
    worker = DockerWorker(
        {"runner": "docker", "context": colima.CONTEXT, "image_id": image, "limits": TRACE_LIMITS}
    )
    argv = [TARGET_PYTHON, "-P", "-c", source.decode("utf-8"), payload]
    result = _run_worker(worker, repo, revision, argv, timeout)
    proof_checker.checkpoint()  # a cancel that arrived during the run discards its result
    if result["status"] != "succeeded":
        reason = result.get("reason") or f"harness exited with code {result.get('returncode')}"
        errored = _errored(body, f"harness run did not complete: {reason}"[:512])
        return {**base, **errored, "tool": _tool(source, image, None)}
    try:
        fields = parse_output(result["stdout"], body)
    except ValueError as exc:
        errored = _errored(body, f"harness output rejected: {exc}")
        return {**base, **errored, "tool": _tool(source, image, None)}
    interpreter = fields.pop("interpreter")
    return {**base, **fields, "tool": _tool(source, image, interpreter)}


def _native_output(stdout: str, stderr: str) -> str:
    """The redacted output a native record keeps, within NATIVE_OUTPUT: the end of each stream when both have text, so
    the test summary on stdout is not pushed out by stderr, else the end of the one that has text."""
    out, err = redact(stdout), redact(stderr)
    if out and err:
        half = (NATIVE_OUTPUT - 1) // 2  # one character is the newline between the two
        return f"{out[-half:]}\n{err[-half:]}"
    return (out or err)[-NATIVE_OUTPUT:]


def run_native(repo: Path, revision: str, image: str, command: list[str], *, timeout: int) -> dict:
    """Run the target's own test command, an argv, in the image against the pinned commit; return the NativeRun fields
    that describe the run (not command or depends). A command that finishes is passed or failed by its exit code; one
    that cannot run to completion is an error with its reason."""
    proof_checker.checkpoint()
    worker = DockerWorker(
        {"runner": "docker", "context": colima.CONTEXT, "image_id": image, "limits": TRACE_LIMITS}
    )
    result = _run_worker(worker, repo, revision, command, timeout, tail=True, env=NATIVE_ENV)
    proof_checker.checkpoint()  # a cancel that arrived during the run discards its result
    if result["status"] in ("succeeded", "failed"):
        code = result["returncode"]
        outcome = NativeOutcome.PASSED if code == 0 else NativeOutcome.FAILED
        return {
            "revision": revision,
            "image": image,
            "outcome": outcome,
            "returncode": code,
            "output": _native_output(result["stdout"], result["stderr"]),
        }
    reason = result.get("reason") or "the command did not complete"
    return {
        "revision": revision,
        "image": image,
        "outcome": NativeOutcome.ERROR,
        "returncode": None,
        "output": redact(reason)[:NATIVE_OUTPUT],
    }


def controls_ok(body: TraceBody, controls: Controls, refs: list[str]) -> tuple[bool, list[str]]:
    """Whether the controls qualify a trace check for the obligation refs it names, with the reasons not.

    Every control sequence must first be complete for the trace. Then the comparator must accept every known-good sequence,
    reject every known-bad one, and for each ref some known-bad sequence must first differ at a step tagged with it, so that
    changing one obligation's outcome is detected on its own. Pure and container-free. Both kinds of sequence must be
    declared, so a comparator that accepts everything fails.
    """
    reasons: list[str] = []
    if not controls.known_good:
        reasons.append("no known-good sequence is declared")
    if not controls.known_bad:
        reasons.append("no known-bad sequence is declared")
    for index, sequence in enumerate(controls.known_good):
        problem = _incomplete(body, sequence)
        if problem is not None:
            reasons.append(f"known-good control sequence {index} is incomplete: {problem}")
            continue
        rejected = _mismatched(body, sequence)
        if rejected:
            reasons.append(
                f"known-good sequence {index} is rejected: step {rejected[0]} does not meet its expectation"
            )
    first_differing: list[
        str
    ] = []  # the first step each complete known-bad sequence mismatches, in trace order
    for index, sequence in enumerate(controls.known_bad):
        problem = _incomplete(body, sequence)
        if problem is not None:
            reasons.append(f"known-bad control sequence {index} is incomplete: {problem}")
            continue
        mismatched = _mismatched(body, sequence)
        if not mismatched:
            reasons.append(f"known-bad sequence {index} is accepted")
        first_differing.extend(mismatched[:1])
    for ref in refs:
        tagged = {step.id for step in body.steps if ref in step.expect.obligations}
        if not any(step in tagged for step in first_differing):
            reasons.append(
                f"no known-bad sequence first differs at an observation of obligation {ref}"
            )
    return not reasons, reasons


def _incomplete(body: TraceBody, sequence: list[Observation]) -> str | None:
    """Why a control sequence is not one observation per trace step, in the trace's order with its observation IDs, or
    None when it is. Outcomes are well-formed by the Observation record."""
    if len(sequence) != len(body.steps):
        return f"it has {len(sequence)} observations for {len(body.steps)} steps"
    for position, (step, observation) in enumerate(zip(body.steps, sequence, strict=True)):
        if observation.step != step.id:
            return f"observation {position} is for step {observation.step}, where step {step.id} belongs"
        if observation.observation != step.expect.observation:
            return f"step {step.id} names observation {observation.observation}, not {step.expect.observation}"
    return None


def _mismatched(body: TraceBody, sequence: list[Observation]) -> list[str]:
    """The IDs, in trace order, of the steps whose observation in a complete sequence the comparator does not match."""
    return [
        step.id
        for step, observation in zip(body.steps, sequence, strict=True)
        if not trace_harness.matches(
            _expected(step.expect.outcome), _comparable(observation.outcome)
        )
    ]


_Z3_NO_SOLVER = "The Z3 image is not built. Build it in Settings."


def trace_image_built(image_id: str) -> bool:
    """Whether a trace's recorded target image is still built in the runner: one lookup, never a build."""
    code, _, _ = docker(
        local_context(), "image", "inspect", "--format", "{{.Id}}", image_id, timeout=20
    )
    return code == 0


def z3_image() -> str:
    """The Hypertrial z3 image ID, once its tag resolves and its label names the packaged Dockerfile."""
    context = local_context()
    try:
        image_id = inspect_image(context, Z3_TAG)["image_id"]
        code, labels, _ = docker(
            context, "image", "inspect", "--format", "{{json .Config.Labels}}", image_id, timeout=20
        )
        if (
            not code
            and (json.loads(labels) or {}).get(image.DOCKERFILE_LABEL)
            == hashlib.sha256(Z3.encode()).hexdigest()
        ):
            return image_id
    except ValueError:
        pass
    raise colima.RunnerError(_Z3_NO_SOLVER, "build_z3_image")


def _tokens(script: str) -> list[tuple[str, int, int]]:
    """SMT-LIB tokens with their character spans: parentheses, symbols, |quoted| symbols and "strings"; comments are
    dropped. ValueError if unterminated."""
    tokens: list[tuple[str, int, int]] = []
    i = 0
    while i < len(script):
        char = script[i]
        if char.isspace():
            i += 1
        elif char == ";":
            end = script.find("\n", i)
            i = len(script) if end < 0 else end
        elif char in "()":
            tokens.append((char, i, i + 1))
            i += 1
        elif char == '"':
            j = i + 1
            while True:
                if j >= len(script):
                    raise ValueError("unterminated string literal")
                if script[j] == '"':
                    if script[j + 1 : j + 2] != '"':
                        break
                    j += 1  # an escaped quote
                j += 1
            tokens.append((script[i : j + 1], i, j + 1))
            i = j + 1
        elif char == "|":
            end = script.find("|", i + 1)
            if end < 0:
                raise ValueError("unterminated quoted symbol")
            tokens.append((script[i : end + 1], i, end + 1))
            i = end + 1
        else:
            j = i
            while j < len(script) and not (script[j].isspace() or script[j] in '();"|'):
                j += 1
            tokens.append((script[i:j], i, j))
            i = j
    return tokens


@dataclass(frozen=True)
class _Term:
    """An SMT-LIB term: an atom (text) or a parenthesised list (items), with its character span in the script."""

    text: str  # the atom's text; empty for a list
    items: tuple["_Term", ...] | None  # None for an atom
    begin: int
    end: int


def _read(tokens: list[tuple[str, int, int]], index: int) -> tuple[_Term, int]:
    text, begin, end = tokens[index]
    if text == ")":
        raise ValueError("unbalanced parentheses")
    if text != "(":
        return _Term(text, None, begin, end), index + 1
    items: list[_Term] = []
    index += 1
    while True:
        if index == len(tokens):
            raise ValueError("unbalanced parentheses")
        if tokens[index][0] == ")":
            return _Term("", tuple(items), begin, tokens[index][2]), index + 1
        item, index = _read(tokens, index)
        items.append(item)


def _commands(script: str) -> list[_Term]:
    """The top-level commands of a script, each a parenthesised term. ValueError on unbalanced or atomic input."""
    tokens = _tokens(script)
    commands: list[_Term] = []
    index = 0
    while index < len(tokens):
        command, index = _read(tokens, index)
        if command.items is None:
            raise ValueError("a script holds only parenthesised commands")
        commands.append(command)
    return commands


def _atoms(term: _Term) -> list[str]:
    """The symbols and literals of a term, in order, without parentheses."""
    if term.items is None:
        return [term.text]
    return [atom for item in term.items for atom in _atoms(item)]


def _symbol(term: _Term) -> str | None:
    return term.text if term.items is None else None


def _command(command: _Term) -> tuple[str, tuple[_Term, ...]]:
    """The head symbol of a command and its arguments; ValueError unless the head is a plain symbol."""
    items = command.items or ()
    if not items or items[0].items is not None or items[0].text[:1] in ('"', "|"):
        raise ValueError("every command starts with a plain symbol")
    return items[0].text, items[1:]


def _negated(command: _Term) -> _Term | None:
    """The term P of (assert (! (not P) :named negated_property)), or None when the command is not exactly that."""
    items = command.items or ()
    if len(items) != 2 or _symbol(items[0]) != "assert" or items[1].items is None:
        return None
    named = items[1].items
    if (
        len(named) != 4
        or _symbol(named[0]) != "!"
        or _symbol(named[2]) != ":named"
        or _symbol(named[3]) != "negated_property"
        or named[1].items is None
    ):
        return None
    negated = named[1].items
    if len(negated) != 2 or _symbol(negated[0]) != "not":
        return None
    return negated[1]


def _constants_reached(words: list[str], preamble: list[_Term]) -> set[str]:
    """The declared constants and functions a property reaches, directly or through define-fun bodies."""
    declared: set[str] = set()
    definitions: dict[str, list[str]] = {}
    for command in preamble:
        head, args = _command(command)
        if not args or args[0].items is not None:
            continue
        if head in ("declare-const", "declare-fun"):
            declared.add(args[0].text)
        elif head == "define-fun":
            definitions[args[0].text] = [word for arg in args[1:] for word in _atoms(arg)]
    reached: set[str] = set()
    seen: set[str] = set()
    pending = list(words)
    while pending:
        word = pending.pop()
        if word in seen:
            continue
        seen.add(word)
        if word in declared:
            reached.add(word)
        pending.extend(definitions.get(word, []))
    return reached


def check_script(script: str) -> tuple[str, str, str]:
    """Refuse an SMT-LIB script unless every top-level command is on the allow-list, it has exactly one check-sat, and
    it asserts its negated property exactly once as (assert (! (not P) :named negated_property)), at the top of the
    assertion stack and before that check-sat.

    The allow-list is declare-*, define-*, assert, push, pop, set-logic, check-sat and set-option with a few options.
    File output, include, echo and model or proof requests are refused. Returns the premises (the script without the
    negated property), P as text, and the preamble (declarations, definitions, logic and options) that a check of P alone
    runs with. ValueError with the reason.
    """
    if len(script.encode("utf-8")) > MAX_SCRIPT:
        raise ValueError("script exceeds the size limit")
    try:
        commands = _commands(script)
    except RecursionError as exc:
        raise ValueError("the script nests too deeply") from exc
    checks: list[int] = []
    negations: list[tuple[int, int, _Term]] = []  # position, assertion-stack depth, command
    preamble: list[_Term] = []
    depth = 0
    for position, command in enumerate(commands):
        head, args = _command(command)
        plain = all(arg.items is None for arg in args)
        if head == "check-sat" and not args:
            checks.append(position)
        elif head == "set-option" and len(args) == 2 and plain and args[0].text in Z3_OPTIONS:
            preamble.append(command)
        elif head == "set-logic" and len(args) == 1 and plain:
            preamble.append(command)
        elif head in ("push", "pop") and len(args) <= 1 and plain:
            if args and not (args[0].text.isascii() and args[0].text.isdigit()):
                raise ValueError(f"{head} takes a number of levels")
            levels = int(args[0].text) if args else 1
            depth += levels if head == "push" else -levels
        elif head == "assert" and len(args) == 1:
            if "negated_property" in _atoms(command):
                negations.append((position, depth, command))
        elif head.startswith(("declare-", "define-")):
            preamble.append(command)
        else:
            raise ValueError(f"command {head} is not allowed in a z3 check")
    if len(checks) != 1:
        raise ValueError("a z3 check has exactly one check-sat")
    if len(negations) != 1:
        raise ValueError(
            "a z3 check asserts its negated property exactly once, as (assert (! (not P) :named negated_property))"
        )
    position, level, command = negations[0]
    prop_term = _negated(command)
    if prop_term is None:
        raise ValueError(
            "the negated property must be written (assert (! (not P) :named negated_property))"
        )
    if position > checks[0] or level != 0:
        raise ValueError(
            "the negated property must be asserted at the top of the assertion stack, before the check-sat"
        )
    if not _constants_reached(_atoms(prop_term), preamble):
        raise ValueError(
            "the negated property names no declared constant or function, so it says nothing about the code"
        )
    premises = script[: command.begin] + script[command.end :]
    logic = "\n".join(script[item.begin : item.end] for item in preamble)
    return premises, script[prop_term.begin : prop_term.end], logic


def _z3_result(
    status: str, detail: str, *, image_id: str | None = None, counterexample=None
) -> dict:
    checker = {
        "engine": "z3",
        "version": Z3_VERSION,
        "image_id": image_id,
        "dockerfile_sha256": hashlib.sha256(Z3.encode()).hexdigest(),
        "archive_sha256": Z3_ARCHIVE_SHA256,
        "network": "none",
    }
    return {
        "status": status,
        "detail": detail,
        "counterexample": counterexample,
        "image": image_id,
        "tool": _checker_tool(checker),
    }


def _solve(image_id: str, argv: list[str], source: str, timeout: int) -> list[str]:
    """The lines z3 prints for one script, run in the z3 image with no network."""
    _, files = proof_checker.run_step(
        image_id, argv, {"check.smt2": source.encode()}, {}, time.monotonic() + timeout
    )
    return files["out"].decode("utf-8", "replace").splitlines()


def _verdict(lines: list[str], index: int) -> str:
    return lines[index].strip() if len(lines) > index else ""


def _proven(
    image_id: str, argv: list[str], premises: str, prop: str, logic: str, timeout: int
) -> dict:
    """The result of an unsat negation. The premises must be satisfiable, and P must not hold of every model. ValueError
    when the solver run fails."""
    # The premises, then P asserted positively: sat for both, or the proof is vacuous or unknown.
    lines = _solve(image_id, argv, premises + f"\n(assert {prop})\n(check-sat)\n", timeout)
    premise, positive = _verdict(lines, 0), _verdict(lines, 1)
    if premise == "unsat":
        return _z3_result(
            "rejected", "the premises are unsatisfiable, so the proof is vacuous", image_id=image_id
        )
    if premise == "sat" and positive == "unsat":
        return _z3_result(
            "rejected",
            "the property contradicts its premises, so the proof is vacuous",
            image_id=image_id,
        )
    if premise != "sat" or positive != "sat":
        return _z3_result(
            "incomplete", "z3 could not show the premises satisfiable", image_id=image_id
        )
    # P alone, with no premise asserted: unsat means P holds for every model, so the proof says nothing about the code.
    alone = _verdict(
        _solve(image_id, argv, logic + f"\n(assert (not {prop}))\n(check-sat)\n", timeout), 0
    )
    if alone == "unsat":
        return _z3_result(
            "rejected",
            "the property holds for every model, so it says nothing about the code",
            image_id=image_id,
        )
    if alone == "sat":
        return _z3_result("validated", "z3 proved the negation unsatisfiable", image_id=image_id)
    return _z3_result(
        "incomplete", "z3 could not show the negated property satisfiable", image_id=image_id
    )


def run_z3(check: Check, *, timeout: int) -> dict:
    """Validate a z3 check. The script asserts the negation of the stated property, so `unsat` validates the property,
    and `sat` refutes it with the model text as the counterexample.

    An `unsat` is only a validation when the premises are satisfiable, P is satisfiable with them, and P does not hold
    of every model. Each is a further solver run; a premise set that is unsatisfiable, or a P that is a tautology, makes
    the proof vacuous, so it is rejected.

    Returns status validated, refuted, unknown, rejected (a script that fails check_script, z3 reports an error, or the
    proof is vacuous) or incomplete (the run did not finish). Runs in the Hypertrial z3 image with no network, never on
    the host.
    """
    body = check.body
    if check.kind is not CheckKind.Z3 or not isinstance(body, ProofBody):
        raise ValueError("run_z3 needs a z3 check")
    try:
        premises, prop, logic = check_script(body.source)
    except ValueError as exc:
        return _z3_result("rejected", str(exc))
    try:
        image_id = z3_image()
        argv = ["z3", "-smt2", f"-T:{max(1, timeout - 1)}", "check.smt2"]
        lines = _solve(image_id, argv, body.source + "\n(get-model)\n", timeout)
    except ValueError as exc:
        return _z3_result("incomplete", str(exc))
    # Errors from get-model after unsat are expected; any other error means the script itself is bad.
    errors = [
        line for line in lines if line.startswith("(error") and "model is not available" not in line
    ]
    if errors:
        return _z3_result("rejected", errors[0][:512], image_id=image_id)
    verdict = _verdict(lines, 0)
    if verdict == "unsat":
        try:
            return _proven(image_id, argv, premises, prop, logic, timeout)
        except ValueError as exc:
            return _z3_result("incomplete", str(exc), image_id=image_id)
    if verdict == "sat":
        model = "\n".join(lines[1:]).strip()
        return _z3_result(
            "refuted",
            "z3 found a model of the negation",
            image_id=image_id,
            counterexample=model,
        )
    if verdict == "unknown":
        return _z3_result(
            "unknown", "z3 returned unknown (timeout or incomplete theory)", image_id=image_id
        )
    return _z3_result("incomplete", "z3 gave no verdict", image_id=image_id)


def run_lean(check: Check, *, timeout: int) -> dict:
    """Check a Lean submission against the approved statement, through the Lean checker.

    ProofBody.stated_property is the approved Lean source with its theorem statements, and ProofBody.source is the
    solution. The theorem and the import and axiom policy come from the body. Returns status validated, rejected or
    incomplete, the detail, the image, and the checker identity as the tool.
    """
    body = check.body
    if check.kind is not CheckKind.LEAN or not isinstance(body, ProofBody):
        raise ValueError("run_lean needs a Lean check")
    result = proof_checker.check_submission(
        body.stated_property.encode("utf-8"),
        body.source.encode("utf-8"),
        theorem=body.theorem,
        allowed_imports=body.allowed_imports,
        permitted_axioms=body.permitted_axioms,
        timeout_seconds=timeout,
    )
    status = {"accepted": "validated", "rejected": "rejected", "incomplete": "incomplete"}[
        result["status"]
    ]
    return {
        "status": status,
        "detail": result["detail"],
        "counterexample": None,
        "image": result["identity"]["image_id"],
        "tool": _checker_tool(result["identity"]),
    }


def audit_lean(body: ProofBody) -> dict:
    """Audit an approved Lean statement with the Lean checker before a Discriminator relies on it: its theorem and its
    import and axiom policy must be well formed. Returns the checker's result: status accepted, rejected or incomplete."""
    return proof_checker.audit_approved(
        body.stated_property.encode("utf-8"),
        theorems=[body.theorem],
        allowed_imports=body.allowed_imports,
        permitted_axioms=body.permitted_axioms,
    )
