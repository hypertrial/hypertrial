"""The trusted runner facade in the real Docker runner: the Python template image, the worked-example trace against a
temporary repository shaped like waiting-queue and against the real target, z3 and Lean. Run by scripts/verify-docker."""

import subprocess
import time
from pathlib import Path

import pytest

from hypertrial import image
from hypertrial.audit import execute
from hypertrial.audit.records import Check, NativeOutcome, RunOutcome, TraceBody

pytestmark = pytest.mark.docker

TARGET = Path("/Volumes/Mac SSD/hypertrial/targets/waiting-queue")
TARGET_REVISION = "246b8b2f94f7004707a42582b1560eba41178ea7"
DIGEST = "a" * 64

# A queue with the same public surface as waiting-queue, for the temporary repository.
QUEUE = """class QueueFull(Exception):
    pass


class WaitingQueue:
    def __init__(self, capacity=3):
        self._capacity = capacity
        self._items = []

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise QueueFull(f"queue is full (capacity {self._capacity})")
        self._items.append(item)

    def dequeue(self):
        return self._items.pop(0)
"""
PYPROJECT = """[project]
name = "waiting-queue"
version = "0.1.0"
requires-python = ">=3.12"
dependencies = []
"""


def _step(op, sid, outcome, **fields):
    obligations = [] if op == "construct" else ["queue.bound@1"]
    return {
        "op": op,
        "id": sid,
        "expect": {"observation": f"{sid}.o", "obligations": obligations, "outcome": outcome},
        **fields,
    }


def worked_example(
    package: str, constructed: dict, exception: str = "waiting_queue.QueueFull"
) -> dict:
    """fill A, B, C; enqueue D (QueueFull); dequeue A; enqueue E; drain B, C, E."""
    none = {"kind": "returns", "value": None}
    return {
        "entry_point": f"{package}.WaitingQueue",
        "steps": [
            _step(
                "construct",
                "mk",
                {"kind": "returns", "value": constructed},
                target=f"{package}.WaitingQueue",
                args=[3],
            ),
            _step("call", "a", none, receiver="mk", method="enqueue", args=["A"]),
            _step("call", "b", none, receiver="mk", method="enqueue", args=["B"]),
            _step("call", "c", none, receiver="mk", method="enqueue", args=["C"]),
            _step(
                "call",
                "d",
                {"kind": "raises", "exception": exception},
                receiver="mk",
                method="enqueue",
                args=["D"],
            ),
            _step(
                "call",
                "deq1",
                {"kind": "returns", "value": "A"},
                receiver="mk",
                method="dequeue",
                args=[],
            ),
            _step("call", "e", none, receiver="mk", method="enqueue", args=["E"]),
            _step(
                "call",
                "dr1",
                {"kind": "returns", "value": "B"},
                receiver="mk",
                method="dequeue",
                args=[],
            ),
            _step(
                "call",
                "dr2",
                {"kind": "returns", "value": "C"},
                receiver="mk",
                method="dequeue",
                args=[],
            ),
            _step(
                "call",
                "dr3",
                {"kind": "returns", "value": "E"},
                receiver="mk",
                method="dequeue",
                args=[],
            ),
        ],
    }


def trace_check(doc: dict) -> Check:
    body = TraceBody.model_validate(doc)
    return Check.model_validate(
        {
            "id": "worked",
            "kind": "trace",
            "obligations": ["queue.bound@1"],
            "body": body.model_dump(mode="json"),
            "depends": [DIGEST],
        }
    )


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


@pytest.fixture(scope="session")
def queue_repo(tmp_path_factory):
    """A committed repository shaped like waiting-queue: pyproject.toml and uv.lock at the root, the package under src/."""
    repo = tmp_path_factory.mktemp("trace") / "waiting-queue-shaped"
    (repo / "src" / "waiting_queue").mkdir(parents=True)
    (repo / "src" / "waiting_queue" / "__init__.py").write_text(QUEUE)
    (repo / "pyproject.toml").write_text(PYPROJECT)
    subprocess.run(["uv", "lock"], cwd=repo, check=True, capture_output=True)
    git(repo, "init", "-q")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "queue")
    return repo


@pytest.fixture(scope="session")
def queue_image(queue_repo):
    return execute.prepare_image(queue_repo, "HEAD")


@pytest.fixture(scope="session")
def z3_image():
    return image.build_z3()["imageId"]


@pytest.fixture(scope="session")
def lean_image():
    return image.build_lean()["imageId"]


