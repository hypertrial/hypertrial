"""The trusted runner facade without Docker: strict parsing of harness output, the z3 allow-list, result mapping for
z3 and Lean through fakes, and the trace runner through a fake worker and the in-process harness."""

import json

import pytest

from hypertrial import image, proof_checker
from hypertrial.audit import execute, trace_harness
from hypertrial.audit.records import Check, NativeOutcome, Returns, RunOutcome, RunRecord, TraceBody

DIGEST = "a" * 64
REVISION = "1" * 40
PACKAGE = "fake_queue"


def _outcome(kind, value):
    if kind == "returns":
        return {"kind": "returns", "value": value}
    return {"kind": "raises", "exception": value}


def trace_body() -> TraceBody:
    def step(op, sid, outcome, **fields):
        obligations = [] if op == "construct" else ["queue.bound@1"]
        expect = {"observation": f"{sid}.o", "obligations": obligations, "outcome": outcome}
        return {"op": op, "id": sid, "expect": expect, **fields}

    return TraceBody.model_validate(
        {
            "entry_point": f"{PACKAGE}.WaitingQueue",
            "steps": [
                step(
                    "construct",
                    "mk",
                    _outcome("returns", None),
                    target=f"{PACKAGE}.WaitingQueue",
                    args=[1],
                ),
                step(
                    "call",
                    "d",
                    _outcome("raises", f"{PACKAGE}.QueueFull"),
                    receiver="mk",
                    method="enqueue",
                    args=["A"],
                ),
                step(
                    "call", "e", _outcome("returns", "A"), receiver="mk", method="dequeue", args=[]
                ),
            ],
        }
    )


def observation(sid, observed, matched):
    """An observed item as the harness writes it: a returned value carries the digest of its canonical JSON."""
    if "returned" in observed:
        observed = {
            "returned": observed["returned"],
            "sha256": trace_harness.digest(observed["returned"]),
        }
    return {"step": sid, "observation": f"{sid}.o", "observed": observed, "matched": matched}


def document(observations, unattempted=(), outcome="passed", **extra):
    doc = {
        "observations": observations,
        "unattempted": list(unattempted),
        "outcome": outcome,
        "interpreter": "3.12.0",
        **extra,
    }
    return json.dumps(doc)


OK_MK = observation("mk", {"returned": None}, True)
OK_D = observation("d", {"raised": f"{PACKAGE}.QueueFull", "message": "full"}, True)
OK_E = observation("e", {"returned": "A"}, True)


def test_a_passed_document_becomes_observed_records_and_a_valid_run_record():
    fields = execute.parse_output(document([OK_MK, OK_D, OK_E]), trace_body())
    assert fields.pop("interpreter") == "3.12.0"
    assert fields["outcome"] is RunOutcome.PASSED
    assert fields["unattempted"] == []
    assert [item.matched for item in fields["observations"]] == [True, True, True]
    record = RunRecord(
        check=DIGEST,
        revision=REVISION,
        image="sha256:" + "b" * 64,
        tool={"package_version": "0.0.0", "package_digest": DIGEST, "harness_sha256": DIGEST},
        entry_point=f"{PACKAGE}.WaitingQueue",
        seconds=0.0,
        depends=[DIGEST],
        **fields,
    )
    assert record.outcome is RunOutcome.PASSED


def test_a_failed_document_is_failed_and_keeps_the_mismatch():
    mismatched = observation("d", {"returned": None}, False)
    doc = document([OK_MK, mismatched, OK_E], outcome="failed")
    fields = execute.parse_output(doc, trace_body())
    assert fields["outcome"] is RunOutcome.FAILED
    assert [item.matched for item in fields["observations"]] == [True, False, True]


def test_an_object_returned_where_a_raise_was_required_is_a_mismatch_not_an_error():
    summary = {"returned": {"repr": "<Entry>", "type": "Entry"}, "sha256": None}
    returned = {**OK_D, "observed": summary, "matched": False}

    fields = execute.parse_output(document([OK_MK, returned, OK_E], outcome="failed"), trace_body())

    assert fields["outcome"] is RunOutcome.FAILED
    seen = fields["observations"][1]
    assert (seen.step, seen.matched, seen.sha256) == ("d", False, None)
    # Where a value was expected, an object cannot be compared, so the document is still refused.
    uncomparable = {**OK_E, "observed": summary, "matched": False}
    with pytest.raises(ValueError, match="not comparable"):
        execute.parse_output(document([OK_MK, OK_D, uncomparable], outcome="failed"), trace_body())


