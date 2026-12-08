import json
import os
from pathlib import Path

import pytest

from mentat import autonomy_runtime as runtime
from mentat.autonomy_config import MODEL

# Captured before the autouse fixture below replaces the function with a stub.
REAL_CODEX_LOGIN_MODE = runtime._codex_login_mode


@pytest.fixture(autouse=True)
def codex_chatgpt_login(monkeypatch):
    # The Codex preflight reads the local login; these tests stub the CLI and must not depend on it.
    from mentat import autonomy_runtime

    monkeypatch.setattr(autonomy_runtime, "_codex_login_mode", lambda env: "chatgpt")


CODEX_VERSION_OUTPUT = "codex-cli 0.174.0"


def codex_run(help_text, features):
    """A fake `_run` that answers the Codex probes by argv: version, exec help and feature list."""
    def run(argv, **kwargs):
        if argv[1:] == ["--version"]:
            return CODEX_VERSION_OUTPUT
        return help_text if "--help" in argv else features
    return run


def test_agent_uses_pinned_readonly_and_validates_output(tmp_path: Path, monkeypatch) -> None:
    calls = []
    def fake_run(argv, **kwargs):
        calls.append(argv)
        Path(argv[argv.index("--output-last-message") + 1]).write_text(json.dumps({
            "schema_version": 1, "decision": "accept", "summary": "Reviewed", "requirements": [],
            "claims": [], "findings": [], "verification_requests": [], "defects": [], "changes": []
        }))
        return '{"type":"thread.started","thread_id":"thread"}\n'
    features = "\n".join(f"{f} stable true" for f in ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host"))
    monkeypatch.setattr(runtime, "_run", codex_run("--ignore-user-config --disable", features))
    monkeypatch.setattr(runtime.CodexAgent, "_execute", lambda self, argv, **kwargs: fake_run(argv, **kwargs))
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"prompt": "review", "purpose": "discriminator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "succeeded" and result["session_id"] == "thread"
    assert calls[0][calls[0].index("--sandbox") + 1] == "read-only"
    assert calls[0][calls[0].index("--model") + 1] == "gpt-6.1-terra"


def test_agent_rejects_unstructured_response(tmp_path: Path, monkeypatch) -> None:
    def fake_run(argv, **kwargs):
        Path(argv[argv.index("--output-last-message") + 1]).write_text('{"decision":"accept"}')
        return ""
    features = "\n".join(f"{f} stable true" for f in ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host"))
    monkeypatch.setattr(runtime, "_run", codex_run("--ignore-user-config --disable", features))
    monkeypatch.setattr(runtime.CodexAgent, "_execute", lambda self, argv, **kwargs: fake_run(argv, **kwargs))
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"prompt": "review", "purpose": "generator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "failed"


def test_merge_rejects_inactive_or_changed_base(tmp_path: Path, monkeypatch) -> None:
    calls = []
    def fake_git(repo, *args):
        calls.append(args)
        return "c" * 40
    monkeypatch.setattr(runtime, "git", fake_git)
    github = runtime.GitHub(required_checks=[["pytest"]])
    head, base = "a" * 40, "b" * 40
    assert github.merge(tmp_path, 1, head, base, checks=[], reviews=[], active=False)["status"] == "incomplete"
    assert calls == []
    def fake_gh(repo, *args):
        if args[:2] == ("repo", "view"):
            return json.dumps({"nameWithOwner": "org/repo"})
        return json.dumps({"required_status_checks": {"strict": True}, "enforce_admins": {"enabled": True}})
    monkeypatch.setattr(runtime, "_gh", fake_gh)
    result = github.merge(tmp_path, 1, head, base, checks=[], reviews=[], active=True)
    assert result["reason"] == "base changed"
    assert calls[0][0] == "fetch"


def test_merge_valid_and_head_race(tmp_path: Path, monkeypatch) -> None:
    import hashlib

    head, base = "a" * 40, "b" * 40
    digest = hashlib.sha256(b"diff").hexdigest()
    checks = [{"head": head, "base": base, "status": "passed", "command": ["pytest"], "tools": {"python": "3"}, "returncode": 0}]
    reviews = [{"head": head, "base": base, "status": "passed", "author_id": "generator", "reviewer_id": "reviewer", "diff_digest": digest}]
    calls = []
    monkeypatch.setattr(runtime, "git", lambda repo, *args: base if args[0] == "rev-parse" else "")
    def gh(repo, *args):
        calls.append(args)
        if args[:2] == ("repo", "view"):
            return json.dumps({"nameWithOwner": "org/repo"})
        if args[:2] == ("pr", "merge"):
            return ""
        if "-H" in args:
            return "diff"
        path = args[-1]
        if path.endswith("/protection"):
            return json.dumps({"required_status_checks": {"strict": True, "contexts": ["ci"]}, "enforce_admins": {"enabled": True}})
        if "/rulesets?" in path:
            return "[]"
        if "/files?" in path:
            return json.dumps([{"filename": "app.py"}])
        if "/check-runs?" in path:
            return json.dumps({"total_count": 1, "check_runs": [{"name": "ci", "head_sha": head, "status": "completed", "conclusion": "success"}]})
        if path.endswith("/status"):
            return json.dumps({"statuses": []})
        return json.dumps({"state": "open", "head": {"sha": head}, "base": {"sha": base, "ref": "main"}})
    monkeypatch.setattr(runtime, "_gh", gh)
    monkeypatch.setattr(runtime.gitio, "run", lambda *args, **kwargs: b"diff")
    result = runtime.GitHub(required_checks=[["pytest"]]).merge(tmp_path, 1, head, base, checks=checks, reviews=reviews, active=True)
    assert result["status"] == "succeeded"
    assert any(args[:2] == ("pr", "merge") and "--match-head-commit" in args for args in calls)
    reviews[0]["head"] = "c" * 40
    calls.clear()
    assert runtime.GitHub(required_checks=[["pytest"]]).merge(tmp_path, 1, head, base, checks=checks, reviews=reviews, active=True)["status"] == "incomplete"
    assert not any(args[:2] == ("pr", "merge") for args in calls)


def test_missing_gate_and_cancelled_active_refuse_merge(tmp_path: Path, monkeypatch) -> None:
    import hashlib

    head, base = "a" * 40, "b" * 40
    git_calls = []
    monkeypatch.setattr(runtime, "git", lambda repo, *args: base if args[0] == "rev-parse" else "")
    monkeypatch.setattr(runtime.gitio, "run", lambda *args, **kwargs: b"diff")
    def gh(repo, *args):
        git_calls.append(args)
        if args[:2] == ("repo", "view"):
            return json.dumps({"nameWithOwner": "org/repo"})
        if args[:2] == ("pr", "merge"):
            raise AssertionError("must not merge")
        path = args[-1]
        if path.endswith("/protection"):
            return json.dumps({"required_status_checks": {"strict": True, "contexts": ["ci"]}, "enforce_admins": {"enabled": True}})
        if "/rulesets?" in path:
            return "[]"
        if "/files?" in path:
            return '[{"filename":"app.py"}]'
        if "/check-runs?" in path:
            return json.dumps({"total_count": 1, "check_runs": [{"name": "ci", "head_sha": head, "status": "completed", "conclusion": "success"}]})
        if path.endswith("/status"):
            return '{"statuses":[]}'
        return json.dumps({"state": "open", "head": {"sha": head}, "base": {"sha": base, "ref": "main"}})
    monkeypatch.setattr(runtime, "_gh", gh)
    checks = [{"head": head, "base": base, "status": "passed", "command": ["pytest"], "tools": {"python": "3"}, "returncode": 0}]
    reviews = [{"head": head, "base": base, "status": "passed", "author_id": "author", "reviewer_id": "reviewer", "diff_digest": hashlib.sha256(b"diff").hexdigest()}]
    result = runtime.GitHub([["pytest"], ["verify"]]).merge(tmp_path, 1, head, base, checks=checks, reviews=reviews, active=True)
    assert "missing" in result["reason"]
    states = iter([True, False])
    result = runtime.GitHub([["pytest"]]).merge(tmp_path, 1, head, base, checks=checks, reviews=reviews, active=lambda: next(states))
    assert result["reason"] == "session is not active"
    assert not any(args[:2] == ("pr", "merge") for args in git_calls)


def test_agent_disables_execution_features(tmp_path: Path, monkeypatch) -> None:
    features = ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host")
    monkeypatch.setattr(runtime, "_run", codex_run("--ignore-user-config --disable", "\n".join(f"{f} stable true" for f in features)))
    def fake_execute(self, argv, **kwargs):
        assert "--ignore-user-config" in argv and "mcp_servers={}" in argv and 'web_search="disabled"' in argv
        assert argv[argv.index("--sandbox") + 1] == "read-only"
        for feature in features:
            assert any(argv[i:i+2] == ["--disable", feature] for i in range(len(argv) - 1))
        Path(argv[argv.index("--output-last-message") + 1]).write_text(json.dumps({"schema_version": 1, "decision": "defer", "summary": "done", "requirements": [], "claims": [], "findings": [], "verification_requests": [], "defects": [], "changes": []}))
        return '{"item":{"type":"command_execution"}}'
    monkeypatch.setattr(runtime.CodexAgent, "_execute", fake_execute)
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"purpose": "generator", "prompt": "test"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "failed" and "command execution" in result["error"]


def _exit(code, runner_line=True):
    def failure(unit):
        stderr = f"MENTAT_INCOMPLETE:{unit}:command did not complete" if runner_line else "guest failed"
        return runtime.CommandFailed("failed", code, "", stderr)
    return failure


def test_timed_worker_run_ledgers_call_even_when_worker_raises() -> None:
    from types import SimpleNamespace

    events = []
    class Store:
        def append_event(self, session_id, kind, payload):
            events.append((kind, payload))
    class Worker:
        def run(self, repo, head, argv, *, timeout_seconds, **options):
            if argv == ["boom"]:
                raise RuntimeError("worker down")
            return {"status": "succeeded", "returncode": 0}
    controller = SimpleNamespace(store=Store(), session_id="s", repo=Path("/repo"), worker=Worker())
    job = {"id": "job-1"}
    assert runtime.timed_worker_run(controller, job, "a" * 40, ["ok"], timeout_seconds=5)["status"] == "succeeded"
    with pytest.raises(RuntimeError, match="worker down"):
        runtime.timed_worker_run(controller, job, "a" * 40, ["boom"], timeout_seconds=5)
    assert [kind for kind, _ in events] == ["worker_call_started", "worker_call_finished"] * 2
    assert events[1][1]["status"] == "succeeded" and events[3][1]["status"] == "error"
    assert events[3][1]["job"] == "job-1" and events[3][1]["command"] == ["boom"] and events[3][1]["seconds"] >= 0
    class BrokenStore:
        def append_event(self, session_id, kind, payload):
            raise OSError("ledger locked")
    broken = SimpleNamespace(store=BrokenStore(), session_id="s", repo=Path("/repo"), worker=Worker())
    assert runtime.timed_worker_run(broken, job, "a" * 40, ["ok"], timeout_seconds=5)["status"] == "succeeded"
    with pytest.raises(RuntimeError, match="worker down"):
        runtime.timed_worker_run(broken, job, "a" * 40, ["boom"], timeout_seconds=5)


def test_verified_tree_does_not_apply_export_attributes(tmp_path: Path) -> None:
    import subprocess

    def git(*args):
        subprocess.run(["git", "-C", str(tmp_path), *args], check=True, capture_output=True)
    git("init", "-q")
    git("config", "user.name", "test")
    git("config", "user.email", "test@example.com")
    (tmp_path / ".gitattributes").write_text("hidden export-ignore\nmarked export-subst\n")
    (tmp_path / "hidden").write_text("included")
    (tmp_path / "marked").write_text("$Format:%H$")
    (tmp_path / ".mentat").mkdir()
    (tmp_path / ".mentat" / "contract.json").write_text("{}")
    git("add", ".")
    git("commit", "-qm", "test")
    rev = runtime.git(tmp_path, "rev-parse", "HEAD")
    files = runtime.source_tree(tmp_path, rev)
    assert files["hidden"][1] == b"included"
    assert files["marked"][1] == b"$Format:%H$"
    assert files[".mentat/contract.json"][1] == b"{}"


def test_structured_agent_records_require_provider_fields() -> None:
    import pytest

    value = {"schema_version": 1, "decision": "accept", "summary": "ok", "requirements": [], "claims": [], "findings": [], "verification_requests": [{"argv": ["pytest"], "claim_ids": ["c"], "method": "test"}], "defects": [], "changes": []}
    assert runtime._validate_result(value) == value
    for key in runtime._ARRAYS:
        item = runtime.AGENT_SCHEMA["properties"][key]["items"]
        assert item["required"] == list(item["properties"]) and item["additionalProperties"] is False
    value["verification_requests"] = [{"argv": ["pytest"]}]
    with pytest.raises(ValueError, match="fields"):
        runtime._validate_result(value)


def test_defect_items_require_a_location_field() -> None:
    import pytest

    defect = {"id": "d", "requirement_id": "r", "evidence_id": "e", "summary": "s", "location": "app.py:3"}
    value = {"schema_version": 1, "decision": "accept", "summary": "ok", "requirements": [], "claims": [], "findings": [], "verification_requests": [], "defects": [defect], "changes": []}
    assert runtime._validate_result(value) == value
    assert runtime.AGENT_SCHEMA["properties"]["defects"]["items"]["required"] == list(defect)
    with pytest.raises(ValueError, match="fields"):
        runtime._validate_result({**value, "defects": [{k: v for k, v in defect.items() if k != "location"}]})


def test_git_rejects_local_filters_before_checkout(tmp_path: Path) -> None:
    import subprocess

    import pytest

    def git(*args):
        subprocess.run(["git", "-C", str(tmp_path), *args], check=True, capture_output=True)
    git("init", "-q")
    git("config", "user.name", "test")
    git("config", "user.email", "test@example.com")
    (tmp_path / ".gitattributes").write_text("file filter=unsafe\n")
    (tmp_path / "file").write_text("content")
    git("add", ".")
    git("commit", "-qm", "test")
    marker = tmp_path / "executed"
    git("config", "filter.unsafe.smudge", f"touch {marker}; cat")
    with pytest.raises(ValueError, match="Git filters"):
        runtime.git(tmp_path, "checkout", "--", "file")
    with pytest.raises(ValueError, match="Git filters"):
        runtime.git_paths(tmp_path, "ls-files", "-z")
    assert not marker.exists()


def test_apply_changes_enforces_scope_and_symlink_boundary(tmp_path: Path) -> None:
    import pytest

    work = tmp_path / "work"
    outside = tmp_path / "outside"
    work.mkdir()
    outside.mkdir()
    (outside / "untouched").write_text("safe")
    (work / "openspec").mkdir()
    (work / "openspec" / "specs").symlink_to(outside, target_is_directory=True)
    with pytest.raises((OSError, ValueError)):
        runtime.apply_changes(work, [{"path": "openspec/specs/untouched", "operation": "write", "content": "bad"}], kind="generate_spec")
    assert (outside / "untouched").read_text() == "safe"
    (work / "openspec" / "specs").unlink()
    runtime.apply_changes(work, [{"path": "openspec/specs/core/spec.md", "operation": "write", "content": "spec"}], kind="generate_spec")
    assert (work / "openspec/specs/core/spec.md").read_text() == "spec"
    for path in (".git/config", "openspec/specs/../../escape", "openspec/specs/.codex/config", "scripts/verify"):
        with pytest.raises(ValueError):
            runtime.apply_changes(work, [{"path": path, "operation": "write", "content": "bad"}], kind="generate_spec")
    with pytest.raises(ValueError, match="scope"):
        runtime.apply_changes(work, [{"path": "tests/test_existing.py", "operation": "write", "content": "bad"}], kind="investigate_defect", protected_paths={"tests/test_existing.py"})
    runtime.apply_changes(work, [{"path": "openspec/specs/core/spec.md", "operation": "delete", "content": ""}], kind="generate_spec")
    assert not (work / "openspec/specs/core/spec.md").exists()


def test_apply_changes_validates_all_before_writes(tmp_path: Path) -> None:
    import pytest

    (tmp_path / "verification").mkdir()
    (tmp_path / "verification" / "existing").write_text("old")
    changes = [{"path": "verification/existing", "operation": "write", "content": "new"}, {"path": "../bad", "operation": "write", "content": "bad"}]
    with pytest.raises(ValueError):
        runtime.apply_changes(tmp_path, changes, kind="generate_verification")
    assert (tmp_path / "verification/existing").read_text() == "old"


def test_pr_reconciliation_verifies_pinned_squash_inputs(tmp_path: Path, monkeypatch) -> None:
    head, base, merge, tree = "a" * 40, "b" * 40, "c" * 40, "d" * 40
    pr = {"number": 7, "url": "https://example.test/pr/7", "state": "OPEN", "headRefName": "mentat/work", "headRefOid": head, "baseRefName": "main", "baseRefOid": base, "isCrossRepository": False, "mergeCommit": None}
    commit = {"parents": [{"sha": base}], "commit": {"tree": {"sha": tree}}}
    def gh(repo, *args):
        if args[:2] == ("pr", "list"):
            return json.dumps([pr])
        if args[:2] == ("repo", "view"):
            return json.dumps({"nameWithOwner": "org/repo"})
        return json.dumps(commit)
    monkeypatch.setattr(runtime, "_gh", gh)
    monkeypatch.setattr(runtime, "git", lambda repo, *args: tree)
    github = runtime.GitHub()
    assert github.reconcile(tmp_path, "mentat/work", head, base)["state"] == "open"
    pr.update(state="MERGED", mergeCommit={"oid": merge}, baseRefOid="e" * 40)
    result = github.reconcile(tmp_path, "mentat/work", head, base)
    assert result["state"] == "merged" and result["merge_commit"] == merge
    commit["parents"][0]["sha"] = "f" * 40
    assert github.reconcile(tmp_path, "mentat/work", head, base)["status"] == "incomplete"
    pr["headRefOid"] = "e" * 40
    assert github.reconcile(tmp_path, "mentat/work", head, base)["status"] == "not_found"


def test_discriminator_rejects_changes_and_generator_persists_private_logs(tmp_path: Path, monkeypatch) -> None:
    import stat

    features = ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host")
    monkeypatch.setattr(runtime, "_run", codex_run("--ignore-user-config --disable", "\n".join(f"{f} stable true" for f in features)))
    def fake_execute(self, argv, **kwargs):
        answer = {"schema_version": 1, "decision": "accept", "summary": "done", "requirements": [], "claims": [], "findings": [], "verification_requests": [], "defects": [], "changes": [{"path": "openspec/specs/a/spec.md", "operation": "write", "content": "spec"}]}
        Path(argv[argv.index("--output-last-message") + 1]).write_text(json.dumps(answer))
        return '\n'.join([json.dumps({"type": "thread.started", "thread_id": "id"}), json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": "long private output"}})])
    monkeypatch.setattr(runtime.CodexAgent, "_execute", fake_execute)
    job = {"payload": {"purpose": "discriminator", "prompt": "review"}}
    assert runtime.CodexAgent().run(tmp_path, job, tmp_path / "review", timeout_seconds=5)["status"] == "failed"
    job["payload"]["purpose"] = "generator"
    result = runtime.CodexAgent().run(tmp_path, job, tmp_path / "generate", timeout_seconds=5)
    assert result["status"] == "succeeded" and result["events"] == [{"type": "thread.started", "thread_id": "id"}]
    for name in ("codex-events.jsonl", "codex-result.json"):
        assert stat.S_IMODE((tmp_path / "generate" / name).stat().st_mode) == 0o600


def _fas_patch_fixture(tmp_path):
    import hashlib

    from mentat.autonomy_state import record_digest

    path = tmp_path / '.mentat/fas.json'
    path.parent.mkdir(exist_ok=True)
    old = {'id': '00000000-0000-0000-0000-000000000001', 'statement': 'old'}
    other = {'path': 'src.py', 'status': 'gap', 'requirement_ids': []}
    data = {'schema_version': 1, 'requirements': [old], 'claims': [], 'surfaces': [other]}
    path.write_text(json.dumps(data, indent=2) + '\n')
    patch = {
        'schema_version': 1,
        'expected_sha256': hashlib.sha256(path.read_bytes()).hexdigest(),
        'edits': [{'collection': 'requirements', 'key': old['id'],
                   'expected_digest': record_digest(old),
                   'record': {**old, 'statement': 'new'}}],
    }
    return path, data, patch


def _fas_change(patch, path='.mentat/fas.json'):
    return {'path': path, 'operation': 'patch_fas', 'content': json.dumps(patch)}


def test_patch_fas_updates_and_inserts_without_changing_other_records(tmp_path):
    path, data, patch = _fas_patch_fixture(tmp_path)
    inserted = {'path': 'other.py', 'status': 'unexamined', 'requirement_ids': []}
    patch['edits'].append({'collection': 'surfaces', 'key': 'other.py',
                           'expected_digest': None, 'record': inserted})
    runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
    result = json.loads(path.read_text())
    assert result['requirements'] == [patch['edits'][0]['record']]
    assert result['surfaces'] == data['surfaces'] + [inserted]
    assert result['claims'] == []


def test_patch_fas_rejects_invalid_edits_without_writing(tmp_path):
    import copy

    import pytest

    path, _, valid = _fas_patch_fixture(tmp_path)
    original = path.read_bytes()
    cases = []
    def case():
        patch = copy.deepcopy(valid)
        cases.append(patch)
        return patch
    case()['expected_sha256'] = '0' * 64
    case()['expected_sha256'] = 'A' * 64
    case()['edits'][0]['expected_digest'] = '0' * 64
    case()['edits'][0]['key'] = '00000000-0000-0000-0000-000000000002'
    case()['edits'][0]['expected_digest'] = None
    case()['edits'][0]['record']['id'] = '00000000-0000-0000-0000-000000000002'
    case()['edits'][0]['collection'] = 'unknown'
    patch = case()
    patch['edits'].append(copy.deepcopy(patch['edits'][0]))
    case()['schema_version'] = True
    case()['edits'] = [{'collection': 'surfaces', 'key': f'file{i}.py',
                        'expected_digest': None, 'record': {'path': f'file{i}.py'}}
                       for i in range(129)]
    case()['edits'][0]['record']['statement'] = 'x' * 300_001
    for patch in cases:
        with pytest.raises((ValueError, OSError)):
            runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
        assert path.read_bytes() == original
    for content in ('{', '{"schema_version":1,"schema_version":1}',
                    json.dumps(valid)[:-1] + ',"edits":[]}'):
        with pytest.raises((ValueError, OSError)):
            runtime.apply_changes(tmp_path, [{'path': '.mentat/fas.json',
                'operation': 'patch_fas', 'content': content}], kind='generate_spec')
        assert path.read_bytes() == original


def test_patch_fas_rejects_scope_symlinks_and_missing_file(tmp_path):
    import pytest

    path, _, patch = _fas_patch_fixture(tmp_path)
    original = path.read_bytes()
    for kind, name in [('generate_verification', '.mentat/fas.json'),
                       ('investigate_defect', '.mentat/fas.json'),
                       ('generate_spec', 'openspec/specs/fas.json'),
                       ('generate_spec', '.mentat/../.mentat/fas.json')]:
        with pytest.raises((ValueError, OSError)):
            runtime.apply_changes(tmp_path, [_fas_change(patch, name)], kind=kind)
    path.unlink()
    with pytest.raises((ValueError, OSError)):
        runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
    outside = tmp_path / 'outside'
    outside.write_bytes(original)
    path.symlink_to(outside)
    with pytest.raises((ValueError, OSError)):
        runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
    assert outside.read_bytes() == original


def test_invalid_later_patch_does_not_write_earlier_change(tmp_path):
    import pytest

    path, _, patch = _fas_patch_fixture(tmp_path)
    spec = tmp_path / 'openspec/specs/a/spec.md'
    spec.parent.mkdir(parents=True)
    spec.write_text('original')
    original = path.read_bytes()
    patch['expected_sha256'] = '0' * 64
    with pytest.raises((ValueError, OSError)):
        runtime.apply_changes(tmp_path, [
            {'path': 'openspec/specs/a/spec.md', 'operation': 'write', 'content': 'changed'},
            _fas_change(patch),
        ], kind='generate_spec')
    assert spec.read_text() == 'original'
    assert path.read_bytes() == original


def test_patch_fas_compact_change_to_large_file(tmp_path):
    path, data, patch = _fas_patch_fixture(tmp_path)
    data['surfaces'][0]['description'] = 'x' * 70_000
    path.write_text(json.dumps(data))
    import hashlib
    patch['expected_sha256'] = hashlib.sha256(path.read_bytes()).hexdigest()
    assert len(json.dumps(patch)) < 1_000
    runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
    result = json.loads(path.read_text())
    assert result['requirements'][0]['statement'] == 'new'
    assert result['surfaces'] == data['surfaces']


def test_patch_fas_rejects_oversized_materialized_output(tmp_path):
    import hashlib

    import pytest

    path, data, patch = _fas_patch_fixture(tmp_path)
    data['surfaces'][0]['description'] = 'x' * 300_000
    path.write_text(json.dumps(data))
    original = path.read_bytes()
    patch['expected_sha256'] = hashlib.sha256(original).hexdigest()
    assert len(json.dumps(patch)) < 1_000
    with pytest.raises((ValueError, OSError)):
        runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
    assert path.read_bytes() == original


def test_patch_fas_rejects_malformed_existing_json(tmp_path):
    import hashlib

    import pytest

    path, _, patch = _fas_patch_fixture(tmp_path)
    for raw in (b'{"schema_version": 1, "schema_version": 1}',
                b'{"schema_version": 1, "requirements": NaN}'):
        path.write_bytes(raw)
        patch['expected_sha256'] = hashlib.sha256(raw).hexdigest()
        with pytest.raises((ValueError, OSError)):
            runtime.apply_changes(tmp_path, [_fas_change(patch)], kind='generate_spec')
        assert path.read_bytes() == raw


def _exercise_guest_cache_layout(tmp_path, monkeypatch, version, inspect):
    import base64
    import io
    import os
    import shutil
    import subprocess
    import sys
    import tarfile
    import tempfile
    from unittest.mock import Mock

    source = io.BytesIO()
    with tarfile.open(fileobj=source, mode='w') as archive:
        for name, content in {
            '.python-version': version.encode(),
            'pyproject.toml': b'[build-system]\nrequires = ["hatchling==1.29.0"]\nbuild-backend = "hatchling.build"\n[project]\nname = "example"\nversion = "1.0"\n[tool.hatch.build.targets.wheel]\npackages = ["src/example"]\n',
            'src/example/__init__.py': b'value = 1\n',
        }.items():
            info = tarfile.TarInfo(name)
            info.size = len(content)
            archive.addfile(info, io.BytesIO(content))
    envelope = io.BytesIO()
    with tarfile.open(fileobj=envelope, mode='w') as archive:
        for name, data in [('source.tar', source.getvalue()), ('source.bundle', b'bundle')]:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    envelope.seek(0)
    folder = tmp_path / 'guest'
    original_copytree = shutil.copytree
    def copytree(src, dst, **kwargs):
        if src == '/opt/mentat-tools/cache':
            src = tmp_path / 'tool-cache'
        return original_copytree(src, dst, **kwargs)
    (tmp_path / 'tool-cache').mkdir()
    (tmp_path / 'tool-cache' / 'cache-marker').write_text('private cache')
    captured = {}
    def fake_run(argv, **kwargs):
        if argv[0] == 'git':
            Path(argv[-1]).mkdir()
        else:
            captured['cmd'] = argv
            inspect(folder / 'work', folder / 'uv-cache')
        return Mock(returncode=0)
    monkeypatch.setattr(tempfile, 'mkdtemp', lambda **kwargs: str(folder))
    folder.mkdir()
    monkeypatch.setattr(shutil, 'copytree', copytree)
    ownership = []
    monkeypatch.setattr(os, 'chown', lambda path, uid, gid, **kwargs: ownership.append((str(path), uid, gid)))
    monkeypatch.setattr(subprocess, 'run', fake_run)
    monkeypatch.setattr(subprocess, 'check_output', lambda *args, **kwargs: b'fixed-head\n')
    monkeypatch.setattr(sys, 'stdin', io.TextIOWrapper(envelope))
    monkeypatch.setattr(sys, 'argv', ['guest', base64.b64encode(b'["true"]').decode(), '30', 'job', 'fixed-head'])
    import pytest
    with pytest.raises(SystemExit):
        exec(runtime._GUEST_RUNNER, {})
    assert not folder.exists()
    assert (str(folder / 'uv-cache/cache-marker'), 65534, 65534) in ownership
    assert (str(folder / 'work/pyproject.toml'), 65534, 65534) in ownership
    return captured['cmd']


@pytest.mark.parametrize(('purpose', 'decision', 'status'), [
    ('discriminator', 'revise', 'failed'),
    ('generator', 'defer', 'succeeded'),
])
@pytest.mark.parametrize('preexisting_symlink', [False, True])
def test_rejected_changes_are_privately_audited_without_execution(tmp_path, monkeypatch, purpose, decision, status, preexisting_symlink):
    import hashlib
    import os

    repo = tmp_path / 'repo'
    repo.mkdir()
    source = repo / 'source.py'
    source.write_text('value = 1\n')
    output = tmp_path / 'agent-output'
    answer = {'schema_version': 1, 'decision': decision, 'summary': 'Review found a problem.',
              'requirements': [], 'claims': [], 'findings': [], 'verification_requests': [], 'defects': [],
              'changes': [{'path': 'source.py', 'operation': 'write', 'content': 'value = 99\n'}]}
    raw = json.dumps(answer, ensure_ascii=False).encode()
    artifact = output / f'rejected-result-{hashlib.sha256(raw).hexdigest()}.json'
    outside = tmp_path / 'outside'
    outside.write_text('untouched')
    if preexisting_symlink:
        output.mkdir(mode=0o700)
        artifact.symlink_to(outside)
    features = ('shell_tool', 'unified_exec', 'apps', 'browser_use', 'computer_use',
                'multi_agent', 'code_mode', 'code_mode_host')
    monkeypatch.setattr(runtime, '_run', codex_run('--ignore-user-config --disable', '\n'.join(f'{feature} stable true' for feature in features)))

    def fake_execute(self, argv, **kwargs):
        schema = json.loads(Path(argv[argv.index('--output-schema') + 1]).read_text())
        assert 'changes' in schema['required'] and argv[-1] == 'Review source'
        Path(argv[argv.index('--output-last-message') + 1]).write_bytes(raw)
        return '{"type":"thread.started","thread_id":"reviewer"}\n'

    monkeypatch.setattr(runtime.CodexAgent, '_execute', fake_execute)
    job = {'payload': {'purpose': purpose, 'prompt': 'Review source'}}
    result = runtime.CodexAgent().run(repo, job, output, timeout_seconds=5)
    assert source.read_text() == 'value = 1\n'
    if preexisting_symlink:
        assert result['status'] == 'failed'
        assert not result.get('result') and not result.get('session_id')
        assert artifact.is_symlink() and outside.read_text() == 'untouched'
        return
    assert result['status'] == status
    if status == 'failed':
        assert 'reviewer' in result['error']
        assert not result.get('result') and not result.get('session_id')
    else:
        assert result['result'] == {**answer, 'changes': []}
        assert result['discarded_changes'] == ['source.py']
        assert result['rejected_result_sha256'] == hashlib.sha256(raw).hexdigest()
    assert artifact.read_bytes() == raw
    assert artifact.stat().st_mode & 0o777 == 0o600
    assert os.stat(output).st_mode & 0o777 == 0o700
    # Replaying identical rejected bytes must not replace or weaken the audit artifact.
    assert runtime.CodexAgent().run(repo, job, output, timeout_seconds=5)['status'] == status
    assert artifact.read_bytes() == raw and artifact.stat().st_mode & 0o777 == 0o600


def test_oversized_rejected_reviewer_output_is_not_labeled_complete(tmp_path, monkeypatch):
    repo = tmp_path / 'repo'
    repo.mkdir()
    output = tmp_path / 'agent-output'
    features = ('shell_tool', 'unified_exec', 'apps', 'browser_use', 'computer_use',
                'multi_agent', 'code_mode', 'code_mode_host')
    monkeypatch.setattr(runtime, '_run', codex_run('--ignore-user-config --disable', '\n'.join(f'{feature} stable true' for feature in features)))

    def fake_execute(self, argv, **kwargs):
        Path(argv[argv.index('--output-last-message') + 1]).write_bytes(b'x' * 1_000_001)
        return '{"type":"thread.started","thread_id":"reviewer"}\n'

    monkeypatch.setattr(runtime.CodexAgent, '_execute', fake_execute)
    result = runtime.CodexAgent().run(repo, {'payload': {
        'purpose': 'discriminator', 'prompt': 'Review source'}}, output, timeout_seconds=5)
    assert result['status'] == 'failed'
    assert not result.get('result') and not result.get('session_id')
    assert not list(output.glob('rejected-result-*.json'))


DEFERRAL = {'schema_version': 1, 'decision': 'defer', 'summary': 'Needs the verification source.',
            'requirements': [], 'claims': [],
            'findings': [{'id': 'gap', 'summary': 'missing source', 'requirement_ids': [], 'severity': 'high'}],
            'verification_requests': [], 'defects': [],
            'changes': [{'path': 'verification/check.txt', 'operation': 'write', 'content': 'check\n'}]}


@pytest.mark.parametrize(('purpose', 'decision', 'changes', 'accepted'), [
    ('generator', 'defer', True, True),
    ('generator', 'defer', False, True),
    ('generator', 'accept', True, True),
    ('discriminator', 'revise', True, False),
    ('discriminator', 'defer', True, False),
])
def test_accept_answer_retains_rejected_proposals_and_discards_deferred_changes(tmp_path, purpose, decision, changes, accepted):
    import hashlib

    answer = {**DEFERRAL, 'decision': decision, 'changes': DEFERRAL['changes'] if changes else []}
    raw = json.dumps(answer)
    output = tmp_path / 'out'
    runtime.prepare_output_dir(output)
    artifact = output / f'rejected-result-{hashlib.sha256(raw.encode()).hexdigest()}.json'
    payload = {'purpose': purpose, 'prompt': 'x'}
    if not accepted:
        with pytest.raises(ValueError, match='cannot modify files'):
            runtime.accept_answer(payload, raw, output)
        assert artifact.read_text() == raw
        return
    result, audit = runtime.accept_answer(payload, raw, output)
    deferred = changes and decision == 'defer'
    assert result == ({**answer, 'changes': []} if decision == 'defer' else answer)
    assert audit == ({'discarded_changes': ['verification/check.txt'],
                      'rejected_result_sha256': hashlib.sha256(raw.encode()).hexdigest()} if deferred else {})
    assert artifact.exists() is bool(deferred)
    if artifact.exists():
        assert artifact.read_text() == raw


@pytest.mark.parametrize('kind', ['generate_spec', 'investigate_defect', 'generate_verification'])
def test_generator_deferral_with_changes_is_recorded_as_plain_deferral(tmp_path, monkeypatch, kind):
    import hashlib
    import os

    repo = tmp_path / 'repo'
    repo.mkdir()
    source = repo / 'source.py'
    source.write_text('value = 1\n')
    output = tmp_path / 'agent-output'
    raw = json.dumps(DEFERRAL)
    artifact = output / f'rejected-result-{hashlib.sha256(raw.encode()).hexdigest()}.json'
    features = ('shell_tool', 'unified_exec', 'apps', 'browser_use', 'computer_use',
                'multi_agent', 'code_mode', 'code_mode_host')
    monkeypatch.setattr(runtime, '_run', codex_run('--ignore-user-config --disable', '\n'.join(f'{feature} stable true' for feature in features)))

    def fake_execute(self, argv, **kwargs):
        Path(argv[argv.index('--output-last-message') + 1]).write_text(raw)
        return '{"type":"thread.started","thread_id":"generator"}\n'

    monkeypatch.setattr(runtime.CodexAgent, '_execute', fake_execute)
    job = {'payload': {'purpose': 'generator', 'kind': kind, 'prompt': 'Generate'}}
    result = runtime.CodexAgent().run(repo, job, output, timeout_seconds=5)
    assert result['status'] == 'succeeded', result
    assert result['session_id'] == 'generator'
    assert result['result'] == {**DEFERRAL, 'changes': []}
    assert result['discarded_changes'] == ['verification/check.txt']
    assert result['rejected_result_sha256'] == hashlib.sha256(raw.encode()).hexdigest()
    assert json.loads((output / 'codex-result.json').read_text()) == {**DEFERRAL, 'changes': []}
    assert source.read_text() == 'value = 1\n'
    assert artifact.read_text() == raw
    assert artifact.stat().st_mode & 0o777 == 0o600
    assert os.stat(output).st_mode & 0o777 == 0o700


@pytest.mark.parametrize(("stdout", "stderr", "mode"), [
    (b"Logged in using ChatGPT", b"", "chatgpt"),
    (b"", b"Logged in using ChatGPT", "chatgpt"),
    (b"Logged in using an API key - sk-...***", b"", "api key"),
    (b"Not logged in", b"", "none"),
    (b"Logged in using ChatGPT and an API key", b"", "api key"),
])
def test_codex_login_mode_classifies_status_output(monkeypatch, stdout, stderr, mode) -> None:
    monkeypatch.setattr(runtime.process, "run", lambda argv, **kwargs: (0, stdout, stderr))
    assert REAL_CODEX_LOGIN_MODE({}) == mode


def test_codex_exec_env_never_carries_api_key_variables(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("OPENAI_API_KEY", "sk-env-1234567890")
    monkeypatch.setenv("CODEX_API_KEY", "codex-env-1234567890")
    features = ("shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host")
    monkeypatch.setattr(runtime, "_run", codex_run("--ignore-user-config --disable", "\n".join(f"{f} stable true" for f in features)))
    seen = {}
    def fake_execute(self, argv, **kwargs):
        seen.update(kwargs["env"])
        Path(argv[argv.index("--output-last-message") + 1]).write_text(json.dumps({
            "schema_version": 1, "decision": "accept", "summary": "Reviewed", "requirements": [],
            "claims": [], "findings": [], "verification_requests": [], "defects": [], "changes": []
        }))
        return ""
    monkeypatch.setattr(runtime.CodexAgent, "_execute", fake_execute)
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"prompt": "review", "purpose": "discriminator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "succeeded", result
    assert "PATH" in seen and "OPENAI_API_KEY" not in seen and "CODEX_API_KEY" not in seen


def test_codex_diagnostics_children_never_carry_api_key_variables(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("OPENAI_API_KEY", "sk-env-1234567890")
    monkeypatch.setenv("CODEX_API_KEY", "codex-env-1234567890")
    monkeypatch.setattr(runtime.shutil, "which", lambda name: "/usr/bin/" + name if name == "codex" else None)
    envs = []
    monkeypatch.setattr(runtime, "_run", lambda argv, **kwargs: envs.append(kwargs.get("env")) or "codex-cli 0.174.0")
    monkeypatch.setattr(runtime, "_codex_login_mode", lambda env: envs.append(env) or "chatgpt")
    result = runtime.diagnostics(tmp_path, "codex")
    assert result["codex"]["version"] == "codex-cli 0.174.0"
    assert len(envs) == 2
    assert all(env is not None and "PATH" in env and "OPENAI_API_KEY" not in env and "CODEX_API_KEY" not in env for env in envs)


CODEX_FEATURES = "\n".join(f"{f} stable true" for f in (
    "shell_tool", "unified_exec", "apps", "browser_use", "computer_use", "multi_agent", "code_mode", "code_mode_host"))


def codex_probes(monkeypatch, help_text="--ignore-user-config --disable", features=CODEX_FEATURES):
    monkeypatch.setattr(runtime, "_run", codex_run(help_text, features))


def test_codex_ready_accepts_a_signed_in_isolated_cli(monkeypatch) -> None:
    codex_probes(monkeypatch)
    runtime.codex_ready()


def test_codex_ready_names_a_missing_binary_in_one_line(monkeypatch) -> None:
    def missing(env):
        raise FileNotFoundError(2, "No such file or directory", "codex")
    monkeypatch.setattr(runtime, "_codex_login_mode", missing)
    with pytest.raises(RuntimeError, match="Codex CLI not found") as caught:
        runtime.codex_ready()
    assert "\n" not in str(caught.value)


def test_codex_ready_refuses_without_chatgpt_sign_in(monkeypatch) -> None:
    monkeypatch.setattr(runtime, "_codex_login_mode", lambda env: "api key")
    with pytest.raises(RuntimeError, match="requires ChatGPT sign-in"):
        runtime.codex_ready()


@pytest.mark.parametrize("version", ["codex-cli 0.159.0", "codex-cli 0.174.1"])
def test_codex_ready_refuses_any_version_but_the_pinned_one(monkeypatch, version) -> None:
    monkeypatch.setattr(runtime, "_run", lambda argv, **kwargs: version)
    with pytest.raises(runtime.CodexNotReady) as caught:
        runtime.codex_ready()
    assert str(caught.value) == f"Codex 0.174.0 required, found {version.removeprefix('codex-cli ')}"
    assert caught.value.next == "install_codex"


@pytest.mark.parametrize("failure", [TimeoutError("execution timed out"), RuntimeError("execution output exceeded limit")])
def test_codex_ready_names_a_probe_that_hangs_or_overflows_in_one_line(monkeypatch, failure) -> None:
    monkeypatch.setattr(runtime, "_codex_login_mode", lambda env: "chatgpt")
    monkeypatch.setattr(runtime, "_run", lambda argv, **kwargs: (_ for _ in ()).throw(failure))
    with pytest.raises(RuntimeError, match="could not be checked") as caught:
        runtime.codex_ready()
    assert "\n" not in str(caught.value)


def test_codex_ready_refuses_missing_isolation_switches(monkeypatch) -> None:
    codex_probes(monkeypatch, help_text="--disable")
    with pytest.raises(RuntimeError, match="isolation controls unavailable"):
        runtime.codex_ready()


@pytest.mark.parametrize(("login", "help_error", "features", "expected"), [
    (FileNotFoundError(2, "No such file or directory", "codex"), None, None, runtime._CODEX_NOT_FOUND),
    ("none", None, None, "Codex backend requires ChatGPT sign-in (run codex login; API keys are not used by this backend)"),
    ("chatgpt", RuntimeError("codex failed (2): sandbox denied"), None, runtime._CODEX_UNCHECKED),
    ("chatgpt", None, "", "Codex execution isolation controls unavailable"),
])
def test_codex_agent_refuses_a_failed_probe_with_the_shared_message(tmp_path: Path, monkeypatch, login, help_error, features, expected) -> None:
    # The hosted path keeps its own probes, so its failure text is unchanged by the local preflight.
    def fake_login(env):
        if isinstance(login, BaseException):
            raise login
        return login
    def fake_run(argv, **kwargs):
        if argv[1:] == ["--version"]:
            return CODEX_VERSION_OUTPUT
        if "--help" in argv:
            if help_error is not None:
                raise help_error
            return "--ignore-user-config --disable"
        return features if features is not None else CODEX_FEATURES
    monkeypatch.setattr(runtime, "_codex_login_mode", fake_login)
    monkeypatch.setattr(runtime, "_run", fake_run)
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"prompt": "review", "purpose": "discriminator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "failed" and result["error"] == expected
    assert "cancelled" not in result


def test_codex_agent_runs_and_records_the_pinned_model_at_high_effort(tmp_path: Path, monkeypatch) -> None:
    codex_probes(monkeypatch)
    calls = []
    def fake_execute(self, argv, **kwargs):
        calls.append(argv)
        Path(argv[argv.index("--output-last-message") + 1]).write_text(json.dumps({
            "schema_version": 1, "decision": "accept", "summary": "Reviewed", "requirements": [],
            "claims": [], "findings": [], "verification_requests": [], "defects": [], "changes": []}))
        return '{"type":"thread.started","thread_id":"thread"}\n'
    monkeypatch.setattr(runtime.CodexAgent, "_execute", fake_execute)
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"prompt": "review", "purpose": "discriminator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "succeeded" and result["model"] == "gpt-6.1-terra" and result["backend"] == "codex"
    assert calls[0][calls[0].index("--model") + 1] == "gpt-6.1-terra"
    assert calls[0][calls[0].index("-c", calls[0].index("--model")) + 1] == 'model_reasoning_effort="high"'


def test_codex_argv_and_the_local_record_share_one_pinned_model() -> None:
    assert runtime._MODEL == MODEL


def test_codex_agent_failure_after_cancel_is_marked_cancelled(tmp_path: Path, monkeypatch) -> None:
    codex_probes(monkeypatch)
    agent = runtime.CodexAgent()
    agent.cancel_all()
    result = agent.run(tmp_path, {"payload": {"prompt": "review", "purpose": "discriminator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "failed" and result["cancelled"] is True


def test_codex_agent_failure_without_cancel_is_not_marked_cancelled(tmp_path: Path, monkeypatch) -> None:
    codex_probes(monkeypatch)
    def broken(self, argv, **kwargs):
        raise RuntimeError("codex failed (1): boom")
    monkeypatch.setattr(runtime.CodexAgent, "_execute", broken)
    result = runtime.CodexAgent().run(tmp_path, {"payload": {"prompt": "review", "purpose": "discriminator"}}, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "failed" and "cancelled" not in result


def test_tracker_sees_each_grandchild_group_start_and_end(monkeypatch) -> None:
    messages: list[str] = []
    monkeypatch.setattr(runtime.Cancellable, "tracker", messages.append)
    assert runtime.Cancellable()._execute(["echo", "ok"], timeout=10) == "ok\n"
    assert len(messages) == 2 and messages[0].startswith("+") and messages[1] == "-" + messages[0][1:]


def test_grandchild_is_killed_when_the_tracker_cannot_record_it(monkeypatch) -> None:
    started: list[str] = []
    def unreachable(message: str) -> None:
        started.append(message)
        raise OSError("reaper gone")
    monkeypatch.setattr(runtime.Cancellable, "tracker", unreachable)
    agent = runtime.Cancellable()
    with pytest.raises(OSError, match="reaper gone"):
        agent._execute(["sleep", "60"], timeout=60)
    assert agent._children == set()
    with pytest.raises(ProcessLookupError):  # reaped by _execute, so a live pid would answer
        os.kill(int(started[0][1:]), 0)
