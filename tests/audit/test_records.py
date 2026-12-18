import pytest
from builders import (
    FAKE_DIGEST,
    OTHER_DIGEST,
    REVISION,
    TWO_POSITIVE,
    audit,
    cas,
    check,
    claim,
    fas,
    finding,
    gap,
    head,
    obligation,
    proof_run,
    proposal,
    report,
    result_row,
    run,
)
from pydantic import ValidationError

from hypertrial.audit.records import (
    Audit,
    Call,
    CasVersion,
    Check,
    Claim,
    Coverage,
    Disputed,
    Expected,
    FasVersion,
    Finding,
    Guidance,
    Head,
    HeldIntent,
    InventoryItem,
    ModelLink,
    Replay,
    Report,
    Returns,
    RunRecord,
    Scope,
    TraceBody,
)
from hypertrial.canonical import json_bytes

THIRD_DIGEST = "d" * 64


def _wire(record):
    return json_bytes(record.model_dump(mode="json"))


def _observed(matched: bool) -> list[dict]:
    return [
        {
            "step": "s1",
            "observation": "obs1",
            "expected": {"kind": "returns", "value": None},
            "observed": {"kind": "returns", "value": None},
            "matched": matched,
        }
    ]


@pytest.mark.parametrize(
    "record",
    [
        audit(),
        audit(status="held", hold_reason="unresolved intent", resume_from="drafting_cas"),
        claim(),
        obligation(depends=[FAKE_DIGEST]),
        check(),
        run(),
        run(outcome="passed", unattempted=[]),
        run(outcome="failed", unattempted=[], observations=_observed(False)),
        finding(state="corroborated", reproduction=FAKE_DIGEST, critiques=TWO_POSITIVE),
        finding(
            verdict="supports",
            state="corroborated",
            critiques=[
                {
                    "agent": "findings.assess.1",
                    "verdict": "confirmed",
                    "blind": True,
                    "assessed": "supports",
                },
                {"agent": "findings.confirm.2", "verdict": "confirmed"},
            ],
        ),
        # A smallest reproduction is one of a corroborated contradiction's runs.
        finding(
            state="corroborated",
            runs=[FAKE_DIGEST, OTHER_DIGEST],
            reproduction=FAKE_DIGEST,
            reduced=OTHER_DIGEST,
            critiques=TWO_POSITIVE,
        ),
        finding(state="rejected", critiques=[{"agent": "engine", "verdict": "rejected"}]),
        finding(
            state="rejected",
            critiques=[
                {
                    "agent": "findings.assess.1",
                    "verdict": "rejected",
                    "blind": True,
                    "assessed": "open",
                },
                {"agent": "findings.corroborate.2", "verdict": "reproduced"},
            ],
        ),
        proof_run(),
        proof_run(
            proof={"status": "refuted", "detail": "z3 found a model", "counterexample": "(x)"},
            outcome="failed",
        ),
        proposal(),
        proposal(checks=[FAKE_DIGEST]),
        fas(obligations=[FAKE_DIGEST], merges={"o1@1": ["o1@2"]}),
        cas(
            claims=[FAKE_DIGEST],
            coverage={"src/queue.py": {"status": "mapped", "claim_ids": ["c1"]}},
        ),
        gap(depends=[FAKE_DIGEST]),
        report(),
        report(
            results=[result_row(replay=[THIRD_DIGEST])],
            depends=[FAKE_DIGEST, OTHER_DIGEST, THIRD_DIGEST],
        ),
        report(
            state="published",
            frozen_digest=THIRD_DIGEST,
            depends=[FAKE_DIGEST, OTHER_DIGEST, THIRD_DIGEST],
        ),
        Head(audit=FAKE_DIGEST),
        head(approved_cas=FAKE_DIGEST),
        InventoryItem(path="src/link.py", kind="other", blob_digest="a" * 40, symlink=True),
    ],
)
def test_round_trip_preserves_the_record(record):
    again = type(record).model_validate_json(_wire(record))
    assert again == record
    assert _wire(again) == _wire(record)


