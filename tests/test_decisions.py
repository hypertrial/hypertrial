"""The decision journal: chain validation, self digests, torn writes, rollback, concurrency and the writer boundary."""

import ast
import errno
import fnmatch
import json
import multiprocessing
import os
import shutil
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from typer.testing import CliRunner

import mentat
from mentat import cli, decision_store, decisions, evidence, service
from mentat.canonical import decode_json, digest, json_bytes
from mentat.decisions import DecisionError

SCOPE = {"repo": "/work/repo", "base": "a" * 40, "contract_digest": "b" * 64}
GENESIS = "0" * 64
TIME = "2026-01-01T00:00:00+00:00"
WORKSPACE = "5f0c6a4e-2b7d-4c8e-9a1f-3d6b8e2c4a70"
AUDIT = "9c1e4f7a2b3d4e5f8a6b7c8d9e0f1a2b"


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


def _sealed(entries: list[dict], *, kind: str, subject: dict, choice: str, request_id: str,
            reason: str | None = None) -> bytes:
    """A journal line at the end of entries, sealed by hand, for tests that write past the writer."""
    body = {"seq": len(entries) + 1, "prev": entries[-1]["digest"] if entries else GENESIS, "at": TIME,
            "kind": kind, "subject": subject, "subjectDigest": digest(json_bytes(subject)), "choice": choice,
            "requestId": request_id, "actor": "cli_tty"}
    if reason is not None:
        body["reason"] = reason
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
        _edit_final("actor", "duke_local_operator"),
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


def _gate_a(n: int = 1) -> dict:
    return {"workspaceId": WORKSPACE, "copy": f"/assurance-copies/{WORKSPACE}", "revision": "c" * 40,
            "scopeDigest": f"{n:064x}", "fasDigest": "d" * 64, "workspaceDigest": "e" * 64,
            "imageId": "sha256:" + "f" * 64}


def _gate_b(obligation: str = "XCHG-002", audit: str = AUDIT) -> dict:
    return {"auditId": audit, "obligationId": obligation, "compositionDigest": "1" * 64}


def _scope_approve(state: Path, n: int = 1, request_id: str | None = None) -> dict:
    return _record(state, kind=decisions.SCOPE_APPROVAL, subject=_gate_a(n), choice="approve",
                   request_id=request_id or f"scope-{n}")


def _rule(state: Path, choice: str, request_id: str, reason: str | None = None, *,
          obligation: str = "XCHG-002", audit: str = AUDIT) -> dict:
    return _record(state, kind=decisions.RULE_DECISION, subject=_gate_b(obligation, audit), choice=choice,
                   request_id=request_id, reason=reason)


BASE_KEYS = {"seq", "prev", "at", "kind", "subject", "subjectDigest", "choice", "requestId", "actor", "digest"}


def test_scope_and_rule_entries_have_their_exact_keys_and_chain(journal):
    state, _ = journal
    _scope_approve(state)
    _rule(state, "approve", "rule-1")
    entries = decisions.read(state)
    assert [entry["seq"] for entry in entries] == [1, 2, 3, 4, 5]
    assert [entry["prev"] for entry in entries[1:]] == [entry["digest"] for entry in entries[:-1]]
    scope, rule = entries[3], entries[4]
    assert set(scope) == BASE_KEYS  # scope.approval never carries a reason
    assert set(rule) == BASE_KEYS | {"reason"}
    assert rule["reason"] == ""  # always present, "" when none was given
    assert scope["subjectDigest"] == digest(json_bytes(scope["subject"]))


def test_second_scope_approval_is_a_conflict(journal):
    state, _ = journal
    _scope_approve(state)
    with pytest.raises(DecisionError, match="Scope is already approved") as refused:
        _scope_approve(state, request_id="scope-other")
    assert refused.value.code == "conflict"
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3, 4]


def test_reader_refuses_a_second_scope_approval_written_past_the_writer(journal):
    state, path = journal
    _scope_approve(state)
    line = _sealed(decisions.read(state), kind=decisions.SCOPE_APPROVAL, subject=_gate_a(1), choice="approve",
                   request_id="scope-dup")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 5: Scope is already approved$"):
        decisions.read(state)


