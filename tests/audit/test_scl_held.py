"""Held items beyond unclear intent: a challenge hit runs the intent loop, a disagreement is held without judgment, the approval
summary counts what is still held, and the view ranks held items and names each by its stored index."""

import pytest
from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, delta_from
from pydantic import ValidationError
from test_scl_intent import (
    BUDGET,
    DRAFT,
    INTENT,
    TIGHTER,
    UNCLEAR,
    approve,
    audit_of,
    material,
    new_audit,
    run,
    tasks,
)

from hypertrial.audit import cas, human
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.cas import EDITS, Citable, Content, apply_edits
from hypertrial.audit.engine import read_meter
from hypertrial.audit.records import (
    AuditStatus,
    Basis,
    CasVersion,
    Claim,
    ClaimKind,
    ClaimSource,
    Example,
    ExampleKind,
    HeldIntent,
    HeldKind,
    Qualification,
    SidedSource,
)
from hypertrial.audit.scl import MAX_NEW_QUESTIONS
from hypertrial.audit.store import Store

HIT_QUESTION = "Should a full queue drop its oldest entry?"
HIT = {
    "claimId": "c1",
    "kind": "weakness",
    "outcome": "The queue holds A and B when full, then C is enqueued and A is dropped",
    "question": HIT_QUESTION,
    "consequence": "A full queue would drop an entry the claim does not allow.",
}
C2 = {
    "id": "c2",
    "text": "Dequeue returns the first entry.",
    "kind": "observation",
    "sources": [{"path": "src/queue.py", "lines": [2, 2], "basis": "observation"}],
    "examples": CLAIM_EXAMPLES,
    "dependsOn": ["c1"],
}
TWO_CLAIMS = {
    "claims": [DRAFT["claims"][0], C2],
    "coverage": [{"path": "src/queue.py", "claimIds": ["c1", "c2"]}],
}
C2_CHANGED = {**C2, "text": "Dequeue returns the entry enqueued first."}
TWO_CHANGED = {**TWO_CLAIMS, "claims": [TIGHTER["claims"][0], C2_CHANGED]}
DISAGREEMENT = {
    "statement": "Dequeue returns arrival order in the code but priority order in the comments.",
    "sources": [
        {"path": "src/queue.py", "lines": [1, 1], "side": "a"},
        {"path": "src/queue.py", "lines": [1, 2], "side": "b"},
    ],
    "claimIds": ["c1"],
    "consequence": "Every dequeue would change order.",
}


def held(store):
    return cas.view(store, store.head().cas)["held"]


def challenges(backend):
    return [call for call in backend.calls if call.task == "cas.challenge"]


def test_a_supported_hit_sends_a_qualified_draft_back_to_refinement_with_its_reason(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, TIGHTER),
            "cas.challenge": {"hits": [HIT]},
            "cas.qualify": [
                {"verdict": "qualified", "blockingDefects": []},
                {"verdict": "qualified", "blockingDefects": []},
            ],
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    # Once c1 is named by a held weakness, the second qualified round has no claim left to challenge.
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.challenge",
        "intent.infer",
        "intent.judge",
        "cas.refine",
        "cas.qualify",
    ]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert HIT_QUESTION in material(refine.prompt)["notes"]
    [item] = held(store)
    assert item["kind"] == "weakness" and item["material"] is True
    assert item["question"] == HIT_QUESTION and item["example"] == HIT["outcome"]
    assert item["resolution"] == INTENT["intent"] and item["affectedClaimIds"] == ["c1"]


def test_an_unsupported_hit_is_held_with_its_kind_and_approval_is_still_possible(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    overconstrained = {**HIT, "kind": "overconstraint", "outcome": "A queue of one is refused"}
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": {"hits": [overconstrained]},
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "insufficient", "notes": "no evidence either way"},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.challenge",
        "intent.infer",
        "intent.judge",
    ]
    [item] = held(store)
    assert item["kind"] == "overconstraint" and item["resolution"] is None
    assert item["example"] == "A queue of one is refused" and item["material"] is True
    approve(store, store.head().cas)
    assert audit_of(store).status is AuditStatus.DERIVING_FAS


def long_audit(path, root, revision):
    """An audit with rounds to spare, so no round is the last one, where every hit is held anyway."""
    budget = {**BUDGET, "scl_rounds": 9}
    audit = make_audit(repo=str(root), revision=revision, scope={"paths": []}, budget=budget)
    return Store.create(path / "state", audit)


class AlwaysHits(FakeBackend):
    """A challenger that finds a new weakness in the last claim it is given, every time it is asked."""

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        if task == "cas.challenge":
            n = len(challenges(self)) + 1
            claim = material(prompt)["artifact"]["claims"][-1]["id"]
            hit = {**HIT, "claimId": claim, "question": f"Question {n}?"}
            self._script["cas.challenge"] = {"hits": [hit]}
        return super().send(role, task, system, prompt, schema, timeout_seconds)


