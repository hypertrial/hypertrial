import hashlib
import json

import pytest
from helpers import commit

from mentat import claims, claims_notion, service
from mentat.workspace import WorkspaceError

pytest_plugins = ["test_project", "fake_notion"]

PAGE = "41afbf15-6f89-80a5-854a-c5fc7b82e923"
TOKEN = "ntn_0123456789abcdefABCDEF0123456789"
SEED = f"Unrelated content\n\n---\n\n{claims_notion._START}\n\n{claims_notion._END}\n\nOther notes\n\n---"
LOCAL_STALE = "missing or stale .mentat/claims.md; run mentat claims render"
UNSET = "Set the Notion token in Setup or with mentat settings notion-token set"


@pytest.fixture
def spec_repo(project_repo):
    """The fixture repo with its Claims Spec committed at base, so the committed copy is in sync."""
    repo, _, _ = project_repo
    claims.write_claims(repo)
    return repo, commit(repo, "add claims")


def token_reads(log):
    calls = [json.loads(line)["argv"] for line in log.read_text().splitlines()]
    return sum(
        argv[0] == "find-generic-password" and "org.hypertrial.mentat.notion" in argv
        for argv in calls
    )


def test_render_reports_the_committed_copy_digest_and_count(spec_repo):
    repo, base = spec_repo
    expected = (repo / ".mentat/claims.md").read_bytes()
    assert service.claims_render(repo, base) == {
        "base": base,
        "digest": hashlib.sha256(expected).hexdigest(),
        "claims": 1,
        "inSync": True,
        "markdown": expected.decode(),
    }


def test_render_reports_a_missing_committed_copy_as_out_of_sync(project_repo):
    repo, base, _ = project_repo
    result = service.claims_render(repo, base)
    assert result["inSync"] is False
    assert result["claims"] == 1


def test_render_refuses_a_base_that_is_not_a_full_commit(project_repo):
    repo, _, _ = project_repo
    with pytest.raises(ValueError, match="full commit ID"):
        service.claims_render(repo, "HEAD")


def test_working_tree_check_needs_no_token_and_never_contacts_notion(
    project_repo, fake_security, fake_notion
):
    repo, _, _ = project_repo
    assert service.claims_sync(repo, None, None, publish=False)["local"] == "violation"
    service.claims_write(repo)
    assert service.claims_sync(repo, None, None, publish=False) == {
        "local": "pass",
        "notion": None,
        "pageId": None,
        "detail": ".mentat/claims.md is up to date",
    }
    assert not fake_security.exists()
    assert fake_notion.requests == []


def test_notion_check_needs_a_base(spec_repo, fake_security):
    repo, _ = spec_repo
    with pytest.raises(WorkspaceError, match="require --base") as caught:
        service.claims_sync(repo, None, PAGE, publish=False)
    assert caught.value.code == "invalid_request"


def test_stale_committed_copy_names_the_render_fix(spec_repo):
    repo, _ = spec_repo
    (repo / ".mentat/claims.md").write_text("stale\n")
    base = commit(repo, "stale claims")
    assert service.claims_sync(repo, base, None, publish=False) == {
        "local": "violation",
        "notion": None,
        "pageId": None,
        "detail": LOCAL_STALE,
    }


def test_stale_local_copy_never_contacts_notion(project_repo, fake_security, fake_notion):
    repo, base, _ = project_repo
    service.set_secret("notion", TOKEN)
    fake_notion.pages[PAGE] = SEED
    assert service.claims_sync(repo, base, PAGE, publish=True) == {
        "local": "violation",
        "notion": None,
        "pageId": PAGE,
        "detail": LOCAL_STALE,
    }
    assert fake_notion.requests == []


@pytest.mark.parametrize("publish", [False, True])
def test_unset_token_is_refused_before_any_notion_request(
    spec_repo, fake_security, fake_notion, publish
):
    repo, base = spec_repo
    fake_notion.pages[PAGE] = SEED
    with pytest.raises(WorkspaceError, match=UNSET) as caught:
        service.claims_sync(repo, base, PAGE, publish=publish)
    assert caught.value.code == "invalid_request"
    assert fake_notion.requests == []