@pytest.mark.parametrize("reason", [None, "", "   \t"], ids=["omitted", "empty", "blank"])
def test_suggest_without_a_reason_is_refused(journal, reason):
    state, _ = journal
    with pytest.raises(DecisionError, match="invalid reason") as refused:
        _rule(state, "suggest", "rule-1", reason)
    assert refused.value.code == "invalid_request"
    assert len(decisions.read(state)) == 3


def test_reason_limit_is_2000_characters_and_applies_to_every_choice(journal):
    state, _ = journal
    _rule(state, "suggest", "rule-1", "x" * 2000)  # the limit itself is allowed
    for choice in ("approve", "suggest", "unresolved"):
        with pytest.raises(DecisionError) as refused:
            _rule(state, choice, f"too-long-{choice}", "x" * 2001, obligation=f"B-{choice}")
        assert refused.value.code == "invalid_request"
    with pytest.raises(DecisionError):
        _rule(state, "approve", "nul", "bad\x00reason", obligation="C")
    assert len(decisions.read(state)) == 4


def test_approve_and_unresolved_need_no_reason(journal):
    state, _ = journal
    _rule(state, "approve", "rule-1", obligation="A")
    _rule(state, "unresolved", "rule-2", obligation="B")
    assert [entry["reason"] for entry in decisions.read(state)[3:]] == ["", ""]


def test_reader_refuses_a_blank_suggest_reason_written_past_the_writer(journal):
    state, path = journal
    line = _sealed(decisions.read(state), kind=decisions.RULE_DECISION, subject=_gate_b(), choice="suggest",
                   request_id="rule-1", reason="  ")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 4: invalid reason$"):
        decisions.read(state)


def test_unresolved_may_be_decided_later(journal):
    state, _ = journal
    _rule(state, "unresolved", "rule-1")
    _rule(state, "suggest", "rule-2", "Add a case where a cancel races a fill.")
    assert [entry["choice"] for entry in decisions.read(state)[3:]] == ["unresolved", "suggest"]


@pytest.mark.parametrize("choice", ["approve", "suggest", "unresolved"])
def test_a_decided_rule_takes_no_further_decision(journal, choice):
    state, _ = journal
    _rule(state, "approve", "rule-1")
    with pytest.raises(DecisionError, match="Rule already has a decision") as refused:
        _rule(state, choice, "rule-2", "Add a case where a cancel races a fill.")
    assert refused.value.code == "conflict"
    assert len(decisions.read(state)) == 4


def test_rule_decisions_are_keyed_by_audit_and_obligation(journal):
    state, _ = journal
    _rule(state, "approve", "rule-1", obligation="XCHG-002")
    _rule(state, "approve", "rule-2", obligation="XCHG-003")
    _rule(state, "suggest", "rule-3", "Add a case.", audit="a" * 32)
    assert len(decisions.read(state)) == 6


def test_standing_folds_only_review_and_acceptance(journal):
    state, _ = journal
    _record(state, kind=decisions.REVIEW, subject=_evaluation(), choice="reject", request_id="rev-1",
            reason="not ready")
    _scope_approve(state)
    _rule(state, "suggest", "rule-1", "Add a case.")
    entries = decisions.read(state)
    assert decisions.standing(entries, _evaluation())["entry"]["requestId"] == "rev-1"
    fresh = {"review": "pending", "entry": None, "acceptance": None}
    assert decisions.standing(entries, _gate_a(1)) == fresh
    assert decisions.standing(entries, _gate_b()) == fresh


def test_identity_and_replay_for_the_new_kinds(journal):
    state, _ = journal
    _rule(state, "suggest", "rule-1", "Add a case.")
    prior = decisions.find(decisions.read(state), "rule-1")
    wanted = decisions.subject_identity(decisions.RULE_DECISION, _gate_b(), "suggest", "Add a case.")
    assert decisions.subject_identity(prior["kind"], prior["subject"], prior["choice"], prior["reason"]) == wanted
    assert decisions.subject_identity(decisions.RULE_DECISION, _gate_b(), "suggest", "Other.") != wanted
    assert decisions.subject_identity(decisions.SCOPE_APPROVAL, _gate_a(1), "approve", None) == (
        decisions.SCOPE_APPROVAL, _gate_a(1), None, "approve", None)
    with pytest.raises(DecisionError, match="Request ID already used") as reused:
        _rule(state, "suggest", "rule-1", "Add a case.", obligation="XCHG-009")
    assert reused.value.code == "conflict"
    _scope_approve(state, request_id="scope-1")
    with pytest.raises(DecisionError, match="Request ID already used"):
        _scope_approve(state, n=2, request_id="scope-1")


