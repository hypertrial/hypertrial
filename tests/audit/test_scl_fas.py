"""The FAS side of the Specification Convergence Loop: the refine loop and its versions, the handoff, a CAS deficiency that
amends the approved CAS, the engine's gate on a stale approval, and the round cap inside the FAS loop."""

import json
from types import SimpleNamespace

from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, git

from hypertrial.audit import engine, human, scl
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import Engine, read_meter
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    Budget,
    CasVersion,
    Evidence,
    FasVersion,
    Gap,
    GapLabel,
    Handoff,
    Obligation,
    QualStatus,
)
from hypertrial.audit.store import Store

BUDGET = {"dollars": 5.0, "wall_clock_seconds": 3600, "scl_rounds": 6, "ivl_rounds": 5}
DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "Queue entries are returned in arrival order.",
            "kind": "observation",
            "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
        {
            "id": "c2",
            "text": "Put returns the item it was given.",
            "kind": "observation",
            "sources": [{"path": "src/queue.py", "lines": [2, 2], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        },
    ],
    "coverage": [
        {"path": "src/queue.py", "claimIds": ["c1", "c2"]},
        {"path": "docs/queue.md", "claimIds": []},
    ],
}
QUALIFIED = {"verdict": "qualified"}
CAS_QUALIFIED = {"verdict": "qualified", "blockingDefects": []}
OBLIGATION_1 = {
    "id": "o1",
    "statement": "Queue entries are returned in arrival order.",
    "claimIds": ["c1"],
    "evidence": "behavioral",
    "cornerstone": True,
}
OBLIGATION_2 = {
    "id": "o2",
    "statement": "Put returns the item it was given.",
    "claimIds": ["c2"],
    "evidence": "behavioral",
    "cornerstone": False,
}
FAS = {"obligations": [OBLIGATION_1, OBLIGATION_2]}
FAS_REFINED = {
    "obligations": [
        OBLIGATION_1,
        {**OBLIGATION_2, "statement": "Put returns the item it was given, unchanged."},
    ]
}
DEFICIENCY = {"claimIds": ["c1"], "reason": "c1 does not say what an empty queue returns"}
AMENDED_TEXT = "Queue entries are returned in arrival order, and an empty queue returns nothing."
AMENDED_C1 = {
    "id": "c1",
    "text": AMENDED_TEXT,
    "kind": "observation",
    "sources": [
        {"path": "src/queue.py", "lines": [1, 2], "basis": "observation"},
        {"path": "docs/queue.md", "lines": [1, 1], "basis": "observation"},
    ],
    "examples": CLAIM_EXAMPLES,
}
AMEND = {
    "claims": [AMENDED_C1],
    "justification": "JUSTIFICATION-MARKER: the sources show an empty queue returns nothing",
}
AMEND_JUDGE_READY = {"verdict": "ready", "notes": ""}
QUESTION = "Does the queue keep arrival order across a restart?"
INTENT = {
    "intent": "Arrival order survives a restart because the log is replayed in order.",
    "assumptions": ["the log is append-only"],
    "evidence": ["src/queue.py"],
}
UNRESOLVED_DRAFT = {
    **DRAFT,
    "coverage": [
        {"path": "src/queue.py", "claimIds": ["c1"]},
        {"path": "docs/queue.md", "claimIds": []},
        {"path": "README.md", "claimIds": []},
    ],
}
FAS_AFTER_AMENDMENT = {"obligations": [{**OBLIGATION_1, "statement": AMENDED_TEXT}, OBLIGATION_2]}


class Watch(FakeBackend):
    """A FakeBackend that records the audit's status and head each time it is asked the watched task."""

    def __init__(self, script, *, store, task):
        super().__init__(script)
        self.store = store
        self.task = task
        self.seen = []

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        if task == self.task:
            head = self.store.head()
            self.seen.append((self.store.get(head.audit, Audit).status, head))
        return super().send(role, task, system, prompt, schema, timeout_seconds)


