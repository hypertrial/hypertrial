"""Execute approved project proof inputs in fresh, bounded processes."""

import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import PurePosixPath

from . import image_templates, process

_TIMEOUT = 15
_OUTPUT_LIMIT = 16_384
_LEAN_LIBDIR = PurePosixPath("/opt/lean/lib/lean")  # the image's Lean standard library
_OLEAN_LIMIT = 128 * 1024**2  # the same cap the proof checker gives a compiled module
# Match Lean 4.35's isIdFirst/isIdRest (Init.Meta) before interpolating a name; checked against the 4.35 image.
_LEAN_FIRST = (
    r"A-Za-z_\u00c0-\u00d6\u00d8-\u00f6\u00f8-\u017f"
    r"\u0391-\u039f\u03a1-\u03a2\u03a4-\u03a9\u03b1-\u03ba\u03bc-\u03fb"
    r"\u1f00-\u1ffe\u2100-\u214f\U0001d49c-\U0001d59f"
)
_LEAN_PART = rf"[{_LEAN_FIRST}][{_LEAN_FIRST}0-9'!?\u2080-\u2089\u2090-\u209c\u1d62-\u1d6a\u2c7c]*"
LEAN_NAME_PATTERN = re.compile(rf"{_LEAN_PART}(?:\.{_LEAN_PART})*")
_COMMAND = re.compile(r'\(\s*(?:;[^\n]*\n\s*)*([a-zA-Z][a-zA-Z0-9_-]*)(?=[ \t\r\n();"|])')


def _env(home: str) -> dict[str, str]:
    return {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": home,
        "LANG": "C.UTF-8",
    }


def _run(args, *, input=None, cwd=None, timeout=_TIMEOUT, env=None):
    # A fresh 0700 directory is HOME and cwd unless the caller supplies its own.
    with tempfile.TemporaryDirectory(
        prefix="mentat-formal-", ignore_cleanup_errors=True
    ) as private:
        with tempfile.TemporaryFile() as stdin:
            if input is not None:
                stdin.write(input.encode())
                stdin.seek(0)
            code, out, err = process.run_to_files(
                args,
                cwd=cwd or private,
                env=env or _env(private),
                timeout=timeout,
                stdin=stdin if input is not None else None,
                file_size_limit=1_000_000,
            )
    return subprocess.CompletedProcess(
        args,
        code,
        out[:_OUTPUT_LIMIT].decode("utf-8", "replace"),
        err[:_OUTPUT_LIMIT].decode("utf-8", "replace"),
    )


def tool_info(project) -> dict:
    """Find selected tools without evaluating any project-controlled input."""
    result = {}
    engines = {check.engine for check in project.contract.formal}
    if "lean-comparator" in engines:
        from .proof_checker import checker_identity

        try:
            result["lean-comparator"] = checker_identity()
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            result["lean-comparator"] = {"error": str(exc)}
    if "z3" in engines:
        try:
            import z3

            result["z3"] = {"version": z3.get_version_string(), "executable": sys.executable}
        except ImportError:
            result["z3"] = {"error": "Install the project's z3-solver dependency."}
    if "lean" in engines:
        from .proof_checker import lean_image

        try:
            result["lean"] = {"version": image_templates.LEAN_VERSION, "image_id": lean_image()}
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            result["lean"] = {"error": str(exc)}
    errors = [info["error"] for info in result.values() if "error" in info]
    if errors:
        raise ValueError(" ".join(errors))
    return result


_Z3_WORKER = r"""
import json, sys
import z3
try:
    data = json.load(sys.stdin)
    base = z3.Solver()
    base.set(timeout=5000)
    base.from_string(data["source"])
    first = base.check()
    output = {"base": str(first), "version": z3.get_version_string()}
    if data["expected"] == "unsat" and first == z3.sat:
        target = z3.Solver()
        target.set(timeout=5000)
        target.from_string(data["source"] + "\n" + data["counterexample"])
        output["result"] = str(target.check())
    else:
        output["result"] = str(first)
    print(json.dumps(output))
except Exception as exc:
    print(json.dumps({"error": str(exc)[:4000]}))
"""


def _smt_commands(source: str) -> list[str]:
    # Ignore comments and quoted symbols/strings when locating top-level commands.
    commands = []
    depth = 0
    i = 0
    while i < len(source):
        char = source[i]
        if char == ";":
            end = source.find("\n", i)
            i = len(source) if end < 0 else end + 1
            continue
        if char in ('"', "|"):
            quote = char
            i += 1
            while i < len(source):
                if source[i] == quote:
                    if quote == '"' and i + 1 < len(source) and source[i + 1] == '"':
                        i += 2
                        continue
                    i += 1
                    break
                if source[i] == "\\" and quote == "|":
                    i += 1
                i += 1
            else:
                raise ValueError("unterminated SMT quoted value")
            continue
        if char == "(":
            if depth == 0:
                match = _COMMAND.match(source, i)
                if not match:
                    raise ValueError("invalid SMT command")
                commands.append(match.group(1))
            depth += 1
        elif char == ")":
            depth -= 1
            if depth < 0:
                raise ValueError("unbalanced SMT input")
        elif depth == 0 and not char.isspace():
            raise ValueError("invalid top-level SMT input")
        i += 1
    if depth:
        raise ValueError("unbalanced SMT input")
    return commands