@pytest.mark.parametrize(
    ("make", "edit"),
    [
        (lambda state: _scope_approve(state), lambda entry: entry["subject"].__setitem__("revision", "2" * 40)),
        (lambda state: _scope_approve(state), lambda entry: entry.__setitem__("reason", "")),
        (lambda state: _rule(state, "suggest", "rule-1", "Add a case."),
         lambda entry: entry.__setitem__("reason", "changed")),
        (lambda state: _rule(state, "suggest", "rule-1", "Add a case."), lambda entry: entry.pop("reason")),
        (lambda state: _rule(state, "suggest", "rule-1", "Add a case."),
         lambda entry: entry["subject"].__setitem__("compositionDigest", "2" * 64)),
        (lambda state: _rule(state, "suggest", "rule-1", "Add a case."),
         lambda entry: entry.__setitem__("choice", "approve")),
    ],
    ids=["scope-subject", "scope-reason-added", "rule-reason-changed", "rule-reason-removed",
         "rule-composition", "rule-choice"],
)
def test_tampered_new_entry_fails_closed_at_its_line(journal, make, edit):
    state, path = journal
    make(state)
    lines = path.read_bytes().splitlines(keepends=True)
    entry = decode_json(lines[3])
    edit(entry)
    path.write_bytes(b"".join([*lines[:3], json_bytes(entry)]))
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 4:"):
        decisions.read(state)


@pytest.mark.parametrize("kind", ["scopeApprovalEntry", "ruleDecisionEntry", "intentAnswerEntry",
                                  "polarisApprovalEntry"])
def test_fixture_entries_verify_and_the_writer_reproduces_them(tmp_path, monkeypatch, kind):
    entry = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v2.json").read_text())["examples"][kind]
    assert decisions.parse(json_bytes(entry)) == entry
    state = evidence.state_directory(tmp_path / "state")
    monkeypatch.setattr(evidence, "now", lambda: entry["at"])
    with decision_store.locked(state):
        decision_store.append(state, [], kind=entry["kind"], subject=entry["subject"], choice=entry["choice"],
                              request_id=entry["requestId"], actor=entry["actor"], reason=entry.get("reason"))
    assert (state / "decisions" / decisions.JOURNAL).read_bytes() == json_bytes(entry)


QUESTION = "Q-3f9a1c2b7d"
REPORT = "f" * 64


def _answer(state: Path, reason: str | None = "Yes.", *, audit: str = AUDIT, question: str = QUESTION,
            request_id: str = "answer-1", report: str = REPORT) -> dict:
    subject = {"auditId": audit, "questionId": question, "reportDigest": report}
    return _record(state, kind=decisions.INTENT_ANSWER, subject=subject, choice="answer",
                   request_id=request_id, reason=reason)


def test_intent_answer_entry_has_its_exact_keys_and_chain(journal):
    state, _ = journal
    _answer(state, "Yes. A cancel that races a fill must leave the accepted quantity unchanged.")
    _answer(state, "x" * 2000, question="Q-7c2e9d4a1b", request_id="answer-2")  # the limit itself is allowed
    entries = decisions.read(state)
    assert [entry["seq"] for entry in entries] == [1, 2, 3, 4, 5]
    assert [entry["prev"] for entry in entries[1:]] == [entry["digest"] for entry in entries[:-1]]
    answer = entries[3]
    assert set(answer) == BASE_KEYS | {"reason"}
    assert answer["choice"] == "answer"
    assert answer["subject"] == {"auditId": AUDIT, "questionId": QUESTION, "reportDigest": REPORT}
    assert answer["subjectDigest"] == digest(json_bytes(answer["subject"]))


def test_second_answer_to_the_same_question_is_a_conflict(journal):
    state, _ = journal
    _answer(state)
    with pytest.raises(DecisionError, match="Question already answered for this run") as refused:
        _answer(state, "Changed.", request_id="answer-2", report="e" * 64)
    assert refused.value.code == "conflict"
    _answer(state, "Another question.", question="Q-7c2e9d4a1b", request_id="answer-3")
    _answer(state, "Another run.", audit="a" * 32, request_id="answer-4")
    assert [entry["seq"] for entry in decisions.read(state)] == [1, 2, 3, 4, 5, 6]


