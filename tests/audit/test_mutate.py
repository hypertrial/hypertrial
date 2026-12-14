"""Seeded mutations: the operators, and the run against a fake runner that fails a check on a seeded signature."""

import os
from dataclasses import replace
from pathlib import Path

import pytest
from builders import audit, cas, check, claim, fas, obligation
from builders import run as make_run
from helpers import commit, git
from typer.testing import CliRunner

from hypertrial import gitio
from hypertrial.audit import engine, ivl, mutate
from hypertrial.audit.records import (
    Detection,
    Inventory,
    InventoryItem,
    MutationControl,
    MutationOperator,
    RunOutcome,
)
from hypertrial.audit.store import Store
from hypertrial.cli import app
from hypertrial.runtime import source_tree

IMAGE = "sha256:" + "1" * 64
SOURCE = """LIMIT = 3


def put(item, size):
    if size < LIMIT:
        return item
    return None
"""
# The copy that the fake runner fails: the comparison mutation, which a real trace would catch.
SEEDED = "size <= LIMIT"


def _values(texts):
    return [
        (c.operator.value, c.path, c.line, c.column, c.original, c.mutated)
        for c in mutate.candidates(texts)
    ]


@pytest.mark.parametrize(
    ("symbol", "flipped"),
    [("<", "<="), ("<=", "<"), (">", ">="), (">=", ">"), ("==", "!="), ("!=", "==")],
)
def test_each_comparison_flips_to_its_neighbour(symbol, flipped):
    text = f"x = a {symbol} b\n"
    [candidate] = mutate.candidates({"m.py": text})
    assert candidate.operator is MutationOperator.COMPARISON
    assert (candidate.original, candidate.mutated) == (symbol, flipped)
    assert candidate.apply(text) == f"x = a {flipped} b\n"


def test_a_chained_comparison_flips_each_operator_and_skips_the_zero():
    text = "x = 0 < a <= 5\n"
    assert _values({"m.py": text}) == [
        ("comparison", "m.py", 1, 7, "<", "<="),
        ("comparison", "m.py", 1, 11, "<=", "<"),
        ("constant", "m.py", 1, 14, "5", "6"),
    ]


def test_an_integer_constant_shifts_up_by_one_wherever_it_is():
    text = "a = 5\nb = -5\nc = 0x10\n"
    found = mutate.candidates({"m.py": text})
    assert [(c.original, c.mutated) for c in found] == [("5", "6"), ("5", "6"), ("0x10", "17")]
    assert found[1].apply(text).splitlines()[1] == "b = -6"


@pytest.mark.parametrize(
    "text",
    [
        "x = 0\ny = 1\n",  # flags stand for booleans
        "x = True\ny = False\n",
        "x = 1.5\n",
        's = "len 7"\n',
        '"""Holds 3 items."""\n',  # docstrings and strings are not code
        "t = b'4'\n",
    ],
)
def test_booleans_floats_strings_and_docstrings_offer_no_mutation(text):
    assert mutate.candidates({"m.py": text}) == []


def test_candidates_come_in_path_line_and_column_order():
    texts = {"b.py": "x = 5\ny = 7\n", "a.py": "z = 4 == 4\n"}
    assert [(c.path, c.line, c.column) for c in mutate.candidates(texts)] == [
        ("a.py", 1, 5),
        ("a.py", 1, 7),
        ("a.py", 1, 10),
        ("b.py", 1, 5),
        ("b.py", 2, 5),
    ]


def test_an_operator_inside_a_comment_between_the_operands_is_not_a_candidate():
    text = "x = (a  # a < b\n     < c)\n"
    [candidate] = mutate.candidates({"m.py": text})
    assert (candidate.line, candidate.original, candidate.mutated) == (2, "<", "<=")
    assert candidate.apply(text) == "x = (a  # a < b\n     <= c)\n"


def test_a_file_that_does_not_parse_cannot_be_mutated():
    with pytest.raises(ValueError, match="does not parse"):
        mutate.candidates({"m.py": "def f(:\n"})


class SeededRunner:
    """A trusted runner whose checks read the source at the revision they are given. The copy with the comparison mutation
    fails, as a real trace would; `errors_on` names a source text whose runs are errors, and `stops_on` one whose runs stop."""

    def __init__(self, *, fail_control=False, errors_on=None, stops_on=None):
        self.fail_control = fail_control
        self.errors_on = errors_on
        self.stops_on = stops_on
        self.seen: list[str] = []  # the source each run read

    def prepare_image(self, repo, revision):
        return IMAGE

    def run_trace(self, repo, revision, image, check, *, timeout):
        text = gitio.read_file(Path(repo), revision, "src/queue.py").decode()
        self.seen.append(text)
        if self.errors_on is not None and self.errors_on in text:
            return {"outcome": RunOutcome.ERROR}
        if self.stops_on is not None and self.stops_on in text:
            return {"outcome": RunOutcome.STOPPED}
        failed = self.fail_control or SEEDED in text
        return {"outcome": RunOutcome.FAILED if failed else RunOutcome.PASSED}


