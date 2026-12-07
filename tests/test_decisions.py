"""The decision journal: chain validation, self digests, torn writes, rollback, concurrency and the writer boundary."""

import ast
import errno
import fnmatch
import json
import multiprocessing
import os
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from typer.testing import CliRunner

import mentat
from mentat import cli, decision_store, decisions, evidence, service
from mentat.canonical import decode_json, digest, json_bytes
from mentat.decisions import DecisionError

SCOPE = {"repo": "/work/repo", "base": "a" * 40, "runner": "host", "contract_digest": "b" * 64}
GENESIS = "0" * 64
TIME = "2026-01-01T00:00:00+00:00"


def _scope(n: int) -> dict:
    return {**SCOPE, "contract_digest": f"{n:064x}"}


def _record(state: Path, *, kind: str, subject: dict, choice: str, request_id: str, reason: str | None = None):
    with decision_store.locked(state):
        return decision_store.append(state, decisions.read(state), kind=kind, subject=subject, choice=choice,
                                     request_id=request_id, actor="cli_tty", reason=reason)


def _approve(state: Path, n: int, scope: dict | None = None) -> dict:
    subject = {**(_scope(n) if scope is None else scope), "approved_at": f"2026-01-01T00:{n // 60:02d}:{n % 60:02d}+00:00"}
    return _record(state, kind=decisions.APPROVAL, subject=subject, choice="approve", request_id=f"req-{n}")


def _store_pending(state: Path, token: str, expires: str | None = None) -> None:
    subject = {**_scope(7), "approved_at": TIME}
    future = (datetime.now(UTC) + timedelta(seconds=300)).isoformat()
    record = {"kind": decisions.APPROVAL, "subject": subject, "subjectDigest": digest(json_bytes(subject)),
              "choice": "approve", "requestId": f"pend-{token}", "expiresAt": expires or future, "revalidate": {}}
    decision_store.store_pending(state, token, record)


def _claim_file(state: Path, token: str) -> Path:
    pending = decision_store._pending_path(state, token)
    os.rename(pending, pending.with_suffix(".claimed"))
    return pending.with_suffix(".claimed")


def test_claimed_but_absent_token_is_in_progress_and_unknown_token_is_stale(journal):
    state, _ = journal
    _store_pending(state, "tok-claimed")
    _claim_file(state, "tok-claimed")
    with pytest.raises(DecisionError, match="commit in progress") as in_progress:
        decision_store.claim(state, "tok-claimed", "pend-tok-claimed")
    assert in_progress.value.code == "internal"
    with pytest.raises(DecisionError) as unknown:
        decision_store.claim(state, "never-issued", "pend-tok-claimed")
    assert unknown.value.code == "stale"


def test_pending_sweep_removes_only_expired_files_and_counts_unreadable_ones(journal, monkeypatch):
    state, _ = journal
    past = (datetime.now(UTC) - timedelta(seconds=1)).isoformat()
    _store_pending(state, "live")
    _store_pending(state, "expired", expires=past)
    _store_pending(state, "unreadable")
    _store_pending(state, "claimed-live")
    _claim_file(state, "claimed-live")
    _store_pending(state, "claimed-expired", expires=past)
    _claim_file(state, "claimed-expired")
    garbage = decision_store._pending_path(state, "garbage")
    garbage.write_bytes(b"{")
    unreadable = decision_store._pending_path(state, "unreadable")
    real_read = evidence.read_json

    def read(path):
        if path == unreadable:
            raise PermissionError("simulated unreadable pending file")
        return real_read(path)

    monkeypatch.setattr(evidence, "read_json", read)
    assert decision_store.pending_count(state) == 2  # the live token and the unreadable one
    remaining = {path.name for path in (state / "decisions" / "pending").iterdir()}
    assert remaining == {decision_store._pending_path(state, "live").name, unreadable.name,
                         decision_store._pending_path(state, "claimed-live").with_suffix(".claimed").name}


def test_failed_release_is_internal_and_never_reports_retry(journal, monkeypatch):
    state, _ = journal
    _store_pending(state, "tok-release")
    claimed = _claim_file(state, "tok-release")

    def fail(source, target):
        raise OSError("simulated rename failure")

    monkeypatch.setattr(os, "rename", fail)
    with pytest.raises(DecisionError, match="could not be returned to pending") as failed:
        decision_store.release(claimed)
    assert failed.value.code == "internal"