def test_a_challenger_that_always_hits_an_unchanged_claim_reads_each_claim_once(repo, tmp_path):
    root, revision = repo
    store = long_audit(tmp_path, root, revision)
    extra = [{**C2, "id": cid, "text": f"Dequeue rule {cid}."} for cid in ("c3", "c4", "c5")]
    draft = {**TWO_CLAIMS, "claims": [*TWO_CLAIMS["claims"], *extra]}
    tight = [{**claim, "text": f"{claim['text']} It is exact."} for claim in draft["claims"]]
    after = {**draft, "claims": [*draft["claims"][:4], tight[4]]}
    again = {**draft, "claims": [*draft["claims"][:3], tight[3], tight[4]]}
    backend = AlwaysHits(
        {
            "cas.draft": draft,
            "cas.refine": [delta_from(draft, after), delta_from(after, again)],
            "cas.challenge": NO_HITS,
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    # The hit refines c5, which the held weakness then names; c1 to c4 are unchanged, so nothing is left to challenge.
    [only] = challenges(backend)
    assert [c["id"] for c in material(only.prompt)["artifact"]["claims"]] == [
        "c1",
        "c2",
        "c3",
        "c4",
        "c5",
    ]
    assert read_meter(store).rounds["cas"] == 2
    version = store.get(store.head().cas, CasVersion)
    assert len(version.challenged) == 5 and version.disputes == {"c5": 1}


def test_hits_with_the_same_question_are_held_once_for_each_claim(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": TWO_CLAIMS,
            "cas.challenge": {
                "hits": [HIT, HIT, {**HIT, "claimId": "c2"}, {**HIT, "claimId": "zz"}]
            },
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "insufficient", "notes": ""},
        }
    )

    run(store, backend)

    # Each claim is challenged once, so a hit dropped here would never be found again. An exact repeat is dropped.
    assert sorted(item["affectedClaimIds"] for item in held(store)) == [[], ["c1"], ["c2"]]


def test_a_hit_that_repeats_the_text_of_a_held_question_is_still_held(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    asked = {**UNCLEAR, "question": HIT_QUESTION, "claimIds": ["c1"]}
    qualified = {"verdict": "qualified", "blockingDefects": []}
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, TIGHTER),
            "cas.challenge": [NO_HITS, {"hits": [HIT]}],
            "cas.qualify": [{**qualified, "unclearIntent": [asked]}, qualified],
            "intent.infer": INTENT,
            "intent.judge": [
                {"verdict": "supported", "notes": ""},
                {"verdict": "insufficient", "notes": ""},
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert sorted(item["kind"] for item in held(store)) == ["question", "weakness"]


def test_a_hit_on_a_claim_already_refined_twice_is_held_unjudged(repo, tmp_path):
    root, revision = repo
    store = long_audit(tmp_path, root, revision)
    objection = {
        "verdict": "refine",
        "blockingDefects": [{"ids": ["c1"], "defect": "tighten c1", "confirmed": True}],
    }
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, TIGHTER), delta_from(TIGHTER, DRAFT)],
            "cas.challenge": {"hits": [HIT]},
            "cas.qualify": [objection, objection, {"verdict": "qualified", "blockingDefects": []}],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert tasks(backend).count("intent.infer") == 0 and tasks(backend).count("cas.refine") == 2
    [item] = held(store)
    assert item["kind"] == "weakness" and item["question"] == HIT_QUESTION
    assert item["resolution"] is None and item["affectedClaimIds"] == ["c1"]


def test_a_changed_claim_is_challenged_again_unless_a_held_hit_names_it(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": TWO_CLAIMS,
            "cas.refine": delta_from(TWO_CLAIMS, TWO_CHANGED),
            "cas.challenge": [{"hits": [HIT]}, {"hits": []}],
            "cas.qualify": [
                {"verdict": "qualified", "blockingDefects": []},
                {"verdict": "qualified", "blockingDefects": []},
            ],
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    first, second = challenges(backend)  # both claims changed, and the held weakness names c1
    assert [c["id"] for c in material(first.prompt)["artifact"]["claims"]] == ["c1", "c2"]
    assert [c["id"] for c in material(second.prompt)["artifact"]["claims"]] == ["c2"]


def test_a_refine_verdict_makes_no_challenge_call(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, TIGHTER),
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "tighten c1",
                    "blockingDefects": [{"ids": ["c1"], "defect": "tighten c1", "confirmed": True}],
                },
                {"verdict": "qualified", "blockingDefects": []},
            ],
        }
    )

    run(store, backend)

    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]


