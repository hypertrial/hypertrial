"""The CAS side of the Specification Convergence Loop: unclear intent that is supported or held, a held item resolved by a
person's edit, a re-audit seeded from the prior approved CAS, and inventory outside the scope."""

import json

from builders import audit as make_audit
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, delta_from, git

from hypertrial.audit import cas, engine, human
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import Engine
from hypertrial.audit.records import (
    Audit,
    AuditStatus,
    CasVersion,
    CoverageStatus,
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
TIGHTER = {
    **DRAFT,
    "claims": [
        {**DRAFT["claims"][0], "text": "Queue entries are returned in arrival order, oldest first."}
    ],
}
QUALIFIED = {"verdict": "qualified", "blockingDefects": []}
QUESTION = "Does the queue keep arrival order across a restart?"
UNCLEAR = {
    "question": QUESTION,
    "claimIds": ["c1"],
    "consequence": "Restarts would reorder held entries.",
    "material": True,
}
INTENT = {
    "intent": "Arrival order survives a restart because the log is replayed in order.",
    "assumptions": ["the log is append-only"],
    "evidence": ["src/queue.py"],
}


def new_audit(tmp_path, root, revision, *, scope=(), prior=None, audit_id=None):
    audit = make_audit(
        repo=str(root),
        revision=revision,
        scope={"paths": list(scope)},
        budget=BUDGET,
        **({"id": audit_id} if audit_id else {}),
        **({"prior": prior} if prior else {}),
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


def audit_of(store) -> Audit:
    return store.get(store.head().audit, Audit)


def approve(store, digest):
    state = store.path.parent.parent
    token, _, _ = human.prepare_decision(state, store, "cas.approval", digest)
    human.commit_decision(state, token, "approve-1")


def material(prompt):
    """The JSON the engine delimited as untrusted material in a prompt."""
    body = prompt.split("<<<UNTRUSTED MATERIAL\n", 1)[1].split("\nUNTRUSTED MATERIAL>>>", 1)[0]
    return json.loads(body)


def tasks(backend):
    return [call.task for call in backend.calls]


def test_a_supported_intent_refines_the_cas_with_the_intent_as_a_note_and_then_qualifies(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, TIGHTER),
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {"verdict": "qualified", "unclearIntent": [UNCLEAR], "blockingDefects": []},
                QUALIFIED,
            ],
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.challenge",
        "intent.infer",
        "intent.judge",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert INTENT["intent"] in refine.prompt and INTENT["assumptions"][0] in refine.prompt
    assert QUESTION in refine.prompt
    head = store.get(store.head().cas, CasVersion)
    assert head.version == 2 and head.qualification.status is QualStatus.QUALIFIED


def test_an_insufficient_intent_is_held_on_the_cas_and_approval_is_still_possible(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "qualified",
                "unclearIntent": [UNCLEAR],
                "blockingDefects": [],
            },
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
    view = cas.view(store, store.head().cas)
    assert view["held"] == [
        {
            "index": 0,
            "kind": "question",
            "question": QUESTION,
            "consequence": UNCLEAR["consequence"],
            "material": True,
            "example": None,
            "affectedClaimIds": ["c1"],
            "resolution": None,
            "assumptions": [],
            "sources": [],
        }
    ]
    assert view["qualification"]["status"] == "qualified"
    approve(store, store.head().cas)
    assert audit_of(store).status is AuditStatus.DERIVING_FAS
    assert cas.view(store, store.head().cas)["approved"] is True


def test_a_held_item_resolved_by_a_cas_edit_requalifies_as_a_new_version_with_its_resolution(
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
                    "unclearIntent": [UNCLEAR],
                    "blockingDefects": [],
                },
                "intent.infer": INTENT,
                "intent.judge": {"verdict": "insufficient", "notes": ""},
            }
        ),
    )
    base = store.head().cas
    resolution = "Restarts replay the log, so arrival order holds across them."

    human.edit_cas(
        store,
        base,
        [{"op": "resolve_held", "index": 0, "resolution": resolution}],
    )
    assert audit_of(store).status is AuditStatus.DRAFTING_CAS
    edited = cas.view(store, store.head().cas)
    assert edited["version"] == 2 and edited["qualification"]["status"] == "unqualified"
    assert edited["held"][0]["resolution"] == resolution

    backend = FakeBackend({"cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    # Only the requalification: no new intent round, and no challenge of claims that did not change.
    assert tasks(backend) == ["cas.qualify"]
    requalified = cas.view(store, store.head().cas)
    assert requalified["version"] == 2 and requalified["qualification"]["status"] == "qualified"
    assert requalified["held"][0]["resolution"] == resolution


def test_a_re_audit_seeds_its_first_draft_from_the_prior_approved_cas(repo, tmp_path):
    root, revision = repo
    prior = new_audit(tmp_path, root, revision)
    run(
        prior, FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    )
    approve(prior, prior.head().cas)
    assert prior.head().approved_cas is not None

    store = new_audit(tmp_path, root, revision, prior=prior.path.name, audit_id="aud-2")
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    run(store, backend)

    draft = next(call for call in backend.calls if call.task == "cas.draft")
    seeded = material(draft.prompt)["artifact"]["prior"]
    assert seeded["version"] == 1
    assert [claim["id"] for claim in seeded["claims"]] == ["c1"]
    assert seeded["claims"][0]["text"] == DRAFT["claims"][0]["text"]
    assert seeded["coverage"]["src/queue.py"]["claimIds"] == ["c1"]


def test_an_inventory_item_outside_the_scope_is_out_of_scope_whatever_the_generator_lists(
    tmp_path,
):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    (root / "src2").mkdir()  # shares the prefix "src" but is not under it
    (root / "src2" / "extra.py").write_text("x = 1\n")
    (root / "README.md").write_text("# Queue\n")
    store = new_audit(tmp_path, root, commit(root), scope=["src"])
    listed = {
        **DRAFT,
        "coverage": [
            {"path": "src/queue.py", "claimIds": ["c1"]},
            {"path": "README.md", "claimIds": ["c1"]},  # the Generator reaches outside the scope
            {"path": "src2/extra.py", "claimIds": []},
        ],
    }
    backend = FakeBackend({"cas.draft": listed, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.challenge",
    ]  # the out-of-scope rows raised no note
    coverage = store.get(store.head().cas, CasVersion).coverage
    assert coverage["README.md"].status is CoverageStatus.OUT_OF_SCOPE
    assert coverage["README.md"].claim_ids == []
    assert coverage["src2/extra.py"].status is CoverageStatus.OUT_OF_SCOPE
    assert coverage["src/queue.py"].status is CoverageStatus.MAPPED
    assert coverage["src/queue.py"].claim_ids == ["c1"]
    draft = next(call for call in backend.calls if call.task == "cas.draft")
    scope_items = material(draft.prompt)["artifact"]["scopeItems"]
    assert [item["path"] for item in scope_items] == ["src/queue.py"]


def test_the_cas_discriminator_is_shown_the_text_of_every_file_a_claim_cites(tmp_path):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    (root / "src").mkdir()
    (root / "src" / "queue.py").write_text("def put(item):\n    return item\n")
    (root / "pyproject.toml").write_text("[project]\nrequires-python = '>=3.12'\n")
    store = new_audit(tmp_path, root, commit(root))
    cites_config = {
        "claims": [
            {
                "id": "c1",
                "text": "The project requires Python 3.12 or later.",
                "kind": "observation",
                "sources": [{"path": "pyproject.toml", "lines": [2, 2], "basis": "observation"}],
                "examples": CLAIM_EXAMPLES,
            }
        ],
        "coverage": [
            {"path": "src/queue.py", "claimIds": []},
            {"path": "pyproject.toml", "claimIds": ["c1"]},
        ],
    }
    backend = FakeBackend(
        {"cas.draft": cites_config, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED}
    )

    run(store, backend)

    qualify = next(call for call in backend.calls if call.task == "cas.qualify")
    assert "requires-python" in qualify.prompt