def new_audit(tmp_path, root, revision, budget=None):
    audit = make_audit(
        repo=str(root), revision=revision, scope={"paths": []}, budget=budget or BUDGET
    )
    return Store.create(tmp_path / "state", audit)


def run(store, backend):
    state = store.path.parent.parent
    engine_ = Engine(
        store,
        clock=lambda: 0.0,
        cancelled=lambda: None,
        approvals=engine.JournalApprovals(state, store.path.name),
    )
    return engine_.run(lambda audit, spent: backend)


def approve(store, digest, request_id="approve-1"):
    state = store.path.parent.parent
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest)
    human.commit_decision(state, token, request_id)


def approved(store):
    """Draft and qualify the two-claim CAS, approve it, and return its digest."""
    run(
        store,
        FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED}),
    )
    approve(store, store.head().cas)
    return store.head().approved_cas


def deficient_run(store, judge, amend=AMEND):
    """Derive a FAS that refines once, then finds the approved CAS deficient in c1. The amendment `amend` is judged by
    `judge`."""
    backend = Watch(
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
            "cas.amend": amend,
            "cas.amendment.judge": judge,
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        },
        store=store,
        task="cas.qualify",
    )
    return backend, run(store, backend)


def material(prompt):
    """The JSON the engine delimited as untrusted material in a prompt."""
    body = prompt.split("<<<UNTRUSTED MATERIAL\n", 1)[1].split("\nUNTRUSTED MATERIAL>>>", 1)[0]
    return json.loads(body)


def tasks(backend):
    return [call.task for call in backend.calls]


def kinds(store):
    return [event.kind for event in store.events()]


def obligations_of(store, fas_digest):
    fas = store.get(fas_digest, FasVersion)
    return {item.id: item for item in (store.get(d, Obligation) for d in fas.obligations)}


def test_a_refined_fas_qualifies_into_a_handoff_and_keeps_the_version_of_unchanged_obligations(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": FAS_REFINED,
            "fas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "o2 must say the item comes back unchanged",
                    "blockingDefects": [
                        {
                            "ids": ["o2"],
                            "defect": "o2 must say the item comes back unchanged",
                            "confirmed": True,
                        }
                    ],
                },
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD and audit.resume_from is AuditStatus.VERIFYING
    assert tasks(backend) == ["fas.derive", "fas.qualify", "fas.refine", "fas.qualify"]
    refine = next(call for call in backend.calls if call.task == "fas.refine")
    assert "o2 must say the item comes back unchanged" in refine.prompt
    head = store.head()
    fas = store.get(head.fas, FasVersion)
    assert fas.version == 2 and fas.cas == approved_cas
    assert fas.qualification.status is QualStatus.QUALIFIED
    versions = {id_: item.version for id_, item in obligations_of(store, head.fas).items()}
    assert versions == {
        "o1": 1,
        "o2": 2,
    }  # unchanged keeps its version, a changed one gets the next
    [event] = [event for event in store.events() if event.kind == "handoff"]
    handoff = store.get(event.record, Handoff)
    assert handoff.audit == audit.id
    assert handoff.revision == audit.revision
    assert handoff.scope == audit.scope
    assert handoff.inventory == read_meter(store).inventory
    assert handoff.cas == approved_cas == head.approved_cas
    assert handoff.fas == head.fas
    assert handoff.unresolved == ["docs/queue.md"] and handoff.gaps == [] and handoff.held == []
    assert "deriving_fas -> verifying" in [e.note for e in store.events() if e.kind == "step"]