def test_a_disagreement_with_two_sources_is_held_unjudged_and_shown_with_them(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "qualified",
                "disagreements": [DISAGREEMENT],
                "blockingDefects": [],
            },
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify", "cas.challenge"]  # no infer or judge
    [item] = held(store)
    assert item["kind"] == "disagreement" and item["material"] is True
    assert item["question"] == DISAGREEMENT["statement"]
    assert item["consequence"] == DISAGREEMENT["consequence"]
    assert item["affectedClaimIds"] == ["c1"] and item["resolution"] is None
    assert item["sources"] == [
        {"path": "src/queue.py", "lines": [1, 1]},
        {"path": "src/queue.py", "lines": [1, 2]},
    ]
    # The side is not in the CAS view, but it is in the stored record.
    [kept] = store.get(store.head().cas, CasVersion).held
    assert [source.side for source in kept.sources] == ["a", "b"]


def test_a_disagreement_with_fewer_than_two_citable_sources_is_dropped_with_a_note(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    one_source = {
        **DISAGREEMENT,
        "sources": [
            {"path": "src/queue.py", "lines": [1, 2], "side": "a"},
            {"path": "src/missing.py", "lines": None, "side": "b"},  # not in the pinned inventory
        ],
    }
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "qualified",
                "disagreements": [one_source],
                "blockingDefects": [],
            },
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert held(store) == []
    notes = cas.view(store, store.head().cas)["qualification"]["notes"]
    assert (
        f"A disagreement was dropped: fewer than two distinct sources can be cited. {DISAGREEMENT['statement']}"
        in notes
    )


