"""A refinement answers with edits to the stored CAS version. The edits are applied in place, the merged version is checked as a
whole draft is, and a refinement that does not stand is retried once as a whole draft in the same round."""

import json

from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, delta_from
from test_scl_intent import BUDGET, INTENT, QUALIFIED, UNCLEAR, material, run, tasks

from hypertrial.audit import cas
from hypertrial.audit.agents import AgentStop, FakeBackend
from hypertrial.audit.engine import read_meter
from hypertrial.audit.records import AuditStatus, CasVersion
from hypertrial.audit.store import Store


def claim(claim_id, text, lines=(1, 2), depends_on=()):
    row = {
        "id": claim_id,
        "text": text,
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": list(lines), "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    return {**row, "dependsOn": list(depends_on)} if depends_on else row


COVERAGE = [{"path": "src/queue.py", "claimIds": ["c1", "c2", "c3"]}]
THREE = {
    "claims": [
        claim("c1", "Entries are returned in arrival order."),
        claim("c2", "Dequeue returns the first entry."),
        claim("c3", "Peek returns the first entry without removing it."),
    ],
    "coverage": COVERAGE,
}
CHANGED = {
    "claims": [
        THREE["claims"][0],
        claim("c2", "Dequeue returns the oldest entry."),
        THREE["claims"][2],
    ],
    "coverage": COVERAGE,
}
REFINE_C2 = {
    "verdict": "refine",
    "notes": "c2 is vague",
    "blockingDefects": [{"ids": ["c2"], "defect": "c2 is vague", "confirmed": True}],
}
INTENT_SCRIPT = {"intent.infer": INTENT, "intent.judge": {"verdict": "supported", "notes": ""}}
UNKNOWN_ID = {"edits": [json.dumps({"op": "remove_claim", "id": "c9", "mergedInto": []})]}


def store_at(path, root, revision, rounds=BUDGET["scl_rounds"]):
    audit = make_audit(
        repo=str(root),
        revision=revision,
        scope={"paths": []},
        budget={**BUDGET, "scl_rounds": rounds},
    )
    return Store.create(path / "state", audit)


def refined(
    tmp_path, root, revision, refine, *, draft=THREE, whole=None, qualify=None, intent=None
):
    """One audit: a draft that the qualifier refines once, then the scripted refinement answers."""
    store = store_at(tmp_path, root, revision)
    script = {
        "cas.draft": draft,
        "cas.challenge": NO_HITS,
        "cas.qualify": [REFINE_C2, QUALIFIED] if qualify is None else qualify,
        "cas.refine": refine,
        **(intent or {}),
    }
    if whole is not None:
        script["cas.refine.whole"] = whole
    backend = FakeBackend(script)
    return store, run(store, backend), backend


def stored(store):
    view = cas.view(store, store.head().cas)
    return {key: view[key] for key in ("claims", "assumptions", "coverage", "merges", "held")}


def ids(store):
    return [claim_row["id"] for claim_row in stored(store)["claims"]]


def digests(store):
    return store.get(store.head().cas, CasVersion).claims


def test_a_one_claim_replacement_keeps_the_other_claims_and_stores_what_the_whole_refine_would(
    repo, tmp_path
):
    root, revision = repo
    draft_only = store_at(tmp_path / "draft", root, revision, rounds=1)
    run(
        draft_only,
        FakeBackend({"cas.draft": THREE, "cas.challenge": NO_HITS, "cas.qualify": REFINE_C2}),
    )
    before = digests(draft_only)

    store, audit, backend = refined(tmp_path / "delta", root, revision, delta_from(THREE, CHANGED))

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    after = digests(store)
    assert len(after) == 3
    assert (
        after[0] == before[0] and after[2] == before[2]
    )  # the unchanged claims are the same records
    assert after[1] != before[1]
    # The whole refinement of the same draft, forced by an edit that does not parse, stores the same version.
    whole_store, _, _ = refined(
        tmp_path / "whole", root, revision, {"edits": ["not json"]}, whole=CHANGED
    )
    assert stored(store) == stored(whole_store)
    assert digests(store) == digests(whole_store)


def test_adding_and_removing_claims_in_one_refinement(repo, tmp_path):
    root, revision = repo
    new = {
        "claims": [THREE["claims"][0], THREE["claims"][2], claim("c4", "Clear empties the queue.")],
        "coverage": [{"path": "src/queue.py", "claimIds": ["c1", "c3", "c4"]}],
        "merges": [{"prior": "c2", "into": ["c4"]}],
    }

    store, audit, backend = refined(tmp_path, root, revision, delta_from(THREE, new))

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    assert ids(store) == ["c1", "c3", "c4"]
    assert stored(store)["merges"] == {"c2": ["c4"]}
    assert stored(store)["coverage"]["src/queue.py"]["claimIds"] == ["c1", "c3", "c4"]


def test_an_unknown_id_is_one_whole_refinement_in_the_same_round(repo, tmp_path):
    root, revision = repo

    store, audit, backend = refined(tmp_path, root, revision, UNKNOWN_ID, whole=CHANGED)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.refine.whole",
        "cas.qualify",
        "cas.challenge",
    ]
    assert read_meter(store).rounds["cas"] == 2  # the fallback is no round of its own
    [event] = [event for event in store.events() if event.kind == "refine.fallback"]
    assert "no claim c9 in this CAS version" in event.note
    whole = next(call for call in backend.calls if call.task == "cas.refine.whole")
    assert "no claim c9 in this CAS version" in material(whole.prompt)["notes"]
    assert stored(store)["claims"][1]["text"] == "Dequeue returns the oldest entry."


