"""Real Docker acceptance for Lean proofs: the Mentat Lean image, the hardened checker on real Lean, and a campaign.

Runs only under scripts/verify-docker with the runner up. The Lean image is built once per session when its tag is
not current, the only step with network. HOME is a temporary directory; the Docker and Colima homes are read from the
real account, as tests/test_audit_queue_docker.py does, because the runner's context lives there.
"""

import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_proof_checker import APPROVED, POLICY, VALID
from typer.testing import CliRunner

from mentat import bridge, cli, colima, evidence, image, proof_checker, runner, service
from mentat.image_templates import LEAN, LEAN_ARCHIVE_SHA256, LEAN_TAG
from mentat.project import load_project
from mentat.worker_docker import LABEL, OWNER_LABEL

pytestmark = pytest.mark.docker

DOCKER_CONFIG = os.environ.get("DOCKER_CONFIG") or str(Path.home() / ".docker")
COLIMA_HOME = os.environ.get("COLIMA_HOME") or str(Path.home() / ".colima")
ALPINE = "alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412"
DOCKER_DIRECTORY = os.path.dirname(shutil.which("docker") or "/opt/homebrew/bin/docker")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
# Caps a real step is checked against, as the checker's own limits are written.
LIMITS = {"cpus": 2, "memory_mib": 3072, "pids": 128}
SCRATCH_TMPFS = ["--tmpfs", "/tmp:rw,exec,nosuid,nodev,size=64m,mode=1777"]
# A Lean source that declares only what the policy allows, with one hole the approved target may keep.
CONTRACT = {
    "version": 1,
    "claims": [{"id": "claim", "statement": "The first theorem holds."}],
    "formal": [
        {"id": name, "claim": "claim", "engine": "lean-comparator", "source": "proof.lean",
         "theorem": f"Proof.{name}", "allowed_imports": ["Init"], "permitted_axioms": []}
        for name in ("first", "second")
    ],
    "behavior": [{"id": "behavior", "claim": "claim", "argv": ["/bin/sh", "{checks}/check.sh"]}],
    "docker_image": ALPINE,
}
# Child process for a cancel: it runs one check inside the operation scope that the bridge labels its containers with.
CHECK_CHILD = """
import json, signal, sys
from pathlib import Path
from mentat import proof_checker
signal.signal(signal.SIGINT, signal.default_int_handler)  # a background shell starts children with SIGINT ignored
approved, solution = (Path(path).read_bytes() for path in sys.argv[1:3])
policy = json.loads(sys.argv[4])
with proof_checker.operation_scope(sys.argv[3], lambda: None):
    result = proof_checker.check_submission(approved, solution, **policy)
print(result["status"], flush=True)
"""


def _docker(*args, timeout=60):
    return runner.docker(colima.CONTEXT, *args, timeout=timeout)


def _listing(path):
    return sorted((entry.name, entry.stat(follow_symlinks=False).st_mtime_ns) for entry in os.scandir(path))


def _labelled(operation_id):
    _, out, _ = _docker("ps", "-aq", "--filter", f"label={proof_checker.OPERATION_LABEL}={operation_id}")
    return out.split()


def _wait_until(condition, seconds=60):
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError("condition not reached")
        time.sleep(0.2)


def _assert_checked(result, identity, approved, solution, status):
    assert result["status"] == status, result["detail"]
    assert result["identity"] == identity
    assert result["approved_sha256"] is not None
    assert result["source_sha256"] == hashlib.sha256(solution).hexdigest()
    assert result["theorem"] == POLICY["theorem"]


@pytest.fixture(scope="session")
def lean_image(tmp_path_factory):
    """The Lean image ID. The tag is built only when it is missing or its label names another Dockerfile."""
    with pytest.MonkeyPatch.context() as patch:
        patch.setenv("HOME", str(tmp_path_factory.mktemp("lean-home")))
        patch.setenv("DOCKER_CONFIG", DOCKER_CONFIG)
        patch.setenv("COLIMA_HOME", COLIMA_HOME)
        try:
            return proof_checker.lean_image()
        except colima.RunnerError:
            return service.lean_image_build()["imageId"]


