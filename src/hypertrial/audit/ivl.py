"""The Implementation Verification Loop: checks the pinned implementation against the FAS obligations, corroborates the
bug findings, and hands the draft report to review.

verify runs one round per call over up to MAX_OVERLAP batches of MAX_BATCH open obligations, ranked by _order. The round
proposes checks and qualifies them, with the batches' calls overlapping, stores the qualified ones with a Proposal, runs them through the trusted runner, proposes a finding
from each obligation's runs and corroborates each finding. The engine checks every proposal before a Discriminator counts,
and decides the outcome from the records: a contradiction is a bug only when a fresh run reproduces the mismatch and two
separate Discriminators confirm it. An obligation is settled by a Gap or a corroborated finding; when every obligation is
settled, the draft report is built. A budget stop holds the audit, and the hold says how far each open obligation got (see
open_stages). Each agent call goes through ctx.ask or ctx.ask_all and each record through ctx.put, so a resumed
round replays its answers and stores the same records.
"""

import hashlib
import re
import sys
import time
from collections.abc import Callable, Collection, Iterable, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal

from .. import proof_checker
from ..canonical import decode_json, json_bytes
from ..canonical import digest as digest_of
from . import execute, report, scl, trace_harness
from .agents import MAX_OVERLAP, AgentStop, OutOfTokens, Source
from .cas import Wire, reached, reason
from .engine import Context, Hold, Request
from .engine import in_scope as items_in_scope
from .ledger import (
    JUDGED,
    NATIVE,
    RERUN,
    Ledger,
    agreeing,
    cut_step,
    expecting_steps,
    passes,
    ref_of,
    standing,
    starting_failure,
    unmatched,
    validated,
)
from .records import (
    BEHAVIORAL_KINDS,
    CONFIRMING,
    CORROBORATING,
    PROOF_OUTCOMES,
    Audit,
    Call,
    CasVersion,
    Check,
    CheckKind,
    Cite,
    Claim,
    Construct,
    Controls,
    Critique,
    CritiqueVerdict,
    Evidence,
    ExampleKind,
    Expected,
    FasVersion,
    Finding,
    FindingState,
    Gap,
    GapLabel,
    Guidance,
    HoldAction,
    Inventory,
    InventoryKind,
    Loop,
    ModelLink,
    NativeRun,
    Obligation,
    Observation,
    Pair,
    ProofBody,
    ProofResult,
    ProofStatus,
    Proposal,
    Qualification,
    QualStatus,
    Raises,
    RelationBody,
    Returns,
    RunOutcome,
    RunRecord,
    TraceBody,
    Verdict,
    same_outcome,
    uncompared,
)
from .records import AuditStatus as Status
from .records import Source as Place

MAX_BATCH = 4  # obligations in one batch; a round takes up to MAX_OVERLAP batches
UNQUALIFIED_LIMIT = 2  # rounds an obligation may go unqualified before its gap is recorded
TRACE_SECONDS = 600
PROOF_SECONDS = 120  # the Lean checker accepts 1 to 120 seconds
# A replay is a synchronous bridge call and Duke gives a call 30 seconds. The worker adds 15 seconds to a trace's limit,
# so 8 keeps a healthy runner under it.
# shortcut: a check slower than this cannot be replayed and a hung Docker blocks the bridge until Docker's own limits;
# make replay an operation with one deadline when either matters.
REPLAY_SECONDS = 8
# shortcut: a trace is reduced by at most this many candidate runs, one pass over its steps, so a longer trace may keep steps
# that a smaller one would drop; raise it when reproductions are still long after reduction.
REDUCE_RUNS = 8
PROPOSAL_CHARS = 2000  # the longest fix proposal the engine stores; a longer one gets no guidance
AMENDMENT_REFUSED = "amendment-refused"  # an event: a check review's amendment did not qualify
REFUSED_REASON = "A check review found the approved specification wrong, and the amendment it prompted was refused: "
IMAGE_GONE = "The runner image for this revision is no longer built: run the audit again or rebuild it in Settings"
PROOF_LIMIT = "a proof establishes only its stated model property, within its assumptions"
STATEMENT_LIMIT = "whether the stated property states the obligation is judged by a Discriminator, not checked by the engine"
NO_MODEL_LIMIT = "the proof has no model-to-code evidence, so it is a model result"
RELATION_LIMIT = "a relation establishes only that its two executions agree on its pairs, under the premise its claim states"


@dataclass(frozen=True)
class Runner:
    """The trusted runner and checkers the loop calls. DOCKER is execute.py's; unit tests pass fakes with the same shape."""

    prepare_image: Callable[[Path, str], str]
    run_trace: Callable[..., dict]
    run_z3: Callable[..., dict]
    run_lean: Callable[..., dict]
    run_native: Callable[..., dict]
    audit_lean: Callable[[ProofBody], dict]
    z3_image: Callable[[], str]
    lean_image: Callable[[], str]
    trace_image_built: Callable[[str], bool]


DOCKER = Runner(
    prepare_image=execute.prepare_image,
    run_trace=execute.run_trace,
    run_z3=execute.run_z3,
    run_lean=execute.run_lean,
    run_native=execute.run_native,
    audit_lean=execute.audit_lean,
    z3_image=execute.z3_image,
    lean_image=proof_checker.lean_image,
    trace_image_built=execute.trace_image_built,
)


def _object(properties: dict[str, Any]) -> dict[str, Any]:
    return {
        "type": "object",
        "properties": properties,
        "required": list(properties),
        "additionalProperties": False,
    }


def _array(items: dict[str, Any]) -> dict[str, Any]:
    return {"type": "array", "items": items}


def _choice(*values: str) -> dict[str, Any]:
    return {"type": "string", "enum": list(values)}


STRING = {"type": "string"}
BOOLEAN = {"type": "boolean"}
STRINGS = _array(STRING)
# Structured outputs take no free-form value and no unions of objects, and each nullable type multiplies the compiled grammar,
# so every field here is required and non-null: a field that does not apply is "" or []. An arbitrary JSON value travels as
# the text of its JSON, which the engine decodes and refuses when it is not JSON. The engine refuses a mismatch.
JSON_TEXT = {"type": "string", "description": "one JSON value, as JSON text"}
ARGS = {**_array(JSON_TEXT), "description": "the positional arguments, each as JSON text"}
OUTCOME = _object(
    {
        "kind": {
            **_choice("returns", "raises"),
            "description": "returns a value, or raises an exception",
        },
        "value": {
            **JSON_TEXT,
            "description": 'returns only: the returned value as JSON text; "" for raises',
        },
        "exception": {
            **STRING,
            "description": 'raises only: the exception\'s class name; "" for returns',
        },
    }
)
EXPECT = _object(
    {
        "observation": {**STRING, "description": "an ID unique in the trace"},
        "obligations": {
            **STRINGS,
            "description": "the refs this step tests; [] for setup",
        },
        "outcome": OUTCOME,
    }
)
STEP = _object(
    {
        "op": {
            **_choice("construct", "call", "loop"),
            "description": "construct binds an object; call invokes on one; loop repeats calls",
        },
        "id": {**STRING, "description": "an ID unique in the trace"},
        "execution": {
            **_choice("", "left", "right"),
            "description": 'relation only: "left" or "right"; "" for a trace',
        },
        "target": {
            **STRING,
            "description": 'construct only: the dotted path of a class or function in the entry point\'s package; "" for call',
        },
        "receiver": {
            **STRING,
            "description": 'call only: the id of an earlier construct step; "" for construct',
        },
        "method": {
            **STRING,
            "description": 'call only: a public method or attribute name; "" for construct',
        },
        "args": ARGS,
        "repeat": {
            "type": "integer",
            "description": "a setup call or loop: how many times it runs; else 1",
        },
        "expect": EXPECT,
    }
)
SOURCE = _object(
    {
        "path": STRING,
        "lines": {
            **_array({"type": "integer"}),
            "description": "[first, last], 1-based and inclusive; [] cites the whole file",
        },
    }
)
PAIR = _object(
    {
        "left": {**STRING, "description": "the observation ID of a call on the left execution"},
        "right": {**STRING, "description": "the observation ID of a call on the right execution"},
    }
)
MODEL_OF = _array(
    _object(
        {
            "path": STRING,
            "lines": {
                **_array({"type": "integer"}),
                "description": "[first, last], 1-based and inclusive; [] cites the whole file",
            },
            "target": {
                **STRING,
                "description": "the dotted path of the class the model stands for, as a construct step names it",
            },
            "operation": {
                **STRING,
                "description": "the method the model's transition stands for, as a call step names it, never a write",
            },
            "transitions": {
                **STRING,
                "description": "the state changes the model captures, in plain words",
            },
        }
    )
)
BODY = _object(
    {
        "entry_point": {
            **STRING,
            "description": 'trace or relation only: the dotted path of the class or function the trace or each relation execution starts from; "" otherwise',
        },
        "initial_state": {
            **JSON_TEXT,
            "description": 'trace only: a JSON object, as text: "{}" when there is none',
        },
        "steps": {
            **_array(STEP),
            "description": "trace or relation: the ordered steps; [] otherwise",
        },
        "premise": {
            **STRING,
            "description": 'relation only: why the two executions must agree, in plain words; "" otherwise',
        },
        "premise_sources": {
            **_array(SOURCE),
            "description": "relation only: the claim sources that state the premise, each a source of the obligation's claims; [] otherwise",
        },
        "equal": {
            **_array(PAIR),
            "description": "relation only: the pairs of call observations, one on each execution, whose observed values must be equal; [] otherwise",
        },
        "source": {
            **STRING,
            "description": 'z3 or lean only: z3: the SMT-LIB2 script that asserts the negated property; lean: the submitted solution; "" for a trace',
        },
        "stated_property": {
            **STRING,
            "description": 'z3 or lean only: z3: the property in words; lean: the approved Lean source with the theorem\'s statement; "" for a trace',
        },
        "theorem": {
            **STRING,
            "description": 'lean only: the name of the theorem the solution proves; "" otherwise',
        },
        "allowed_imports": {
            **STRINGS,
            "description": "lean only: the modules the solution may import; [] otherwise",
        },
        "permitted_axioms": {
            **STRINGS,
            "description": "lean only: the axioms the theorem may depend on; [] otherwise",
        },
        "assumptions": {
            **STRINGS,
            "description": "z3 or lean only: the premises the proof rests on, in plain words (z3: the asserts besides the negated property; lean: the theorem's hypotheses); [] otherwise",
        },
        "model_of": {
            **MODEL_OF,
            "description": "z3 or lean only: the operation this proof's model stands for, with its class and state changes; [] makes the result a model result, and [] for a trace",
        },
    }
)
CHECK = _object(
    {
        "id": STRING,
        "kind": _choice("trace", "relation", "z3", "lean"),
        "obligations": {
            **STRINGS,
            "description": "the obligation refs this check tests, as id@version",
        },
        "coverage": {
            **STRING,
            "description": "what the check covers, and what it leaves to other checks",
        },
        "body": {
            **BODY,
            "description": "a trace fills the trace fields, a relation the relation fields, and a z3 or lean check the proof fields",
        },
        "controls": {
            **JSON_TEXT,
            "description": 'trace only: the controls as JSON text; "{}" for relation, z3 and lean',
        },
    }
)
UNCHECKABLE = _object({"obligation": STRING, "reason": STRING})
PROPOSE_SCHEMA = _object({"checks": _array(CHECK), "uncheckable": _array(UNCHECKABLE)})
QUALIFY_SCHEMA = _object(
    {
        "verdicts": _array(
            _object(
                {
                    "id": STRING,
                    "verdict": _choice("qualified", "revise", "gap"),
                    "notes": STRING,
                    "obligations": {
                        **STRINGS,
                        "description": "for qualified: the tagged obligation refs this check soundly tests; [] means all",
                    },
                    "statesObligation": {
                        **BOOLEAN,
                        "description": "a proof check, qualified: true when the checked statement says what the obligation says",
                    },
                    "notWeaker": {
                        **BOOLEAN,
                        "description": "a proof check, qualified: true when the checked statement is not a weaker or unrelated property",
                    },
                    "assumptionsAcceptable": {
                        **BOOLEAN,
                        "description": "a proof check, qualified: true when its premises are ones the approved claims allow",
                    },
                    "premiseFollows": {
                        **BOOLEAN,
                        "description": "a relation check, qualified: true when its premise follows from the claim it cites",
                    },
                }
            )
        ),
        "issues": {
            **_array(
                _object(
                    {
                        "kind": _choice("fas_issue", "cas_issue"),
                        "obligations": STRINGS,
                        "claimIds": {
                            **STRINGS,
                            "description": "for cas_issue: the approved claim IDs concerned",
                        },
                        "reason": STRING,
                    }
                )
            ),
            "description": "fas_issue: an obligation is not atomic or accurate. cas_issue: the approved specification is wrong",
        },
    }
)
FINDING_SCHEMA = _object(
    {
        "verdict": _choice("supports", "contradicts", "open"),
        "runs": {**STRINGS, "description": "the run digests this finding rests on"},
        "cited": _array(
            _object(
                {
                    "step": {
                        **STRING,
                        "description": "the bare step_id of a run observation, e.g. s2",
                    },
                    "observation": {
                        **STRING,
                        "description": "the bare observation_id of that observation, e.g. o2, with no other text",
                    },
                }
            )
        ),
        "statement": {**STRING, "description": "one paragraph, in plain words"},
    }
)
CORROBORATE_SCHEMA = _object(
    {"verdict": _choice("reproduced", "witness_confirmed", "rejected"), "notes": STRING}
)
GUIDANCE_SCHEMA = _object(
    {
        "obligation": {**STRING, "description": "the obligation ref, exactly as given"},
        "witness": {**STRING, "description": "the witness run digest, exactly as given"},
        "proposal": {
            **STRING,
            "description": "what to change, where and why, in plain words; the smallest change, with no patch",
        },
    }
)
CONFIRM_SCHEMA = _object(
    {
        "verdict": _choice("confirmed", "rejected"),
        "exercised": {
            "type": "boolean",
            "description": "whether the observed steps exercise the obligation's statement",
        },
        "steps": {
            **STRINGS,
            "description": "the bare step_id values (e.g. s2) of the matched steps that test this obligation",
        },
        "notes": STRING,
    }
)
# The blind first review: the Discriminator's own verdict, with the fields the engine checks on a positive review.
ASSESS_SCHEMA = _object(
    {
        "verdict": _choice("supports", "contradicts", "open"),
        "exercised": {
            **BOOLEAN,
            "description": "for supports: whether the observed steps exercise the obligation's statement",
        },
        "steps": {
            **STRINGS,
            "description": "for supports: the bare step_id values (e.g. s2) of the matched steps that test this obligation",
        },
        "notes": STRING,
    }
)