def test_a_claim_left_without_an_obligation_is_shown_to_the_judge_whose_objection_names_it(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    left_out = {
        "obligations": [OBLIGATION_1],
        "unattached": [{"claimId": "c2", "reason": "nothing covers it"}],
    }
    defect = "a call to put can test c2: add an obligation"
    backend = FakeBackend(
        {
            "fas.derive": left_out,
            "fas.refine": FAS,
            "fas.qualify": [
                {
                    "verdict": "refine",
                    "blockingDefects": [{"ids": ["c2"], "defect": defect, "confirmed": True}],
                },
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    first, second = [
        material(call.prompt)["artifact"] for call in backend.calls if call.task == "fas.qualify"
    ]
    [shown] = first["unattached"]
    assert (shown["claimId"], shown["reason"]) == ("c2", "nothing covers it")
    assert shown["text"] == DRAFT["claims"][1]["text"]
    assert [row["kind"] for row in shown["examples"]] == [row["kind"] for row in CLAIM_EXAMPLES]
    assert second["unattached"] == []
    refine = next(call for call in backend.calls if call.task == "fas.refine")
    assert material(refine.prompt)["notes"] == f"c2: {defect}"
    assert set(obligations_of(store, store.head().fas)) == {"o1", "o2"}


def test_a_cas_deficiency_amends_the_approved_cas_and_the_approval_does_not_carry_over(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)

    backend, audit = deficient_run(store, AMEND_JUDGE_READY)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    status_then, head_then = backend.seen[0]  # the Discriminator qualifying the amendment
    assert status_then is AuditStatus.DRAFTING_CAS
    assert head_then.approved_cas == approved_cas
    assert head_then.cas != approved_cas
    amendment = store.get(head_then.cas, CasVersion)
    assert amendment.version == 2 and amendment.qualification.status is QualStatus.UNQUALIFIED

    # Requalified as the new digest; the old approval names the old digest only.
    head = store.head()
    requalified = store.get(head.cas, CasVersion)
    assert requalified.version == 2 and requalified.qualification.status is QualStatus.QUALIFIED
    approvals = engine.JournalApprovals(store.path.parent.parent, store.path.name)
    assert approvals.has_approval("cas.approval", approved_cas) is True
    assert approvals.has_approval("cas.approval", head.cas) is False
    gate = Engine(store, clock=lambda: 0.0, cancelled=lambda: None, approvals=approvals)._gate(
        AuditStatus.DERIVING_FAS
    )
    assert gate.reason == "Cannot derive obligations: the specification version is not approved"


def test_once_the_amendment_is_approved_only_the_obligations_on_the_changed_claim_stay_stale(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)
    deficient_run(store, AMEND_JUDGE_READY)
    fas_digest = store.head().fas
    digests = {
        store.get(d, Obligation).id: d for d in store.get(fas_digest, FasVersion).obligations
    }
    # The approved CAS and its FAS are in force until the amendment is approved, so nothing they rest on is stale yet.
    assert fas_digest not in store.stale() and approved_cas not in store.stale()

    approve(store, store.head().cas, "approve-2")
    assert store.head().approved_cas == store.head().cas != approved_cas
    stale = store.stale()
    assert (
        digests["o1"] in stale
    )  # the obligation on the changed claim is stale from the approval on
    assert digests["o2"] not in stale  # the obligation on an unchanged claim keeps its freshness
    backend = FakeBackend({"fas.derive": FAS_AFTER_AMENDMENT, "fas.qualify": QUALIFIED})
    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    derive = next(call for call in backend.calls if call.task == "fas.derive")
    assert len(material(derive.prompt)["artifact"]["previous"]) == 2
    head = store.head()
    assert store.get(head.fas, FasVersion).cas == head.approved_cas
    after = obligations_of(store, head.fas)
    assert after["o1"].version == 2  # its claim changed: a new version
    assert after["o2"].version == 1  # its claim did not: the same version


def test_the_amendment_judge_receives_no_run_data_and_no_generator_justification(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)

    backend, _ = deficient_run(store, AMEND_JUDGE_READY)

    # The approved CAS was challenged, so only the claim the amendment changed is challenged now.
    [challenge] = [call for call in backend.calls if call.task == "cas.challenge"]
    assert [row["id"] for row in material(challenge.prompt)["artifact"]["claims"]] == ["c1"]
    judge = next(call for call in backend.calls if call.task == "cas.amendment.judge")
    sent = material(judge.prompt)
    assert set(sent) == {"artifact", "sources"}  # no notes, runs or findings reach the judge
    assert set(sent["artifact"]) == {"deficiencies", "amendment"}
    assert sent["artifact"]["deficiencies"] == [
        {"claimIds": ["c1"], "reason": DEFICIENCY["reason"]}
    ]
    assert [claim["id"] for claim in sent["artifact"]["amendment"]["claims"]] == ["c1"]
    assert "JUSTIFICATION-MARKER" not in judge.prompt  # the Generator's justification stays out
    assert {source["path"] for source in sent["sources"]} == {"src/queue.py", "docs/queue.md"}
    assert judge.role == "discriminator"


def test_an_amendment_judged_unqualified_holds_with_its_reason_and_keeps_the_approved_cas(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)
    reason = "the amendment is not justified by the sources"

    _, audit = deficient_run(store, {"verdict": "unqualified", "notes": reason})

    assert audit.status is AuditStatus.HELD
    assert (
        audit.hold_reason
        == f"The proposed specification amendment did not qualify: {reason}. Editing the specification is the way forward: resuming would replay this same judgment."
    )
    assert audit.resume_from is AuditStatus.DERIVING_FAS
    head = store.head()
    assert head.cas == approved_cas == head.approved_cas  # no amended version is stored
    assert (
        store.stale() == frozenset()
    )  # a rejected amendment changes no claim, so nothing is stale

    resumed = FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED})
    audit = run(store, resumed)

    assert "resumed" in kinds(store)
    assert resumed.calls == []  # the journaled answers replay: the resume pays for nothing new
    assert audit.status is AuditStatus.HELD
    assert (
        audit.hold_reason
        == f"The proposed specification amendment did not qualify: {reason}. Editing the specification is the way forward: resuming would replay this same judgment."
    )


def test_an_approved_cas_that_goes_stale_while_deriving_holds_the_next_run_before_any_call(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)
    store.mark_stale(store.get(approved_cas, CasVersion).claims[0])

    backend = FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED})
    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD
    assert (
        audit.hold_reason == "Cannot derive obligations: the specification version is out of date"
    )
    assert audit.resume_from is AuditStatus.DERIVING_FAS
    assert backend.calls == []
    assert store.head().fas is None


