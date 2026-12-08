"""Two audits queue on the real Docker runner: the second waits behind the first, and their checks never overlap.

Each audit child is tests/audit_child_stub.py's audit_run.main, with its model run replaced by one real container check
through DockerWorker, run after the child has taken its queue ticket. The parent side (the audit directory, owner lock,
queue ticket and queued receipt) is written in small form, as in test_audit_run.py. HOME is a temporary directory, so
the per-user queue is private to the test. The children get the real Docker config, since the runner's Docker context
lives there.
"""

import contextlib
import fcntl
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest
from audit_child_stub import subject

from mentat import audit_run, canonical, colima, evidence, image, runqueue
from mentat.runner import docker

pytestmark = pytest.mark.docker

WID ="5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70"
FIRST, SECOND = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b", "0123456789abcdef0123456789abcdef"
LIMITS = {"cpus": 4, "memory_mib": 6144, "pids": 512, "work_mib": 3072, "tmp_mib": 1024}
DOCKERFILE = (
    "FROM alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412\n"
    "RUN apk add --no-cache python3\n"
    "USER 65534:65534\n"
    "COPY . /src\n"
)
# Read before any test changes HOME: the Docker context is under the real home, and the child is given it explicitly.
DOCKER_CONFIG = os.environ.get("DOCKER_CONFIG") or str(Path.home() / ".docker")
COLIMA_HOME = os.environ.get("COLIMA_HOME") or str(Path.home() / ".colima")
# The child runs with -I, so it finds the tests directory only through this path. It runs one real container check
# inside audit_run's queue turn, then the stub's model-free run, and records the check's wall-clock window.
CHILD = """
import json, os, sys, time
from pathlib import Path
sys.path.insert(0, os.environ["CHECK_TESTS"])
import audit_child_stub as stub
from mentat import colima
from mentat.worker_docker import DockerWorker

model_run = stub._run

def checked_run(state, **kwargs):
    worker = DockerWorker({"runner": "docker", "context": colima.CONTEXT, "image_id": os.environ["CHECK_IMAGE"],
                           "limits": json.loads(os.environ["CHECK_LIMITS"])})
    started = time.time()
    result = worker.run(Path(os.environ["CHECK_COPY"]), os.environ["CHECK_REV"], ["sh", "-c", "sleep 5 && echo checked"])
    ended = time.time()
    if result["status"] != "succeeded":
        raise RuntimeError("the container check failed")
    with open(os.environ["CHECK_LOG"], "a") as log:
        log.write(json.dumps({"auditId": os.environ["CHECK_AUDIT"], "started": started, "ended": ended}) + "\\n")
    return model_run(state, **kwargs)

stub._run = checked_run
sys.exit(stub.main())
"""


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
        check=True, capture_output=True, text=True,
    ).stdout.strip()


@pytest.fixture(scope="session")
def runner_image(tmp_path_factory):
    """A committed repository and the runner image built from it. Built before any test moves HOME."""
    repo = tmp_path_factory.mktemp("queue") / "repo"
    (repo / ".mentat").mkdir(parents=True)
    (repo / ".mentat" / "Dockerfile").write_text(DOCKERFILE)
    (repo / "tracked.txt").write_text("tracked\n")
    git(repo, "init", "-q")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "base")
    rev = image.resolve_revision(repo)
    return repo, rev, image.build(repo, rev)["imageId"]


CAMPAIGN = "e" * 64  # the service's campaignId is the subject digest, the same value as approval.subjectDigest


def owner_context(aid: str) -> dict:
    """The first run's owner context, as the service writes it before the spawn."""
    return {"version": 1, "auditId": aid, "campaignId": CAMPAIGN, "run": 1, "againOf": None, "suggestions": [],
            "answers": [], "carried": None}


def receipt(copy: Path, aid: str, seq: int, context: dict) -> dict:
    return {"version": 1, "auditId": aid, "workspaceId": WID, "copy": str(copy), "seconds": 1800, "backend": "codex",
            "costCap": None, "queueSeq": seq, "createdAt": "2026-12-07T09:30:00+00:00",
            "approval": {"requestId": "scope-approval-1", "entryDigest": "a" * 64, "subjectDigest": "e" * 64},
            "subject": subject(WID), "status": "queued", "campaignId": context["campaignId"], "run": context["run"],
            "againOf": context["againOf"], "ownerContextDigest": canonical.digest(canonical.json_bytes(context))}


