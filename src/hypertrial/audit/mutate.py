"""Seeded mutations: alters the pinned Python source and records whether the audit's passing checks detect each alteration.

The audited checkout is never written. The pinned revision is copied into a temporary Git repository, read the way the runner
reads a revision (runtime.source_tree), and each mutant is a commit there that differs from the copy by one edit. The
selected checks run on the unmutated copy first, the healthy control; mutations run only once every one of them has passed.
Mutants run in the audit's own image, whose harness puts the staged tree first on the path, so the mutated files are the
ones that run. Nothing here calls a model.
"""

import ast
import bisect
import io
import re
import stat
import subprocess
import tempfile
import tokenize
from dataclasses import dataclass
from pathlib import Path

from .. import gitio
from ..runtime import git, source_tree
from . import engine, ivl
from .records import (
    BEHAVIORAL_KINDS,
    Audit,
    Check,
    CheckOutcome,
    Detection,
    FasVersion,
    Inventory,
    InventoryKind,
    MutationControl,
    MutationOperator,
    MutationRun,
    QualStatus,
    RunOutcome,
    RunRecord,
)
from .store import Store

DEFAULT_LIMIT = 10
CONTROL = "mutation-control"  # the event kind for a control record, healthy or not
MUTATION = "mutation"  # the event kind for a mutation run, which no record depends on
_IDENTITY = ("-c", "user.name=hypertrial", "-c", "user.email=hypertrial@localhost")
# Each comparison operator, with its source text and the operator a mutation flips it to.
_FLIPS = {
    ast.Lt: ("<", "<="),
    ast.LtE: ("<=", "<"),
    ast.Gt: (">", ">="),
    ast.GtE: (">=", ">"),
    ast.Eq: ("==", "!="),
    ast.NotEq: ("!=", "=="),
}


class Refused(ValueError):
    """The audit cannot be mutated, or the healthy control failed; the message says why."""


@dataclass(frozen=True)
class Candidate:
    """A place a mutation can go: the characters from start to end of a file become `mutated`."""

    operator: MutationOperator
    path: str
    line: int  # 1-based
    column: int  # 1-based, in characters
    start: int
    end: int
    original: str
    mutated: str

    def apply(self, text: str) -> str:
        return text[: self.start] + self.mutated + text[self.end :]


@dataclass(frozen=True)
class Mutation:
    candidate: Candidate
    digest: str  # the MutationRun record
    record: MutationRun
    failed_by: list[str]  # the IDs of the checks that failed on the mutant


@dataclass(frozen=True)
class Result:
    mutations: list[Mutation]
    total: int  # the candidates the source offers, of which the first `len(mutations)` ran


def _line_starts(text: str) -> list[int]:
    return [0, *(match.end() for match in re.finditer("\n", text))]


def _offset(text: str, starts: list[int], line: int, column: int) -> int:
    """The character offset of a position as ast reports it: a 1-based line and a column in UTF-8 bytes."""
    begin = starts[line - 1]
    finish = starts[line] if line < len(starts) else len(text)
    return begin + len(text[begin:finish].encode()[:column].decode())


def _operators(text: str, starts: list[int]) -> list[tuple[int, int, str]]:
    """Each operator token of a file as (start, end, text) offsets, in order. tokenize leaves comments, strings and line breaks
    out of operators, so a comparison's text inside a comment is never taken for one."""
    found = []
    for token in tokenize.generate_tokens(io.StringIO(text).readline):
        if token.type == tokenize.OP:
            begin = starts[token.start[0] - 1] + token.start[1]
            finish = starts[token.end[0] - 1] + token.end[1]
            found.append((begin, finish, token.string))
    return found


def _operator(
    operators: list[tuple[int, int, str]], original: str, gap: int, stop: int
) -> tuple[int, int] | None:
    """The span of the operator with the given text that lies between two operands, from the offset gap to stop."""
    for start, end, string in operators[bisect.bisect_left(operators, (gap,)) :]:
        if start >= stop:
            return None
        if string == original:
            return start, end
    return None


def _position(starts: list[int], offset: int) -> tuple[int, int]:
    line = bisect.bisect_right(starts, offset)
    return line, offset - starts[line - 1] + 1


