"""Assumptions: a claim rests on assumption records, a change to one reopens every conclusion that rests on it, versions move
with content, and the rules on the ID rows refuse a version that does not hold together."""

import pytest
from builders import check, finding
from builders import run as record_run
from helpers import NO_HITS
from test_scl_fas import (
    AMEND_JUDGE_READY,
    CAS_QUALIFIED,
    DRAFT,
    FAS,
    QUALIFIED,
    approve,
    deficient_run,
    material,
    new_audit,
    obligations_of,
    run,
    tasks,
)

from hypertrial.audit import cas
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.cas import AssumptionIn, Citable, ClaimIn, Content
from hypertrial.audit.records import (
    Assumption,
    AuditStatus,
    CasVersion,
    Claim,
    FasVersion,
    Obligation,
)

A_TEXT = "The queue has one consumer at a time."
A_CHANGED = "The queue has at most two consumers at a time."
B_TEXT = "Items are removed only by a get."
B_CHANGED = "Items are removed only by a get or a drain."
ASSUMPTION_A = {
    "id": "a1",
    "text": A_TEXT,
    "justification": "The worker loop is the only reader in src/queue.py.",
    "scope": "The in-process queue.",
    "invalidatedWhen": "A second reader starts.",
    "dependsOn": [],
}
ASSUMPTION_B = {**ASSUMPTION_A, "id": "a2", "text": B_TEXT}
C1_CODE = {**DRAFT["claims"][0], "assumptions": ["a1"]}  # cites code only
# A claim that rests on a document as well as the code: an amendment of its assumption alone may change it.
C1 = {
    **C1_CODE,
    "sources": [
        *C1_CODE["sources"],
        {"path": "docs/queue.md", "lines": [1, 1], "basis": "observation"},
    ],
}
C2 = DRAFT["claims"][1]
DRAFT_A = {"claims": [C1, C2], "assumptions": [ASSUMPTION_A], "coverage": DRAFT["coverage"]}
# An amendment that changes only the assumption: no claim is listed, so the claims change by their digests alone.
AMEND_A = {
    "claims": [],
    "assumptions": [{**ASSUMPTION_A, "text": A_CHANGED}],
    "justification": "JUSTIFICATION-MARKER: the sources show two readers",
}
# The amendment that changes only the assumption, and lists c2 unchanged as well.
AMEND_RELISTED = {**AMEND_A, "claims": [C2]}
# A depends on B, and the change is to B alone.
DRAFT_AB = {
    "claims": [C1, C2],
    "assumptions": [ASSUMPTION_B, {**ASSUMPTION_A, "dependsOn": ["a2"]}],
    "coverage": DRAFT["coverage"],
}
AMEND_B = {
    "claims": [],
    "assumptions": [{**ASSUMPTION_B, "text": B_CHANGED}],
    "justification": "JUSTIFICATION-MARKER: the sources show a drain",
}
CITABLE = Citable(
    known=frozenset({"src/queue.py", "docs/queue.md"}),
    in_scope=frozenset({"src/queue.py", "docs/queue.md"}),
    lines=lambda path: 3,
)


def claim_digests(store, digest):
    """Each claim ID of a CAS version, mapped to its digest."""
    return {store.get(d, Claim).id: d for d in store.get(digest, CasVersion).claims}


def assumptions_by_id(store, digest):
    """Each assumption ID of a CAS version, mapped to its record."""
    version = store.get(digest, CasVersion)
    return {store.get(d, Assumption).id: store.get(d, Assumption) for d in version.assumptions}


def verified_chain(store, obligation_digest):
    """A check, a run and a finding on one obligation, each stored on the one before."""
    obligation = store.get(obligation_digest, Obligation)
    ref = f"{obligation.id}@{obligation.version}"
    check_digest = store.put(check(obligations=[ref], depends=[obligation_digest]))
    run_digest = store.put(record_run(check=check_digest))
    finding_digest = store.put(finding(obligation=ref, runs=[run_digest]))
    return [check_digest, run_digest, finding_digest]


def test_the_fas_derivation_is_shown_the_text_of_the_assumptions_its_claims_name(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    run(
        store,
        FakeBackend(
            {
                "cas.draft": DRAFT_A,
                "cas.challenge": NO_HITS,
                "cas.qualify": CAS_QUALIFIED,
            }
        ),
    )
    approve(store, store.head().cas)
    backend = FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED})

    run(store, backend)

    derive = next(call for call in backend.calls if call.task == "fas.derive")
    [assumption] = material(derive.prompt)["artifact"]["assumptions"]
    assert assumption == {
        "id": "a1",
        "text": A_TEXT,
        "scope": ASSUMPTION_A["scope"],
        "invalidatedWhen": ASSUMPTION_A["invalidatedWhen"],
    }