def test_the_round_cap_holds_the_fas_loop_and_a_raised_budget_lets_the_run_continue(
    repo_with_doc, tmp_path
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 2})
    approved(store)  # the draft used one claims round; the obligations loop has its own count
    refine = {
        "verdict": "refine",
        "notes": "tighten o2",
        "blockingDefects": [{"ids": ["o2"], "defect": "tighten o2", "confirmed": True}],
    }
    # The second round is the last: its confirmed objection is held as a dispute, so only a refusal holds the loop.
    misnamed = {"obligations": [{**OBLIGATION_2, "claimIds": ["c9"]}, OBLIGATION_1]}

    held_backend = FakeBackend(
        {"fas.derive": FAS, "fas.qualify": refine, "fas.refine": [misnamed, misnamed]}
    )
    audit = run(store, held_backend)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == "Obligations round limit reached: 2 rounds used"
    # Two obligations rounds ran; the refusal and its one repair stayed in the second.
    assert tasks(held_backend) == ["fas.derive", "fas.qualify", "fas.refine", "fas.refine"]
    assert read_meter(store).rounds["fas"] == 2 and read_meter(store).rounds["cas"] == 1

    engine.set_budget(store, Budget.model_validate({**BUDGET, "scl_rounds": 3}))
    backend = FakeBackend({"fas.refine": FAS_REFINED, "fas.qualify": QUALIFIED})
    audit = run(store, backend)

    assert tasks(backend) == ["fas.refine", "fas.qualify"]
    assert read_meter(store).rounds["fas"] == 3
    assert audit.resume_from is AuditStatus.VERIFYING
    assert "handoff" in kinds(store)


