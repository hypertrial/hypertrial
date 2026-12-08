"""Public projection uses real Git observations and excludes private state."""
import json
import subprocess

import pytest

from mentat.autonomy_projection import project
from mentat.autonomy_state import Store


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def test_projection_fails_closed_without_executing_repository_helpers(tmp_path):
    repo = tmp_path / "repo"
    subprocess.run(["git", "init", "-q", str(repo)], check=True)
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.com")
    (repo / "source.py").write_text("pass\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    head = git(repo, "rev-parse", "HEAD")
    store = Store(tmp_path / "state.sqlite")
    session = store.new_session(str(repo), head, head, {}, 1, 1000)
    store.put_record(session, "claim", {"id": "claim", "statement": "honest project prose",
                     "status": "unattempted", "prompt": "PRIVATE_PROMPT_SENTINEL"})
    store.append_event(session, "human_feedback", {"message": "PRIVATE_FEEDBACK_SENTINEL"})
    marker = tmp_path / "helper-executed"
    git(repo, "config", "core.fsmonitor", f"touch {marker}")
    snapshot = project(store.integration_snapshot(session), store_path=store.path)
    encoded = json.dumps(snapshot)
    assert not marker.exists()
    assert snapshot["freshness"]["status"] == "unknown"
    assert snapshot["claims"][0]["freshness"] == "stale"
    assert "honest project prose" in encoded
    assert "PRIVATE_PROMPT_SENTINEL" not in encoded
    assert "PRIVATE_FEEDBACK_SENTINEL" not in encoded
    assert str(tmp_path) not in encoded


def test_snapshot_projection_keeps_public_claims_and_inventory_without_private_state(tmp_path):
    repo = tmp_path / "repo"
    subprocess.run(["git", "init", "-q", str(repo)], check=True)
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.com")
    (repo / "source.py").write_text("pass\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    head = git(repo, "rev-parse", "HEAD")
    store = Store(tmp_path / "state.sqlite")
    session = store.new_session(str(repo), head, head, {}, 1, 1000)
    store.put_record(session, "claim", {"id": "claim", "statement": "Public project statement",
                     "status": "unattempted", "prompt": "PRIVATE_PROMPT_SENTINEL"})
    store.append_event(session, "inventory", {"surfaces": [
        {"path": "source.py", "category": "application", "status": "unmapped", "revision": head}
    ], "count": 1, "status": "unexamined"})
    store.append_event(session, "human_feedback", {"message": "PRIVATE_FEEDBACK_SENTINEL"})
    snapshot = project(store.integration_snapshot(session), store_path=store.path)
    encoded = json.dumps(snapshot)
    assert [(c["statement"], c["status"]) for c in snapshot["claims"]] == [("Public project statement", "unattempted")]
    assert snapshot["inventory"] == [{"path": "source.py", "status": "unmapped",
                                      "reason": "Initial inventory; mapping has not been assessed."}]
    assert "PRIVATE_PROMPT_SENTINEL" not in encoded
    assert "PRIVATE_FEEDBACK_SENTINEL" not in encoded
    assert str(tmp_path) not in encoded


def test_projection_deadline_never_returns_success():
    import time

    import pytest

    started = time.monotonic()
    with pytest.raises((ValueError, TimeoutError)):
        project({"session": {"repo": "/missing"}}, timeout=0.000001)
    assert time.monotonic() - started < 3


def test_projection_supervisor_kills_timed_out_child_process_group(tmp_path):
    import sys
    import time

    import pytest

    from mentat import process

    marker = tmp_path / "descendant-survived"
    descendant = f"import pathlib,time; time.sleep(1); pathlib.Path({str(marker)!r}).write_text('alive')"
    parent = f"import subprocess,sys,time; subprocess.Popen([sys.executable,'-c',{descendant!r}]); time.sleep(20)"
    with pytest.raises((TimeoutError, subprocess.TimeoutExpired)):
        process.run([sys.executable, "-c", parent], output_limit=4096, timeout=0.3)
    time.sleep(1.2)
    assert not marker.exists()


def test_inventory_projection_preserves_unmapped_surfaces(tmp_path):
    store = Store(tmp_path / "state.sqlite")
    session = store.new_session(str(tmp_path / "missing"), "a" * 40, "a" * 40, {}, 1, 1000)
    store.append_event(session, "inventory", {"surfaces": [
        {"path": "src/app.py", "category": "application", "status": "unmapped", "revision": "a" * 40},
        {"path": "tests/test_app.py", "category": "verification-infrastructure", "status": "unmapped", "revision": "a" * 40},
    ], "count": 2, "status": "unexamined"})
    result = project(store.integration_snapshot(session), store_path=store.path)
    assert result["inventory"] == [
        {"path": "src/app.py", "status": "unmapped", "reason": "Initial inventory; mapping has not been assessed."},
        {"path": "tests/test_app.py", "status": "unmapped", "reason": "Initial inventory; mapping has not been assessed."},
    ]


def test_inventory_mapping_requires_current_reviewed_requirement_at_base(tmp_path, monkeypatch):
    from mentat.autonomy import digest
    from mentat.autonomy_projection import _project_inner

    head = "a" * 40
    store = Store(tmp_path / "state.sqlite")
    session = store.new_session(str(tmp_path / "repo"), head, head, {}, 1, 1000)
    store.append_event(session, "authority_pinned", {"digest": "policy"})
    store.append_event(session, "toolchain_pinned", {"identity": {}})
    store.append_event(session, "inventory", {"surfaces": [
        {"path": "app.py", "status": "unmapped"}, {"path": "other.py", "status": "unmapped"}
    ], "count": 2, "status": "unexamined"})
    requirement = {"id": "req", "area": "functional", "origin": "observed", "statement": "Behavior",
                   "citations": [{"path": "app.py", "revision": head}]}
    store.put_record(session, "requirement", requirement)
    store.append_event(session, "fas_reviewed", {"head": "b" * 40, "claims": {},
                                                  "requirements": {"req": digest(requirement)}})
    monkeypatch.setattr("mentat.autonomy_projection._check_git_config", lambda *_: None)
    monkeypatch.setattr("mentat.autonomy_projection._git", lambda *_: "")
    monkeypatch.setattr("mentat.autonomy_projection._observe", lambda *_: (head, False, "policy", {}))
    raw = store.integration_snapshot(session)
    assert [item["status"] for item in _project_inner(raw)["inventory"]] == ["mapped", "unmapped"]
    raw["requirements"][0]["statement"] = "Changed after review"
    assert [item["status"] for item in _project_inner(raw)["inventory"]] == ["unmapped", "unmapped"]


@pytest.mark.parametrize("argv", [["sh", "-c", "echo token=abc"], ["python3", "/tmp/check.py"]])
def test_secret_like_check_command_keeps_finding_summary(argv):
    from mentat.autonomy_final_review import failed_checks_note
    from mentat.autonomy_projection import _FIELDS, _record

    summary = "Protected checks did not pass on the proposed commit" + failed_checks_note(
        {"checks": [{"command": argv, "status": "failed", "returncode": 1}]}, [])
    projected = _record({"id": "f", "status": "inconclusive", "summary": summary}, _FIELDS["findings"], [], None)
    assert projected["summary"] == (
        "Protected checks did not pass on the proposed commit. Failing checks: "
        "a command not shown (added by the generator) failed with exit code 1.")
    assert "summary" not in projected["unavailable_fields"]


def test_clean_still_omits_raw_secret_like_summary():
    from mentat.autonomy_projection import _clean

    with pytest.raises(ValueError, match="private or oversized text omitted"):
        _clean("Protected checks did not pass: token=abc", [])


def test_sk_prefix_is_a_secret_only_at_a_word_start():
    from mentat.autonomy_projection import private_text

    assert not private_text("Review task-level and risk-free changes")
    assert private_text("key sk-ab is in use") and private_text("KEY SK-AB12 is in use")
    assert private_text("KEY_sk-ab12") and private_text("x-sk-ab12") and private_text("api-key-sk-proj-ab12")
