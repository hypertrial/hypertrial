"""A supported intent is kept on the CAS with its resolution and assumptions, and a question already answered is not
inferred again when the qualifier raises it in a later round."""

from test_scl_intent import DRAFT, INTENT, UNCLEAR, material, new_audit, run, tasks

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
            "cas.refine": DRAFT,
            "cas.qualify": [
                {"verdict": "qualified", "unclearIntent": [UNCLEAR]},
                {"verdict": "qualified", "unclearIntent": [UNCLEAR]},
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