@pytest.mark.parametrize("failure", [OSError("simulated sync failure after the write"), KeyboardInterrupt()],
                         ids=["ordinary-error", "keyboard-interrupt"])
def test_failure_after_the_write_rolls_back_and_only_ordinary_errors_are_mapped(journal, monkeypatch, failure):
    state, path = journal
    before = path.read_bytes()

    def fail(fd):
        raise failure

    monkeypatch.setattr(decision_store, "_sync", fail)
    if isinstance(failure, KeyboardInterrupt):
        with pytest.raises(KeyboardInterrupt):
            _approve(state, 4)
    else:
        with pytest.raises(DecisionError) as mapped:
            _approve(state, 4)
        assert mapped.value.code == "internal"
        assert mapped.value.args[0].startswith("Decision write outcome is unknown")
    assert path.read_bytes() == before


def _approve_many(state: Path, start: int) -> None:
    for n in range(start, start + 3):
        _approve(state, n)


def _evaluation(run_id: str = "a" * 32) -> dict:
    return {"runId": run_id, "manifest": "e" * 64, "revision": "c" * 40, "scope": SCOPE,
            "approval": {**SCOPE, "approved_at": TIME}}


def _sealed(entries: list[dict], *, kind: str, subject: dict, choice: str, request_id: str) -> bytes:
    """A journal line at the end of entries, sealed by hand, for tests that write past the writer."""
    body = {"seq": len(entries) + 1, "prev": entries[-1]["digest"] if entries else GENESIS, "at": TIME,
            "kind": kind, "subject": subject, "subjectDigest": digest(json_bytes(subject)), "choice": choice,
            "requestId": request_id, "actor": "cli_tty"}
    return json_bytes({**body, "digest": digest(json_bytes(body))})


@pytest.fixture
def journal(tmp_path):
    state = evidence.state_directory(tmp_path / "state")
    for n in (1, 2, 3):
        _approve(state, n)
    return state, state / "decisions" / decisions.JOURNAL


def test_valid_chain_reads_every_entry_in_order(journal):
    state, path = journal
    entries = decisions.read(state)
    assert [entry["seq"] for entry in entries] == [1, 2, 3]
    assert entries[0]["prev"] == GENESIS
    assert [entry["prev"] for entry in entries[1:]] == [entry["digest"] for entry in entries[:-1]]
    assert path.stat().st_mode & 0o777 == 0o600


def _edit_subject(lines, index):
    entry = decode_json(lines[index])
    entry["subject"]["approved_at"] = "2030-01-01T00:00:00+00:00"
    return [*lines[:index], json_bytes(entry), *lines[index + 1:]]


def _break_prev(lines, index):
    entry = decode_json(lines[index])
    entry["prev"] = GENESIS
    return [*lines[:index], json_bytes(entry), *lines[index + 1:]]


@pytest.mark.parametrize(
    ("damage", "entry"),
    [
        (lambda lines: _edit_subject(lines, 1), 2),
        (lambda lines: [lines[0], lines[1].replace(b":", b": ", 1), lines[2]], 2),
        (lambda lines: [lines[0], lines[2]], 2),
        (lambda lines: [lines[1], lines[0], lines[2]], 1),
        (lambda lines: _break_prev(lines, 2), 3),
    ],
    ids=["edited", "not-canonical", "removed", "reordered", "broken-prev"],
)
def test_tampered_journal_fails_closed_at_the_first_bad_entry(journal, damage, entry):
    state, path = journal
    path.write_bytes(b"".join(damage(path.read_bytes().splitlines(keepends=True))))
    with pytest.raises(ValueError, match=rf"^Decision journal is invalid at entry {entry}:"):
        decisions.read(state)


def _edit_final(key: str, value):
    def edit(entry: dict) -> None:
        if key == "approved_at":
            entry["subject"]["approved_at"] = value
        else:
            entry[key] = value
    return edit


@pytest.mark.parametrize(
    "edit",
    [
        _edit_final("at", "2030-01-01T00:00:00+00:00"),
        _edit_final("actor", "cockpit_local_operator"),
        _edit_final("requestId", "req-9"),
        _edit_final("choice", "reject"),
        _edit_final("approved_at", "2030-01-01T00:00:00+00:00"),
        _edit_final("subjectDigest", GENESIS),
        _edit_final("prev", GENESIS),
        _edit_final("seq", 2),
        _edit_final("digest", GENESIS),
    ],
    ids=["at", "actor", "requestId", "choice", "subject", "subjectDigest", "prev", "seq", "digest"],
)
def test_one_field_edited_in_the_final_line_fails_at_that_line(journal, edit):
    state, path = journal
    lines = path.read_bytes().splitlines(keepends=True)
    entry = decode_json(lines[2])
    edit(entry)
    path.write_bytes(b"".join([*lines[:2], json_bytes(entry)]))
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 3:"):
        decisions.read(state)


