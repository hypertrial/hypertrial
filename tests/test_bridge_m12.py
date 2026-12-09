"""The M12 bridge: the Claims Spec methods, the Notion token in the Keychain, and the fixture's M12 examples.

Notion is tests/fake_notion.py and the Keychain is the fake security from conftest. The S1 fixtures come from test_bridge_s1.
"""

import base64
import hashlib
import json

import pytest
import test_bridge_s1 as s1
from helpers import commit
from test_bridge_s1 import FIXTURE, refused, running, same_shape, wait_operation, wire

from mentat import bridge as bridge_module
from mentat import claims, claims_notion, colima, keychain
from mentat.bridge import METHODS, Bridge

pytest_plugins = ["test_project", "fake_notion"]
EXAMPLES = FIXTURE["examples"]
REAL_STATUS = keychain.status  # captured before the S1 fakes replace it
# The S1 fixtures, bound here so that pytest finds them in this module.
api, fakes, home, state = s1.api, s1.fakes, s1.home, s1.state
TOKEN = "ntn_0123456789abcdefABCDEFQ7vX"  # its last four are the fixture's Q7vX
PAGE = "3a1f0c5e-9b7d-4e2a-8f6c-1b0d9e8a7f65"  # the page ID in the fixture's claims results
OTHER_PAGE = "41afbf15-6f89-80a5-854a-c5fc7b82e923"
SEED = f"Unrelated content\n\n---\n\n{claims_notion._START}\n\n{claims_notion._END}\n\nOther notes\n\n---"
UNSET = EXAMPLES["claimsTokenUnsetError"]["error"]["message"]


@pytest.fixture
def keychain_fake(fake_security, monkeypatch):
    """The conftest fake security, with the real status: S1's fakes report the Keychain empty."""
    monkeypatch.setattr(keychain, "status", REAL_STATUS)
    return fake_security