class OutcomeOut(Wire):
    kind: Literal["returns", "raises"]
    value: str = ""  # returns: the value as JSON text
    exception: str = ""  # raises: the exception's class name


class ExpectOut(Wire):
    observation: str
    obligations: list[str] = []
    outcome: OutcomeOut


class StepOut(Wire):
    op: Literal["construct", "call", "loop"]
    id: str
    execution: Literal["", "left", "right"] = ""  # relation only: the execution the step belongs to
    target: str = ""  # construct
    receiver: str = ""  # call
    method: str = ""  # call
    args: list[str] = []  # each a JSON text
    repeat: int = 1  # a call's repeats, or a loop's times
    expect: ExpectOut


class SourceOut(Wire):
    path: str
    lines: list[int] = []  # [first, last], 1-based and inclusive; [] for the whole file


class PairOut(Wire):
    left: str
    right: str


class ModelOfOut(Wire):
    path: str
    lines: list[int] = []  # [first, last], 1-based and inclusive; [] for the whole file
    target: str
    operation: str
    transitions: str


class BodyOut(Wire):
    entry_point: str = ""
    initial_state: str = "{}"  # JSON text of an object
    # a relation's steps are both executions', each tagged with its execution
    steps: list[StepOut] = []
    premise: str = ""  # relation only
    premise_sources: list[SourceOut] = []  # relation only
    equal: list[PairOut] = []  # relation only
    source: str = ""
    stated_property: str = ""
    theorem: str = ""  # lean only
    allowed_imports: list[str] = []
    permitted_axioms: list[str] = []
    assumptions: list[str] = []
    model_of: list[ModelOfOut] = []


class ObservationOut(Wire):
    step: str
    observation: str
    outcome: OutcomeOut


class ControlsOut(Wire):
    known_good: list[list[ObservationOut]] = []
    known_bad: list[list[ObservationOut]] = []


class CheckOut(Wire):
    id: str
    kind: Literal["trace", "relation", "z3", "lean"]
    obligations: list[str] = []
    coverage: str = ""
    body: dict[str, Any]  # a BodyOut, read by _check for the kind
    controls: str = "{}"  # a ControlsOut as JSON text, read by _check


class ProposeOut(Wire):
    # each row is validated on its own by _each, so a row that does not fit drops only itself
    checks: list[Any]
    uncheckable: list[Any] = []


class UncheckableOut(Wire):
    obligation: str
    reason: str


class VerdictOut(Wire):
    id: str
    verdict: Literal["qualified", "revise", "gap"]
    notes: str = ""
    obligations: list[str] = []
    # a proof check's answers: the statement says what the obligation says, it is not weaker or unrelated, and its
    # premises are ones the approved claims allow
    states_obligation: bool = False
    not_weaker: bool = False
    assumptions_acceptable: bool = False
    premise_follows: bool = (
        False  # a relation check's answer: the premise follows from the claim it cites
    )


class IssueOut(Wire):
    kind: Literal["fas_issue", "cas_issue"]
    obligations: list[str] = []
    claim_ids: list[str] = []
    reason: str = ""


class QualifyOut(Wire):
    verdicts: list[VerdictOut] = []
    issues: list[IssueOut] = []


class CiteOut(Wire):
    step: str
    observation: str


class FindingOut(Wire):
    verdict: Literal["supports", "contradicts", "open"]
    runs: list[str] = []
    cited: list[CiteOut] = []
    statement: str = ""


class CorroborateOut(Wire):
    verdict: Literal["reproduced", "witness_confirmed", "rejected"]
    notes: str = ""


class ConfirmOut(Wire):
    verdict: Literal["confirmed", "rejected"]
    exercised: bool = False
    steps: list[str] = []
    notes: str = ""


class AssessOut(Wire):
    verdict: Literal["supports", "contradicts", "open"]
    exercised: bool = False
    steps: list[str] = []
    notes: str = ""


class GuidanceOut(Wire):
    obligation: str
    witness: str
    proposal: str


def _obligation_wire(obligation: Obligation) -> dict[str, Any]:
    return {
        "ref": ref_of(obligation),
        "statement": obligation.statement,
        "claimIds": obligation.claim_ids,
        "assumptions": obligation.assumptions,
        "evidence": obligation.evidence,
        "cornerstone": obligation.cornerstone,
    }


def _forbidden_wire(claims: Sequence[Claim]) -> list[dict[str, Any]]:
    """The results the claims rule out, each once: the cases a check must be able to tell from what is required."""
    return [
        {"claimId": claim.id, **example.model_dump(include={"start", "action", "result"})}
        for claim in {claim.id: claim for claim in claims}.values()
        for example in claim.examples
        if example.kind is ExampleKind.FORBIDDEN
    ]


def _check_wire(check: Check) -> dict[str, Any]:
    return {
        "id": check.id,
        "kind": check.kind,
        "obligations": check.obligations,
        "coverage": check.coverage,
        "body": check.body.model_dump(mode="json"),
        "controls": check.controls.model_dump(mode="json"),
    }


CONTEXT_ROWS = 40  # context observations shown per run


def _step_wire(step: Construct | Call | Loop) -> dict[str, Any]:
    """A step as the agents read it: its operation, what it names, and its arguments; a loop's steps each with its ID and
    expected outcome."""
    if isinstance(step, Construct):
        return {"op": "construct", "target": step.target, "args": step.args}
    if isinstance(step, Loop):
        return {
            "op": "loop",
            "times": step.times,
            "steps": [
                {
                    "id": item.id,
                    **_step_wire(item),
                    "expected": item.expect.outcome.model_dump(mode="json"),
                }
                for item in step.steps
            ],
        }
    return {
        "op": "call",
        "receiver": step.receiver,
        "method": step.method,
        "args": step.args,
        **({"repeat": step.repeat} if step.repeat > 1 else {}),
    }


def _run_wire(digest: str, run: RunRecord, check: Check, ref: str) -> dict[str, Any]:
    """A run as the Generator and the Discriminators read it: every observation in the order it ran, each with its step,
    the outcome the step expected, and what it observed. tests_obligation marks the steps that expect the obligation; the
    rest are the context that shows how the trace reached them, such as the construct and the fill before a rejection.
    The list ends at the last step that expects the obligation and keeps at most CONTEXT_ROWS context rows, the nearest
    ones, so a long trace cannot fill the prompt. A relation's paired expectations are guesses, so a paired observation sends no expected or
    matched value; the relation sends each pair with whether the two sides hold the same value."""
    steps = set(expecting_steps(check, ref))
    paired = {name for pair in run.pairs for name in (pair.left, pair.right)}
    seen = {item.observation: item for item in run.observations}
    last = max((i for i, item in enumerate(run.observations) if item.step in steps), default=-1)
    shown = run.observations[: last + 1] if last >= 0 else run.observations
    context = [i for i, item in enumerate(shown) if item.step not in steps]
    dropped = set(context[: max(0, len(context) - CONTEXT_ROWS)])
    by_id = (
        {step.id: step for step in check.body.steps}
        if isinstance(check.body, (TraceBody, RelationBody))
        else {}
    )
    return {
        "digest": digest,
        "kind": check.kind,
        "outcome": run.outcome,
        "limits": run.limits,
        "observations": [
            {
                "step_id": item.step,
                "observation_id": item.observation,
                **_step_wire(by_id[item.step]),
                **(
                    {}
                    if item.observation in paired
                    else {
                        "expected": item.expected.model_dump(mode="json"),
                        "matched": item.matched,
                    }
                ),
                "observed": item.observed.model_dump(mode="json"),
                **(
                    {"iteration": item.iteration, "inner": item.inner}
                    if item.inner is not None
                    else {}
                ),
                "tests_obligation": item.step in steps,
            }
            for i, item in enumerate(shown)
            if i not in dropped
        ],
        "context_omitted": len(dropped),
        "unattempted": [step for step in run.unattempted if step in steps],
        "pairs": [
            {
                "left": pair.left,
                "right": pair.right,
                "same": same_outcome(seen[pair.left], seen[pair.right]),
            }
            for pair in run.pairs
            if pair.left in seen and pair.right in seen
        ],
        "proof": run.proof.model_dump(mode="json") if run.proof is not None else None,
    }


def _claims(ctx: Context, obligations: Sequence[Obligation]) -> list[Claim]:
    return [ctx.get(digest, Claim) for obligation in obligations for digest in obligation.depends]


def _top_level_colon(head: str) -> int | None:
    depth = 0
    for index, char in enumerate(head):
        depth += {"(": 1, "[": 1, "{": 1, ")": -1, "]": -1, "}": -1}.get(char, 0)
        if char == ":" and depth == 0:
            return index
    return None


def _trivial(body: ProofBody) -> bool:
    """Whether a Lean statement states nothing about the code: it has no binders and names no constant the approved
    source declares, so it is literally True or a truth about no code. Cheap and partial: whether the statement is the
    obligation rests on the Discriminator."""
    text = body.stated_property
    match = re.search(
        rf"\btheorem\s+{re.escape(body.theorem or '')}\b(?P<head>.*?)(?::=|\bby\b)", text, re.DOTALL
    )
    colon = None if match is None else _top_level_colon(match.group("head"))
    if match is None or colon is None:
        return False
    head = match.group("head")
    if head[:colon].strip():
        return False
    declared = set(
        re.findall(r"\b(?:def|abbrev|structure|inductive|opaque|class)\s+([\w.']+)", text)
    )
    return not set(re.findall(r"[A-Za-z_][\w.']*", head[colon + 1 :])) & declared


def _packages(inventory: Inventory) -> set[str]:
    """The top-level packages a trace may import: src/<name>/ packages, <name>/ packages at the root, and <name>.py
    modules at the root."""
    names: set[str] = set()
    for item in inventory.items:
        if item.kind is not InventoryKind.CODE:
            continue
        parts = item.path.split("/")
        if parts[0] == "src" and len(parts) >= 3:
            names.add(parts[1])
        elif len(parts) == 2 and parts[1] == "__init__.py":
            names.add(parts[0])
        elif len(parts) == 1 and item.path not in ("setup.py", "conftest.py"):
            stem = item.path.removesuffix(".py")
            if stem != item.path and trace_harness._NAME.match(stem):
                names.add(stem)
    return names


def _inventory(ctx: Context) -> Inventory:
    if ctx.meter.inventory is None:
        raise ValueError("the inventory is not pinned")
    return ctx.get(ctx.meter.inventory, Inventory)


def _material(ctx: Context, claims: Sequence[Claim]) -> list[Source]:
    """The sources a round's agents read: the code the claims cite, and the public API files in scope."""
    cited = [(source.path, source.lines) for claim in claims for source in claim.sources]
    public = [
        (item.path, None)
        for item in items_in_scope(_inventory(ctx), ctx.audit.scope.paths)
        if item.kind is InventoryKind.CODE and item.path.endswith("__init__.py")
    ]
    return [ctx.source(path, lines) for path, lines in dict.fromkeys([*cited, *public])]


def _image(ctx: Context, runner: Runner) -> str | Hold:
    """The target's runner image: built once per audit, and kept in the meter."""
    if ctx.meter.image is None:
        try:
            image = runner.prepare_image(Path(ctx.audit.repo), ctx.audit.revision)
        except (OSError, RuntimeError, ValueError) as exc:
            return Hold(
                f"The target's runner image is not ready: {str(exc)[:300]}",
                HoldAction.OPEN_SETTINGS,
            )
        ctx.meter.image = image
        ctx.sync()
    return ctx.meter.image


def _native(ctx: Context, runner: Runner, image: str, ledger: Ledger) -> None:
    """Run the target's own test command once per audit and store its record. The record is found by its journal event, so
    a resumed or held audit does not run it again; a failed or errored run never holds the audit."""
    command = ctx.audit.native_command
    if not command or ledger.native() is not None:
        return
    started = time.monotonic()
    fields = runner.run_native(
        Path(ctx.audit.repo),
        ctx.audit.revision,
        image,
        command,
        timeout=execute.NATIVE_SECONDS,
    )
    digest = ctx.put(NativeRun(command=command, seconds=time.monotonic() - started, **fields))
    ctx.event(NATIVE, digest)


def _probe(probe: Callable[[], str]) -> str | None:
    """None when a checker's image is ready, else its plain reason."""
    try:
        probe()
    except ValueError as exc:
        return str(exc)
    return None


def _checker_missing(runner: Runner, kinds: set[CheckKind]) -> str | None:
    """The reason a proposed check's checker is not ready, or None."""
    if CheckKind.Z3 in kinds:
        reason_text = _probe(runner.z3_image)
        if reason_text is not None:
            return reason_text
    if CheckKind.LEAN in kinds:
        return _probe(runner.lean_image)
    return None