def test_decision_list_stops_at_the_message_budget_and_says_so(journal, monkeypatch):
    state, _ = journal
    monkeypatch.setattr(service, "MAX_MESSAGE", 2 * len(json_bytes(decisions.read(state)[0])) + 1)
    listed = service.list_entries(state)
    assert [entry["seq"] for entry in listed["entries"]] == [3]
    assert listed["truncated"] is True
    assert service.list_entries(state, limit=3)["truncated"] is True
    assert service.list_entries(state, kind=decisions.APPROVAL, limit=1)["entries"][0]["seq"] == 3


def test_decision_list_budget_is_half_the_frame_limit():
    assert service.MAX_MESSAGE // 2 == 500_000


def test_decisions_list_json_carries_truncated_and_text_mode_says_so(journal, monkeypatch):
    state, _ = journal
    monkeypatch.setattr(service, "MAX_MESSAGE", 2 * len(json_bytes(decisions.read(state)[0])) + 1)
    as_json = CliRunner().invoke(cli.app, ["--state", str(state), "decisions", "list", "--json"])
    assert json.loads(as_json.stdout)["truncated"] is True
    as_text = CliRunner().invoke(cli.app, ["--state", str(state), "decisions", "list"])
    assert "Output truncated" in as_text.output


def test_unterminated_final_line_is_ignored_and_the_next_append_removes_it(journal):
    state, path = journal
    torn = b'{"seq":4,"prev":"'  # a write cut short before its newline
    path.write_bytes(path.read_bytes() + torn)
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3]
    _approve(state, 4)
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3, 4]
    assert torn not in path.read_bytes()


def test_failed_sync_rolls_the_append_back_and_reports_internal(journal, monkeypatch):
    state, path = journal
    before = path.read_bytes()

    def fail(fd):
        raise OSError("simulated fsync failure after the line reached the file")

    monkeypatch.setattr(decision_store, "_sync", fail)
    with pytest.raises(DecisionError) as failed:
        _approve(state, 4)
    assert failed.value.code == "internal"
    assert path.read_bytes() == before
    monkeypatch.undo()
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3]


def test_partial_write_then_error_leaves_nothing_past_the_committed_line(journal, monkeypatch):
    state, path = journal
    before = path.read_bytes()
    real_write = os.write

    def partial(fd, data):
        real_write(fd, bytes(data[:10]))
        raise OSError("simulated write failure after part of the line reached the file")

    monkeypatch.setattr(os, "write", partial)
    with pytest.raises(DecisionError) as failed:
        _approve(state, 4)
    monkeypatch.undo()
    assert failed.value.code == "internal"
    assert path.read_bytes() == before
    _approve(state, 4)
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3, 4]


def test_failed_directory_sync_is_internal_and_rolled_back(journal, monkeypatch):
    state, path = journal
    before = path.read_bytes()
    real_sync = evidence.sync_directory

    def fail_for_journal(directory):
        if directory.name == "decisions":
            raise OSError("simulated directory sync failure")
        real_sync(directory)

    monkeypatch.setattr(evidence, "sync_directory", fail_for_journal)
    with pytest.raises(DecisionError) as failed:
        _approve(state, 4)
    assert failed.value.code == "internal"
    assert path.read_bytes() == before


@pytest.mark.parametrize(("code", "fallback"), [(errno.EINVAL, True), (errno.ENOTSUP, True), (errno.EIO, False)])
def test_full_fsync_refused_by_the_volume_falls_back_to_fsync(tmp_path, monkeypatch, code, fallback):
    calls = []

    def refuse(fd, command):
        calls.append("F_FULLFSYNC")
        raise OSError(code, "refused")

    monkeypatch.setattr(decision_store.fcntl, "F_FULLFSYNC", 51, raising=False)
    monkeypatch.setattr(decision_store.fcntl, "fcntl", refuse)
    monkeypatch.setattr(decision_store.os, "fsync", lambda fd: calls.append("fsync"))
    with open(tmp_path / "file", "wb") as stream:
        if fallback:
            decision_store._sync(stream.fileno())
        else:
            with pytest.raises(OSError):
                decision_store._sync(stream.fileno())
    assert calls == (["F_FULLFSYNC", "fsync"] if fallback else ["F_FULLFSYNC"])