@pytest.mark.parametrize("reason", [None, "", "   \t", "x" * 2001, "bad\x00reason"],
                         ids=["omitted", "empty", "blank", "too-long", "nul"])
def test_intent_answer_without_a_valid_reason_is_refused(journal, reason):
    state, _ = journal
    with pytest.raises(DecisionError, match="invalid reason") as refused:
        _answer(state, reason)
    assert refused.value.code == "invalid_request"
    assert len(decisions.read(state)) == 3


@pytest.mark.parametrize(
    "subject",
    [
        {"auditId": AUDIT, "questionId": QUESTION},
        {"auditId": AUDIT, "questionId": "Q-3F9A1C2B7D", "reportDigest": REPORT},
        {"auditId": AUDIT, "questionId": "Q-123", "reportDigest": REPORT},
        {"auditId": "A" * 32, "questionId": QUESTION, "reportDigest": REPORT},
        {"auditId": AUDIT, "questionId": QUESTION, "reportDigest": "F" * 64},
        {"auditId": AUDIT, "questionId": QUESTION, "reportDigest": REPORT, "extra": 1},
    ],
    ids=["no-report-digest", "upper-case-question", "short-question", "bad-audit", "bad-digest", "extra-key"],
)
def test_intent_answer_subject_must_match_exactly(journal, subject):
    state, _ = journal
    with pytest.raises(DecisionError, match="invalid intent answer subject") as refused:
        _record(state, kind=decisions.INTENT_ANSWER, subject=subject, choice="answer", request_id="answer-1",
                reason="Yes.")
    assert refused.value.code == "invalid_request"
    assert len(decisions.read(state)) == 3


def test_reader_refuses_a_second_answer_written_past_the_writer(journal):
    state, path = journal
    _answer(state)
    line = _sealed(decisions.read(state), kind=decisions.INTENT_ANSWER,
                   subject={"auditId": AUDIT, "questionId": QUESTION, "reportDigest": REPORT}, choice="answer",
                   request_id="answer-2", reason="Again.")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 5: Question already answered for this run$"):
        decisions.read(state)


@pytest.mark.parametrize(
    "edit",
    [
        lambda entry: entry["subject"].__setitem__("reportDigest", "2" * 64),
        lambda entry: entry["subject"].__setitem__("questionId", "Q-7c2e9d4a1b"),
        lambda entry: entry.__setitem__("reason", "changed"),
        lambda entry: entry.pop("reason"),
        lambda entry: entry.__setitem__("choice", "approve"),
    ],
    ids=["report-digest", "question", "reason-changed", "reason-removed", "choice"],
)
def test_tampered_intent_answer_fails_closed_at_its_line(journal, edit):
    state, path = journal
    _answer(state)
    lines = path.read_bytes().splitlines(keepends=True)
    entry = decode_json(lines[3])
    edit(entry)
    path.write_bytes(b"".join([*lines[:3], json_bytes(entry)]))
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 4:"):
        decisions.read(state)


def test_intent_answer_identity_ignores_the_report_digest(journal):
    state, _ = journal
    _answer(state)
    prior = decisions.find(decisions.read(state), "answer-1")
    wanted = (decisions.INTENT_ANSWER, {"auditId": AUDIT, "questionId": QUESTION}, None, "answer", "Yes.")
    assert decisions.subject_identity(prior["kind"], prior["subject"], prior["choice"], prior["reason"]) == wanted
    assert decisions.subject_identity(decisions.INTENT_ANSWER, {**prior["subject"], "reportDigest": "e" * 64},
                                      "answer", "Yes.") == wanted
    assert decisions.subject_identity(decisions.INTENT_ANSWER, prior["subject"], "answer", "Other.") != wanted


def test_decisions_verify_accepts_an_answer_and_fails_on_a_tampered_one(journal):
    state, path = journal
    _answer(state)
    ok = CliRunner().invoke(cli.app, ["--state", str(state), "decisions", "verify", "--json"])
    assert json.loads(ok.stdout)["status"] == "pass" and json.loads(ok.stdout)["entries"] == 4
    path.write_bytes(path.read_bytes().replace(b'"Yes."', b'"No."'))
    bad = CliRunner().invoke(cli.app, ["--state", str(state), "decisions", "verify", "--json"])
    assert json.loads(bad.stdout)["status"] == "violation"
    assert "entry 4" in json.loads(bad.stdout)["detail"]


