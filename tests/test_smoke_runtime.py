import importlib.util
from pathlib import Path

import pytest

from mentat import colima
from mentat.showcases.polaris import formal
from mentat.showcases.polaris.spec import PACK

spec = importlib.util.spec_from_file_location(
    "smoke_runtime", Path(__file__).parents[1] / "scripts" / "smoke_runtime.py"
)
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)


def test_cleanup_runs_after_unexpected_result(monkeypatch):
    calls = []
    monkeypatch.setattr(smoke, "check_cleanup", lambda context, run_id: calls.append(run_id))
    with pytest.raises(RuntimeError, match="expected pass"):
        smoke.run_checked("context", "run", "pass", lambda: {"status": "incomplete"})
    assert calls == ["run"]


def test_cleanup_failure_preserves_unexpected_result(monkeypatch, capsys):
    def fail(*_):
        raise RuntimeError("cleanup could not be verified")

    monkeypatch.setattr(smoke, "check_cleanup", fail)
    with pytest.raises(RuntimeError, match="expected pass.*cleanup could not be verified"):
        smoke.run_checked("context", "run", "pass", lambda: {"status": "incomplete"})
    with pytest.raises(RuntimeError, match="cleanup could not be verified"):
        smoke.run_checked("context", "run", "pass", lambda: {"status": "pass"})
    assert capsys.readouterr().out == ""


def test_cleanup_rejects_leftover_network(monkeypatch):
    monkeypatch.setattr(
        smoke.docker_runtime,
        "_docker",
        lambda context, *args, **kwargs: (0, b"orphan\n" if args[0] == "network" else b""),
    )
    with pytest.raises(RuntimeError, match="cleanup could not be verified"):
        smoke.check_cleanup("context", "run")


def test_missing_prerequisite_fails(monkeypatch, tmp_path, capsys):
    monkeypatch.setattr(smoke.sys, "argv", ["smoke_runtime.py", "--repo", str(tmp_path)])
    monkeypatch.setattr(smoke.shutil, "which", lambda _: None)
    assert smoke.main() == 1
    assert "missing required tool: git" in capsys.readouterr().err


def test_lean_check_runs_one_step_in_the_lean_image(monkeypatch):
    calls = []

    def step(image_id, argv, inputs, outputs, deadline):
        calls.append((image_id, argv, sorted(inputs)))
        output = b"'restore_lookup' does not depend on any axioms\n"
        return 0, {"code": b"0\n", "out": b"Lean (version 4.35.0, test)\n", "err": output}

    monkeypatch.setattr(formal.proof_checker, "lean_image", lambda: "sha256:image")
    monkeypatch.setattr(formal.proof_checker, "run_step", step)
    result = formal.run_lean(PACK / "lean")[0]
    assert result["status"] == "pass"
    assert result["image_id"] == "sha256:image"
    assert calls == [
        (
            "sha256:image",
            ["sh", "-c", "lean --version && lake build && lake env lean Check.lean"],
            sorted(formal._LEAN_FILES),
        )
    ]


def test_lean_check_reports_missing_lean_image_as_incomplete(monkeypatch):
    def missing():
        raise colima.RunnerError(
            "Build the Lean image: mentat proof build-image", "build_lean_image"
        )

    monkeypatch.setattr(formal.proof_checker, "lean_image", missing)
    result = formal.run_lean(PACK / "lean")[0]
    assert result["status"] == "incomplete"
    assert "mentat proof build-image" in result["detail"]


def test_lean_check_rejects_wrong_toolchain_before_the_image(monkeypatch, tmp_path):
    (tmp_path / "lean-toolchain").write_text("leanprover/lean4:v4.31.0\n")
    monkeypatch.setattr(formal.proof_checker, "lean_image", lambda: pytest.fail("image used"))
    result = formal.run_lean(tmp_path)[0]
    assert result["status"] == "incomplete"
    assert "4.35.0" in result["detail"]


def test_cleanup_checks_network_after_container_query_error(monkeypatch):
    calls = []

    def docker(context, *args, **kwargs):
        calls.append(args[0])
        if args[0] == "ps":
            raise RuntimeError("unavailable")
        return 0, b""

    monkeypatch.setattr(smoke.docker_runtime, "_docker", docker)
    with pytest.raises(RuntimeError, match="cleanup could not be verified"):
        smoke.check_cleanup("context", "run")
    assert calls == ["ps", "network"]
