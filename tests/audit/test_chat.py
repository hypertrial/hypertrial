"""Audit chat: answers from the artifacts, proposes CAS edits that nothing applies, and is metered and refused when it must be."""

import json

import pytest
from test_ivl import BUDGET, Answering, FakeRunner, drive, make_repo, new_store, script

from hypertrial.audit import chat, engine
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import AuditBusy
from hypertrial.audit.records import AuditStatus, Report

MAP_COVERAGE = {
    "op": "set_coverage",
    "path": "src/waiting_queue/__init__.py",
    "status": "mapped",
    "claimIds": ["c1"],
}


@pytest.fixture
def repo(tmp_path):
    return make_repo(tmp_path)


def reviewable(tmp_path, root, revision, budget=None):
    store = new_store(tmp_path, root, revision, budget=budget)
    audit = drive(store, Answering(script()), FakeRunner())
    assert audit.status is AuditStatus.AWAITING_REVIEW
    return store


def ask(store, backend, message="Is the report clean?"):
    state = store.path.parent.parent
    return chat.send(state, store, message, lambda audit, spent: backend)


def test_a_reply_keeps_only_the_links_to_stored_records(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    report = store.head().report
    backend = FakeBackend(
        {
            "chat.answer": {
                "reply": "The report has no supported bugs.",
                "links": [
                    {"digest": report, "kind": "report", "label": "Draft report"},
                    {"digest": "f" * 64, "kind": "report", "label": "not stored"},
                ],
            }
        }
    )

    reply = ask(store, backend)

    assert reply["reply"] == "The report has no supported bugs."
    assert reply["links"] == [{"digest": report, "kind": "report", "label": "Draft report"}]
    assert "proposedEdits" not in reply


def test_proposed_edits_are_offered_against_the_head_and_nothing_is_applied(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    head_cas = store.head().cas
    versions = [record for record in store.events() if record.kind == "cas.edit"]
    backend = FakeBackend(
        {"chat.answer": {"reply": "Map the claim.", "edits": [json.dumps(MAP_COVERAGE)]}}
    )

    reply = ask(store, backend)

    assert reply["proposedEdits"] == {"baseDigest": head_cas, "edits": [MAP_COVERAGE]}
    assert (
        '"update_claim"' in backend.calls[-1].prompt
    )  # the edit vocabulary is given with the question
    assert (
        '"acceptance"' in backend.calls[-1].prompt
    )  # and each claim whole, so an update can copy it
    assert store.head().cas == head_cas
    assert [record for record in store.events() if record.kind == "cas.edit"] == versions


def test_invalid_proposed_edits_are_not_offered_and_the_reply_says_why(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "chat.answer": {
                "reply": "Remove the claim.",
                "edits": [json.dumps({"op": "remove_claim", "id": "nope"})],
            }
        }
    )

    reply = ask(store, backend)

    assert "proposedEdits" not in reply
    assert "not valid, so they are not offered" in reply["reply"]


def test_a_run_in_progress_refuses_the_chat(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    with engine.run_lock(store), pytest.raises(AuditBusy):
        ask(store, FakeBackend({"chat.answer": {"reply": "x"}}))


def test_a_used_up_dollar_budget_refuses_the_chat_with_a_plain_reason(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision, budget={**BUDGET, "dollars": 1.0})
    ask(
        store, FakeBackend({"chat.answer": {"reply": "x"}}, cost_per_call=1.0)
    )  # spends the whole budget

    with pytest.raises(chat.Refused, match="dollar budget is used up") as refused:
        ask(store, FakeBackend({"chat.answer": {"reply": "x"}}))
    assert refused.value.code == "conflict"


def test_a_chat_call_is_metered_against_the_audit(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    before = engine.settled_spend(store, engine.read_meter(store))

    ask(store, FakeBackend({"chat.answer": {"reply": "x"}}, cost_per_call=0.25))

    assert engine.settled_spend(store, engine.read_meter(store)) == pytest.approx(before + 0.25)


def test_the_history_is_the_thread_in_order(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    ask(store, FakeBackend({"chat.answer": {"reply": "First."}}), "one?")
    ask(store, FakeBackend({"chat.answer": {"reply": "Second."}}), "two?")

    history = chat.history(store)

    assert [(turn["role"], turn["text"]) for turn in history] == [
        ("human", "one?"),
        ("assistant", "First."),
        ("human", "two?"),
        ("assistant", "Second."),
    ]
    assert store.get(store.head().report, Report).state.value == "draft"  # the chat changes nothing


def test_an_empty_reply_is_said_plainly_and_both_turns_are_kept(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)

    reply = ask(store, FakeBackend({"chat.answer": {"reply": "   "}}), "anything?")

    assert reply["reply"] == chat.EMPTY_REPLY
    assert [(turn["role"], turn["text"]) for turn in chat.history(store)] == [
        ("human", "anything?"),
        ("assistant", chat.EMPTY_REPLY),
    ]


def test_a_message_that_names_no_claim_reads_no_package_source(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    backend = FakeBackend({"chat.answer": {"reply": "Nothing to cite."}})

    ask(store, backend, "How is the report looking?")

    # The claims name their source paths, but the file's text is read only for a claim the message names.
    assert "class WaitingQueue" not in backend.calls[-1].prompt


def test_an_edit_that_is_not_json_text_is_not_offered_and_the_reply_says_why(repo, tmp_path):
    root, revision = repo
    store = reviewable(tmp_path, root, revision)
    backend = FakeBackend({"chat.answer": {"reply": "Map it.", "edits": ["{not json"]}})

    reply = ask(store, backend)

    assert "proposedEdits" not in reply
    assert "not valid, so they are not offered" in reply["reply"]
