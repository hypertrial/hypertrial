import json

import pytest

from mentat import claims_notion, keychain

KEY = "sk-test-1234567890abcdef"
NEW_KEY = "sk-test-replaced-0987654321"
TOKEN = "ntn_test1234567890abcdef"
NEW_TOKEN = "secret_replaced0987654321abcd"
SECRETS = [pytest.param(keychain.OPENAI, KEY, NEW_KEY, id="openai"),
           pytest.param(keychain.NOTION, TOKEN, NEW_TOKEN, id="notion")]


def calls(log):
    return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []


def test_the_openai_item_names_are_unchanged():
    assert (keychain.OPENAI.service, keychain.OPENAI.account) == ("org.hypertrial.mentat.openai", "api-key")
    assert (keychain.NOTION.service, keychain.NOTION.account) == ("org.hypertrial.mentat.notion", "token")


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_set_then_read_round_trips_the_secret(fake_security, item, value, new):
    keychain.store(item, value)
    assert keychain.read(item) == value


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_secret_is_never_in_argv(fake_security, item, value, new):
    keychain.store(item, value)
    keychain.read(item)
    keychain.delete(item)
    for call in calls(fake_security):
        assert value not in " ".join(call["argv"])
    assert calls(fake_security)[0] == {"argv": ["-i"], "stdin": f"add-generic-password -U -s {item.service} -a {item.account} -w {value}\n"}


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_replace_overwrites_the_single_item(fake_security, item, value, new):
    keychain.store(item, value)
    keychain.store(item, new)
    assert keychain.read(item) == new


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_delete_removes_the_secret_and_is_idempotent(fake_security, item, value, new):
    keychain.store(item, value)
    keychain.delete(item)
    assert keychain.read(item) is None
    keychain.delete(item)


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_missing_secret_reads_as_none_and_not_present(fake_security, item, value, new):
    assert keychain.read(item) is None
    assert keychain.status(item) == {"present": False, "source": None, "last4": None}


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_status_reports_last4_and_never_the_secret(fake_security, item, value, new):
    keychain.store(item, value)
    status = keychain.status(item)
    assert status == {"present": True, "source": "keychain", "last4": value[-4:]}
    assert value not in json.dumps(status)


def test_setting_one_item_leaves_the_other_alone(fake_security):
    keychain.store(keychain.OPENAI, KEY)
    keychain.store(keychain.NOTION, TOKEN)
    keychain.delete(keychain.NOTION)
    assert keychain.read(keychain.OPENAI) == KEY
    assert keychain.read(keychain.NOTION) is None


@pytest.mark.parametrize("item, value", [
    (keychain.OPENAI, "sk-short"),
    (keychain.OPENAI, "sk-" + "a" * 201),
    (keychain.OPENAI, "pk-test-1234567890abcdef"),
    (keychain.OPENAI, "sk-test 1234567890abcdef"),
    (keychain.OPENAI, f"{KEY}\ndelete-generic-password -s x"),
    (keychain.OPENAI, "sk-test-éééabcdefghijk"),
    (keychain.NOTION, "ntn_short"),
    (keychain.NOTION, "secret_" + "a" * 201),
    (keychain.NOTION, "sk-test1234567890abcdef"),
    (keychain.NOTION, "ntn_test 1234567890abcdef"),
    (keychain.NOTION, f"{TOKEN}\ndelete-generic-password -s x"),
    (keychain.NOTION, "ntn_test-éééabcdefghijk"),
])
def test_invalid_value_is_refused_before_security_runs(fake_security, item, value):
    with pytest.raises(ValueError) as caught:
        keychain.store(item, value)
    assert str(caught.value) == item.message
    assert value not in str(caught.value) and "é" not in str(caught.value)
    assert calls(fake_security) == []


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_security_failure_is_a_keychain_error_that_hides_the_secret(fake_security, monkeypatch, item, value, new):
    keychain.store(item, value)
    monkeypatch.setenv("FAKE_SECURITY_FAIL", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.store(item, new)
    assert "unlock your login keychain" in str(caught.value)
    assert new not in str(caught.value)
    with pytest.raises(keychain.KeychainError):
        keychain.read(item)
    with pytest.raises(keychain.KeychainError):
        keychain.delete(item)
    status = keychain.status(item)
    assert status["present"] is False and "unlock" in status["error"] and value not in json.dumps(status)


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_a_zero_exit_with_a_security_diagnostic_is_a_failure(fake_security, monkeypatch, item, value, new):
    monkeypatch.setenv("FAKE_SECURITY_DIAGNOSTIC", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.store(item, value)
    assert value not in str(caught.value)
    with pytest.raises(keychain.KeychainError):
        keychain.read(item)
    monkeypatch.delenv("FAKE_SECURITY_DIAGNOSTIC")
    keychain.store(item, value)
    monkeypatch.setenv("FAKE_SECURITY_DIAGNOSTIC", "1")
    with pytest.raises(keychain.KeychainError):
        keychain.delete(item)


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_store_fails_when_the_secret_does_not_read_back(fake_security, monkeypatch, item, value, new):
    monkeypatch.setenv("FAKE_SECURITY_DROP", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.store(item, value)
    assert "did not keep the secret" in str(caught.value) and value not in str(caught.value)
    assert keychain.status(item) == {"present": False, "source": None, "last4": None}


@pytest.mark.parametrize("item, value, new", SECRETS)
def test_delete_fails_when_the_secret_remains(fake_security, monkeypatch, item, value, new):
    keychain.store(item, value)
    monkeypatch.setenv("FAKE_SECURITY_KEEP", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.delete(item)
    assert "did not remove the secret" in str(caught.value)
    assert keychain.read(item) == value


def test_the_guard_keeps_the_real_keychain_out_of_reach():
    assert keychain.SECURITY != "/usr/bin/security"
    with pytest.raises(keychain.KeychainError):
        keychain.read(keychain.OPENAI)


def test_conftest_guard(tmp_path):
    assert keychain.SECURITY == str(tmp_path / "absent-security")
    assert claims_notion.API == "http://127.0.0.1:9/v1"