def test_a_whole_draft_fallback_keeps_the_memory_of_the_challenged_claims(repo, tmp_path):
    root, revision = repo
    hit = {
        "claimId": "c1",
        "kind": "weakness",
        "outcome": "A full queue drops its oldest entry",
        "question": "May a full queue drop an entry?",
        "consequence": "An entry would be lost.",
    }
    answers = {
        **INTENT_SCRIPT,
        "cas.challenge": [{"hits": [hit]}, NO_HITS],
    }

    _, audit, backend = refined(
        tmp_path, root, revision, UNKNOWN_ID, whole=CHANGED, qualify=QUALIFIED, intent=answers
    )

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    sent = [
        [row["id"] for row in material(call.prompt)["artifact"]["claims"]]
        for call in backend.calls
        if call.task == "cas.challenge"
    ]
    assert sent == [["c1", "c2", "c3"], ["c2"]]  # only c2 changed in the whole draft


def test_assumptions_no_claim_uses_after_the_edits_are_dropped_without_a_fallback(repo, tmp_path):
    root, revision = repo
    a2 = {
        "id": "a2",
        "text": "The queue has one consumer.",
        "justification": "The worker loop is the only reader.",
        "scope": "The in-process queue.",
        "invalidatedWhen": "A second reader starts.",
        "dependsOn": [],
    }
    a1 = {**a2, "id": "a1", "text": "The consumer reads in order.", "dependsOn": ["a2"]}
    citing = {**THREE["claims"][1], "assumptions": ["a1"]}
    draft = {
        **THREE,
        "claims": [THREE["claims"][0], citing, THREE["claims"][2]],
        "assumptions": [a2, a1],
    }
    # The edits also add two assumptions that rest only on each other.
    loop = [{**a2, "id": "a3", "dependsOn": ["a4"]}, {**a2, "id": "a4", "dependsOn": ["a3"]}]
    edits = {
        "edits": [
            json.dumps({"op": "update_claim", "claim": CHANGED["claims"][1]}),
            *(json.dumps({"op": "set_assumption", "assumption": row}) for row in loop),
        ]
    }

    store, audit, backend = refined(tmp_path, root, revision, edits, draft=draft)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" not in tasks(backend)
    assert stored(store)["assumptions"] == []  # a1 lost its claim, and a2 then lost a1


def test_a_merged_draft_that_fails_validation_falls_back(repo, tmp_path):
    root, revision = repo
    bad_citation = {
        "edits": [
            json.dumps(
                {
                    "op": "add_claim",
                    "claim": claim("c4", "Clear empties the queue.", lines=(1, 99)),
                }
            )
        ]
    }

    store, audit, backend = refined(tmp_path, root, revision, bad_citation, whole=CHANGED)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" in tasks(backend)
    assert read_meter(store).rounds["cas"] == 2
    assert ids(store) == ["c1", "c2", "c3"]
    assert stored(store)["claims"][1]["text"] == "Dequeue returns the oldest entry."


