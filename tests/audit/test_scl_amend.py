"""A held CAS amendment that a person edits: the edit is requalified and approved, and only the obligations on claims the
new version drops go stale."""

from helpers import CLAIM_EXAMPLES, NO_HITS
from test_scl_fas import (
    AMEND_JUDGE_READY,
    AMENDED_C1,
    AMENDED_TEXT,
    CAS_QUALIFIED,
    DEFICIENCY,
    DRAFT,
    FAS,
    FAS_AFTER_AMENDMENT,
    QUALIFIED,
    approve,
    approved,
    deficient_run,
    material,
    new_audit,
    obligations_of,
    run,
    tasks,
)

from hypertrial.audit import human
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    CasVersion,
    Claim,
    FasVersion,
    HoldAction,
    Obligation,
    QualStatus,
)


def held_amendment(store, judge_notes):
    """Approve the two-claim CAS, then hold its unqualified amendment; returns the approved digest."""
    approved_cas = approved(store)
    _, audit = deficient_run(store, {"verdict": "unqualified", "notes": judge_notes})
    assert audit.status is AuditStatus.HELD
    return approved_cas


def test_the_approval_marks_stale_only_the_obligations_on_claims_the_new_cas_drops(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    held_amendment(store, "drop the c2 claim")
    fas_digest = store.head().fas
    digests = {
        store.get(d, Obligation).id: d for d in store.get(fas_digest, FasVersion).obligations
    }

    human.edit_cas(store, store.head().cas, [{"op": "remove_claim", "id": "c2"}])
    backend = FakeBackend({"cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED})
    assert run(store, backend).status is AuditStatus.AWAITING_CAS_APPROVAL

    approve(store, store.head().cas, "approve-2")

    stale = store.stale()
    assert digests["o2"] in stale  # its claim is gone from the approved CAS
    assert digests["o1"] not in stale  # its claim is unchanged
    assert store.head().approved_cas not in stale


def test_an_edited_amendment_is_requalified_approved_and_derives_a_fas(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = held_amendment(store, "the sources do not show what an empty queue returns")
    assert store.head().cas == approved_cas

    edited = human.edit_cas(
        store,
        approved_cas,
        [{"op": "update_claim", "claim": AMENDED_C1}],
    )
    assert store.get(store.head().audit, Audit).status is AuditStatus.DRAFTING_CAS
    assert store.head().cas == edited

    backend = FakeBackend({"cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED})
    assert run(store, backend).status is AuditStatus.AWAITING_CAS_APPROVAL
    assert [call.task for call in backend.calls] == ["cas.qualify", "cas.challenge"]

    approve(store, store.head().cas, "approve-2")
    backend = FakeBackend({"fas.derive": FAS_AFTER_AMENDMENT, "fas.qualify": QUALIFIED})
    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    head = store.head()
    assert head.approved_cas == head.cas != approved_cas
    derive = next(call for call in backend.calls if call.task == "fas.derive")
    assert len(material(derive.prompt)["artifact"]["previous"]) == 2
    assert store.get(head.fas, FasVersion).cas == head.approved_cas
    assert obligations_of(store, head.fas)["o1"].statement == AMENDED_TEXT


def test_an_amendment_that_rests_only_on_code_is_refused_before_judgment(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)
    code_only = {
        "claims": [
            {
                **AMENDED_C1,
                "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
            }
        ],
        "justification": "the code returns nothing when the queue is empty",
    }
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": FAS,
            "fas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "tighten o1",
                    "blockingDefects": [{"ids": ["o1"], "defect": "tighten o1", "confirmed": True}],
                },
                {"verdict": "cas_deficiency", "deficiencies": [DEFICIENCY]},
            ],
            "cas.amend": code_only,
            "cas.amendment.judge": AMEND_JUDGE_READY,
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_action is HoldAction.EDIT_SPECIFICATION
    assert (
        "claim c1 cites only code or sources of unknown basis, and code alone cannot change approved intent"
        in audit.hold_reason
    )
    assert tasks(backend)[-1] == "cas.amend"  # the judgment is never asked
    assert store.head().cas == approved_cas and store.head().approved_cas == approved_cas


def test_an_amendment_that_also_cites_a_document_goes_on_to_judgment(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)

    backend, audit = deficient_run(
        store, {"verdict": "unqualified", "notes": "the judge found no support"}
    )

    assert "cas.amendment.judge" in tasks(backend)
    assert audit.status is AuditStatus.HELD
    assert "the judge found no support" in audit.hold_reason


def test_an_edited_example_is_requalified_and_the_old_approval_does_not_carry_over(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = held_amendment(store, "the sources do not show what an empty queue returns")
    edited_claim = {
        **DRAFT["claims"][0],
        "examples": [CLAIM_EXAMPLES[0], {**CLAIM_EXAMPLES[1], "result": "the queue is unchanged"}],
    }

    edited = human.edit_cas(store, approved_cas, [{"op": "update_claim", "claim": edited_claim}])

    version = store.get(edited, CasVersion)
    assert version.version == store.get(approved_cas, CasVersion).version + 1
    assert (
        version.qualification.status is QualStatus.UNQUALIFIED and version.qualification.notes == ""
    )
    assert store.get(version.claims[0], Claim).examples[1].result == "the queue is unchanged"
    assert store.head().approved_cas == approved_cas

    assert (
        run(store, FakeBackend({"cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED})).status
        is AuditStatus.AWAITING_CAS_APPROVAL
    )
    assert (
        store.head().approved_cas == approved_cas
    )  # the old approval stands until this version is approved
    approve(store, store.head().cas, "approve-2")
    assert store.head().approved_cas == store.head().cas != approved_cas
