"""H3 end to end: `mentat bridge --stdio` as a subprocess, with the real audit child and a fake Codex.

The test speaks the wire protocol as Duke does. It creates a workspace, saves and dry-runs its scope, approves it, runs
audit 1, decides its rules and answers its question, then runs again twice. Along the way it proves the three H3 claims:
the Suggest a Change feedback is in the prompts of run 2, a Run Again after run 3 is refused with the cap message, and the
answered question is in run 2's owner-context.json, which the receipt binds by ownerContextDigest.

The audit child is `python -I -m mentat.audit_run`, spawned by the service as in production, and it runs the real
local_command.run. Only these boundaries are faked:
- Codex: a fake `codex` on PATH records each prompt with the directory it ran in, and answers with an empty valid result.
- Colima: a fake `colima` reports a running, unshared VM, so the runner preflight passes.
- Docker: a fake `docker` answers the engine probes and refuses to create containers. The child's checks come back
  incomplete and no container runs. The real Docker engine is never contacted, so the test is not Docker-gated.
In the bridge process only, its launcher replaces the image build and the scope dry run's worker, so that Gate A can be
prepared. The child is not patched.

HOME, TMPDIR and STATE are temporary. The bridge and the child get an environment made of those and PATH alone.
"""

import hashlib
import json
import os
import queue
import subprocess
import sys
import threading
import time
from pathlib import Path

from test_bridge_s1 import PLAN, SUMMARY, manifest, source_repo

from mentat import audit_run

FEEDBACK = "Add a case where a cancel races a fill."
ANSWER = "Yes."
CAP_MESSAGE = "Campaign finished: Three runs reached."
RUN_1 = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"
RUN_2 = "0123456789abcdef0123456789abcdef"
RUN_3 = "fedcba9876543210fedcba9876543210"
RUN_4 = "2a7e5d9c1f4b4e8a9c3d6b0f7e1a5c28"  # the refused Run Again after run 3
IMAGE = "sha256:" + "a" * 64
TERMINAL = audit_run.TERMINAL
TIMEOUT = 300

# The bridge runs `mentat bridge --stdio` as the CLI does. Only the image build and the dry-run worker are replaced here.
LAUNCHER = '''
from mentat import image, worker_docker
from mentat.cli import app

IMAGE = "sha256:" + "a" * 64


def fake_build(repo, rev):
    return {"imageId": IMAGE, "dockerfileSha256": "b" * 64, "revision": rev, "logTail": "fake build"}


class PassingWorker:
    """The scope dry run's worker: every check passes, so Gate A can be prepared. No container runs."""

    def __init__(self, profile=None):
        pass

    def run(self, repo, rev, argv, *, timeout_seconds=600):
        return {"status": "succeeded", "returncode": 0, "stdout": "ok\\n", "stderr": "", "revision": rev,
                "tools": {"runner": "fake"}}


image.build = fake_build
worker_docker.DockerWorker = PassingWorker
app()
'''

# The fake Codex. The prompt is the last argument; the answer goes to the --output-last-message file.
CODEX = r"""
import json, os, sys

FEATURES = ["shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host"]
EMPTY = {"schema_version": 1, "decision": "accept", "summary": "Nothing to add.", "requirements": [], "claims": [],
         "findings": [], "verification_requests": [], "defects": [], "changes": []}
argv = sys.argv[1:]
if argv == ["--version"]:
    print("codex-cli 0.174.0")
elif argv == ["login", "status"]:
    print("Logged in using ChatGPT")
elif argv == ["exec", "--help"]:
    print("--ignore-user-config --disable")
elif argv == ["features", "list"]:
    for name in FEATURES:
        print(name + "  stable  false")
else:
    with open(PROMPTS, "a") as log:
        log.write(json.dumps({"cwd": os.getcwd(), "prompt": argv[-1]}) + "\n")
    with open(argv[argv.index("--output-last-message") + 1], "w") as answer:
        answer.write(json.dumps(EMPTY))
    usage = {"input_tokens": 100, "cached_input_tokens": 0, "cache_write_input_tokens": 0, "output_tokens": 5,
             "reasoning_output_tokens": 0}
    for event in ({"type": "thread.started", "thread_id": "fake-thread"}, {"type": "turn.started"},
                  {"type": "turn.completed", "usage": usage}):
        print(json.dumps(event))
"""