def _seeded(path: str, text: str) -> list[Candidate]:
    """The mutations one Python file offers: each comparison operator flipped, and each integer constant shifted up by one.
    The constants 0 and 1 are skipped, since they mostly stand for booleans and flags; True and False are not integers here.
    ValueError when the file does not parse."""
    try:
        tree = ast.parse(text)
    except SyntaxError as exc:
        raise ValueError(f"{path} does not parse, so it cannot be mutated: {exc.msg}") from exc
    starts = _line_starts(text)
    operators = _operators(text, starts)
    found: list[Candidate] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Compare):
            bounds = [node.left, *node.comparators]
            for index, op in enumerate(node.ops):
                if type(op) not in _FLIPS:
                    continue
                original, mutated = _FLIPS[type(op)]
                gap = _offset(text, starts, *_end_position(bounds[index]))
                stop = _offset(text, starts, bounds[index + 1].lineno, bounds[index + 1].col_offset)
                span = _operator(operators, original, gap, stop)
                if span is None:
                    continue
                found.append(
                    _candidate(
                        starts,
                        path,
                        text,
                        MutationOperator.COMPARISON,
                        *span,
                        mutated,
                    )
                )
        elif (
            isinstance(node, ast.Constant) and type(node.value) is int and node.value not in (0, 1)
        ):
            begin = _offset(text, starts, node.lineno, node.col_offset)
            finish = _offset(text, starts, *_end_position(node))
            found.append(
                _candidate(
                    starts,
                    path,
                    text,
                    MutationOperator.CONSTANT,
                    begin,
                    finish,
                    str(node.value + 1),
                )
            )
    return found


def _end_position(node: ast.expr) -> tuple[int, int]:
    # ast sets the end of every parsed expression; the assertion narrows the optional fields for the type checker.
    assert node.end_lineno is not None and node.end_col_offset is not None
    return node.end_lineno, node.end_col_offset


def _candidate(
    starts: list[int],
    path: str,
    text: str,
    operator: MutationOperator,
    start: int,
    end: int,
    mutated: str,
) -> Candidate:
    line, column = _position(starts, start)
    return Candidate(
        operator=operator,
        path=path,
        line=line,
        column=column,
        start=start,
        end=end,
        original=text[start:end],
        mutated=mutated,
    )


def candidates(texts: dict[str, str]) -> list[Candidate]:
    """Every candidate of the given files, in the order of path, line and column."""
    found = [item for path, text in texts.items() for item in _seeded(path, text)]
    return sorted(found, key=lambda item: (item.path, item.line, item.column))


def _sources(store: Store, audit: Audit) -> dict[str, str]:
    """The pinned text of each Python file in the audit's scope that the inventory classifies as code."""
    digest = engine.read_meter(store).inventory
    if digest is None:
        raise Refused("The inventory is not pinned, so the audit's code is not known")
    inventory = store.get(digest, Inventory)
    return {
        item.path: engine.pinned_text(audit, item.path)
        for item in engine.in_scope(inventory, audit.scope.paths)
        if item.kind is InventoryKind.CODE and item.path.endswith(".py") and not item.symlink
    }


def _fresh_runs(
    store: Store, dependents: dict[str, list[str]], check: str, stale: frozenset[str]
) -> list[RunRecord]:
    runs = []
    for name in dependents.get(check, []):
        if name in stale:
            continue
        try:
            runs.append(store.get(name, RunRecord))
        except ValueError:
            continue  # a dependent of another kind
    return runs


def _selected(store: Store) -> list[tuple[str, Check]]:
    """The audit's qualified trace and relation checks of its FAS obligations whose latest run passed. Runs carry no time, so
    the latest is read as every fresh run that is not an error: they must all pass, and there must be one."""
    head = store.head()
    if head.fas is None:
        return []
    stale = store.stale()
    dependents = store.dependents()
    found: dict[str, Check] = {}
    for obligation in store.get(head.fas, FasVersion).obligations:
        for name in dependents.get(obligation, []):
            try:
                found[name] = store.get(name, Check)
            except ValueError:
                continue  # a dependent of another kind
    selected = []
    for name, check in sorted(found.items(), key=lambda item: (item[1].id, item[0])):
        if (
            name in stale
            or check.kind not in BEHAVIORAL_KINDS
            or check.qualification.status is not QualStatus.QUALIFIED
        ):
            continue
        runs = _fresh_runs(store, dependents, name, stale)
        if {run.outcome for run in runs} - {RunOutcome.ERROR} == {RunOutcome.PASSED}:
            selected.append((name, check))
    return selected


def _materialise(root: Path, tree: dict[str, tuple[int, bytes]]) -> None:
    for path, (mode, data) in tree.items():
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        if stat.S_ISLNK(mode):  # the blob is the link's target, and a link takes no mode
            target.symlink_to(data.decode())
        else:
            target.write_bytes(data)
            target.chmod(mode)


def _commit(root: Path, message: str) -> str:
    """Commit the whole working tree of the copy, so the commit is exactly what the files now hold."""
    git(root, "add", "-f", "-A")
    git(root, *_IDENTITY, "commit", "-q", "-m", message)
    return git(root, "rev-parse", "HEAD")


def _outcomes(
    runner: ivl.Runner, audit: Audit, image: str, selected: list[tuple[str, Check]]
) -> list[CheckOutcome]:
    """Each selected check run once against the audit's revision in the copy, with the runner's own time limits."""
    return [
        CheckOutcome(
            check=digest, outcome=ivl.execute_check(runner, audit, check, image)["outcome"]
        )
        for digest, check in selected
    ]


