"""Observe a public waiting-queue development change with no model calls.

Run serially in the approved isolated runner with a pinned image containing pytest.
"""

import argparse
import hashlib
import json
import subprocess
from pathlib import Path

# The public change removes written contract and rule references while retaining
# the queue implementation and its ordinary integration tests.
BASE = "fe32fac0f29d7274a3be9a0229bb3281ccc5d4e1"
CHANGE = "246b8b2f94f7004707a42582b1560eba41178ea7"
TEST = (
    "tests/integration/test_public_api.py::test_producer_consumer_interleaving_keeps_arrival_order"
)


def step(operation, args, returns):
    return {
        "call": {"operation": operation, "args": args},
        "expect": {"returns": returns},
        "observations": [],
    }


def draft():
    def steps(expected):
        return [
            step("waiting_queue.WaitingQueue.__init__", [2], None),
            step("waiting_queue.WaitingQueue.enqueue", ["first"], None),
            step("waiting_queue.WaitingQueue.enqueue", ["second"], None),
            step("waiting_queue.WaitingQueue.dequeue", [], expected),
        ]

    return {
        "format": "hypertrial-agent-draft/1",
        "package": "waiting_queue",
        "subject": "waiting_queue.queue.WaitingQueue.dequeue",
        "condition": "two items were enqueued in order",
        "guarantee": "dequeue returns the first item",
        "body": {"steps": steps("first")},
        "failing_control": {"steps": steps("second")},
        "witness": {"steps": steps("first")},
    }


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def main():
    if not __debug__:
        raise RuntimeError("Python assertions must be enabled for this trial")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    repo, cli = args.repo.resolve(), args.cli.resolve()
    base = git(repo, "rev-parse", BASE + "^{commit}")
    change = git(repo, "rev-parse", CHANGE + "^{commit}")
    assert git(repo, "rev-parse", change + "^1") == base
    original = git(repo, "status", "--porcelain=v1")
    payload = json.dumps(draft(), separators=(",", ":")).encode()
    sha = hashlib.sha256(payload).hexdigest()
    args.output.mkdir(mode=0o700)
    state = args.output.resolve() / "state"
    state.mkdir(mode=0o700)
    previous = None
    for label, rev in [("base", base), ("change", change)]:
        command = [
            str(cli),
            "onboard",
            "--repo",
            str(repo),
            "--revision",
            rev,
            "--image",
            args.image,
            "--input-sha256",
            sha,
            "--state",
            str(state),
            "--target",
            "waiting-queue",
        ]
        if previous is not None:
            command.extend(["--previous", base, previous])
        command.extend(["--pytest", TEST])
        result = subprocess.run(
            command, input=payload, capture_output=True, timeout=600, check=False
        )
        (args.output / f"{label}.stdout.json").write_bytes(result.stdout)
        (args.output / f"{label}.stderr.json").write_bytes(result.stderr)
        if result.returncode != 0:
            raise RuntimeError(
                f"{label} observation incomplete, see {args.output / (label + '.stderr.json')}"
            )
        report = json.loads(result.stdout)
        assert report["revision"] == rev and report["draft_sha256"] == sha
        assert report["existing_tests"]["tests"] == [{"id": TEST, "outcome": "passed"}]
        assert report["result"]["outcome"] == "passed"
        assert report["personal_approval"] is False and report["corroborates_claim"] is False
        assert report["stored"]["hold"] == "incomplete_update"
        network = report["stored"]["network"]
        review = subprocess.run(
            [str(cli), "api", str(state), "waiting-queue", rev, network, "--repo", str(repo)],
            input=json.dumps(
                {"format": "hypertrial-review/1", "operation": "get_guarantees"}
            ).encode(),
            capture_output=True,
            timeout=60,
            check=False,
        )
        (args.output / f"{label}.review.json").write_bytes(review.stdout)
        (args.output / f"{label}.review.stderr.json").write_bytes(review.stderr)
        if review.returncode != 0:
            raise RuntimeError(
                f"{label} review incomplete, see {args.output / (label + '.review.stderr.json')}"
            )
        read = json.loads(review.stdout)
        assert "incomplete_update" in read["holds"]
        assert read["data"]["claims"]["draft-claim"]["personal_approval"] is False
        assert read["data"]["claims"]["draft-claim"]["provenance"] == "agent_draft"
        observed = read["data"]["onboarding"]
        assert observed["draft_sha256"] == sha
        assert observed["existing_tests"] == report["existing_tests"]
        assert observed["receipt"] == report["receipt"]
        assert observed["receipt"]["control_outcome"] == "failed"
        assert read["data"]["claims"]["draft-claim"]["approval_ready"] is False
        trust = read["data"]["trust"]
        for pin in ["adapter_interface", "dependency_lock", "runner_configuration", "source"]:
            node = trust["trusted_base"][f"trace/{pin}/{observed['receipt']['pins'][pin]}"]
            assert node["claims"] == ["draft-claim"] and not node["personally_approved"]
        previous = network
        print(
            f"PASS {label} public commit, existing test, draft and held persisted review",
            flush=True,
        )
    assert git(repo, "status", "--porcelain=v1") == original
    print("The draft networks remain held and unapproved. No owner decision was simulated.")


if __name__ == "__main__":
    main()
