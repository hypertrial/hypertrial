"""The obligations loop converges as the claims loop does: a retracted objection does not block, an objection to an obligation
is refined at most twice and then disputed, a disputed obligation stays in force and its claims are flagged at handoff, the
judge remembers its own objections, a settled obligation is out of scope, a refusal by the engine's checks is repaired within
its round, and a new CAS starts with no memory."""

import pytest
from helpers import CLAIM_EXAMPLES, NO_HITS
from test_ivl import (
    BACKLOG,
    BOUND,
    CONFIRMED,
    DROPPED,
    QUEUE_PATH,
    REJECTS,
    Answering,
    FakeRunner,
    drive,
    make_repo,
    new_store,
    qualify_all,
    rows,
    script,
    stored,
    worked_round,
)
from test_ivl import FAS as IVL_FAS
from test_scl_converge import Crashed, DyingOnce
from test_scl_fas import (
    AMEND,
    AMEND_JUDGE_READY,
    BUDGET,
    CAS_QUALIFIED,
    DEFICIENCY,
    FAS,
    FAS_AFTER_AMENDMENT,
    FAS_REFINED,
    OBLIGATION_1,
    OBLIGATION_2,
    QUALIFIED,
    approve,
    approved,
    kinds,
    material,
    new_audit,
    obligations_of,
    run,
    tasks,
)
from test_scl_fas import DRAFT as CAS_DRAFT

from hypertrial.audit import scl
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import read_meter
from hypertrial.audit.ledger import Ledger
from hypertrial.audit.records import (
    AuditStatus,
    CasVersion,
    Claim,
    Evidence,
    FasVersion,
    Finding,
    FindingState,
    Gap,
    GapLabel,
    Handoff,
    Objection,
    Obligation,
    QualStatus,
    Report,
    ResultKind,
)

# An obligations answer whose second obligation names a claim the approved CAS does not have: a mechanical refusal.
MISNAMED = {"obligations": [{**OBLIGATION_2, "claimIds": ["c9"]}, OBLIGATION_1]}


def objection(defect, ids=("o1",), confirmed=True):
    return {"ids": list(ids), "defect": defect, "confirmed": confirmed}


def judge(*defects, verdict="refine", notes=""):
    return {"verdict": verdict, "notes": notes, "blockingDefects": list(defects)}


def head_fas(store) -> FasVersion:
    digest = store.head().fas
    assert digest is not None
    return store.get(digest, FasVersion)


def qualify_artifacts(backend) -> list[dict]:
    return [
        material(call.prompt)["artifact"] for call in backend.calls if call.task == "fas.qualify"
    ]


def qualify_prompts(backend) -> list[str]:
    return [call.prompt for call in backend.calls if call.task == "fas.qualify"]


def handoff_flags(store) -> list[tuple[str, GapLabel, str]]:
    """The handoff's gaps that flag a disputed obligation, as (claim, label, reason)."""
    [event] = [event for event in store.events() if event.kind == "handoff"]
    handoff = store.get(event.record, Handoff)
    gaps = (store.get(digest, Gap) for digest in handoff.gaps)
    return [
        (gap.ref, gap.label, gap.reason)
        for gap in gaps
        if gap.reason.startswith("Disputed obligation")
    ]