def test_second_approval_of_a_scope_is_refused_by_the_writer_and_the_reader(journal):
    state, path = journal
    with pytest.raises(DecisionError) as refused:
        _approve(state, 4, scope=_scope(1))  # same scope, different approved_at
    assert refused.value.code == "conflict"
    assert "already approved" in str(refused.value)
    line = _sealed(decisions.read(state), kind=decisions.APPROVAL,
                   subject={**_scope(1), "approved_at": "2026-02-01T00:00:00+00:00"},
                   choice="approve", request_id="req-9")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 4: Contract is already approved$"):
        decisions.read(state)


def test_a_changed_contract_is_a_new_scope_and_can_be_approved(journal):
    state, _ = journal
    changed = {**SCOPE, "contract_digest": "e" * 64}
    _approve(state, 4, scope=changed)
    assert decisions.current_approval(decisions.read(state), changed)["subject"]["contract_digest"] == "e" * 64


def test_writer_refuses_a_repeated_request_id(journal):
    state, _ = journal
    with pytest.raises(DecisionError) as refused:
        _record(state, kind=decisions.APPROVAL, subject={**_scope(9), "approved_at": TIME},
                choice="approve", request_id="req-1")
    assert refused.value.code == "conflict"
    assert "Request ID already used" in str(refused.value)


def test_writer_applies_the_review_transitions_the_reader_applies(journal):
    state, _ = journal
    _record(state, kind=decisions.REVIEW, subject=_evaluation(), choice="reject", request_id="rev-1",
            reason="not ready")
    for kind, choice in ((decisions.REVIEW, "defer"), (decisions.ACCEPTANCE, "accept")):
        with pytest.raises(DecisionError) as refused:
            _record(state, kind=kind, subject=_evaluation(), choice=choice, request_id=f"{choice}-2",
                    reason="later" if kind == decisions.REVIEW else None)
        assert refused.value.code == "conflict"
        assert "not valid for the current review state" in str(refused.value)
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3, 4]


def test_separate_processes_append_one_chain(tmp_path):
    state = evidence.state_directory(tmp_path / "state")
    context = multiprocessing.get_context("spawn")
    workers = [context.Process(target=_approve_many, args=(state, 10 * index)) for index in range(8)]
    for worker in workers:
        worker.start()
    for worker in workers:
        worker.join()
    assert [worker.exitcode for worker in workers] == [0] * 8
    entries = decisions.read(state)
    assert [entry["seq"] for entry in entries] == list(range(1, 25))
    assert sorted(entry["requestId"] for entry in entries) == sorted(
        f"req-{n}" for index in range(8) for n in range(10 * index, 10 * index + 3))


WRITERS = {"service", "decision_store", "bridge", "cli"}
GUARDED = ("autonomy*.py", "audit*.py", "local_*.py", "verification.py", "runner.py", "evidence.py")


def _imports(package: Path, name: str, modules: set[str]) -> set[str]:
    """The package modules a module imports, anywhere in its code, including imports inside functions."""
    found = set()
    for node in ast.walk(ast.parse((package / f"{name}.py").read_text(encoding="utf-8"))):
        if isinstance(node, ast.ImportFrom):
            parts = (node.module or "").split(".")
            if node.level == 0 and parts[0] != "mentat":
                continue
            if parts[0] == "mentat":
                parts = parts[1:]
            found.update(parts[:1])
            found.update(alias.name for alias in node.names)
        elif isinstance(node, ast.Import):
            for alias in node.names:
                parts = alias.name.split(".")
                if parts[0] == "mentat" and len(parts) > 1:
                    found.add(parts[1])
    return found & modules


def test_guarded_modules_cannot_reach_the_decision_writer():
    package = Path(mentat.__file__).parent
    modules = {path.stem for path in package.glob("*.py")}
    guarded = sorted(name for name in modules if any(fnmatch.fnmatch(f"{name}.py", pattern) for pattern in GUARDED))
    assert len(guarded) > 15
    for start in guarded:
        seen, queue = {start}, [start]
        while queue:
            current = queue.pop()
            assert current not in WRITERS, f"{start} can reach the decision writer through {current}"
            for dependency in _imports(package, current, modules) - seen:
                seen.add(dependency)
                queue.append(dependency)
