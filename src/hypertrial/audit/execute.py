"""Trusted runner and checker facade for the IVL: pins the image, runs traces, z3 and Lean checks, and maps their results.

Agents never write executed code. A trace is interpreted by trace_harness.py inside a network-less container against the
pinned commit. z3 and Lean run in Hypertrial-owned containers, never on the host. A failed check is a result, not an
exception; only programmer error raises. A cancelled operation raises proof_checker.Cancelled, as the Lean checker does.
"""

import contextlib
import contextvars
import hashlib
import json
import re
import threading
import time
from pathlib import Path

from .. import colima, identity, image, package_digest, proof_checker
from ..image_templates import Z3, Z3_ARCHIVE_SHA256, Z3_TAG, Z3_VERSION
from ..runner import docker, inspect_image, local_context
from ..worker_docker import DockerWorker
from . import trace_harness
from .records import (
    Check,
    CheckKind,
    Construct,
    Controls,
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
        if not isinstance(item, dict) or set(item) != {
            "step",
            "observation",
            "observed",
            "matched",
        }:
            raise ValueError("an observation has unexpected fields")
        step = steps.get(item["step"]) if isinstance(item["step"], str) else None
        if step is None or any(o.step == item["step"] for o in observations):
            raise ValueError("an observation names no step of the trace, or names one twice")
        if item["observation"] != step.expect.observation or not isinstance(item["matched"], bool):
            raise ValueError(f"observation for step {step.id} disagrees with its expectation")
        observed, comparable = _observed(item["observed"])
        if (
            isinstance(observed, Returns)
            and comparable["sha256"] is None
            and not isinstance(step, Construct)
        ):
            raise ValueError(
                f"step {step.id} returned a value with no digest, which is not comparable"
            )
        # The trusted comparator decides the match; the harness's own flag must agree with it.
        matched = trace_harness.matches(_expected(step.expect.outcome), comparable)
        if item["matched"] != matched:
            raise ValueError(f"step {step.id} reports a match the trusted comparator does not")
        matched_all = matched_all and matched
        observations.append(
            Observed(
                step=step.id,
                observation=step.expect.observation,
                expected=step.expect.outcome,
                observed=observed,
                sha256=comparable.get("sha256"),
                matched=matched,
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
    worker: DockerWorker, repo: Path, revision: str, argv: list[str], timeout: int
) -> dict:
    stop = threading.Event()
    watcher = threading.Thread(
        target=_cancel_when_operation_cancels,
        args=(worker, contextvars.copy_context(), stop),
        daemon=True,
    )
    watcher.start()
    try:
        return worker.run(repo, revision, argv, timeout_seconds=timeout)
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


def controls_ok(body: TraceBody, controls: Controls) -> tuple[bool, list[str]]:
    """Whether the comparator accepts every known-good sequence and rejects every known-bad one, with the reasons not.

    Pure and container-free. Both kinds of sequence must be declared, so a comparator that accepts everything fails.
    """
    reasons: list[str] = []
    if not controls.known_good:
        reasons.append("no known-good sequence is declared")
    if not controls.known_bad:
        reasons.append("no known-bad sequence is declared")
    for index, sequence in enumerate(controls.known_good):
        problem = _sequence_problem(body, sequence)
        if problem is not None:
            reasons.append(f"known-good sequence {index} is rejected: {problem}")
    for index, sequence in enumerate(controls.known_bad):
        if _sequence_problem(body, sequence) is None:
            reasons.append(f"known-bad sequence {index} is accepted")
    return not reasons, reasons


def _sequence_problem(body: TraceBody, sequence: list[Observation]) -> str | None:
    """Why the comparator rejects a complete observation sequence for the trace, or None when it accepts it."""
    by_step: dict[str, Observation] = {}
    for observation in sequence:
        if observation.step in by_step:
            return f"step {observation.step} is observed twice"
        by_step[observation.step] = observation
    for step in body.steps:
        observation = by_step.pop(step.id, None)
        if observation is None:
            return f"step {step.id} has no observation"
        if observation.observation != step.expect.observation:
            return f"step {step.id} names observation {observation.observation}"
        if not trace_harness.matches(
            _expected(step.expect.outcome), _comparable(observation.outcome)
        ):
            return f"step {step.id} does not meet its expectation"
    if by_step:
        return f"observation for unknown step {next(iter(by_step))}"
    return None


_Z3_NO_SOLVER = "The Z3 image is not built. Build it in Settings."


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


def _names_negation(words: list[str]) -> bool:
    """Whether an assert's words are (! ... :named negated_property)."""
    return "!" in words and any(
        words[i] == ":named" and words[i + 1 : i + 2] == ["negated_property"]
        for i in range(len(words))
    )


_NEGATED = re.compile(
    r"\(\s*assert\s+\(!\s*\(not(?P<body>.*)\)\s*:named\s+negated_property\s*\)\s*\)\Z", re.DOTALL
)


def _negated_property(assertion: str) -> str | None:
    """The property P of an assertion written (assert (! (not P) :named negated_property)), or None when it is not."""
    match = _NEGATED.match(assertion.strip())
    if match is None:
        return None
    depth = 0
    for text, _, _ in _tokens(match.group("body")):
        depth += {"(": 1, ")": -1}.get(text, 0)
        if depth < 0:
            return None
    return match.group("body") if depth == 0 else None


def _constants_reached(words: list[str], commands: list[tuple[list[str], int, int]]) -> set[str]:
    """The declared constants and functions a property reaches, directly or through define-fun bodies."""
    declared: set[str] = set()
    definitions: dict[str, list[str]] = {}
    for command, _, _ in commands:
        if len(command) > 1 and command[0] in ("declare-const", "declare-fun"):
            declared.add(command[1])
        elif len(command) > 1 and command[0] == "define-fun":
            definitions[command[1]] = command[2:]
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


def check_script(script: str) -> tuple[int, int]:
    """Refuse an SMT-LIB script unless every top-level command is on the allow-list, it has exactly one check-sat, and
    it asserts its negated property exactly once as (! ... :named negated_property).

    The allow-list is declare-*, define-*, assert, push, pop, set-logic, check-sat and set-option with a few options.
    File output, include, echo and model or proof requests are refused. Returns the character span of the named
    assertion, which run_z3 leaves out to test the premises. ValueError with the reason.
    """
    if len(script.encode("utf-8")) > MAX_SCRIPT:
        raise ValueError("script exceeds the size limit")
    tokens = _tokens(script)
    commands: list[tuple[list[str], int, int]] = []
    i = 0
    while i < len(tokens):
        if tokens[i][0] != "(":
            raise ValueError("a script holds only parenthesised commands")
        depth, j = 0, i
        while True:
            if j == len(tokens):
                raise ValueError("unbalanced parentheses")
            depth += {"(": 1, ")": -1}.get(tokens[j][0], 0)
            if depth == 0:
                break
            j += 1
        commands.append(([text for text, _, _ in tokens[i + 1 : j]], tokens[i][1], tokens[j][2]))
        i = j + 1
    checks = 0
    negations: list[tuple[int, int]] = []
    for command, begin, finish in commands:
        if not command or command[0] in ("(", ")") or command[0][0] in '"|':
            raise ValueError("every command starts with a plain symbol")
        head, args = command[0], command[1:]
        atoms = all(token not in ("(", ")") for token in args)
        if head == "check-sat" and not args:
            checks += 1
        elif head == "set-option" and len(args) == 2 and atoms and args[0] in Z3_OPTIONS:
            pass
        elif head == "set-logic" and len(args) == 1 and atoms:
            pass
        elif head in ("push", "pop") and len(args) <= 1 and atoms:
            pass
        elif head == "assert" and args:
            if _names_negation(args):
                negations.append((begin, finish))
        elif head.startswith(("declare-", "define-")):
            pass
        else:
            raise ValueError(f"command {head} is not allowed in a z3 check")
    if checks != 1:
        raise ValueError("a z3 check has exactly one check-sat")
    if len(negations) != 1:
        raise ValueError(
            "a z3 check asserts its negated property exactly once, as (! ... :named negated_property)"
        )
    begin, finish = negations[0]
    prop = _negated_property(script[begin:finish])
    if prop is None:
        raise ValueError(
            "the negated property must be written (assert (! (not P) :named negated_property))"
        )
    if not _constants_reached([text for text, _, _ in _tokens(prop)], commands):
        raise ValueError(
            "the negated property names no declared constant or function, so it says nothing about the code"
        )
    return begin, finish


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


def run_z3(check: Check, *, timeout: int) -> dict:
    """Validate a z3 check. The script asserts the negation of the stated property, so `unsat` validates the property,
    and `sat` refutes it with the model text as the counterexample.

    An `unsat` is only a validation when the premises are satisfiable: the script is run again without the negated
    property, and a premise set that is itself unsatisfiable makes the proof vacuous, so it is rejected.

    Returns status validated, refuted, unknown, rejected (a script that fails check_script, z3 reports an error, or the
    proof is vacuous) or incomplete (the run did not finish). Runs in the Hypertrial z3 image with no network, never on
    the host.
    """
    body = check.body
    if check.kind is not CheckKind.Z3 or not isinstance(body, ProofBody):
        raise ValueError("run_z3 needs a z3 check")
    try:
        begin, finish = check_script(body.source)
    except ValueError as exc:
        return _z3_result("rejected", str(exc))
    try:
        image_id = z3_image()
        argv = ["z3", "-smt2", f"-T:{max(1, timeout - 1)}", "check.smt2"]
        _, files = proof_checker.run_step(
            image_id,
            argv,
            {"check.smt2": (body.source + "\n(get-model)\n").encode()},
            {},
            time.monotonic() + timeout,
        )
    except ValueError as exc:
        return _z3_result("incomplete", str(exc))
    lines = files["out"].decode("utf-8", "replace").splitlines()
    # Errors from get-model after unsat are expected; any other error means the script itself is bad.
    errors = [
        line for line in lines if line.startswith("(error") and "model is not available" not in line
    ]
    if errors:
        return _z3_result("rejected", errors[0][:512], image_id=image_id)
    verdict = lines[0].strip() if lines else ""
    if verdict == "unsat":
        premises = body.source[:begin] + body.source[finish:]
        # The premises, then the property asserted positively: sat for both, or the proof is vacuous or unknown.
        positive = (
            premises + f"\n(assert {_negated_property(body.source[begin:finish])})\n(check-sat)\n"
        )
        try:
            _, premise_files = proof_checker.run_step(
                image_id,
                argv,
                {"check.smt2": positive.encode()},
                {},
                time.monotonic() + timeout,
            )
        except ValueError as exc:
            return _z3_result("incomplete", str(exc), image_id=image_id)
        premise_lines = premise_files["out"].decode("utf-8", "replace").splitlines()
        premise_verdict = premise_lines[0].strip() if premise_lines else ""
        positive_verdict = premise_lines[1].strip() if len(premise_lines) > 1 else ""
        if premise_verdict == "unsat":
            return _z3_result(
                "rejected",
                "the premises are unsatisfiable, so the proof is vacuous",
                image_id=image_id,
            )
        if premise_verdict == "sat" and positive_verdict == "unsat":
            return _z3_result(
                "rejected",
                "the property contradicts its premises, so the proof is vacuous",
                image_id=image_id,
            )
        if premise_verdict == "sat" and positive_verdict == "sat":
            return _z3_result(
                "validated", "z3 proved the negation unsatisfiable", image_id=image_id
            )
        return _z3_result(
            "incomplete", "z3 could not show the premises satisfiable", image_id=image_id
        )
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
