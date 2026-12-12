"""The Implementation Verification Loop: checks the pinned implementation against the FAS obligations, corroborates the
bug findings, and hands the draft report to review.

verify runs one round per call over a batch of up to MAX_BATCH open obligations, cornerstones first. The round proposes
checks, qualifies them, stores the qualified ones with a Proposal, runs them through the trusted runner, proposes a finding
from each obligation's runs and corroborates each finding. The engine checks every proposal before a Discriminator counts,
and decides the outcome from the records: a contradiction is a bug only when a fresh run reproduces the mismatch and two
separate Discriminators confirm it. An obligation is settled by a Gap or a corroborated finding; when every obligation is
settled, the draft report is built. Each agent call goes through ctx.ask and each record through ctx.put, so a resumed
round replays its answers and stores the same records.
"""

import hashlib
import re
import sys
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal

from .. import proof_checker
from ..canonical import json_bytes
from . import execute, report, scl, trace_harness
from .agents import Source
from .cas import Wire, reason
from .engine import Context, Hold
from .engine import in_scope as items_in_scope
from .ledger import Ledger, expecting_steps, passes, ref_of, unmatched, validated
from .records import (
    CONFIRMING,
    CORROBORATING,
    PROOF_OUTCOMES,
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
    FasVersion,
    Finding,
    FindingState,
    Gap,
    GapLabel,
    HoldAction,
    Inventory,
    InventoryKind,
    Obligation,
    ProofBody,
    ProofResult,
    ProofStatus,
    Proposal,
    Qualification,
    QualStatus,
    RunOutcome,
    RunRecord,
    TraceBody,
    Verdict,
)
from .records import AuditStatus as Status

MAX_BATCH = 4  # obligations one round proposes checks for
UNQUALIFIED_LIMIT = 2  # rounds an obligation may go unqualified before its gap is recorded
TRACE_SECONDS = 600
PROOF_SECONDS = 120  # the Lean checker accepts 1 to 120 seconds
PROOF_LIMIT = "a proof establishes only its stated model property, within its assumptions"
STATEMENT_LIMIT = "whether the stated property states the obligation is judged by a Discriminator, not checked by the engine"
NO_MODEL_LIMIT = "the proof has no model-to-code evidence, so it is a model result"


@dataclass(frozen=True)
class Runner:
    """The trusted runner and checkers the loop calls. DOCKER is execute.py's; unit tests pass fakes with the same shape."""

    prepare_image: Callable[[Path, str], str]
    run_trace: Callable[..., dict]
    run_z3: Callable[..., dict]
    run_lean: Callable[..., dict]
    audit_lean: Callable[[ProofBody], dict]
    z3_image: Callable[[], str]
    lean_image: Callable[[], str]