def test_a_stored_disagreement_without_sides_still_loads_with_no_side():
    # Records stored before sides were recorded have no side on their sources.
    held = HeldIntent.model_validate(
        {
            "kind": "disagreement",
            "question": "Which order?",
            "consequence": "Order changes.",
            "material": True,
            "sources": [{"path": "README.md"}, {"path": "src/queue.py", "lines": [1, 2]}],
        }
    )
    disputed = Disputed.model_validate(
        {"question": "Which order?", "claims": ["c1"], "sources": [{"path": "README.md"}]}
    )
    assert [source.side for source in held.sources] == [None, None]
    assert [source.side for source in disputed.sources] == [None]


def test_equal_content_has_equal_wire_bytes_whatever_the_input_order():
    first = audit()
    second = Audit.model_validate(
        {
            "created": first.created,
            "status": "drafting_cas",
            "scope": {"note": "queue only", "paths": ["src"]},
            "budget": {
                "ivl_rounds": 5,
                "scl_rounds": 3,
                "wall_clock_seconds": 3600,
                "dollars": 5.0,
            },
            "model": "claude-haiku-5-5",
            "revision": REVISION,
            "repo": "/work/repo",
            "id": "aud-1",
        }
    )
    assert _wire(first) == _wire(second)


def test_unknown_fields_are_rejected():
    data = audit().model_dump(mode="json") | {"stale": True}
    with pytest.raises(ValidationError):
        Audit.model_validate(data)


def test_records_are_frozen():
    with pytest.raises(ValidationError):
        audit().status = "published"


def test_result_rows_default_to_not_fresh():
    assert result_row().fresh is False