def test_the_image_is_pinned_by_digest_and_runs_lean_4_35_0_as_user_65534(lean_image):
    assert DIGEST.fullmatch(lean_image)
    assert service.lean_status() == {"version": "4.35.0", "imageId": lean_image, "next": "none"}
    _, user, _ = _docker("image", "inspect", "--format", "{{.Config.User}}", lean_image)
    assert user.strip() == b"65534:65534"
    _, out, _ = _docker("run", "--rm", "--network", "none", "--pull", "never", "--read-only", *SCRATCH_TMPFS,
                        "--entrypoint", "/bin/sh", lean_image, "-c", "id -u; lean --version")
    lines = out.decode().splitlines()
    assert lines[0] == "65534"
    assert lines[1].startswith("Lean (version 4.35.0,")


def test_the_release_archive_provides_every_module_the_exporter_and_audit_import(lean_image):
    # The exporter and audit import these by name; the release archive is the only source of them.
    imports = "import LeanExport.Basic\nimport LeanExport.Parse\nimport Lake.Check.Axioms\nimport Lake.Check.Compare\n"
    script = f"printf '{imports}' > /tmp/Imports.lean && lean /tmp/Imports.lean && leanchecker --version >/dev/null && echo ok"
    code, out, err = runner.docker(colima.CONTEXT, "run", "--rm", "--network", "none", "--pull", "never", "--read-only",
                                   *SCRATCH_TMPFS, "--entrypoint", "/bin/sh", lean_image, "-c", script, timeout=600)
    assert code == 0 and out.strip() == b"ok", err.decode(errors="replace")[-1000:]


def test_the_identity_names_the_image_and_the_approved_audit_accepts_the_source(lean_image):
    identity = proof_checker.checker_identity()
    assert identity["image_id"] == proof_checker.lean_image() == lean_image
    assert identity["version"] == "4.35.0" and identity["archive_sha256"] == LEAN_ARCHIVE_SHA256
    audit = proof_checker.audit_approved(APPROVED, theorems=["Proof.first", "Proof.second"],
                                         allowed_imports=["Init"], permitted_axioms=[])
    _assert_checked(audit, identity, APPROVED, APPROVED, "accepted")


def test_the_real_checker_accepts_the_valid_proof(lean_image):
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY)
    _assert_checked(result, proof_checker.checker_identity(), APPROVED, VALID, "accepted")


def test_a_helper_lemma_section_and_scoped_commands_are_accepted(lean_image):
    # Fails for the same comparator reason as the valid proof above.
    solution = b"""import Init
namespace Proof
def relay (n : Nat) : Nat := n
@[simp] theorem relay_eq (n : Nat) : relay n = n := rfl
section
theorem first (n : Nat) : relay n = relay n := by rw [relay_eq]
end
open Nat in
set_option maxHeartbeats 400000 in
theorem second (n : Nat) : n = n := by sorry
end Proof
"""
    result = proof_checker.check_submission(APPROVED, solution, **POLICY)
    _assert_checked(result, proof_checker.checker_identity(), APPROVED, solution, "accepted")


# Each source is a submission the policy or the approved environment refuses. The verdict comes from the exit codes.
REJECTED = [
    ("selected-sorry", APPROVED),
    ("unused-helper-hole", VALID.replace(b"end Proof", b"theorem unused : False := by sorry\nend Proof")),
    ("changed-transitive-definition", VALID.replace(b"def relay (n : Nat) : Nat := n", b"def relay (n : Nat) : Nat := n + 1")),
    ("extra-assumption", VALID.replace(b"theorem first (n : Nat) :", b"theorem first (n : Nat) (h : True) :")),
    ("local-axiom", VALID.replace(b"end Proof", b"axiom forbidden : False\nend Proof")),
    ("native-decide", APPROVED.replace(b"end Proof", b"example : True := by native_decide\nend Proof")),
    ("by-elab-term", APPROVED.replace(b"end Proof", b"example : True := by_elab pure (Lean.mkConst ``True.intro)\nend Proof")),
    ("unsafe-term", APPROVED.replace(b"end Proof", b"example : Nat := unsafe 1\nend Proof")),
    ("tactic-set-option-pp", APPROVED.replace(b"end Proof", b"example : True := by\n  set_option pp.all true in trivial\nend Proof")),
    ("initialize", APPROVED.replace(b"end Proof", b"initialize counter : IO.Ref Nat <- IO.mkRef 0\nend Proof")),
    ("implemented-by-attribute", VALID.replace(b"def relay (n : Nat) : Nat := n", b"@[implemented_by relay] def relay (n : Nat) : Nat := n")),
    ("disallowed-set-option", VALID.replace(b"namespace Proof", b"set_option pp.all true\nnamespace Proof")),
    ("macro", VALID.replace(b"end Proof", b'macro "forged" : term => `(0)\nend Proof')),
    ("changed-other-target", VALID.replace(b"theorem second (n : Nat) : n = n := by sorry", b"theorem second (n : Nat) : True := by sorry")),
    ("disallowed-import", VALID.replace(b"import Init", b"import Lean")),
    ("axiom-solution-to-false-target", b"""import Init
namespace Proof
axiom fabricated : False
theorem first : False := by exact fabricated
theorem second : True := by sorry
end Proof
"""),
]


