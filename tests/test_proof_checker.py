"""Unit tests of the Lean proof checker with Docker doubled: argv, container inputs, the returned tar, cleanup and identity.

APPROVED, VALID and POLICY are shared with tests/test_proof_docker.py, which runs the real Lean image.
"""

import hashlib
import io
import json
import tarfile
import time
from pathlib import Path

import pytest

from mentat import colima, proof_checker
from mentat.image_templates import LEAN, LEAN_TAG

APPROVED = b"""import Init
namespace Proof
def relay (n : Nat) : Nat := n
theorem first (n : Nat) : relay n = relay n := by sorry
theorem second (n : Nat) : n = n := by sorry
end Proof
"""
VALID = APPROVED.replace(
    b"theorem first (n : Nat) : relay n = relay n := by sorry",
    b"theorem first (n : Nat) : relay n = relay n := by rfl",
)
POLICY = {"theorem": "Proof.first", "allowed_imports": ["Init"], "permitted_axioms": []}

IMAGE_ID = "sha256:" + "a" * 64
ACCEPTED = b'{"status":"accepted","detail":"ok"}'
REJECTED = b'{"status":"rejected","detail":"no"}'
DEFAULT_ANSWERS = {
    "parse": (0, ACCEPTED, {}),
    "compile": (0, b"", {}),
    "export": (0, b"", {}),
    "kernel": (0, b"", {}),
    "audit": (0, ACCEPTED, {}),
    "comparator": (0, b"", {}),
}
# The step kinds in the order a submission check runs them.
SUBMISSION_KINDS = [
    "parse",
    "parse",
    "compile",
    "export",
    "kernel",
    "compile",
    "export",
    "kernel",
    "audit",
    "comparator",
]


def _kind(argv):
    if argv[:3] == ["lean", "--run", "Parser.lean"]:
        return "parse"
    if argv[:3] == ["lean", "--run", "Audit.lean"]:
        return "audit"
    if argv[0] == "lean":
        return "compile"
    if argv[0] == "sh":
        return "export"
    if argv[0] == "leanchecker":
        return "kernel"
    return "comparator"