def _unready(runner: Runner, kinds: set[CheckKind]) -> dict[CheckKind, str]:
    """The plain reason each of these kinds' checker is not ready. Only the kinds that need an image are probed."""
    unready = {}
    for kind in kinds:
        reason_text = _checker_missing(runner, {kind})
        if reason_text is not None:
            unready[kind] = reason_text
    return unready


def _notes(ledger: Ledger, batch: Sequence[tuple[str, Obligation]]) -> str | None:
    """The notes the latest round left for these obligations, which this round's proposal refines from."""
    latest = []
    for digest, _ in batch:
        rounds = ledger.proposals(digest)
        if rounds:
            last = max((proposal for _, proposal in rounds), key=lambda item: item.round)
            if last.notes:
                latest.append(last.notes)
    return "\n".join(dict.fromkeys(latest)) or None


def calls(step: Construct | Call | Loop) -> int:
    """How many calls a step runs: a call's repeats, a loop's times its steps, none for a construct."""
    if isinstance(step, Loop):
        return step.times * len(step.steps)
    return step.repeat if isinstance(step, Call) else 0


def _trace_problem(body: TraceBody, refs: list[str], packages: set[str]) -> str | None:
    top = body.entry_point.partition(".")[0]
    if top not in packages:
        return f"the entry point {body.entry_point} is outside the target's packages"
    if top in sys.stdlib_module_names:
        return f"the package name {top} collides with a standard library module; v1 cannot trace it"
    for step in body.steps:
        if isinstance(step, Construct) and step.target.partition(".")[0] != top:
            return f"step {step.id} builds {step.target}, outside the entry point's package {top}"
        for item in step.steps if isinstance(step, Loop) else [step]:
            if isinstance(item, Call) and (
                problem := trace_harness.method_problem(item.method, item.args)
            ):
                return f"step {item.id}: {problem}"
    expected = {ref for step in body.steps for ref in step.expect.obligations}
    if expected - set(refs):
        return f"steps expect obligations the check does not name: {', '.join(sorted(expected - set(refs)))}"
    if set(refs) - expected:
        return f"no step tests {', '.join(sorted(set(refs) - expected))}"
    if len(body.steps) > trace_harness.MAX_STEPS:
        return f"the trace has more than {trace_harness.MAX_STEPS} steps"
    if sum(calls(step) for step in body.steps) > trace_harness.MAX_CALLS:
        return f"the trace runs more than {trace_harness.MAX_CALLS} calls"
    if len(json_bytes(body.model_dump(mode="json"))) > execute.MAX_TRACE_ARGUMENT:
        return "the trace is too large to run"
    return None


def _relation_problem(
    body: RelationBody,
    refs: list[str],
    packages: set[str],
    claimed: set[tuple[str, tuple[int, int] | None]],
) -> str | None:
    """The engine's structural rules for a relation, before a reviewer sees it: its premise cites a source of its
    obligations' claims, each execution is a valid trace of the entry point's package, and each pair's two observations
    test every obligation the check names."""
    for source in body.premise_sources:
        if (source.path, source.lines) not in claimed:
            return (
                f"the premise cites {source.path}, which is not a source of the obligations' claims"
            )
    for steps in (body.left, body.right):
        problem = _trace_problem(
            TraceBody(entry_point=body.entry_point, steps=steps), refs, packages
        )
        if problem is not None:
            return problem
    by_observation = {step.expect.observation: step for step in body.steps}
    for pair in body.equal:
        for name in (pair.left, pair.right):
            if not set(refs) <= set(by_observation[name].expect.obligations):
                return f"pair {pair.left}/{pair.right} does not test every obligation the check names: {', '.join(refs)}"
    return None


def _json(text: str) -> Any:
    """A JSON value the model wrote as text. ValueError unless the text is JSON, which the caller reports as a refusal."""
    return decode_json(text)


def _controls_json(text: str) -> Any:
    """The controls text as JSON. The model's recorded slip is one extra ] before the final }: that bracket is dropped only
    when the text does not decode as sent, and text that still does not decode is refused with its original error."""
    try:
        return decode_json(text)
    except ValueError as exc:
        stripped = text.rstrip()
        if not stripped.endswith("]]]}"):
            raise
        try:
            return decode_json(stripped.removesuffix("]]]}") + "]]}")
        except ValueError:
            raise exc from None


def _listed(controls: Any, refs: list[str]) -> Any:
    """The decoded controls with each field as a list of sequences. Three recorded shapes have one reading and are read so: a
    sequence wrapped with the name of an obligation the check tests, or with no name, and one sequence given where a list of
    them belongs.
    Any other shape is left as it is, for the schema to refuse."""
    if not isinstance(controls, dict):
        return controls
    read = dict(controls)
    for name in ("known_good", "known_bad"):
        rows = controls.get(name)
        if not isinstance(rows, list) or not all(isinstance(row, dict) for row in rows):
            continue
        if all(
            row.keys() == {"sequence"}
            or (
                row.keys() == {"obligation", "sequence"}
                and isinstance(row["obligation"], str)
                and _resolve(row["obligation"], refs) in refs
            )
            for row in rows
        ):
            read[name] = [row["sequence"] for row in rows]
        elif all(
            row.keys() == {"step", "observation", "outcome"} and isinstance(row["step"], str)
            for row in rows
        ):
            # A sequence observes each step once, so rows that name distinct steps can only be one sequence.
            if len({row["step"] for row in rows}) == len(rows):
                read[name] = [rows]
    return read


def _each[T: Wire](rows: Sequence[Any], model: type[T], what: str) -> tuple[list[T], list[str]]:
    """Each row validated on its own. A row that does not fit becomes a note naming its id, when it has one, and the others go on."""
    fitted: list[T] = []
    notes: list[str] = []
    for row in rows:
        try:
            fitted.append(model.model_validate(row))
        except ValueError as exc:
            name = f" {row['id']}" if isinstance(row, dict) and "id" in row else ""
            notes.append(f"{what}{name} was refused: {reason(exc)}")
    return fitted, notes


def _outcome(out: OutcomeOut) -> Returns | Raises:
    if out.kind == "returns" and out.value and not out.exception:
        return Returns(value=_json(out.value))
    if out.kind == "raises" and out.exception and not out.value:
        return Raises(exception=out.exception)
    raise ValueError(f"a {out.kind} outcome names its own field only")


def _step_record(out: StepOut) -> Construct | Call:
    """The step as a record. A refusal names the step, so the note fed back says where the fault is."""
    try:
        return _built_step(out)
    except ValueError as exc:
        raise ValueError(f"step {out.id}: {reason(exc)}") from exc


def _built_step(out: StepOut) -> Construct | Call:
    args = [_json(arg) for arg in out.args]
    expect = Expected(
        observation=out.expect.observation,
        obligations=out.expect.obligations,
        outcome=_outcome(out.expect.outcome),
    )
    if out.op == "construct" and out.repeat != 1:
        raise ValueError("a construct step may not repeat: only a setup call repeats")
    if out.op == "construct" and out.target and not out.receiver and not out.method:
        return Construct(id=out.id, target=out.target, args=args, expect=expect)
    if out.op == "call" and out.receiver and out.method and not out.target:
        return Call(
            id=out.id,
            receiver=out.receiver,
            method=out.method,
            args=args,
            repeat=out.repeat,
            expect=expect,
        )
    raise ValueError(f"step {out.id} names the fields of the other operation")


def _records(steps: list[StepOut]) -> list[Construct | Call | Loop]:
    """The steps as records. A loop step lists in args the IDs of the call steps it runs, which follow it directly in that
    order and become its steps; its own outcome is always to return null, whatever was written."""
    records: list[Construct | Call | Loop] = []
    index = 0
    while index < len(steps):
        step = steps[index]
        if step.op != "loop":
            records.append(_step_record(step))
            index += 1
            continue
        try:
            names = [_json(arg) for arg in step.args]
            inner = steps[index + 1 : index + 1 + len(names)]
            if not names or [item.id for item in inner] != names:
                raise ValueError(
                    "a loop lists in args the IDs of the call steps it runs, which follow it directly in that order"
                )
            calls = [_step_record(item) for item in inner]
            if not all(isinstance(call, Call) for call in calls):
                raise ValueError("a loop runs only call steps")
            records.append(
                Loop(
                    id=step.id,
                    times=step.repeat,
                    steps=[call for call in calls if isinstance(call, Call)],
                    expect=Expected(
                        observation=step.expect.observation,
                        obligations=step.expect.obligations,
                        outcome=Returns(value=None),
                    ),
                )
            )
        except ValueError as exc:
            raise ValueError(f"step {step.id}: {reason(exc)}") from exc
        index += 1 + len(names)
    return records


def _trace_body(out: BodyOut) -> TraceBody:
    if any(step.execution for step in out.steps):
        raise ValueError("a trace step names an execution, which only a relation's steps take")
    return TraceBody(
        entry_point=out.entry_point,
        initial_state=_json(out.initial_state),
        steps=_records(out.steps),
    )


def _proof_body(out: BodyOut) -> ProofBody:
    return ProofBody(
        source=out.source,
        stated_property=out.stated_property,
        theorem=out.theorem or None,
        allowed_imports=out.allowed_imports,
        permitted_axioms=out.permitted_axioms,
        assumptions=out.assumptions,
        model_of=[
            ModelLink.model_validate({**item.model_dump(), "lines": item.lines or None})
            for item in out.model_of
        ],
    )


TRACE_FIELDS = ("entry_point", "steps")
PROOF_FIELDS = (
    "source",
    "stated_property",
    "theorem",
    "allowed_imports",
    "permitted_axioms",
    "assumptions",
    "model_of",
)


RELATION_FIELDS = ("entry_point", "premise", "premise_sources", "steps", "equal")


def _relation_body(out: BodyOut) -> RelationBody:
    if any(step.execution not in ("left", "right") for step in out.steps):
        raise ValueError("a relation step names neither execution, left or right")
    return RelationBody(
        entry_point=out.entry_point,
        premise=out.premise,
        premise_sources=[
            Place.model_validate({**item.model_dump(), "lines": item.lines or None})
            for item in out.premise_sources
        ],
        left=_records([step for step in out.steps if step.execution == "left"]),
        right=_records([step for step in out.steps if step.execution == "right"]),
        equal=[Pair(left=pair.left, right=pair.right) for pair in out.equal],
    )


def _body(row: CheckOut) -> TraceBody | RelationBody | ProofBody:
    """The record body a proposed check's one body shape becomes: a trace fills only the trace fields, a relation only the
    relation fields, and a z3 or lean check only the proof fields. ValueError on a field of another kind, or on a missing
    field of its own."""
    out = BodyOut.model_validate(row.body)
    own = {"trace": TRACE_FIELDS, "relation": RELATION_FIELDS}.get(row.kind, PROOF_FIELDS)
    stray = [
        name
        for name in dict.fromkeys((*TRACE_FIELDS, *RELATION_FIELDS, *PROOF_FIELDS))
        if name not in own and getattr(out, name) not in ("", [])
    ]
    if (
        row.kind != "trace"
    ):  # the empty object is what a proof body sends when it has no initial state
        if out.initial_state not in ("", "{}"):
            stray.append("initial_state")
        if ControlsOut.model_validate(_controls_json(row.controls)) != ControlsOut():
            stray.append("controls")
    if stray:
        raise ValueError(f"a {row.kind} check does not take {', '.join(stray)}")
    if row.kind == "trace":
        return _trace_body(out)
    if row.kind == "relation":
        return _relation_body(out)
    return _proof_body(out)


def _controls(out: ControlsOut) -> Controls:
    def sequences(rows: list[list[ObservationOut]]) -> list[list[Observation]]:
        return [
            [
                Observation(
                    step=item.step, observation=item.observation, outcome=_outcome(item.outcome)
                )
                for item in row
            ]
            for row in rows
        ]

    return Controls(known_good=sequences(out.known_good), known_bad=sequences(out.known_bad))


def _outside_loops(controls: Controls, body: TraceBody | RelationBody | ProofBody) -> Controls:
    """The controls with no entry for a step inside a loop: a loop has one entry, as one observation."""
    if not isinstance(body, TraceBody):
        return controls
    inner = {item.id for step in body.steps if isinstance(step, Loop) for item in step.steps}

    def kept(rows: list[list[Observation]]) -> list[list[Observation]]:
        return [[entry for entry in row if entry.step not in inner] for row in rows]

    return Controls(known_good=kept(controls.known_good), known_bad=kept(controls.known_bad))