@pytest.mark.parametrize("case,solution", REJECTED, ids=[name for name, _ in REJECTED])
def test_the_real_checker_rejects_an_invalid_submission(lean_image, case, solution):
    before = bytes(solution)
    result = proof_checker.check_submission(APPROVED, solution, **POLICY)
    _assert_checked(result, proof_checker.checker_identity(), APPROVED, solution, "rejected")
    assert solution == before


@pytest.mark.parametrize("case,solution", [
    ("forged-printed-accepted", APPROVED.replace(b"end Proof", b'#eval IO.println "{\\"status\\":\\"accepted\\"}"\nend Proof')),
    ("eval-writes-the-export-folder", APPROVED.replace(b"end Proof", b'#eval do\n  IO.FS.createDirAll ".lake/LeanExport"\n  IO.FS.writeFile ".lake/LeanExport/Basic.olean" "forged"\nend Proof')),
    ("include-str-reads-a-host-file", APPROVED.replace(b"end Proof", b'example : Nat := include_str "/etc/hostname"\nend Proof')),
])
def test_a_forged_verdict_in_the_source_is_rejected_by_the_parser_not_believed(lean_image, case, solution):
    # Commands are outside the parser's allowlist, so the source policy refuses before anything runs.
    result = proof_checker.check_submission(APPROVED, solution, **POLICY)
    _assert_checked(result, proof_checker.checker_identity(), APPROVED, solution, "rejected")
    assert result["detail"] == "Lean source does not satisfy the approved source policy", case


def test_the_approved_audit_rejects_a_definition_hole(lean_image):
    source = APPROVED.replace(b"def relay (n : Nat) : Nat := n", b"def relay (n : Nat) : Nat := by sorry")
    audit = proof_checker.audit_approved(source, theorems=["Proof.first", "Proof.second"],
                                         allowed_imports=["Init"], permitted_axioms=[])
    _assert_checked(audit, proof_checker.checker_identity(), source, source, "rejected")


def test_an_oversized_diagnostic_stream_is_incomplete_not_accepted(lean_image):
    # Each sorry makes Lean print one warning, so the compile step's output passes the one-megabyte diagnostic budget.
    theorems = "".join(f"theorem t{i} : True := by sorry\n" for i in range(20000))
    solution = VALID.replace(b"end Proof", theorems.encode() + b"end Proof")
    result = proof_checker.check_submission(APPROVED, solution, **POLICY)
    assert result["status"] == "incomplete"
    assert result["detail"] == "Protected proof step returned an unexpected file"


def test_a_writer_left_running_by_a_failed_step_cannot_change_its_returned_files(lean_image):
    script = "(while :; do echo 0 >code; echo spam >out; done) & exit 3"
    code, files = proof_checker.run_step(lean_image, ["sh", "-c", script], {}, {}, time.monotonic() + 60)
    assert code == 3
    assert files["code"] == b"3\n"


def test_a_timed_out_check_is_incomplete_and_leaves_no_container(lean_image):
    result = proof_checker.check_submission(APPROVED, VALID, **POLICY, timeout_seconds=1)
    assert result["status"] == "incomplete"
    assert result["detail"] == "Protected proof checker timed out"
    _, listed, _ = _docker("ps", "-aq", "--filter", "name=mentat-proof-")
    assert listed.strip() == b""


