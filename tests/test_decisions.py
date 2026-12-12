"""The decision journal: chain rules, request-ID reuse, subject digests, tamper detection, and the pending tokens."""

import subprocess
import sys
import threading

import pytest

from hypertrial import decision_store, decisions
from hypertrial.canonical import digest, json_bytes
from hypertrial.decisions import DecisionError

SUBJECT = {"proposal": "p1"}


def append(state, request_id, *, subject=SUBJECT, choice="accept", subject_digest=None):
    with decision_store.locked(state):
        return decision_store.append(
            state,
            kind="proposal.accept",
            subject=subject,
            subject_digest=subject_digest or digest(json_bytes(subject)),
            choice=choice,
            request_id=request_id,
            actor="cli_tty",
        )


def journal(state):
    return decisions.directory(state) / decisions.JOURNAL


@pytest.fixture
def state(tmp_path):
    return tmp_path / "state"


def test_entries_chain_and_read_back(state):
    first = append(state, "req-1")
    second = append(state, "req-2", subject={"proposal": "p2"})
    entries = decisions.read(state)
    assert [entry["seq"] for entry in entries] == [1, 2]
    assert entries == [first, second]
    assert second["prev"] == first["digest"] and first["prev"] == decisions.GENESIS
    assert decisions.find(entries, "req-2") == second


def test_a_reused_request_id_is_a_conflict(state):
    append(state, "req-1")
    with pytest.raises(DecisionError) as caught:
        append(state, "req-1", subject={"proposal": "p2"})
    assert caught.value.code == "conflict"
    assert len(decisions.read(state)) == 1


def test_a_subject_that_does_not_match_its_digest_is_refused(state):
    with pytest.raises(DecisionError) as caught:
        append(state, "req-1", subject_digest="0" * 64)
    assert caught.value.code == "invalid_request"
    assert decisions.read(state) == []


def test_a_tampered_entry_blocks_every_read(state):
    append(state, "req-1")
    journal(state).write_bytes(journal(state).read_bytes().replace(b'"accept"', b'"reject"'))
    with pytest.raises(ValueError, match="Decision journal is invalid at entry 1"):
        decisions.read(state)


def test_an_unterminated_tail_that_does_not_parse_is_a_write_that_never_completed(state):
    append(state, "req-1")
    with journal(state).open("ab") as stream:
        stream.write(b'{"seq":2,"partial"')
    assert [entry["requestId"] for entry in decisions.read(state)] == ["req-1"]
    append(state, "req-2")  # the next append cuts the torn tail off
    assert [entry["requestId"] for entry in decisions.read(state)] == ["req-1", "req-2"]


def test_an_entry_that_parses_without_its_newline_blocks_the_journal_and_is_not_cut(state):
    append(state, "req-1")
    data = journal(state).read_bytes()
    journal(state).write_bytes(data[:-1])  # the entry is complete except for its newline
    with pytest.raises(ValueError, match="the final entry has no newline"):
        decisions.read(state)
    with pytest.raises(DecisionError) as caught:
        append(state, "req-2")
    assert caught.value.code == "internal"
    assert journal(state).read_bytes() == data[:-1]


def test_the_chain_head_is_read_from_the_journal_file_under_its_lock(state):
    """Another process appends between two appends here; the next entry must chain to what it wrote."""
    first = append(state, "req-1")
    code = (
        "import sys\n"
        "from pathlib import Path\n"
        "from hypertrial import decision_store\n"
        "from hypertrial.canonical import digest, json_bytes\n"
        "state, subject = Path(sys.argv[1]), {'proposal': 'other'}\n"
        "with decision_store.locked(state):\n"
        "    decision_store.append(state, kind='proposal.accept', subject=subject,\n"
        "        subject_digest=digest(json_bytes(subject)), choice='accept',\n"
        "        request_id='req-other', actor='cli_tty')\n"
    )
    subprocess.run([sys.executable, "-c", code, str(state)], check=True)
    third = append(state, "req-3")
    entries = decisions.read(state)
    assert [entry["requestId"] for entry in entries] == ["req-1", "req-other", "req-3"]
    assert third["seq"] == 3 and third["prev"] != first["digest"]
    assert third["prev"] == entries[1]["digest"]


def test_a_prepared_token_is_claimed_once_and_only_while_it_is_pending(state):
    token, expires = decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    assert expires.tzinfo is not None
    record, claimed = decision_store.claim(state, token)
    assert record["auditId"] == "aud-1" and record["digest"] == "a" * 64
    with pytest.raises(DecisionError) as used:
        decision_store.claim(state, token)
    assert used.value.code == "internal"  # the claim exists: a commit is in progress
    decision_store.discard(claimed)
    with pytest.raises(DecisionError) as gone:
        decision_store.claim(state, token)
    assert gone.value.code == "invalid_request"  # expired, used or unknown


def test_a_released_claim_returns_its_token_to_pending(state):
    token, _ = decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    _, claimed = decision_store.claim(state, token)
    decision_store.release(claimed)
    record, again = decision_store.claim(state, token)
    assert record["auditId"] == "aud-1"
    decision_store.discard(again)


def test_discard_removes_a_claimed_token_and_a_second_discard_is_harmless(state):
    token, _ = decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    _, claimed = decision_store.claim(state, token)
    decision_store.discard(claimed)
    assert not claimed.exists()
    decision_store.discard(claimed)  # a missing claim is not an error


def test_an_expired_token_is_refused_and_its_file_removed(state, monkeypatch):
    monkeypatch.setattr(decision_store, "TOKEN_SECONDS", -1)
    token, _ = decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    assert decision_store.pending_record(state, token) is None
    with pytest.raises(DecisionError) as caught:
        decision_store.claim(state, token)
    assert caught.value.code == "invalid_request"
    assert not decision_store._pending_path(state, token).exists()


def test_pending_decisions_expire_and_stop_counting(state, monkeypatch):
    monkeypatch.setattr(decision_store, "TOKEN_SECONDS", -1)
    decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    decision_store.prepare(state, {"auditId": "aud-1", "digest": "b" * 64})
    assert decision_store.pending_count(state) == 0


def test_a_live_pending_decision_is_counted_and_reported(state):
    token, expires = decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    assert decision_store.pending_count(state) == 1
    record = decision_store.pending_record(state, token)
    assert record["expiresAt"] == expires.isoformat()


def test_too_many_pending_decisions_are_refused_until_one_expires(state, monkeypatch):
    monkeypatch.setattr(decision_store, "MAX_PENDING", 2)
    decision_store.prepare(state, {"auditId": "aud-1", "digest": "a" * 64})
    decision_store.prepare(state, {"auditId": "aud-1", "digest": "b" * 64})
    with pytest.raises(DecisionError, match="Too many decisions are pending") as caught:
        decision_store.prepare(state, {"auditId": "aud-1", "digest": "c" * 64})
    assert caught.value.code == "conflict"


def test_two_appenders_running_at_once_write_one_valid_chain(state):
    """Each append reads the chain head from the file under the journal's lock, so no two appends can share a head."""
    append(state, "seed")  # creates the state directory before the threads race to use it
    errors = []

    def writer(name):
        try:
            for index in range(25):
                append(state, f"{name}-{index}", subject={"proposal": f"{name}{index}"})
        except Exception as exc:  # reported after the join, so a failing thread fails the test
            errors.append(exc)

    threads = [threading.Thread(target=writer, args=(name,)) for name in ("a", "b")]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    assert errors == []
    entries = decisions.read(state)  # validates every link of the chain
    assert [entry["seq"] for entry in entries] == list(range(1, 52))
    assert len({entry["requestId"] for entry in entries}) == 51