def _run_z3(check, files, tools):
    tool = tools.get("z3", {})
    result = {
        "id": check.id,
        "claim": check.claim,
        "kind": "z3",
        "status": "incomplete",
        "detail": "Z3 did not run",
        "version": tool.get("version"),
        "evidence": {},
    }
    if "error" in tool or not tool.get("version"):
        result["detail"] = tool.get("error", "Z3 tool information is missing")
        return result
    try:
        source = files[check.source]
        counterexample = files[check.counterexample] if check.expected == "unsat" else b""
        result["evidence"] = {
            "source": check.source,
            "source_sha256": hashlib.sha256(source).hexdigest(),
            "expected": check.expected,
        }
        if check.expected == "unsat":
            result["evidence"].update(
                counterexample=check.counterexample,
                counterexample_sha256=hashlib.sha256(counterexample).hexdigest(),
            )
        source_text, counter_text = source.decode("utf-8"), counterexample.decode("utf-8")
        allowed = {
            "set-logic",
            "declare-const",
            "declare-datatype",
            "declare-datatypes",
            "declare-fun",
            "declare-sort",
            "define-fun",
            "define-fun-rec",
            "define-funs-rec",
            "define-sort",
            "assert",
        }
        commands = set(_smt_commands(source_text))
        if not commands or commands - allowed:
            raise ValueError("base model must contain supported SMT commands")
        if check.expected == "unsat" and (
            not _smt_commands(counter_text) or set(_smt_commands(counter_text)) != {"assert"}
        ):
            raise ValueError("counterexample must contain only assertions")
        payload = json.dumps(
            {"source": source_text, "counterexample": counter_text, "expected": check.expected}
        )
        p = _run([tool.get("executable", sys.executable), "-I", "-c", _Z3_WORKER], input=payload)
        if p.returncode:
            result["detail"] = f"Z3 worker failed: {p.stderr[-2000:]}"
            return result
        output = json.loads(p.stdout)
        result["evidence"].update(output)
        if "error" in output:
            result["detail"] = f"Z3 could not parse or check the model: {output['error']}"
        elif output.get("version") != tool["version"]:
            result["detail"] = "Z3 worker version differs from detected version"
        elif output["base"] == "unknown" or output["result"] == "unknown":
            result["detail"] = "Z3 returned unknown"
        elif check.expected == "unsat" and output["base"] != "sat":
            result["detail"] = "The base model must be satisfiable before checking a counterexample"
        elif output["result"] == check.expected:
            result.update(status="pass", detail=f"Z3 returned {check.expected}")
        else:
            result.update(
                status="violation",
                detail=f"Z3 returned {output['result']}, expected {check.expected}",
            )
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as exc:
        result["detail"] = f"Z3 check incomplete: {exc}"
    return result


def _output(files) -> str:
    return (files["out"] + files["err"]).decode("utf-8", "replace")