def test_a_held_intent_and_unresolved_coverage_reach_the_handoff_as_recorded_gaps(
    repo_with_doc, tmp_path
):
    root, _ = repo_with_doc
    (root / "README.md").write_text(
        "# Queue\n"
    )  # a second in-scope file, which the draft leaves unresolved
    store = new_audit(tmp_path, root, commit(root, "Add a README"))
    run(
        store,
        FakeBackend(
            {
                "cas.draft": UNRESOLVED_DRAFT,
                "cas.challenge": NO_HITS,
                "cas.qualify": {
                    "verdict": "qualified",
                    "unclearIntent": [
                        {
                            "question": QUESTION,
                            "claimIds": ["c1", "c2"],
                            "consequence": "Restarts would reorder the queue.",
                            "material": True,
                        }
                    ],
                    "blockingDefects": [],
                },
                "intent.infer": INTENT,
                "intent.judge": {"verdict": "insufficient", "notes": ""},
            }
        ),
    )
    approve(store, store.head().cas)  # approval is possible with the intent still held
    backend = FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.resume_from is AuditStatus.VERIFYING
    [event] = [event for event in store.events() if event.kind == "handoff"]
    handoff = store.get(event.record, Handoff)
    assert handoff.unresolved == ["README.md", "docs/queue.md"]
    # One gap per affected claim: a held item on two claims once stopped the handoff with an invalid gap reference.
    gaps = [store.get(digest, Gap) for digest in handoff.gaps]
    assert [(gap.ref, gap.label, gap.reason) for gap in gaps] == [
        ("c1", GapLabel.INCONCLUSIVE, QUESTION),
        ("c2", GapLabel.INCONCLUSIVE, QUESTION),
    ]
    assert [(item.question, item.affected_claim_ids, item.resolution) for item in handoff.held] == [
        (QUESTION, ["c1", "c2"], None)
    ]


