"""A refinement answers with edits to the stored CAS version. The edits are applied in place, the merged version is checked as a
whole draft is, and a refinement that does not stand is retried once as a whole draft in the same round."""

import json

from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, delta_from
from test_scl_intent import BUDGET, QUALIFIED, material, run, tasks

from hypertrial.audit import cas
from hypertrial.audit.agents import FakeBackend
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
    "blockingDefects": [{"ids": ["c2"], "defect": "c2 is vague"}],
}
UNKNOWN_ID = {"edits": [json.dumps({"op": "remove_claim", "id": "c9", "mergedInto": []})]}


def store_at(path, root, revision, rounds=BUDGET["scl_rounds"]):
    audit = make_audit(
        repo=str(root),
        revision=revision,
        scope={"paths": []},
        budget={**BUDGET, "scl_rounds": rounds},
    )
    return Store.create(path / "state", audit)


def refined(tmp_path, root, revision, refine, *, draft=THREE, whole=None):
    """One audit: a draft that the qualifier refines once, then the scripted refinement answers."""
    store = store_at(tmp_path, root, revision)
    script = {
        "cas.draft": draft,
        "cas.challenge": NO_HITS,
        "cas.qualify": [REFINE_C2, QUALIFIED],
        "cas.refine": refine,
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
    assert read_meter(store).rounds["scl"] == 2  # the fallback is no round of its own
    whole = next(call for call in backend.calls if call.task == "cas.refine.whole")
    assert "no claim c9 in this CAS version" in material(whole.prompt)["notes"]
    assert stored(store)["claims"][1]["text"] == "Dequeue returns the oldest entry."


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
    assert read_meter(store).rounds["scl"] == 2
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
    # Removing c2 would silently drop c3's dependsOn, so the edits name c3 and the answer is refused.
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
    assert ids(store) == ["c1", "c3"]
    assert stored(store)["claims"][1]["dependsOn"] == []


def test_an_empty_refinement_with_named_defects_falls_back(repo, tmp_path):
    root, revision = repo

    store, audit, backend = refined(tmp_path, root, revision, {"edits": []}, whole=CHANGED)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "cas.refine.whole" in tasks(backend)
    whole = next(call for call in backend.calls if call.task == "cas.refine.whole")
    assert "The edits did not apply: the edits change nothing" in material(whole.prompt)["notes"]
    assert stored(store)["claims"][1]["text"] == "Dequeue returns the oldest entry."


def test_a_fallback_that_also_fails_validation_goes_back_as_notes_for_the_next_round(
    repo, tmp_path
):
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
    )  # the problem the fallback stored reached the next round
    assert read_meter(store).rounds["scl"] == 3