@pytest.mark.parametrize(
    "build",
    [
        lambda: audit(id="../escape"),
        lambda: audit(id=""),
        lambda: audit(repo="relative/repo"),
        lambda: audit(revision="main"),
        lambda: audit(status="held", resume_from="drafting_cas"),  # a stopped audit needs a reason
        lambda: audit(
            status="held", hold_reason="unresolved intent"
        ),  # a held audit needs a resume point
        lambda: audit(status="incomplete", hold_reason="out of scope", resume_from="drafting_cas"),
        lambda: audit(
            status="drafting_cas", resume_from="verifying"
        ),  # only a held or interrupted audit resumes
        lambda: audit(status="drafting_cas", hold_reason="not stopped"),
        lambda: audit(prior="aud-1"),
        lambda: audit(created="2026-12-11T12:00:00"),  # naive time
        lambda: audit(
            budget={"dollars": 0, "wall_clock_seconds": 1, "scl_rounds": 1, "ivl_rounds": 1}
        ),
        lambda: audit(scope={"paths": ["../outside"], "note": ""}),
        lambda: audit(scope={"paths": ["src", "src"], "note": ""}),
        lambda: claim(sources=[]),
        lambda: claim(sources=[{"path": "src/queue.py", "lines": [9, 3], "basis": "observation"}]),
        lambda: claim(
            sources=[{"path": "src/queue.py", "lines": [3, 9]}]
        ),  # a source needs its basis
        lambda: claim(
            examples=[{"kind": "accepted", "start": "", "action": "dequeue", "result": "A"}]
        ),
        lambda: claim(
            examples=[{"kind": "maybe", "start": "A", "action": "dequeue", "result": "A"}]
        ),
        lambda: claim(depends_on=["c1"]),
        lambda: claim(parent="c1"),
        lambda: Coverage(status="mapped"),
        lambda: Coverage(status="unresolved", claim_ids=["c1"]),
        lambda: obligation(claim_ids=[]),
        lambda: obligation(id="o 1"),
        lambda: cas(claims=[FAKE_DIGEST, FAKE_DIGEST], depends=[FAKE_DIGEST, FAKE_DIGEST]),
        lambda: cas(claims=[FAKE_DIGEST], depends=[]),
        lambda: check(kind="z3"),  # a z3 check needs a proof body, not trace steps
        lambda: check(obligations=["o1"]),  # refs are ID@version
        lambda: check(obligations=["o1@1", "o1@1"]),
        lambda: check(
            body={
                "entry_point": "queue.Queue",
                "steps": [
                    {
                        "op": "call",
                        "id": "s1",
                        "receiver": "s0",  # no construct step s0 before it
                        "method": "put",
                        "expect": {
                            "observation": "obs1",
                            "obligations": ["o1@1"],
                            "outcome": {"kind": "raises", "exception": "ValueError"},
                        },
                    }
                ],
            }
        ),
        lambda: TraceBody.model_validate(
            {
                "entry_point": "queue.Queue",
                "steps": [
                    {
                        "op": "construct",
                        "id": "s1",
                        "target": "queue.Queue",
                        "expect": {
                            "observation": "obs1",
                            "obligations": [],
                            "outcome": {"kind": "returns", "value": None},
                        },
                    },
                    {
                        "op": "construct",
                        "id": "s1",  # duplicate step ID
                        "target": "queue.Queue",
                        "expect": {
                            "observation": "obs2",
                            "obligations": [],
                            "outcome": {"kind": "returns", "value": None},
                        },
                    },
                ],
            }
        ),
        lambda: run(depends=[FAKE_DIGEST, FAKE_DIGEST]),  # depends must be exactly the check digest
        lambda: run(unattempted=["s1"]),  # s1 is observed in the default fixture
        # A3: a passed run attempted every step and matched every observation.
        lambda: run(outcome="passed"),  # s2 is unattempted
        lambda: run(outcome="passed", unattempted=[], observations=_observed(False)),
        # A3: a failed run has an observation that did not match.
        lambda: run(outcome="failed", unattempted=[]),
        lambda: finding(depends=[FAKE_DIGEST, FAKE_DIGEST], runs=[FAKE_DIGEST]),
        lambda: finding(state="corroborated"),  # needs a reproduction and two critiques
        lambda: finding(state="corroborated", reproduction=FAKE_DIGEST, critiques=TWO_POSITIVE[:1]),
        lambda: finding(
            state="corroborated",
            reproduction=FAKE_DIGEST,
            critiques=[TWO_POSITIVE[0], {"agent": "d2", "verdict": "rejected"}],
        ),
        lambda: finding(state="corroborated", reproduction=OTHER_DIGEST, critiques=TWO_POSITIVE),
        # A corroborated finding's blind review assesses its verdict.
        lambda: finding(
            state="corroborated",
            reproduction=FAKE_DIGEST,
            critiques=[
                {
                    "agent": "findings.assess.1",
                    "verdict": "reproduced",
                    "blind": True,
                    "assessed": "open",
                },
                TWO_POSITIVE[1],
            ],
        ),
        lambda: finding(
            state="corroborated", reproduction=FAKE_DIGEST, critiques=[TWO_POSITIVE[1]] * 2
        ),
        # A smallest reproduction is one of the runs, of a corroborated contradiction only.
        lambda: finding(
            state="corroborated",
            reproduction=FAKE_DIGEST,
            reduced=OTHER_DIGEST,
            critiques=TWO_POSITIVE,
        ),
        lambda: finding(
            state="rejected",
            reduced=FAKE_DIGEST,
            critiques=[{"agent": "d2", "verdict": "rejected"}],
        ),
        lambda: finding(
            verdict="supports",
            state="corroborated",
            reduced=FAKE_DIGEST,
            critiques=[
                {
                    "agent": "findings.assess.1",
                    "verdict": "confirmed",
                    "blind": True,
                    "assessed": "supports",
                },
                {"agent": "findings.confirm.2", "verdict": "confirmed"},
            ],
        ),
        lambda: finding(
            verdict="supports",
            state="corroborated",
            critiques=[
                {"agent": "findings.confirm.1", "verdict": "confirmed"},
                {"agent": "findings.confirm.2", "verdict": "rejected"},
            ],
        ),
        lambda: finding(
            verdict="supports",
            state="corroborated",
            critiques=[
                {"agent": "findings.confirm.1", "verdict": "confirmed"},
                {"agent": "findings.confirm.1", "verdict": "confirmed"},
            ],
        ),
        lambda: finding(verdict="open"),  # an open verdict is no finding
        lambda: proof_run(outcome="failed"),  # a validated proof passes
        lambda: proof_run(proof={"status": "refuted", "detail": "d"}, outcome="passed"),
        lambda: proof_run(
            observations=_observed(False), unattempted=["s2"]
        ),  # a proof has no steps
        lambda: proof_run(proof={"status": "validated", "detail": "d", "counterexample": "x"}),
        lambda: proof_run(image="sha256:abc", entry_point="queue.Queue"),
        lambda: proposal(depends=[FAKE_DIGEST, FAKE_DIGEST]),  # obligations, then checks, in order
        lambda: proposal(obligations=[]),
        # A7: the proposer cannot critique its own finding, and corroboration needs a confirming critic.
        lambda: finding(critiques=[{"agent": "p1", "verdict": "reproduced"}]),
        lambda: finding(state="corroborated", critiques=[{"agent": "d2", "verdict": "rejected"}]),
        lambda: finding(state="corroborated", critiques=[{"agent": "p1", "verdict": "reproduced"}]),
        lambda: finding(critiques=[{"agent": "d2", "verdict": "maybe"}]),  # not a verdict
        # A blind critique names its own verdict, and only a blind one does.
        lambda: finding(critiques=[{"agent": "d1", "verdict": "rejected", "blind": True}]),
        lambda: finding(critiques=[{"agent": "d1", "verdict": "rejected", "assessed": "open"}]),
        # A4: merge targets are distinct refs.
        lambda: fas(obligations=[FAKE_DIGEST], merges={"o1@1": ["o1@2", "o1@2"]}),
        lambda: InventoryItem(path="a.py", kind="code", blob_digest="a" * 40, symlink=True),
        lambda: gap(ref="", depends=[FAKE_DIGEST]),
        # A2: depends must name the replay runs, and a published report its frozen draft.
        lambda: report(results=[result_row(replay=[THIRD_DIGEST])]),
        lambda: report(state="published"),
        lambda: report(state="draft", frozen_digest=THIRD_DIGEST),
        lambda: report(
            state="published", frozen_digest=THIRD_DIGEST, depends=[FAKE_DIGEST, OTHER_DIGEST]
        ),
        lambda: Report.model_validate(
            {
                "audit": "aud-1",
                "revision": REVISION,
                "scope": Scope(paths=[]).model_dump(),
                "cas": FAKE_DIGEST,
                "fas": FAKE_DIGEST,
                "results": [],
                "findings": [],
                "rejected": [],
                "gaps": [],
                "state": "published",  # a published report names its frozen draft
                "depends": [FAKE_DIGEST, FAKE_DIGEST],
            }
        ),
    ],
)
def test_invariants_are_enforced(build):
    with pytest.raises(ValidationError):
        build()


