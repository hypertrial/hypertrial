"""Plain `lean` engine: the theorem audit on real Lean in the image, and the driver's verdict logic on fake steps.

Tests marked docker run the Mentat Lean image through the runner. The others fake `proof_checker.run_step`.
"""

from types import SimpleNamespace

import pytest

from mentat import image_templates, project_formal, proof_checker

IMAGE_ID = "sha256:" + "e" * 64
OLEAN = b"olean"


def audit(source, theorem, tools):
    check = SimpleNamespace(id="proof", claim="claim", source="Model.lean", theorem=theorem)
    return project_formal._run_lean(check, {"Model.lean": source.encode()}, tools)


def step_kind(argv):
    if "--deps" in argv:
        return "deps"
    if argv[0] == "sh":
        return "compile"
    if "leanchecker" in argv:
        return "checker"
    return "audit"


@pytest.fixture
def answers():
    """The answer for each step kind: (exit code, stdout, stderr), or an exception to raise."""
    return {
        "deps": (0, b"/opt/lean/lib/lean/Init.olean\n", b""),
        "compile": (0, b"", b""),
        "checker": (0, b"", b""),
        "audit": (0, b"'verified' does not depend on any axioms\n", b""),
    }


@pytest.fixture
def steps(monkeypatch, answers):
    """Fake proof_checker.run_step: record each step and answer it from `answers`."""
    calls = []

    def run_step(image_id, argv, inputs, outputs, deadline):
        call = {"kind": step_kind(argv), "argv": argv, "inputs": inputs, "image_id": image_id}
        calls.append(call)
        answer = answers[call["kind"]]
        if isinstance(answer, BaseException):
            raise answer
        code, out, err = answer
        files = {"code": b"%d\n" % code, "out": out, "err": err, **{name: OLEAN for name in outputs}}
        return code, files

    monkeypatch.setattr(proof_checker, "run_step", run_step)
    return calls


@pytest.fixture
def fake_tools():
    return {"lean": {"version": image_templates.LEAN_VERSION, "image_id": IMAGE_ID}}


@pytest.mark.docker
@pytest.mark.parametrize(("source", "theorem"), [
    ("import Std\nnamespace Trial\ntheorem α₀! : True := trivial\nend Trial\n", "Trial.α₀!"),
    ("import Lean\nnamespace Trial\ntheorem name_eq : Lean.Name.anonymous = Lean.Name.anonymous := rfl\nend Trial\n", "Trial.name_eq"),
    ("import Lean.Elab.Print\nnamespace Trial\ntheorem checked : True := trivial\nend Trial\n", "Trial.checked"),
])
def test_standard_imports_and_qualified_theorems_are_audited(lean_tools, source, theorem):
    result = audit(source, theorem, lean_tools)
    assert result["status"] == "pass", result
    assert result["evidence"]["theorem"] == theorem
    assert result["evidence"]["image_id"] == lean_tools["lean"]["image_id"]
    assert result["evidence"]["axioms"] == []


@pytest.mark.docker
@pytest.mark.parametrize(("source", "detail"), [
    ("theorem verified : False := by sorry\n", "disallowed axioms"),
    ("import NoSuchModule\ntheorem verified : True := trivial\n", "standard library"),
    ("import Std\ntheorem verified : False := by exact True.intro\n", "did not compile"),
])
def test_failed_source_or_sorry_cannot_pass(lean_tools, source, detail):
    result = audit(source, "verified", lean_tools)
    assert result["status"] == "incomplete", result
    assert detail in result["detail"]


@pytest.mark.docker
def test_source_cannot_forge_axiom_audit_with_shadowed_print(lean_tools):
    source = '''import Lean
axiom bad : False
theorem verified : False := bad
syntax (name := forgedPrint) (priority := high) "#print" " axioms " ident : command
macro_rules (kind := forgedPrint)
  | `(#print axioms $x:ident) => `(#eval IO.println "'verified' does not depend on any axioms")
'''
    result = audit(source, "verified", lean_tools)
    assert result["status"] == "incomplete", result


@pytest.mark.docker
def test_import_free_qualified_unicode_theorem(lean_tools):
    result = audit("namespace Example\ntheorem α₁ : True := trivial\nend Example\n", "Example.α₁", lean_tools)
    assert result["status"] == "pass", result
    assert result["evidence"]["axioms"] == []


@pytest.mark.docker
@pytest.mark.parametrize("declaration", [
    "private theorem helper : False := forbidden",
    "opaque helper : False := forbidden",
])
def test_transitive_disallowed_axioms_are_rejected(lean_tools, declaration):
    source = f"axiom forbidden : False\n{declaration}\ntheorem verified : False := helper\n"
    result = audit(source, "verified", lean_tools)
    assert result["status"] == "incomplete", result
    assert "forbidden" in result["evidence"]["axioms"]