def test_the_approval_summary_counts_the_unresolved_held_items_and_how_many_are_material(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    run(
        store,
        FakeBackend(
            {
                "cas.draft": DRAFT,
                "cas.challenge": NO_HITS,
                "cas.qualify": {
                    "verdict": "qualified",
                    "unclearIntent": [{**UNCLEAR, "material": False}],
                    "disagreements": [DISAGREEMENT],
                    "blockingDefects": [],
                },
                "intent.infer": INTENT,
                "intent.judge": {"verdict": "insufficient", "notes": ""},
            }
        ),
    )

    _, _, summary = human.prepare_decision(
        store.path.parent.parent, store, "cas.approval", store.head().cas
    )

    assert summary["heldItems"] == 2 and summary["materialHeldItems"] == 1
    approve(store, store.head().cas)  # a held disagreement does not block approval
    assert audit_of(store).status is AuditStatus.DERIVING_FAS


def stored_cas(store, held_items):
    """A stored CAS version of two claims, c2 depending on c1, with the held items given."""

    def claim(cid, depends_on=()):
        return Claim(
            id=cid,
            text=f"Claim {cid}.",
            kind=ClaimKind.OBSERVATION,
            sources=[ClaimSource(path="src/queue.py", lines=(1, 2), basis=Basis.OBSERVATION)],
            examples=[
                Example(kind=ExampleKind.ACCEPTED, start="s", action="a", result="r"),
                Example(kind=ExampleKind.FORBIDDEN, start="s", action="a", result="x"),
            ],
            depends_on=list(depends_on),
        )

    content = Content(
        claims=[claim("c1"), claim("c2", ["c1"])],
        coverage={},
        held=held_items,
        merges={},
        assumptions=[],
    )
    return cas.save(store.put, content, version=1, qualification=Qualification())


def item(question, claim_ids, *, material=True, resolution=None):
    return HeldIntent(
        kind=HeldKind.QUESTION,
        question=question,
        consequence="It changes the claims.",
        material=material,
        affected_claim_ids=claim_ids,
        resolution=resolution,
        assumptions=[],
    )


def test_held_items_are_ranked_and_named_by_their_stored_index_for_a_resolve(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    digest = stored_cas(
        store,
        [
            item("Q0 is not material", ["c2"], material=False),  # stored 0
            item("Q1 touches c1 and c2", ["c1"]),  # stored 1: c2 depends on c1, so two claims
            item("Q2 touches c2", ["c2"]),  # stored 2
            item("Q3 is resolved", ["c1"], resolution="Yes."),  # stored 3
        ],
    )

    view = cas.view(store, digest)

    assert [(row["index"], row["question"]) for row in view["held"]] == [
        (1, "Q1 touches c1 and c2"),
        (2, "Q2 touches c2"),
        (0, "Q0 is not material"),
        (3, "Q3 is resolved"),
    ]
    # Resolving the second-ranked item names its stored index, 2, not its position.
    second = view["held"][1]["index"]
    [edit] = EDITS.validate_python(
        [{"op": "resolve_held", "index": second, "resolution": "Arrival order is intended."}]
    )
    citable = Citable(
        known=frozenset({"src/queue.py"}),
        in_scope=frozenset({"src/queue.py"}),
        lines=lambda path: 2,
    )
    resolved = apply_edits(cas.load(store, store.get(digest, CasVersion)), [edit], citable)
    assert [row.resolution for row in resolved.held] == [
        None,
        None,
        "Arrival order is intended.",
        "Yes.",
    ]


def test_a_disagreement_needs_two_sources_each_stating_one_side():
    kwargs = {
        "kind": HeldKind.DISAGREEMENT,
        "question": "Which order?",
        "consequence": "Order changes.",
        "material": True,
    }
    with pytest.raises(ValidationError, match="at least two distinct sources"):
        HeldIntent(**kwargs, sources=[SidedSource(path="src/queue.py")])
    same_place = SidedSource(path="src/queue.py", lines=(1, 2))
    with pytest.raises(ValidationError, match="at least two distinct sources"):
        HeldIntent(**kwargs, sources=[same_place, same_place])
    assert HeldIntent(
        **kwargs,
        sources=[SidedSource(path="src/queue.py"), SidedSource(path="src/queue.py", lines=(1, 2))],
    ).sources


def test_past_the_round_cap_the_hits_beyond_it_are_held_unjudged_and_shown(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    hits = [{**HIT, "question": f"Question {n}?", "outcome": f"Outcome {n}"} for n in (1, 2, 3)]
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": {"hits": hits},
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "insufficient", "notes": "no evidence either way"},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend).count("intent.infer") == MAX_NEW_QUESTIONS  # only the first two are asked
    assert tasks(backend).count("intent.judge") == MAX_NEW_QUESTIONS
    items = held(store)
    assert [item["question"] for item in items] == ["Question 1?", "Question 2?", "Question 3?"]
    assert all(item["affectedClaimIds"] == ["c1"] for item in items)
    assert items[2]["kind"] == "weakness" and items[2]["resolution"] is None
    assert items[2]["example"] == "Outcome 3" and items[2]["consequence"] == HIT["consequence"]
    assert items[2]["material"] is True


def test_a_hit_on_a_claim_the_draft_does_not_have_is_held_unjudged_with_no_claim(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": {"hits": [{**HIT, "claimId": "zz"}]},
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify", "cas.challenge"]  # no infer or judge
    [item] = held(store)
    assert item["question"] == HIT_QUESTION and item["kind"] == "weakness"
    assert item["affectedClaimIds"] == [] and item["resolution"] is None


def test_a_supported_verdict_with_a_blank_intent_is_held_unresolved_and_the_audit_continues(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": {"hits": [HIT]},
            "cas.qualify": {"verdict": "qualified", "blockingDefects": []},
            "intent.infer": {**INTENT, "intent": "   "},
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    [item] = held(store)
    assert item["resolution"] is None and item["assumptions"] == []


@pytest.mark.parametrize("reverse", [False, True])
def test_a_place_cited_on_both_sides_states_neither_whichever_order_it_is_cited_in(
    repo_with_doc, tmp_path, reverse
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    cited = [
        {"path": "src/queue.py", "lines": [1, 1], "side": "a"},
        {"path": "src/queue.py", "lines": [1, 2], "side": "a"},
        {"path": "src/queue.py", "lines": [1, 2], "side": "b"},
        {"path": "docs/queue.md", "lines": [1, 1], "side": "b"},
    ]
    if reverse:
        cited.reverse()
    backend = FakeBackend(
        {
            "cas.draft": {
                **DRAFT,
                "coverage": [*DRAFT["coverage"], {"path": "docs/queue.md", "claimIds": ["c1"]}],
            },
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "qualified",
                "disagreements": [{**DISAGREEMENT, "sources": cited}],
                "blockingDefects": [],
            },
        }
    )

    run(store, backend)

    [kept] = store.get(store.head().cas, CasVersion).held
    assert sorted((source.path, source.lines, source.side) for source in kept.sources) == [
        ("docs/queue.md", (1, 1), "b"),
        ("src/queue.py", (1, 1), "a"),
    ]


def test_a_disagreement_citing_one_place_twice_is_dropped_with_a_note(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    one_place = {
        **DISAGREEMENT,
        "sources": [
            {"path": "src/queue.py", "lines": [1, 1], "side": "a"},
            {"path": "src/queue.py", "lines": [1, 1], "side": "b"},
        ],
    }
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "qualified",
                "disagreements": [one_place],
                "blockingDefects": [],
            },
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and held(store) == []
    notes = cas.view(store, store.head().cas)["qualification"]["notes"]
    assert (
        f"A disagreement was dropped: fewer than two distinct sources can be cited. {DISAGREEMENT['statement']}"
        in notes
    )