def test_the_template_image_runs_the_worked_example_against_a_waiting_queue_shaped_repository(
    queue_repo, queue_image
):
    revision = image.resolve_revision(queue_repo, "HEAD")
    doc = worked_example(
        "waiting_queue",
        {"repr": "<waiting_queue.WaitingQueue object>", "type": "WaitingQueue"},
    )
    fields = execute.run_trace(queue_repo, revision, queue_image, trace_check(doc), timeout=120)
    assert fields["outcome"] is RunOutcome.PASSED, fields["limits"]
    assert fields["unattempted"] == []
    assert len(fields["observations"]) == 10
    assert all(item.matched for item in fields["observations"])


@pytest.fixture(scope="session")
def flat_repo(tmp_path_factory):
    """A committed flat repository, as the demo target is: one module at the root and no project file."""
    repo = tmp_path_factory.mktemp("flat") / "waiting-queue-flat"
    repo.mkdir()
    (repo / "waiting_queue.py").write_text(QUEUE)
    git(repo, "init", "-q")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "flat queue")
    return repo


def test_a_flat_repository_without_a_project_file_traces_a_root_level_module_in_docker(flat_repo):
    revision = image.resolve_revision(flat_repo, "HEAD")
    image_id = execute.prepare_image(flat_repo, "HEAD")
    constructed = {"repr": "<waiting_queue.WaitingQueue object>", "type": "WaitingQueue"}
    doc = {
        "entry_point": "waiting_queue.WaitingQueue",
        "steps": [
            _step(
                "construct",
                "mk",
                {"kind": "returns", "value": constructed},
                target="waiting_queue.WaitingQueue",
                args=[3],
            )
        ],
    }
    fields = execute.run_trace(flat_repo, revision, image_id, trace_check(doc), timeout=120)
    assert fields["outcome"] is RunOutcome.PASSED, fields["limits"]
    assert [item.matched for item in fields["observations"]] == [True]


def test_a_root_level_module_named_like_a_stdlib_module_does_not_shadow_it_in_docker(queue_repo):
    shadow = queue_repo.parent / "shadowing"
    subprocess.run(["cp", "-R", str(queue_repo), str(shadow)], check=True)
    (shadow / "json.py").write_text(
        'raise RuntimeError("the repository json shadowed the stdlib")\n'
    )
    (shadow / "signal.py").write_text(
        'raise RuntimeError("the repository signal shadowed the stdlib")\n'
    )
    git(shadow, "add", ".")
    git(shadow, "commit", "-q", "-m", "shadowing modules")
    revision = image.resolve_revision(shadow, "HEAD")
    image_id = execute.prepare_image(shadow, "HEAD")
    doc = worked_example(
        "waiting_queue",
        {"repr": "<waiting_queue.WaitingQueue object>", "type": "WaitingQueue"},
    )
    fields = execute.run_trace(shadow, revision, image_id, trace_check(doc), timeout=120)
    assert fields["outcome"] is RunOutcome.PASSED, fields["limits"]


def test_a_seeded_silent_drop_is_caught_by_the_worked_example_in_docker(queue_repo):
    drop = queue_repo.parent / "dropping"
    subprocess.run(["cp", "-R", str(queue_repo), str(drop)], check=True)
    package = drop / "src" / "waiting_queue" / "__init__.py"
    package.write_text(
        QUEUE.replace(
            'raise QueueFull(f"queue is full (capacity {self._capacity})")', "return None"
        )
    )
    git(drop, "commit", "-q", "-am", "seed a silent drop")
    revision = image.resolve_revision(drop, "HEAD")
    image_id = execute.prepare_image(drop, "HEAD")
    doc = worked_example(
        "waiting_queue",
        {"repr": "<waiting_queue.WaitingQueue object>", "type": "WaitingQueue"},
    )
    fields = execute.run_trace(drop, revision, image_id, trace_check(doc), timeout=120)
    assert fields["outcome"] is RunOutcome.FAILED
    assert [item.step for item in fields["observations"] if not item.matched] == ["d"]
    assert fields["unattempted"] == []


@pytest.mark.skipif(not TARGET.exists(), reason="the waiting-queue target checkout is not present")
def test_the_real_waiting_queue_passes_the_worked_example():
    revision = image.resolve_revision(TARGET, TARGET_REVISION)
    image_id = execute.prepare_image(TARGET, TARGET_REVISION)
    # The real package defines QueueFull in its queue module and re-exports it, so the defining module is reported.
    doc = worked_example(
        "waiting_queue",
        {"repr": "<waiting_queue.queue.WaitingQueue object>", "type": "WaitingQueue"},
        exception="waiting_queue.queue.QueueFull",
    )
    fields = execute.run_trace(TARGET, revision, image_id, trace_check(doc), timeout=600)
    assert fields["outcome"] is RunOutcome.PASSED, fields["limits"]
    assert len(fields["observations"]) == 10