def test_a_stopped_document_names_each_unattempted_step_with_its_reason():
    doc = document(
        [OK_MK],
        unattempted=[
            {"step": "d", "reason": "receiver mk was not constructed"},
            {"step": "e", "reason": "receiver mk was not constructed"},
        ],
        outcome="stopped",
    )
    fields = execute.parse_output(doc, trace_body())
    assert fields["outcome"] is RunOutcome.STOPPED
    assert fields["unattempted"] == ["d", "e"]
    assert "step d unattempted: receiver mk was not constructed" in fields["limits"]


def test_an_error_document_keeps_its_completed_observations_and_reason():
    doc = document([OK_MK], outcome="error", reason="harness failed: KeyError")
    fields = execute.parse_output(doc, trace_body())
    assert fields["outcome"] is RunOutcome.ERROR
    assert fields["limits"][0] == "harness error: harness failed: KeyError"


def test_an_error_document_leaves_every_unobserved_step_unattempted():
    doc = document([OK_MK], outcome="error", reason="target is outside the allowed packages")
    fields = execute.parse_output(doc, trace_body())
    assert fields["observations"] and fields["outcome"] is RunOutcome.ERROR
    observed = {observed.step for observed in fields["observations"]}
    assert set(fields["unattempted"]) == {step.id for step in trace_body().steps} - observed


@pytest.mark.parametrize(
    "text",
    [
        "not json",
        "[]",
        json.dumps({"observations": [], "unattempted": [], "outcome": "maybe"}),
        json.dumps({"observations": [], "unattempted": [], "outcome": "passed", "extra": 1}),
        json.dumps({"observations": [], "unattempted": [], "outcome": "error"}),
        json.dumps({"observations": [], "unattempted": [], "outcome": "passed", "reason": "x"}),
        document([OK_MK, OK_D, OK_E, OK_E]),
        document([OK_MK, dict(OK_D, step="ghost")]),
        document([OK_MK, dict(OK_D, observation="wrong.o"), OK_E]),
        document([OK_MK, dict(OK_D, observed={"returned": 1, "raised": "X"}), OK_E]),
        document([OK_MK, dict(OK_D, observed={"raised": "QueueFull"}), OK_E]),
        document([OK_MK, dict(OK_D, observed={"raised": "_Private", "message": ""}), OK_E]),
        document([OK_MK, dict(OK_D, matched="yes"), OK_E]),
        document([OK_MK, dict(OK_D, observed={"returned": None}, matched=True), OK_E]),
        document(
            [OK_MK, dict(OK_D, observed={"returned": None}, matched=False), OK_E], outcome="passed"
        ),
        document([OK_MK, OK_D]),
        document(
            [OK_MK, OK_D, OK_E], unattempted=[{"step": "e", "reason": "x"}], outcome="stopped"
        ),
        document(
            [OK_MK, OK_D],
            unattempted=[
                {"step": "e", "reason": ""},
            ],
            outcome="stopped",
        ),
        document(
            [OK_MK, OK_D], unattempted=[{"step": "e", "reason": "x", "extra": 1}], outcome="stopped"
        ),
        document([OK_MK, OK_D, OK_E], unattempted=[{"step": "e", "reason": "x"}], outcome="passed"),
        document(
            [OK_MK, OK_D],
            unattempted=[{"step": "e", "reason": "x"}, {"step": "e", "reason": "x"}],
            outcome="stopped",
        ),
        document([OK_MK, OK_D], unattempted=[{"step": "d", "reason": "x"}], outcome="stopped"),
        document([OK_MK, OK_D, OK_E], outcome="stopped"),
        document([OK_MK, OK_D, OK_E]).replace('"matched": true', '"matched": NaN', 1),
    ],
)
def test_a_malformed_or_inconsistent_document_is_refused(text):
    with pytest.raises(ValueError):
        execute.parse_output(text, trace_body())


