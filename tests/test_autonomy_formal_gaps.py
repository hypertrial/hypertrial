"""Reviewers record formal gaps instead of deferring for them, and checkpoints name what blocks a session."""

import pytest
from fakes import pinned
from test_autonomy import Agent, GitHub, Worker, run
from test_autonomy import repo as repo  # noqa: F401

from mentat.autonomy import Coordinator
from mentat.autonomy_final_review import (
    FORMAL_GAP_NOTE,
    GAP_CLAUSE_HOSTED,
    GAP_CLAUSE_LOCAL,
    blocked_by,
    gap_clause,
    has_gaps,
)
from mentat.autonomy_state import STATUSES, Store

REVIEW_KINDS = ("review_verification", "review_fix", "review_final", "review_final_source")
NON_REVIEW_KINDS = (
    "generate_spec",
    "generate_verification",
    "investigate_defect",
    "review_spec",
    "adjudicate_defect",
    "adjudicate_domain",
)
LOCAL_TRIAL = {"base": "a" * 40, "request_id": "request-1", "repair_paths": ()}
# Local-trial wording.
NAMING_TEXT = "name each such claim in a finding; the controller records its formal gap"
EXCLUSION_TEXT = "Counterexamples (status unconfirmed-counterexample), refuted claims and evidenced violations are potential defects, so defer for them."
DEFINITION_TEXT = "solely because of a claim proof gap: a claim that is unattempted,"
LOCAL_GAP_CLAUSE = "request a concrete additional executable command or defer; for a claim proof gap alone, name it in findings and do not defer."
LOCAL_DEPENDENCY_TEXT = "Other unresolved dependencies go in unresolved_dependencies and mean defer; accept or revise only when it is empty. Only named claim proof gaps are exempt from unresolved_dependencies."
# Hosted wording, copied from 091fe28.
HOSTED_GAP_CLAUSE = "request a concrete additional executable command or defer with the unsupported gap. Return accept only"
HOSTED_DEPENDENCY_TEXT = "Accept or revise only with no unresolved dependency; otherwise defer. Correspondence is not a theorem."


def prompt_for(repo, tmp_path, kind, *, local=False, **payload):
    coordinator = Coordinator(
        repo,
        Store(tmp_path / "state/state.db"),
        Agent(),
        Worker(),
        GitHub(),
        local_trial=LOCAL_TRIAL if local else None,
    )
    return coordinator._prompt(
        {"loop": "ivl", "payload": {"kind": kind, **payload}}, {"head": "head", "base": "base"}
    )


@pytest.mark.parametrize("kind", REVIEW_KINDS)
def test_local_trial_reviewers_receive_formal_gap_note(repo, tmp_path, kind):
    prompt = prompt_for(repo, tmp_path, kind, local=True)
    assert FORMAL_GAP_NOTE in prompt
    assert EXCLUSION_TEXT in prompt
    assert NAMING_TEXT in prompt
    assert DEFINITION_TEXT in prompt


@pytest.mark.parametrize("kind", ("review_verification", "review_fix", "review_final"))
def test_local_trial_fallback_names_claim_proof_gaps_without_deferring(repo, tmp_path, kind):
    assert LOCAL_GAP_CLAUSE in prompt_for(repo, tmp_path, kind, local=True)


def test_local_trial_source_review_limits_exemption_to_claim_proof_gaps(repo, tmp_path):
    assert LOCAL_DEPENDENCY_TEXT in prompt_for(repo, tmp_path, "review_final_source", local=True)


def test_local_trial_final_review_with_source_coverage_receives_formal_gap_note(repo, tmp_path):
    prompt = prompt_for(repo, tmp_path, "review_final", local=True, source_coverage={"batches": 1})
    assert "Aggregate the verified current source-batch inspections" in prompt
    assert FORMAL_GAP_NOTE in prompt


@pytest.mark.parametrize("kind", NON_REVIEW_KINDS)
def test_local_trial_generators_spec_and_adjudication_omit_formal_gap_note(repo, tmp_path, kind):
    prompt = prompt_for(repo, tmp_path, kind, local=True)
    assert FORMAL_GAP_NOTE not in prompt
    assert LOCAL_GAP_CLAUSE not in prompt
    assert LOCAL_DEPENDENCY_TEXT not in prompt


@pytest.mark.parametrize("kind", REVIEW_KINDS + NON_REVIEW_KINDS)
def test_hosted_prompts_carry_no_formal_gap_wording(repo, tmp_path, kind):
    prompt = prompt_for(repo, tmp_path, kind)
    assert FORMAL_GAP_NOTE not in prompt
    assert EXCLUSION_TEXT not in prompt
    assert DEFINITION_TEXT not in prompt
    assert LOCAL_GAP_CLAUSE not in prompt
    assert LOCAL_DEPENDENCY_TEXT not in prompt