def test_z3_unsat_validates_the_property(z3_image):
    check = Check.model_validate(
        {
            "id": "z3-unsat",
            "kind": "z3",
            "obligations": ["queue.bound@1"],
            "body": {
                "source": "(declare-const x Int)\n(assert (>= x 0))\n"
                "(assert (! (not (>= (+ x 1) 1)) :named negated_property))\n(check-sat)\n",
                "stated_property": "for every Int x >= 0, x + 1 >= 1",
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )
    result = execute.run_z3(check, timeout=120)
    assert result["status"] == "validated", result
    assert result["image"] == z3_image


def test_z3_unsat_with_unsatisfiable_premises_is_rejected_as_vacuous_in_docker(z3_image):
    check = Check.model_validate(
        {
            "id": "z3-vacuous",
            "kind": "z3",
            "obligations": ["queue.bound@1"],
            "body": {
                # The premises contradict each other, so the unsat answer holds for any property.
                "source": "(declare-const x Int)\n(assert (> x 1))\n(assert (< x 0))\n"
                "(assert (! (not (> x 0)) :named negated_property))\n(check-sat)\n",
                "stated_property": "for every Int x, x > 0",
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )
    result = execute.run_z3(check, timeout=120)
    assert result["status"] == "rejected", result
    assert "vacuous" in result["detail"]
    assert result["image"] == z3_image


def test_z3_sat_refutes_with_a_model(z3_image):
    check = Check.model_validate(
        {
            "id": "z3-sat",
            "kind": "z3",
            "obligations": ["queue.bound@1"],
            "body": {
                "source": "(declare-const x Int)\n(assert (! (not (> x 0)) :named negated_property))\n(check-sat)\n",
                "stated_property": "for every Int x, x > 0",
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )
    result = execute.run_z3(check, timeout=120)
    assert result["status"] == "refuted", result
    assert "define-fun x" in result["counterexample"]


def test_lean_validates_a_proof_of_the_approved_statement(lean_image):
    approved = """import Init
namespace Proof
def relay (n : Nat) : Nat := n
theorem first (n : Nat) : relay n = relay n := by sorry
end Proof
"""
    solution = approved.replace("by sorry", "by rfl")
    check = Check.model_validate(
        {
            "id": "lean-first",
            "kind": "lean",
            "obligations": ["queue.bound@1"],
            "body": {
                "source": solution,
                "stated_property": approved,
                "theorem": "Proof.first",
                "allowed_imports": ["Init"],
                "permitted_axioms": [],
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )
    result = execute.run_lean(check, timeout=120)
    assert result["status"] == "validated", result
    assert result["image"] == lean_image


def test_z3_refuses_a_named_false_and_a_define_fun_that_is_literally_true_in_docker(z3_image):
    for source in (
        "(declare-const x Int)(check-sat)(assert (! (not false) :named negated_property))",
        "(declare-const x Int)(define-fun t () Bool true)(check-sat)"
        "(assert (! (not t) :named negated_property))",
    ):
        check = Check.model_validate(
            {
                "id": "z3-literal",
                "kind": "z3",
                "obligations": ["queue.bound@1"],
                "body": {
                    "source": source,
                    "stated_property": "a literal truth",
                    "model_of": [],
                },
                "depends": [DIGEST],
            }
        )
        result = execute.run_z3(check, timeout=120)
        assert result["status"] == "rejected", result
        assert result["image"] is None  # refused before the solver ran


def _z3_proof(source: str) -> Check:
    return Check.model_validate(
        {
            "id": "z3-shape",
            "kind": "z3",
            "obligations": ["queue.bound@1"],
            "body": {"source": source, "stated_property": "a shape", "model_of": []},
            "depends": [DIGEST],
        }
    )


def test_z3_rejects_a_tautology_as_saying_nothing_about_the_code_in_docker(z3_image):
    # (not P) is unsat for every premise set, because P is valid, so the unsat answer says nothing about the code.
    source = (
        "(declare-const x Int)\n"
        "(assert (! (not (or (> x 0) (not (> x 0)))) :named negated_property))\n(check-sat)\n"
    )
    result = execute.run_z3(_z3_proof(source), timeout=120)
    assert result["status"] == "rejected", result
    assert "says nothing about the code" in result["detail"]
    assert result["image"] == z3_image


@pytest.mark.parametrize(
    "source",
    [
        "(declare-const q Int)(assert (! (notEmpty q) :named negated_property))(check-sat)",
        "(declare-const q Int)(assert (! (not (> q 0) q) :named negated_property))(check-sat)",
    ],
)
def test_z3_refuses_a_negation_that_is_not_not_of_one_term_in_docker(source):
    result = execute.run_z3(_z3_proof(source), timeout=120)
    assert result["status"] == "rejected", result
    assert result["image"] is None  # refused before the solver ran


@pytest.mark.parametrize(
    "source",
    [
        # the named negation after the check-sat, and inside a pushed level that is popped before it
        "(declare-const x Int)(check-sat)(assert (! (not (> (+ x 1) x)) :named negated_property))",
        "(declare-const x Int)(push)"
        "(assert (! (not (> (+ x 1) x)) :named negated_property))(pop)(check-sat)",
    ],
)
def test_z3_refuses_the_negation_in_the_wrong_order_in_docker(source):
    result = execute.run_z3(_z3_proof(source), timeout=120)
    assert result["status"] == "rejected", result
    assert "top of the assertion stack" in result["detail"]
    assert result["image"] is None  # refused before the solver ran


def test_z3_validates_a_proof_whose_property_is_named_through_define_fun_in_docker(z3_image):
    check = Check.model_validate(
        {
            "id": "z3-define-fun",
            "kind": "z3",
            "obligations": ["queue.bound@1"],
            "body": {
                "source": "(declare-const x Int)(assert (>= x 0))(define-fun g () Bool (>= (+ x 1) 1))\n"
                "(assert (! (not g) :named negated_property))\n(check-sat)\n",
                "stated_property": "for every Int x >= 0, x + 1 >= 1",
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )
    result = execute.run_z3(check, timeout=120)
    assert result["status"] == "validated", result


def test_a_package_named_like_a_standard_library_module_is_not_traced_in_docker(queue_repo):
    shadow = queue_repo.parent / "stdlib-named"
    subprocess.run(["cp", "-R", str(queue_repo), str(shadow)], check=True)
    (shadow / "src" / "queue").mkdir()
    (shadow / "src" / "queue" / "__init__.py").write_text(QUEUE.replace("WaitingQueue", "Queue"))
    git(shadow, "add", ".")
    git(shadow, "commit", "-q", "-m", "a package named queue")
    revision = image.resolve_revision(shadow, "HEAD")
    image_id = execute.prepare_image(shadow, "HEAD")
    doc = {
        "entry_point": "queue.Queue",
        "steps": [
            _step(
                "construct",
                "mk",
                {"kind": "returns", "value": None},
                target="queue.Queue",
                args=[3],
            )
        ],
    }
    fields = execute.run_trace(shadow, revision, image_id, trace_check(doc), timeout=120)
    # The harness refuses the package before any step runs, so the run is an error and no step is observed.
    assert fields["outcome"] is RunOutcome.ERROR
    assert fields["observations"] == [] and fields["unattempted"] == ["mk"]
    assert "not the package in the target's source tree" in fields["limits"][0]


def _native(queue_repo, queue_image, code: str | None, *, argv=None, timeout=120) -> dict:
    revision = image.resolve_revision(queue_repo, "HEAD")
    command = argv if argv is not None else [execute.TARGET_PYTHON, "-c", code]
    return execute.run_native(queue_repo, revision, queue_image, command, timeout=timeout)


def test_a_native_command_that_exits_zero_is_passed_with_its_output_in_docker(
    queue_repo, queue_image
):
    fields = _native(queue_repo, queue_image, "print('2 passed')")
    assert fields["outcome"] is NativeOutcome.PASSED
    assert fields["returncode"] == 0
    assert "2 passed" in fields["output"]


def test_a_native_command_that_exits_three_is_failed_in_docker(queue_repo, queue_image):
    fields = _native(queue_repo, queue_image, "import sys; sys.exit(3)")
    assert fields["outcome"] is NativeOutcome.FAILED
    assert fields["returncode"] == 3


def test_a_native_command_missing_from_the_image_is_not_passed_in_docker(queue_repo, queue_image):
    fields = _native(queue_repo, queue_image, None, argv=["hypertrial-no-such-command"])
    assert fields["outcome"] is not NativeOutcome.PASSED
    assert fields["output"]


def test_a_native_command_past_its_timeout_is_an_error_that_returns_in_docker(
    queue_repo, queue_image
):
    started = time.monotonic()
    fields = _native(queue_repo, queue_image, "import time; time.sleep(30)", timeout=2)
    # The worker allows its 15 second process margin on top of the timeout.
    assert time.monotonic() - started < 25
    assert fields["outcome"] is NativeOutcome.ERROR
    assert fields["returncode"] is None


def test_a_native_command_with_more_than_a_megabyte_of_output_passes_in_docker(
    queue_repo, queue_image
):
    fields = _native(queue_repo, queue_image, "import sys; sys.stdout.write('x' * 1_500_000)")
    assert fields["outcome"] is NativeOutcome.PASSED
    assert len(fields["output"]) <= execute.NATIVE_OUTPUT