def test_a_claim_the_edits_do_not_name_cannot_change(repo, tmp_path):
    root, revision = repo
    dependent = {
        "claims": [
            THREE["claims"][0],
            THREE["claims"][1],
            claim("c3", THREE["claims"][2]["text"], depends_on=["c2"]),
        ],
        "coverage": COVERAGE,
    }
    # Removing c2 would silently drop c3's dependsOn, and no edit names c3, so the answer is refused.
    removal = {
        "edits": [
            json.dumps({"op": "remove_claim", "id": "c2", "mergedInto": ["c1"]}),
            json.dumps(
                {
                    "op": "set_coverage",
                    "path": "src/queue.py",
                    "status": "mapped",
                    "claimIds": ["c1", "c3"],
                }
            ),
        ]
    }
    whole = {
        "claims": [THREE["claims"][0], claim("c3", THREE["claims"][2]["text"])],
        "coverage": [{"path": "src/queue.py", "claimIds": ["c1", "c3"]}],
        "merges": [{"prior": "c2", "into": ["c1"]}],
    }

    store, audit, backend = refined(tmp_path, root, revision, removal, draft=dependent, whole=whole)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" in tasks(backend)
    [event] = [event for event in store.events() if event.kind == "refine.fallback"]
    assert "claim c3 changed though no edit names it" in event.note
    assert ids(store) == ["c1", "c3"]
    assert stored(store)["claims"][1]["dependsOn"] == []


def test_an_edited_claim_may_not_point_to_a_claim_the_edits_remove(repo, tmp_path):
    root, revision = repo
    pointing = claim("c3", "Peek leaves the first entry in place.", depends_on=["c2"])
    edits = {
        "edits": [
            json.dumps({"op": "update_claim", "claim": pointing}),
            json.dumps({"op": "remove_claim", "id": "c2", "mergedInto": ["c1"]}),
        ]
    }
    whole = {
        "claims": [THREE["claims"][0], claim("c3", "Peek leaves the first entry in place.")],
        "coverage": [{"path": "src/queue.py", "claimIds": ["c1", "c3"]}],
        "merges": [{"prior": "c2", "into": ["c1"]}],
    }

    store, audit, _ = refined(tmp_path, root, revision, edits, whole=whole)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    [event] = [event for event in store.events() if event.kind == "refine.fallback"]
    assert "claim c3 points to a claim the edits remove" in event.note


def test_an_empty_refinement_with_named_defects_falls_back(repo, tmp_path):
    root, revision = repo

    store, audit, backend = refined(tmp_path, root, revision, {"edits": []}, whole=CHANGED)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" in tasks(backend)
    whole = next(call for call in backend.calls if call.task == "cas.refine.whole")
    assert "The edits did not apply: the edits change nothing" in material(whole.prompt)["notes"]
    assert stored(store)["claims"][1]["text"] == "Dequeue returns the oldest entry."


def test_a_fallback_that_also_fails_validation_is_repaired_in_the_same_round(repo, tmp_path):
    root, revision = repo
    broken = {
        "claims": [
            THREE["claims"][0],
            claim("c2", "Dequeue returns the oldest entry.", lines=(1, 99)),
            THREE["claims"][2],
        ],
        "coverage": COVERAGE,
    }

    store, audit, backend = refined(
        tmp_path,
        root,
        revision,
        [UNKNOWN_ID, delta_from(broken, CHANGED)],
        whole=broken,
    )

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.refine.whole",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    refines = [call for call in backend.calls if call.task == "cas.refine"]
    assert (
        "which has 2 lines" in refines[1].prompt
    )  # the problem the fallback stored reached its repair, in the same round
    assert read_meter(store).rounds["cas"] == 2  # the draft, then one refinement with its repair


def assumption(assumption_id, text="Clear keeps the queue's order.", depends_on=()):
    return {
        "id": assumption_id,
        "text": text,
        "justification": "The queue code shows it.",
        "scope": "the queue",
        "invalidatedWhen": "the queue is replaced",
        "dependsOn": list(depends_on),
    }