def test_a_finding_depends_on_its_runs():
    with pytest.raises(ValidationError):
        Finding.model_validate(finding().model_dump(mode="json") | {"depends": []})


def test_guidance_depends_on_its_finding_obligation_and_witness_in_that_order():
    data = {
        "finding": "a" * 64,
        "obligation": "b" * 64,
        "witness": "c" * 64,
        "proposal": "Raise QueueFull when full.",
        "depends": ["a" * 64, "b" * 64, "c" * 64],
    }
    assert Guidance.model_validate(data).witness == "c" * 64
    with pytest.raises(ValidationError):
        Guidance.model_validate(data | {"depends": ["b" * 64, "a" * 64, "c" * 64]})
    with pytest.raises(ValidationError):
        Guidance.model_validate(data | {"proposal": ""})


def test_a_replay_holds_either_its_fresh_run_or_the_reason_it_could_not_run():
    data = {"run": "a" * 64, "unavailable": "The runner VM is not running", "depends": ["a" * 64]}
    assert Replay.model_validate(data).unavailable == "The runner VM is not running"
    with pytest.raises(ValidationError):
        Replay.model_validate(data | {"depends": ["b" * 64]})
    with pytest.raises(ValidationError):
        Replay.model_validate(data | {"unavailable": None})
    with pytest.raises(ValidationError):
        Replay.model_validate(data | {"differences": [{"recorded": 1, "replayed": 2}]})