def _archive(*members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for info, data in members:
            tar.addfile(info, io.BytesIO(data) if data is not None else None)
    return buffer.getvalue()


def _file(name, data=b""):
    info = tarfile.TarInfo(name)
    info.size = len(data)
    return info, data


def _link(name, kind):
    info = tarfile.TarInfo(name)
    info.type = kind
    info.linkname = "/etc/passwd"
    return info, None


class Engine:
    """Stands in for the Docker helper. Each run answers its step from `answers` and records what it was given."""

    def __init__(self):
        self.image_id = IMAGE_ID
        self.label = hashlib.sha256(LEAN.encode()).hexdigest()
        self.tag_missing = False
        self.calls = []
        self.runs = []
        self.answers = {}
        self.on_run = None
        self.sleep = False
        self.stubborn = False

    def docker(self, context, *args, timeout=30, input_file=None, output_limit=0):
        self.calls.append(args)
        if args[0] == "run":
            return self._run(args, timeout, input_file)
        if args[:2] == ("image", "inspect"):
            labels = (
                {}
                if self.label is None
                else {"org.hypertrial.mentat.dockerfile_sha256": self.label}
            )
            return 0, json.dumps(labels).encode(), b""
        if args[0] == "rm":
            return 0, b"", b""
        if args[0] == "ps":
            names = [self.runs[-1]["name"]] if self.stubborn and self.runs else []
            return 0, "".join(f"{name}\n" for name in names).encode(), b""
        raise AssertionError(f"unexpected docker call {args}")

    def _run(self, args, timeout, input_file):
        name = args[args.index("--name") + 1]
        argv = list(args[args.index("mentat-step") + 1 :])
        outputs = args[args.index("-c") + 1][len(proof_checker._STEP) :].split()
        input_file.seek(0)
        with tarfile.open(fileobj=input_file) as tar:
            inputs = {member.name: tar.extractfile(member).read() for member in tar}
        kind = _kind(argv)
        self.runs.append(
            {"kind": kind, "args": args, "inputs": inputs, "outputs": outputs, "name": name}
        )
        if self.sleep:
            time.sleep(timeout)
            raise ValueError("Docker command failed: execution timed out")
        if self.on_run:
            self.on_run()
        answer = self.answers.get(kind, DEFAULT_ANSWERS[kind])
        if callable(answer):
            answer = answer(outputs)
        if isinstance(answer, bytes):
            return 0, answer, b""
        code, out, extra = answer
        files = {
            "code": f"{code}\n".encode(),
            "out": out,
            "err": b"",
            **{output: b"data" for output in outputs},
            **extra,
        }
        return 0, _archive(*(_file(name, data) for name, data in files.items())), b""


@pytest.fixture
def engine(monkeypatch):
    double = Engine()
    monkeypatch.setattr(proof_checker, "docker", double.docker)
    monkeypatch.setattr(proof_checker, "local_context", lambda: colima.CONTEXT)
    monkeypatch.setattr(
        proof_checker,
        "inspect_image",
        lambda context, reference: (
            {"image_id": double.image_id} if not double.tag_missing else _missing(reference)
        ),
    )
    monkeypatch.setattr(
        proof_checker,
        "engine_info",
        lambda context: {"platform": "linux/arm64", "engine_version": "29.0.0"},
    )
    return double


def _missing(reference):
    raise ValueError(f"Docker image is unavailable: {reference}")


def _runs(engine, kind):
    return [run for run in engine.runs if run["kind"] == kind]


def test_every_submission_step_runs_in_a_hardened_container_by_image_id(engine):
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    assert result["status"] == "accepted", result["detail"]
    assert [run["kind"] for run in engine.runs] == SUBMISSION_KINDS
    for run in engine.runs:
        args = run["args"]
        text = " ".join(args)
        for flag in (
            "--network none",
            "--read-only",
            "--pull never",
            "--user 65534:65534",
            "--memory 3072m",
            "--pids-limit 128",
            "--ulimit fsize=134217728",
            "--cap-drop ALL",
            "--tmpfs /work:rw,exec,nosuid,nodev,size=384m,mode=1777",
            "--tmpfs /tmp:rw,nosuid,nodev,size=128m,mode=1777",
            "--workdir /work",
        ):
            assert flag in text, flag
        assert args[args.index("--entrypoint") + 2] == IMAGE_ID
        assert args[args.index("--name") + 1].startswith("mentat-proof-")
        for forbidden in ("-v", "--volume", "--mount", "--privileged"):
            assert forbidden not in args


def test_approved_audit_runs_one_export_and_no_comparator(engine):
    result = proof_checker.audit_approved(
        APPROVED,
        theorems=["Proof.first", "Proof.second"],
        allowed_imports=["Init"],
        permitted_axioms=[],
    )
    assert result["status"] == "accepted", result["detail"]
    assert [run["kind"] for run in engine.runs] == [
        "parse",
        "parse",
        "compile",
        "export",
        "kernel",
        "audit",
    ]
    audit = _runs(engine, "audit")[0]
    assert audit["args"][-1] == "approved"
    assert set(audit["inputs"]) == {"Audit.lean", "policy.json", "Challenge.ndjson"}


def test_the_comparator_runs_lake_with_the_container_as_its_sandbox(engine):
    proof_checker.check_submission(APPROVED, VALID, **POLICY)
    (comparator,) = _runs(engine, "comparator")
    argv = list(comparator["args"][comparator["args"].index("mentat-step") + 1 :])
    assert argv[:3] == ["lake", "comparator", "--inadvisably-no-sandbox"]


def test_each_step_receives_exactly_its_declared_inputs(engine):
    engine.answers["compile"] = lambda outputs: (
        0,
        b"",
        {outputs[0]: b"compiled " + outputs[0].encode()},
    )
    proof_checker.check_submission(APPROVED, VALID, **POLICY)
    parses = _runs(engine, "parse")
    assert [set(run["inputs"]) for run in parses] == [
        {"Parser.lean", "Challenge.lean", "policy.json"},
        {"Parser.lean", "Solution.lean", "policy.json"},
    ]
    compiles = _runs(engine, "compile")
    assert [set(run["inputs"]) for run in compiles] == [{"Challenge.lean"}, {"Solution.lean"}]
    exports = _runs(engine, "export")
    assert set(exports[0]["inputs"]) == {"Exporter.lean", "stage/Challenge.olean"}
    assert exports[0]["inputs"]["stage/Challenge.olean"] == b"compiled Challenge.olean"
    assert set(exports[1]["inputs"]) == {"Exporter.lean", "stage/Solution.olean"}
    assert exports[1]["inputs"]["stage/Solution.olean"] == b"compiled Solution.olean"
    assert [set(run["inputs"]) for run in _runs(engine, "kernel")] == [
        {"Challenge.ndjson"},
        {"Solution.ndjson"},
    ]
    assert set(_runs(engine, "audit")[0]["inputs"]) == {
        "Audit.lean",
        "policy.json",
        "Challenge.ndjson",
        "Solution.ndjson",
    }
    assert set(_runs(engine, "comparator")[0]["inputs"]) == {
        "Challenge.ndjson",
        "Solution.ndjson",
        "lakefile.toml",
        "lake-manifest.json",
        "comparator.json",
    }


@pytest.mark.parametrize(
    "members,outputs,accepted",
    [
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out", b"{}"),
                _file("err"),
                _file("M.olean", b"x"),
            ],
            {"M.olean": 10},
            True,
        ),
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out"),
                _file("err"),
                _file("M.olean", b"x" * 11),
            ],
            {"M.olean": 10},
            False,
        ),
        (lambda: [_file("code", b"0\n"), _file("out"), _file("err")], {"M.olean": 10}, False),
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out"),
                _file("err"),
                _file("result.json", b"{}"),
            ],
            {},
            False,
        ),
        (
            lambda: [_file("code", b"0\n"), _file("out"), _file("err"), _file("out", b"again")],
            {},
            False,
        ),
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out", b"x" * 600_000),
                _file("err", b"y" * 600_000),
            ],
            {},
            False,
        ),
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out"),
                _file("err"),
                _link("code", tarfile.SYMTYPE),
            ],
            {},
            False,
        ),
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out"),
                _file("err"),
                _link("code", tarfile.LNKTYPE),
            ],
            {},
            False,
        ),
        (
            lambda: [_file("code", b"0\n"), _file("out"), _file("err"), _file("../code", b"0")],
            {},
            False,
        ),
        (
            lambda: [
                _file("code", b"0\n"),
                _file("out"),
                _file("err"),
                _link("M.olean", tarfile.SYMTYPE),
            ],
            {"M.olean": 10},
            False,
        ),
    ],
)
def test_the_returned_tar_is_accepted_only_with_its_declared_regular_files(
    members, outputs, accepted
):
    stream = _archive(*members())
    if accepted:
        assert set(proof_checker._unpack(stream, outputs)) == {"code", "out", "err", *outputs}
    else:
        with pytest.raises(ValueError):
            proof_checker._unpack(stream, outputs)