def _check(
    ctx: Context, row: CheckOut, digests: dict[str, str], packages: set[str], runner: Runner
) -> Check | str:
    """The Check record a proposed check becomes, or the engine's reason for refusing it."""
    try:
        refs = list(dict.fromkeys(_resolve(ref, digests) for ref in row.obligations))
        unknown = [ref for ref in refs if ref not in digests]
        if not refs or unknown:
            return f"check {row.id} names no open obligation of this FAS: {', '.join(unknown) or 'none'}"
        row = row.model_copy(update={"body": _full_steps(row.body, refs)})
        read = _listed(_controls_json(row.controls), refs)
        controls = _controls(ControlsOut.model_validate(read))
        body = _body(row)
        controls = _outside_loops(controls, body)
        if isinstance(body, TraceBody):
            problem = _trace_problem(body, refs, packages)
            if problem is not None:
                return f"check {row.id}: {problem}"
            ok, reasons = execute.controls_ok(body, controls, refs)
            if not ok:
                return f"check {row.id}: {'; '.join(reasons)}"
        elif isinstance(body, RelationBody):
            obligations = [ctx.get(digests[ref], Obligation) for ref in refs]
            claimed = {
                (source.path, source.lines)
                for claim in _claims(ctx, obligations)
                for source in claim.sources
            }
            problem = _relation_problem(body, refs, packages, claimed)
            if problem is not None:
                return f"check {row.id}: {problem}"
        else:
            if row.kind == "z3":
                execute.check_script(body.source)
            else:
                if _trivial(body):
                    return f"check {row.id} is refused: its Lean statement is literally True, so it proves nothing"
                audited = runner.audit_lean(body)
                if audited["status"] != "accepted":
                    return f"check {row.id}: the approved Lean statement failed its audit: {audited['detail'][:300]}"
            for source in body.model_of:
                ctx.source(source.path, source.lines)  # the code a model stands for must be pinned
        return Check(
            id=row.id,
            kind=CheckKind(row.kind),
            obligations=refs,
            body=body,
            controls=controls,
            coverage=row.coverage,
            depends=[digests[ref] for ref in refs],
        )
    except ValueError as exc:  # a pydantic error is a ValueError too
        return f"check {row.id} was refused: {reason(exc)}"


def _narrowed(check: Check, sound: list[str]) -> Check:
    """The check kept to the obligations it tests soundly. Each step keeps the refs it tests among those. A step that tests
    only obligations dropped here is refused when a later step tests a kept one, since its mismatch would be a contradiction
    of a kept obligation it does not test; a setup step that tests none stays. The steps after the last step that tests a
    kept obligation are removed, which cannot change what earlier steps observe. Each control sequence is cut to the kept
    steps, and a known-bad one stays only if it still differs at a step that tests a kept obligation. Raises ValueError when
    the narrowed check is not valid, including when a kept obligation is left without a known-bad sequence."""
    if isinstance(check.body, RelationBody):
        raise ValueError("a relation tests all its obligations or none, so it cannot be narrowed")
    depends = [
        digest for ref, digest in zip(check.obligations, check.depends, strict=True) if ref in sound
    ]
    body = check.body
    controls = check.controls
    if isinstance(body, TraceBody):
        last = max(
            index
            for index, step in enumerate(body.steps)
            if any(ref in sound for ref in step.expect.obligations)
        )
        data = body.model_dump(mode="json")
        data["steps"] = data["steps"][: last + 1]
        for step, dumped in zip(body.steps[: last + 1], data["steps"], strict=True):
            refs = [ref for ref in step.expect.obligations if ref in sound]
            if not refs and step.expect.obligations:
                raise ValueError(
                    f"step {step.id} tests only obligations this check was not qualified for"
                )
            dumped["expect"]["obligations"] = refs
        body = TraceBody.model_validate(data)
        tagged = {step.id for step in body.steps if step.expect.obligations}
        controls = Controls(
            known_good=[row[: last + 1] for row in controls.known_good],
            known_bad=[
                row[: last + 1]
                for row in controls.known_bad
                if tagged & set(execute._mismatched(body, row[: last + 1]))
            ],
        )
        ok, reasons = execute.controls_ok(body, controls, sound)
        if not ok:
            raise ValueError("; ".join(reasons))
    return Check(
        id=check.id,
        kind=check.kind,
        obligations=sound,
        body=body,
        controls=controls,
        coverage=check.coverage,
        depends=depends,
    )


def _returned(
    issues: Sequence[tuple[IssueOut, Collection[str]]],
    open_refs: Collection[str],
    counts: dict[str, int],
) -> tuple[dict[str, str], dict[str, str], dict[str, int], str]:
    """The obligations a round sends back to be refined, with the reason; those sent back MAX_REFINEMENTS times already,
    which are gapped instead; the counts after this round, by obligation ID as in the FAS loop, so a rewrite does not
    restart them; and the note to the refinement, which names only what is returned. Each issue comes with the obligations
    its reviewer was shown. One that names no open obligation may mean any of those, so it returns them and counts under "";
    once that is spent it is ignored, because it cannot say which obligation to gap."""
    returned: dict[str, str] = {}
    spent: dict[str, str] = {}
    keys: set[str] = set()
    lines: list[str] = []
    for issue, shown in issues:
        named = _open_named(issue.obligations, open_refs)
        sent = [ref for ref in named if counts.get(ref.rsplit("@", 1)[0], 0) < scl.MAX_REFINEMENTS]
        if sent or (not named and counts.get("", 0) < scl.MAX_REFINEMENTS):
            lines.append(
                f"{', '.join(sent) or 'one of ' + ', '.join(shown)} is not atomic or accurate: {issue.reason or 'see the sources'}"
            )
        for ref in named or shown:
            key = ref.rsplit("@", 1)[0] if named else ""
            why = issue.reason or "see the sources"
            if counts.get(key, 0) < scl.MAX_REFINEMENTS:
                returned.setdefault(ref, why)
                keys.add(key)
            elif named:
                spent.setdefault(ref, why)
    returned = {ref: why for ref, why in returned.items() if ref not in spent}
    counted = {**counts, **{key: counts.get(key, 0) + 1 for key in keys}}
    return returned, spent, counted, "; ".join(lines)


def _unconfirmed(check: Check, row: VerdictOut) -> list[str]:
    """The answers a qualified proof or relation check's Discriminator did not confirm. A proof is qualified only when all
    three hold, and a relation only when its premise follows; a trace and a check not qualified have none."""
    if row.verdict != "qualified":
        return []
    if isinstance(check.body, RelationBody):
        answers = {"premise_follows": row.premise_follows}
    elif isinstance(check.body, ProofBody):
        answers = {
            "states_obligation": row.states_obligation,
            "not_weaker": row.not_weaker,
            "assumptions_acceptable": row.assumptions_acceptable,
        }
    else:
        return []
    return [name for name, answer in answers.items() if not answer]


def _reached(run: RunRecord, check: Check, ref: str) -> bool:
    """Whether the run observed the obligation: a proof run or an error did; a trace did if it reached every step that
    tests it. A replay that stopped before one of them left the obligation unattempted."""
    if run.outcome is RunOutcome.ERROR or not isinstance(check.body, TraceBody):
        return True
    return not any(
        ref in step.expect.obligations and step.id in run.unattempted for step in check.body.steps
    )


def _gap(ctx: Context, digest: str, ref: str, label: GapLabel, text: str) -> None:
    gap = ctx.put(Gap(ref=ref, label=label, reason=text, depends=[digest]))
    ctx.event("gap", gap, text)


def _refusals(ctx: Context) -> dict[str, str]:
    """Why an amendment for each claim was refused in this audit, by claim ID: the first refusal naming it, so its gap
    and notes never change once written."""
    found: dict[str, str] = {}
    for event in ctx.events():
        if event.kind == AMENDMENT_REFUSED:
            refusal = decode_json(event.note)
            for claim in refusal["claims"]:
                found.setdefault(claim, refusal["reason"])
    return found


def _amend(
    ctx: Context, approved: dict[str, str], raised: list[tuple["_Batch", IssueOut]]
) -> Status | None:
    """Take up the round's cas_issues. Those naming a claim no amendment was refused for in this audit are drafted, with
    all their claims, into one amendment and judged; a ready amendment re-enters drafting. A refused one leaves the
    approved CAS in force: it is journaled at once in one event, each claim gets one inconclusive gap with its first
    refusal's reason, and every cas_issue is then treated as a revision with the reasons as its batch's note, so the
    round goes on and no cas_issue whose claims were all refused is amended again. A round that resumes finds the event
    and makes the same notes and gaps as the first attempt, and sends no call again."""
    refused = _refusals(ctx)
    fresh = [issue for _, issue in raised if not set(issue.claim_ids) <= set(refused)]
    if fresh:
        amended = scl.amend(
            ctx,
            [
                scl.DeficiencyOut(
                    claim_ids=issue.claim_ids, reason=issue.reason or "see the sources"
                )
                for issue in fresh
            ],
        )
        if not isinstance(amended, scl.Refused):
            return amended
        claims = sorted({claim for issue in fresh for claim in issue.claim_ids})
        ctx.event(
            AMENDMENT_REFUSED,
            note=json_bytes({"claims": claims, "reason": amended.reason}).decode(),
        )
        refused = _refusals(ctx)
    recorded = {event.record for event in ctx.events() if event.kind == "gap"}
    for claim in sorted({claim for _, issue in raised for claim in issue.claim_ids}):
        # Written after the event and only when missing, so a stop between them is repaired on resume.
        gap = Gap(
            ref=claim,
            label=GapLabel.INCONCLUSIVE,
            reason=f"{REFUSED_REASON}{refused[claim]}",
            depends=[approved[claim]],
        )
        digest = ctx.put(gap)
        if digest not in recorded:
            ctx.event("gap", digest, gap.reason)
    for batch, issue in raised:
        why = "; ".join(dict.fromkeys(refused[claim] for claim in issue.claim_ids))
        batch.notes.append(
            f"A cas_issue on {', '.join(issue.claim_ids)} was treated as a revision: the approved specification stays "
            f"in force, since the amendment for those claims was refused: {why}"
        )
    return None


def _proposal(
    ctx: Context,
    obligations: list[str],
    checks: list[str],
    notes: str,
    blocked: dict[str, CheckKind],
) -> None:
    ctx.put(
        Proposal(
            round=ctx.meter.rounds["ivl"],
            obligations=obligations,
            checks=checks,
            blocked=blocked,
            notes=notes,
            depends=[*obligations, *checks],
        )
    )


def _order(
    ledger: Ledger, claims: Sequence[Claim], digest: str, obligation: Obligation
) -> tuple[bool, int, int]:
    """The rank a round takes an open obligation at, lowest first. Cornerstones come first; then the obligation whose
    claims the most claims depend on, counting its own claims and every claim that depends on them through depends_on or
    parent; then the obligation that the fewest proposal rounds have already asked about. Equal ranks keep the FAS order."""
    return (
        not obligation.cornerstone,
        -len(reached(list(claims), obligation.claim_ids)),
        len(ledger.proposals(digest)),
    )


def _unqualified_gaps(
    ctx: Context,
    ledger: Ledger,
    batch: Sequence[tuple[str, Obligation]],
    blocked: dict[str, CheckKind],
    returned: dict[str, str],
) -> None:
    """An obligation that stayed unqualified through its revisions gets a gap, with the last notes as the reason, or that it
    is returned to be refined again. An obligation blocked on a missing checker is held, not gapped."""
    for digest, obligation in batch:
        ref = ref_of(obligation)
        if ledger.settled(digest, ref) or ref in blocked:
            continue
        rounds = ledger.unqualified(digest, ref)
        if len(rounds) >= UNQUALIFIED_LIMIT and ref in returned:
            text = f"No check was run in {len(rounds)} rounds: it was returned to be refined: {returned[ref]}"
            _gap(ctx, digest, ref, GapLabel.UNATTEMPTED, text)
        elif len(rounds) >= UNQUALIFIED_LIMIT:
            last = max(rounds, key=lambda item: item.round)
            # The round's notes cover its whole batch: the reason keeps the lines that name this obligation.
            named = re.compile(rf"(?<![A-Za-z0-9._-]){re.escape(ref)}(?![0-9])")
            own = [line for line in last.notes.splitlines() if named.search(line)]
            _gap(
                ctx,
                digest,
                ref,
                GapLabel.UNATTEMPTED,
                f"No check qualified after {len(rounds)} revisions: "
                + ("\n".join(own) or "no check that tests it was accepted"),
            )


def _row_refs(row: Any) -> list[str]:
    """The refs a proposed check row names, read from the raw row, so a row that does not fit CheckOut still names its refs."""
    refs = row.get("obligations") if isinstance(row, dict) else None
    return [ref for ref in refs if isinstance(ref, str)] if isinstance(refs, list) else []


def _uncheckable(
    ledger: Ledger,
    entries: Sequence[UncheckableOut],
    batch: Sequence[tuple[str, Obligation]],
    proposed: set[str],
    blocked: dict[str, CheckKind],
) -> tuple[dict[str, str], list[str]]:
    """The gap reason each uncheckable entry earns, by ref, and a note for each entry that earns none. An entry earns its gap
    when its ref is of this batch, its reason is not blank, no proposed check names it, no stored check tests it and no
    missing checker blocks it. Every other entry is noted, so the Generator sees why it earned nothing."""
    digests = {ref_of(obligation): digest for digest, obligation in batch}
    gaps: dict[str, str] = {}
    notes: list[str] = []
    for entry in entries:
        ref = _resolve(entry.obligation, digests)
        if ref not in digests:
            notes.append(
                f"uncheckable entry for {ref} is ignored: it is not an obligation of this batch"
            )
        elif not entry.reason.strip():
            notes.append(f"uncheckable entry for {ref} is ignored: its reason is blank")
        elif ref in proposed:
            notes.append(
                f"uncheckable entry for {ref} is ignored: a check proposed this round names it"
            )
        elif ref in blocked:
            notes.append(
                f"uncheckable entry for {ref} is ignored: it waits for the {blocked[ref]} checker"
            )
        elif ledger.checks(digests[ref]):
            notes.append(f"uncheckable entry for {ref} is ignored: a stored check tests it")
        else:
            gaps.setdefault(
                ref, f"The Generator stated it cannot be checked: {entry.reason.strip()}"
            )
    return gaps, notes


def _uncheckable_gaps(ctx: Context, digests: dict[str, str], gaps: dict[str, str]) -> None:
    """Gap the refs that uncheckable entries earned, just before the round stores its proposal, after the propose and qualify
    calls. A crash between the two leaves the gaps stored and no proposal, so the resumed round asks about fewer obligations and
    checks.propose is asked again. Each ref is gapped once: a settled obligation is not in the resumed batch."""
    for ref, text in gaps.items():
        _gap(ctx, digests[ref], ref, GapLabel.UNSUPPORTED, text)


