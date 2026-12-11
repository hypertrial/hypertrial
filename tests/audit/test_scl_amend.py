"""A held CAS amendment that a person edits: the edit is requalified and approved, and only the obligations on claims the
new version drops go stale."""

from test_scl_fas import (
    AMENDED_C1,
    AMENDED_TEXT,
    FAS_AFTER_AMENDMENT,
    QUALIFIED,
    approve,
    approved,
    deficient_run,
    material,
    new_audit,
    obligations_of,
    run,
)

from hypertrial.audit import human
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.records import Audit, AuditStatus, FasVersion, Obligation


def held_amendment(store, judge_notes):
    """Approve the two-claim CAS, then hold its unqualified amendment; returns the approved digest."""
    approved_cas = approved(store)
    _, audit = deficient_run(store, {"verdict": "unqualified", "notes": judge_notes})
    assert audit.status is AuditStatus.HELD
    return approved_cas


def test_the_approval_marks_stale_only_the_obligations_on_claims_the_new_cas_drops(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    held_amendment(store, "drop the c2 claim")
    fas_digest = store.head().fas
    digests = {
        store.get(d, Obligation).id: d for d in store.get(fas_digest, FasVersion).obligations
    }

    human.edit_cas(store, store.head().cas, [{"op": "remove_claim", "id": "c2"}])
    backend = FakeBackend({"cas.qualify": QUALIFIED})
    assert run(store, backend).status is AuditStatus.AWAITING_CAS_APPROVAL

    approve(store, store.head().cas, "approve-2")

    stale = store.stale()
    assert digests["o2"] in stale  # its claim is gone from the approved CAS
    assert digests["o1"] not in stale  # its claim is unchanged
    assert store.head().approved_cas not in stale


def test_an_edited_amendment_is_requalified_approved_and_derives_a_fas(repo, tmp_path):
    root, revision = repo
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

    backend = FakeBackend({"cas.qualify": QUALIFIED})
    assert run(store, backend).status is AuditStatus.AWAITING_CAS_APPROVAL
    assert [call.task for call in backend.calls] == ["cas.qualify"]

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
