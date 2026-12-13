"""Hosted CI stays lightweight: a core syntax check on every pull request, and Duke's fast checks only when Duke
changes. Full verification runs locally."""

from pathlib import Path

WORKFLOWS = Path(__file__).parents[1] / ".github" / "workflows"


def test_ci_contains_only_the_lightweight_checks():
    assert sorted(path.name for path in WORKFLOWS.iterdir()) == ["ci.yml", "duke.yml"]
    core = (WORKFLOWS / "ci.yml").read_text()
    duke = (WORKFLOWS / "duke.yml").read_text()
    assert "name: Core checks" in core and "name: Duke checks" not in core
    assert "timeout-minutes: 2" in core
    assert "fetch-depth: 2" in core
    assert "compile(" in core and "dont_inherit=True" in core
    assert "git diff --check HEAD^1 HEAD" in core
    assert "name: Duke checks" in duke and "pnpm install --frozen-lockfile" in duke
    assert "test:e2e" not in duke and "smoke" not in duke
    # Duke's checks run only when Duke or the bridge fixture its tests read changes.
    assert "duke/**" in duke and "tests/fixtures/duke-bridge-v3.json" in duke
    for text in (core, duke):
        # Pull requests only, and a newer push cancels the run it replaces.
        assert "pull_request:" in text and "push:" not in text
        assert "cancel-in-progress: true" in text
        assert "contents: read" in text
        assert "persist-credentials: false" in text
        assert "actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803" in text
        for forbidden in ("setup-uv", "uv sync", "pytest", "docker", "curl", "workflow_dispatch"):
            assert forbidden not in text