def _resolve(name: str, open_refs: Collection[str]) -> str:
    """The open ref a name stands for, as id@version or as the bare id; the name itself when no open ref has it."""
    return next((ref for ref in open_refs if name in (ref, ref.partition("@")[0])), name)


def _open_named(names: Iterable[str], open_refs: Collection[str]) -> set[str]:
    """The open refs that the names reach. A name is a ref as id@version, or the bare id, which reaches its open version."""
    resolved = {_resolve(name, open_refs) for name in names}
    return {ref for ref in open_refs if ref in resolved}


def _full_steps(body: dict[str, Any], refs: list[str]) -> dict[str, Any]:
    """The body with each step's obligations written as the check's full refs, so a step that names a bare id tests the ref it stands for."""

    def full(step: Any) -> Any:
        expect = step.get("expect") if isinstance(step, dict) else None
        if not isinstance(expect, dict) or not isinstance(expect.get("obligations"), list):
            return step
        names = [
            _resolve(ref, refs) if isinstance(ref, str) else ref for ref in expect["obligations"]
        ]
        return {**step, "expect": {**expect, "obligations": names}}

    steps = body.get("steps")
    return {**body, "steps": [full(step) for step in steps]} if isinstance(steps, list) else body


def execute_check(
    runner: Runner, audit: Audit, check: Check, image: str | None, *, timeout: int | None = None
) -> dict:
    """The RunRecord fields of one run of a check, with the seconds the runner took: a trace runs in the target's image, a
    proof in its checker. The timeout defaults to the loop's per-run limit for the check's kind."""
    started = time.monotonic()
    if check.kind is CheckKind.TRACE:
        limit = TRACE_SECONDS if timeout is None else timeout
        fields = runner.run_trace(Path(audit.repo), audit.revision, image, check, timeout=limit)
    elif check.kind is CheckKind.RELATION:
        # shortcut: each execution may take the whole trace limit, so a relation can take twice it; split the limit when a relation's runs are too slow.
        limit = TRACE_SECONDS if timeout is None else timeout
        fields = _relation_run(runner, audit, image, check, limit)
    else:
        limit = PROOF_SECONDS if timeout is None else timeout
        if check.kind is CheckKind.Z3:
            fields = runner.run_z3(check, timeout=limit)
        else:
            fields = runner.run_lean(check, timeout=limit)
    return {**fields, "seconds": time.monotonic() - started}


def _relation_run(
    runner: Runner, audit: Audit, image: str | None, check: Check, timeout: int
) -> dict:
    """The RunRecord fields of a relation run. Each execution runs once as a trace of the entry point, in fresh state. The run
    passes when both ran every step and every pair holds the same value, fails when a pair differs, and errors when an
    execution could not run to its end, a pair compares no value (a raise, or two nulls), or a step outside the pairs did
    not match, since the pairs were then compared from another starting condition. A paired call's expectation is a guess and
    decides nothing."""
    body = check.body
    if not isinstance(body, RelationBody):
        raise ValueError("a relation run needs a relation check")
    sides = []
    for steps in (body.left, body.right):
        execution = Check(
            id=check.id,
            kind=CheckKind.TRACE,
            obligations=check.obligations,
            body=TraceBody(entry_point=body.entry_point, steps=steps),
            depends=check.depends,
        )
        sides.append(
            runner.run_trace(Path(audit.repo), audit.revision, image, execution, timeout=timeout)
        )
    left, right = sides
    observations = [*left["observations"], *right["observations"]]
    seen = {item.observation: item for item in observations}
    pairs = [
        (seen[pair.left], seen[pair.right])
        for pair in body.equal
        if pair.left in seen and pair.right in seen
    ]
    # A pair that compares no value cannot be judged, so the relation is incomplete.
    incomplete = any(
        side["outcome"] is RunOutcome.ERROR or side["unattempted"] for side in sides
    ) or any(uncompared(first, second) for first, second in pairs)
    paired = {name for pair in body.equal for name in (pair.left, pair.right)}
    setup = {step.id for step in [*body.left, *body.right] if step.expect.observation not in paired}
    unmet: list[str] = []
    for side in sides:
        # The first step of the execution that missed its starting condition: later ones may only follow from it.
        wrong = [item.step for item in side["observations"] if not item.matched]
        first = next((step for step in wrong if step in setup), None)
        if first is not None:
            unmet.append(f"starting condition not reached: step {first} did not match")
        elif side["unattempted"] and side["unattempted"][0] in setup:
            step = side["unattempted"][0]
            unmet.append(f"starting condition not reached: step {step} was not attempted")
    differs = any(not same_outcome(first, second) for first, second in pairs)
    if incomplete or unmet:
        outcome = RunOutcome.ERROR
    else:
        outcome = RunOutcome.FAILED if differs else RunOutcome.PASSED
    return {
        "revision": audit.revision,
        "image": image,
        "tool": left["tool"],
        "entry_point": body.entry_point,
        "observations": observations,
        "unattempted": [*left["unattempted"], *right["unattempted"]],
        "pairs": list(body.equal),
        "outcome": outcome,
        "limits": list(dict.fromkeys([*unmet, *left["limits"], *right["limits"], RELATION_LIMIT])),
    }


def run_record(audit: Audit, digest: str, check: Check, fields: dict) -> RunRecord:
    if check.kind in BEHAVIORAL_KINDS:
        return RunRecord(check=digest, depends=[digest], **fields)
    body = check.body
    if not isinstance(body, ProofBody):
        raise ValueError("a proof run needs a proof check")
    status = ProofStatus(fields["status"])
    limits = [PROOF_LIMIT, STATEMENT_LIMIT, *([] if body.model_of else [NO_MODEL_LIMIT])]
    return RunRecord(
        check=digest,
        revision=audit.revision,
        image=fields["image"],
        tool=fields["tool"],
        outcome=PROOF_OUTCOMES[status],
        limits=limits,
        proof=ProofResult(
            status=status,
            detail=fields["detail"] or status.value,
            counterexample=fields.get("counterexample"),
        ),
        seconds=fields["seconds"],
        depends=[digest],
    )


def replay(
    runner: Runner, audit: Audit, record: RunRecord, check: Check
) -> tuple[RunRecord | None, str | None]:
    """A fresh run of a recorded check against the audit's pinned revision, as the loop runs it, or None with the plain
    reason it cannot run. It only looks up the recorded image, never builds one, and stores nothing."""
    try:
        image = record.image
        if check.kind in BEHAVIORAL_KINDS:
            if image is None or not runner.trace_image_built(image):
                return None, IMAGE_GONE
        else:
            missing = _checker_missing(runner, {check.kind})
            if missing is not None:
                return None, missing
        started = time.monotonic()
        # A z3 check may solve three times, so a proof gets half the limit.
        seconds = REPLAY_SECONDS if check.kind in BEHAVIORAL_KINDS else REPLAY_SECONDS // 2
        fields = execute_check(runner, audit, check, image, timeout=seconds)
        if time.monotonic() - started >= REPLAY_SECONDS:
            return None, f"The replay did not finish in {REPLAY_SECONDS} seconds"
        return run_record(audit, record.check, check, fields), None
    except (OSError, RuntimeError, ValueError) as exc:
        return None, f"The runner cannot replay this check: {str(exc)[:300]}"


def _mismatched(run: RunRecord, check: Check, ref: str) -> bool:
    if run.proof is not None:
        return run.proof.status is ProofStatus.REFUTED
    return bool(unmatched(run, check, ref))


def _reproduces(run: RunRecord, check: Check, again: RunRecord, ref: str) -> bool:
    """Whether a fresh run shows the same mismatch: the same unmatched observations, or the same refutation. An errored fresh
    run shows nothing."""
    if again.outcome is RunOutcome.ERROR:
        return False
    if run.proof is not None or again.proof is not None:
        return (
            run.proof is not None
            and again.proof is not None
            and run.proof.status is ProofStatus.REFUTED
            and again.proof.status is ProofStatus.REFUTED
        )
    mismatch = unmatched(run, check, ref)
    return bool(mismatch) and mismatch == unmatched(again, check, ref)


def _cited_problems(
    out: FindingOut, runs: dict[str, tuple[RunRecord, Check]], ref: str, proof_required: bool
) -> tuple[list[str], list[str], list[Cite]]:
    """The engine's checks on a proposed finding, before any Discriminator sees it: the runs it cites, the observations
    it cites (only steps that expect the obligation count), and its verdict's rule. A supports finding on an obligation
    whose evidence is proof must cite a validated proof. Returns the problems, the cited run digests and the citations."""
    problems: list[str] = []
    if not out.statement.strip():
        problems.append("it has no statement")
    if not out.runs:
        problems.append("it cites no run")
    if any(digest not in runs for digest in out.runs):
        problems.append("it cites runs that are not its evidence")
    cited = [digest for digest in dict.fromkeys(out.runs) if digest in runs]
    if any(runs[digest][0].outcome is RunOutcome.ERROR for digest in cited):
        problems.append("it cites a run that errored, so the run is not evidence")
    steps = {digest: set(expecting_steps(runs[digest][1], ref)) for digest in cited}
    observed = []
    citations: list[Cite] = []
    for row in out.cited:
        try:
            citation = Cite(step=row.step, observation=row.observation)
        except ValueError:
            problems.append(f"it cites {row.step}/{row.observation}, which is not a valid id")
            continue
        found = [
            (digest, item)
            for digest in cited
            for item in runs[digest][0].observations
            if item.step in steps[digest]
            and (item.step, item.observation) == (row.step, row.observation)
        ]
        if not found:
            problems.append(f"it cites {row.step}/{row.observation}, which its runs do not show")
        observed.extend(found)
        citations.append(citation)
    if out.verdict == "contradicts":
        # Only a run's standing mismatch can contradict: a trace's cut, after which a step ran from a state the trace did not
        # reach, or a relation's pair that differs. A refuted proof stands on its own.
        refuted = any(
            runs[digest][0].proof is not None and _mismatched(runs[digest][0], runs[digest][1], ref)
            for digest in cited
        )
        standing_cites = [
            (digest, item)
            for digest, item in observed
            if item.observation in standing(*runs[digest])
        ]
        later: set[tuple[str, str]] = set()
        for digest, item in observed:
            if (digest, item) in standing_cites:
                continue
            if isinstance(runs[digest][1].body, RelationBody):
                problems.append(
                    f"it cites {item.step}/{item.observation}, which is not in a pair that differs, so it is no contradiction"
                )
            elif not item.matched and standing_cites:
                later.add((item.step, item.observation))
            elif not item.matched:
                problems.append(
                    f"it cites {item.step}/{item.observation}, which follows an earlier step that did not match or was not "
                    "attempted, or differs only in how a constructed object is described, so it is no contradiction"
                )
        # Beside a cited mismatch that stands, a later one costs only its own citation, unless it stands in another run.
        later -= {(item.step, item.observation) for _, item in standing_cites}
        citations = [cite for cite in citations if (cite.step, cite.observation) not in later]
        if not refuted and not standing_cites:
            problems.append(
                "a contradiction needs the cited cut mismatch of a trace run, a pair that differs in a relation run, "
                "or a refuted proof"
            )
    elif out.verdict == "supports":
        if any(not passes(runs[digest][0], runs[digest][1], ref) for digest in cited):
            problems.append("a supports finding cites a run that did not pass the obligation")
        if any(item.observation not in agreeing(*runs[digest]) for digest, item in observed):
            problems.append("a supports finding cites a step that did not match")
        if proof_required and not any(validated(runs[digest][0]) for digest in cited):
            problems.append("this obligation needs a validated proof, and the finding cites none")
    return problems, cited, [] if problems else citations


def _exercise_problem(
    judged: ConfirmOut | AssessOut, known, cited: list[str], ref: str
) -> str | None:
    """The engine's check on a positive review of a supports finding: the observed steps must exercise the obligation. A
    validated proof exercises its statement by itself; otherwise each step the review names must be a matched step that
    tests it."""
    if not judged.exercised:
        return "the observed steps do not exercise the obligation's statement"
    proven = any(validated(known[digest][0]) for digest in cited)
    # Tagged and agreeing in the same run: a step that only another run tags, or only another run agrees with, does not count.
    good = {
        item.step
        for digest in cited
        for item in known[digest][0].observations
        if item.observation in agreeing(*known[digest])
        and item.step in expecting_steps(known[digest][1], ref)
    }
    named_bad = [step for step in judged.steps if step not in good]
    if named_bad or (not judged.steps and not proven):
        named = ", ".join(named_bad) or "none was named"
        return f"the steps named do not test the obligation as matched steps: {named}"
    return None


def _assessing(
    digest: str, obligation: Obligation, material: list[Source], shown: list[dict[str, Any]]
) -> Request:
    """The blind first review: a Discriminator assesses the obligation from the runs shown, never the Generator's proposal."""
    return Request(
        "discriminator",
        "findings.assess",
        artifact={"review": 1, "obligation": _obligation_wire(obligation), "runs": shown},
        schema=ASSESS_SCHEMA,
        sources=material,
        parse=AssessOut.model_validate,
        obligations=[digest],
    )


