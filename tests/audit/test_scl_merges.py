"""Merges and versions across refinement rounds: a merge survives a round that does not restate it, a claim that vanishes
without one is a note, and an obligation that returns after removal continues its versions."""

from helpers import CLAIM_EXAMPLES, NO_HITS, delta_from
from test_scl_fas import (
    CAS_QUALIFIED,
    FAS,
    OBLIGATION_1,
    QUALIFIED,
    approved,
    new_audit,
    obligations_of,
    run,
)
from test_scl_intent import tasks

from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.records import AuditStatus, CasVersion, FasVersion


def claim(claim_id):
    return {
        "id": claim_id,
        "text": f"Claim {claim_id} about the queue.",
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }


TWO = {
    "claims": [claim("c1"), claim("c2")],
    "coverage": [{"path": "src/queue.py", "claimIds": ["c1", "c2"]}],
}
ONE = {"claims": [claim("c1")], "coverage": [{"path": "src/queue.py", "claimIds": ["c1"]}]}
ONE_MERGED = {**ONE, "merges": [{"prior": "c2", "into": ["c1"]}]}
ONE_TIGHT = {**ONE, "claims": [{**claim("c1"), "text": "Claim c1 about the queue, tightened."}]}


def test_a_merge_survives_a_refine_round_that_does_not_restate_it(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": TWO,
            "cas.refine": [delta_from(TWO, ONE_MERGED), delta_from(ONE_MERGED, ONE_TIGHT)],
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "merge c2 away",
                    "blockingDefects": [
                        {"ids": ["c2"], "defect": "merge c2 away", "confirmed": True}
                    ],
                },
                {
                    "verdict": "refine",
                    "notes": "tighten c1",
                    "blockingDefects": [{"ids": ["c1"], "defect": "tighten c1", "confirmed": True}],
                },
                CAS_QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert store.get(store.head().cas, CasVersion).merges == {"c2": ["c1"]}


def test_a_claim_that_vanishes_without_a_merge_is_a_note_for_the_next_round(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": TWO,
            "cas.refine": delta_from(TWO, ONE),
            "cas.refine.whole": [ONE, ONE_MERGED],
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "tighten",
                    "blockingDefects": [{"ids": ["c1"], "defect": "tighten", "confirmed": True}],
                },
                CAS_QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    # The edits cannot give c2 its merge, so the second round asks for the whole draft directly, with the note.
    assert tasks(backend).count("cas.refine") == 1
    whole = [call for call in backend.calls if call.task == "cas.refine.whole"]
    assert "claim c2 is not in the new version and has no merge entry" in whole[1].prompt
    assert store.get(store.head().cas, CasVersion).merges == {"c2": ["c1"]}


def test_an_obligation_that_returns_after_removal_continues_its_versions(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    removed = {
        "obligations": [OBLIGATION_1],
        "unattached": [{"claimId": "c2", "reason": "the same behaviour as c1"}],
        "merges": [{"prior": "o2", "into": ["o1"]}],
    }
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": [removed, FAS],
            "fas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "one",
                    "blockingDefects": [{"ids": ["o1"], "defect": "one", "confirmed": True}],
                },
                {
                    "verdict": "refine",
                    "notes": "two",
                    "blockingDefects": [{"ids": ["o1"], "defect": "two", "confirmed": True}],
                },
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    head = store.head()
    fas = store.get(head.fas, FasVersion)
    assert fas.versions == {"o1": 1, "o2": 2}  # o2 returned as version 2, not version 1
    assert obligations_of(store, head.fas)["o2"].version == 2
    assert obligations_of(store, head.fas)["o1"].version == 1