COLIMA = """#!/bin/sh
case "$*" in
  "version") echo "colima version 0.9.1" ;;
  "list --json") echo '{"name":"mentat-runner","status":"Running"}' ;;
  "status mentat-runner --json") echo '{"cpu":4,"memory":8589934592,"disk":64424509440,"docker_socket":"unix:///fake/docker.sock"}' ;;
  *" ssh "*) echo unshared ;;
  *) echo "fake colima: $*" >&2; exit 1 ;;
esac
"""

# The engine probes answer; a container create is refused, so every worker check is incomplete.
DOCKER = """#!/bin/sh
case "$*" in
  *"--version"*) echo "Docker version 29.0.0" ;;
  "buildx version") echo "github.com/docker/buildx v0.20.0" ;;
  *"context inspect"*) echo "unix:///fake/docker.sock" ;;
  *" info "*) echo "linux/arm64 29.0.0 true true true" ;;
  *" image inspect "*) echo "@IMAGE@ linux/arm64 {}" ;;
  *" ps "*|*" rm "*) ;;
  *" create "*) echo "fake runner: containers are not available" >&2; exit 1 ;;
  *) echo "fake docker: unexpected call: $*" >&2; exit 1 ;;
esac
""".replace("@IMAGE@", IMAGE)


def write_fakes(root: Path, prompts: Path) -> Path:
    """The fake binaries, first on the bridge's PATH. Returns their directory."""
    bin_dir = root / "bin"
    bin_dir.mkdir()
    (root / "codex.py").write_text(f"PROMPTS = {str(prompts)!r}\n" + CODEX)
    scripts = {
        "codex": f'#!/bin/sh\nexec "{sys.executable}" "{root / "codex.py"}" "$@"\n',
        "colima": COLIMA,
        "docker": DOCKER,
    }
    for name, body in scripts.items():
        (bin_dir / name).write_text(body)
        (bin_dir / name).chmod(0o755)
    return bin_dir