def reserve(state: Path, copy: Path, aid: str) -> int:
    """What the service does before the spawn: the audit directory, owner.lock held, owner-context.json, the queue ticket,
    the queued receipt. Returns the held owner descriptor; the child keeps the lock once it is spawned."""
    path = state / "audits" / aid
    path.mkdir(parents=True)
    owner_path = path / "owner.lock"
    owner = os.open(owner_path, os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(owner, fcntl.LOCK_EX)
    context = owner_context(aid)
    evidence.write_record(path / "owner-context.json", canonical.json_bytes(context))
    seq = runqueue.enqueue("audit", aid, state, str(copy), owner_path)
    evidence.write_record(path / "receipt.json", canonical.json_bytes(receipt(copy, aid, seq, context)))
    return owner


def spawn(state: Path, copy: Path, aid: str, owner: int, *, home: Path, image_id: str, rev: str, check_log: Path):
    child_env = {"PATH": os.environ["PATH"], "HOME": str(home), "DOCKER_CONFIG": DOCKER_CONFIG, "COLIMA_HOME": COLIMA_HOME, "LANG": "en_US.UTF-8",
                 "CHECK_TESTS": str(Path(__file__).parent), "CHECK_IMAGE": image_id, "CHECK_COPY": str(copy),
                 "CHECK_REV": rev, "CHECK_LOG": str(check_log), "CHECK_AUDIT": aid, "CHECK_LIMITS": json.dumps(LIMITS)}
    with (state / "audits" / aid / "run.log").open("ab") as log:
        proc = subprocess.Popen(
            [sys.executable, "-I", "-c", CHILD, "--state", str(state), "--owner-fd", str(owner), aid],
            cwd=copy, start_new_session=True, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
            pass_fds=(owner,), env=child_env,
        )
    os.close(owner)  # the child keeps the lock: a flock belongs to the open file description
    return proc


def wait_for(check, timeout: float = 600):
    deadline = time.monotonic() + timeout
    while True:
        value = check()
        if value:
            return value
        assert time.monotonic() < deadline, "timed out waiting for the audits"
        time.sleep(0.2)


def containers_of(pid: int) -> list[str]:
    code, out, _ = docker(colima.CONTEXT, "ps", "-aq", "--filter", f"label=org.hypertrial.mentat.owner_pid={pid}", timeout=20)
    assert code == 0
    return out.decode().split()


def test_two_audits_queue_on_the_runner_fifo_without_overlap(runner_image, tmp_path, monkeypatch):
    repo, rev, image_id = runner_image
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))  # the queue root is under HOME
    monkeypatch.setenv("DOCKER_CONFIG", DOCKER_CONFIG)  # the runner's Docker context lives in the real config
    state, check_log = tmp_path / "state", tmp_path / "checks.jsonl"
    state.mkdir()
    copies = [tmp_path / "copy-1", tmp_path / "copy-2"]
    for copy in copies:
        subprocess.run(["git", "clone", "-q", str(repo), str(copy)], check=True)
    procs = []
    try:
        # The first ticket is reserved first, and the second child is spawned first: FIFO follows the tickets, not spawns.
        first_owner = reserve(state, copies[0], FIRST)
        second_owner = reserve(state, copies[1], SECOND)
        spawn_kwargs = {"home": home, "image_id": image_id, "rev": rev, "check_log": check_log}
        procs.append(spawn(state, copies[1], SECOND, second_owner, **spawn_kwargs))
        procs.append(spawn(state, copies[0], FIRST, first_owner, **spawn_kwargs))

        wait_for(lambda: audit_run.get(state, FIRST)["status"] != "queued")
        assert audit_run.get(state, FIRST)["status"] == "running"
        # While the first audit holds the runner, the second is queued at position 2.
        assert audit_run.get(state, SECOND)["status"] == "queued"
        assert audit_run.get(state, SECOND)["queuePosition"] == 2

        for proc in procs:
            proc.wait(timeout=600)
        assert [proc.returncode for proc in procs] == [0, 0]
        for aid in (FIRST, SECOND):
            assert audit_run.get(state, aid)["status"] == "completed"

        # Each container check ran alone, in ticket order: the first ended before the second began.
        checks = {record["auditId"]: record for record in map(json.loads, check_log.read_text().splitlines())}
        assert set(checks) == {FIRST, SECOND}
        assert checks[FIRST]["started"] < checks[SECOND]["started"]
        assert checks[FIRST]["ended"] <= checks[SECOND]["started"]
        # Each child's containers were removed by its own run.
        for proc in procs:
            assert containers_of(proc.pid) == []
    finally:
        for proc in procs:
            if proc.poll() is None:
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
