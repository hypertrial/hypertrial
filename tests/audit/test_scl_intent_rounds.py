"""A supported intent is kept on the CAS with its resolution and assumptions, and a question already answered is not
inferred again when the qualifier raises it in a later round."""

from helpers import NO_HITS, delta_from
from test_scl_intent import DRAFT, INTENT, QUESTION, UNCLEAR, material, new_audit, run, tasks

from hypertrial.audit.agents import FakeBackend
from hypertrial.audit.records import AuditStatus, CasVersion


def test_a_supported_intent_is_judged_with_its_assumptions_and_kept_resolved_on_the_cas(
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
                {"verdict": "qualified", "unclearIntent": [UNCLEAR], "blockingDefects": []},
                {"verdict": "qualified", "unclearIntent": [UNCLEAR], "blockingDefects": []},
            ],
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "supported", "notes": ""},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    judge = next(call for call in backend.calls if call.task == "intent.judge")
    assert material(judge.prompt)["artifact"]["assumptions"] == INTENT["assumptions"]
    assert (
        tasks(backend).count("intent.infer") == 1
    )  # the question raised again is already answered
    [held] = store.get(store.head().cas, CasVersion).held
    assert held.question == UNCLEAR["question"]
    assert held.resolution == INTENT["intent"]
    assert held.assumptions == INTENT["assumptions"]


def test_a_round_infers_at_most_two_new_questions_however_many_the_qualifier_raises(repo, tmp_path):
    root, revision = repo
    store = new_audit(tmp_path, root, revision)
    questions = [
        {
            "question": f"Question {n}?",
            "claimIds": ["c1"],
            "consequence": "It changes c1.",
            "material": False,
        }
        for n in range(4)
    ]
    backend = FakeBackend(
        {
            "cas.draft": DRAFT,
            "cas.challenge": NO_HITS,
            "cas.qualify": {
                "verdict": "qualified",
                "unclearIntent": questions,
                "blockingDefects": [],
            },
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "insufficient", "notes": ""},
        }
    )

    run(store, backend)

    assert tasks(backend).count("intent.infer") == 2
    # The questions past the cap are held unresolved and unjudged, not dropped.
    held = store.get(store.head().cas, CasVersion).held
    assert [item.question for item in held] == [f"Question {n}?" for n in range(4)]
    assert [item.resolution for item in held] == [None] * 4


def test_the_qualifier_is_shown_the_open_questions_so_it_does_not_ask_them_again(repo, tmp_path):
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
                    "notes": "Cite c1 more precisely.",
                    "blockingDefects": [
                        {"ids": ["c1"], "defect": "Cite c1 more precisely.", "confirmed": True}
                    ],
                    "unclearIntent": [UNCLEAR],
                },
                {"verdict": "qualified", "blockingDefects": []},
            ],
            "intent.infer": INTENT,
            "intent.judge": {"verdict": "insufficient", "notes": "no evidence either way"},
        }
    )

    audit = run(store, backend)

    assert audit.status is AuditStatus.AWAITING_CAS_APPROVAL
    first, second = [call for call in backend.calls if call.task == "cas.qualify"]
    assert material(first.prompt)["artifact"]["openQuestions"] == []
    assert material(second.prompt)["artifact"]["openQuestions"] == [QUESTION]