def _run_lean(check, files, tools):
    from . import proof_checker

    tool = tools.get("lean", {})
    result = {
        "id": check.id,
        "claim": check.claim,
        "kind": "lean",
        "status": "incomplete",
        "detail": "Lean did not run",
        "version": tool.get("version"),
        "evidence": {},
    }
    if "error" in tool or tool.get("version") != image_templates.LEAN_VERSION or not tool.get("image_id"):
        result["detail"] = tool.get("error", "Lean image information is missing")
        return result
    if not LEAN_NAME_PATTERN.fullmatch(check.theorem):
        result["detail"] = "The theorem must be a plain qualified Lean identifier"
        return result

    def step(argv, inputs, outputs=None):
        # Each step is a fresh container that sees only its inputs and returns only its outputs.
        return proof_checker.run_step(tool["image_id"], argv, inputs, outputs or {}, time.monotonic() + _TIMEOUT)

    lean = ["env", "LEAN_PATH=/work", "lean"]
    try:
        source = files[check.source]
        result["evidence"] = {
            "source": check.source,
            "source_sha256": hashlib.sha256(source).hexdigest(),
            "theorem": check.theorem,
            "image_id": tool["image_id"],
        }
        deps_code, deps = step([*lean, "--deps", "Model.lean"], {"Model.lean": source})
        dependencies = deps["out"].decode("utf-8", "replace").splitlines()

        def standard(dep):
            try:
                relative = PurePosixPath(dep).relative_to(_LEAN_LIBDIR)
            except ValueError:
                return False
            return relative.suffix == ".olean" and relative.parts[0].split(".")[0] in {
                "Init",
                "Lean",
                "Std",
            }

        if deps_code or not all(standard(dep) for dep in dependencies):
            result["detail"] = "Lean source must import only Lean standard library modules"
            result["evidence"]["dependency_output"] = _output(deps)[-_OUTPUT_LIMIT:]
            return result
        result["evidence"]["dependencies"] = [
            str(PurePosixPath(dep).relative_to(_LEAN_LIBDIR)) for dep in dependencies
        ]
        # The olean is declared even when compilation fails, so the diagnostics come back; the exit status decides.
        compile_code, compiled = step(
            ["sh", "-c", "env LEAN_PATH=/work lean -o Model.olean Model.lean; status=$?; touch Model.olean; exit $status"],
            {"Model.lean": source},
            {"Model.olean": _OLEAN_LIMIT},
        )
        result["evidence"]["compile_output"] = _output(compiled)[-_OUTPUT_LIMIT:]
        if compile_code:
            result["detail"] = "Lean source did not compile"
            return result
        olean = compiled["Model.olean"]
        # The compiler can be told to skip kernel checks, so re-check every declaration in the compiled module.
        kernel_code, kernel = step(["env", "LEAN_PATH=/work", "leanchecker", "Model"], {"Model.olean": olean})
        result["evidence"]["kernel_output"] = _output(kernel)[-_OUTPUT_LIMIT:]
        if kernel_code:
            result["detail"] = "Lean kernel re-check failed"
            return result
        # Parse trusted audit code before loading any model-defined syntax or extensions.
        audit = f"""import Lean.CoreM
import Lean.Util.CollectAxioms
open Lean

def main : IO Unit := do
  let env ← importModules #[{{module := `Model}}] {{}} (loadExts := false) (level := .private)
  let decl := `{check.theorem}
  let some idx := env.getModuleIdx? `Model | throw <| IO.userError "Missing Model"
  unless env.getModuleIdxFor? decl == some idx do
    throw <| IO.userError "Expected a theorem declared in Model"
  match env.checked.get.find? decl with
  | some (.thmInfo _) => pure ()
  | _ => throw <| IO.userError "Expected a checked theorem"
  let axioms ← (collectAxioms decl : CoreM (Array Name)).toIO'
    {{fileName := "Audit.lean", fileMap := default}} {{env := env}}
  if axioms.isEmpty then
    IO.println s!"'{{decl}}' does not depend on any axioms"
  else
    IO.println s!"'{{decl}}' depends on axioms: [{{String.intercalate ", " (axioms.toList.map toString)}}]"
"""
        audit_code, audited = step(
            [*lean, "--run", "Audit.lean"], {"Audit.lean": audit.encode(), "Model.olean": olean}
        )
        output = _output(audited)
        result["evidence"]["audit_output"] = output[-_OUTPUT_LIMIT:]
        if audit_code:
            result["detail"] = "Lean theorem audit failed"
            return result
        prefix = f"'{check.theorem}' "
        lines = [line.strip() for line in output.splitlines() if line.strip()]
        allowed = {"propext", "Classical.choice", "Quot.sound"}
        if len(lines) != 1:
            result["detail"] = "Lean did not produce an unambiguous theorem axiom audit"
            return result
        line = lines[0]
        if line == prefix + "does not depend on any axioms":
            axioms = []
        else:
            match = re.fullmatch(re.escape(prefix) + r"depends on axioms: \[([^\]]*)\]", line)
            if not match:
                result["detail"] = "Lean produced an unrecognized theorem axiom audit"
                return result
            axioms = [name.strip() for name in match.group(1).split(",")]
            if not all(axioms):
                result["detail"] = "Lean produced an unrecognized theorem axiom audit"
                return result
        result["evidence"]["axioms"] = axioms
        if set(axioms) - allowed:
            result["detail"] = "The theorem uses disallowed axioms"
            return result
        result.update(status="pass", detail="Lean checked the theorem and its axioms")
    except (KeyError, OSError, ValueError) as exc:
        result["detail"] = f"Lean check incomplete: {exc}"
    return result


def run_formal(project, tools: dict) -> list[dict]:
    """Run each declared check using only the previously approved in-memory files."""
    results = []
    for check in project.contract.formal:
        if check.engine == "z3":
            results.append(_run_z3(check, project.files, tools))
        elif check.engine == "lean":
            results.append(_run_lean(check, project.files, tools))
        else:
            results.append(
                {
                    "id": check.id,
                    "claim": check.claim,
                    "kind": check.engine,
                    "status": "incomplete",
                    "detail": tools.get("lean-comparator", {}).get(
                        "error", "A checked proof campaign is required"
                    ),
                    "evidence": {},
                }
            )
    return results
