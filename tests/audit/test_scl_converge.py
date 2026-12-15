"""The specification loop converges: a retracted objection does not block, an objection to a claim is refined at most twice
and then held as one dispute, a refusal by the engine's checks is repaired within its round, the judge remembers its own
objections, the rounds of each loop are counted apart, and a person's edit keeps the dispute counts."""

from typing import Any

import pytest
from helpers import NO_HITS, delta_from
from test_scl import BUDGET, DRAFT, QUALIFIED, new_audit, run
from test_scl_intent import material, tasks

from hypertrial.audit import engine, human, scl
from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.engine import Meter, read_meter
from hypertrial.audit.records import Audit, AuditStatus, Budget, CasVersion, HeldKind

BAD = {
    **DRAFT,
    "claims": [
        {
            **DRAFT["claims"][0],
            "sources": [{"path": "src/queue.py", "lines": [1, 99], "basis": "observation"}],
        }
    ],
}  # the engine refuses it: the source lines are not in the file
REFINED = {
    **DRAFT,
    "claims": [
        {**DRAFT["claims"][0], "text": "Queue entries are returned in arrival order, oldest first."}
    ],
}  # c1 changes, so the judge sees it as a changed claim
# Refused by the engine's checks: the citation runs past the file's two lines.
WORSE = {
    **DRAFT,
    "claims": [
        {
            **DRAFT["claims"][0],
            "sources": [{"path": "src/queue.py", "lines": [1, 98], "basis": "observation"}],
        }
    ],
}  # refused again: the file has two lines


def objection(
    defect: str, ids: tuple[str, ...] = ("c1",), confirmed: bool = True
) -> dict[str, Any]:
    return {"ids": list(ids), "defect": defect, "confirmed": confirmed}


def qualify(*defects: dict[str, Any], verdict: str = "refine") -> Any:
    return {"verdict": verdict, "notes": "", "blockingDefects": list(defects)}


def head_cas(store) -> str:
    digest = store.head().cas
    assert digest is not None
    return digest


def held(store):
    return store.get(head_cas(store), CasVersion).held


def qualify_artifacts(backend: FakeBackend) -> list[dict[str, Any]]:
    return [
        material(call.prompt)["artifact"] for call in backend.calls if call.task == "cas.qualify"
    ]


def qualify_prompts(backend: FakeBackend) -> list[str]:
    return [call.prompt for call in backend.calls if call.task == "cas.qualify"]


class Crashed(BaseException):
    """Stands in for a process that dies mid-step: not an Exception, so the engine does not catch it."""


class DyingOnce(FakeBackend):
    """Dies the first time it is asked the named task, before it answers."""

    def __init__(self, script: dict[str, Any], task: str) -> None:
        super().__init__(script)
        self.task = task
        self.armed = True

    def send(self, role, task, system, prompt, schema, timeout_seconds):
        if task == self.task and self.armed:
            self.armed = False
            raise Crashed
        return super().send(role, task, system, prompt, schema, timeout_seconds)


def test_a_retracted_objection_does_not_block_and_is_noted_as_not_confirmed(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": qualify(
                objection("cite c1 more precisely", confirmed=False), verdict="qualified"
            ),
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.qualify", "cas.challenge"]
    version = store.get(head_cas(store), CasVersion)
    assert version.qualification.notes == "Not confirmed: c1: cite c1 more precisely"


def test_an_objection_to_a_claim_on_every_pass_is_refined_twice_then_held_as_one_dispute(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 5})
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, REFINED), delta_from(REFINED, DRAFT)],
            "cas.challenge": NO_HITS,
            "cas.qualify": [qualify(objection("tighten c1"))] * 3,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.qualify",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    assert read_meter(store).rounds["cas"] == 3
    [item] = held(store)
    assert item.kind == "dispute" and item.question == "c1: tighten c1"
    assert item.affected_claim_ids == ["c1"] and item.resolution is None
    assert store.get(head_cas(store), CasVersion).disputes == {"c1": 2}


def test_an_objection_to_a_claim_on_every_pass_ends_at_approval_in_bounded_rounds(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)  # the default three rounds
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, REFINED), delta_from(REFINED, DRAFT)],
            "cas.challenge": NO_HITS,
            "cas.qualify": qualify(objection("tighten c1")),
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert read_meter(store).rounds["cas"] == 3
    [item] = held(store)
    assert item.kind == "dispute" and item.affected_claim_ids == ["c1"]


