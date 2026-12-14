"""The material a CAS call reads: a lock file is left out and named, needs no claim, and its cited lines are still sent; a cited
range of a file the material sends whole is sent once; and the 400 KB limit counts only the material sent."""

from helpers import CLAIM_EXAMPLES, NO_HITS, commit, git
from test_scl_intent import DRAFT, QUALIFIED, material, new_audit, run, tasks

from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import read_meter
from hypertrial.audit.records import AuditStatus, CasVersion, QualStatus
from hypertrial.audit.scl import LOCK_FILES

QUEUE = "def put(item):\n    return item\n"
LOCK = '[[package]]\nname = "pinned-marker"\nversion = "1.0"\n'


def make_repo(tmp_path, files):
    root = tmp_path / "repo"
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "user.name", "Test")
    git(root, "config", "user.email", "test@example.test")
    for path, text in files.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(text)
    return root, commit(root)


def prompts(backend, task):
    return next(call for call in backend.calls if call.task == task)


def test_a_lock_file_needs_no_claim_and_the_draft_qualifies_in_one_round(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify", "cas.challenge"]
    assert read_meter(store).rounds["scl"] == 1
    version = store.get(store.head().cas, CasVersion)
    assert version.qualification.status is QualStatus.QUALIFIED
    assert "uv.lock" not in version.coverage


def test_the_lock_file_is_named_as_present_but_its_content_is_not_sent(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    run(store, backend)

    draft = prompts(backend, "cas.draft")
    qualify = prompts(backend, "cas.qualify")
    for call in (draft, qualify):
        assert "pinned-marker" not in call.prompt
        assert "uv.lock" not in [source["path"] for source in material(call.prompt)["sources"]]
    scope = material(draft.prompt)["artifact"]["scopeItems"]
    assert "uv.lock" in [item["path"] for item in scope]
    left_out = material(qualify.prompt)["artifact"]["leftOut"]
    assert [item["path"] for item in left_out] == ["uv.lock"]


def test_a_claim_may_cite_lock_lines_and_only_those_lines_are_sent(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
    store = new_audit(tmp_path, root, revision)
    pinned = {
        "id": "c2",
        "text": "The lock pins the marker package.",
        "kind": "observation",
        "sources": [{"path": "uv.lock", "lines": [2, 2], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    cites_lock = {
        "claims": DRAFT["claims"] + [pinned],
        "coverage": [
            {"path": "src/queue.py", "claimIds": ["c1"]},
            {"path": "uv.lock", "claimIds": ["c2"]},
        ],
    }
    backend = FakeBackend(
        {"cas.draft": cites_lock, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED}
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify", "cas.challenge"]
    qualify = prompts(backend, "cas.qualify")
    lock_sources = [s for s in material(qualify.prompt)["sources"] if s["path"] == "uv.lock"]
    assert lock_sources == [
        {"path": "uv.lock", "text": '2: name = "pinned-marker"', "lines": [2, 2]}
    ]
    assert 'version = "1.0"' not in qualify.prompt


def test_a_cited_range_of_a_file_sent_whole_is_sent_once(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE})
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    run(store, backend)

    qualify = prompts(backend, "cas.qualify")
    queue_sources = [s for s in material(qualify.prompt)["sources"] if s["path"] == "src/queue.py"]
    assert queue_sources == [
        {"path": "src/queue.py", "text": "1: def put(item):\n2:     return item"}
    ]


def test_a_draft_without_a_lock_file_sends_the_same_material_as_before(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE})
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    run(store, backend)

    draft = material(prompts(backend, "cas.draft").prompt)
    assert draft == {
        "artifact": {"scopeItems": [{"path": "src/queue.py", "kind": "code"}]},
        "sources": [{"path": "src/queue.py", "text": "1: def put(item):\n2:     return item"}],
    }


def test_every_named_lock_file_is_left_out_wherever_it_sits(tmp_path):
    names = sorted(LOCK_FILES)
    files = {"src/queue.py": QUEUE, **{f"pkg/{name}": f"marker-{name}\n" for name in names}}
    root, revision = make_repo(tmp_path, files)
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    for call in backend.calls:
        assert not any(f"marker-{name}" in call.prompt for name in names)
    left_out = material(prompts(backend, "cas.qualify").prompt)["artifact"]["leftOut"]
    assert sorted(item["path"] for item in left_out) == sorted(f"pkg/{name}" for name in names)


def test_a_lock_file_larger_than_the_material_limit_does_not_hold_the_audit(tmp_path):
    root, revision = make_repo(
        tmp_path, {"src/queue.py": QUEUE, "uv.lock": "x = 1\n" * 80_000}
    )  # about 480 KB, which the material never sends
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert audit.hold_reason is None