def _detection(outcomes: list[CheckOutcome]) -> tuple[Detection, str]:
    """Detected when a check failed. An error or a stop is not detection: when every check errored or stopped, nothing ran the
    mutant to a result."""
    results = [item.outcome for item in outcomes]
    if RunOutcome.FAILED in results:
        return Detection.DETECTED, ""
    if results and all(result in (RunOutcome.ERROR, RunOutcome.STOPPED) for result in results):
        return Detection.INVALID, "no check ran the mutant to a result"
    return Detection.UNDETECTED, ""


def recorded(store: Store) -> list[tuple[str, MutationRun]]:
    """The audit's mutation runs, found through their journal events as the native run is."""
    return [
        (event.record, store.get(event.record, MutationRun))
        for event in store.events()
        if event.kind == MUTATION
    ]


def run(
    state: Path,
    audit_id: str,
    *,
    limit: int = DEFAULT_LIMIT,
    runner: ivl.Runner | None = None,
) -> Result:
    """Run the first `limit` mutations of the audit's source, after a healthy control, and store each one with its control.

    Refused, with nothing run: when no qualified check passed, or when the inventory is not pinned. Refused after the control
    is stored, with no mutation run, when a check did not pass on the unmutated copy.
    """
    runner = ivl.DOCKER if runner is None else runner
    store = Store.open(state, audit_id)
    with engine.run_lock(store):
        audit = store.get(store.head().audit, Audit)
        selected = _selected(store)
        if not selected:
            raise Refused(
                "No qualified trace or relation check passed on its latest run, so there is nothing to mutate"
            )
        texts = _sources(store, audit)
        found = candidates(texts)
        image = engine.read_meter(store).image or runner.prepare_image(
            Path(audit.repo), audit.revision
        )
        names = {digest: check.id for digest, check in selected}
        mutations: list[Mutation] = []
        with tempfile.TemporaryDirectory(prefix="hypertrial-mutate-") as scratch:
            root = Path(scratch)
            # Plain init: runtime.git refuses a directory that is not yet a repository.
            subprocess.run(["git", "init", "-q", str(root)], check=True, env=gitio.git_env())
            _materialise(root, source_tree(Path(audit.repo), audit.revision))
            baseline = _commit(root, "pinned revision")
            outcomes = _outcomes(
                runner,
                audit.model_copy(update={"repo": str(root), "revision": baseline}),
                image,
                selected,
            )
            control = MutationControl(
                revision=audit.revision,
                image=image,
                outcomes=outcomes,
                depends=[digest for digest, _ in selected],
            )
            control_digest = store.put(control)
            store.record_event(CONTROL, control_digest)
            if not control.healthy:
                failed = [
                    names[item.check] for item in outcomes if item.outcome is not RunOutcome.PASSED
                ]
                raise Refused(
                    f"The healthy control failed: {', '.join(failed)} did not pass on the unmutated copy. "
                    "Its record is stored and no mutation ran."
                )
            # shortcut: each mutant runs every selected check in turn, so a run takes up to limit x checks x the trace limit; run the checks of all mutants in one harness call when that is too slow.
            # shortcut: mutation runs take no budget or cancel gate, so their cost and time sit outside the audit's; gate them when a mutate run must stay within the audit's budget.
            for candidate in found[:limit]:
                try:
                    mutated = candidate.apply(texts[candidate.path])
                    compile(mutated, candidate.path, "exec")
                except (SyntaxError, ValueError) as exc:
                    outcomes, detection, reason = [], Detection.INVALID, f"does not compile: {exc}"
                else:
                    target = root / candidate.path
                    target.write_bytes(mutated.encode())
                    mutant = _commit(root, "mutant")
                    outcomes = _outcomes(
                        runner,
                        audit.model_copy(update={"repo": str(root), "revision": mutant}),
                        image,
                        selected,
                    )
                    target.write_bytes(
                        texts[candidate.path].encode()
                    )  # restore the copy for the next mutant
                    detection, reason = _detection(outcomes)
                record = MutationRun(
                    operator=candidate.operator,
                    path=candidate.path,
                    line=candidate.line,
                    column=candidate.column,
                    original=candidate.original,
                    mutated=candidate.mutated,
                    control=control_digest,
                    outcomes=outcomes,
                    detection=detection,
                    reason=reason,
                    depends=[control_digest, *(item.check for item in outcomes)],
                )
                digest = store.put(record)
                store.record_event(MUTATION, digest)
                mutations.append(
                    Mutation(
                        candidate=candidate,
                        digest=digest,
                        record=record,
                        failed_by=[
                            names[item.check]
                            for item in outcomes
                            if item.outcome is RunOutcome.FAILED
                        ],
                    )
                )
    return Result(mutations=mutations, total=len(found))
