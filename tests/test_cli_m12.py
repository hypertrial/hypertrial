"""The M12 CLI: the Notion token in the Keychain and the Claims Spec commands, over the fake security and fake Notion."""

import json

import pytest
from helpers import commit
from typer.testing import CliRunner

from mentat import claims, claims_notion, cli

pytest_plugins = ["test_project", "fake_notion"]
runner = CliRunner()
TOKEN = "ntn_0123456789abcdefABCDEFQ7vX"  # its last four are Q7vX
PAGE = "3a1f0c5e-9b7d-4e2a-8f6c-1b0d9e8a7f65"
SEED = f"Unrelated content\n\n---\n\n{claims_notion._START}\n\n{claims_notion._END}\n\nOther notes\n\n---"
LOCAL_STALE = "missing or stale .mentat/claims.md; run mentat claims render"


@pytest.fixture
def spec_base(project_repo):
    """The fixture repo with its Claims Spec committed at base, so the committed copy is in sync."""
    repo, _, _ = project_repo
    claims.write_claims(repo)
    return repo, commit(repo, "add claims")


def run(*args, input=None):
    return runner.invoke(cli.app, list(args), input=input)


def calls(log):
    return [json.loads(line) for line in log.read_text().splitlines()]


def test_settings_notion_token_set_reads_stdin_and_keeps_the_token_out_of_argv(fake_security):
    result = run("settings", "notion-token", "set", input=f"{TOKEN}\n")
    assert result.exit_code == 0, result.output
    assert json.loads(result.output) == {"set": True, "last4": "Q7vX"}
    log = calls(fake_security)
    assert all(TOKEN not in " ".join(call["argv"]) for call in log)
    assert any(TOKEN in (call["stdin"] or "") for call in log)


def test_settings_notion_token_refuses_a_bad_token_without_echoing_it(fake_security):
    result = run("settings", "notion-token", "set", input="ntn_short\n")
    assert result.exit_code == 2
    assert "The token must be ntn_ or secret_" in result.output
    assert "ntn_short" not in result.output


def test_settings_notion_token_status_and_clear(fake_security):
    unset = {"set": False, "last4": None}
    assert json.loads(run("settings", "notion-token", "status").output) == unset
    run("settings", "notion-token", "set", input=f"{TOKEN}\n")
    assert json.loads(run("settings", "notion-token", "status").output) == {
        "set": True,
        "last4": "Q7vX",
    }
    assert json.loads(run("settings", "notion-token", "clear").output) == unset
    assert json.loads(run("settings", "notion-token", "clear").output) == unset
    assert json.loads(run("settings", "notion-token", "status").output) == unset


def test_the_environment_token_is_ignored_and_an_unset_keychain_is_refused(
    spec_base, fake_security, fake_notion, monkeypatch
):
    repo, base = spec_base
    fake_notion.pages[PAGE] = SEED
    monkeypatch.setenv("MENTAT_NOTION_TOKEN", TOKEN)
    result = run("claims", "check", "--repo", str(repo), "--base", base, "--notion", PAGE)
    assert result.exit_code == 2
    assert "Set the Notion token in Setup or with mentat settings notion-token set" in result.output
    assert fake_notion.requests == []


def test_claims_publish_and_check_use_the_keychain_token(spec_base, fake_security, fake_notion):
    repo, base = spec_base
    fake_notion.pages[PAGE] = SEED
    assert run("settings", "notion-token", "set", input=f"{TOKEN}\n").exit_code == 0

    published = run(
        "claims", "publish", "--repo", str(repo), "--base", base, "--notion", PAGE, "--json"
    )
    assert published.exit_code == 0, published.output
    assert json.loads(published.output)["status"] == "pass"
    assert [request["method"] for request in fake_notion.requests] == ["GET", "PATCH", "GET"]
    assert {request["authorization"] for request in fake_notion.requests} == {f"Bearer {TOKEN}"}

    checked = run(
        "claims", "check", "--repo", str(repo), "--base", base, "--notion", PAGE, "--json"
    )
    assert checked.exit_code == 0, checked.output
    assert json.loads(checked.output)["detail"] == "Notion Claims Spec is in sync"


def test_a_local_violation_names_the_render_step_and_never_reads_the_token(
    project_repo, fake_security, fake_notion
):
    repo, stale, _ = project_repo  # the base has no committed Claims Spec
    fake_notion.pages[PAGE] = SEED
    result = run(
        "claims", "check", "--repo", str(repo), "--base", stale, "--notion", PAGE, "--json"
    )
    assert result.exit_code == 1
    assert json.loads(result.output)["detail"] == LOCAL_STALE
    assert fake_notion.requests == []
    assert not fake_security.exists()


def test_a_local_check_without_notion_needs_no_token(spec_base, fake_security):
    repo, base = spec_base
    result = run("claims", "check", "--repo", str(repo), "--base", base, "--json")
    assert result.exit_code == 0, result.output
    assert json.loads(result.output)["status"] == "pass"
    assert not fake_security.exists()


def test_notion_check_needs_a_base(spec_base, fake_security):
    repo, _ = spec_base
    result = run("claims", "check", "--repo", str(repo), "--notion", PAGE)
    assert result.exit_code == 2
    assert "require --base" in result.output


def test_claims_render_with_base_prints_the_result_and_leaves_the_working_tree(spec_base):
    repo, base = spec_base
    working = repo / ".mentat/claims.md"
    working.write_text("uncommitted edit")
    result = run("claims", "render", "--repo", str(repo), "--base", base)
    assert result.exit_code == 0, result.output
    rendered = json.loads(result.output)
    assert rendered["base"] == base and rendered["inSync"] is True and rendered["claims"] == 1
    assert working.read_text() == "uncommitted edit"

    assert run("claims", "render", "--repo", str(repo)).exit_code == 0
    assert working.read_bytes() == rendered["markdown"].encode()