def test_a_retracted_objection_does_not_block_and_the_fas_qualifies_at_once(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {"fas.derive": FAS, "fas.qualify": judge(objection("tighten o1", confirmed=False))}
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD and audit.resume_from is AuditStatus.VERIFYING
    assert tasks(backend) == ["fas.derive", "fas.qualify"]
    fas = head_fas(store)
    assert fas.qualification.status is QualStatus.QUALIFIED
    assert "Not confirmed: o1: tighten o1" in fas.qualification.notes


def test_an_endless_objection_to_one_obligation_ends_in_verification_within_bounded_rounds(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {"fas.derive": FAS, "fas.refine": FAS, "fas.qualify": judge(objection("tighten o1"))}
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD and audit.resume_from is AuditStatus.VERIFYING
    assert tasks(backend) == [
        "fas.derive",
        "fas.qualify",
        "fas.refine",
        "fas.qualify",
        "fas.refine",
        "fas.qualify",
    ]
    assert read_meter(store).rounds["fas"] == 3
    fas = head_fas(store)
    assert fas.disputes == {"o1": 2}
    assert [row.ids for row in fas.disputed] == [["o1"]]
    # The disputed obligation is verified as normal: its claim is flagged at handoff, the obligation is not.
    assert handoff_flags(store) == [
        ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o1@1: tighten o1")
    ]


def test_a_disputed_objection_survives_a_refinement_that_does_not_repeat_it(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": FAS,
            "fas.qualify": [
                judge(objection("tighten o1")),
                judge(objection("tighten o1")),
                # o1 is disputed by now; o2 still blocks, and the next refinement does not name o1 again.
                judge(objection("tighten o1"), objection("tighten o2", ids=("o2",))),
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD and audit.resume_from is AuditStatus.VERIFYING
    assert read_meter(store).rounds["fas"] == 4
    assert handoff_flags(store) == [
        ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o1@1: tighten o1")
    ]


def dispute_o1_then(*refinements):
    """Refines o1 twice; the third pass disputes o1 and blocks o2, and the refinements that follow are `refinements`."""
    return FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": [FAS, FAS, *refinements],
            "fas.qualify": [
                judge(objection("tighten o1")),
                judge(objection("tighten o1")),
                judge(objection("tighten o1"), objection("tighten o2", ids=("o2",))),
                QUALIFIED,
            ],
        }
    )


MERGED = {
    "obligations": [OBLIGATION_2, {**OBLIGATION_1, "id": "o3"}],
    "merges": [{"prior": "o1", "into": ["o3"]}],
}
DROPS_O1 = {
    "obligations": [OBLIGATION_2],
    "unattached": [{"claimId": "c1", "reason": "the first behaviour is no longer derived"}],
}  # no merge for o1: the engine refuses it, and the repair restores o1


def test_a_disputed_objection_follows_its_obligation_through_a_merge(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)

    audit = run(store, dispute_o1_then(MERGED))

    assert audit.resume_from is AuditStatus.VERIFYING
    assert [row.ids for row in head_fas(store).disputed] == [["o3"]]
    assert handoff_flags(store) == [
        ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o3@1: tighten o1")
    ]


def test_a_dispute_follows_a_merge_in_a_refused_version_and_another_in_its_repair(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    refused = {
        **MERGED,
        "unattached": [{"claimId": "c9", "reason": "not a claim"}],
    }  # o1 became o3, and the unknown claim refuses the version
    repaired = {
        "obligations": [OBLIGATION_2, {**OBLIGATION_1, "id": "o4"}],
        "merges": [{"prior": "o3", "into": ["o4"]}],
    }

    audit = run(store, dispute_o1_then(refused, repaired))

    assert audit.resume_from is AuditStatus.VERIFYING
    assert handoff_flags(store) == [
        ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o4@1: tighten o1")
    ]


def test_a_dispute_that_names_no_obligation_is_flagged_on_the_top_level_claims(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    approved(store)

    run(
        store,
        FakeBackend({"fas.derive": FAS, "fas.qualify": judge(objection("too coarse", ids=()))}),
    )

    cas = store.get(head_fas(store).cas, CasVersion)
    top = [c.id for c in (store.get(d, Claim) for d in cas.claims) if c.parent is None]
    assert top and handoff_flags(store) == [
        (cid, GapLabel.INCONCLUSIVE, "Disputed obligations: too coarse") for cid in top
    ]


def test_the_last_allowed_round_holds_a_first_objection_as_a_dispute_and_qualifies(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    approved(store)
    backend = FakeBackend({"fas.derive": FAS, "fas.qualify": judge(objection("tighten o1"))})

    audit = run(store, backend)

    assert tasks(backend) == ["fas.derive", "fas.qualify"]  # no refinement: the round is the last
    assert audit.resume_from is AuditStatus.VERIFYING
    fas = head_fas(store)
    assert fas.disputes == {} and [row.ids for row in fas.disputed] == [["o1"]]
    assert handoff_flags(store) == [
        ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o1@1: tighten o1")
    ]


def test_the_judges_earlier_objection_follows_a_merge(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": MERGED,
            "fas.qualify": [judge(objection("tighten o1")), QUALIFIED],
        }
    )

    run(store, backend)

    assert qualify_artifacts(backend)[1]["earlierObjections"] == [
        {"ids": ["o3"], "defect": "tighten o1"}
    ]


def test_a_refusal_that_drops_a_disputed_obligation_does_not_drop_its_dispute(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)

    audit = run(store, dispute_o1_then(DROPS_O1, FAS))

    assert audit.resume_from is AuditStatus.VERIFYING
    assert [row.ids for row in head_fas(store).disputed] == [["o1"]]
    # o1 came back after its removal, so it continues its versions: the flag names o1@2.
    assert handoff_flags(store) == [
        ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o1@2: tighten o1")
    ]


def test_the_carry_follows_a_merge_and_drops_an_objection_whose_obligation_is_gone():
    """The carry follows a merge to the obligation it became, and drops an objection whose obligation is gone."""
    disputed = [Objection(ids=["o1"], defect="tighten o1")]
    records = [
        Obligation(
            id="o2",
            version=1,
            statement="Put returns the item it was given.",
            claim_ids=["c2"],
            assumptions=[],
            cornerstone=False,
            evidence=Evidence.BEHAVIORAL,
            depends=["b" * 64],
        )
    ]
    assert scl._carried(disputed, records, {}) == []
    assert scl._carried(disputed, records, {}, keep=True) == disputed
    assert scl._carried(disputed, records, {"o1@1": ["o2@1"]}) == [
        Objection(ids=["o2"], defect="tighten o1")
    ]


def test_the_judge_gets_no_memory_on_its_first_pass_and_exact_memory_on_its_second(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": [FAS_REFINED, FAS_REFINED],
            "fas.qualify": [
                judge(objection("tighten o2", ids=("o2",))),
                judge(objection("tighten o2", ids=("o2",))),
                QUALIFIED,
            ],
        }
    )

    run(store, backend)

    first, second, third = qualify_artifacts(backend)
    assert "earlierObjections" not in first and "changedObligations" not in first
    # The restated objection is kept once; only o2 differs from the FAS the judge read first.
    assert second["earlierObjections"] == [{"ids": ["o2"], "defect": "tighten o2"}]
    assert second["changedObligations"] == ["o2"]
    # The last refinement changed nothing, so nothing differs from the FAS the judge read second.
    assert third["earlierObjections"] == [{"ids": ["o2"], "defect": "tighten o2"}]
    assert third["changedObligations"] == []


def test_no_generator_note_or_refusal_reaches_the_judge(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": MISNAMED,
            "fas.refine": [FAS, FAS_REFINED],
            "fas.qualify": [judge(objection("tighten o1"), notes="JUDGE-NOTE-MARK"), QUALIFIED],
        }
    )

    run(store, backend)

    refine = [call for call in backend.calls if call.task == "fas.refine"][1]
    # The Generator is given the objection, never the judge's free notes.
    assert material(refine.prompt)["notes"] == "o1: tighten o1"
    for prompt in qualify_prompts(backend):
        for marker in ("JUDGE-NOTE-MARK", "do not exist", "Refine the FAS"):
            assert marker not in prompt


def test_a_settled_obligation_is_out_of_scope_and_an_unlocked_id_in_a_mixed_objection_counts(
    repo_with_doc, tmp_path, monkeypatch
):
    monkeypatch.setattr(Ledger, "corroborated", lambda self, digest, ref: ref == "o1@1")
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": [FAS_REFINED, FAS_REFINED],
            "fas.qualify": [
                judge(objection("tighten o2", ids=("o2",))),
                judge(
                    objection("o1 must say more"),
                    objection("o1 and o2 must change", ids=("o1", "o2")),
                ),
                judge(objection("o1 must say more"), verdict="refine"),
            ],
        }
    )

    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    assert tasks(backend) == [
        "fas.derive",
        "fas.qualify",
        "fas.refine",
        "fas.qualify",
        "fas.refine",
        "fas.qualify",
    ]
    assert all(artifact["locked"] == ["o1@1"] for artifact in qualify_artifacts(backend)[1:])
    # The mixed objection blocks on o2 alone, so o2 counts; the locked o1 counts for nothing.
    assert head_fas(store).disputes == {"o2": 2}
    # The last objection names only the locked o1: it qualifies the FAS, and it is flagged on the claim for the reviewer.
    assert ("c1", GapLabel.INCONCLUSIVE, "Disputed obligation o1@1: o1 must say more") in (
        handoff_flags(store)
    )
    assert "Settled obligation, not in scope: o1: o1 must say more" in (
        head_fas(store).qualification.notes
    )


