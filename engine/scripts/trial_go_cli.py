"""Exercise pinned Go observations on two synthetic commits in the runner VM."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from pathlib import Path

from trial_unittests import git

FIXTURE = Path(__file__).resolve().parents[1] / "crates/adapters/go/fixture"


def trace(role):
    def number(n):
        return dict(kind="int", ty="int", value=str(n))

    def put(n, expect):
        return dict(
            kind="call",
            call=dict(
                kind="method", receiver="q", receiver_type="queue", pointer=False, method="put"
            ),
            args=[number(n)],
            returns=[dict(save=None, expect=expect)],
        )

    steps = [
        dict(
            kind="bind",
            name="q",
            value=dict(kind="struct", ty="queue", fields=dict(limit=number(1))),
        ),
        put(7, dict(kind="error_nil")),
    ]
    if role != "witness":
        expect = (
            dict(kind="error_is", sentinel="errFull") if role == "body" else dict(kind="error_nil")
        )
        steps.append(put(9, expect))
    steps.append(
        dict(
            kind="assert",
            actual=dict(kind="field", name="q", field="items"),
            expected=dict(
                kind="slice", element=dict(kind="scalar", value="int"), items=[number(7)]
            ),
        )
    )
    return dict(package="queue", steps=steps)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    if not __debug__:
        raise RuntimeError("assertions must be enabled")
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--cli", type=Path, required=True)
    p.add_argument("--image", required=True)
    args = p.parse_args()
    with tempfile.TemporaryDirectory(prefix="synthetic-go-queue-") as tmp:
        repo = Path(tmp)
        git(repo, "init", "--quiet")
        for name in ["go.mod", "queue.go"]:
            (repo / name).write_bytes((FIXTURE / name).read_bytes())
        target = repo / "queue.go"
        source = target.read_text()
        reviewed = json.dumps(
            dict(
                subject="queue.put",
                toolchain="go1.27.4",
                control_step=2,
                control_mismatch="expected nil error",
                body=trace("body"),
                witness=trace("witness"),
                control=trace("control"),
            )
        ).encode()
        for outcome in ["passed", "failed"]:
            if outcome == "failed":
                target.write_text(source.replace("return errFull", 'return errors.New("wrong")'))
            git(repo, "add", "queue.go", "go.mod")
            git(repo, "commit", "--quiet", "-m", "Synthetic queue")
            rev = git(repo, "rev-parse", "HEAD")
            manifest = "".join(
                f"100644 {digest((repo / name).read_bytes())} {name}\n"
                for name in ["go.mod", "queue.go"]
            )
            tree = digest(manifest.encode())
            target.write_text("intentionally uncommitted edit\n")
            inspected = json.loads(
                subprocess.check_output(
                    [str(args.cli.resolve()), "inspect-go", "--repo", str(repo), "--revision", rev],
                    timeout=30,
                )
            )
            assert inspected["snapshot"] == tree
            assert inspected["revision"] == rev

            def run(payload, snapshot=tree, revision=rev):
                return subprocess.run(
                    [
                        str(args.cli.resolve()),
                        "observe-go",
                        "--repo",
                        str(repo),
                        "--revision",
                        revision,
                        "--snapshot-sha256",
                        snapshot,
                        "--image",
                        args.image,
                        "--input-sha256",
                        digest(reviewed),
                    ],
                    input=payload,
                    capture_output=True,
                    timeout=360,
                    check=False,
                )

            for invalid in [run(reviewed + b" "), run(reviewed, "0" * 64)]:
                assert invalid.returncode != 0 and not invalid.stdout
                assert json.loads(invalid.stderr)["status"] == "incomplete"
            result = run(reviewed)
            assert result.returncode == 0, result.stderr[:600]
            data = json.loads(result.stdout)
            assert data["revision"] == rev and data["snapshot"] == tree
            assert data["reviewed_input_sha256"] == digest(reviewed)
            receipt = data["receipt"]
            assert receipt["backend"] == "go/1" and receipt["outcome"] == outcome
            assert receipt["control_outcome"] == "failed" and receipt["witness_reached"] is True
            assert receipt["freshness"] == "unassessed"
            assert data["permitted_to_block"] is False and data["permitted_to_publish"] is False
            assert data["corroborates_claim"] is False
            assert len(data["evidence"]["roles"]) == 3
            if outcome == "failed":
                assert data["evidence"]["body_mismatch"]["step"] == 2
            assert target.read_text() == "intentionally uncommitted edit\n"
            print(
                f"PASS synthetic Go body {outcome}, control failed, witness reached, pins checked",
                flush=True,
            )


if __name__ == "__main__":
    main()