def test_the_amendment_judge_is_shown_the_text_the_amendment_cites(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    (root / "docs").mkdir()
    (root / "docs" / "extra.md").write_text("EXTRA_MARKER = 1\n")
    store = new_audit(tmp_path, root, commit(root))
    approved_draft = {
        **DRAFT,
        "coverage": [
            {"path": "src/queue.py", "claimIds": ["c1", "c2"]},
            {"path": "docs/extra.md", "claimIds": []},
        ],
    }
    run(
        store,
        FakeBackend(
            {"cas.draft": approved_draft, "cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED}
        ),
    )
    approve(store, store.head().cas)
    amend_citing_extra = {
        "claims": [
            {
                **AMENDED_C1,
                "sources": [{"path": "docs/extra.md", "lines": [1, 1], "basis": "observation"}],
                "examples": CLAIM_EXAMPLES,
            }
        ],
        "justification": "the extra module fixes the empty-queue return value",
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
            "cas.amend": amend_citing_extra,
            "cas.amendment.judge": AMEND_JUDGE_READY,
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )

    run(store, backend)

    judge = next(call for call in backend.calls if call.task == "cas.amendment.judge")
    assert "EXTRA_MARKER" in judge.prompt


def test_a_refinement_that_changes_an_obligation_with_a_corroborated_finding_is_refused():
    prior = Obligation(
        id="o1",
        version=1,
        statement="the bound holds",
        claim_ids=["c1"],
        assumptions=[],
        cornerstone=True,
        evidence=Evidence.BEHAVIORAL,
        depends=["b" * 64],
    )
    digests = {"c1": "b" * 64}
    content = SimpleNamespace(claims=[])

    def answer(statement):
        return scl.FasOut(
            obligations=[
                scl.ObligationOut(
                    id="o1",
                    statement=statement,
                    claim_ids=["c1"],
                    evidence=Evidence.BEHAVIORAL,
                    cornerstone=True,
                )
            ]
        )

    _, _, _, changed = scl._obligations(
        answer("the bound holds, and more"), content, digests, [prior], None, frozenset({"o1"})
    )
    assert any("corroborated finding" in problem for problem in changed)

    _, _, _, unchanged = scl._obligations(
        answer("the bound holds"), content, digests, [prior], None, frozenset({"o1"})
    )
    assert not any("corroborated finding" in problem for problem in unchanged)
    _, _, _, unsettled = scl._obligations(
        answer("the bound holds, and more"), content, digests, [prior], None, frozenset()
    )
    assert not any("corroborated finding" in problem for problem in unsettled)


def test_a_settled_obligation_is_kept_by_every_refinement_round_of_the_same_cas(
    repo_with_doc, tmp_path, monkeypatch
):
    # The ledger's corroboration is stubbed: a real finding needs a whole check chain, and this test is about the FAS.
    monkeypatch.setattr(scl.Ledger, "corroborated", lambda self, digest, ref: ref == "o1@1")
    changed = {
        "obligations": [
            {**OBLIGATION_1, "statement": "Queue entries are returned in reverse order."},
            OBLIGATION_2,
        ]
    }
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "o1 must say more",
                    "blockingDefects": [
                        {"ids": ["o1"], "defect": "o1 must say more", "confirmed": True}
                    ],
                }
            ],
            "fas.refine": changed,  # every refinement changes the settled o1, so each is refused and repaired
        }
    )

    run(store, backend)

    assert tasks(backend).count("fas.refine") >= 2
    fas = store.get(store.head().fas, FasVersion)
    statements = [store.get(digest, Obligation).statement for digest in fas.obligations]
    assert OBLIGATION_1["statement"] in statements
    assert changed["obligations"][0]["statement"] not in statements


def settled_o1_refinement(store, monkeypatch, qualify, refine=FAS_REFINED):
    """Derive the FAS, then refine it, with o1 at version 1 settled by a corroborated finding. The ledger's corroboration
    is stubbed, as in the lock test above: a real finding needs a whole check chain."""
    monkeypatch.setattr(scl.Ledger, "corroborated", lambda self, digest, ref: ref == "o1@1")
    backend = FakeBackend({"fas.derive": FAS, "fas.refine": refine, "fas.qualify": qualify})
    return backend, run(store, backend)