POLARIS = "/work/polaris/contract.json"
POLARIS_RUN = "a" * 32


def _polaris_approval(state: Path, contract: str = "1" * 64, request_id: str = "polaris-approval-1") -> dict:
    return _record(state, kind=decisions.POLARIS_APPROVAL, subject={"spec": POLARIS, "contractDigest": contract},
                   choice="approve", request_id=request_id)


def _polaris_subject(approval: dict, run_id: str = POLARIS_RUN) -> dict:
    return {"spec": POLARIS, "runId": run_id, "manifest": "e" * 64, "revision": "c" * 40,
            "contractDigest": approval["subject"]["contractDigest"], "approval": approval["digest"]}


def _polaris_accept(state: Path, subject: dict, request_id: str = "polaris-accept-1") -> dict:
    return _record(state, kind=decisions.POLARIS_ACCEPTANCE, subject=subject, choice="accept", request_id=request_id)


@pytest.mark.parametrize(
    ("kind", "choice", "subject"),
    [
        (decisions.POLARIS_APPROVAL, "approve", {"spec": POLARIS, "contractDigest": "1" * 64, "extra": "x"}),
        (decisions.POLARIS_APPROVAL, "approve", {"spec": "contract.json", "contractDigest": "1" * 64}),
        (decisions.POLARIS_APPROVAL, "approve", {"spec": POLARIS, "contractDigest": "ABC"}),
        (decisions.POLARIS_ACCEPTANCE, "accept", {"spec": POLARIS, "runId": "not-a-run", "manifest": "e" * 64,
                                                  "revision": "c" * 40, "contractDigest": "1" * 64,
                                                  "approval": "2" * 64}),
        (decisions.POLARIS_ACCEPTANCE, "accept", {"spec": POLARIS, "runId": POLARIS_RUN, "manifest": "e" * 64,
                                                  "revision": "c" * 40, "contractDigest": "1" * 64}),
    ],
    ids=["approval-extra-key", "approval-relative-spec", "approval-digest", "acceptance-run-id",
         "acceptance-missing-approval"],
)
def test_polaris_subjects_accept_only_exact_keys_and_patterns(journal, kind, choice, subject):
    state, _ = journal
    with pytest.raises(DecisionError) as refused:
        _record(state, kind=kind, subject=subject, choice=choice, request_id="polaris-bad")
    assert refused.value.code == "invalid_request"
    assert refused.value.args[0] == f"invalid {kind} subject"
    assert len(decisions.read(state)) == 3


def test_polaris_approval_is_one_per_contract_digest_in_the_writer_and_the_reader(journal):
    state, path = journal
    _polaris_approval(state)
    with pytest.raises(DecisionError, match="Contract is already approved") as again:
        _polaris_approval(state, request_id="polaris-approval-2")
    assert again.value.code == "conflict"
    line = _sealed(decisions.read(state), kind=decisions.POLARIS_APPROVAL,
                   subject={"spec": POLARIS, "contractDigest": "1" * 64}, choice="approve",
                   request_id="polaris-approval-3")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 5: Contract is already approved$"):
        decisions.read(state)


def test_polaris_acceptance_must_name_an_approval_of_its_own_contract(journal):
    state, path = journal
    first = _polaris_approval(state, "1" * 64)
    second = _polaris_approval(state, "2" * 64, request_id="polaris-approval-2")
    mismatch = {**_polaris_subject(first), "contractDigest": "2" * 64}
    with pytest.raises(DecisionError, match="Acceptance does not name the approval of its contract") as refused:
        _polaris_accept(state, mismatch)
    assert refused.value.code == "conflict"
    unknown = {**_polaris_subject(second), "approval": "3" * 64}
    with pytest.raises(DecisionError, match="Acceptance does not name the approval of its contract"):
        _polaris_accept(state, unknown)
    line = _sealed(decisions.read(state), kind=decisions.POLARIS_ACCEPTANCE, subject=unknown, choice="accept",
                   request_id="polaris-accept-2")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 6: Acceptance does not name"):
        decisions.read(state)