@pytest.fixture
def repo(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text(SOURCE)
    return root, commit(root)


def test_a_tracked_symlink_is_copied_as_a_link(tmp_path, repo):
    root, _ = repo
    (root / "src" / "alias.py").symlink_to("queue.py")
    revision = commit(root)
    copy = tmp_path / "copy"
    copy.mkdir()

    mutate._materialise(copy, source_tree(root, revision))

    assert os.readlink(copy / "src" / "alias.py") == "queue.py"
    assert (copy / "src" / "queue.py").read_text() == SOURCE


def _passed(check_digest):
    def observed(step, observation):
        return {
            "step": step,
            "observation": observation,
            "expected": {"kind": "returns", "value": None},
            "observed": {"kind": "returns", "value": None},
            "matched": True,
        }

    return make_run(
        check=check_digest,
        outcome="passed",
        unattempted=[],
        observations=[observed("s1", "obs1"), observed("s2", "obs2")],
    )


def _audit(state, root, revision, *, qualified=True, passed=True):
    """An audit whose approved FAS names one obligation, tested by one qualified check whose run passed (or failed)."""
    store = Store.create(state, audit(repo=str(root), revision=revision, scope={"paths": ["src"]}))
    inventory = store.put(
        Inventory(
            revision=revision,
            items=[InventoryItem(path="src/queue.py", kind="code", blob_digest="a" * 40)],
        )
    )
    engine._write_meter(store, engine.Meter(inventory=inventory, image=IMAGE))
    claim_digest = store.put(claim())
    obligation_digest = store.put(obligation(depends=[claim_digest]))
    cas_digest = store.put(cas(claims=[claim_digest]))
    store.set_head(
        cas=cas_digest, fas=store.put(fas(cas=cas_digest, obligations=[obligation_digest]))
    )
    status = "qualified" if qualified else "unqualified"
    check_digest = store.put(check(depends=[obligation_digest], qualification={"status": status}))
    if passed:
        store.put(_passed(check_digest))
    else:
        store.put(
            make_run(
                check=check_digest,
                outcome="failed",
                observations=[
                    {
                        "step": "s1",
                        "observation": "obs1",
                        "expected": {"kind": "returns", "value": None},
                        "observed": {"kind": "returns", "value": 1},
                        "matched": False,
                    }
                ],
                unattempted=["s2"],
            )
        )
    return store


def _controls(store):
    return [event.record for event in store.events() if event.kind == mutate.CONTROL]


def test_a_healthy_control_is_stored_and_each_mutation_is_compared_with_it(tmp_path, repo):
    root, revision = repo
    state = tmp_path / "state"
    store = _audit(state, root, revision)
    runner = SeededRunner()

    result = mutate.run(state, "aud-1", runner=runner)

    assert [item.record.detection for item in result.mutations] == [
        Detection.UNDETECTED,
        Detection.DETECTED,
    ]
    assert result.total == 2
    [control_digest] = _controls(store)
    control = store.get(control_digest, MutationControl)
    assert control.healthy and control.revision == revision
    stored = mutate.recorded(Store.open(state, "aud-1"))
    assert [digest for digest, _ in stored] == [item.digest for item in result.mutations]
    assert all(record.control == control_digest for _, record in stored)
    constant, comparison = (record for _, record in stored)
    assert (constant.original, constant.mutated, constant.line) == ("3", "4", 1)
    assert (comparison.original, comparison.mutated, comparison.line) == ("<", "<=", 5)
    assert comparison.depends == [control_digest, *(item.check for item in comparison.outcomes)]
    assert result.mutations[1].failed_by == ["chk1"]
    # The control ran the unmutated copy, each mutant its own commit, and the copy was restored between them.
    assert runner.seen[0] == SOURCE
    assert "LIMIT = 4" in runner.seen[1]
    assert SEEDED in runner.seen[2] and "LIMIT = 3" in runner.seen[2]


def test_a_failing_control_stops_before_any_mutation(tmp_path, repo):
    root, revision = repo
    state = tmp_path / "state"
    store = _audit(state, root, revision)
    runner = SeededRunner(fail_control=True)

    with pytest.raises(mutate.Refused, match="healthy control failed: chk1"):
        mutate.run(state, "aud-1", runner=runner)

    [control_digest] = _controls(store)
    assert not store.get(control_digest, MutationControl).healthy
    assert mutate.recorded(store) == []
    assert runner.seen == [SOURCE]


@pytest.mark.parametrize(("qualified", "passed"), [(False, True), (True, False)])
def test_without_a_qualified_passing_check_nothing_is_run_or_stored(
    tmp_path, repo, qualified, passed
):
    root, revision = repo
    state = tmp_path / "state"
    store = _audit(state, root, revision, qualified=qualified, passed=passed)
    events = store.events()
    runner = SeededRunner()

    with pytest.raises(mutate.Refused, match="nothing to mutate"):
        mutate.run(state, "aud-1", runner=runner)

    assert store.events() == events
    assert runner.seen == []


def test_the_audited_checkout_keeps_its_head_and_its_files(tmp_path, repo):
    root, revision = repo
    state = tmp_path / "state"
    _audit(state, root, revision)
    before = (
        git(root, "rev-parse", "HEAD"),
        git(root, "status", "--porcelain"),
        (root / "src" / "queue.py").read_bytes(),
    )

    mutate.run(state, "aud-1", runner=SeededRunner())

    after = (
        git(root, "rev-parse", "HEAD"),
        git(root, "status", "--porcelain"),
        (root / "src" / "queue.py").read_bytes(),
    )
    assert after == before


def test_a_mutant_that_does_not_compile_is_invalid_and_runs_nothing(tmp_path, repo, monkeypatch):
    root, revision = repo
    state = tmp_path / "state"
    _audit(state, root, revision)
    real = mutate.candidates
    monkeypatch.setattr(
        mutate,
        "candidates",
        lambda texts: [
            replace(item, mutated=")")
            for item in real(texts)
            if item.operator is MutationOperator.COMPARISON
        ],
    )
    runner = SeededRunner()

    result = mutate.run(state, "aud-1", runner=runner)

    [mutation] = result.mutations
    assert mutation.record.detection is Detection.INVALID
    assert mutation.record.reason.startswith("does not compile")
    assert mutation.record.outcomes == []
    assert runner.seen == [SOURCE]


def test_a_mutant_whose_checks_all_stop_is_invalid_as_one_whose_checks_error_is(tmp_path, repo):
    root, revision = repo
    state = tmp_path / "state"
    _audit(state, root, revision)
    runner = SeededRunner(stops_on="LIMIT = 4")

    result = mutate.run(state, "aud-1", runner=runner)

    constant, _ = (item.record for item in result.mutations)
    assert constant.detection is Detection.INVALID
    assert [item.outcome for item in constant.outcomes] == [RunOutcome.STOPPED]


def test_a_mutant_whose_checks_all_error_is_invalid_and_an_error_is_not_detection(tmp_path, repo):
    root, revision = repo
    state = tmp_path / "state"
    store = _audit(state, root, revision)
    runner = SeededRunner(errors_on="LIMIT = 4")

    result = mutate.run(state, "aud-1", runner=runner)

    constant, comparison = (item.record for item in result.mutations)
    assert constant.detection is Detection.INVALID
    assert [item.outcome for item in constant.outcomes] == [RunOutcome.ERROR]
    assert comparison.detection is Detection.DETECTED
    assert len(mutate.recorded(store)) == 2


def test_the_limit_caps_the_mutations_and_the_rest_are_counted(tmp_path, repo):
    root, revision = repo
    state = tmp_path / "state"
    _audit(state, root, revision)
    runner = SeededRunner()

    result = mutate.run(state, "aud-1", limit=1, runner=runner)

    assert [item.candidate.original for item in result.mutations] == ["3"]
    assert result.total == 2
    assert len(runner.seen) == 2  # the control and the one mutant


def test_the_mutate_command_prints_the_table_and_the_summary(tmp_path, repo, monkeypatch):
    root, revision = repo
    state = tmp_path / "state"
    _audit(state, root, revision)
    monkeypatch.setattr(ivl, "DOCKER", SeededRunner())

    result = CliRunner().invoke(app, ["--state", str(state), "audit", "mutate", "aud-1"])

    assert result.exit_code == 0, result.output
    lines = result.output.splitlines()
    assert lines[0].split() == ["Mutation", "Location", "Detected", "By", "check"]
    assert lines[1].split() == ["3", "->", "4", "src/queue.py:1:9", "no"]
    assert lines[2].split() == ["<", "->", "<=", "src/queue.py:5:13", "yes", "chk1"]
    assert lines[-1] == "detected 1 of 2 (0 invalid)"


def test_the_mutate_command_names_the_skipped_candidates_and_exits_non_zero_when_refused(
    tmp_path, repo, monkeypatch
):
    root, revision = repo
    state = tmp_path / "state"
    _audit(state, root, revision)
    monkeypatch.setattr(ivl, "DOCKER", SeededRunner())

    limited = CliRunner().invoke(
        app, ["--state", str(state), "audit", "mutate", "aud-1", "--limit", "1"]
    )
    assert limited.exit_code == 0, limited.output
    assert limited.output.splitlines()[-1] == "skipped 1 candidates beyond --limit 1"

    monkeypatch.setattr(ivl, "DOCKER", SeededRunner(fail_control=True))
    failed = CliRunner().invoke(app, ["--state", str(state), "audit", "mutate", "aud-1"])
    assert failed.exit_code == 1
    assert "healthy control failed" in failed.output