def test_two_differently_worded_disputed_objections_to_one_claim_share_one_held_item(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 5})
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, REFINED), delta_from(REFINED, DRAFT)],
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                qualify(objection("first wording")),
                qualify(objection("first wording")),
                qualify(objection("first wording"), objection("second wording")),
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    [item] = held(store)
    assert item.kind == "dispute"
    assert item.question == "c1: first wording\nc1: second wording"


@pytest.mark.parametrize(
    "named",
    [[["c8"], ["c9"], ["c10"]], [[], [], []]],
    ids=["a-new-id-each-pass", "no-id-each-pass"],
)
def test_a_judge_that_names_a_new_id_or_none_each_pass_still_ends_at_approval_within_the_cap(
    repo, tmp_path, named
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 5})
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, REFINED), delta_from(REFINED, DRAFT)],
            "cas.challenge": NO_HITS,
            "cas.qualify": [qualify(objection("the same defect", ids=ids)) for ids in named],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert tasks(backend).count("cas.refine") == 2
    assert read_meter(store).rounds["cas"] == 3
    [item] = held(store)
    assert item.kind == "dispute" and item.affected_claim_ids == []


def test_a_judge_that_retracts_its_objection_on_a_later_pass_ends_at_once(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, REFINED),
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                qualify(objection("tighten c1")),
                qualify(objection("tighten c1", confirmed=False), verdict="qualified"),
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL and audit.hold_reason is None
    assert tasks(backend) == [
        "cas.draft",
        "cas.qualify",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    assert held(store) == []


def test_a_refusal_by_the_engine_is_repaired_within_its_round_and_charges_one_round(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": BAD,
            "cas.refine": delta_from(BAD, DRAFT),
            "cas.challenge": NO_HITS,
            "cas.qualify": QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(backend) == ["cas.draft", "cas.refine", "cas.qualify", "cas.challenge"]
    refine = next(call for call in backend.calls if call.task == "cas.refine")
    assert "which has 2 lines" in refine.prompt  # the refusal reached the repair as a note
    assert read_meter(store).rounds["cas"] == 1


def test_a_round_repairs_a_refusal_once_and_the_next_round_refines_again(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 2})
    backend = FakeBackend(
        {
            "cas.draft": BAD,
            "cas.refine": [delta_from(BAD, WORSE), delta_from(WORSE, DRAFT)],
            "cas.refine.whole": WORSE,
            "cas.challenge": NO_HITS,
            "cas.qualify": QUALIFIED,
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    # The draft and one repair use round one; the repair's edits do not apply, so it is a whole draft, which is refused
    # again and ends the round. Round two refines.
    assert tasks(backend) == [
        "cas.draft",
        "cas.refine",
        "cas.refine.whole",
        "cas.refine",
        "cas.qualify",
        "cas.challenge",
    ]
    assert read_meter(store).rounds["cas"] == 2
    assert store.get(head_cas(store), CasVersion).version == 3


def test_a_crash_after_a_repair_is_stored_resumes_without_repeating_the_paid_drafts(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    script = {
        "cas.draft": BAD,
        "cas.refine": delta_from(BAD, DRAFT),
        "cas.challenge": NO_HITS,
        "cas.qualify": QUALIFIED,
    }
    first = DyingOnce(script, "cas.qualify")
    with pytest.raises(Crashed):
        run(store, first)
    assert tasks(first) == ["cas.draft", "cas.refine"]
    assert (
        store.get(head_cas(store), CasVersion).qualification.notes == ""
    )  # the repair is the head

    second = FakeBackend({"cas.qualify": QUALIFIED, "cas.challenge": NO_HITS})
    audit = run(store, second)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(second) == ["cas.qualify", "cas.challenge"]


def test_the_judge_reads_no_memory_on_its_first_pass(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend({"cas.draft": DRAFT, "cas.challenge": NO_HITS, "cas.qualify": QUALIFIED})

    run(store, backend)

    [first] = qualify_artifacts(backend)
    assert "earlierObjections" not in first and "changedClaims" not in first


def test_the_second_pass_gives_the_judge_its_objection_and_exactly_the_changed_claims(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, REFINED), {"edits": []}],
            "cas.refine.whole": REFINED,
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                qualify(objection("tighten c1")),
                qualify(objection("tighten c1")),
                QUALIFIED,
            ],
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    _, second, third = qualify_artifacts(backend)
    assert second["earlierObjections"] == [{"ids": ["c1"], "defect": "tighten c1"}]
    assert second["changedClaims"] == ["c1"]
    # The same objection restated is kept once, and a refinement that changes no claim changes none.
    assert third["earlierObjections"] == [{"ids": ["c1"], "defect": "tighten c1"}]
    assert third["changedClaims"] == []


def test_an_unconfirmed_objection_is_never_given_back_to_the_judge(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": delta_from(DRAFT, REFINED),
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                qualify(
                    objection("tighten c1"),
                    objection("RETRACTED-DEFECT-TEXT", confirmed=False),
                ),
                QUALIFIED,
            ],
        }
    )

    run(store, backend)

    assert all("RETRACTED-DEFECT-TEXT" not in prompt for prompt in qualify_prompts(backend))
    _, second = qualify_artifacts(backend)
    assert second["earlierObjections"] == [{"ids": ["c1"], "defect": "tighten c1"}]


def test_no_generator_note_reaches_the_judge(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    backend = FakeBackend(
        {
            "cas.draft": BAD,
            "cas.refine": [delta_from(BAD, DRAFT), delta_from(DRAFT, REFINED)],
            "cas.challenge": NO_HITS,
            "cas.qualify": [
                {
                    "verdict": "refine",
                    "notes": "JUDGE-NOTE-MARK",
                    "blockingDefects": [objection("tighten c1")],
                },
                QUALIFIED,
            ],
        }
    )

    run(store, backend)

    refine = [call for call in backend.calls if call.task == "cas.refine"][-1]
    assert (
        "tighten c1" in refine.prompt
    )  # the Generator is given the objection, never the free notes
    assert "JUDGE-NOTE-MARK" not in refine.prompt
    for marker in ("which has 2 lines", "JUDGE-NOTE-MARK"):
        assert all(marker not in prompt for prompt in qualify_prompts(backend))


def test_a_run_that_dies_after_the_judge_answered_resumes_with_the_same_later_prompts(
    repo, tmp_path
):
    root, revision = repo
    script = {
        "cas.draft": DRAFT,
        "cas.refine": delta_from(DRAFT, REFINED),
        "cas.challenge": NO_HITS,
        "cas.qualify": [qualify(objection("tighten c1")), QUALIFIED],
    }
    whole_store = new_audit(tmp_path / "whole", root, revision)
    whole = FakeBackend(script)
    run(whole_store, whole)

    died_store = new_audit(tmp_path / "died", root, revision)
    died = DyingOnce(script, "cas.refine")
    with pytest.raises(Crashed):
        run(died_store, died)
    assert tasks(died) == ["cas.draft", "cas.qualify"]

    resumed = FakeBackend({**script, "cas.qualify": QUALIFIED})  # the first answer is replayed
    audit = run(died_store, resumed)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(resumed) == ["cas.refine", "cas.qualify", "cas.challenge"]
    assert qualify_prompts(resumed) == qualify_prompts(whole)[1:]


@pytest.mark.parametrize("cap", [1, 3])
def test_a_round_that_dies_resumes_as_the_same_round(repo, tmp_path, cap):
    """A stopped attempt is not charged: a middle round does not become the last one, and the last one still ends at approval."""
    root, revision = repo
    script = {
        "cas.draft": DRAFT,
        "cas.qualify": [qualify(objection("tighten c1", confirmed=cap == 1))],
        "cas.challenge": NO_HITS,
    }
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": cap})
    for _ in range(2):
        with pytest.raises(Crashed):
            run(store, DyingOnce(script, "cas.challenge"))
        assert read_meter(store).rounds["cas"] == 0

    resumed = FakeBackend(script)
    audit = run(store, resumed)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(resumed) == ["cas.challenge"]
    assert read_meter(store).rounds["cas"] == 1
    assert (HeldKind.DISPUTE in {item.kind for item in held(store)}) == (cap == 1)


def test_a_repair_that_stops_is_not_given_again_on_resume(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 1})
    with pytest.raises(Crashed):
        run(store, DyingOnce({"cas.draft": BAD}, "cas.refine"))

    resumed = FakeBackend(
        {
            "cas.refine": [delta_from(BAD, WORSE), delta_from(WORSE, DRAFT)],
            "cas.refine.whole": WORSE,
        }
    )
    audit = run(store, resumed)

    assert (
        audit.status is AuditStatus.HELD
    )  # as an uninterrupted run ends: one repair, then the cap
    assert tasks(resumed) == ["cas.refine", "cas.refine.whole"]


def test_a_failure_while_the_step_commits_counts_the_round_once_and_does_not_repeat_it(
    repo, tmp_path, monkeypatch
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    put, failed = store.put, []

    def fail_once(record):
        if (
            isinstance(record, Audit)
            and record.status is AuditStatus.AWAITING_CAS_APPROVAL
            and not failed
        ):
            failed.append(True)
            raise OSError("disk full")
        return put(record)

    monkeypatch.setattr(store, "put", fail_once)
    script = {"cas.draft": DRAFT, "cas.qualify": QUALIFIED, "cas.challenge": NO_HITS}
    audit = run(store, FakeBackend(script))
    assert audit.status is AuditStatus.HELD and "disk full" in (audit.hold_reason or "")
    assert read_meter(store).rounds["cas"] == 1

    resumed = FakeBackend(script)
    assert run(store, resumed).status is AuditStatus.AWAITING_CAS_APPROVAL
    assert tasks(resumed) == [] and read_meter(store).rounds["cas"] == 1


def test_a_blocking_objection_always_leaves_the_author_a_note():
    # Empty notes on an unqualified version would read as a person's edit.
    assert scl._defect_line(scl.BlockingDefect(ids=["c1"], defect="", confirmed=True), {"c1"})
    assert scl._defect_line(scl.BlockingDefect(ids=[], defect="x", confirmed=True), set())


def test_a_blocking_objection_counts_only_the_ids_not_yet_exhausted():
    item = scl.BlockingDefect(ids=["c1", "c2"], defect="they conflict", confirmed=True)
    _, _, counts = scl._split([(item, ["c1", "c2"])], {"c1": 2}, last=False)
    assert counts == {"c1": 2, "c2": 1}


def test_a_person_edit_keeps_the_dispute_counts(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 5})
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.refine": [delta_from(DRAFT, REFINED), delta_from(REFINED, DRAFT)],
            "cas.challenge": NO_HITS,
            "cas.qualify": [qualify(objection("tighten c1"))] * 3,
        }
    )
    run(store, backend)
    assert store.get(head_cas(store), CasVersion).disputes == {"c1": 2}

    before = store.get(head_cas(store), CasVersion)
    digest = human.edit_cas(
        store,
        head_cas(store),
        [{"op": "resolve_held", "index": 0, "resolution": "Arrival order is the intent."}],
    )

    edited = store.get(digest, CasVersion)
    assert edited.disputes == {"c1": 2}
    assert before.judged is not None
    assert (edited.objections, edited.judged) == (before.objections, before.judged)
    assert edited.held[0].resolution == "Arrival order is the intent."


