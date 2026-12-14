"""The engine's checks on what a round may cite and conclude: out-of-scope and unreadable citations, an empty CAS, a
deficiency that names no approved claim, and the gate on verification."""

import pytest
from helpers import CLAIM_EXAMPLES, NO_HITS, commit, delta_from, git
from test_scl_fas import CAS_QUALIFIED, FAS, QUALIFIED, approved, run
from test_scl_intent import new_audit

from hypertrial.audit import inventory
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.records import AuditStatus, InventoryKind

QUEUE_ONLY = {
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


def write_repo(tmp_path, files):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    for path, data in files.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_bytes(data)
    return root, commit(root)


def tasks(backend):
    return [call.task for call in backend.calls]


def test_a_claim_citing_an_out_of_scope_file_is_a_note_and_the_round_refines(tmp_path):
    root, revision = write_repo(
        tmp_path,
        {"src/queue.py": b"def put(item):\n    return item\n", "README.md": b"# Queue\n"},
    )
    store = new_audit(tmp_path, root, revision, scope=("src",))
    cites_readme = {
        "claims": [
            {
                "id": "c1",
                "text": "The README names the queue.",
                "kind": "observation",
                "sources": [{"path": "README.md", "lines": [1, 1], "basis": "observation"}],
                "examples": CLAIM_EXAMPLES,
            }
        ],
        "coverage": [{"path": "src/queue.py", "claimIds": []}],
    }
    backend = FakeBackend(
        {
            "cas.draft": cites_readme,
            "cas.refine": delta_from(cites_readme, QUEUE_ONLY),
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "README.md, which is out of scope" in refine.prompt


def test_a_file_that_is_not_utf8_is_other_and_a_claim_citing_it_is_a_note(tmp_path):
    root, revision = write_repo(
        tmp_path,
        {"src/queue.py": b"def put(item):\n    return item\n", "src/bad.py": b"\xff\xfe\x00bad\n"},
    )
    kinds = {item.path: item.kind for item in inventory.build(root, revision).items}
    assert kinds == {"src/queue.py": InventoryKind.CODE, "src/bad.py": InventoryKind.OTHER}

    store = new_audit(tmp_path, root, revision)
    cites_bad = {
        "claims": [
            {
                "id": "c1",
                "text": "The file is queue code.",
                "kind": "observation",
                "sources": [{"path": "src/bad.py", "basis": "observation"}],
                "examples": CLAIM_EXAMPLES,
            }
        ],
        "coverage": [
            {"path": "src/queue.py", "claimIds": []},
            {"path": "src/bad.py", "claimIds": ["c1"]},
        ],
    }
    refined = {
        "claims": QUEUE_ONLY["claims"],
        "coverage": [*QUEUE_ONLY["coverage"], {"path": "src/bad.py", "claimIds": []}],
    }
    backend = FakeBackend(
        {
            "cas.draft": cites_bad,
            "cas.refine": delta_from(cites_bad, refined),
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "src/bad.py, which is not readable text" in refine.prompt


def test_an_empty_cas_cannot_qualify_and_is_refined(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    empty = {"claims": [], "coverage": [{"path": "src/queue.py", "claimIds": []}]}
    backend = FakeBackend(
        {
            "cas.draft": empty,
            "cas.refine": delta_from(empty, QUEUE_ONLY),
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.refine", "cas.qualify", "cas.challenge"]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "maps no in-scope item to a claim, so it cannot qualify" in refine.prompt


def test_a_behavioural_claim_without_a_forbidden_example_is_a_draft_problem(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    no_forbidden = {
        "claims": [{**QUEUE_ONLY["claims"][0], "examples": [CLAIM_EXAMPLES[0]]}],
        "coverage": QUEUE_ONLY["coverage"],
    }
    backend = FakeBackend(
        {
            "cas.draft": no_forbidden,
            "cas.refine": delta_from(no_forbidden, QUEUE_ONLY),
            "cas.challenge": NO_HITS,
            "cas.qualify": CAS_QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == [
        "cas.draft",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]  # the draft is refined, never qualified
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert (
        "claim c1 states behaviour, so it needs an accepted and a forbidden example"
        in refine.prompt
    )


def test_an_unknown_claim_needs_no_examples(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    unknown = {
        "claims": [{**QUEUE_ONLY["claims"][0], "kind": "unknown", "examples": []}],
        "coverage": QUEUE_ONLY["coverage"],
    }
    backend = FakeBackend(
        {"cas.draft": unknown, "cas.challenge": NO_HITS, "cas.qualify": CAS_QUALIFIED}
    )

    assert run(store, backend).status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify"]


@pytest.mark.parametrize(
    "deficiencies",
    [[], [{"claimIds": ["c9"], "reason": "c9 is not an approved claim"}]],
    ids=["empty", "unknown id"],
)
def test_a_cas_deficiency_that_names_no_approved_claim_is_a_refinement(
    repo_with_doc, tmp_path, deficiencies
):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    backend = FakeBackend(
        {
            "fas.derive": FAS,
            "fas.refine": FAS,
            "fas.qualify": [{"verdict": "cas_deficiency", "deficiencies": deficiencies}, QUALIFIED],
        }
    )

    audit = run(store, backend)

    assert "cas.amend" not in tasks(backend)
    assert audit.resume_from is AuditStatus.VERIFYING
    assert tasks(backend) == ["fas.derive", "fas.qualify", "fas.refine", "fas.qualify"]


def test_a_fas_whose_version_went_stale_while_held_is_not_verified(repo_with_doc, tmp_path):
    root, revision = repo_with_doc
    store = new_audit(tmp_path, root, revision)
    approved(store)
    held = run(store, FakeBackend({"fas.derive": FAS, "fas.qualify": QUALIFIED}))
    assert held.resume_from is AuditStatus.VERIFYING
    assert store.head().fas in store.mark_stale(
        store.head().approved_cas
    )  # a stale CAS reaches the FAS built on it

    audit = run(store, FakeBackend({}))

    assert audit.status is AuditStatus.HELD
    assert audit.hold_reason == "Cannot verify: the obligations version is out of date"