def test_a_refusal_is_repaired_within_its_round_and_charges_one_round(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend({"fas.derive": MISNAMED, "fas.refine": FAS, "fas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    assert tasks(backend) == ["fas.derive", "fas.refine", "fas.qualify"]
    assert read_meter(store).rounds["fas"] == 1
    repair = next(call for call in backend.calls if call.task == "fas.refine")
    assert "do not exist" in material(repair.prompt)["notes"]  # the refusal reached the repair


def test_a_repair_that_stops_is_not_given_again_on_resume(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    approved(store)
    with pytest.raises(Crashed):
        run(store, DyingOnce({"fas.derive": MISNAMED}, "fas.refine"))

    resumed = FakeBackend({"fas.refine": [MISNAMED, FAS], "fas.qualify": QUALIFIED})
    audit = run(store, resumed)

    assert (
        audit.status is AuditStatus.HELD
    )  # as an uninterrupted run ends: one repair, then the cap
    assert tasks(resumed) == ["fas.refine"]


def test_a_claims_dispute_that_names_no_claim_is_flagged_on_the_top_level_claims(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    run(
        store,
        FakeBackend(
            {
                "cas.draft": CAS_DRAFT,
                "cas.challenge": NO_HITS,
                "cas.qualify": judge(objection("the set misses ordering", ids=())),
            }
        ),
    )
    approve(store, store.head().cas)

    run(store, FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED}))

    cas = store.get(head_fas(store).cas, CasVersion)
    top = {c.id for c in (store.get(d, Claim) for d in cas.claims) if c.parent is None}
    [event] = [event for event in store.events() if event.kind == "handoff"]
    gaps = [store.get(digest, Gap) for digest in store.get(event.record, Handoff).gaps]
    assert top and {gap.ref for gap in gaps if "the set misses ordering" in gap.reason} == top


def test_a_stop_while_the_judge_reads_an_accepted_version_uses_no_repair(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    approved(store)
    with pytest.raises(Crashed):
        run(store, DyingOnce({"fas.derive": FAS}, "fas.qualify"))
    assert store.head().fas is None  # an accepted version is not the head until it is judged

    # The derivation is replayed, not asked again, and this time the engine refuses it: the round still has its repair.
    resumed = FakeBackend({"fas.refine": FAS, "fas.qualify": QUALIFIED})
    derive, refused = scl._derive, []

    def refuse_once(*args):
        records, merges, reasons, problems, locked = derive(*args)
        if not refused:
            refused.append(True)
            problems = [*problems, "refused by the test"]
        return records, merges, reasons, problems, locked

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(scl, "_derive", refuse_once)
        audit = run(store, resumed)

    assert audit.resume_from is AuditStatus.VERIFYING
    assert tasks(resumed) == ["fas.refine", "fas.qualify"]


def test_a_mechanical_failure_on_the_last_round_holds_and_never_qualifies(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    approved(store)
    backend = FakeBackend({"fas.derive": MISNAMED, "fas.refine": MISNAMED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason is not None
    assert audit.hold_reason.startswith("Obligations round limit reached")
    assert tasks(backend) == ["fas.derive", "fas.refine"]  # the one repair, and no judgment
    assert head_fas(store).qualification.status is QualStatus.UNQUALIFIED
    assert "handoff" not in kinds(store)


def test_a_run_that_dies_after_the_judge_answered_resumes_with_the_same_later_prompts(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    scripted = {
        "fas.derive": FAS,
        "fas.refine": FAS,
        "fas.qualify": [
            judge(objection("tighten o1")),
            {"verdict": "cas_deficiency", "deficiencies": [DEFICIENCY]},
        ],
        "cas.amend": AMEND,
        "cas.amendment.judge": AMEND_JUDGE_READY,
        "cas.challenge": NO_HITS,
        "cas.qualify": CAS_QUALIFIED,
    }
    whole_store = new_audit(tmp_path / "whole", root, revision)
    approved(whole_store)
    whole = FakeBackend(scripted)
    run(whole_store, whole)

    died_store = new_audit(tmp_path / "died", root, revision)
    approved(died_store)
    died = DyingOnce(scripted, "cas.amend")
    with pytest.raises(Crashed):
        run(died_store, died)
    # The judge answered the round that asks for the amendment; the run then died before the amendment's answer, which
    # DyingOnce never records as a call.
    assert tasks(died)[-1] == "fas.qualify"

    resumed = FakeBackend(scripted)
    audit = run(died_store, resumed)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert "fas.qualify" not in tasks(resumed)  # the judge's answer is replayed, not asked again
    later = [call.prompt for call in whole.calls][-len(resumed.calls) :]
    assert [call.prompt for call in resumed.calls] == later


def test_a_new_cas_starts_with_no_disputes_no_disputed_objections_and_no_judge_memory(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": FAS,
            "fas.qualify": [
                judge(objection("tighten o1")),
                judge(objection("tighten o1")),
                judge(objection("tighten o1"), objection("tighten o2", ids=("o2",))),
                {"verdict": "cas_deficiency", "deficiencies": [DEFICIENCY]},
            ],
            "cas.amend": AMEND,
            "cas.amendment.judge": AMEND_JUDGE_READY,
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )
    run(store, backend)
    before = head_fas(store)
    assert before.disputes == {"o1": 2, "o2": 1}
    assert [row.ids for row in before.disputed] == [["o1"]]
    assert [row.ids for row in before.objections] == [["o1"], ["o2"]]
    assert before.judged is not None

    approve(store, store.head().cas, "approve-2")
    backend = FakeBackend({"fas.derive": FAS_AFTER_AMENDMENT, "fas.qualify": QUALIFIED})
    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    [judged] = qualify_artifacts(backend)
    assert "earlierObjections" not in judged and "changedObligations" not in judged
    after = head_fas(store)
    assert after.cas == store.head().approved_cas
    assert after.disputes == {} and after.disputed == [] and after.objections == []
    assert obligations_of(store, store.head().fas)["o1"].version == 2


# The worked example's checks, with the rejection and the backlog obligations on one claim: a split of a single claim, so an
# undisputed obligation shares the disputed one's claim.
SPLIT_DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "A full queue rejects a new entry with QueueFull, and entries already queued stay in order.",
            "kind": "observation",
            "sources": [{"path": QUEUE_PATH, "lines": [10, 16], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
        {
            "id": "c3",
            "text": "The queue never holds more than its capacity.",
            "kind": "observation",
            "sources": [{"path": QUEUE_PATH, "lines": [6, 8], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
    ],
    "coverage": [{"path": QUEUE_PATH, "claimIds": ["c1", "c3"]}],
}
SPLIT_FAS = {
    "obligations": [
        IVL_FAS["obligations"][0],
        {**IVL_FAS["obligations"][1], "claimIds": ["c1"]},
        IVL_FAS["obligations"][2],
    ]
}


def disputed_rejection_script(**overrides):
    """The rejection is objected to on every pass, so the last round holds it as a dispute."""
    objected = judge(objection("the rejection is not tested", ids=("queue.rejects-when-full",)))
    return script(
        **{
            "cas.draft": SPLIT_DRAFT,
            "fas.derive": SPLIT_FAS,
            "fas.refine": SPLIT_FAS,
            "fas.qualify": [objected] * 3,
            **overrides,
        }
    )


def test_a_disputed_obligation_whose_check_contradicts_is_a_fresh_bug_with_the_dispute_gap_in_the_report(
    tmp_path,
):
    root, revision = make_repo(tmp_path)
    store = new_store(tmp_path, root, revision)

    audit = drive(store, Answering(disputed_rejection_script()), FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW and audit.hold_reason is None
    assert store.get(store.head().fas, FasVersion).disputes == {"queue.rejects-when-full": 2}
    bug = rows(store)[REJECTS]
    assert bug.result is ResultKind.BUG and bug.fresh
    assert any(
        finding.state is FindingState.CORROBORATED and finding.obligation == REJECTS
        for finding in stored(store, Finding)
    )
    report = store.get(store.head().report, Report)
    flags = [
        (gap.ref, gap.label, gap.reason)
        for gap in (store.get(digest, Gap) for digest in report.gaps)
        if gap.reason.startswith("Disputed obligation")
    ]
    assert flags == [
        (
            "c1",
            GapLabel.INCONCLUSIVE,
            "Disputed obligation queue.rejects-when-full@1: the rejection is not tested",
        )
    ]


def test_a_disputed_obligation_stays_flagged_when_a_fidelity_issue_sends_the_fas_back(tmp_path):
    root, revision = make_repo(tmp_path)
    store = new_store(tmp_path, root, revision)
    issue = {
        "verdicts": [
            {"id": "queue-trace", "verdict": "qualified", "notes": "", **CONFIRMED},
            {"id": "bound-z3", "verdict": "qualified", "notes": "", **CONFIRMED},
            {"id": "bound-trace", "verdict": "qualified", "notes": "", **CONFIRMED},
        ],
        "issues": [
            {
                "kind": "fas_issue",
                "obligations": [BACKLOG],
                "claimIds": [],
                "reason": "the backlog obligation covers two claims",
            }
        ],
    }
    backend = Answering(
        disputed_rejection_script(
            **{
                "checks.propose": [worked_round(), worked_round()],
                "checks.qualify": [issue, qualify_all()],
                "fas.qualify": [
                    judge(
                        objection("the rejection is not tested", ids=("queue.rejects-when-full",))
                    )
                ]
                * 3
                + [QUALIFIED],
            }
        )
    )

    audit = drive(store, backend, FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    assert len(backend.tasks("fas.refine")) >= 1  # the issue went back to derivation
    # The return counts against the obligation it names, beside the two the FAS loop counted.
    assert store.get(store.head().fas, FasVersion).disputes == {
        "queue.rejects-when-full": 2,
        "queue.backlog-preserved": 1,
    }
    handoff = [event for event in store.events() if event.kind == "handoff"][-1]
    flags = [
        (gap.ref, gap.reason)
        for gap in (store.get(digest, Gap) for digest in store.get(handoff.record, Handoff).gaps)
        if gap.reason.startswith("Disputed obligation")
    ]
    assert flags == [
        ("c1", "Disputed obligation queue.rejects-when-full@1: the rejection is not tested")
    ]


def test_an_undisputed_obligation_of_the_same_claim_keeps_its_normal_result(tmp_path):
    root, revision = make_repo(tmp_path)
    store = new_store(tmp_path, root, revision)

    audit = drive(store, Answering(disputed_rejection_script()), FakeRunner(defects={"d": DROPPED}))

    assert audit.status is AuditStatus.AWAITING_REVIEW
    backlog = rows(store)[BACKLOG]
    assert backlog.result is ResultKind.ESTABLISHED and backlog.fresh
    bound = rows(store)[BOUND]
    assert bound.result is ResultKind.ESTABLISHED and bound.fresh