@pytest.mark.parametrize("kind", ("review_verification", "review_fix", "review_final"))
def test_hosted_fallback_keeps_defer_with_unsupported_gap(repo, tmp_path, kind):
    assert HOSTED_GAP_CLAUSE in prompt_for(repo, tmp_path, kind)


def test_hosted_source_review_keeps_original_dependency_rule(repo, tmp_path):
    assert HOSTED_DEPENDENCY_TEXT in prompt_for(repo, tmp_path, "review_final_source")


def test_hosted_final_review_with_source_coverage_has_no_note(repo, tmp_path):
    prompt = prompt_for(repo, tmp_path, "review_final", source_coverage={"batches": 1})
    assert "Aggregate the verified current source-batch inspections" in prompt
    assert FORMAL_GAP_NOTE not in prompt


def job(status="succeeded", decision=None):
    outcome = None if decision is None else {"result": {"decision": decision}}
    return {"status": status, "payload": {"kind": "review_verification"}, "outcome": outcome}


def state(jobs=(), findings=(), claims=()):
    return {"jobs": list(jobs), "findings": list(findings), "claims": list(claims)}


@pytest.mark.parametrize(
    ("snapshot", "unresolved"),
    [
        ({"claims": [], "findings": []}, []),
        ({"claims": [{"id": "claim"}], "findings": []}, ["claim"]),
        ({"claims": [{"id": "claim"}], "findings": [{"status": "inconclusive"}]}, []),
        ({"claims": [{"id": "claim"}], "findings": [{"status": "unsupported"}]}, []),
        ({"claims": [{"id": "claim"}], "findings": [{"status": "gap"}]}, []),
    ],
    ids=["no-claims", "unresolved-claim", "inconclusive", "unsupported", "gap"],
)
def test_has_gaps_is_true_for_each_gap_term(snapshot, unresolved):
    assert has_gaps(snapshot, unresolved) is True


def test_has_gaps_is_false_for_clean_snapshot():
    clean = state(jobs=[job(decision="accept")], findings=[{"status": "passed"}], claims=[{"id": "claim"}])
    assert has_gaps(clean, []) is False


def test_blocked_by_names_only_unresolved_claims():
    assert blocked_by(state(jobs=[job()], claims=[{"id": "claim"}]), ["claim"], "blocked") == ["unresolved_claims"]


def test_blocked_by_names_missing_claims_as_unresolved():
    assert blocked_by(state(jobs=[job()]), [], "blocked") == ["unresolved_claims"]


def test_blocked_by_separates_deferred_review_from_unresolved_claims():
    snapshot = state(
        jobs=[job(decision="defer"), job(decision="defer")],
        findings=[{"status": "inconclusive"}],
        claims=[{"id": "claim"}],
    )
    assert blocked_by(snapshot, ["claim"], "blocked") == [
        "deferred_decisions",
        "gap_findings",
        "unresolved_claims",
    ]


def test_blocked_by_names_failed_job():
    assert blocked_by(state(jobs=[job(status="failed")], claims=[{"id": "claim"}]), [], "blocked") == ["failed_jobs"]


def test_blocked_by_is_empty_when_not_blocked():
    snapshot = state(jobs=[job(decision="accept")], claims=[{"id": "claim"}])
    assert blocked_by(snapshot, [], "completed") == []
    assert blocked_by(snapshot, ["claim"], "paused") == []


def test_blocked_by_is_nonempty_only_when_status_is_blocked():
    snapshot = state(jobs=[job(status="failed")], claims=[{"id": "claim"}])
    for status in STATUSES:
        assert bool(blocked_by(snapshot, ["claim"], status)) is (status == "blocked"), status


@pytest.mark.parametrize(
    "outcome",
    [None, "text", ["list"], {"result": "defer"}, {"result": None}, {"result": ["defer"]}],
    ids=["none", "string", "list", "string-result", "null-result", "list-result"],
)
def test_malformed_outcomes_neither_raise_nor_count_as_deferrals(outcome):
    snapshot = state(jobs=[{"status": "succeeded", "payload": {}, "outcome": outcome}], claims=[{"id": "claim"}])
    assert blocked_by(snapshot, ["claim"], "blocked") == ["unresolved_claims"]


def test_session_checkpoint_records_blocked_by(repo, tmp_path):
    snapshot, _, _ = run(repo, tmp_path)
    checkpoint = [e for e in snapshot["events"] if e["kind"] == "session_checkpoint"][-1]["payload"]

    assert snapshot["session"]["status"] == "blocked"
    assert "unresolved_claims" in checkpoint["blocked_by"]
    assert checkpoint["blocked_by"] == sorted(checkpoint["blocked_by"])