def test_publish_writes_once_and_a_second_publish_is_a_no_op(spec_repo, fake_security, fake_notion):
    repo, base = spec_repo
    service.set_secret("notion", TOKEN)
    fake_notion.pages[PAGE] = SEED
    assert service.claims_sync(repo, base, PAGE, publish=False) == {
        "local": "pass",
        "notion": "violation",
        "pageId": PAGE,
        "detail": "Notion Claims Spec is missing or stale",
    }

    fake_notion.requests.clear()
    published = service.claims_sync(repo, base, PAGE, publish=True)
    assert published == {
        "local": "pass",
        "notion": "pass",
        "pageId": PAGE,
        "detail": "Notion Claims Spec is in sync",
    }
    assert [request["method"] for request in fake_notion.requests] == ["GET", "PATCH", "GET"]
    assert {request["authorization"] for request in fake_notion.requests} == {f"Bearer {TOKEN}"}
    assert TOKEN not in json.dumps(published)

    fake_notion.requests.clear()
    assert service.claims_sync(repo, base, PAGE, publish=True)["notion"] == "pass"
    assert [request["method"] for request in fake_notion.requests] == ["GET"]


def test_drifted_notion_page_is_a_violation_until_published_again(
    spec_repo, fake_security, fake_notion
):
    repo, base = spec_repo
    service.set_secret("notion", TOKEN)
    fake_notion.pages[PAGE] = SEED
    service.claims_sync(repo, base, PAGE, publish=True)
    fake_notion.pages[PAGE] = fake_notion.pages[PAGE].replace(
        "candidate is valid", "candidate is edited"
    )
    assert service.claims_sync(repo, base, PAGE, publish=False)["notion"] == "violation"
    assert service.claims_sync(repo, base, PAGE, publish=True)["notion"] == "pass"


@pytest.mark.parametrize("publish", [False, True])
def test_token_is_read_exactly_once_per_call(spec_repo, fake_security, fake_notion, publish):
    repo, base = spec_repo
    service.set_secret("notion", TOKEN)
    fake_notion.pages[PAGE] = SEED
    before = token_reads(fake_security)
    service.claims_sync(repo, base, PAGE, publish=publish)
    assert token_reads(fake_security) - before == 1


def test_notion_failure_message_never_carries_the_token(spec_repo, fake_security, fake_notion):
    repo, base = spec_repo
    service.set_secret("notion", TOKEN)
    fake_notion.pages[PAGE] = SEED
    fake_notion.reply_next(401)
    with pytest.raises(ValueError, match="set it again in Setup") as caught:
        service.claims_sync(repo, base, PAGE, publish=False)
    assert TOKEN not in str(caught.value)


def test_notion_preflight_returns_the_page_id_when_the_token_is_set(fake_security):
    service.set_secret("notion", TOKEN)
    assert (
        service.claims_notion_preflight(f"https://www.notion.so/Spec-{PAGE.replace('-', '')}")
        == PAGE
    )


def test_notion_preflight_refuses_a_bad_page_and_an_unset_token(fake_security):
    with pytest.raises(WorkspaceError, match="provide a Notion page URL or page ID") as bad_page:
        service.claims_notion_preflight("not a page")
    assert bad_page.value.code == "invalid_request"
    with pytest.raises(WorkspaceError, match=UNSET) as unset:
        service.claims_notion_preflight(PAGE)
    assert unset.value.code == "invalid_request"


def test_notion_preflight_checks_presence_without_reading_the_token(fake_security):
    service.set_secret("notion", TOKEN)
    fake_security.write_text("")
    service.claims_notion_preflight(PAGE)
    calls = [json.loads(line)["argv"] for line in fake_security.read_text().splitlines()]
    assert calls == [["find-generic-password", "-s", "org.hypertrial.mentat.notion", "-a", "token"]]


def test_notion_preflight_reports_a_keychain_failure_as_internal(fake_security, monkeypatch):
    service.set_secret("notion", TOKEN)
    monkeypatch.setenv("FAKE_SECURITY_FAIL", "1")
    with pytest.raises(WorkspaceError) as caught:
        service.claims_notion_preflight(PAGE)
    assert caught.value.code == "internal"
    assert TOKEN not in str(caught.value)


def test_notion_token_status_is_strict_set_and_last4(fake_security, monkeypatch):
    assert service.notion_token_status() == {"set": False, "last4": None}
    service.set_secret("notion", TOKEN)
    assert service.notion_token_status() == {"set": True, "last4": TOKEN[-4:]}
    monkeypatch.setenv("FAKE_SECURITY_FAIL", "1")
    assert service.notion_token_status() == {"set": False, "last4": None}