def test_an_export_over_its_cap_is_refused_by_the_host(engine, monkeypatch):
    monkeypatch.setattr(proof_checker, "_EXPORT_LIMIT", 8)
    engine.answers["export"] = (0, b"", {"Challenge.ndjson": b"x" * 9})
    result = proof_checker.audit_approved(
        APPROVED, theorems=["Proof.first"], allowed_imports=["Init"], permitted_axioms=[]
    )
    assert result["status"] == "incomplete"


def test_a_compile_step_cannot_forge_a_result_file(engine):
    engine.answers["compile"] = (
        0,
        b"",
        {"result.json": b'{"status":"accepted","detail":"forged"}'},
    )
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    assert result["status"] == "incomplete"
    assert result["detail"] == "Protected proof step returned an unexpected file"


def test_a_compile_step_cannot_change_a_verdict_by_printing_or_coding_accepted(engine):
    engine.answers["compile"] = (0, b'{"status":"accepted","detail":"forged"}', {})
    engine.answers["audit"] = (1, REJECTED, {})
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    assert result["status"] == "rejected"
    assert result["detail"] == "Lean target, definition or axiom policy did not match"


@pytest.mark.parametrize(
    "answer,status,detail",
    [
        (
            (1, b"not json", {}),
            "incomplete",
            "Lean environment audit could not establish the policy",
        ),
        ((0, REJECTED, {}), "incomplete", "Lean environment audit could not establish the policy"),
        ((1, ACCEPTED, {}), "incomplete", "Lean environment audit could not establish the policy"),
        ((1, REJECTED, {}), "rejected", "Lean target, definition or axiom policy did not match"),
    ],
)
def test_the_audit_exit_code_and_status_decide_the_verdict(engine, answer, status, detail):
    engine.answers["audit"] = answer
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    assert (result["status"], result["detail"]) == (status, detail)
    assert "checker.txt" in result["logs"]


def test_a_failed_compile_is_incomplete_with_its_log_kept(engine):
    engine.answers["compile"] = (1, b"error: unknown identifier", {})
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    assert result["status"] == "incomplete"
    assert result["detail"] == "Lean source compilation did not complete"
    assert result["logs"]["checker.txt"].endswith(b"error: unknown identifier")


def test_a_timeout_is_incomplete_and_removes_the_container_by_name(engine):
    engine.sleep = True
    with pytest.raises(ValueError, match="timed out"):
        proof_checker.run_step(IMAGE_ID, ["lean", "--version"], {}, {}, time.monotonic() + 0.05)
    name = engine.runs[0]["name"]
    assert ("rm", "-f", name) in engine.calls
    assert ("ps", "-a", "-q", "--filter", f"name={name}") in engine.calls


def test_a_container_that_survives_removal_makes_the_step_incomplete(engine):
    engine.sleep = True
    engine.stubborn = True
    with pytest.raises(ValueError, match="cleanup did not complete"):
        proof_checker.run_step(IMAGE_ID, ["lean", "--version"], {}, {}, time.monotonic() + 0.05)