def _start_check(tmp_path, solution):
    operation_id = uuid.uuid4().hex
    approved, source = tmp_path / "approved.lean", tmp_path / "solution.lean"
    approved.write_bytes(APPROVED)
    source.write_bytes(solution)
    child = subprocess.Popen(
        [sys.executable, "-c", CHECK_CHILD, str(approved), str(source), operation_id, json.dumps(POLICY)],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    _wait_until(lambda: _labelled(operation_id) or child.poll() is not None)
    assert child.poll() is None, "the check finished before a step container was seen"
    return operation_id, child


def test_a_cancel_through_the_bridge_kills_the_labelled_step_and_leaves_none(lean_image, tmp_path):
    operation_id, child = _start_check(tmp_path, VALID)
    bridge._kill_proof_steps(operation_id)
    out, err = child.communicate(timeout=180)
    assert out.strip() == "incomplete", err[-1000:]
    _wait_until(lambda: not _labelled(operation_id), seconds=30)


def test_an_interrupted_check_removes_its_step_container_before_it_exits(lean_image, tmp_path):
    operation_id, child = _start_check(tmp_path, VALID)
    child.send_signal(signal.SIGINT)
    child.communicate(timeout=180)
    assert child.returncode != 0
    assert _labelled(operation_id) == []


def test_the_step_containers_have_no_network_and_a_read_only_root(lean_image):
    name = "mentat-proof-" + uuid.uuid4().hex
    labels = {LABEL: uuid.uuid4().hex, OWNER_LABEL: str(os.getpid())}
    # Run as a step does, without --rm, so the container can be inspected afterwards.
    try:
        _, interfaces, _ = _docker("run", "--name", name, *runner.isolation_flags(LIMITS, labels), "--read-only",
                                   *SCRATCH_TMPFS, "--entrypoint", "/bin/sh", lean_image, "-c", "ls /sys/class/net")
        _, inspected, _ = _docker("inspect", "--format", "{{.HostConfig.NetworkMode}} {{.HostConfig.ReadonlyRootfs}}", name)
    finally:
        _docker("rm", "-f", name)
    assert inspected.decode().split() == ["none", "true"]
    assert interfaces.decode().split() == ["lo"]


def test_the_checker_runs_with_no_host_lean_on_the_path_and_the_host_is_untouched(lean_image, monkeypatch):
    home = Path(os.environ["HOME"])
    before = (_listing(home), _listing("/opt/homebrew"))
    monkeypatch.setenv("PATH", f"{DOCKER_DIRECTORY}:/usr/bin:/bin")
    assert shutil.which("lean") is None  # the host has no Lean; the checker must not need one
    audit = proof_checker.audit_approved(APPROVED, theorems=["Proof.first", "Proof.second"],
                                         allowed_imports=["Init"], permitted_axioms=[])
    assert audit["status"] == "accepted", audit["detail"]
    assert (_listing(home), _listing("/opt/homebrew")) == before


def _approve(state, project):
    """Approve the project's contract through the decision journal, as `mentat spec approve` does."""
    request_id = uuid.uuid4().hex
    token = service.prepare(state, project, "contract.approval", request_id=request_id)["token"]
    return service.commit(state, token, request_id, actor="cli_tty")["entry"]["subject"]


@pytest.fixture
def campaign_repo(tmp_path):
    """A committed repository whose contract declares two lean-comparator targets, approved in its own state."""
    repo = tmp_path / "repo"
    (repo / ".mentat").mkdir(parents=True)
    (repo / ".mentat" / "contract.json").write_text(json.dumps(CONTRACT, indent=2) + "\n")
    (repo / ".mentat" / "proof.lean").write_bytes(APPROVED)
    (repo / ".mentat" / "check.sh").write_text("exit 0\n")
    git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]
    subprocess.run([*git, "init", "-q", "-b", "main"], check=True)
    subprocess.run([*git, "add", "-A"], check=True)
    subprocess.run([*git, "commit", "-qm", "base"], check=True)
    base = subprocess.run([*git, "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
    state = evidence.state_directory(tmp_path / "state")
    _approve(state, load_project(repo, base))
    return SimpleNamespace(repo=repo, base=base, state=state)


def test_a_submission_is_checked_and_verified_with_its_campaign(lean_image, campaign_repo, tmp_path):
    repo, base, state = campaign_repo.repo, campaign_repo.base, campaign_repo.state
    out = tmp_path / "task"
    # verify needs a checked campaign for every declared lean-comparator target, so the campaign covers both.
    prepared = service.proof_prepare(state, repo, base, base, str(out), targets=["first", "second"])
    assert prepared["status"] == "pass" and prepared["targets"] == ["first", "second"]
    campaign = prepared["campaign_id"]
    assert (out / "targets" / "first" / "Solution.lean").read_bytes() == APPROVED
    assert (out / "targets" / "second" / "Solution.lean").read_bytes() == APPROVED
    assert service.proof_get(state, campaign)["checker"]["current"] is True

    submission = tmp_path / "submission"
    (submission / "first").mkdir(parents=True)
    (submission / "first" / "Solution.lean").write_bytes(VALID)
    (submission / "second").mkdir()
    (submission / "second" / "Solution.lean").write_bytes(
        APPROVED.replace(b"theorem second (n : Nat) : n = n := by sorry", b"theorem second (n : Nat) : n = n := by rfl"))
    checked = service.proof_check(state, campaign, str(submission))
    assert checked["status"] == "pass", checked
    assert {item["id"]: item["status"] for item in checked["targets"]} == {"first": "accepted", "second": "accepted"}
    listed = service.proof_list(state, repo, base, base)["campaigns"]
    assert [item["campaignId"] for item in listed] == [campaign] and listed[0]["status"] == "open"

    result = CliRunner().invoke(cli.app, ["--state", str(state), "verify", "--repo", str(repo), "--base", base,
                                          "--rev", base, "--proof-campaign", campaign, "--json"])
    assert result.exit_code == 0, result.output
    record = json.loads(result.output)
    assert record["status"] == "pass"
    comparator = [item for item in record["model_checks"] if item["kind"] == "lean-comparator"]
    assert [item["status"] for item in comparator] == ["pass", "pass"]
    assert [item["evidence"]["environment"]["image_id"] for item in comparator] == [lean_image, lean_image]


def test_a_rebuild_from_an_unchanged_dockerfile_keeps_the_image_id(lean_image):
    # Every layer is cached, so the rebuilt image keeps its ID and campaigns made on it stay current.
    assert service.lean_image_build()["imageId"] == lean_image


def _tag_rebuilt_image():
    """Build a new image from the Lean tag and tag it back, labelled as the packaged Dockerfile, as a rebuild with new contents would."""
    text = f"FROM {LEAN_TAG}\nENV MENTAT_TEST_REBUILD={uuid.uuid4().hex}\nLABEL {image.DOCKERFILE_LABEL}={hashlib.sha256(LEAN.encode()).hexdigest()}\n"
    with tempfile.TemporaryFile() as stdin:
        stdin.write(text.encode())
        stdin.seek(0)
        code, _, err = runner.docker(colima.CONTEXT, "build", "-t", LEAN_TAG, "-", input_file=stdin, timeout=600)
    assert code == 0, err.decode(errors="replace")[-1000:]
    return proof_checker.lean_image()


def test_a_campaign_goes_stale_when_the_lean_image_changes(lean_image, campaign_repo, tmp_path):
    # Runs last among the image tests: the tag moves to another image for the rest of the session, then is restored.
    repo, base, state = campaign_repo.repo, campaign_repo.base, campaign_repo.state
    prepared = service.proof_prepare(state, repo, base, base, str(tmp_path / "task"), targets=["first"])
    campaign = prepared["campaign_id"]
    assert service.proof_get(state, campaign)["checker"] == {"version": "4.35.0", "imageId": lean_image, "current": True}
    submission = tmp_path / "submission"
    (submission / "first").mkdir(parents=True)
    (submission / "first" / "Solution.lean").write_bytes(VALID)
    try:
        changed = _tag_rebuilt_image()
        assert DIGEST.fullmatch(changed) and changed != lean_image
        assert service.proof_get(state, campaign)["checker"] == {"version": "4.35.0", "imageId": lean_image, "current": False}
        with pytest.raises(ValueError, match="Proof checker identity changed"):
            service.proof_check(state, campaign, str(submission))
    finally:
        assert service.lean_image_build()["imageId"] == lean_image  # restores the tag for later tests
