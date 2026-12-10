"""Bounded model checks and an independently kernel-checked Lean theorem."""

from pathlib import Path
from time import monotonic

from mentat import proof_checker
from mentat.image_templates import LEAN_VERSION

from .spec import Spec

Z3_DOMAIN = ("finance", "us", "finance.us")
_LEAN_FILES = ("Check.lean", "Main.lean", "lakefile.toml", "lean-toolchain")


def run_z3(spec: Spec) -> list[dict]:
    try:
        import z3
    except ImportError:
        return [
            {
                "id": "namespace.identity",
                "kind": "z3",
                "status": "incomplete",
                "detail": "z3-solver is unavailable",
            }
        ]

    # All paths have one or two components chosen from this finite domain.
    a, b, c, d = z3.Strings("a b c d")
    n, m = z3.Ints("n m")
    constraints = [z3.Or(n == 1, n == 2), z3.Or(m == 1, m == 2)]
    constraints += [z3.Or(*[v == item for item in Z3_DOMAIN]) for v in (a, b, c, d)]
    different = z3.Or(n != m, a != c, z3.And(n == 2, m == 2, b != d))
    left = z3.If(n == 1, a, z3.Concat(a, ".", b))
    right = z3.If(m == 1, c, z3.Concat(c, ".", d))
    solver = z3.Solver()
    solver.set(timeout=5000)
    solver.add(*constraints, different, left == right)
    legacy_query = solver.sexpr()
    collision = solver.check()
    witness = None
    if collision == z3.sat:
        model = solver.model()

        def path(length, first, second):
            return [model.eval(first).as_string()] + (
                [model.eval(second).as_string()] if model.eval(length).as_long() == 2 else []
            )

        witness = [path(n, a, b), path(m, c, d)]
    legacy = {
        "id": "namespace.identity",
        "check": "legacy-collision",
        "kind": "z3",
        "status": "pass"
        if collision == z3.sat
        else "incomplete"
        if collision == z3.unknown
        else "violation",
        "detail": "A dot-joined key collides for distinct paths"
        if witness
        else f"collision search: {collision}",
        "result": str(collision),
        "witness": witness,
        "query": legacy_query,
        "solver_version": z3.get_full_version(),
        "assumptions": ["one or two components", "finite component domain"],
    }

    solver = z3.Solver()
    solver.set(timeout=5000)
    solver.add(*constraints, n == m, a == c, z3.Or(n == 1, b == d))
    nonvacuous = solver.check()
    solver.add(different)
    list_query = z3.Solver()
    list_query.add(*solver.assertions())
    collision = solver.check()
    status = (
        "pass"
        if nonvacuous == z3.sat and collision == z3.unsat
        else "incomplete"
        if z3.unknown in (nonvacuous, collision)
        else "violation"
    )
    encoded = {
        "id": "namespace.identity",
        "check": "list-identity",
        "kind": "z3",
        "status": status,
        "detail": "List encoding is injective within the bounded domain"
        if status == "pass"
        else "List encoding check did not establish injectivity and nonvacuity",
        "result": str(collision),
        "nonvacuity": str(nonvacuous),
        "query": list_query.sexpr(),
        "solver_version": z3.get_full_version(),
        "assumptions": ["one or two components", "finite component domain"],
    }
    return [legacy, encoded]


def run_lean(lean_dir: Path) -> list[dict]:
    result = {
        "id": "namespace.properties",
        "check": "restore-lookup",
        "kind": "lean",
        "status": "incomplete",
        "detail": "Lean check did not run",
        "assumptions": ["distinct paths", "complete snapshot", "successful restore"],
    }
    try:
        toolchain = (lean_dir / "lean-toolchain").read_text().strip()
        if toolchain != f"leanprover/lean4:v{LEAN_VERSION}":
            result["detail"] = f"Lean toolchain is not pinned to {LEAN_VERSION}"
            return [result]
        image_id = proof_checker.lean_image()
        result["image_id"] = image_id
        # One fresh container: Lake selects the image's Lean, builds the pack, then checks the theorem.
        code, files = proof_checker.run_step(
            image_id,
            ["sh", "-c", "lean --version && lake build && lake env lean Check.lean"],
            {name: (lean_dir / name).read_bytes() for name in _LEAN_FILES},
            {},
            monotonic() + 120,
        )
        out = files["out"].decode("utf-8", "replace")
        if not out.startswith(f"Lean (version {LEAN_VERSION},"):
            result["detail"] = f"Lean {LEAN_VERSION} is not available in the Lean image"
            return [result]
        output = out + files["err"].decode("utf-8", "replace")
        result["result"] = {"exit_code": code, "output": output[-8000:]}
        result["lean_version"] = out.splitlines()[0]
        axiom_line = next(
            (line.strip() for line in output.splitlines() if line.startswith("'restore_lookup' ")),
            "",
        )
        allowed_audits = {
            "'restore_lookup' does not depend on any axioms",
            "'restore_lookup' depends on axioms: [propext, Quot.sound]",
        }
        result["axiom_audit"] = axiom_line
        if code == 0 and axiom_line in allowed_audits:
            result.update(
                status="pass",
                detail="Lean checked restore_lookup; only audited standard axioms are used",
            )
        else:
            result["detail"] = (
                "Lean project did not build, Lean failed, or the axiom audit was missing"
            )
    except (OSError, ValueError) as exc:
        # colima.RunnerError is a ValueError; its message names the operator's next action.
        result["detail"] = f"Lean unavailable: {exc}"
    return [result]


def run_formal(spec: Spec, lean_dir: Path) -> list[dict]:
    return run_z3(spec) + run_lean(lean_dir)