@pytest.fixture
def quiet(monkeypatch):
    """system.status without the real Colima or Codex."""
    monkeypatch.setattr(
        colima, "status", lambda: {"state": "missing", "detail": "x", "next": "start_runner"}
    )
    monkeypatch.setattr(
        bridge_module, "codex_status", lambda: {"ready": False, "next": "install_codex"}
    )
    monkeypatch.setattr(bridge_module, "claude_status", lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"})


@pytest.fixture
def repos(project_repo):
    """The fixture repo at a base with no Claims Spec, and at a base where its copy is committed in sync."""
    repo, stale, _ = project_repo
    claims.write_claims(repo)
    return repo, stale, commit(repo, "add claims")


def params(repo, base, page=PAGE, operation_id="claims-1"):
    return {"operationId": operation_id, "repo": str(repo), "base": base, "notion": page}


def set_token(bridge):
    assert bridge.call("settings.setNotionToken", {"token": TOKEN}) == EXAMPLES["notionTokenSet"]


def test_the_m12_methods_are_in_the_fixture_and_the_bridge():
    names = {
        "claims.render",
        "claims.check",
        "claims.publish",
        "settings.setNotionToken",
        "settings.clearNotionToken",
    }
    assert names <= set(FIXTURE["methods"])
    assert names <= set(METHODS)


def test_claims_render_answers_the_fixture_shape(state, repos):
    repo, _, base = repos
    (response,) = wire(state, ("claims.render", {"repo": str(repo), "base": base}))
    result = response["result"]
    assert same_shape(result, EXAMPLES["claimsRenderResult"])
    assert result["base"] == base and result["inSync"] is True and result["claims"] == 1
    assert result["digest"] == hashlib.sha256(result["markdown"].encode()).hexdigest()


def test_claims_render_refuses_a_base_that_is_not_a_full_commit(state, repos):
    repo, _, _ = repos
    assert refused(state, "claims.render", {"repo": str(repo), "base": "HEAD"}) == {
        "code": "invalid_request",
        "message": "revision must be a full commit ID",
    }


def test_claims_operations_answer_the_fixture_results(
    state, repos, keychain_fake, fake_notion, api
):
    repo, stale, base = repos
    set_token(api)
    fake_notion.pages[PAGE] = SEED

    def run(method, operation_id, at):
        assert api.call(method, params(repo, at, operation_id=operation_id)) == {
            "operationId": operation_id
        }
        snapshot = wait_operation(api, operation_id)
        assert snapshot["status"] == "completed", snapshot
        return snapshot["result"]

    assert run("claims.check", "local-1", stale) == EXAMPLES["claimsResultLocalStale"]
    assert fake_notion.requests == []  # a stale local copy never reaches Notion
    assert run("claims.check", "stale-1", base) == EXAMPLES["claimsResultStale"]

    fake_notion.requests.clear()
    assert run("claims.publish", "publish-1", base) == EXAMPLES["claimsResultInSync"]
    assert [request["method"] for request in fake_notion.requests] == ["GET", "PATCH", "GET"]
    assert {request["authorization"] for request in fake_notion.requests} == {f"Bearer {TOKEN}"}

    fake_notion.requests.clear()
    assert run("claims.publish", "publish-2", base) == EXAMPLES["claimsResultInSync"]
    assert [request["method"] for request in fake_notion.requests] == ["GET"]


def test_an_operation_binds_its_scope_and_replays_only_with_the_same_binding(
    state, repos, keychain_fake, fake_notion, api
):
    repo, _, base = repos
    set_token(api)
    fake_notion.pages[PAGE] = SEED
    assert api.call("claims.check", params(repo, base, operation_id="bind-1")) == {
        "operationId": "bind-1"
    }
    wait_operation(api, "bind-1")
    requests = len(fake_notion.requests)

    assert api.call("claims.check", params(repo, base, operation_id="bind-1")) == {
        "operationId": "bind-1"
    }
    other_page = refused(state, "claims.check", params(repo, base, OTHER_PAGE, "bind-1"))
    assert other_page == {
        "code": "invalid_request",
        "message": ("Operation ID is already bound to a different scope or its scope is unknown"),
    }
    assert (
        refused(state, "claims.publish", params(repo, base, operation_id="bind-1"))["code"]
        == "invalid_request"
    )
    assert len(fake_notion.requests) == requests


def test_a_replay_returns_its_receipt_after_the_token_is_cleared(
    state, repos, keychain_fake, fake_notion, api
):
    repo, _, base = repos
    set_token(api)
    fake_notion.pages[PAGE] = SEED
    assert api.call("claims.check", params(repo, base, operation_id="replay-1")) == {
        "operationId": "replay-1"
    }
    wait_operation(api, "replay-1")
    assert api.call("settings.clearNotionToken", {}) == EXAMPLES["notionTokenCleared"]
    requests = len(fake_notion.requests)

    assert api.call("claims.check", params(repo, base, operation_id="replay-1")) == {
        "operationId": "replay-1"
    }
    assert refused(state, "claims.check", params(repo, base, OTHER_PAGE, "replay-1"))["code"] == "invalid_request"
    assert refused(state, "claims.check", params(repo, base, operation_id="fresh-1")) == {
        "code": "invalid_request",
        "message": UNSET,
    }
    assert len(fake_notion.requests) == requests


@pytest.mark.parametrize("method", ["claims.check", "claims.publish"])
@pytest.mark.parametrize(
    "overrides, message",
    [
        ({"base": "abc1234"}, "revision must be a full commit ID"),
        ({"notion": "not a page"}, "provide a Notion page URL or page ID"),
    ],
)
def test_a_bad_base_or_page_is_refused_at_start_and_writes_nothing(
    state, repos, keychain_fake, fake_notion, api, method, overrides, message
):
    repo, _, base = repos
    set_token(api)
    request = {**params(repo, base), **overrides}
    assert refused(state, method, request) == {"code": "invalid_request", "message": message}
    assert not (state / "bridge-operations" / "claims-1").exists()
    assert fake_notion.requests == []


def test_an_unset_token_refuses_both_claims_starts_before_any_notion_request(
    state, repos, keychain_fake, fake_notion
):
    repo, _, base = repos
    fake_notion.pages[PAGE] = SEED
    for method in ("claims.check", "claims.publish"):
        assert refused(state, method, params(repo, base)) == {
            "code": "invalid_request",
            "message": UNSET,
        }
    assert fake_notion.requests == []
    assert not (state / "bridge-operations" / "claims-1").exists()


def test_a_claims_operation_runs_while_a_runner_operation_holds(
    state, repos, keychain_fake, fake_notion, api
):
    repo, _, base = repos
    set_token(api)
    fake_notion.pages[PAGE] = SEED
    owner = running(state, "runner-1", {"kind": "runner.start", "recreate": False})
    try:
        assert api.call("claims.check", params(repo, base)) == {"operationId": "claims-1"}
        assert wait_operation(api, "claims-1")["result"]["notion"] == "violation"
    finally:
        owner.close()


def test_system_status_reports_the_notion_token_as_set_and_last4_only(state, quiet, keychain_fake):
    bridge = Bridge(state)
    assert bridge.call("system.status", {})["notionToken"] == EXAMPLES["notionTokenCleared"]
    set_token(bridge)
    status = bridge.call("system.status", {})
    assert status["notionToken"] == {"set": True, "last4": "Q7vX"}
    assert same_shape(status, EXAMPLES["systemStatusWithNotionToken"])
    assert bridge.call("settings.clearNotionToken", {}) == EXAMPLES["notionTokenCleared"]
    assert bridge.call("system.status", {})["notionToken"] == EXAMPLES["notionTokenCleared"]


def test_the_notion_token_is_set_and_cleared_without_being_echoed(state, keychain_fake):
    bridge = Bridge(state)
    set_token(bridge)
    bad = refused(state, "settings.setNotionToken", {"token": "ntn_short"})
    assert bad == EXAMPLES["notionTokenInvalidError"]["error"]
    assert "ntn_short" not in json.dumps(bad)
    assert keychain.read(keychain.NOTION) == TOKEN  # a refused value changes nothing
    assert bridge.call("settings.clearNotionToken", {}) == EXAMPLES["notionTokenCleared"]
    assert bridge.call("settings.clearNotionToken", {}) == EXAMPLES["notionTokenCleared"]


def test_a_keychain_failure_is_internal_and_the_status_stays_strict(
    state, quiet, keychain_fake, monkeypatch
):
    monkeypatch.setattr(keychain, "SECURITY", "/nonexistent/security")
    assert refused(state, "settings.setNotionToken", {"token": TOKEN})["code"] == "internal"
    assert refused(state, "settings.clearNotionToken", {})["code"] == "internal"
    assert Bridge(state).call("system.status", {})["notionToken"] == {"set": False, "last4": None}


@pytest.mark.parametrize(
    "method, body",
    [
        ("claims.render", {"repo": "/x", "base": "a" * 40, "notion": PAGE}),
        (
            "claims.check",
            {"operationId": "c", "repo": "/x", "base": "a" * 40, "notion": PAGE, "force": True},
        ),
        (
            "claims.publish",
            {"operationId": "c", "repo": "/x", "base": "a" * 40, "notion": PAGE, "requestId": "x"},
        ),
        ("settings.setNotionToken", {"token": TOKEN, "key": "x"}),
        ("settings.clearNotionToken", {"token": TOKEN}),
    ],
)
def test_the_claims_and_token_methods_refuse_unknown_params(state, method, body):
    assert refused(state, method, body) == {
        "code": "invalid_request",
        "message": "Unexpected method parameters",
    }


def test_the_token_is_in_no_response_log_or_stored_file(
    state, repos, keychain_fake, fake_notion, api, capsys
):
    repo, _, base = repos
    fake_notion.pages[PAGE] = SEED
    responses = wire(state, ("settings.setNotionToken", {"token": TOKEN}), ("system.status", {}))
    assert responses[0]["result"] == EXAMPLES["notionTokenSet"]
    assert api.call("claims.publish", params(repo, base)) == {"operationId": "claims-1"}
    snapshot = wait_operation(api, "claims-1")
    assert snapshot["result"]["notion"] == "pass"

    captured = capsys.readouterr()
    seen = json.dumps(responses) + json.dumps(snapshot) + captured.out + captured.err
    assert TOKEN not in seen
    encoded = base64.b64encode(TOKEN.encode())
    for path in state.rglob("*"):
        if path.is_file():
            data = path.read_bytes()
            assert TOKEN.encode() not in data and encoded not in data, path