def test_a_document_over_the_size_limit_is_refused(monkeypatch):
    monkeypatch.setattr(trace_harness, "MAX_OUTPUT", 64)
    with pytest.raises(ValueError, match="size limit"):
        execute.parse_output(document([OK_MK, OK_D, OK_E]), trace_body())


def test_a_document_with_a_non_json_observed_value_is_a_value_error_not_a_crash():
    doc = document([OK_MK, dict(OK_D, observed={"returned": float("inf")}), OK_E])
    with pytest.raises(ValueError):
        execute.parse_output(doc.replace("Infinity", "1e999"), trace_body())


NAMED_NEGATION = "(declare-const x Int)(assert (! (not (> x 0)) :named negated_property))"
NEGATION = (
    "(declare-const x Int)(assert (! (not (> (+ x 1) x)) :named negated_property))(check-sat)"
)


@pytest.mark.parametrize(
    "script",
    [
        "(set-logic QF_LIA)(declare-const x Int)(assert (not (> (+ x 1) x)))",
        "(declare-fun f (Int) Int) (define-fun g () Int 3) (assert (= (f g) 3)) (push) (pop)",
        "(set-option :timeout 1000)",
        '(declare-const |odd name| Int)(assert (= |odd name| "a""b"))',
        "(declare-const x Int) ; (get-model) and (exit) are only in this comment\n",
    ],
)
def test_the_allow_list_accepts_the_commands_a_check_needs(script):
    execute.check_script(script + NAMED_NEGATION + "(check-sat)")


@pytest.mark.parametrize(
    "script",
    [
        "(declare-const x Int)(assert(! (not (> x 0)) :named negated_property))(check-sat)",
        "(declare-const x Int)(assert(!(not (> x 0)):named negated_property))(check-sat)",
    ],
)
def test_the_negation_may_be_written_without_a_space_after_assert(script):
    execute.check_script(script)


def test_a_script_must_assert_its_negated_property_once_and_named():
    with pytest.raises(ValueError, match="negated_property"):
        execute.check_script("(declare-const x Int)(check-sat)")
    with pytest.raises(ValueError, match="negated_property"):
        execute.check_script("(declare-const x Int)" + NAMED_NEGATION * 2 + "(check-sat)")


@pytest.mark.parametrize(
    "script",
    [
        "(declare-const q Int)(assert (! (notEmpty q) :named negated_property))(check-sat)",
        "(declare-const x Int)(assert (! (not (> x 0) x) :named negated_property))(check-sat)",
        "(declare-const x Int)(assert (! (not (> x 0)) :named negated_property :weight 2))(check-sat)",
        "(declare-const x Int)(assert (! (not) :named negated_property))(check-sat)",
    ],
)
def test_the_negation_must_be_exactly_not_applied_to_one_term(script):
    with pytest.raises(ValueError, match="negated_property"):
        execute.check_script(script)


@pytest.mark.parametrize(
    "script",
    [
        # the named negation after the check-sat, and at a stack depth above zero
        "(declare-const x Int)(check-sat)" + NAMED_NEGATION,
        "(declare-const x Int)(push)" + NAMED_NEGATION + "(pop)(check-sat)",
        "(declare-const x Int)(push 1)" + NAMED_NEGATION + "(check-sat)",
    ],
)
def test_the_negated_property_must_come_before_the_check_at_the_top_of_the_stack(script):
    with pytest.raises(ValueError, match="top of the assertion stack"):
        execute.check_script(script)


@pytest.mark.parametrize(
    "script",
    [
        "(declare-const x Int)(check-sat)(get-model)",
        "(declare-const x Int)(check-sat)(exit)",
        '(echo "leak")(check-sat)',
        '(include "/etc/passwd")(check-sat)',
        '(set-option :diagnostic-output-channel "/tmp/out")(check-sat)',
        "(set-option :produce-proofs true)(check-sat)",
        "(set-info :status sat)(check-sat)",
        "(declare-const x Int)",
        "(check-sat)(check-sat)",
        "(declare-const x Int)(check-sat (x))",
        "(assert (> x 0)",
        "(declare-const x Int))(check-sat)",
        "x (check-sat)",
        '(echo "unterminated)(check-sat)',
        "(declare-const |unterminated Int)(check-sat)",
        "(declare-const x Int)((check-sat))",
        "(set-logic QF_LIA (check-sat))",
    ],
)
def test_the_allow_list_refuses_anything_outside_it(script):
    with pytest.raises(ValueError):
        execute.check_script(script)


