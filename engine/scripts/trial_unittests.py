"""Development check for the observe-tests CLI with isolated synthetic target execution."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path

SOURCE = """import unittest

class QueueTest(unittest.TestCase):
    def test_capacity(self):
        self.assertEqual(1, 1)

    def test_failure(self):
        self.assertEqual(1, 2)

    @unittest.skip("unsupported service")
    def test_skipped(self):
        pass
"""


def git(repo, *args):
    return subprocess.check_output(
        [
            "git",
            "-C",
            str(repo),
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            *args,
        ],
        text=True,
    ).strip()


def main():
    if not __debug__:
        raise RuntimeError("assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--image", required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="synthetic-queue-") as temp:
        repo = Path(temp)
        target = repo / "test_queue.py"
        target.write_text(SOURCE)
        git(repo, "init", "--quiet")
        git(repo, "add", "test_queue.py")
        git(repo, "commit", "--quiet", "-m", "Queue checks")
        revision = git(repo, "rev-parse", "HEAD")
        # The local file deliberately disagrees with the pinned commit.
        target.write_text('raise RuntimeError("uncommitted edit")')
        original = target.read_bytes()

        def run(*tests):
            return subprocess.run(
                [
                    str(args.cli.resolve()),
                    "observe-tests",
                    "--repo",
                    str(repo),
                    "--revision",
                    revision,
                    "--image",
                    args.image,
                    *tests,
                ],
                capture_output=True,
                text=True,
                timeout=180,
                check=False,
            )

        good = "test_queue.QueueTest.test_capacity"
        bad = "test_queue.QueueTest.test_failure"
        combined = run(good, bad)
        assert combined.returncode == 0, combined.stderr[:500]
        data = json.loads(combined.stdout)
        assert data["revision"] == revision
        assert data["permitted_to_block"] is False
        assert data["corroborates_claim"] is False
        assert data["status"] == "observed"
        assert [test["outcome"] for test in data["evidence"]["tests"]] == ["passed", "failed"]
        for cases in [
            [good, good],
            [],
            ["test_queue.QueueTest.test_skipped"],
            ["test_queue.QueueTest.absent"],
        ]:
            rejected = run(*cases)
            assert rejected.returncode != 0 and not rejected.stdout
            assert json.loads(rejected.stderr)["status"] == "incomplete"
        assert target.read_bytes() == original
        print(
            "PASS pinned commit, existing pass and failure, duplicate, zero, skip and missing cases"
        )


if __name__ == "__main__":
    main()
