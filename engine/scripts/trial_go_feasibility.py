"""Measure advisory synthetic scheduler calls or a fixed public offline probe."""

import argparse
import hashlib
import json
import subprocess
import tempfile
import time
from pathlib import Path

from trial_unittests import git

REV = "0921b84b53e3184a1867481bf1e1a22f5a059b5c"
TREE = "1badb86310a3b7beceb5922d48408237bc3236390472f0b7f8c86fab19d16f87"
SOURCE = """package scheduler
import "errors"

var errBusy = errors.New("slot already booked")

type calendar struct {
    slots []int
}

func (c *calendar) book(slot int) error {
    for _, taken := range c.slots {
        if taken == slot {
            return errBusy
        }
    }
    c.slots = append(c.slots, slot)
    return nil
}
"""


def scheduler(role):
    def book(slot, busy):
        return dict(
            kind="call",
            call=dict(
                kind="method", receiver="c", receiver_type="calendar", pointer=False, method="book"
            ),
            args=[dict(kind="int", ty="int", value=str(slot))],
            returns=[
                dict(
                    save=None,
                    expect=dict(kind="error_is", sentinel="errBusy")
                    if busy
                    else dict(kind="error_nil"),
                )
            ],
        )

    return dict(
        package="scheduler",
        steps=[
            dict(kind="bind", name="c", value=dict(kind="struct", ty="calendar", fields={})),
            book(3, False),
            book(5 if role == "witness" else 3, role == "body"),
        ],
    )


def iceberg(role):
    return dict(
        package="iceberg",
        steps=[
            dict(
                kind="call",
                call=dict(kind="function", name="optOrReq"),
                args=[dict(kind="bool", value=role != "witness")],
                returns=[
                    dict(
                        save=None,
                        expect=dict(
                            kind="equal",
                            value=dict(
                                kind="string", value="required" if role == "body" else "optional"
                            ),
                        ),
                    )
                ],
            )
        ],
    )


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def main():
    if not __debug__:
        raise RuntimeError("require assertions")
    p = argparse.ArgumentParser()
    p.add_argument("--cli", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument(
        "--iceberg",
        type=Path,
        help="public v0.1.0 development checkout instead of the synthetic scheduler",
    )
    p.add_argument("--image", required=True)
    args = p.parse_args()
    args.output.mkdir(mode=0o700)
    image = args.image
    cli = args.cli.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        if args.iceberg:
            repo = args.iceberg.resolve()
            revision, tree, subject, trace = REV, TREE, "optOrReq", iceberg
        else:
            repo = Path(tmp)
            git(repo, "init", "--quiet")
            (repo / "go.mod").write_text("module fixture.invalid/scheduler\n\ngo 1.24\n")
            (repo / "calendar.go").write_text(SOURCE)
            git(repo, "add", "go.mod", "calendar.go")
            git(repo, "commit", "--quiet", "-m", "Synthetic scheduler development")
            revision = git(repo, "rev-parse", "HEAD")
            tree = digest(
                "".join(
                    f"100644 {digest((repo / name).read_bytes())} {name}\n"
                    for name in ["calendar.go", "go.mod"]
                ).encode()
            )
            subject, trace = "calendar.book", scheduler
        payload = json.dumps(
            dict(
                directory="",
                subject=subject,
                toolchain="go1.27.4",
                body=trace("body"),
                witness=trace("witness"),
                control=trace("control"),
                control_step=0 if args.iceberg else 2,
                control_mismatch="value mismatch" if args.iceberg else "expected nil error",
            )
        ).encode()
        (args.output / "trace.json").write_bytes(payload)
        common = ["--repo", str(repo), "--revision", revision]
        for attempt in range(1 if args.iceberg else 2):
            start = time.monotonic()
            inspected = json.loads(
                subprocess.check_output([cli, "inspect-go", *common], timeout=45)
            )
            assert inspected["runner_executed"] is False
            assert (
                inspected["snapshot"] == tree
                and inspected["revision"] == revision
                and subject in inspected["operations"]
            )
            mark = time.monotonic()
            r = subprocess.run(
                [
                    cli,
                    "observe-go",
                    *common,
                    "--snapshot-sha256",
                    tree,
                    "--image",
                    image,
                    "--input-sha256",
                    digest(payload),
                ],
                input=payload,
                capture_output=True,
                timeout=360,
            )
            duration = time.monotonic() - mark
            result = json.loads(r.stdout or r.stderr)
            (args.output / f"{attempt}.json").write_bytes(r.stdout or r.stderr)
            print(
                json.dumps(
                    dict(
                        attempt=attempt,
                        inspect=mark - start,
                        observe=duration,
                        returncode=r.returncode,
                        revision=revision,
                        snapshot=tree,
                        cli=digest(cli.read_bytes()),
                        image=image,
                    )
                ),
                flush=True,
            )
            if args.iceberg and r.returncode:
                assert not r.stdout and result["status"] == "incomplete"
                print("HELD", str(result)[:400])
                raise SystemExit(2)
            assert not r.returncode, "scheduler did not complete"
            assert (
                result["revision"] == revision
                and result["snapshot"] == tree
                and result["reviewed_input_sha256"] == digest(payload)
            )
            receipt = result["receipt"]
            assert (
                receipt["outcome"] == "passed"
                and receipt["control_outcome"] == "failed"
                and receipt["witness_reached"] is True
            )
            assert result["permitted_to_block"] is result["permitted_to_publish"] is False
            assert [role["role"] for role in result["evidence"]["roles"]] == [
                "body",
                "witness",
                "control",
            ]
            for role in result["evidence"]["roles"]:
                lines = role["stderr"].splitlines()
                metrics = lines[-1].split(" ") if lines else []
                details = {}
                if len(metrics) == 5 and metrics[0] == "hypertrial_resources":
                    _, start, end, peak, scratch = metrics
                    if peak.isdecimal():
                        details["sampled_peak_bytes"] = int(peak)
                    if scratch.isdecimal():
                        details["final_scratch_kib"] = int(scratch)
                    if start and end:
                        details["build_seconds"] = round(float(end) - float(start), 2)
                coverage = [
                    line
                    for line in role["stdout"].split("coverage_begin\n")[-1].splitlines()
                    if subject.split(".")[-1] in line
                ][:3]
                print(
                    json.dumps(
                        dict(
                            role=role["role"],
                            duration_ms=role["duration_ms"],
                            coverage=coverage,
                            **details,
                        )
                    ),
                    flush=True,
                )


if __name__ == "__main__":
    main()
