"""The decision journal: chain rules, request-ID reuse, subject digests and tamper detection."""

import pytest

from hypertrial import decision_store, decisions
from hypertrial.canonical import digest, json_bytes
from hypertrial.decisions import DecisionError

SUBJECT = {"proposal": "p1"}


def append(state, request_id, *, subject=SUBJECT, choice="accept", subject_digest=None):
    with decision_store.locked(state):
        entries = decisions.read(state)
        return decision_store.append(
            state,
            entries,
            kind="proposal.accept",
            subject=subject,
            subject_digest=subject_digest or digest(json_bytes(subject)),
            choice=choice,
            request_id=request_id,
            actor="cli_tty",
        )


def journal(state):
    return decisions.directory(state) / decisions.JOURNAL


def test_entries_chain_and_read_back(tmp_path):
    state = tmp_path / "state"
    first = append(state, "req-1")
    second = append(state, "req-2", subject={"proposal": "p2"})
    entries = decisions.read(state)
    assert [entry["seq"] for entry in entries] == [1, 2]
    assert entries == [first, second]
    assert second["prev"] == first["digest"] and first["prev"] == decisions.GENESIS
    assert decisions.find(entries, "req-2") == second


def test_a_reused_request_id_is_a_conflict(tmp_path):
    state = tmp_path / "state"
    append(state, "req-1")
    with pytest.raises(DecisionError) as caught:
        append(state, "req-1", subject={"proposal": "p2"})
    assert caught.value.code == "conflict"
    assert len(decisions.read(state)) == 1


def test_a_subject_that_does_not_match_its_digest_is_refused(tmp_path):
    state = tmp_path / "state"
    with pytest.raises(DecisionError) as caught:
        append(state, "req-1", subject_digest="0" * 64)
    assert caught.value.code == "invalid_request"
    assert decisions.read(state) == []


def test_a_tampered_entry_blocks_every_read(tmp_path):
    state = tmp_path / "state"
    append(state, "req-1")
    journal(state).write_bytes(journal(state).read_bytes().replace(b'"accept"', b'"reject"'))
    with pytest.raises(ValueError, match="Decision journal is invalid at entry 1"):
        decisions.read(state)


def test_an_unterminated_tail_is_a_write_that_never_completed(tmp_path):
    state = tmp_path / "state"
    append(state, "req-1")
    with journal(state).open("ab") as stream:
        stream.write(b'{"seq":2,"partial"')
    assert [entry["requestId"] for entry in decisions.read(state)] == ["req-1"]
