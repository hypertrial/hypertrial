"""The material a CAS call reads: a lock file is left out and named, needs no claim, and its cited lines are still sent; a cited
range of a file the material sends whole is sent once; the 400 KB limit counts only the material sent; and the approver
sees which lock files were left out."""

from helpers import CLAIM_EXAMPLES, NO_HITS, commit, delta_from, git
from test_scl_intent import (
    DRAFT,
    INTENT,
    QUALIFIED,
    TIGHTER,
    UNCLEAR,
    material,
    new_audit,
    run,
    tasks,
)

from hypertrial.audit import human
from hypertrial.audit.agents import FakeBackend, Source, build_prompt
from hypertrial.audit.cas import LOCK_FILES
from hypertrial.audit.engine import read_meter
from hypertrial.audit.records import AuditStatus, CasVersion, QualStatus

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


def left_out(prompt):
    return material(prompt)["artifact"]["leftOut"]


def test_a_lock_file_needs_no_claim_and_the_draft_qualifies_in_one_round(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify", "cas.challenge"]
    assert read_meter(store).rounds["cas"] == 1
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
    assert left_out(qualify.prompt)["paths"] == ["uv.lock"]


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


def test_the_refinement_is_shown_the_lock_lines_a_claim_cites_but_never_a_refused_citation(
    tmp_path,
):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
    store = new_audit(tmp_path, root, revision)

    def cites(*lines):
        pinned = {
            "id": "c2",
            "text": "The lock pins the marker package.",
            "kind": "observation",
            "sources": [{"path": "uv.lock", "lines": list(lines), "basis": "observation"}],
            "examples": CLAIM_EXAMPLES,
        }
        return {
            "claims": DRAFT["claims"] + [pinned],
            "coverage": [
                {"path": "src/queue.py", "claimIds": ["c1"]},
                {"path": "uv.lock", "claimIds": ["c2"]},
            ],
        }

    defect = {"ids": ["c2"], "defect": "cite the version", "confirmed": True}
    backend = FakeBackend(
        {
            "cas.draft": cites(1, 3),  # the whole file, as a range
            "cas.refine": [
                delta_from(cites(1, 3), cites(2, 2)),
                delta_from(cites(2, 2), cites(2, 3)),
            ],
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {"verdict": "refine", "notes": "", "blockingDefects": [defect]},
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    repair, refine = (call.prompt for call in backend.calls if call.task == "cas.refine")
    assert "cites all of uv.lock, a lock file" in repair
    assert [s["path"] for s in material(repair)["sources"]] == ["src/queue.py"]
    assert [s for s in material(refine)["sources"] if s["path"] == "uv.lock"] == [
        {"path": "uv.lock", "text": '2: name = "pinned-marker"', "lines": [2, 2]}
    ]


def test_a_lock_file_cited_without_lines_is_refused_and_the_generator_is_told(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
    store = new_audit(tmp_path, root, revision)
    whole_lock = {
        "id": "c2",
        "text": "The lock pins the marker package.",
        "kind": "observation",
        "sources": [{"path": "uv.lock", "lines": None, "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    cites_whole = {
        "claims": DRAFT["claims"] + [whole_lock],
        "coverage": [
            {"path": "src/queue.py", "claimIds": ["c1"]},
            {"path": "uv.lock", "claimIds": ["c2"]},
        ],
    }
    cites_lines = {
        **cites_whole,
        "claims": DRAFT["claims"]
        + [
            {
                **whole_lock,
                "sources": [{"path": "uv.lock", "lines": [2, 2], "basis": "observation"}],
            }
        ],
    }
    backend = FakeBackend(
        {
            "cas.draft": cites_whole,
            "cas.refine": delta_from(cites_whole, cites_lines),
            "cas.challenge": NO_HITS,
            "cas.qualify": QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.refine", "cas.qualify", "cas.challenge"]
    refine = prompts(backend, "cas.refine")
    assert "claim c2 cites uv.lock, a lock file, without lines" in material(refine.prompt)["notes"]
    assert all(
        'version = "1.0"' not in call.prompt for call in backend.calls
    )  # never the whole file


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
    whole_file = {
        **DRAFT,
        "claims": [
            {**DRAFT["claims"][0], "sources": [{"path": "src/queue.py", "basis": "observation"}]}
        ],
    }
    backend = FakeBackend(
        {"cas.draft": whole_file, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED}
    )

    run(store, backend)

    draft = material(prompts(backend, "cas.draft").prompt)
    assert draft == {
        "artifact": {"scopeItems": [{"path": "src/queue.py", "kind": "code"}]},
        "sources": [{"path": "src/queue.py", "text": "1: def put(item):\n2:     return item"}],
    }
    # With no lock file and no cited range, the Discriminator's prompts are the builder's output for the file alone.
    whole = [Source("src/queue.py", QUEUE, None)]
    for task in ("cas.qualify", "cas.challenge"):
        call = prompts(backend, task)
        artifact = material(call.prompt)["artifact"]
        assert "leftOut" not in artifact
        assert call.prompt == build_prompt(task, artifact, whole, None)[1]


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
    paths = left_out(prompts(backend, "cas.qualify").prompt)["paths"]
    assert sorted(paths) == sorted(f"pkg/{name}" for name in names)


def test_a_lock_file_larger_than_the_material_limit_does_not_hold_the_audit(tmp_path):
    root, revision = make_repo(
        tmp_path, {"src/queue.py": QUEUE, "uv.lock": "x = 1\n" * 80_000}
    )  # about 480 KB, which the material never sends
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert audit.hold_reason is None


def test_the_lock_file_notice_reaches_the_refinement_and_the_intent_calls(tmp_path):
    root, revision = make_repo(tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK})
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
    for task in ("cas.challenge", "intent.infer", "intent.judge", "cas.refine"):
        assert left_out(prompts(backend, task).prompt)["paths"] == ["uv.lock"], task


def test_the_approval_summary_lists_the_lock_files_the_material_left_out(tmp_path):
    root, revision = make_repo(
        tmp_path, {"src/queue.py": QUEUE, "uv.lock": LOCK, "vendor/go.sum": "h1:marker\n"}
    )
    store = new_audit(tmp_path, root, revision)
    run(
        store, FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})
    )

    _, _, summary = human.prepare_decision(
        store.path.parent.parent, store, "cas.approval", store.head().cas
    )

    assert summary["leftOut"] == ["uv.lock", "vendor/go.sum"]
    assert summary["coverage"]["unresolved"] == 0