def test_changing_an_assumption_after_verification_marks_its_dependents_stale(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    run(
        store,
        FakeBackend(
            {
                "cas.draft": DRAFT_A,
                "cas.challenge": NO_HITS,
                "cas.qualify": CAS_QUALIFIED,
            }
        ),
    )
    approve(store, store.head().cas)
    approved_cas = store.head().approved_cas
    before = claim_digests(store, approved_cas)

    deficient_run(store, AMEND_JUDGE_READY, amend=AMEND_A)
    fas_digest = store.head().fas
    obligations = {
        store.get(d, Obligation).id: d for d in store.get(fas_digest, FasVersion).obligations
    }
    chain = verified_chain(store, obligations["o1"])

    approve(store, store.head().cas, "approve-2")

    after = claim_digests(store, store.head().approved_cas)
    assert after["c1"] != before["c1"]  # c1 cites a1, whose text changed
    assert after["c2"] == before["c2"]  # c2 cites nothing that changed
    stale = store.stale()
    assert approved_cas in stale
    assert fas_digest in stale  # the FAS version derived from the old CAS
    assert obligations["o1"] in stale
    assert all(digest in stale for digest in chain)
    assert obligations["o2"] not in stale
    assert store.head().approved_cas not in stale

    # The approved CAS now has no FAS: the next run derives one, whose c1 obligation rests on the new claim digest.
    run(store, FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED}))
    assert obligations_of(store, store.head().fas)["o1"].depends == [after["c1"]]


def test_changing_an_assumption_another_rests_on_changes_the_claim_and_its_dependents(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    run(
        store,
        FakeBackend(
            {
                "cas.draft": DRAFT_AB,
                "cas.challenge": NO_HITS,
                "cas.qualify": CAS_QUALIFIED,
            }
        ),
    )
    approve(store, store.head().cas)
    approved_cas = store.head().approved_cas
    before = claim_digests(store, approved_cas)

    deficient_run(store, AMEND_JUDGE_READY, amend=AMEND_B)
    fas_digest = store.head().fas
    obligations = {
        store.get(d, Obligation).id: d for d in store.get(fas_digest, FasVersion).obligations
    }
    approve(store, store.head().cas, "approve-2")

    new_version = store.head().approved_cas
    after = claim_digests(store, new_version)
    assert after["c1"] != before["c1"]  # its assumption a1 depends on a2, which changed
    assert assumptions_by_id(store, new_version)["a1"].version == 1  # its content did not change
    stale = store.stale()
    assert approved_cas in stale
    assert obligations["o1"] in stale
    assert obligations["o2"] not in stale


def test_an_assumption_keeps_its_version_until_its_content_changes(tmp_path):
    rows = [AssumptionIn.model_validate(ASSUMPTION_A)]
    _, first, problems = cas.bind([], rows, [], CITABLE)
    assert first[0].version == 1
    assert problems == ["assumption a1 is not used by any claim"]

    _, same, _ = cas.bind([], rows, first, CITABLE)
    assert same[0].version == 1
    assert same[0] == first[0]

    changed = [AssumptionIn.model_validate({**ASSUMPTION_A, "text": A_CHANGED})]
    _, moved, _ = cas.bind([], changed, first, CITABLE)
    assert moved[0].version == 2

    _, added, _ = cas.bind(
        [], [*changed, AssumptionIn.model_validate(ASSUMPTION_B)], moved, CITABLE
    )
    assert {a.id: a.version for a in added} == {"a1": 2, "a2": 1}


def test_a_dependency_change_alone_keeps_the_dependent_version(tmp_path):
    rows = [
        AssumptionIn.model_validate(ASSUMPTION_B),
        AssumptionIn.model_validate({**ASSUMPTION_A, "dependsOn": ["a2"]}),
    ]
    _, first, _ = cas.bind([], rows, [], CITABLE)
    rows[0] = AssumptionIn.model_validate({**ASSUMPTION_B, "text": B_CHANGED})
    _, second, _ = cas.bind([], rows, first, CITABLE)
    by_id = {a.id: a for a in second}
    before = {a.id: a for a in first}
    assert by_id["a2"].version == 2
    assert by_id["a1"].version == 1  # its own content is unchanged, so only its digest moved
    assert by_id["a1"].depends == [cas.digest_of(by_id["a2"])]
    assert by_id["a1"].depends != before["a1"].depends


def test_a_person_edit_versions_the_assumption_it_replaces(tmp_path):
    claims, assumptions, problems = cas.bind(
        [ClaimIn.model_validate(C1)], [AssumptionIn.model_validate(ASSUMPTION_A)], [], CITABLE
    )
    assert problems == []
    content = Content(claims=claims, coverage={}, held=[], merges={}, assumptions=assumptions)
    edits = cas.EDITS.validate_python(
        [{"op": "set_assumption", "assumption": {**ASSUMPTION_A, "text": A_CHANGED}}]
    )
    edited = cas.apply_edits(content, edits, CITABLE)
    assert edited.assumptions[0].version == 2
    assert edited.claims[0].depends == [cas.digest_of(edited.assumptions[0])]

    # A person's edit that leaves an assumption unused is refused; only a refinement's edits drop it.
    uncited = cas.EDITS.validate_python(
        [{"op": "update_claim", "claim": {**C1, "assumptions": []}}]
    )
    with pytest.raises(ValueError, match="assumption a1 is not used by any claim"):
        cas.apply_edits(content, uncited, CITABLE)
    assert cas.apply_edits(content, uncited, CITABLE, drop_unused=True).assumptions == []


@pytest.mark.parametrize(
    ("claims", "assumptions", "problem"),
    [
        (  # an ID no assumption of the version has
            [{**C1, "assumptions": ["zz"]}],
            [ASSUMPTION_A],
            "claim c1 cites zz, which is not an assumption of this version",
        ),
        (  # an ID listed twice
            [C1],
            [ASSUMPTION_A, ASSUMPTION_A],
            "assumption a1 is listed twice",
        ),
        (  # two assumptions that each rest on the other
            [C1],
            [
                {**ASSUMPTION_A, "dependsOn": ["a2"]},
                {**ASSUMPTION_B, "dependsOn": ["a1"]},
            ],
            "assumptions a1, a2 depend on each other in a cycle",
        ),
        (  # an assumption that rests on itself
            [C1],
            [{**ASSUMPTION_A, "dependsOn": ["a1"]}],
            "assumption a1 depends on itself",
        ),
        (  # an assumption no claim cites
            [{**C1, "assumptions": []}],
            [ASSUMPTION_A],
            "assumption a1 is not used by any claim",
        ),
    ],
)
def test_a_version_whose_assumptions_do_not_hold_together_reports_the_problem(
    claims, assumptions, problem
):
    _, _, problems = cas.bind(
        [ClaimIn.model_validate(claim) for claim in claims],
        [AssumptionIn.model_validate(row) for row in assumptions],
        [],
        CITABLE,
    )
    assert any(problem in note for note in problems)


def test_an_assumption_a_claim_cites_cannot_be_removed(tmp_path):
    claims, assumptions, problems = cas.bind(
        [ClaimIn.model_validate(C1)], [AssumptionIn.model_validate(ASSUMPTION_A)], [], CITABLE
    )
    assert problems == []
    content = Content(claims=claims, coverage={}, held=[], merges={}, assumptions=assumptions)
    edits = cas.EDITS.validate_python([{"op": "remove_assumption", "id": "a1"}])
    with pytest.raises(
        ValueError, match="assumption a1 is cited by claim c1, so it cannot be removed"
    ):
        cas.apply_edits(content, edits, CITABLE)


CODE_ONLY = [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}]
UNKNOWN_BASIS = [*CODE_ONLY, {"path": "docs/queue.md", "lines": [1, 1], "basis": "unknown"}]


