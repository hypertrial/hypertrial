"""The Specification Convergence Loop steps through FakeBackend: the CAS draft and its qualification, the FAS derivation and the
hand-off to verification. Each answer is scripted per task, and the Discriminator's prompts are checked for generator notes."""

import pytest
from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, delta_from, git
from test_scl_held import DISAGREEMENT
from test_scl_intent import INTENT, UNCLEAR, material

from hypertrial.audit import cas, engine, human
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import Engine, read_meter
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    CasVersion,
    FasVersion,
    QualStatus,
)
from hypertrial.audit.store import Store

BUDGET = {"dollars": 5.0, "wall_clock_seconds": 3600, "scl_rounds": 3, "ivl_rounds": 5}
DRAFT = {
    "claims": [
        {
            "id": "c1",
            "text": "Queue entries are returned in arrival order.",
            "kind": "observation",
            "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        }
    ],
    "coverage": [{"path": "src/queue.py", "claimIds": ["c1"]}],
}
QUALIFIED = {"verdict": "qualified", "blockingDefects": []}
FAS = {
    "obligations": [
        {
            "id": "o1",
            "statement": "Queue entries are returned in arrival order.",
            "claimIds": ["c1"],
            "evidence": "behavioral",
            "cornerstone": True,
        }
    ]
}


@pytest.fixture
def repo(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    return root, commit(root)


def new_audit(tmp_path, root, revision, budget=None):
    state = tmp_path / "state"
    audit = make_audit(
        repo=str(root), revision=revision, scope={"paths": []}, budget=budget or BUDGET
    )
    return Store.create(state, audit)


def run(store, backend):
    """One run of the engine with the scripted backend, under the state directory's own approvals."""
    state = store.path.parent.parent
    engine_ = Engine(
        store,
        clock=lambda: 0.0,
        cancelled=lambda: None,
        approvals=engine.JournalApprovals(state, store.path.name),
    )
    return engine_.run(lambda audit, spent: backend)


def approve(store, digest):
    state = store.path.parent.parent
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest)
    human.commit_decision(state, token, "approve-1")


def kinds(store):
    return [event.kind for event in store.events()]


def discriminator_prompts(backend):
    return [call.prompt for call in backend.calls if call.role == "discriminator"]


def test_a_draft_that_qualifies_rests_at_the_approval_gate(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    version = store.get(store.head().cas, CasVersion)
    assert version.qualification.status is QualStatus.QUALIFIED
    assert [call.task for call in backend.calls] == ["cas.draft", "cas.qualify", "cas.challenge"]


def test_a_refine_verdict_drafts_again_with_its_objections_and_its_free_notes_reach_no_one(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, DRAFT),
            "cas.refine.whole": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "cite it precisely",
                    "blockingDefects": [
                        {"ids": ["c1"], "defect": "tighten c1 wording", "confirmed": True}
                    ],
                },
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "tighten c1 wording" in refine.prompt and "cite it precisely" not in refine.prompt
    # The judge's own objection goes back to it as an earlier objection; its notes never do.
    assert all("cite it precisely" not in prompt for prompt in discriminator_prompts(backend))
    assert all('"notes"' not in prompt for prompt in discriminator_prompts(backend))


def test_a_refine_that_names_no_blocking_defect_qualifies_and_records_it(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "refine",
                "notes": "No blocking defect found in the claim set.",
                "blockingDefects": [],
            },
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    version = store.get(store.head().cas, CasVersion)
    assert version.qualification.status is QualStatus.QUALIFIED
    assert "named no blocking defect" in version.qualification.notes
    assert [call.task for call in backend.calls] == ["cas.draft", "cas.qualify", "cas.challenge"]


def test_a_refine_that_names_a_blocking_defect_refines_with_it_as_the_note(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    defect = {
        "ids": ["c1"],
        "defect": "c1 cites no line range for its order claim",
        "confirmed": True,
    }
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, DRAFT),
            "cas.refine.whole": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {"verdict": "refine", "notes": "cite it", "blockingDefects": [defect]},
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert [call.task for call in backend.calls] == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.refine.whole",
        "cas.qualify",
        "cas.challenge",
    ]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "c1: c1 cites no line range for its order claim" in refine.prompt


def test_a_qualified_verdict_that_names_a_blocking_defect_refines(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    defect = {
        "ids": ["c1"],
        "defect": "c1 cites no line range for its order claim",
        "confirmed": True,
    }
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, DRAFT),
            "cas.refine.whole": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": [{"verdict": "qualified", "blockingDefects": [defect]}, QUALIFIED],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert [call.task for call in backend.calls] == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.refine.whole",
        "cas.qualify",
        "cas.challenge",
    ]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "The Discriminator answered qualified but named a blocking defect." in refine.prompt
    assert "c1: c1 cites no line range for its order claim" in refine.prompt


def test_a_defect_with_ids_and_no_text_still_refines_and_is_named_by_its_ids(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    defect = {"ids": ["c1"], "defect": " ", "confirmed": True}
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, DRAFT),
            "cas.refine.whole": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {"verdict": "refine", "notes": "", "blockingDefects": [defect]},
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "c1: no description given" in refine.prompt


def test_a_defect_that_names_only_an_unknown_id_refines_and_labels_the_id_unknown(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    defect = {"ids": ["c9"], "defect": "cites no line range", "confirmed": True}
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, DRAFT),
            "cas.refine.whole": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {"verdict": "refine", "notes": "", "blockingDefects": [defect]},
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "c9 (unknown ID): cites no line range" in refine.prompt