def test_a_finding_needs_a_proposer():
    data = finding().model_dump(mode="json")
    del data["proposer"]
    with pytest.raises(ValidationError):
        Finding.model_validate(data)


def test_enums_and_bounds_reject_unknown_values():
    with pytest.raises(ValidationError):
        Claim.model_validate(claim().model_dump(mode="json") | {"kind": "guess"})
    with pytest.raises(ValidationError):
        RunRecord.model_validate(run().model_dump(mode="json") | {"outcome": "ok"})
    with pytest.raises(ValidationError):
        CasVersion.model_validate(cas().model_dump(mode="json") | {"version": 0})
    with pytest.raises(ValidationError):
        Check.model_validate(check().model_dump(mode="json") | {"kind": "proof"})
    with pytest.raises(ValidationError):
        FasVersion.model_validate(fas().model_dump(mode="json") | {"version": 0})


def _expect():
    return Expected(
        observation="o1", obligations=["queue.rejects-when-full@1"], outcome=Returns(value=None)
    )


@pytest.mark.parametrize("method", ["__len__", "__setattr__", "__iter__", "dequeue", "items_2"])
def test_a_call_step_may_name_len_or_a_public_method(method):
    assert Call(id="n", receiver="mk", method=method, expect=_expect()).method == method


@pytest.mark.parametrize("method", ["__init__", "__getitem__", "_items", "__len__x"])
def test_a_call_step_names_no_other_dunder_or_private_method(method):
    with pytest.raises(ValidationError):
        Call(id="n", receiver="mk", method=method, expect=_expect())


def _relation_run(outcome, *, differ, pairs=({"left": "lo", "right": "ro"},)):
    """A relation run with one returned value on each side. The right value's digest differs when differ is set."""
    left = {
        "step": "l1",
        "observation": "lo",
        "expected": {"kind": "returns", "value": 1},
        "observed": {"kind": "returns", "value": 1},
        "sha256": FAKE_DIGEST,
        "matched": True,
    }
    right = {
        **left,
        "step": "r1",
        "observation": "ro",
        "sha256": OTHER_DIGEST if differ else FAKE_DIGEST,
    }
    return {
        "observations": [left, right],
        "pairs": list(pairs),
        "unattempted": [],
        "outcome": outcome,
    }


@pytest.mark.parametrize(
    "fields",
    [
        {"outcome": "failed", "differ": False},  # a failed relation has a pair that differs
        {"outcome": "passed", "differ": True},  # a passed relation has every pair the same
        {"outcome": "passed", "differ": False, "pairs": ({"left": "lo", "right": "nope"},)},
    ],
)
def test_a_relation_run_outcome_follows_from_its_pairs(fields):
    with pytest.raises(ValidationError):
        run(**_relation_run(**fields))


def test_a_relation_run_whose_pairs_agree_or_differ_as_its_outcome_says_is_valid():
    run(**_relation_run("passed", differ=False))
    run(**_relation_run("failed", differ=True))


@pytest.mark.parametrize("operation", ["__setattr__", "__delattr__", "_items"])
def test_a_model_link_never_stands_for_an_attribute_write(operation):
    link = {"path": "q.py", "lines": None, "target": "q.Queue", "transitions": "t"}
    assert ModelLink(**link, operation="__len__").operation == "__len__"
    with pytest.raises(ValidationError):
        ModelLink(**link, operation=operation)