@pytest.mark.parametrize(
    "sources", [CODE_ONLY, UNKNOWN_BASIS], ids=["code only", "a document of unknown basis"]
)
def test_an_assumption_only_amendment_is_refused_when_a_claim_resting_on_it_has_no_stated_source(
    repo_with_doc, tmp_path, sources
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    draft = {**DRAFT_A, "claims": [{**C1_CODE, "sources": sources}, C2]}
    run(
        store,
        FakeBackend({"cas.draft": draft, "cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED}),
    )
    approve(store, store.head().cas)

    backend, audit = deficient_run(store, AMEND_JUDGE_READY, amend=AMEND_A)

    assert audit.status is AuditStatus.HELD
    assert "claim c1 cites only code or sources of unknown basis" in audit.hold_reason
    assert "cas.amendment.judge" not in tasks(backend)  # refused before judgment


def test_a_claim_the_amendment_re_lists_unchanged_is_not_shown_to_the_judge(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    run(
        store,
        FakeBackend({"cas.draft": DRAFT_A, "cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED}),
    )
    approve(store, store.head().cas)

    backend, audit = deficient_run(store, AMEND_JUDGE_READY, amend=AMEND_RELISTED)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    judge = next(call for call in backend.calls if call.task == "cas.amendment.judge")
    shown = material(judge.prompt)["artifact"]["amendment"]
    assert [claim["id"] for claim in shown["claims"]] == ["c1"]  # c2 is the same record as before
    assert [row["id"] for row in shown["assumptions"]] == ["a1"]
