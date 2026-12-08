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
    # The python template copies pyproject.toml and uv.lock and runs `uv sync --locked`, so the lock must match.
    (source / "pyproject.toml").write_text(
        '[project]\nname = "demo"\nversion = "0.1.0"\nrequires-python = ">=3.10"\ndependencies = []\n')
    (source / "uv.lock").write_text(
        'version = 1\nrevision = 3\nrequires-python = ">=3.10"\n\n[[package]]\nname = "demo"\n'
        'version = "0.1.0"\nsource = { virtual = "." }\n')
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
