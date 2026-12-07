import subprocess
from pathlib import Path

import pytest

from mentat import workspace


def git(repo, *args):
    identity = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"]
    return subprocess.run(
        ["git", "-C", str(repo), *identity, *args], check=True, capture_output=True, text=True
    ).stdout.strip()


@pytest.mark.docker
def test_create_builds_and_pins_a_real_runner_image(tmp_path):
    source = tmp_path / "src"
    source.mkdir()
    git(source, "init", "-q", "-b", "main")
    (source / "app.py").write_text("print('hi')\n")
    git(source, "add", "-A")
    git(source, "commit", "-qm", "initial")
    state = tmp_path / "state"

    result = workspace.create(state, source, "python")

    copy = Path(result["copy"])
    assert result["imageId"].startswith("sha256:")
    assert git(copy, "remote") == ""
    assert git(copy, "rev-parse", "--abbrev-ref", "HEAD") == "mentat-coverage"
    assert git(copy, "log", "--format=%s", "mentat-coverage").splitlines()[:2] == [
        "Pin runner image",
        "Mentat workspace configuration",
    ]
    state_view = workspace.get(state, result["workspaceId"])
    assert state_view["clean"] is True
    assert state_view["imageId"] == result["imageId"]
    assert state_view["head"] == result["head"]
