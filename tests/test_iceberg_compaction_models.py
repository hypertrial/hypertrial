import time
from pathlib import Path

import pytest

from mentat import proof_checker

CONTRACT = Path(__file__).resolve().parents[1] / "examples/iceberg-go/contract"


def test_z3_preservation_and_missing_whole_file_assumption():
    z3 = pytest.importorskip("z3")
    model = (CONTRACT / "ideal.smt2").read_text()
    counterexample = (CONTRACT / "ideal-counterexample.smt2").read_text()
    assumption = "(assert (= selected source))"
    assert model.count(assumption) == 1

    def solve(source):
        solver = z3.Solver()
        solver.add(z3.parse_smt2_string(source))
        return str(solver.check())

    assert solve(model + "\n(assert (> source 0))") == "sat"
    assert solve(model + "\n" + counterexample) == "unsat"
    assert solve(model.replace(assumption, "") + "\n" + counterexample) == "sat"


@pytest.mark.docker
def test_lean_model_compiles_without_sorry(lean_tools):
    model = (CONTRACT / "Model.lean").read_bytes()
    audit = model + b"\n#print axioms IcebergCompaction.rows_preserved\n"
    code, files = proof_checker.run_step(
        lean_tools["lean"]["image_id"], ["lean", "Audit.lean"], {"Audit.lean": audit}, {},
        time.monotonic() + 60,
    )
    output = (files["out"] + files["err"]).decode()
    assert code == 0, output
    assert "sorryAx" not in output
    assert "rows_preserved" in files["out"].decode()