DOCKER = Runner(
    prepare_image=execute.prepare_image,
    run_trace=execute.run_trace,
    run_z3=execute.run_z3,
    run_lean=execute.run_lean,
    audit_lean=execute.audit_lean,
    z3_image=execute.z3_image,
    lean_image=proof_checker.lean_image,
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
STRINGS = _array(STRING)
CHECK = _object(
    {
        "id": STRING,
        "kind": _choice("trace", "z3", "lean"),
        "obligations": {
            **STRINGS,
            "description": "the obligation refs this check tests, as id@version",
        },
        "coverage": {
            **STRING,
            "description": "what the check covers, and what it leaves to other checks",
        },
        "body": {
            "type": "object",
            "description": "trace: entry_point, initial_state, preconditions, steps. z3 or lean: source, stated_property, "
            "theorem, allowed_imports, permitted_axioms, model_of (a list of {path, lines}). Use the record's field names.",
        },
        "controls": {
            "type": "object",
            "description": "trace only: known_good and known_bad, each a list of observation sequences, where an observation "
            "is {step, observation, outcome}",
        },
    }
)
PROPOSE_SCHEMA = _object({"checks": _array(CHECK)})
QUALIFY_SCHEMA = _object(
    {
        "verdicts": _array(
            _object(
                {"id": STRING, "verdict": _choice("qualified", "revise", "gap"), "notes": STRING}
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
        "cited": _array(_object({"step": STRING, "observation": STRING})),
        "statement": {**STRING, "description": "one paragraph, in plain words"},
    }
)
CORROBORATE_SCHEMA = _object(
    {"verdict": _choice("reproduced", "witness_confirmed", "rejected"), "notes": STRING}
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
            "description": "the step IDs that exercise it: matched steps that test this obligation",
        },
        "notes": STRING,
    }
)


class CheckOut(Wire):
    id: str
    kind: Literal["trace", "z3", "lean"]
    obligations: list[str] = []
    coverage: str = ""
    body: dict[str, Any]
    controls: dict[str, Any] = {}


class ProposeOut(Wire):
    checks: list[CheckOut] = []


class VerdictOut(Wire):
    id: str
    verdict: Literal["qualified", "revise", "gap"]
    notes: str = ""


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


def _obligation_wire(obligation: Obligation) -> dict[str, Any]:
    return {
        "ref": ref_of(obligation),
        "statement": obligation.statement,
        "claimIds": obligation.claim_ids,
        "assumptions": obligation.assumptions,
        "evidence": obligation.evidence,
        "cornerstone": obligation.cornerstone,
    }


def _check_wire(check: Check) -> dict[str, Any]:
    return {
        "id": check.id,
        "kind": check.kind,
        "obligations": check.obligations,
        "coverage": check.coverage,
        "body": check.body.model_dump(mode="json"),
        "controls": check.controls.model_dump(mode="json"),
    }


def _step_wire(step: Construct | Call) -> dict[str, Any]:
    """A step as the agents read it: its operation, what it names, and its arguments."""
    if isinstance(step, Construct):
        return {"op": "construct", "target": step.target, "args": step.args}
    return {"op": "call", "receiver": step.receiver, "method": step.method, "args": step.args}


def _run_wire(digest: str, run: RunRecord, check: Check, ref: str) -> dict[str, Any]:
    """A run as the Generator and the Discriminators read it: the observations of the steps that expect the obligation,
    each with its step, the outcome the step expected, and what it observed."""
    steps = set(expecting_steps(check, ref))
    by_id = (
        {step.id: step for step in check.body.steps} if isinstance(check.body, TraceBody) else {}
    )
    return {
        "digest": digest,
        "kind": check.kind,
        "outcome": run.outcome,
        "limits": run.limits,
        "observations": [
            {
                "step": item.step,
                "observation": item.observation,
                **_step_wire(by_id[item.step]),
                "expected": item.expected.model_dump(mode="json"),
                "observed": item.observed.model_dump(mode="json"),
                "matched": item.matched,
            }
            for item in run.observations
            if item.step in steps
        ],
        "unattempted": [step for step in run.unattempted if step in steps],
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
    """The top-level packages a trace may import: src/<name>/ packages, and <name>/ packages at the root."""
    names: set[str] = set()
    for item in inventory.items:
        if item.kind is not InventoryKind.CODE:
            continue
        parts = item.path.split("/")
        if parts[0] == "src" and len(parts) >= 3:
            names.add(parts[1])
        elif len(parts) == 2 and parts[1] == "__init__.py":
            names.add(parts[0])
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


def _trace_problem(body: TraceBody, refs: list[str], packages: set[str]) -> str | None:
    top = body.entry_point.partition(".")[0]
    if top not in packages:
        return f"the entry point {body.entry_point} is outside the target's packages"
    if top in sys.stdlib_module_names:
        return f"the package name {top} collides with a standard library module; v1 cannot trace it"
    for step in body.steps:
        if isinstance(step, Construct) and step.target.partition(".")[0] != top:
            return f"step {step.id} builds {step.target}, outside the entry point's package {top}"
    expected = {ref for step in body.steps for ref in step.expect.obligations}
    if expected - set(refs):
        return f"steps expect obligations the check does not name: {', '.join(sorted(expected - set(refs)))}"
    if set(refs) - expected:
        return f"no step tests {', '.join(sorted(set(refs) - expected))}"
    if len(body.steps) > trace_harness.MAX_STEPS:
        return f"the trace has more than {trace_harness.MAX_STEPS} steps"
    if len(json_bytes(body.model_dump(mode="json"))) > execute.MAX_TRACE_ARGUMENT:
        return "the trace is too large to run"
    return None


def _check(
    ctx: Context, row: CheckOut, digests: dict[str, str], packages: set[str], runner: Runner
) -> Check | str:
    """The Check record a proposed check becomes, or the engine's reason for refusing it."""
    try:
        refs = list(dict.fromkeys(row.obligations))
        unknown = [ref for ref in refs if ref not in digests]
        if not refs or unknown:
            return f"check {row.id} names no open obligation of this FAS: {', '.join(unknown) or 'none'}"
        controls = Controls.model_validate(row.controls)
        body: TraceBody | ProofBody
        if row.kind == "trace":
            body = TraceBody.model_validate(row.body)
            problem = _trace_problem(body, refs, packages)
            if problem is not None:
                return f"check {row.id}: {problem}"
            ok, reasons = execute.controls_ok(body, controls)
            if not ok:
                return f"check {row.id}: {'; '.join(reasons)}"
        else:
            body = ProofBody.model_validate(row.body)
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


def _gap(ctx: Context, digest: str, ref: str, label: GapLabel, text: str) -> None:
    gap = ctx.put(Gap(ref=ref, label=label, reason=text, depends=[digest]))
    ctx.event("gap", gap, text)


def _proposal(ctx: Context, obligations: list[str], checks: list[str], notes: str) -> None:
    ctx.put(
        Proposal(
            round=ctx.meter.rounds["ivl"],
            obligations=obligations,
            checks=checks,
            notes=notes,
            depends=[*obligations, *checks],
        )
    )


def _unqualified_gaps(
    ctx: Context, ledger: Ledger, batch: Sequence[tuple[str, Obligation]]
) -> None:
    """An obligation that stayed unqualified through its revisions gets a gap, with the last notes as the reason."""
    for digest, obligation in batch:
        ref = ref_of(obligation)
        if ledger.settled(digest, ref):
            continue
        rounds = ledger.unqualified(digest, ref)
        if len(rounds) >= UNQUALIFIED_LIMIT:
            last = max(rounds, key=lambda item: item.round)
            _gap(
                ctx,
                digest,
                ref,
                GapLabel.UNATTEMPTED,
                f"No check qualified after {len(rounds)} revisions: {last.notes}",
            )


def _execute(ctx: Context, runner: Runner, check: Check, image: str) -> dict:
    if check.kind is CheckKind.TRACE:
        return runner.run_trace(
            Path(ctx.audit.repo), ctx.audit.revision, image, check, timeout=TRACE_SECONDS
        )
    if check.kind is CheckKind.Z3:
        return runner.run_z3(check, timeout=PROOF_SECONDS)
    return runner.run_lean(check, timeout=PROOF_SECONDS)


def _run_record(ctx: Context, digest: str, check: Check, fields: dict) -> RunRecord:
    if check.kind is CheckKind.TRACE:
        return RunRecord(check=digest, depends=[digest], **fields)
    body = check.body
    if not isinstance(body, ProofBody):
        raise ValueError("a proof run needs a proof check")
    status = ProofStatus(fields["status"])
    limits = [PROOF_LIMIT, STATEMENT_LIMIT, *([] if body.model_of else [NO_MODEL_LIMIT])]
    return RunRecord(
        check=digest,
        revision=ctx.audit.revision,
        image=fields["image"],
        tool=fields["tool"],
        outcome=PROOF_OUTCOMES[status],
        limits=limits,
        proof=ProofResult(
            status=status,
            detail=fields["detail"] or status.value,
            counterexample=fields.get("counterexample"),
        ),
        depends=[digest],
    )


def _mismatched(run: RunRecord, check: Check, ref: str) -> bool:
    if run.proof is not None:
        return run.proof.status is ProofStatus.REFUTED
    return bool(unmatched(run, check, ref))


def _reproduces(run: RunRecord, check: Check, again: RunRecord, ref: str) -> bool:
    """Whether a fresh run shows the same mismatch: the same unmatched observations, or the same refutation."""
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
            item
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
        refuted = any(_mismatched(runs[digest][0], runs[digest][1], ref) for digest in cited)
        if not refuted and not any(not item.matched for item in observed):
            problems.append(
                "a contradiction needs a cited observation that did not match, or a refuted proof"
            )
    elif out.verdict == "supports":
        if any(not passes(runs[digest][0], runs[digest][1], ref) for digest in cited):
            problems.append("a supports finding cites a run that did not pass the obligation")
        if any(not item.matched for item in observed):
            problems.append("a supports finding cites a step that did not match")
        if proof_required and not any(validated(runs[digest][0]) for digest in cited):
            problems.append("this obligation needs a validated proof, and the finding cites none")
    return problems, cited, [] if problems else citations


def _exercise_problem(judged: ConfirmOut, known, cited: list[str], ref: str) -> str | None:
    """The engine's check on a confirmation: the observed steps must exercise the obligation. A validated proof exercises
    its statement by itself; otherwise each step the confirmation names must be a matched step that tests it."""
    if not judged.exercised:
        return "the observed steps do not exercise the obligation's statement"
    proven = any(validated(known[digest][0]) for digest in cited)
    testing = {step for digest in cited for step in expecting_steps(known[digest][1], ref)}
    matched = {
        item.step for digest in cited for item in known[digest][0].observations if item.matched
    }
    named_bad = [step for step in judged.steps if step not in testing or step not in matched]
    if named_bad or (not judged.steps and not proven):
        named = ", ".join(named_bad) or "none was named"
        return f"the steps named do not test the obligation as matched steps: {named}"
    return None


def _finding(
    ctx: Context,
    runner: Runner,
    image: str,
    ledger: Ledger,
    digest: str,
    obligation: Obligation,
    fresh: list[tuple[str, RunRecord, Check]],
) -> None:
    """Propose a finding on one obligation from its runs, then corroborate it: a contradiction is reproduced in a fresh
    run and judged twice, a supports finding is confirmed twice by separate Discriminators. Its verdict and its state are
    stored as a Finding. The sources are the obligation's own claims."""
    ref = ref_of(obligation)
    material = _material(ctx, _claims(ctx, [obligation]))
    history = ledger.runs_of(digest, ref)
    known = {run_digest: (run, check) for run_digest, run, check in history}
    answer = ctx.ask(
        "generator",
        "findings.propose",
        artifact={
            "obligation": _obligation_wire(obligation),
            "runs": [_run_wire(d, run, check, ref) for d, run, check in history],
        },
        schema=FINDING_SCHEMA,
        sources=material,
        parse=FindingOut.model_validate,
    )
    if answer.verdict == "open":
        return
    problems, cited, citations = _cited_problems(
        answer, known, ref, obligation.evidence is Evidence.PROOF
    )
    runs = list(dict.fromkeys(cited or [run_digest for run_digest, _, _ in fresh]))
    critiques: list[Critique] = []
    reproduction: str | None = None
    state = FindingState.REJECTED
    verdict = Verdict(answer.verdict)
    if problems:
        critiques.append(
            Critique(agent="engine", verdict=CritiqueVerdict.REJECTED, notes="; ".join(problems))
        )
    elif verdict is Verdict.CONTRADICTS:
        mismatched = [d for d in cited if _mismatched(known[d][0], known[d][1], ref)]
        # A trace mismatch is the bug; a refuted proof alone is a model result, so the trace is reproduced first.
        primary = next(
            (d for d in mismatched if known[d][1].kind is CheckKind.TRACE), mismatched[0]
        )
        original, check = known[primary]
        again = _run_record(ctx, original.check, check, _execute(ctx, runner, check, image))
        reproduction = ctx.put(again)
        runs = list(dict.fromkeys([*runs, reproduction]))
        if not _reproduces(original, check, again, ref):
            critiques.append(
                Critique(
                    agent="engine",
                    verdict=CritiqueVerdict.REJECTED,
                    notes="the fresh run did not show the same mismatch",
                )
            )
        else:
            shown = [
                _run_wire(primary, original, check, ref),
                _run_wire(reproduction, again, check, ref),
            ]
            for index in (1, 2):  # two separate Discriminator calls, each in a fresh context
                judged = ctx.ask(
                    "discriminator",
                    "findings.corroborate",
                    artifact={
                        "review": index,
                        "obligation": _obligation_wire(obligation),
                        "finding": {"statement": answer.statement, "verdict": verdict},
                        "runs": shown,
                    },
                    schema=CORROBORATE_SCHEMA,
                    sources=material,
                    parse=CorroborateOut.model_validate,
                )
                critiques.append(
                    Critique(
                        agent=f"findings.corroborate.{index}",
                        verdict=CritiqueVerdict(judged.verdict),
                        notes=judged.notes,
                    )
                )
            if all(critique.verdict in CORROBORATING for critique in critiques):
                state = FindingState.CORROBORATED
    else:  # supports
        shown = [_run_wire(d, known[d][0], known[d][1], ref) for d in cited]
        for index in (1, 2):  # two separate Discriminator calls, each in a fresh context
            judged = ctx.ask(
                "discriminator",
                "findings.confirm",
                artifact={
                    "review": index,
                    "obligation": _obligation_wire(obligation),
                    "finding": {"statement": answer.statement, "verdict": verdict},
                    "runs": shown,
                },
                schema=CONFIRM_SCHEMA,
                sources=material,
                parse=ConfirmOut.model_validate,
            )
            trouble = (
                _exercise_problem(judged, known, cited, ref)
                if judged.verdict == "confirmed"
                else None
            )
            critiques.append(
                Critique(
                    agent=f"findings.confirm.{index}",
                    verdict=CritiqueVerdict.REJECTED
                    if trouble
                    else CritiqueVerdict(judged.verdict),
                    notes=trouble or judged.notes,
                )
            )
        if all(critique.verdict in CONFIRMING for critique in critiques):
            state = FindingState.CORROBORATED
    ctx.put(
        Finding(
            id=f"finding-{ctx.meter.rounds['ivl']}-"
            + hashlib.sha256(json_bytes({"obligation": ref, "runs": runs})).hexdigest()[:12],
            obligation=ref,
            verdict=verdict,
            state=state,
            statement=answer.statement.strip() or "No statement was given.",
            proposer="findings.propose",
            runs=runs,
            reproduction=reproduction,
            cited=citations,
            critiques=critiques,
            depends=runs,
        )
    )


def _refer_fas(ctx: Context, fas: FasVersion, note: str) -> Status:
    """A FAS issue returns to SCL: a new FAS version, unqualified, carries the engine's note to the FAS refinement."""
    digest = ctx.put(
        FasVersion(
            version=fas.version + 1,
            cas=fas.cas,
            obligations=fas.obligations,
            versions=fas.versions,
            merges=fas.merges,
            qualification=Qualification(notes=note),
            depends=[fas.cas, *fas.obligations],
        )
    )
    ctx.set_fas(digest)
    return Status.DERIVING_FAS


def _finished(ctx: Context, obligations: Sequence[str]) -> Status:
    """Draft the report once every obligation is settled; otherwise the loop runs another round."""
    ledger = Ledger(ctx)
    for digest in obligations:
        if not ledger.settled(digest, ref_of(ctx.get(digest, Obligation))):
            return Status.VERIFYING
    report.build_draft(ctx)
    return Status.AWAITING_REVIEW


def verify(ctx: Context, runner: Runner = DOCKER) -> Status | Hold:
    """One round of the Implementation Verification Loop: propose, qualify, run, find and corroborate for a batch of
    open obligations. A round ends in another round, a returned FAS or CAS issue, or the draft report. The checkers a
    proof needs are probed before the round is used, so a missing one holds without spending a round."""
    head = ctx.head()
    if head.fas is None or head.approved_cas is None:
        return Hold("There is no qualified FAS to verify")
    fas = ctx.get(head.fas, FasVersion)
    ledger = Ledger(ctx)
    pending = []
    for digest in fas.obligations:
        obligation = ctx.get(digest, Obligation)
        if not ledger.settled(digest, ref_of(obligation)):
            pending.append((digest, obligation))
    if not pending:
        return _finished(ctx, fas.obligations)
    batch = sorted(pending, key=lambda item: not item[1].cornerstone)[:MAX_BATCH]
    image = _image(ctx, runner)
    if isinstance(image, Hold):
        return image
    if any(obligation.evidence is Evidence.PROOF for _, obligation in batch):
        # Both checkers are required: the Generator chooses the kind after this probe.
        missing = _checker_missing(runner, {CheckKind.Z3, CheckKind.LEAN})
        if missing is not None:
            return Hold(missing, HoldAction.OPEN_SETTINGS)
    packages = _packages(_inventory(ctx))
    notes = _notes(ledger, batch)
    ctx.use_round()
    answer = ctx.ask(
        "generator",
        "checks.propose",
        artifact={
            "packages": sorted(packages),
            "obligations": [_obligation_wire(obligation) for _, obligation in batch],
        },
        schema=PROPOSE_SCHEMA,
        sources=_material(ctx, _claims(ctx, [obligation for _, obligation in batch])),
        notes=notes,
        parse=ProposeOut.model_validate,
    )
    batch_digests = [digest for digest, _ in batch]
    open_refs = {ref_of(obligation): digest for digest, obligation in pending}
    checks: list[Check] = []
    problems: list[str] = []
    for row in answer.checks:
        built = _check(ctx, row, open_refs, packages, runner)
        if isinstance(built, str):
            problems.append(built)
        elif any(built.id == other.id for other in checks):
            problems.append(f"check {built.id} is listed twice")
        else:
            checks.append(built)
    if not answer.checks:
        problems.append("no check was proposed")
    if problems:
        _proposal(ctx, batch_digests, [], "\n".join(problems))
        _unqualified_gaps(ctx, Ledger(ctx), batch)
        return _finished(ctx, fas.obligations)
    # Every proposed checker must be ready before the check is qualified and run, whatever the batch's evidence standard.
    missing = _checker_missing(runner, {check.kind for check in checks})
    if missing is not None:
        return Hold(missing, HoldAction.OPEN_SETTINGS)

    touched_refs = {ref for check in checks for ref in check.obligations}
    asked = [obligation for _, obligation in pending if ref_of(obligation) in touched_refs]
    qualified = ctx.ask(
        "discriminator",
        "checks.qualify",
        artifact={
            "obligations": [_obligation_wire(obligation) for obligation in asked],
            "checks": [_check_wire(check) for check in checks],
        },
        schema=QUALIFY_SCHEMA,
        sources=_material(ctx, _claims(ctx, asked)),
        parse=QualifyOut.model_validate,
    )
    cas_issues = [issue for issue in qualified.issues if issue.kind == "cas_issue"]
    approved = {
        ctx.get(digest, Claim).id for digest in ctx.get(head.approved_cas, CasVersion).claims
    }
    if cas_issues and all(
        issue.claim_ids and set(issue.claim_ids) <= approved for issue in cas_issues
    ):
        return scl.amend(
            ctx,
            [
                scl.DeficiencyOut(
                    claim_ids=issue.claim_ids, reason=issue.reason or "see the sources"
                )
                for issue in cas_issues
            ],
        )

    rows = {row.id: row for row in qualified.verdicts}
    notes_out: list[str] = []
    if cas_issues:
        notes_out.append(
            "A cas_issue must name the approved claims it concerns; it was treated as a revision."
        )
    stored: list[tuple[str, Check]] = []  # the qualified checks, with their digests
    gapped: list[tuple[Check, str]] = []  # a gap verdict settles nothing by itself: see below
    for check in checks:
        row = rows.get(check.id)
        if row is None:
            notes_out.append(f"check {check.id} got no verdict")
        elif row.verdict == "gap":
            gapped.append((check, row.notes or "not checkable this way"))
        elif row.verdict == "revise":
            notes_out.append(f"check {check.id}: {row.notes or 'revise it'}")
        else:
            qualified_check = check.model_copy(
                update={
                    "qualification": Qualification(status=QualStatus.QUALIFIED, notes=row.notes)
                }
            )
            stored.append((ctx.put(qualified_check), qualified_check))
    stored = list({digest: (digest, check) for digest, check in stored}.values())
    # A gap verdict gaps an obligation only when no qualified check, this round or earlier, tests it.
    stored_refs = {ref for _, check in stored for ref in check.obligations}
    current = Ledger(ctx)
    for check, reason_text in gapped:
        for ref in check.obligations:
            if ref not in stored_refs and not current.checks(open_refs[ref]):
                _gap(ctx, open_refs[ref], ref, GapLabel.UNSUPPORTED, reason_text)
    _proposal(ctx, batch_digests, [digest for digest, _ in stored], "\n".join(notes_out))
    _unqualified_gaps(ctx, Ledger(ctx), batch)
    fas_issues = [issue for issue in qualified.issues if issue.kind == "fas_issue"]
    if fas_issues:
        note = "; ".join(
            f"{', '.join(issue.obligations) or 'an obligation'} is not atomic or accurate: "
            f"{issue.reason or 'see the sources'}"
            for issue in fas_issues
        )
        return _refer_fas(ctx, fas, f"Verification found an obligation to refine. {note}")

    round_runs: list[tuple[str, RunRecord, Check]] = []
    for check_digest, check in stored:
        fields = _execute(ctx, runner, check, image)
        run = _run_record(ctx, check_digest, check, fields)
        round_runs.append((ctx.put(run), run, check))

    ledger = Ledger(ctx)
    for digest, obligation in pending:
        ref = ref_of(obligation)
        fresh = [entry for entry in round_runs if ref in entry[2].obligations]
        if not fresh or ledger.corroborated(digest, ref):
            continue
        _finding(ctx, runner, image, ledger, digest, obligation, fresh)
    # An obligation that rounds have tried without settling stays open until the attempt limit, then gets its gap.
    ledger = Ledger(ctx)
    for digest, obligation in pending:
        ref = ref_of(obligation)
        tries = ledger.tried(digest, ref)
        if ledger.settled(digest, ref) or len(tries) < UNQUALIFIED_LIMIT:
            continue
        runs = ledger.runs_of(digest, ref)
        label = (
            GapLabel.INCONCLUSIVE
            if any(run.outcome is RunOutcome.ERROR for _, run, _ in runs)
            else GapLabel.UNATTEMPTED
        )
        limits = list(dict.fromkeys(limit for _, run, _ in runs for limit in run.limits))
        _gap(
            ctx,
            digest,
            ref,
            label,
            f"No run settled {ref} in {len(tries)} rounds: {'; '.join(limits) or 'no run reached it'}",
        )
    return _finished(ctx, fas.obligations)