def _assessed(
    out: AssessOut, proposed: Verdict, known: dict[str, tuple[RunRecord, Check]], ref: str
) -> Critique:
    """The critique a blind review gives. Its verdict counts only when it is the proposed one and passes the engine's check
    on a positive review. Any other answer is a negative critique that says what the reviewer concluded. A contradiction
    reaches this review only after the engine saw its mismatch in a fresh run, so the reviewer is not asked about that. The
    steps it names must be matched steps among the runs shown, which for a supports finding are all the fresh runs of the obligation."""
    assessed = Verdict(out.verdict)
    if assessed is not proposed:
        return Critique(
            agent="findings.assess.1",
            verdict=CritiqueVerdict.REJECTED,
            notes=f"assessed {assessed.value}: {out.notes}",
            blind=True,
            assessed=assessed,
        )
    trouble, positive = None, CritiqueVerdict.REPRODUCED
    if proposed is Verdict.SUPPORTS:
        trouble = _exercise_problem(out, known, list(known), ref)
        positive = CritiqueVerdict.CONFIRMED
    return Critique(
        agent="findings.assess.1",
        verdict=CritiqueVerdict.REJECTED if trouble else positive,
        notes=trouble or out.notes,
        blind=True,
        assessed=assessed,
    )


def _blind_runs(
    history: list[tuple[str, RunRecord, Check]],
    ref: str,
    reproduction: tuple[str, RunRecord, Check] | None = None,
) -> list[dict[str, Any]]:
    """The runs the blind review is shown, the same whichever verdict was proposed: the obligation's fresh runs, without an
    errored run that a non-errored run of its check superseded, then the reproduction, each run once."""
    answered = {run.check for _, run, _ in history if run.outcome is not RunOutcome.ERROR}
    unique: dict[str, tuple[RunRecord, Check]] = {}
    for digest, run, check in [
        *history,
        *([reproduction] if reproduction is not None else []),
    ]:
        if run.outcome is RunOutcome.ERROR and run.check in answered:
            continue
        unique.setdefault(digest, (run, check))
    return [_run_wire(digest, run, check, ref) for digest, (run, check) in unique.items()]


def _same_mismatch(
    run: RunRecord, check: Check, again: RunRecord, shorter: Check, ref: str
) -> bool:
    """Whether a reduced run shows the original's mismatch: the same cut step ID, and the same observation with the same
    observed outcome. `unmatched` compares the cut observation's ID, its observed value and its sha256, the comparison a
    reproduction makes, and the cut step ID is compared on its own. An errored run shows nothing."""
    return (
        again.outcome is not RunOutcome.ERROR
        and cut_step(again, shorter) == cut_step(run, check)
        and unmatched(again, shorter, ref) == unmatched(run, check, ref)
    )


def _without_step(controls: Controls, step_id: str) -> Controls:
    """The controls with one step's observation removed from every sequence, so they still hold one per remaining step."""

    def drop(rows: list[list[Observation]]) -> list[list[Observation]]:
        return [[item for item in row if item.step != step_id] for row in rows]

    return Controls(known_good=drop(controls.known_good), known_bad=drop(controls.known_bad))


def _reduce(
    ctx: Context, runner: Runner, image: str, run: RunRecord, check: Check, ref: str
) -> str | None:
    """The smallest reproduction's run digest, or None when no step could be removed. The reduction is optional, so a
    failure of any kind leaves the corroborated finding without one. A failure between the two stores leaves the shorter
    check without its run: no evidence, but a check of the obligation that the loop has not run."""
    try:
        kept = _shrink(ctx, runner, image, run, check, ref)
        if kept is None:
            return None
        shorter, again = kept
        ctx.put(shorter)
        return ctx.put(again)
    except Exception:
        return None


def _shrink(
    ctx: Context, runner: Runner, image: str, run: RunRecord, check: Check, ref: str
) -> tuple[Check, RunRecord] | None:
    """Shorten a corroborated trace contradiction to the steps its mismatch needs. One pass, from the last step to the
    first: the cut step is kept, and so is a construct step that a kept call names as its receiver. A construct step that a
    kept step passes as a {"$ref": <id>} argument stays too, since the trace without it is refused. Each other step is removed with its observations, and the
    shorter trace must pass the structural checks a proposed check passes. It is run once on the same revision and image,
    each run within the wall-clock budget left, and the removal is kept when the run shows the same mismatch. No model is
    called. Returns the shortest check kept and its run, or None."""
    body = check.body
    # shortcut: a relation's reproduction keeps both executions whole, since no one step is cut; shorten each execution when a
    # relation's reproduction is too long to read.
    if not isinstance(body, TraceBody):
        return None
    cut = cut_step(run, check)
    if cut is None or not unmatched(run, check, ref):
        return None
    packages = _packages(_inventory(ctx))
    steps: list[Construct | Call | Loop] = list(body.steps)
    controls = check.controls
    kept: tuple[Check, RunRecord] | None = None
    runs_left = REDUCE_RUNS
    for step in reversed(body.steps):
        seconds = ctx.seconds_left()
        if runs_left == 0 or seconds < 1:
            break
        needed = {
            call.receiver
            for item in steps
            for call in (item.steps if isinstance(item, Loop) else [item])
            if isinstance(call, Call)
        }
        if step.id == cut or (isinstance(step, Construct) and step.id in needed):
            continue
        left = [item for item in steps if item.id != step.id]
        left_controls = _without_step(controls, step.id)
        try:
            trace = TraceBody(
                entry_point=body.entry_point, initial_state=body.initial_state, steps=left
            )
            shorter = Check(
                id=check.id,
                kind=check.kind,
                obligations=check.obligations,
                body=trace,
                controls=left_controls,
                coverage=check.coverage,
                qualification=Qualification(
                    status=check.qualification.status, notes=f"reduced from {run.check}"
                ),
                depends=check.depends,
            )
        except ValueError:
            continue
        if (
            _trace_problem(trace, shorter.obligations, packages) is not None
            or not (execute.controls_ok(trace, left_controls, shorter.obligations)[0])
        ):
            continue
        runs_left -= 1
        shorter_digest = digest_of(json_bytes(shorter.model_dump(mode="json")))
        fields = execute_check(
            runner, ctx.audit, shorter, image, timeout=min(TRACE_SECONDS, int(seconds))
        )
        again = run_record(ctx.audit, shorter_digest, shorter, fields)
        if _same_mismatch(run, check, again, shorter, ref):
            steps, controls = left, left_controls
            kept = (shorter, again)
    return kept


@dataclass
class _Case:
    """One obligation's finding as it is made: its runs, the Generator's proposal, and the reviews of it."""

    digest: str
    obligation: Obligation
    ref: str
    material: list[Source]  # the sources of the obligation's own claims
    history: list[tuple[str, RunRecord, Check]]  # its fresh runs
    answer: FindingOut
    runs: list[str]  # the runs the finding rests on
    cited: list[str]
    citations: list[Cite]
    critiques: list[Critique] = field(default_factory=list)
    reproduction: str | None = None
    # A contradiction whose mismatch a fresh run showed again: the original run's digest, and the fresh run.
    reproduced: tuple[str, RunRecord] | None = None
    again: RunRecord | None = None  # the reproduction, whatever it showed: stored with the finding

    @property
    def verdict(self) -> Verdict:
        return Verdict(self.answer.verdict)

    @property
    def known(self) -> dict[str, tuple[RunRecord, Check]]:
        return {digest: (run, check) for digest, run, check in self.history}


def _findings(
    ctx: Context,
    runner: Runner,
    image: str,
    ledger: Ledger,
    due: Sequence[tuple[str, Obligation, list[tuple[str, RunRecord, Check]]]],
) -> None:
    """Propose a finding on each obligation from its runs, then review each twice. The proposals are asked for together, and
    then the reviews, since no review sees another. A contradiction is reproduced in a fresh run first. The first review is
    blind: it assesses the runs without the proposal, and the finding is positive only when its verdict matches the
    proposal. The second review sees the proposal, as a corroboration (a contradiction) or a confirmation (a supports
    finding). Both are stored as critiques. A failed call costs only its own obligation's finding: the others are stored,
    and then the failure is raised."""
    sources = [_material(ctx, _claims(ctx, [obligation])) for _, obligation, _ in due]
    histories = [ledger.fresh_runs_of(digest, ref_of(obligation)) for digest, obligation, _ in due]
    answers = ctx.ask_each(
        [
            Request(
                "generator",
                "findings.propose",
                artifact={
                    "obligation": _obligation_wire(obligation),
                    "runs": [
                        _run_wire(d, run, check, ref_of(obligation)) for d, run, check in history
                    ],
                },
                schema=FINDING_SCHEMA,
                sources=material,
                parse=FindingOut.model_validate,
                obligations=[digest],
            )
            for (digest, obligation, _), material, history in zip(
                due, sources, histories, strict=True
            )
        ]
    )
    failures = [answer for answer in answers if isinstance(answer, Exception)]
    cases: list[_Case] = []
    for (digest, obligation, fresh), material, history, answer in zip(
        due, sources, histories, answers, strict=True
    ):
        if isinstance(answer, Exception) or answer.verdict == "open":
            continue
        ref = ref_of(obligation)
        problems, cited, citations = _cited_problems(
            answer,
            {d: (run, check) for d, run, check in history},
            ref,
            obligation.evidence is Evidence.PROOF,
        )
        runs = list(dict.fromkeys(cited or [run_digest for run_digest, _, _ in fresh]))
        case = _Case(digest, obligation, ref, material, history, answer, runs, cited, citations)
        cases.append(case)
        if problems:
            case.critiques.append(
                Critique(
                    agent="engine", verdict=CritiqueVerdict.REJECTED, notes="; ".join(problems)
                )
            )
        elif case.verdict is Verdict.CONTRADICTS:
            try:
                stop = ctx.gate()
                if stop is not None:
                    raise AgentStop(stop.reason, stop.action)
                _reproduce(ctx, runner, image, case)
            except Exception as exc:  # costs only this finding, as a failed call does
                failures.append(exc)
                cases.remove(case)
    reviewed = [case for case in cases if not case.critiques]
    reviews = ctx.ask_each([request for case in reviewed for request in _reviewing(case)])
    failures += [review for review in reviews if isinstance(review, Exception)]
    for case, first, second in zip(reviewed, reviews[::2], reviews[1::2], strict=True):
        if isinstance(first, Exception) or isinstance(second, Exception):
            cases.remove(case)
        else:
            case.critiques += [
                _assessed(first, case.verdict, case.known, case.ref),
                _second_critique(case, second),
            ]
    for case in cases:
        _store_finding(ctx, runner, image, case)
    if failures:
        raise failures[0]


def _witness(case: _Case) -> str:
    """The run of a contradiction to reproduce: the first one whose own mismatch the finding cites. Without one the finding
    rests on a refuted proof. A trace or relation mismatch is the bug, and a refuted proof alone is a model result, so a
    behavioural run still goes first."""
    known = case.known
    mismatched = [d for d in case.cited if _mismatched(*known[d], case.ref)]
    # Observation IDs are unique only within a check, so the step is compared too.
    cites = {(cite.step, cite.observation) for cite in case.citations}
    shown = [
        d
        for d in mismatched
        if any(
            (item.step, item.observation) in cites and item.observation in standing(*known[d])
            for item in known[d][0].observations
        )
    ]
    behavioural = [d for d in mismatched if known[d][1].kind in BEHAVIORAL_KINDS]
    return (shown or behavioural or mismatched)[0]


def _reproduce(ctx: Context, runner: Runner, image: str, case: _Case) -> None:
    """Run a contradiction's check again. A run that does not show the same mismatch rejects the finding."""
    known, primary = case.known, _witness(case)
    original, check = known[primary]
    again = run_record(
        ctx.audit, original.check, check, execute_check(runner, ctx.audit, check, image)
    )
    # Not stored before its reviews: a resumed round would show it to the Generator as one more run, and ask again.
    case.again = again
    case.reproduction = digest_of(json_bytes(again.model_dump(mode="json")))
    case.runs = list(dict.fromkeys([*case.runs, case.reproduction]))
    if not _reproduces(original, check, again, case.ref):
        case.critiques.append(
            Critique(
                agent="engine",
                verdict=CritiqueVerdict.REJECTED,
                notes="the fresh run did not show the same mismatch",
            )
        )
        return
    case.reproduced = (primary, again)


def _reviewing(case: _Case) -> list[Request]:
    """The two review requests of a finding: the blind assessment, then the corroboration or confirmation."""
    known, ref = case.known, case.ref
    if case.reproduced is not None:
        primary, again = case.reproduced
        original, check = known[primary]
        assert case.reproduction is not None
        blind = _blind_runs(case.history, ref, (case.reproduction, again, check))
        shown = [
            _run_wire(primary, original, check, ref),
            _run_wire(case.reproduction, again, check, ref),
        ]
        task, schema, parse = (
            "findings.corroborate",
            CORROBORATE_SCHEMA,
            CorroborateOut.model_validate,
        )
    else:
        blind = _blind_runs(case.history, ref)
        shown = [_run_wire(d, *known[d], ref) for d in case.cited]
        task, schema, parse = "findings.confirm", CONFIRM_SCHEMA, ConfirmOut.model_validate
    return [
        _assessing(case.digest, case.obligation, case.material, blind),
        Request(
            "discriminator",
            task,
            artifact={
                "review": 2,
                "obligation": _obligation_wire(case.obligation),
                "finding": {"statement": case.answer.statement, "verdict": case.verdict},
                "runs": shown,
            },
            schema=schema,
            sources=case.material,
            parse=parse,
            obligations=[case.digest],
        ),
    ]


def _second_critique(case: _Case, judged: CorroborateOut | ConfirmOut) -> Critique:
    if isinstance(judged, CorroborateOut):
        return Critique(
            agent="findings.corroborate.2",
            verdict=CritiqueVerdict(judged.verdict),
            notes=judged.notes,
        )
    trouble = (
        _exercise_problem(judged, case.known, case.cited, case.ref)
        if judged.verdict == "confirmed"
        else None
    )
    return Critique(
        agent="findings.confirm.2",
        verdict=CritiqueVerdict.REJECTED if trouble else CritiqueVerdict(judged.verdict),
        notes=trouble or judged.notes,
    )


