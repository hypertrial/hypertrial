"""Check a fixed Lean model on valid and invalid traces using only the isolated runner."""

import argparse
import hashlib
import json
import subprocess
from pathlib import Path


def sha(data):
    return hashlib.sha256(data).hexdigest()


def main():
    if not __debug__:
        raise RuntimeError("assertions must be enabled")
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--cli", type=Path, required=True)
    p.add_argument("--image", required=True)
    args = p.parse_args()
    sources = Path(__file__).resolve().parents[1] / "crates/adapters/src/lean"

    def run(*argv, ok=True):
        r = subprocess.run(
            [str(args.cli.resolve()), "queue-proof", *argv],
            capture_output=True,
            timeout=420,
            check=False,
        )
        if ok:
            assert r.returncode == 0, r.stderr[:500]
            d = json.loads(r.stdout)
        else:
            assert r.returncode != 0 and not r.stdout
            d = json.loads(r.stderr)
            assert d["status"] == "incomplete"
            assert "receipt" not in d
        assert d["model_calls"] == 0
        for field in (
            "owner_accepted",
            "implementation_verified",
            "permitted_to_block",
            "permitted_to_publish",
        ):
            assert d[field] is False
        return d

    desc = run("describe")
    assert desc["model_source"].encode() == (sources / "Queue.lean").read_bytes()
    assert desc["challenge"].startswith(desc["model_source"])
    for field, key in [
        ("model_source", "model"),
        ("challenge", "challenge"),
        ("proof_script", "proof"),
    ]:
        assert sha(desc[field].encode()) == desc[key + "_sha256"]
    for name in ("Parser", "Audit", "Exporter"):
        assert sha((sources / (name + ".lean")).read_bytes()) == desc["tool_sha256"][name.lower()]
    flags = [
        "check",
        "--model",
        desc["model_sha256"],
        "--challenge",
        desc["challenge_sha256"],
        "--proof",
        desc["proof_sha256"],
        "--image",
        args.image,
        "--capacity",
        "2",
        "--sizes",
        "1,2,2",
    ]
    for index in [2, 4, 6]:
        changed = flags.copy()
        changed[index] = "0" * 64
        run(*changed, ok=False)
    print(
        "PASS independently pinned model, challenge, script and tools. Altered digests refused",
        flush=True,
    )
    run(*flags[:-1], "1,2,3", ok=False)
    print("PASS invalid size after the queue is full refused", flush=True)
    observed = run(*flags)
    receipt = observed["receipt"]
    evidence = observed["evidence"]
    assert receipt["artifact"] == "model" and receipt["method"] == "proof"
    assert receipt["outcome"] == "passed" and receipt["control_outcome"] == "failed"
    assert receipt["witness_reached"] is True and receipt["correspondence"] == "unknown"
    assert receipt["freshness"] == "unassessed" and evidence["implementation_verified"] is False
    assert receipt["pins"]["image"] == args.image == evidence["image"]
    for field in ["model", "challenge"]:
        assert desc[field + "_sha256"] == receipt["pins"][field] == evidence[field]
    assert len(evidence["steps"]) == 13
    print("PASS 13 isolated stages, model proof only, implementation correspondence unknown")
    print(json.dumps(observed, separators=(",", ":")))


if __name__ == "__main__":
    main()