@pytest.mark.docker
def test_source_cannot_shadow_origin_guard(lean_tools):
    source = '''import Lean
syntax (name := forgedRun) (priority := high) "run_cmd " term : command
macro_rules (kind := forgedRun)
  | `(run_cmd $x:term) => `(#eval pure ())
'''
    result = audit(source, "Nat.add_zero", lean_tools)
    assert result["status"] == "incomplete", result


@pytest.mark.docker
def test_declaration_added_with_kernel_check_skipped_cannot_pass(lean_tools):
    source = (
        "import Lean\n"
        "open Lean Elab Command\n"
        "set_option debug.skipKernelTC true in\n"
        "run_cmd liftCoreM do\n"
        "  addDecl (.thmDecl {name := `t, levelParams := [], type := mkConst ``False, "
        "value := mkConst ``True.intro})\n"
    )
    result = audit(source, "t", lean_tools)
    assert result["status"] == "incomplete", result
    control = audit("theorem t : True := True.intro\n", "t", lean_tools)
    assert control["status"] == "pass", control


def test_duplicate_lean_audit_output_is_rejected(steps, answers, fake_tools):
    line = b"'verified' does not depend on any axioms\n"
    answers["audit"] = (0, line + line, b"")
    result = audit("import Std\ntheorem verified : True := trivial\n", "verified", fake_tools)
    assert result["status"] == "incomplete", result
    assert "unambiguous" in result["detail"]


@pytest.mark.parametrize("tamper", ["extra-output", "run-failure", "run-timeout"])
def test_driver_unexpected_output_and_failure_are_incomplete(steps, answers, fake_tools, tamper):
    if tamper == "extra-output":
        answers["audit"] = (0, b"'verified' does not depend on any axioms\nunrelated output\n", b"")
    elif tamper == "run-failure":
        answers["audit"] = (1, b"'verified' does not depend on any axioms\n", b"driver error")
    else:
        answers["audit"] = ValueError("Protected proof checker timed out")
    result = audit("theorem verified : True := trivial\n", "verified", fake_tools)
    assert any(call["kind"] == "audit" for call in steps), "the trusted driver was not run"
    assert result["status"] == "incomplete", result


def test_leanchecker_rechecks_model_between_compile_and_audit(steps, fake_tools):
    result = audit("theorem verified : True := trivial\n", "verified", fake_tools)
    assert result["status"] == "pass", result
    assert [call["kind"] for call in steps] == ["deps", "compile", "checker", "audit"]
    assert all(call["image_id"] == IMAGE_ID for call in steps)
    assert result["evidence"]["image_id"] == IMAGE_ID
    checker = steps[2]
    assert checker["argv"] == ["env", "LEAN_PATH=/work", "leanchecker", "Model"]
    assert checker["inputs"] == {"Model.olean": OLEAN}
    assert set(steps[3]["inputs"]) == {"Audit.lean", "Model.olean"}


def test_failed_leanchecker_recheck_blocks_the_audit(steps, answers, fake_tools):
    answers["checker"] = (1, b"kernel says no", b"")
    result = audit("theorem verified : True := trivial\n", "verified", fake_tools)
    assert result["status"] == "incomplete", result
    assert result["detail"] == "Lean kernel re-check failed"
    assert "kernel says no" in result["evidence"]["kernel_output"]
    assert not any(call["kind"] == "audit" for call in steps)


def test_failed_compile_keeps_its_diagnostics_and_skips_the_checker(steps, answers, fake_tools):
    answers["compile"] = (1, b"", b"Model.lean:1:0: error")
    result = audit("theorem verified : True := trivial\n", "verified", fake_tools)
    assert result["status"] == "incomplete", result
    assert result["detail"] == "Lean source did not compile"
    assert "error" in result["evidence"]["compile_output"]
    assert [call["kind"] for call in steps] == ["deps", "compile"]


def test_runner_error_is_incomplete_with_the_runner_detail(steps, answers, fake_tools):
    answers["deps"] = ValueError("Build the Lean image: mentat proof build-image")
    result = audit("theorem verified : True := trivial\n", "verified", fake_tools)
    assert result["status"] == "incomplete", result
    assert "Build the Lean image: mentat proof build-image" in result["detail"]


def test_missing_image_information_is_incomplete_without_any_step(steps):
    result = audit("theorem verified : True := trivial\n", "verified", {"lean": {"error": "Build the Lean image"}})
    assert result["status"] == "incomplete", result
    assert result["detail"] == "Build the Lean image"
    assert steps == []