def _store_finding(ctx: Context, runner: Runner, image: str, case: _Case) -> None:
    """Store a finding with its critiques. A corroborated contradiction is first reduced to its smallest reproduction."""
    positive = CORROBORATING if case.verdict is Verdict.CONTRADICTS else CONFIRMING
    # all() is true of no critiques, and an unreviewed finding is never corroborated.
    corroborated = bool(case.critiques) and all(
        critique.verdict in positive for critique in case.critiques
    )
    runs, reduced = case.runs, None
    if corroborated and case.reproduced is not None:
        original, check = case.known[case.reproduced[0]]
        reduced = _reduce(ctx, runner, image, original, check, case.ref)
        if reduced is not None:
            runs = [*runs, reduced]
    if case.again is not None:
        ctx.put(case.again)
    ctx.put(
        Finding(
            id=f"finding-{ctx.meter.rounds['ivl']}-"
            + hashlib.sha256(json_bytes({"obligation": case.ref, "runs": runs})).hexdigest()[:12],
            obligation=case.ref,
            verdict=case.verdict,
            state=FindingState.CORROBORATED if corroborated else FindingState.REJECTED,
            statement=case.answer.statement.strip() or "No statement was given.",
            proposer="findings.propose",
            runs=runs,
            reproduction=case.reproduction,
            reduced=reduced,
            cited=case.citations,
            critiques=case.critiques,
            depends=runs,
        )
    )


def _refer_fas(ctx: Context, fas: FasVersion, disputes: dict[str, int], note: str) -> Status:
    """A FAS issue returns to SCL: a new FAS version, unqualified, carries the engine's note to the FAS refinement."""
    digest = ctx.put(
        FasVersion(
            version=fas.version + 1,
            cas=fas.cas,
            obligations=fas.obligations,
            versions=fas.versions,
            merges=fas.merges,
            # The same CAS, so its disputes, with this return, and the judge's memory carry on to the next handoff.
            disputes=disputes,
            disputed=fas.disputed,
            objections=fas.objections,
            judged=fas.judged,
            qualification=Qualification(notes=note),
            depends=[fas.cas, *fas.obligations],
        )
    )
    ctx.set_fas(digest)
    return Status.DERIVING_FAS


def _held(
    ctx: Context,
    fas: FasVersion,
    blocked: dict[str, CheckKind],
    unready: dict[CheckKind, str],
    runnable: set[str],
    status: Status,
) -> Status | Hold:
    """The round's end. The audit holds for a missing checker when every open obligation is blocked on one: a check that
    needs it tests the obligation, and no check that can run may settle it. A proof obligation needs its checker, so a
    runnable check cannot settle it. Any other open obligation lets the loop go on. At the round cap no round can follow,
    so a checker that blocks any open obligation holds the audit for it."""
    if status is not Status.VERIFYING or not blocked:
        return status
    ledger = Ledger(ctx)
    capped = ctx.meter.rounds["ivl"] >= ctx.audit.budget.ivl_rounds
    reasons = []
    for digest in fas.obligations:
        obligation = ctx.get(digest, Obligation)
        ref = ref_of(obligation)
        if ledger.settled(digest, ref):
            continue
        if ref in blocked and (
            capped or not (ref in runnable and obligation.evidence is not Evidence.PROOF)
        ):
            reasons.append(unready[blocked[ref]])
        elif not capped:
            return status
    if not reasons:
        return status
    return Hold("; ".join(dict.fromkeys(reasons)), HoldAction.OPEN_SETTINGS)


def _guide(ctx: Context, ledger: Ledger, obligations: Sequence[str]) -> None:
    """A proposed fix for each supported bug: a corroborated contradiction that is not stale, and that the report classes as a
    bug. A budget stop skips the rest, so the report is still built; any other stop, such as a cancel, holds the audit as a
    call does."""
    stale = ctx.stale()
    for digest in obligations:
        obligation = ctx.get(digest, Obligation)
        ref = ref_of(obligation)
        for name, finding in ledger.findings(digest, ref):
            if (
                name in stale
                or finding.state is not FindingState.CORROBORATED
                or finding.verdict is not Verdict.CONTRADICTS
                or not ledger.is_bug(finding, ref)
            ):
                continue
            stop = ctx.gate()
            if stop is not None:
                if stop.action is HoldAction.RAISE_BUDGET:
                    return
                raise AgentStop(stop.reason, stop.action)
            _propose_fix(ctx, ledger, digest, obligation, name, finding)


def _propose_fix(
    ctx: Context,
    ledger: Ledger,
    digest: str,
    obligation: Obligation,
    name: str,
    finding: Finding,
) -> None:
    """One Generator call for a supported bug, stored as a Guidance record on its finding, its obligation and its witness.
    A stop, a failed or invalid answer, or an answer that names another obligation or run stores nothing, so the report is
    built without guidance for this bug. The call is not retried here."""
    ref = ref_of(obligation)
    # The smallest reproduction when there is one, else the reproduced run.
    witness = finding.reduced or finding.reproduction
    assert witness is not None  # a corroborated contradiction has its reproduction
    run, check = ledger.checked_run(witness)
    try:
        answer = ctx.ask(
            "generator",
            "guidance.propose",
            artifact={
                "obligation": _obligation_wire(obligation),
                "witness": _run_wire(witness, run, check, ref),
            },
            schema=GUIDANCE_SCHEMA,
            sources=_material(ctx, _claims(ctx, [obligation])),
            parse=GuidanceOut.model_validate,
            obligations=[digest],
        )
    except AgentStop as exc:
        # A cancel holds the audit as it does at any step; a budget stop or a failed answer only skips this fix.
        stop = ctx.gate()
        if stop is not None and stop.action is not HoldAction.RAISE_BUDGET:
            raise AgentStop(stop.reason, stop.action) from exc
        return
    proposal = answer.proposal.strip()
    if (
        answer.obligation != ref
        or answer.witness != witness
        or not proposal
        or len(proposal) > PROPOSAL_CHARS
    ):
        return
    ctx.put(
        Guidance(
            finding=name,
            obligation=digest,
            witness=witness,
            proposal=proposal,
            depends=[name, digest, witness],
        )
    )


def _finished(ctx: Context, obligations: Sequence[str]) -> Status:
    """Draft the report once every obligation is settled; otherwise the loop runs another round. Each supported bug is
    given its proposed fix first, and no fix holds the report."""
    ledger = Ledger(ctx)
    for digest in obligations:
        if not ledger.settled(digest, ref_of(ctx.get(digest, Obligation))):
            return Status.VERIFYING
    _guide(ctx, ledger, obligations)
    report.build_draft(ctx)
    return Status.AWAITING_REVIEW


def _stage(ledger: Ledger, digest: str, ref: str) -> tuple[GapLabel, str]:
    """How far an open obligation got, from the records: a run that did not settle it, a check that was qualified but has
    no run, a check blocked on a checker that is not ready, or no check at all."""
    if ledger.runs_of(digest, ref):
        return GapLabel.INCONCLUSIVE, "ran, not settled"
    if ledger.checks(digest):
        return GapLabel.UNATTEMPTED, "a check was qualified but not run"
    kind = ledger.blocked_kind(digest, ref)
    if kind is not None:
        return GapLabel.UNATTEMPTED, f"its {kind} checker was not ready"
    return GapLabel.UNATTEMPTED, "no check was proposed"


def open_stages(ctx: Context) -> list[str]:
    """Each open obligation as "<ref>: <stage>", in FAS order, for a budget hold to say how far it got. Nothing is written."""
    head = ctx.head()
    if head.fas is None:
        return []
    fas = ctx.get(head.fas, FasVersion)
    ledger = Ledger(ctx)
    stages = []
    for digest in fas.obligations:
        ref = ref_of(ctx.get(digest, Obligation))
        if not ledger.settled(digest, ref):
            _, stage = _stage(ledger, digest, ref)
            stages.append(f"{ref}: {stage}")
    return stages


def _settle(
    ctx: Context,
    runner: Runner,
    image: str,
    pending: Sequence[tuple[str, Obligation]],
    stored: list[tuple[str, Check]],
    rerunning: set[str],
    blocked: dict[str, CheckKind],
    returned: dict[str, str],
) -> None:
    """Run the stored checks, then find and corroborate each pending obligation the runs test, and apply the gap rule.
    A propose round and a rerun round both end here. An obligation a check still due a rerun tests waits for that rerun,
    except the checks this round reruns, which the gap rule judges now. An obligation the round returns to be refined is not
    judged: a check that also tests others runs, and gives it no finding."""
    round_runs: list[tuple[str, RunRecord, Check]] = []
    for check_digest, check in stored:
        # A round can hold many runs, and a stop here leaves the rest due: the resumed round runs them first.
        stop = ctx.gate()
        if stop is not None:
            raise AgentStop(stop.reason, stop.action)
        fields = execute_check(runner, ctx.audit, check, image)
        run = run_record(ctx.audit, check_digest, check, fields)
        round_runs.append((ctx.put(run), run, check))

    ledger = Ledger(ctx)
    due = []
    for digest, obligation in pending:
        ref = ref_of(obligation)
        # With the runs of a round that stopped before it judged them.
        owed = ledger.unjudged_runs_of(digest, ref)
        fresh = [entry for entry in round_runs if ref in entry[2].obligations]
        fresh += [entry for entry in owed if entry not in fresh]
        if fresh and ref not in returned and not ledger.corroborated(digest, ref):
            due.append((digest, obligation, fresh))
    _findings(ctx, runner, image, ledger, due)
    _mark_judged(ctx, pending)
    # An obligation that rounds have tried without settling stays open until the attempt limit, then gets its gap.
    ledger = Ledger(ctx)
    for digest, obligation in pending:
        ref = ref_of(obligation)
        tries = ledger.tried(digest, ref)
        if ledger.settled(digest, ref) or len(tries) < UNQUALIFIED_LIMIT or ref in blocked:
            continue
        if any(check_digest not in rerunning for check_digest, _ in ledger.due_reruns(digest)):
            continue
        runs = ledger.runs_of(digest, ref)
        # A run that reached the obligation without settling it is inconclusive; one that stopped short left it unattempted.
        reached = any(_reached(run, check, ref) for _, run, check in runs)
        limits = list(dict.fromkeys(limit for _, run, _ in runs for limit in run.limits))
        # Every run that tests it started after a mismatch, so none could pass or contradict it.
        failures = [starting_failure(run, check, ref) for _, run, check in runs]
        failed = failures[0] if runs and all(failures) else None
        if failed:
            observed = any(item.step == failed for item in runs[0][1].observations)
            how = "did not match" if observed else "was not attempted"
            tested = failed in expecting_steps(runs[0][2], ref)
            what = "its own test settled nothing" if tested else "starting condition not reached"
            why = f"{what}: step {failed} {how}"
        elif ref in returned:
            why = f"it was returned to be refined: {returned[ref]}"
        elif ledger.findings(digest, ref):
            why = "its findings were not corroborated"
        elif reached:
            why = "no finding was made"
        else:
            why = "no run reached it"
        _gap(
            ctx,
            digest,
            ref,
            GapLabel.INCONCLUSIVE if reached else GapLabel.UNATTEMPTED,
            f"No run settled {ref} in {len(tries)} rounds: {why}"
            + (f" ({'; '.join(limits)})" if limits else ""),
        )


def _mark_judged(ctx: Context, pending: Sequence[tuple[str, Obligation]]) -> None:
    """Journal that the round has made its findings from every run so far, a reproduction's included."""
    ledger = Ledger(ctx)
    runs = {
        run_digest: None
        for digest, obligation in pending
        for run_digest, _, _ in ledger.unjudged_runs_of(digest, ref_of(obligation))
    }
    for run_digest in runs:
        ctx.event(JUDGED, run_digest)


@dataclass
class _Batch:
    """The obligations one checks.propose call is asked about, and what the round makes of its answer."""

    asked: list[tuple[str, Obligation]]
    notes: list[str] = field(default_factory=list)  # what the Generator's next round refines from
    checks: list[Check] = field(default_factory=list)  # accepted by the engine and able to run
    kept: list[Check] = field(default_factory=list)  # the qualified checks
    # A gap verdict settles nothing by itself: see verify.
    gapped: list[tuple[Check, str]] = field(default_factory=list)


def _proposing(
    ctx: Context, ledger: Ledger, packages: set[str], asked: Sequence[tuple[str, Obligation]]
) -> Request:
    obligations = [obligation for _, obligation in asked]
    claims = _claims(ctx, obligations)
    return Request(
        "generator",
        "checks.propose",
        artifact={
            "packages": sorted(packages),
            "obligations": [_obligation_wire(obligation) for obligation in obligations],
            "forbidden": _forbidden_wire(claims),
        },
        schema=PROPOSE_SCHEMA,
        sources=_material(ctx, claims),
        notes=_notes(ledger, asked),
        parse=ProposeOut.model_validate,
        obligations=[digest for digest, _ in asked],
        divisible=True,
    )