def test_a_blocking_objection_that_names_only_a_locked_obligation_qualifies_the_fas(
    repo_with_doc, tmp_path, monkeypatch
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved_cas = approved(store)

    backend, audit = settled_o1_refinement(
        store,
        monkeypatch,
        [
            {
                "verdict": "refine",
                "notes": "o2 must say the item comes back unchanged",
                "blockingDefects": [
                    {
                        "ids": ["o2"],
                        "defect": "o2 must say the item comes back unchanged",
                        "confirmed": True,
                    }
                ],
            },
            {
                "verdict": "refine",
                "notes": "o1 must say more",
                "blockingDefects": [
                    {"ids": ["o1"], "defect": "o1 must say more", "confirmed": True}
                ],
            },
        ],
    )

    assert tasks(backend) == ["fas.derive", "fas.qualify", "fas.refine", "fas.qualify"]
    assert audit.resume_from is AuditStatus.VERIFYING
    head = store.head()
    assert head.fas is not None
    fas = store.get(head.fas, FasVersion)
    assert fas.cas == approved_cas and fas.qualification.status is QualStatus.QUALIFIED
    # The locked o1 neither blocks nor counts: its objection stays on the record as a note.
    assert "Settled obligation, not in scope: o1: o1 must say more" in fas.qualification.notes
    assert fas.disputes == {"o2": 1}
    versions = {id_: item.version for id_, item in obligations_of(store, head.fas).items()}
    assert versions == {"o1": 1, "o2": 2}  # the locked o1 is unchanged
    assert "handoff" in kinds(store)


def test_a_blocking_objection_that_names_an_unlocked_obligation_still_blocks(
    repo_with_doc, tmp_path, monkeypatch
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)

    backend, audit = settled_o1_refinement(
        store,
        monkeypatch,
        [
            {
                "verdict": "refine",
                "notes": "o2 must say the item comes back unchanged",
                "blockingDefects": [
                    {
                        "ids": ["o2"],
                        "defect": "o2 must say the item comes back unchanged",
                        "confirmed": True,
                    }
                ],
            },
            {
                "verdict": "refine",
                "notes": "o1 and o2 must change",
                "blockingDefects": [
                    {"ids": ["o1", "o2"], "defect": "o1 and o2 must change", "confirmed": True}
                ],
            },
            QUALIFIED,
        ],
        refine=[FAS_REFINED, FAS_REFINED],
    )

    assert tasks(backend) == [
        "fas.derive",
        "fas.qualify",
        "fas.refine",
        "fas.qualify",
        "fas.refine",
        "fas.qualify",
    ]  # the mixed objection blocked, so a further round ran
    assert audit.resume_from is AuditStatus.VERIFYING
    # Each blocking objection counts the unlocked ID it names, and the locked o1 counts for nothing.
    assert store.get(store.head().fas, FasVersion).disputes == {"o2": 2}


def test_the_derive_and_qualify_requests_list_the_locked_refs(repo_with_doc, tmp_path, monkeypatch):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)

    backend, _ = settled_o1_refinement(
        store,
        monkeypatch,
        [
            {
                "verdict": "refine",
                "notes": "o2 must say more",
                "blockingDefects": [
                    {"ids": ["o2"], "defect": "o2 must say more", "confirmed": True}
                ],
            },
            QUALIFIED,
        ],
    )

    derive = next(call for call in backend.calls if call.task == "fas.derive")
    refine = next(call for call in backend.calls if call.task == "fas.refine")
    first_qualify, second_qualify = [call for call in backend.calls if call.task == "fas.qualify"]
    assert material(derive.prompt)["artifact"]["locked"] == []  # no FAS yet, so nothing is locked
    assert material(refine.prompt)["artifact"]["locked"] == ["o1@1"]
    assert material(first_qualify.prompt)["artifact"]["locked"] == []
    assert material(second_qualify.prompt)["artifact"]["locked"] == ["o1@1"]
    for call in (refine, second_qualify):
        assert "settled by corroborated findings" in call.prompt  # the rule is stated to both roles


def test_a_refusal_carries_the_discriminators_last_objection_into_the_next_refinement(
    repo_with_doc, tmp_path, monkeypatch
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    reversed_o1 = {
        "obligations": [
            {**OBLIGATION_1, "statement": "Queue entries are returned in reverse."},
            OBLIGATION_2,
        ]
    }  # changes the locked o1, so the engine refuses it

    backend, audit = settled_o1_refinement(
        store,
        monkeypatch,
        [
            {
                "verdict": "refine",
                "notes": "o2 must say the item comes back unchanged",
                "blockingDefects": [
                    {
                        "ids": ["o2"],
                        "defect": "o2 must say the item comes back unchanged",
                        "confirmed": True,
                    }
                ],
            },
            QUALIFIED,
        ],
        refine=[reversed_o1, FAS_REFINED],
    )

    assert tasks(backend) == [
        "fas.derive",
        "fas.qualify",
        "fas.refine",
        "fas.refine",
        "fas.qualify",
    ]
    second_refine = [call for call in backend.calls if call.task == "fas.refine"][1]
    notes = material(second_refine.prompt)["notes"]
    assert "corroborated finding" in notes  # the engine's refusal
    # the Discriminator's last objection, which the refusal must not drop
    assert "o2 must say the item comes back unchanged" in notes
    assert audit.resume_from is AuditStatus.VERIFYING