class Wire:
    """The bridge process, spoken to one request at a time. Notifications are read past."""

    def __init__(self, state: Path, env: dict, directory: Path):
        self.stderr = (directory / "bridge.stderr").open("wb")
        self.proc = subprocess.Popen(
            [sys.executable, "-P", "-c", LAUNCHER, "--state", str(state), "bridge", "--stdio"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.stderr,
            env=env,
            cwd=directory,
        )
        self.lines: queue.Queue = queue.Queue()
        self.last_id = 0
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        for line in self.proc.stdout:
            self.lines.put(json.loads(line))
        self.lines.put(None)

    def call(self, method: str, params: dict) -> dict:
        self.last_id += 1
        request = {"id": self.last_id, "method": method, "params": params}
        self.proc.stdin.write(json.dumps(request).encode() + b"\n")
        self.proc.stdin.flush()
        while True:
            message = self.lines.get(timeout=TIMEOUT)
            assert message is not None, "the bridge exited"
            if message.get("id") == self.last_id:
                return message

    def close(self) -> int:
        self.proc.stdin.close()
        code = self.proc.wait(timeout=60)
        self.stderr.close()
        return code


def ok(message: dict) -> dict:
    assert "error" not in message, message
    return message["result"]


def poll(check, what: str):
    deadline = time.monotonic() + TIMEOUT
    while True:
        value = check()
        if value:
            return value
        assert time.monotonic() < deadline, f"timed out waiting for {what}"
        time.sleep(0.2)


def finished_operation(wire: Wire, operation_id: str):
    snapshot = ok(wire.call("operation.get", {"operationId": operation_id}))
    return snapshot if snapshot["status"] not in ("running", "cancel_requested") else None


def finished_audit(wire: Wire, aid: str):
    snapshot = ok(wire.call("audit.get", {"auditId": aid}))
    return snapshot if snapshot["status"] in TERMINAL else None


def decide(wire: Wire, params: dict, request_id: str) -> dict:
    """Prepare then commit one decision over the wire, as Duke does. Returns the committed entry."""
    review = ok(wire.call("decision.prepare", {**params, "requestId": request_id}))
    return ok(wire.call("decision.commit", {"token": review["token"], "requestId": request_id}))[
        "entry"
    ]


def decide_unresolved(wire: Wire, aid: str) -> None:
    """Leave every rule of the completed run aid unresolved, which counts as decided for Run Again."""
    for rule in ok(wire.call("audit.result", {"auditId": aid}))["rules"]:
        decide(
            wire,
            {
                "kind": "rule.decision",
                "auditId": aid,
                "obligationId": rule["obligationId"],
                "action": "unresolved",
            },
            f"rule-{aid[:8]}-{rule['obligationId']}",
        )


def prompts_of(prompts: Path, aid: str) -> list[str]:
    """The prompts the agent got while it ran audit aid, which runs in its own directory named for the audit."""
    rows = (
        [json.loads(line) for line in prompts.read_text().splitlines()] if prompts.exists() else []
    )
    return [row["prompt"] for row in rows if f"audit-{aid}" in row["cwd"]]


def test_h3_feedback_answers_and_the_cap_hold_through_the_bridge_and_the_real_audit_child(
    tmp_path, monkeypatch
):
    home, state, prompts = tmp_path / "home", tmp_path / "state", tmp_path / "agent-prompts.jsonl"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))  # this process's git reads a temporary HOME too
    env = {
        "HOME": str(home),
        "TMPDIR": str(tmp_path),
        "LANG": "en_US.UTF-8",
        "PATH": f"{write_fakes(tmp_path, prompts)}{os.pathsep}{os.environ['PATH']}",
    }
    repo = source_repo(tmp_path / "src")
    wire = Wire(state, env, tmp_path)
    try:
        # Workspace, scope and Gate A, over the wire.
        ok(
            wire.call(
                "workspace.create", {"operationId": "ws-1", "repo": str(repo), "template": "rust"}
            )
        )
        created = poll(lambda: finished_operation(wire, "ws-1"), "the workspace")
        assert created["status"] == "completed", created
        wid = created["result"]["workspaceId"]
        assert (
            ok(
                wire.call(
                    "scope.save",
                    {
                        "workspaceId": wid,
                        "summary": SUMMARY,
                        "plan": PLAN,
                        "manifest": manifest(),
                        "requirements": [],
                    },
                )
            )["status"]
            == "saved"
        )
        ok(wire.call("scope.dryRun", {"operationId": "dry-1", "workspaceId": wid}))
        assert (
            poll(lambda: finished_operation(wire, "dry-1"), "the dry run")["status"] == "completed"
        )
        approval = decide(wire, {"kind": "scope.approval", "workspaceId": wid}, "gate-a")
        campaign_id = approval["subjectDigest"]

        # Run 1: the real child runs the real local_command with the fake Codex.
        first = ok(
            wire.call("audit.start", {"auditId": RUN_1, "workspaceId": wid, "backend": "codex"})
        )
        assert (first["campaignId"], first["run"], first["againOf"]) == (campaign_id, 1, None)
        assert poll(lambda: finished_audit(wire, RUN_1), "run 1")["exitCode"] == 0
        result = ok(wire.call("audit.result", {"auditId": RUN_1}))
        assert result["questions"], "run 1 raised no question to answer"
        question = result["questions"][0]
        rule_ids = {rule["obligationId"] for rule in result["rules"]}
        assert rule_ids == {"XCHG-001", "XCHG-002"}
        assert prompts_of(prompts, RUN_1), "the fake Codex was not called for run 1"

        # Suggest a Change on XCHG-002, the other rule unresolved, and an answer to the question.
        suggestion = decide(
            wire,
            {
                "kind": "rule.decision",
                "auditId": RUN_1,
                "obligationId": "XCHG-002",
                "action": "suggest",
                "reason": FEEDBACK,
            },
            "suggest-2",
        )
        decide(
            wire,
            {
                "kind": "rule.decision",
                "auditId": RUN_1,
                "obligationId": "XCHG-001",
                "action": "unresolved",
            },
            "rule-1",
        )
        answer = decide(
            wire,
            {
                "kind": "intent.answers",
                "auditId": RUN_1,
                "questionId": question["questionId"],
                "reason": ANSWER,
            },
            "intent-1",
        )

        # Run 2 is Run Again from run 1, so its owner context holds the suggestion and the answer.
        second = ok(
            wire.call("audit.start", {"auditId": RUN_2, "workspaceId": wid, "againOf": RUN_1})
        )
        assert (second["campaignId"], second["run"], second["againOf"]) == (campaign_id, 2, RUN_1)
        assert poll(lambda: finished_audit(wire, RUN_2), "run 2")["exitCode"] == 0

        # Claim 1: the feedback reaches run 2's agent, attached to XCHG-002's source context. Run 1 had none.
        feedback_field = f'"owner_feedback": {json.dumps([FEEDBACK])}'
        assert any(feedback_field in prompt for prompt in prompts_of(prompts, RUN_2))
        assert not any(FEEDBACK in prompt for prompt in prompts_of(prompts, RUN_1))

        # Claim 3: the answer is in run 2's owner context, and the receipt binds those exact bytes.
        run_2 = state / "audits" / RUN_2
        raw = (run_2 / "owner-context.json").read_bytes()
        receipt = json.loads((run_2 / "receipt.json").read_bytes())
        assert hashlib.sha256(raw).hexdigest() == receipt["ownerContextDigest"]
        context = json.loads(raw)
        assert context["answers"] == [
            {
                "questionId": question["questionId"],
                "question": question["question"],
                "answer": ANSWER,
                "auditId": RUN_1,
                "entryDigest": answer["digest"],
            }
        ]
        assert context["suggestions"] == [
            {"obligationId": "XCHG-002", "feedback": FEEDBACK, "entryDigest": suggestion["digest"]}
        ]

        # Run 2 is decided, so Run Again can start run 3. Run 3 is decided too, so only the cap can refuse run 4.
        decide_unresolved(wire, RUN_2)
        third = ok(
            wire.call("audit.start", {"auditId": RUN_3, "workspaceId": wid, "againOf": RUN_2})
        )
        assert (third["run"], third["againOf"], third["campaignId"]) == (3, RUN_2, campaign_id)
        assert poll(lambda: finished_audit(wire, RUN_3), "run 3")["exitCode"] == 0
        decide_unresolved(wire, RUN_3)

        # Claim 2: with three completed runs, the next Run Again is refused by the bridge and writes nothing.
        refusal = wire.call("audit.start", {"auditId": RUN_4, "workspaceId": wid, "againOf": RUN_3})
        assert refusal["error"] == {"code": "conflict", "message": CAP_MESSAGE}
        assert not (state / "audits" / RUN_4).exists()
        campaign = ok(wire.call("campaign.get", {"campaignId": campaign_id}))
        assert [(run["auditId"], run["run"]) for run in campaign["runs"]] == [
            (RUN_1, 1),
            (RUN_2, 2),
            (RUN_3, 3),
        ]
        assert campaign["stop"] == {"reason": "run_cap", "detail": "Three runs reached."}
        assert campaign["again"] == {"allowed": False, "from": RUN_3, "detail": CAP_MESSAGE}
    finally:
        exit_code = wire.close()
    assert exit_code == 0