def _proposals(
    ctx: Context, ledger: Ledger, packages: set[str], batches: Sequence[_Batch]
) -> list[tuple[_Batch, ProposeOut | OutOfTokens]]:
    """Each batch with its answer. A batch whose answer ran out of tokens is asked about again as two halves, after the
    others; one obligation that runs out alone keeps that failure. Any other failure is raised before a half is sent."""
    answers = ctx.ask_each([_proposing(ctx, ledger, packages, batch.asked) for batch in batches])
    answered: list[tuple[_Batch, ProposeOut | OutOfTokens]] = []
    halves: list[_Batch] = []
    for batch, answer in zip(batches, answers, strict=True):
        if isinstance(answer, Exception) and not isinstance(answer, OutOfTokens):
            raise answer
        if isinstance(answer, OutOfTokens) and len(batch.asked) > 1:
            middle = len(batch.asked) // 2
            halves += [_Batch(batch.asked[:middle]), _Batch(batch.asked[middle:])]
        else:
            answered.append((batch, answer))
    return answered + (_proposals(ctx, ledger, packages, halves) if halves else [])


def _qualifying(
    ctx: Context, pending: Sequence[tuple[str, Obligation]], checks: Sequence[Check]
) -> Request:
    """The request to qualify one batch's checks, with every open obligation they test."""
    refs = {ref for check in checks for ref in check.obligations}
    tested = [(digest, obligation) for digest, obligation in pending if ref_of(obligation) in refs]
    claims = _claims(ctx, [obligation for _, obligation in tested])
    return Request(
        "discriminator",
        "checks.qualify",
        artifact={
            "obligations": [_obligation_wire(obligation) for _, obligation in tested],
            "forbidden": _forbidden_wire(claims),
            "checks": [_check_wire(check) for check in checks],
        },
        schema=QUALIFY_SCHEMA,
        sources=_material(ctx, claims),
        parse=QualifyOut.model_validate,
        obligations=[digest for digest, _ in tested],
    )


def _judge(batch: _Batch, out: QualifyOut) -> None:
    """Sort a batch's checks by the Discriminator's verdicts: qualified, gapped, or noted for the next round."""
    rows = {row.id: row for row in out.verdicts}
    for check in batch.checks:
        row = rows.get(check.id)
        unconfirmed = [] if row is None else _unconfirmed(check, row)
        if row is None:
            batch.notes.append(f"check {check.id} got no verdict")
        elif row.verdict == "gap":
            batch.gapped.append((check, row.notes or "not checkable this way"))
        elif row.verdict == "revise" or unconfirmed:
            batch.notes.append(
                f"check {check.id}: {row.notes or 'revise it'}"
                if row.verdict == "revise"
                else f"check {check.id} tests {', '.join(check.obligations)}: the reviewer did not confirm that the "
                f"{'premise follows from the cited claim' if isinstance(check.body, RelationBody) else 'proof states the obligation'}; "
                f"not true: {', '.join(unconfirmed)}"
            )
        else:
            sound = [
                ref for ref in check.obligations if not row.obligations or ref in row.obligations
            ]
            if not sound:
                batch.notes.append(
                    f"check {check.id}: {row.notes or 'it tests none of its obligations soundly'}"
                )
                continue
            for ref in check.obligations:
                if ref not in sound:
                    batch.notes.append(
                        f"check {check.id} does not soundly test {ref}: {row.notes or 'not tested'}"
                    )
            try:
                qualified_check = (
                    check if len(sound) == len(check.obligations) else _narrowed(check, sound)
                )
            except ValueError as exc:
                batch.notes.append(f"check {check.id}: {reason(exc)}")
                continue
            qualified_check = qualified_check.model_copy(
                update={
                    "qualification": Qualification(status=QualStatus.QUALIFIED, notes=row.notes)
                }
            )
            batch.kept.append(qualified_check)


def verify(ctx: Context, runner: Runner = DOCKER) -> Status | Hold:
    """One round of the Implementation Verification Loop: propose, qualify, run, find and corroborate for up to
    MAX_OVERLAP batches of open obligations, the most consequential first (see _order). The batches share no obligation, so
    their propose calls overlap, then their qualify calls; a batch whose answer runs out of tokens is split, see
    _proposals. Everything after the answers is done in batch order. A round in
    which a check's run errored repeats that check once and proposes nothing. So does one that finds work a stopped round
    left: a stored check without a run, or a run it did not judge. A round ends in another round, a returned FAS or CAS issue, or the draft report. A check's
    checker is probed where the check would run: a check whose checker is missing is not run, and the audit holds only
    when every open obligation is blocked on a missing checker."""
    head = ctx.head()
    if head.fas is None or head.approved_cas is None:
        return Hold("There are no qualified obligations to verify")
    fas = ctx.get(head.fas, FasVersion)
    if fas.qualification.status is not QualStatus.QUALIFIED:
        return Status.DERIVING_FAS  # the round that returned this FAS stopped before it ended
    ledger = Ledger(ctx)
    pending = []
    for digest in fas.obligations:
        obligation = ctx.get(digest, Obligation)
        if not ledger.settled(digest, ref_of(obligation)):
            pending.append((digest, obligation))
    if not pending:
        return _finished(ctx, fas.obligations)
    claims = [ctx.get(digest, Claim) for digest in ctx.get(head.approved_cas, CasVersion).claims]
    ranked = sorted(pending, key=lambda item: _order(ledger, claims, *item))[
        : MAX_BATCH * MAX_OVERLAP
    ]
    asking = [_Batch(ranked[at : at + MAX_BATCH]) for at in range(0, len(ranked), MAX_BATCH)]
    image = _image(ctx, runner)
    if isinstance(image, Hold):
        return image
    _native(ctx, runner, image, ledger)
    # A block carries over while its checker is missing: the round that proposed the check does not run again.
    carried: dict[str, CheckKind] = {}
    for digest, obligation in pending:
        kind = ledger.blocked_kind(digest, ref_of(obligation))
        if kind is not None:
            carried[ref_of(obligation)] = kind
    rerun = {
        check_digest: check
        for digest, _ in pending
        for check_digest, check in ledger.due_reruns(digest)
    }
    # A rerun or a carried block whose checker is missing waits, and the round goes on with the batch.
    unready = _unready(runner, {check.kind for check in rerun.values()} | set(carried.values()))
    blocked = {ref: kind for ref, kind in carried.items() if kind in unready}
    blocked.update(
        {
            ref: check.kind
            for check in rerun.values()
            if check.kind in unready
            for ref in check.obligations
        }
    )
    ready = {
        check_digest: check for check_digest, check in rerun.items() if check.kind not in unready
    }
    owed = {
        ref_of(obligation)
        for digest, obligation in pending
        if ledger.unjudged_runs_of(digest, ref_of(obligation))
    }
    if ready or owed:
        # A check that never ran gets its first run here, so it may still be repeated once if that run errors.
        repeats = {check_digest for check_digest in ready if ledger.runs(check_digest)}
        # Only a repeat is a new round: the rest finishes a round that was counted when it began.
        if repeats:
            ctx.use_round()
        _settle(ctx, runner, image, pending, list(ready.items()), repeats, blocked, {})
        status = _finished(ctx, fas.obligations)
        # Journaled last: a stop before this leaves the checks due, so the round is repeated.
        for check_digest in repeats:
            ctx.event(RERUN, check_digest)
        runnable = owed | {ref for check in ready.values() for ref in check.obligations}
        return _held(ctx, fas, blocked, unready, runnable, status)
    packages = _packages(_inventory(ctx))
    ctx.use_round()
    answers: list[ProposeOut] = []
    unanswered: dict[str, str] = {}  # why, by ref: asked about alone, its answer ran out of tokens
    batches = []
    for batch, outcome in _proposals(ctx, ledger, packages, asking):
        if isinstance(outcome, OutOfTokens):
            unanswered[ref_of(batch.asked[0][1])] = outcome.reason
            outcome = ProposeOut(checks=[])
        batches.append(batch)
        answers.append(outcome)
    open_refs = {ref_of(obligation): digest for digest, obligation in pending}
    rows = [row for answer in answers for row in answer.checks]
    proposed = _open_named([ref for row in rows for ref in _row_refs(row)], open_refs)
    uncheckable: dict[str, str] = {}
    for batch, answer in zip(batches, answers, strict=True):
        fitted, problems = _each(answer.checks, CheckOut, "check")
        for row in fitted:
            built = _check(ctx, row, open_refs, packages, runner)
            if isinstance(built, str):
                problems.append(built)
            elif any(built.id == other.id for other in batch.checks):
                problems.append(f"check {built.id} is listed twice")
            else:
                batch.checks.append(built)
        entries, entry_problems = _each(answer.uncheckable, UncheckableOut, "uncheckable entry")
        earned, ignored = _uncheckable(ledger, entries, batch.asked, proposed, blocked)
        uncheckable.update(earned)
        batch.notes += [*problems, *entry_problems, *ignored]
        batch.notes += [
            f"no check was proposed for {ref_of(obligation)}"
            for _, obligation in batch.asked
            if ref_of(obligation) not in proposed and ref_of(obligation) not in earned
        ]
    unready.update(_unready(runner, {check.kind for batch in batches for check in batch.checks}))
    newly_blocked: set[str] = (
        set()
    )  # refs this round's own checks block, as opposed to a block carried over
    for batch in batches:
        for check in batch.checks:
            if check.kind in unready:
                batch.notes.append(
                    f"check {check.id} is not run: it needs the {check.kind} checker, which is not ready: "
                    f"{unready[check.kind]}"
                )
                blocked.update({ref: check.kind for ref in check.obligations})
                newly_blocked.update(check.obligations)
        batch.checks = [check for check in batch.checks if check.kind not in unready]

    judging = [batch for batch in batches if batch.checks]
    judged = ctx.ask_all([_qualifying(ctx, pending, batch.checks) for batch in judging])
    approved = {
        ctx.get(digest, Claim).id: digest
        for digest in ctx.get(head.approved_cas, CasVersion).claims
    }
    raised: list[tuple[_Batch, IssueOut]] = []
    for batch, out in zip(judging, judged, strict=True):
        cas_issues = [issue for issue in out.issues if issue.kind == "cas_issue"]
        if all(issue.claim_ids and set(issue.claim_ids) <= set(approved) for issue in cas_issues):
            raised += [(batch, issue) for issue in cas_issues]
        else:
            batch.notes.append(
                "A cas_issue must name the approved claims it concerns; it was treated as a revision."
            )
    if raised:
        amended = _amend(ctx, approved, raised)
        if amended is not None:
            return amended

    for batch, out in zip(judging, judged, strict=True):
        _judge(batch, out)
    kept = [check for batch in batches for check in batch.kept]
    # A runnable check qualified this round ends a block carried over on its refs, so the round records it as unblocked.
    for qualified_check in kept:
        for ref in qualified_check.obligations:
            if ref not in newly_blocked:
                blocked.pop(ref, None)
    # A gap verdict gaps an obligation only when no qualified check, this round or earlier, tests it.
    stored_refs = {ref for check in kept for ref in check.obligations}
    for check, reason_text in [entry for batch in batches for entry in batch.gapped]:
        for ref in check.obligations:
            if ref not in stored_refs and not ledger.checks(open_refs[ref]):
                _gap(ctx, open_refs[ref], ref, GapLabel.UNSUPPORTED, reason_text)
    _uncheckable_gaps(ctx, open_refs, uncheckable)
    for ref, why in unanswered.items():
        if ref not in proposed and ref not in blocked and not ledger.checks(open_refs[ref]):
            text = f"No check was proposed, even when it was asked about alone: {why}"
            _gap(ctx, open_refs[ref], ref, GapLabel.UNATTEMPTED, text)
    fas_issues = [
        (issue, sorted({ref for check in batch.checks for ref in check.obligations}))
        for batch, out in zip(judging, judged, strict=True)
        for issue in out.issues
        if issue.kind == "fas_issue"
    ]
    returned, spent, disputes, note = _returned(fas_issues, open_refs, fas.disputes)
    for ref, why in spent.items():
        if not Ledger(ctx).settled(open_refs[ref], ref):
            text = f"It was returned to be refined {scl.MAX_REFINEMENTS} times and is still disputed: {why}"
            _gap(ctx, open_refs[ref], ref, GapLabel.UNATTEMPTED, text)
    disputed = {**returned, **spent}
    stored: dict[str, Check] = {}  # by digest: two batches may propose the same check
    for batch in batches:
        # A check that tests only disputed obligations is not stored, so it neither runs nor counts as a try.
        for check in batch.kept:
            if set(check.obligations) <= set(disputed):
                batch.notes += [
                    f"check {check.id} is dropped: {ref} is {'returned to be refined' if ref in returned else 'still disputed'}: {disputed[ref]}"
                    for ref in check.obligations
                ]
            else:
                stored[ctx.put(check)] = check
    for batch in batches:
        # A check of another batch that tests one of these obligations is a try of it too.
        refs = {ref_of(obligation) for _, obligation in batch.asked}
        tests = [
            digest
            for digest, check in stored.items()
            if check in batch.kept or refs & set(check.obligations)
        ]
        asked = [digest for digest, _ in batch.asked]
        _proposal(ctx, asked, tests, "\n".join(batch.notes), blocked)
    _unqualified_gaps(ctx, Ledger(ctx), ranked, blocked, returned)
    if not judging:
        return _held(ctx, fas, blocked, unready, set(), _finished(ctx, fas.obligations))
    if returned:
        # Stored before the other checks run, so a round that stops among them still returns the FAS when it resumes.
        status = _refer_fas(
            ctx, fas, disputes, f"Verification found an obligation to refine. {note}"
        )
        _settle(ctx, runner, image, pending, list(stored.items()), set(), blocked, disputed)
        return status
    _settle(ctx, runner, image, pending, list(stored.items()), set(), blocked, disputed)

    runnable = {ref for check in stored.values() for ref in check.obligations}
    return _held(
        ctx,
        fas,
        blocked,
        unready,
        runnable,
        _finished(ctx, fas.obligations),
    )