def test_claims_obligations_and_re_entry_rounds_are_counted_apart():
    meter = Meter()
    assert engine.loop_of(AuditStatus.DRAFTING_CAS, meter) == "cas"
    assert engine.loop_of(AuditStatus.DERIVING_FAS, meter) == "fas"
    assert engine.loop_of(AuditStatus.VERIFYING, meter) == "ivl"

    meter.rounds["ivl"] = (
        1  # verification has used a round, so later CAS and FAS rounds are re-entries
    )
    assert engine.loop_of(AuditStatus.DRAFTING_CAS, meter) == "reentry"
    assert engine.loop_of(AuditStatus.DERIVING_FAS, meter) == "reentry"
    assert engine.loop_of(AuditStatus.VERIFYING, meter) == "ivl"


def test_the_specification_budget_cannot_be_lowered_below_the_largest_of_its_three_loops(
    repo, tmp_path
):
    root, revision = repo
    store = new_audit(tmp_path, root, revision, budget={**BUDGET, "scl_rounds": 2})
    engine._write_meter(store, Meter(rounds={"cas": 1, "fas": 2, "reentry": 1, "ivl": 0}))

    with pytest.raises(ValueError, match="already at 2"):
        engine.set_budget(store, Budget.model_validate({**BUDGET, "scl_rounds": 1}))
    raised = engine.set_budget(store, Budget.model_validate({**BUDGET, "scl_rounds": 3}))
    assert raised.budget.scl_rounds == 3