def test_local_gap_clause_only_for_formal_gap_kinds():
    assert gap_clause("review_verification", True) == GAP_CLAUSE_LOCAL
    assert gap_clause("generate_fix", True) == GAP_CLAUSE_HOSTED
    assert gap_clause("review_verification", False) == GAP_CLAUSE_HOSTED


def test_read_only_audit_handoff_requests_supported_source_contract_and_review(repo, tmp_path):
    generator = prompt_for(repo, tmp_path, 'generate_spec', local=True)
    reviewer = prompt_for(repo, tmp_path, 'review_spec', local=True)
    assert 'Author a reviewed source obligation' in generator
    assert 'when the included source supports it' in generator
    assert 'Do not defer solely' in generator
    assert 'formal_contract' in generator
    for field in ('path', 'function', 'inputs', 'requires', 'ensures'):
        assert f'"{field}"' in generator
    assert 'pure Python' in generator
    assert 'included' in generator and 'requirement' in generator
    assert 'unsupported' in generator.lower() and 'unattempted' in generator.lower()
    assert 'Review each formal_contract' in reviewer
    assert 'selected function' in reviewer
    for term in ('source', 'domain', 'assumptions', 'postcondition'):
        assert term in reviewer.lower()
    assert 'controller' in reviewer.lower() and 'proof' in reviewer.lower()


@pytest.mark.parametrize('excluded', ['hosted', 'repair-paths', 'repair-job', 'source-cycle', 'qualification'])
def test_formal_handoff_is_limited_to_read_only_whole_repository_audit(repo, tmp_path, excluded):
    trial = None if excluded == 'hosted' else {
        **LOCAL_TRIAL, 'repair_paths': ('src.py',) if excluded == 'repair-paths' else ()}
    coordinator = Coordinator(repo, Store(tmp_path / 'state/state.db'), Agent(), Worker(), GitHub(),
                              local_trial=trial)
    if excluded == 'qualification':
        coordinator.spec_surface = 'src.py'
    for kind in ('generate_spec', 'review_spec'):
        payload = {'kind': kind}
        if excluded == 'repair-job':
            payload['repair'] = {'source': 'approved repair'}
        if excluded == 'source-cycle':
            payload['source_cycle_id'] = 'repair-source-cycle'
        prompt = coordinator._prompt({'loop': 'scl', 'payload': payload}, {'head': 'head', 'base': 'base'})
        assert 'Author a reviewed source obligation' not in prompt
        assert 'Review each formal_contract' not in prompt


def test_verification_generator_does_not_acquire_specification_authority(repo, tmp_path):
    prompt = prompt_for(repo, tmp_path, 'generate_verification', local=True)
    assert 'Author a reviewed source obligation' not in prompt
    assert 'Review each formal_contract' not in prompt
    assert 'formal contracts remain owned by specification generation and its reviewers' in prompt
    assert 'Add isolated verification artifacts only' in prompt


def test_local_generation_prompt_is_supplied_with_actual_committed_source(repo, tmp_path):
    import json

    from test_autonomy import git

    from mentat.autonomy import default_config

    coordinator = Coordinator(repo, Store(tmp_path / 'state/state.db'), Agent(), Worker(), GitHub(),
                              local_trial=LOCAL_TRIAL)
    coordinator.config = pinned(default_config(repo))
    head = git(repo, 'rev-parse', 'HEAD')
    job = {'loop': 'scl', 'payload': {'kind': 'generate_spec', 'target_head': head}}
    text, _, _, _ = coordinator._source_context(head, job)
    prompt = coordinator._prompt(job, {'head': head, 'base': head}) + text
    context = json.loads(prompt.split('SOURCE_CONTEXT_JSON:\n', 1)[1])
    assert context['files']['src.py'] == 'def value(): return 1\n'
    assert 'Author a reviewed source obligation' in prompt


def test_source_contract_solver_keeps_proof_and_counterexample_distinct(repo):
    from test_autonomy import git

    from mentat.source_verify import verify_source

    (repo / 'src.py').write_text('def clamp(x): return 0 if x < 0 else 10 if x > 10 else x\n')
    git(repo, 'add', 'src.py')
    git(repo, 'commit', '-qm', 'bounded source')
    head = git(repo, 'rev-parse', 'HEAD')
    contract = {'path': 'src.py', 'function': 'clamp', 'inputs': {'x': 'int'}, 'requires': 'True'}
    proved = verify_source(repo, head, **contract, ensures='0 <= result <= 10')
    counterexample = verify_source(repo, head, **contract, ensures='1 <= result <= 10')
    assert proved['status'] == 'proved'
    assert counterexample['status'] == 'counterexample'
    witness = counterexample['counterexample']['x']
    assert type(witness) is int and max(0, min(10, witness)) < 1