def test_a_run_is_accepted_once_in_the_writer_and_the_reader(journal):
    state, path = journal
    approval = _polaris_approval(state)
    _polaris_accept(state, _polaris_subject(approval))
    with pytest.raises(DecisionError, match="Run is already accepted") as again:
        _polaris_accept(state, _polaris_subject(approval), request_id="polaris-accept-2")
    assert again.value.code == "conflict"
    line = _sealed(decisions.read(state), kind=decisions.POLARIS_ACCEPTANCE, subject=_polaris_subject(approval),
                   choice="accept", request_id="polaris-accept-3")
    path.write_bytes(path.read_bytes() + line)
    with pytest.raises(ValueError, match=r"^Decision journal is invalid at entry 6: Run is already accepted$"):
        decisions.read(state)


def test_polaris_identity_names_the_target_only(journal):
    state, _ = journal
    approval = _polaris_approval(state)
    assert decisions.subject_identity(decisions.POLARIS_APPROVAL, approval["subject"], "approve", None) == (
        decisions.POLARIS_APPROVAL, {"spec": POLARIS}, None, "approve", None)
    accepted = _polaris_accept(state, _polaris_subject(approval))
    assert decisions.subject_identity(decisions.POLARIS_ACCEPTANCE, accepted["subject"], "accept", None) == (
        decisions.POLARIS_ACCEPTANCE, {"spec": POLARIS, "runId": POLARIS_RUN}, POLARIS_RUN, "accept", None)

# Modules are named by their path under the package, so showcases/polaris/cli is "showcases/polaris/cli".
# showcases/polaris/cli is the Polaris terminal shell: it runs the decisions, so nothing guarded may reach it.
WRITERS = {"service", "decision_store", "bridge", "cli", "showcases/polaris/cli"}
# Modules that must not reach the writer. workspace.py and scope.py are future modules: the guard checks
# the ones that exist, so each starts being checked as soon as its file is added.
GUARDED = ("autonomy*.py", "audit*.py", "local_*.py", "verification.py", "runner.py", "evidence.py",
           "workspace.py", "scope.py", "showcases/polaris/*.py")
UNGUARDED = ("showcases/polaris/cli",)


def _imports(package: Path, name: str, modules: set[str]) -> set[str]:
    """The package modules a module imports, anywhere in its code, including imports inside functions."""
    found = set()
    for node in ast.walk(ast.parse((package / f"{name}.py").read_text(encoding="utf-8"))):
        if isinstance(node, ast.ImportFrom):
            parts = node.module.split(".") if node.module else []
            if node.level:
                base = name.split("/")[: -node.level]
            elif parts[:1] == ["mentat"]:
                base, parts = [], parts[1:]
            else:
                continue
            found.add("/".join([*base, *parts]))
            found.update("/".join([*base, *parts, alias.name]) for alias in node.names)
        elif isinstance(node, ast.Import):
            for alias in node.names:
                parts = alias.name.split(".")
                if parts[0] == "mentat" and len(parts) > 1:
                    found.add("/".join(parts[1:]))
    return found & modules


def _assert_writer_unreachable(package: Path) -> None:
    modules = {path.relative_to(package).with_suffix("").as_posix() for path in package.rglob("*.py")}
    guarded = sorted(name for name in modules if name not in UNGUARDED
                     and any(fnmatch.fnmatch(f"{name}.py", pattern) for pattern in GUARDED))
    assert len(guarded) > 15
    assert "autonomy_run" in guarded
    for start in guarded:
        seen, queue = {start}, [start]
        while queue:
            current = queue.pop()
            assert current not in WRITERS, f"{start} can reach the decision writer through {current}"
            for dependency in _imports(package, current, modules) - seen:
                seen.add(dependency)
                queue.append(dependency)


def test_guarded_modules_cannot_reach_the_decision_writer():
    _assert_writer_unreachable(Path(mentat.__file__).parent)


def test_guard_fails_when_a_polaris_runtime_module_imports_service(tmp_path):
    package = tmp_path / "mentat"
    shutil.copytree(Path(mentat.__file__).parent, package, ignore=shutil.ignore_patterns("__pycache__"))
    runtime = package / "showcases" / "polaris" / "docker_runtime.py"
    runtime.write_text(runtime.read_text(encoding="utf-8") + "\nfrom mentat import service\n", encoding="utf-8")
    with pytest.raises(AssertionError, match=r"showcases/polaris/docker_runtime can reach the decision writer"):
        _assert_writer_unreachable(package)
