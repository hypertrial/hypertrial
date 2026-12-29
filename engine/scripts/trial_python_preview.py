"""Exercise the local Python preview serially using its public CLI.

This opt-in trial creates a synthetic Git repository and private evidence in a
new output directory. Target code runs only through the configured runner.
"""

import argparse
import json
import os
import shutil
import subprocess
from pathlib import Path

TEST = "test_queue.QueueTests.test_rejects_full_queue"
LABEL = "Observation from an unapproved draft"
EXAMPLE = Path(__file__).resolve().parents[1] / "examples" / "python-queue"


def command(label, args, *, cwd, env, output, success=True):
    result = subprocess.run(
        [str(arg) for arg in args], cwd=cwd, env=env, capture_output=True, timeout=600, check=False
    )
    (output / f"{label}.stdout").write_bytes(result.stdout)
    (output / f"{label}.stderr").write_bytes(result.stderr)
    if (result.returncode == 0) != success:
        raise RuntimeError(f"{label}: unexpected exit {result.returncode}, see {output}")
    return result


def main():
    if not __debug__:
        raise RuntimeError("Python assertions must be enabled for this trial")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--image", required=True, help="locally built Python image ID")
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    repo = output / "repository"
    app = output / "application"
    env = os.environ.copy()
    env["HYPERTRIAL_PREVIEW_HOME"] = str(app)
    command("create", ["sh", EXAMPLE / "create.sh", repo], cwd=output, env=env, output=output)

    def cli_call(label, *arguments, success=True, environment=env, directory=repo):
        result = command(
            label, [cli, *arguments], cwd=directory, env=environment, output=output, success=success
        )
        return json.loads(result.stdout) if result.returncode == 0 else None

    def git(label, *arguments):
        return (
            command(label, ["git", *arguments], cwd=repo, env=env, output=output)
            .stdout.decode()
            .strip()
        )

    init_args = ["init", "--draft", "behavior.json", "--image", args.image, "--unittest", TEST]
    assert cli_call("init", *init_args)["initialized"] is True
    cli_call("duplicate-init", *init_args, success=False)
    cli_call("before-first-review", "review", "--stored", success=False)
    demo = cli_call("demo", "demo")
    assert demo["format"] == "hypertrial-preview-demo/1"
    assert demo["label"] == LABEL
    assert "Prerecorded" in demo["walkthrough"]

    reviews = []
    for index, name in enumerate("ABC"):
        if index:
            git(f"switch-{name}", "switch", "--quiet", "--detach", f"example~{2 - index}")
        review = cli_call(f"review-{name}", "review")
        stored = cli_call(f"stored-{name}", "review", "--stored")
        assert review["network"] == stored["network"]
        assert review["revision"] == git(f"revision-{name}", "rev-parse", "HEAD")
        assert review["preview"] is True and review["owner_session"] is False
        assert review["permitted_to_block"] is False
        assert "incomplete_update" in review["holds"]
        history = review["data"]["observation_history"]
        assert history == stored["data"]["observation_history"]
        assert len(history) == index + 1
        item = history[-1]["observation"]
        assert item["label"] == LABEL
        assert item["outcome"] == ["passed", "failed", "passed"][index]
        assert item["comparison"] == ["baseline", "changed", "repaired"][index]
        assert item["tests"] == [{"id": TEST, "outcome": "passed"}]
        assert item["control_outcome"] == "failed" and item["witness_reached"] is True
        for flag in (
            "owner_approved",
            "independently_confirmed",
            "permitted_to_block",
            "permitted_to_publish",
        ):
            assert item[flag] is False
        recorded = demo["history"][index]
        assert recorded["revision"] == review["revision"]
        assert recorded["outcome"] == item["outcome"]
        assert recorded["comparison"] == item["comparison"]
        assert recorded["tests"] == item["tests"]
        if index == 1:
            assert item["difference"] == {"expected": "1", "observed": "2"}
            assert recorded["expected"] == 1 and recorded["observed"] == 2
        reviews.append(review)
        if index == 0:
            git("skip-to-C", "switch", "--quiet", "--detach", "example")
            cli_call("skip-parent", "review", success=False)
            git("back-to-A", "switch", "--quiet", "--detach", "example~2")
            source = repo / "waiting_queue" / "__init__.py"
            original = source.read_bytes()
            try:
                source.write_bytes(original + b"\n# local edit\n")
                dirty = cli_call("dirty-checkout", "review", "--stored")
                assert dirty["network"] == review["network"]
                assert dirty["data"]["observation_history"] == history
            finally:
                source.write_bytes(original)

    # Idempotent reads and repeated review retain the original evidence.
    repeated = cli_call("repeat", "review")
    assert repeated["network"] == reviews[-1]["network"]
    assert repeated["data"]["observation_history"] == reviews[-1]["data"]["observation_history"]

    # A different checkout cannot silently use the first checkout's state.
    other = output / "other-repository"
    command(
        "create-other", ["sh", EXAMPLE / "create.sh", other], cwd=output, env=env, output=output
    )
    cli_call("wrong-checkout", "review", "--stored", success=False, directory=other)

    # Damage a copied log and prove that its review is held. Preserve the real history.
    damaged = output / "damaged-application"
    shutil.copytree(app, damaged)
    broken_env = dict(env, HYPERTRIAL_PREVIEW_HOME=str(damaged))
    digest = reviews[-1]["data"]["observation_history"][1]["observation"]["log_sha256"]
    logs = list(damaged.glob(f"projects/*/state/targets/preview/logs/{digest[:2]}/{digest}.log"))
    assert len(logs) == 1
    logs[0].chmod(0o600)
    logs[0].write_bytes(b"corrupt evidence\n")
    cli_call("damaged-log", "review", "--stored", success=False, environment=broken_env)
    cli_call("damaged-review", "review", success=False, environment=broken_env)
    cli_call("abandon", *init_args[:1], "--abandon", *init_args[1:], environment=broken_env)
    assert len(list((damaged / "projects").glob("abandoned-*"))) == 1
    cli_call("after-abandon", "review", "--stored", success=False, environment=broken_env)
    assert (
        cli_call("intact-after-damage", "review", "--stored")["network"] == reviews[-1]["network"]
    )
    print(f"A/B/C trial and recovery checks passed. Evidence retained at {output}")


if __name__ == "__main__":
    main()