def test_a_refinement_cannot_resolve_a_held_item(repo, tmp_path):
    root, revision = repo
    resolve = {
        "edits": [
            json.dumps(
                {"op": "resolve_held", "index": 0, "resolution": "Order holds across a restart."}
            )
        ]
    }
    store, audit, backend = refined(
        tmp_path,
        root,
        revision,
        resolve,
        whole=CHANGED,
        qualify=[{**REFINE_C2, "unclearIntent": [UNCLEAR]}, QUALIFIED],
        intent={"intent.infer": INTENT, "intent.judge": {"verdict": "insufficient", "notes": ""}},
    )

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "intent.infer",
        "intent.judge",
        "cas.refine",
        "cas.refine.whole",
        "cas.qualify",
        "cas.challenge",
    ]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert (
        "resolve_held" not in refine.prompt
    )  # the vocabulary the refinement is given has no such edit
    [item] = stored(store)["held"]
    assert item["resolution"] is None


def test_edits_may_come_in_any_order_and_are_checked_as_one_version(repo, tmp_path):
    root, revision = repo
    ordered = {
        "edits": [
            json.dumps(
                {
                    "op": "add_claim",
                    "claim": {
                        **claim("c4", "Clear empties the queue."),
                        "dependsOn": ["c5"],
                        "assumptions": ["a2"],
                    },
                }
            ),
            json.dumps({"op": "set_assumption", "assumption": assumption("a2", depends_on=["a1"])}),
            json.dumps({"op": "add_claim", "claim": claim("c5", "Clear keeps the queue's order.")}),
            json.dumps({"op": "set_assumption", "assumption": assumption("a1")}),
        ]
    }

    store, audit, backend = refined(tmp_path, root, revision, ordered)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" not in tasks(
        backend
    )  # nothing depends on the order the edits come in
    assert ids(store) == ["c1", "c2", "c3", "c4", "c5"]  # claims keep the order they were added in
    assert [row["id"] for row in stored(store)["assumptions"]] == ["a1", "a2"]  # dependencies first


def test_an_assumption_edit_stands_alone_and_the_judge_is_told_which_claims_it_changed(
    repo, tmp_path
):
    root, revision = repo
    cited = {**THREE["claims"][0], "assumptions": ["a1"]}
    draft = {
        "claims": [cited, THREE["claims"][1], THREE["claims"][2]],
        "assumptions": [assumption("a1", "Clear keeps the queue's order.")],
        "coverage": COVERAGE,
    }
    reworded = assumption("a1", "Clear keeps the queue's order for one restart.")
    edits = {"edits": [json.dumps({"op": "set_assumption", "assumption": reworded})]}

    store, audit, backend = refined(tmp_path, root, revision, edits, draft=draft)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" not in tasks(backend)
    assert stored(store)["assumptions"][0]["text"] == reworded["text"]
    judged = [call.prompt for call in backend.calls if call.task == "cas.qualify"][-1]
    assert material(judged)["artifact"]["changedClaims"] == ["c1"]


def test_a_resumed_round_replays_the_edits_and_is_counted_once(repo, tmp_path):
    """Pinned as it is today: a hold mid-round resumes the step, which replays the answers already journaled. The round is
    counted once, when the step completes."""
    root, revision = repo
    store = store_at(tmp_path, root, revision)
    held = FakeBackend(
        {
            "cas.draft": THREE,
            "cas.challenge": NO_HITS,
            "cas.qualify": [REFINE_C2, QUALIFIED],
            "cas.refine": UNKNOWN_ID,
            "cas.refine.whole": [AgentStop("the connection dropped"), CHANGED],
        }
    )
    assert run(store, held).status is AuditStatus.HELD

    resumed = FakeBackend(
        {"cas.refine.whole": CHANGED, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED}
    )
    audit = run(store, resumed)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(resumed) == [
        "cas.refine.whole",
        "cas.qualify",
        "cas.challenge",
    ]  # the edits were replayed
    assert (
        read_meter(store).rounds["cas"] == 2
    )  # the draft and the refinement; the held refinement counts once, when it completes
    assert [event.kind for event in store.events()].count("refine.fallback") == 1
