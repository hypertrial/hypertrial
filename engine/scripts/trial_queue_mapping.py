"""Exercise the controlled Python, Go and Lean queue mapping in the isolated runner."""

import argparse
import hashlib
import json
import subprocess
from pathlib import Path


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    if not __debug__:
        raise RuntimeError("assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--python-image", required=True)
    parser.add_argument("--go-image", required=True)
    parser.add_argument("--lean-image", required=True)
    args = parser.parse_args()

    def run(*command, ok=True, timeout=900):
        result = subprocess.run(
            [str(args.cli.resolve()), *command], capture_output=True, timeout=timeout, check=False
        )
        if ok:
            assert result.returncode == 0, result.stderr[:800]
            return json.loads(result.stdout)
        assert result.returncode != 0 and not result.stdout
        return json.loads(result.stderr)

    bad = run(
        "queue-mapping",
        "--python",
        "python:latest",
        "--go",
        args.go_image,
        "--lean",
        args.lean_image,
        ok=False,
    )
    assert bad["status"] == "incomplete" and "python" not in bad
    describe = run("queue-proof", "describe")
    bad_model = run(
        "queue-proof",
        "check",
        "--model",
        describe["model_sha256"],
        "--challenge",
        describe["challenge_sha256"],
        "--proof",
        describe["proof_sha256"],
        "--image",
        args.lean_image,
        "--capacity",
        "2",
        "--sizes",
        "1,2,3",
        ok=False,
    )
    assert bad_model["status"] == "incomplete"
    result = run(
        "queue-mapping",
        "--python",
        args.python_image,
        "--go",
        args.go_image,
        "--lean",
        args.lean_image,
    )
    assert result["status"] == "observed"
    assert result["capacity"] == 2 and result["sizes"] == [1, 2, 2]
    assert [t["outcome"] for t in result["python"]["evidence"]["tests"]] == [
        "passed",
        "failed",
        "passed",
    ]
    assert result["python"]["evidence"]["snapshot_digest"] == result["python"]["snapshot"]
    go = result["go"]
    assert go["evidence"]["body_outcome"] == "passed"
    assert go["receipt"]["control_outcome"] == "failed"
    assert go["receipt"]["witness_reached"] is True
    assert go["evidence"]["snapshot_digest"] == go["snapshot"]
    proof = result["lean"]
    assert proof["model_sha256"] == describe["model_sha256"]
    assert proof["challenge_sha256"] == describe["challenge_sha256"]
    assert proof["receipt"]["pins"]["trace"] == digest(b"[2,[1,2,2]]")
    assert proof["receipt"]["outcome"] == "passed"
    assert proof["receipt"]["control_outcome"] == "failed"
    assert all(
        result[field] is False
        for field in (
            "owner_accepted",
            "implementation_verified",
            "permitted_to_block",
            "permitted_to_publish",
        )
    )
    print("PASS fixed Python and Go observations match the Lean transition and retain controls")
    print(json.dumps(result, separators=(",", ":")))


if __name__ == "__main__":
    main()