def test_a_refine_overruled_to_qualified_still_acts_on_its_unclear_intent_and_disagreement(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "refine",
                "notes": "Restarts are unclear.",
                "blockingDefects": [],
                "unclearIntent": [UNCLEAR],
                "disagreements": [DISAGREEMENT],
            },
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "insufficient", "notes": "no evidence either way"},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert [call.task for call in backend.calls] == [
        "cas.draft",
        "cas.qualify",
        "cas.challenge",
        "intent.infer",
        "intent.judge",
    ]
    held = cas.view(store, store.head().cas)["held"]
    assert sorted(item["kind"] for item in held) == ["disagreement", "question", "question"]
    assert UNCLEAR["question"] in [item["question"] for item in held]


def test_an_overruled_refine_is_held_for_the_approver_without_another_round(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "refine",
                "notes": "c1 cites no line range",
                "blockingDefects": [],
            },
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert [call.task for call in backend.calls] == ["cas.draft", "cas.qualify", "cas.challenge"]
    (item,) = cas.view(store, store.head().cas)["held"]
    assert item["question"] == (
        "The Discriminator answered refine but named no blocking defect: c1 cites no line range"
    )
    _, _, summary = human.prepare_decision(
        store.path.parent.parent, store, "cas.approval", store.head().cas
    )
    assert summary["heldItems"] == 1 and summary["materialHeldItems"] == 1
    approve(store, store.head().cas)  # a held item does not block approval
    assert store.get(store.head().audit, Audit).status is AuditStatus.DERIVING_FAS


def test_an_engine_check_failure_is_fed_back_as_a_note(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    bad = {
        **DRAFT,
        "claims": [
            {
                **DRAFT["claims"][0],
                "sources": [{"path": "src/queue.py", "lines": [1, 99], "basis": "observation"}],
            }
        ],
    }
    backend = FakeBackend(
        {
            "cas.draft": bad,
            "cas.refine": delta_from(bad, DRAFT),
            "cas.challenge": NO_HITS,
            "cas.qualify": QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert (
        "which has 2 lines" in refine.prompt
    )  # the engine's check reached the Generator as a note


def test_in_scope_coverage_that_is_missing_is_fed_back_and_set_unresolved(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    (root / "README.md").write_text("# Queue\n")
    store = new_audit(tmp_path, root, commit(root))
    readme = {
        "claims": [
            {
                "id": "c2",
                "text": "The README names the queue.",
                "kind": "observation",
                "sources": [{"path": "README.md", "lines": [1, 1], "basis": "observation"}],
                "examples": CLAIM_EXAMPLES,
            }
        ],
        "coverage": [{"path": "README.md", "claimIds": ["c2"]}],
    }
    both = {
        "claims": DRAFT["claims"] + readme["claims"],
        "coverage": DRAFT["coverage"] + readme["coverage"],
    }
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, both),
            "cas.challenge": NO_HITS,
            "cas.qualify": QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "coverage for README.md is missing" in refine.prompt


def test_the_last_claims_round_holds_an_objection_as_a_dispute_and_the_draft_awaits_approval(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "refine",
                "notes": "more",
                "blockingDefects": [{"ids": ["c1"], "defect": "more", "confirmed": True}],
            },
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert [call.task for call in backend.calls] == ["cas.draft", "cas.qualify", "cas.challenge"]
    assert read_meter(store).rounds["cas"] == 1
    [item] = cas.view(store, store.head().cas)["held"]
    assert item["kind"] == "dispute" and item["question"] == "c1: more"
    assert item["affectedClaimIds"] == ["c1"] and item["resolution"] is None


def test_the_round_cap_holds_a_draft_whose_repairs_run_out_in_its_last_round(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    bad_lines = {"path": "src/queue.py", "lines": [1, 99], "basis": "observation"}
    bad = {**DRAFT, "claims": [{**DRAFT["claims"][0], "sources": [bad_lines]}]}
    backend = FakeBackend(
        {"cas.draft": bad, "cas.refine": bad, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED}
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == "Claims round limit reached: 1 rounds used"
    # The draft and one repair share the one round; the refusal after the repair ends it.
    assert [call.task for call in backend.calls] == ["cas.draft", "cas.refine"]
    assert read_meter(store).rounds["cas"] == 1


def test_material_over_400_kb_holds_the_audit_before_any_call(repo, tmp_path):
    root, revision = repo
    (root / "src" / "big.py").write_text("x = 1\n" * 80_000)  # about 480 KB of code
    store = new_audit(tmp_path, root, commit(root, "Add a large file"))
    backend = FakeBackend({"cas.draft": DRAFT})

    audit = run(store, backend)

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason.startswith("The in-scope text is ")
    assert backend.calls == []


def test_an_approved_cas_derives_the_fas_and_hands_off_to_verification(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    run(
        store, FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    )
    approve(store, store.head().cas)

    backend = FakeBackend({"fas.derive": FAS, "fas.qualify": {"verdict": "qualified"}})
    audit = run(store, backend)

    assert (
        audit.status is AuditStatus.HELD
    )  # verification has no step yet, so the audit rests at its hand-off
    assert audit.resume_from is AuditStatus.VERIFYING
    fas = store.get(store.head().fas, FasVersion)
    assert fas.qualification.status is QualStatus.QUALIFIED
    assert "handoff" in kinds(store)
    assert [call.task for call in backend.calls] == ["fas.derive", "fas.qualify"]


def test_the_drafter_is_given_the_text_of_every_in_scope_file_not_only_code_tests_and_docs(
    repo, tmp_path
):
    root, _ = repo
    (root / "Makefile").write_text("check:\n\tuv run pytest\n")
    store = new_audit(tmp_path, root, commit(root, "Add a Makefile"))
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    run(store, backend)

    draft = next(call for call in backend.calls if call.task == "cas.draft")
    paths = {source["path"] for source in material(draft.prompt)["sources"]}
    assert {"src/queue.py", "Makefile"} <= paths