def _z3_check(source: str) -> Check:
    return Check.model_validate(
        {
            "id": "z3c",
            "kind": "z3",
            "obligations": ["queue.bound@1"],
            "body": {"source": source, "stated_property": "x + 1 > x", "model_of": []},
            "depends": [DIGEST],
        }
    )


@pytest.fixture
def z3_solver(monkeypatch):
    """A z3 run per solver call, in order: the proof, the premises with P asserted, then P alone. Each call returns its
    output (`out`, `premises`, `alone`) and the first script is recorded."""
    seen: dict = {"scripts": []}

    def fake_run(image_id, argv, inputs, outputs, deadline):
        script = inputs["check.smt2"].decode()
        seen.setdefault("argv", argv)
        seen.setdefault("script", script)
        seen["scripts"].append(script)
        outs = [
            seen.get("out", b""),
            seen.get("premises", b"sat\nsat\n"),
            seen.get("alone", b"sat\n"),
        ]
        return 0, {"code": b"0\n", "out": outs[len(seen["scripts"]) - 1], "err": b""}

    monkeypatch.setattr(execute, "z3_image", lambda: "sha256:" + "c" * 64)
    monkeypatch.setattr(proof_checker, "run_step", fake_run)
    return seen


@pytest.mark.parametrize(
    "out, status",
    [
        (b'unsat\n(error "line 6 column 10: model is not available")\n', "validated"),
        (b"unknown\n", "unknown"),
        (b'(error "line 1 column 2: unknown constant y")\nunsat\n', "rejected"),
        (b"", "incomplete"),
        (b"something else\n", "incomplete"),
    ],
)
def test_z3_verdicts_map_to_their_statuses(z3_solver, out, status):
    z3_solver["out"] = out
    result = execute.run_z3(_z3_check(NEGATION), timeout=30)
    assert result["status"] == status
    assert result["tool"].checker["engine"] == "z3"


def test_z3_sat_refutes_with_the_model_as_the_counterexample(z3_solver):
    z3_solver["out"] = b"sat\n(\n  (define-fun x () Int\n    0)\n)\n"
    result = execute.run_z3(_z3_check(NEGATION), timeout=30)
    assert result["status"] == "refuted"
    assert result["counterexample"] == "(\n  (define-fun x () Int\n    0)\n)"


def test_z3_runs_the_negation_with_get_model_and_a_solver_timeout(z3_solver):
    z3_solver["out"] = b"unsat\n"
    execute.run_z3(_z3_check(NEGATION), timeout=30)
    assert z3_solver["script"] == NEGATION + "\n(get-model)\n"
    assert z3_solver["argv"][:3] == ["z3", "-smt2", "-T:29"]


def test_an_unsat_negation_with_satisfiable_premises_validates(z3_solver):
    z3_solver["out"] = b"unsat\n"
    assert execute.run_z3(_z3_check(NEGATION), timeout=30)["status"] == "validated"


def test_an_unsat_negation_whose_premises_are_contradictory_is_rejected_as_vacuous(z3_solver):
    z3_solver["out"] = b"unsat\n"
    z3_solver["premises"] = b"unsat\n"
    vacuous = NEGATION.replace("(declare-const x Int)", "(declare-const x Int)(assert false)")
    result = execute.run_z3(_z3_check(vacuous), timeout=30)
    assert result["status"] == "rejected"
    assert "vacuous" in result["detail"]


def test_a_z3_proof_must_name_its_negated_property_once(z3_solver):
    z3_solver["out"] = b"unsat\n"
    unnamed = "(declare-const x Int)(assert (not (> (+ x 1) x)))(check-sat)"
    result = execute.run_z3(_z3_check(unnamed), timeout=30)
    assert result["status"] == "rejected"
    assert "negated_property" in result["detail"]


def test_a_rejected_z3_script_never_reaches_the_solver(z3_solver):
    result = execute.run_z3(_z3_check('(echo "leak")(check-sat)'), timeout=30)
    assert result["status"] == "rejected"
    assert "echo" in result["detail"]
    assert "script" not in z3_solver


