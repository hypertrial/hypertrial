import os
import shlex
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from mentat import (
    canonical,
    claims_notion,
    evidence,
    evidence_report,
    keychain,
    project_formal,
    records,
)

# Tool homes that real runs read from the operator's home. Read at import, before any test moves HOME.
_REAL_TOOL_HOMES = {"ELAN_HOME": Path.home() / ".elan", "DOCKER_CONFIG": Path.home() / ".docker",
                    "COLIMA_HOME": Path.home() / ".colima"}


@pytest.fixture(scope="session")
def lean_tools():
    """The Lean image's tool information; only docker-marked tests use it, so a missing runner fails rather than skips."""
    project = SimpleNamespace(contract=SimpleNamespace(formal=[SimpleNamespace(engine="lean")]))
    return project_formal.tool_info(project)


def pytest_configure(config):
    config.addinivalue_line(
        "markers",
        "saves_invalid_run: the test saves a run record that is deliberately invalid",
    )


@pytest.fixture(autouse=True)
def private_home(tmp_path_factory, monkeypatch):
    """Give every test its own HOME, so the per-user runner queue and reaper paths never touch the operator's account.

    Tool homes keep pointing at the real locations (the defaults elan and docker use), so tests that run them still work.
    A test that sets HOME itself overrides this."""
    for name, default in _REAL_TOOL_HOMES.items():
        monkeypatch.setenv(name, os.environ.get(name, str(default)))
    monkeypatch.setenv("HOME", str(tmp_path_factory.mktemp("home")))


@pytest.fixture(autouse=True)
def canonical_saved_manifests(request, monkeypatch):
    """Check every real save: canonical bytes, a matching receipt, and that the run validates.

    A saved project-verification run must pass the run record model, the verifier, and the
    report's claim grouping. A test that saves a deliberately invalid run opts out with
    @pytest.mark.saves_invalid_run.
    """
    save_run = evidence.save_run
    validated = request.node.get_closest_marker("saves_invalid_run") is None

    def checked_save_run(state, record, artifacts):
        destination = save_run(state, record, artifacts)
        raw = (destination / "manifest.json").read_bytes()
        saved = canonical.decode_json(raw, limit=None)
        assert evidence.json_bytes(saved) == raw, "saved manifest is not canonical JSON"
        receipt = (state / "receipts" / record["run_id"]).read_bytes()
        assert receipt == evidence.digest(raw).encode(), "receipt does not match the manifest"
        if saved.get("kind") == "project-verification":
            records.check(records.RunRecord, saved)
            if validated:
                evidence.validate_run_record(saved)
                evidence_report.claim_groups(saved)
        return destination

    monkeypatch.setattr(evidence, "save_run", checked_save_run)


# A stand-in for /usr/bin/security: it logs argv and stdin, keeps items in a JSON store keyed by service/account,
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


@pytest.fixture(autouse=True)
def keychain_guard(tmp_path, monkeypatch):
    """No test reaches the real Keychain or Notion: with no fake, security is a missing binary and Notion is a closed port."""
    monkeypatch.setattr(keychain, "SECURITY", str(tmp_path / "absent-security"))
    monkeypatch.setattr(claims_notion, "API", "http://127.0.0.1:9/v1")


@pytest.fixture
def fake_security(monkeypatch, tmp_path):
    """Point keychain at the fake security. Returns the call log: one JSON line per call, with its argv and stdin."""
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