def test_the_identity_changes_with_the_image_id_and_carries_no_host_toolchain(engine):
    first = proof_checker.checker_identity()
    engine.image_id = "sha256:" + "b" * 64
    second = proof_checker.checker_identity()
    assert first["image_id"] == IMAGE_ID and second["image_id"] != first["image_id"]
    assert {k: v for k, v in first.items() if k != "image_id"} == {
        k: v for k, v in second.items() if k != "image_id"
    }
    assert first["dockerfile_sha256"] == hashlib.sha256(LEAN.encode()).hexdigest()
    assert first["network"] == "none"
    assert (
        not {
            "bwrap_sha256",
            "toolchain_sha256",
            "systemd_run_sha256",
            "kernel",
            "apparmor_profile_sha256",
        }
        & first.keys()
    )


def test_a_rebuild_during_the_check_is_reported_as_an_environment_change(engine):
    def rebuild():
        engine.image_id = "sha256:" + "d" * 64

    engine.on_run = rebuild
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    assert result["status"] == "incomplete"
    assert result["detail"] == "Proof checker environment changed during checking"
    assert result["identity"]["image_id"] == IMAGE_ID


@pytest.mark.parametrize("label", [None, "f" * 64])
def test_a_missing_or_foreign_label_asks_for_the_lean_image_build(engine, label):
    engine.label = label
    with pytest.raises(proof_checker.colima.RunnerError) as refused:
        proof_checker.lean_image()
    assert refused.value.next == "build_lean_image"
    assert str(refused.value) == "Build the Lean image: runner.image.build with template lean"


def test_a_missing_tag_asks_for_the_lean_image_build(engine):
    engine.tag_missing = True
    with pytest.raises(proof_checker.colima.RunnerError) as refused:
        proof_checker.lean_image()
    assert refused.value.next == "build_lean_image"
    assert LEAN_TAG == "mentat-lean:4.35.0"


def test_a_stopped_runner_is_reported_with_its_own_next_action(monkeypatch):
    def stopped():
        raise colima.RunnerError("Runner VM is stopped", "start_runner")

    monkeypatch.setattr(proof_checker, "local_context", stopped)
    with pytest.raises(colima.RunnerError) as refused:
        proof_checker.lean_image()
    assert refused.value.next == "start_runner"


def test_invalid_sources_and_timeouts_are_refused_before_any_container_starts(engine):
    assert (
        proof_checker.check_submission(APPROVED, VALID, **POLICY, timeout_seconds=0)["status"]
        == "incomplete"
    )
    assert proof_checker.check_submission(APPROVED, b"\xff", **POLICY)["status"] == "incomplete"
    assert engine.runs == []


def test_the_bwrap_systemd_and_host_lean_paths_are_gone():
    source = Path(proof_checker.__file__).read_text().lower()
    for word in ("bwrap", "systemd", "apparmor", "sudo", "/opt/lean", "cgroup"):
        assert word not in source, word


def test_pinned_lean_versions_are_explicit():
    # A version bump must be a reviewed change to these literals.
    assert proof_checker.LEAN_VERSION == "4.35.0"


@pytest.mark.parametrize("index", range(len(proof_checker._CHECKER_MODULES)))
def test_policy_hash_changes_with_any_loaded_checker_module_digest(monkeypatch, index):
    before = proof_checker._policy_sha256()
    digests = list(proof_checker._LOADED_DIGESTS)
    digests[index] = "0" * 64
    monkeypatch.setattr(proof_checker, "_LOADED_DIGESTS", digests)
    assert proof_checker._policy_sha256() != before


@pytest.mark.parametrize("name", proof_checker._CHECKER_MODULES)
def test_a_checker_module_changed_on_disk_needs_a_restart(engine, monkeypatch, tmp_path, name):
    for module in proof_checker._CHECKER_MODULES:
        (tmp_path / module).write_bytes(Path(proof_checker.__file__).with_name(module).read_bytes())
    monkeypatch.setattr(proof_checker, "__file__", str(tmp_path / "proof_checker.py"))
    assert proof_checker.checker_identity()["policy_sha256"] == proof_checker._POLICY_SHA256
    changed = tmp_path / name
    changed.write_bytes(changed.read_bytes() + b"\n# changed\n")
    with pytest.raises(
        ValueError, match="trusted proof checker code changed after import; restart required"
    ):
        proof_checker.checker_identity()


def test_identity_limits_are_read_from_the_checker_limits(engine):
    limits = proof_checker.checker_identity()["limits"]
    assert {key: limits[key] for key in proof_checker._LIMITS} == proof_checker._LIMITS