def test_a_z3_runner_failure_is_incomplete_not_an_exception(monkeypatch):
    def missing_image():
        raise ValueError("the z3 image is missing")

    def refused_run(*args, **kwargs):
        raise ValueError("container creation failed")

    monkeypatch.setattr(execute, "z3_image", missing_image)
    assert execute.run_z3(_z3_check(NEGATION), timeout=30)["status"] == "incomplete"
    monkeypatch.setattr(execute, "z3_image", lambda: "sha256:" + "c" * 64)
    monkeypatch.setattr(proof_checker, "run_step", refused_run)
    assert execute.run_z3(_z3_check(NEGATION), timeout=30)["status"] == "incomplete"


def test_run_z3_refuses_a_check_of_another_kind():
    lean = Check.model_validate(
        {
            "id": "lean1",
            "kind": "lean",
            "obligations": ["queue.bound@1"],
            "body": {
                "source": "theorem t : True := trivial",
                "stated_property": "True",
                "theorem": "t",
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )
    with pytest.raises(ValueError):
        execute.run_z3(lean, timeout=30)


def _lean_check() -> Check:
    return Check.model_validate(
        {
            "id": "lean1",
            "kind": "lean",
            "obligations": ["queue.bound@1"],
            "body": {
                "source": "solution",
                "stated_property": "approved",
                "theorem": "Proof.first",
                "allowed_imports": ["Init"],
                "permitted_axioms": [],
                "model_of": [],
            },
            "depends": [DIGEST],
        }
    )


@pytest.mark.parametrize(
    "status, mapped",
    [("accepted", "validated"), ("rejected", "rejected"), ("incomplete", "incomplete")],
)
def test_lean_results_map_to_their_statuses(monkeypatch, status, mapped):
    calls = {}

    def fake_check(approved, solution, **policy):
        calls.update(approved=approved, solution=solution, **policy)
        return {
            "status": status,
            "detail": "d",
            "identity": {"engine": "lean-comparator", "image_id": "sha256:" + "e" * 64},
        }

    monkeypatch.setattr(proof_checker, "check_submission", fake_check)
    result = execute.run_lean(_lean_check(), timeout=60)
    assert result["status"] == mapped and result["detail"] == "d"
    assert result["image"] == "sha256:" + "e" * 64
    assert result["tool"].checker == {"engine": "lean-comparator", "image_id": "sha256:" + "e" * 64}
    assert calls["approved"] == b"approved" and calls["solution"] == b"solution"
    assert calls["theorem"] == "Proof.first" and calls["timeout_seconds"] == 60
    assert calls["allowed_imports"] == ["Init"] and calls["permitted_axioms"] == []


class FakeWorker:
    """Stands in for DockerWorker: runs the harness in-process on the argument the container would get."""

    created = []
    result = None

    def __init__(self, profile):
        self.profile = profile
        FakeWorker.created.append(self)
        self.calls = []

    def run(self, repo, rev, argv, *, timeout_seconds, **options):
        self.calls.append((repo, rev, list(argv), timeout_seconds))
        self.options = options
        if FakeWorker.result is not None:
            return FakeWorker.result
        return {
            "status": "succeeded",
            "returncode": 0,
            "stdout": trace_harness.harness_output(argv[-1]),
        }

    def cancel_all(self):
        pass


@pytest.fixture
def worker(monkeypatch):
    FakeWorker.created = []
    FakeWorker.result = None
    monkeypatch.setattr(execute, "DockerWorker", FakeWorker)
    return FakeWorker


def _trace_check() -> Check:
    body = trace_body().model_dump(mode="json")
    return Check.model_validate(
        {
            "id": "t1",
            "kind": "trace",
            "obligations": ["queue.bound@1"],
            "body": body,
            "depends": [DIGEST],
        }
    )


def test_run_trace_runs_the_harness_with_the_target_python_on_the_pinned_commit(worker, tmp_path):
    fake = worker
    result = execute.run_trace(tmp_path, REVISION, "sha256:" + "d" * 64, _trace_check(), timeout=60)
    (created,) = fake.created
    assert created.profile["image_id"] == "sha256:" + "d" * 64
    repo, rev, argv, seconds = created.calls[0]
    assert (repo, rev, seconds) == (tmp_path, REVISION, 60)
    assert argv[:3] == [execute.TARGET_PYTHON, "-P", "-c"]
    assert argv[3] == execute.HARNESS.read_text(encoding="utf-8")
    payload = json.loads(argv[4])
    assert payload["allow"] == [PACKAGE] and len(payload["steps"]) == 3
    # The fake worker has no such package on its path, so the construct mismatches and the calls never run.
    assert result["outcome"] is RunOutcome.FAILED
    assert result["unattempted"] == ["d", "e"]


def test_run_trace_maps_a_runner_failure_to_an_error_outcome_with_every_step_unattempted(
    worker, tmp_path
):
    worker.result = {"status": "incomplete", "reason": "runner is not running"}
    result = execute.run_trace(tmp_path, REVISION, "sha256:" + "d" * 64, _trace_check(), timeout=60)
    assert result["outcome"] is RunOutcome.ERROR
    assert result["observations"] == []
    assert result["unattempted"] == ["mk", "d", "e"]
    assert result["limits"][0] == "harness run did not complete: runner is not running"


def test_run_trace_uses_the_harness_document_when_it_is_well_formed(worker, tmp_path):
    worker.result = {
        "status": "succeeded",
        "returncode": 0,
        "stdout": document([OK_MK, OK_D, OK_E]),
    }
    result = execute.run_trace(tmp_path, REVISION, "sha256:" + "d" * 64, _trace_check(), timeout=60)
    assert result["outcome"] is RunOutcome.PASSED
    assert len(result["observations"]) == 3
    assert result["tool"].harness_sha256 != DIGEST and len(result["tool"].harness_sha256) == 64
    assert result["entry_point"] == f"{PACKAGE}.WaitingQueue"


def test_run_trace_refuses_an_oversized_trace_before_any_container_runs(
    worker, tmp_path, monkeypatch
):
    monkeypatch.setattr(execute, "MAX_TRACE_ARGUMENT", 10)
    result = execute.run_trace(tmp_path, REVISION, "sha256:" + "d" * 64, _trace_check(), timeout=60)
    assert result["outcome"] is RunOutcome.ERROR
    assert "argument limit" in result["limits"][0]
    assert worker.created == []


def test_run_trace_is_cancelled_by_its_operation_before_any_container_starts(worker, tmp_path):
    def cancelled():
        raise proof_checker.Cancelled()

    with proof_checker.operation_scope("op-1", cancelled):
        with pytest.raises(proof_checker.Cancelled):
            execute.run_trace(tmp_path, REVISION, "sha256:" + "d" * 64, _trace_check(), timeout=60)
    assert worker.created == []


def test_run_trace_refuses_a_non_trace_check(tmp_path):
    with pytest.raises(ValueError):
        execute.run_trace(tmp_path, REVISION, "sha256:" + "d" * 64, _lean_check(), timeout=60)


def test_prepare_image_builds_the_pinned_commit_and_returns_its_id(monkeypatch, tmp_path):
    calls = []
    monkeypatch.setattr(image, "resolve_revision", lambda repo, revision: REVISION)
    monkeypatch.setattr(
        image,
        "build",
        lambda repo, rev: calls.append((repo, rev)) or {"imageId": "sha256:" + "e" * 64},
    )
    assert execute.prepare_image(tmp_path, "main") == "sha256:" + "e" * 64
    assert calls == [(tmp_path, REVISION)]


@pytest.mark.parametrize(
    "text",
    [
        document([OK_MK, dict(OK_D, step=["d"]), OK_E]),
        document(
            [OK_MK, OK_D, OK_E], unattempted=[{"step": {"x": 1}, "reason": "x"}], outcome="stopped"
        ),
        '{"observations": 5, "unattempted": [], "outcome": "passed"}',
        '{"observations": [], "unattempted": "e", "outcome": "stopped"}',
        '{"observations": [], "unattempted": [], "outcome": ["passed"]}',
        "[" * 100000 + "]" * 100000,
    ],
)
def test_structurally_wrong_documents_are_value_errors_not_crashes(text):
    with pytest.raises(ValueError):
        execute.parse_output(text, trace_body())


@pytest.mark.parametrize(
    "script",
    [
        "(declare-const x Int)(assert (! false :named negated_property))(check-sat)",
        "(declare-const x Int)(assert (! (not true) :named negated_property))(check-sat)",
        "(declare-const x Int)(define-fun t () Bool true)"
        "(assert (! (not t) :named negated_property))(check-sat)",
        "(assert (! (not (> 1 0)) :named negated_property))(check-sat)",
    ],
)
def test_a_negated_property_that_states_nothing_about_a_declared_symbol_is_refused(script):
    with pytest.raises(ValueError):
        execute.check_script(script)


def test_a_tautology_is_rejected_as_vacuous_even_though_it_is_unsat_with_its_premises(z3_solver):
    z3_solver["out"] = b"unsat\n"
    z3_solver["alone"] = b"unsat\n"
    tautology = NEGATION.replace("(> (+ x 1) x)", "(or (> x 0) (not (> x 0)))")
    result = execute.run_z3(_z3_check(tautology), timeout=30)
    assert result["status"] == "rejected"
    assert "says nothing about the code" in result["detail"]


def test_z3_runs_the_tautology_check_only_after_the_premises_hold(z3_solver):
    z3_solver["out"] = b"unsat\n"
    z3_solver["premises"] = b"unsat\n"
    result = execute.run_z3(_z3_check(NEGATION), timeout=30)
    assert result["status"] == "rejected"
    assert len(z3_solver["scripts"]) == 2


def test_a_property_that_contradicts_its_premises_is_rejected_as_vacuous(z3_solver):
    z3_solver["out"] = b"unsat\n"
    z3_solver["premises"] = b"sat\nunsat\n"
    result = execute.run_z3(_z3_check(NEGATION), timeout=30)
    assert result["status"] == "rejected"
    assert "contradicts its premises" in result["detail"]


def test_a_trace_run_records_that_the_target_shares_the_harness_process():
    fields = execute.parse_output(document([OK_MK, OK_D, OK_E]), trace_body())
    assert execute._SAME_PROCESS in fields["limits"]


NATIVE = ["uv", "run", "pytest", "tests/unit"]


def test_run_native_runs_the_argv_in_the_image_on_the_pinned_commit(worker, tmp_path):
    worker.result = {"status": "succeeded", "returncode": 0, "stdout": "2 passed", "stderr": ""}
    result = execute.run_native(tmp_path, REVISION, "sha256:" + "d" * 64, NATIVE, timeout=300)
    (created,) = worker.created
    assert created.profile["image_id"] == "sha256:" + "d" * 64
    assert created.calls == [(tmp_path, REVISION, NATIVE, 300)]
    assert created.options == {
        "tail": True,
        # the target is importable as the trace harness makes it, and uv run never syncs or reaches the network
        "env": {"PYTHONPATH": "/work/src:/work", "UV_NO_SYNC": "1", "UV_OFFLINE": "1"},
    }
    assert result == {
        "revision": REVISION,
        "image": "sha256:" + "d" * 64,
        "outcome": NativeOutcome.PASSED,
        "returncode": 0,
        "output": "2 passed",
    }


def test_run_native_maps_a_failed_command_to_failed_and_keeps_the_end_of_its_output(
    worker, tmp_path
):
    worker.result = {
        "status": "failed",
        "returncode": 1,
        "stdout": "a" * 5000,
        "stderr": "FAILED tests/unit/test_x.py",
    }
    result = execute.run_native(tmp_path, REVISION, "sha256:" + "d" * 64, NATIVE, timeout=300)
    assert result["outcome"] is NativeOutcome.FAILED and result["returncode"] == 1
    assert len(result["output"]) <= execute.NATIVE_OUTPUT
    assert result["output"].endswith("FAILED tests/unit/test_x.py")


def test_run_native_keeps_the_end_of_each_stream_so_stderr_cannot_push_out_the_summary(
    worker, tmp_path
):
    worker.result = {
        "status": "failed",
        "returncode": 1,
        "stdout": "x" * 3000 + "2 failed",
        "stderr": "e" * 9000,
    }
    result = execute.run_native(tmp_path, REVISION, "sha256:" + "d" * 64, NATIVE, timeout=300)
    assert result["output"] == worker.result["stdout"][-1999:] + "\n" + "e" * 1999
    assert "2 failed" in result["output"]
    assert len(result["output"]) <= execute.NATIVE_OUTPUT


def test_run_native_keeps_only_the_end_of_stdout_when_stderr_is_empty(worker, tmp_path):
    worker.result = {
        "status": "succeeded",
        "returncode": 0,
        "stdout": "a" * 5000 + "END",
        "stderr": "",
    }
    result = execute.run_native(tmp_path, REVISION, "sha256:" + "d" * 64, NATIVE, timeout=300)
    assert result["output"] == "a" * (execute.NATIVE_OUTPUT - 3) + "END"


def test_run_native_redacts_a_secret_before_the_cut_even_when_its_value_is_after_it(
    worker, tmp_path
):
    worker.result = {
        "status": "failed",
        "returncode": 1,
        "stdout": "token=" + " " * 5000 + "SECRETVALUE",
        "stderr": "",
    }
    result = execute.run_native(tmp_path, REVISION, "sha256:" + "d" * 64, NATIVE, timeout=300)
    assert "SECRETVALUE" not in result["output"]
    assert "[redacted]" in result["output"]


def test_run_native_maps_a_command_that_cannot_complete_to_error_with_its_reason(worker, tmp_path):
    worker.result = {"status": "incomplete", "reason": "execution timed out"}
    result = execute.run_native(tmp_path, REVISION, "sha256:" + "d" * 64, NATIVE, timeout=300)
    assert result["outcome"] is NativeOutcome.ERROR and result["returncode"] is None
    assert result["output"] == "execution timed out"


def loop_body() -> TraceBody:
    """A construct, then 5 rounds of enqueue i then dequeue expected to return i + 1."""

    def call(sid, method, outcome, args=()):
        expect = {"observation": f"{sid}.o", "outcome": outcome}
        return {
            "op": "call",
            "id": sid,
            "receiver": "mk",
            "method": method,
            "args": list(args),
            "expect": expect,
        }

    mk = {
        "op": "construct",
        "id": "mk",
        "target": f"{PACKAGE}.WaitingQueue",
        "args": [1],
        "expect": {"observation": "mk.o", "outcome": _outcome("returns", None)},
    }
    loop = {
        "op": "loop",
        "id": "l",
        "times": 5,
        "steps": [
            call("enq", "enqueue", _outcome("returns", None), [{"$i": 0}]),
            call("deq", "dequeue", _outcome("returns", {"$i": 1})),
        ],
        "expect": {"observation": "l.o", "outcome": _outcome("returns", None)},
    }
    return TraceBody.model_validate({"entry_point": f"{PACKAGE}.WaitingQueue", "steps": [mk, loop]})


def _at(value, matched, iteration, inner):
    return {
        **observation("l", {"returned": value}, matched),
        "iteration": iteration,
        "inner": inner,
    }


def test_a_loop_observation_is_held_to_its_inner_step_counted_for_its_iteration():
    stopped = execute.parse_output(
        document([OK_MK, _at(2, False, 2, "deq")], outcome="failed"), loop_body()
    )
    (_, loop) = stopped["observations"]
    assert (loop.expected, loop.matched, loop.iteration, loop.inner) == (
        Returns(value=3),
        False,
        2,
        "deq",
    )

    ended = execute.parse_output(document([OK_MK, _at(5, True, 4, "deq")]), loop_body())
    assert ended["observations"][1].expected == Returns(value=5)


@pytest.mark.parametrize(
    "item",
    [
        _at(3, True, 2, "deq"),  # a match before the last call
        _at(5, False, 4, "deq"),  # a flag the trusted comparator does not agree with
        _at(None, True, 5, "deq"),  # no such iteration
        _at(None, True, 4, "ghost"),  # no such step in the loop
        _at(None, True, True, "enq"),
        observation("l", {"returned": 5}, True),  # no iteration or step named
    ],
)
def test_a_loop_observation_the_trusted_side_cannot_confirm_is_refused(item):
    with pytest.raises(ValueError):
        execute.parse_output(document([OK_MK, item], outcome="passed"), loop_body())
