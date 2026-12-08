import json
import os
import shlex
import sys

import pytest

from mentat import keychain

KEY = "sk-test-1234567890abcdef"
NEW_KEY = "sk-test-replaced-0987654321"

# A stand-in for /usr/bin/security: it logs argv and stdin, keeps items in a JSON store,
# and uses the real exit codes (44 for not found). Only -i reads commands from stdin.
FAKE_SECURITY = r'''
import json, os, shlex, sys

args = sys.argv[1:]
stdin = sys.stdin.read() if args == ["-i"] else None
with open(os.environ["FAKE_SECURITY_LOG"], "a") as log:
    log.write(json.dumps({"argv": args, "stdin": stdin}) + "\n")
if os.environ.get("FAKE_SECURITY_FAIL"):
    print("security: the keychain is locked", file=sys.stderr)
    sys.exit(1)
if os.environ.get("FAKE_SECURITY_DIAGNOSTIC"):  # a diagnostic with exit 0, which the exit code alone would pass
    print("security: SecKeychainItemCreate: the item is ambiguous", file=sys.stderr)

store_path = os.environ["FAKE_SECURITY_STORE"]
items = json.load(open(store_path)) if os.path.exists(store_path) else {}


def parse(tokens):
    opts, i = {}, 0
    while i < len(tokens):
        if tokens[i] in ("-s", "-a") or (tokens[i] == "-w" and i + 1 < len(tokens)):
            opts[tokens[i]] = tokens[i + 1]
            i += 2
        else:
            opts[tokens[i]] = True  # a bare flag such as -w (find) or -U (add)
            i += 1
    return opts


def run(command, opts):
    item = f"{opts['-s']}/{opts['-a']}"
    if command == "add-generic-password":
        if not os.environ.get("FAKE_SECURITY_DROP"):  # exit 0 but the key is not kept
            items[item] = opts["-w"]
        code = 0
    elif item not in items:
        return 44
    elif command == "find-generic-password":
        print(items[item])
        code = 0
    else:
        if not os.environ.get("FAKE_SECURITY_KEEP"):  # exit 0 but the item remains
            del items[item]
        code = 0
    with open(store_path, "w") as store:
        json.dump(items, store)
    return code


if args == ["-i"]:
    for line in stdin.splitlines():
        tokens = shlex.split(line)
        code = run(tokens[0], parse(tokens[1:]))
        if code:
            sys.exit(code)
else:
    sys.exit(run(args[0], parse(args[1:])))
'''


@pytest.fixture
def fake_security(monkeypatch, tmp_path):
    script = tmp_path / "fake_security.py"
    script.write_text(FAKE_SECURITY)
    wrapper = tmp_path / "security"
    wrapper.write_text(f"#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(script))} \"$@\"\n")
    os.chmod(wrapper, 0o755)
    log = tmp_path / "calls.jsonl"
    monkeypatch.setattr(keychain, "SECURITY", str(wrapper))
    monkeypatch.setenv("FAKE_SECURITY_STORE", str(tmp_path / "store.json"))
    monkeypatch.setenv("FAKE_SECURITY_LOG", str(log))
    for name in ("FAKE_SECURITY_FAIL", "FAKE_SECURITY_DIAGNOSTIC", "FAKE_SECURITY_DROP", "FAKE_SECURITY_KEEP"):
        monkeypatch.delenv(name, raising=False)
    return log


def calls(log):
    return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []


def test_set_then_read_round_trips_the_key(fake_security):
    keychain.set_key(KEY)
    assert keychain.read_key() == KEY


def test_key_is_never_in_argv(fake_security):
    keychain.set_key(KEY)
    keychain.read_key()
    keychain.clear_key()
    for call in calls(fake_security):
        assert KEY not in " ".join(call["argv"])
    assert calls(fake_security)[0] == {"argv": ["-i"], "stdin": f"add-generic-password -U -s {keychain.SERVICE} -a {keychain.ACCOUNT} -w {KEY}\n"}


def test_replace_overwrites_the_single_item(fake_security):
    keychain.set_key(KEY)
    keychain.set_key(NEW_KEY)
    assert keychain.read_key() == NEW_KEY


def test_clear_removes_the_key_and_is_idempotent(fake_security):
    keychain.set_key(KEY)
    keychain.clear_key()
    assert keychain.read_key() is None
    keychain.clear_key()


def test_missing_key_reads_as_none_and_not_present(fake_security):
    assert keychain.read_key() is None
    assert keychain.key_status() == {"present": False, "source": None, "last4": None}


def test_key_status_reports_last4_and_never_the_key(fake_security):
    keychain.set_key(KEY)
    status = keychain.key_status()
    assert status == {"present": True, "source": "keychain", "last4": KEY[-4:]}
    assert KEY not in json.dumps(status)


@pytest.mark.parametrize("key", [
    "sk-short",
    "sk-" + "a" * 201,
    "pk-test-1234567890abcdef",
    "sk-test 1234567890abcdef",
    f"{KEY}\ndelete-generic-password -s x",
    "sk-test-éééabcdefghijk",
])
def test_invalid_key_is_refused_before_security_runs(fake_security, key):
    with pytest.raises(ValueError) as caught:
        keychain.set_key(key)
    assert "sk- followed by 20 to 200" in str(caught.value)
    assert key not in str(caught.value) and "é" not in str(caught.value)
    assert calls(fake_security) == []


def test_security_failure_is_a_keychain_error_that_hides_the_key(fake_security, monkeypatch):
    keychain.set_key(KEY)
    monkeypatch.setenv("FAKE_SECURITY_FAIL", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.set_key(NEW_KEY)
    assert "unlock your login keychain" in str(caught.value)
    assert NEW_KEY not in str(caught.value)
    with pytest.raises(keychain.KeychainError):
        keychain.read_key()
    with pytest.raises(keychain.KeychainError):
        keychain.clear_key()
    status = keychain.key_status()
    assert status["present"] is False and "unlock" in status["error"] and KEY not in json.dumps(status)


def test_a_zero_exit_with_a_security_diagnostic_is_a_failure(fake_security, monkeypatch):
    monkeypatch.setenv("FAKE_SECURITY_DIAGNOSTIC", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.set_key(KEY)
    assert KEY not in str(caught.value)
    with pytest.raises(keychain.KeychainError):
        keychain.read_key()
    monkeypatch.delenv("FAKE_SECURITY_DIAGNOSTIC")
    keychain.set_key(KEY)
    monkeypatch.setenv("FAKE_SECURITY_DIAGNOSTIC", "1")
    with pytest.raises(keychain.KeychainError):
        keychain.clear_key()


def test_set_fails_when_the_key_does_not_read_back(fake_security, monkeypatch):
    monkeypatch.setenv("FAKE_SECURITY_DROP", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.set_key(KEY)
    assert "did not keep the key" in str(caught.value) and KEY not in str(caught.value)
    assert keychain.key_status() == {"present": False, "source": None, "last4": None}


def test_clear_fails_when_the_key_remains(fake_security, monkeypatch):
    keychain.set_key(KEY)
    monkeypatch.setenv("FAKE_SECURITY_KEEP", "1")
    with pytest.raises(keychain.KeychainError) as caught:
        keychain.clear_key()
    assert "did not remove the key" in str(caught.value)
    assert keychain.read_key() == KEY


def test_missing_security_binary_is_a_keychain_error(monkeypatch, tmp_path):
    monkeypatch.setattr(keychain, "SECURITY", str(tmp_path / "no-such-security"))
    with pytest.raises(keychain.KeychainError):
        keychain.read_key()
