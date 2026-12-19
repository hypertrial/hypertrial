//! The status rule (V2-003), table-driven: each reason a claim stays `observed`, and the cases where it moves.

mod support;

use hypertrial_contracts::{ClaimStatus, Provenance, Record};
use hypertrial_decision::{
    Attempt, Corroboration, DecisionError, Hold, ObligationBlock, Rejection, corroborate,
};
use hypertrial_evidence::Changes;
use serde_json::{Value, json};
use support::{
    CLAIM_CALL, CLAIM_MODEL, CLAIM_PROMPT, fixture_values, id, model_provenance, network_of,
    remove, set_field, value_of,
};

const CLAIM: &str = "claim-full-rejects";
const CHECK: &str = "check-full-enqueue";
const RESULT: &str = "result-full-enqueue-r1";
const OBLIGATION: &str = "obligation-size-unchanged";

/// A way to edit the fixture's records before the rule runs.
type Edit = fn(&mut Vec<Value>);

/// One row of the table: a name, an edit, the changes, and the reasons the claim stays observed.
type HoldCase = (&'static str, Edit, Changes, Vec<Hold>);

/// Runs the status rule on the edited fixture.
fn run(edit: impl FnOnce(&mut Vec<Value>), changes: &Changes, claim: &str) -> Corroboration {
    let mut values = fixture_values();
    edit(&mut values);
    corroborate(&network_of(&values), &id(claim), changes).expect("the claim is in the network")
}

fn attempt(check: &str, result: Option<&str>, rejection: Rejection) -> Attempt {
    Attempt {
        check: id(check),
        result: result.map(id),
        rejection,
    }
}

fn unsupported(attempts: Vec<Attempt>) -> Hold {
    Hold::Obligation {
        obligation: id(OBLIGATION),
        block: ObligationBlock::Unsupported(attempts),
    }
}

fn no_edit(_: &mut Vec<Value>) {}

#[test]
fn a_claim_with_a_current_passing_chain_moves_to_corroborated() {
    let outcome = run(no_edit, &Changes::default(), CLAIM);
    let Corroboration::Moved(claim) = outcome else {
        panic!("the claim should move, got {outcome:?}");
    };
    assert_eq!(claim.common.id, id(CLAIM));
    assert_eq!(claim.status(), ClaimStatus::Corroborated);
    assert_eq!(claim.common.provenance, Provenance::Engine);
    let before = fixture_network_record(CLAIM);
    assert_eq!(claim.subject(), before.subject());
    assert_eq!(claim.basis(), before.basis());
    assert_eq!(claim.statement(), before.statement());
    assert_eq!(claim.common.revision, before.common.revision);
    assert_eq!(
        claim.sentence(),
        before.sentence(),
        "the sentence regenerates unchanged"
    );
    assert_ne!(
        Record::Claim(*claim).digest().expect("digest"),
        Record::Claim(before).digest().expect("digest"),
        "a status change is a new record with a new digest"
    );
}

fn fixture_network_record(claim: &str) -> hypertrial_contracts::Claim {
    let values = fixture_values();
    match Record::from_value(&value_of(&values, claim)).expect("the fixture claim is valid") {
        Record::Claim(claim) => claim,
        other => panic!("expected a claim, got {}", other.wire_type()),
    }
}

#[test]
fn every_way_a_claim_stays_observed_is_named() {
    // (name, edit, changes, expected reasons)
    let table: Vec<HoldCase> = vec![
        (
            "a proposed claim has no result and never corroborates directly",
            |values| set_field(values, CLAIM, "status", json!("proposed")),
            Changes::default(),
            vec![Hold::NotObserved(ClaimStatus::Proposed)],
        ),
        (
            "a claim already corroborated does not move again",
            |values| set_field(values, CLAIM, "status", json!("corroborated")),
            Changes::default(),
            vec![Hold::NotObserved(ClaimStatus::Corroborated)],
        ),
        (
            "a claim with zero obligations is not corroborated",
            |values| remove(values, "edge-full-derives-size"),
            Changes::default(),
            vec![Hold::NoObligations],
        ),
        (
            "an obligation no check discharges",
            |values| remove(values, "edge-check-discharges-size"),
            Changes::default(),
            vec![Hold::Obligation {
                obligation: id(OBLIGATION),
                block: ObligationBlock::Unchecked,
            }],
        ),
        (
            "a check with no result",
            |values| remove(values, "edge-result-evidences-check"),
            Changes::default(),
            vec![unsupported(vec![attempt(CHECK, None, Rejection::NoResult)])],
        ),
        (
            "the control passed, so the check could not fail",
            |values| set_field(values, RESULT, "control_outcome", json!("passed")),
            Changes::default(),
            vec![unsupported(vec![attempt(
                CHECK,
                Some(RESULT),
                Rejection::ControlNotFailed,
            )])],
        ),
        (
            "the witness did not reach the case",
            |values| set_field(values, RESULT, "witness_reached", json!(false)),
            Changes::default(),
            vec![unsupported(vec![attempt(
                CHECK,
                Some(RESULT),
                Rejection::WitnessNotReached,
            )])],
        ),
        (
            "the check did not pass in this run",
            |values| set_field(values, RESULT, "outcome", json!("failed")),
            Changes::default(),
            vec![unsupported(vec![attempt(
                CHECK,
                Some(RESULT),
                Rejection::NotPassed,
            )])],
        ),
        (
            "a stale result, because the claim's assumption changed",
            no_edit,
            Changes {
                records: [id("assumption-single-thread")].into_iter().collect(),
                symbols: Default::default(),
            },
            vec![unsupported(vec![attempt(
                CHECK,
                Some(RESULT),
                Rejection::Stale,
            )])],
        ),
    ];
    for (name, edit, changes, expected) in table {
        assert_eq!(
            run(edit, &changes, CLAIM),
            Corroboration::Stays(expected),
            "{name}"
        );
    }
}

#[test]
fn a_claim_with_no_obligation_names_that_reason() {
    assert_eq!(
        run(no_edit, &Changes::default(), "claim-size-bounded"),
        Corroboration::Stays(vec![Hold::NoObligations])
    );
}

#[test]
fn a_passing_sibling_result_makes_a_mixed_obligation_move() {
    // A second result for the same check fails its control. The first still counts, so the obligation is supported.
    let outcome = run(
        |values| {
            let mut second = value_of(values, RESULT);
            second["id"] = json!("result-full-enqueue-r2");
            second["control_outcome"] = json!("passed");
            values.push(second);
            values.push(json!({
                "type": "evidences",
                "id": "edge-result-r2-evidences-check",
                "revision": support::REV,
                "provenance": "engine",
                "from": "result-full-enqueue-r2",
                "to": CHECK
            }));
        },
        &Changes::default(),
        CLAIM,
    );
    assert!(matches!(outcome, Corroboration::Moved(_)), "{outcome:?}");
}

#[test]
fn every_rejected_result_of_a_mixed_obligation_is_listed() {
    // Two results: one fails its control, the other fails its outcome. Neither counts, and both are listed in order.
    let outcome = run(
        |values| {
            let mut second = value_of(values, RESULT);
            second["id"] = json!("result-full-enqueue-r2");
            second["outcome"] = json!("failed");
            values.push(second);
            values.push(json!({
                "type": "evidences",
                "id": "edge-result-r2-evidences-check",
                "revision": support::REV,
                "provenance": "engine",
                "from": "result-full-enqueue-r2",
                "to": CHECK
            }));
            set_field(values, RESULT, "control_outcome", json!("passed"));
        },
        &Changes::default(),
        CLAIM,
    );
    assert_eq!(
        outcome,
        Corroboration::Stays(vec![unsupported(vec![
            attempt(CHECK, Some(RESULT), Rejection::ControlNotFailed),
            attempt(CHECK, Some("result-full-enqueue-r2"), Rejection::NotPassed),
        ])])
    );
}

#[test]
fn a_check_written_by_the_claims_own_call_does_not_judge_it() {
    let outcome = run(
        |values| {
            set_field(
                values,
                CHECK,
                "provenance",
                model_provenance(CLAIM_MODEL, "check-v1", CLAIM_CALL),
            )
        },
        &Changes::default(),
        CLAIM,
    );
    assert_eq!(
        outcome,
        Corroboration::Stays(vec![unsupported(vec![attempt(
            CHECK,
            None,
            Rejection::CheckSelfJudged
        )])])
    );
}

#[test]
fn a_result_written_by_the_claims_model_and_prompt_does_not_judge_it() {
    let outcome = run(
        |values| {
            set_field(
                values,
                RESULT,
                "provenance",
                model_provenance(CLAIM_MODEL, CLAIM_PROMPT, "call-other"),
            )
        },
        &Changes::default(),
        CLAIM,
    );
    assert_eq!(
        outcome,
        Corroboration::Stays(vec![unsupported(vec![attempt(
            CHECK,
            Some(RESULT),
            Rejection::ResultSelfJudged
        )])])
    );
}

#[test]
fn a_check_by_the_same_model_under_another_prompt_still_counts() {
    // The fixture's check is written by the same model as the claim, under a different prompt: it is not self-judging.
    assert!(matches!(
        run(no_edit, &Changes::default(), CLAIM),
        Corroboration::Moved(_)
    ));
}

#[test]
fn an_unknown_claim_and_a_non_claim_are_refused() {
    let network = network_of(&fixture_values());
    assert_eq!(
        corroborate(&network, &id("no-such-claim"), &Changes::default()),
        Err(DecisionError::UnknownRecord(id("no-such-claim")))
    );
    assert_eq!(
        corroborate(&network, &id(RESULT), &Changes::default()),
        Err(DecisionError::NotAClaim(id(RESULT)))
    );
}

#[test]
fn a_run_that_errored_does_not_pass_its_check() {
    // An outcome of `error` is not `passed`, even when the control failed and the witness reached the case.
    let outcome = run(
        |values| set_field(values, RESULT, "outcome", json!("error")),
        &Changes::default(),
        CLAIM,
    );
    assert_eq!(
        outcome,
        Corroboration::Stays(vec![unsupported(vec![attempt(
            CHECK,
            Some(RESULT),
            Rejection::NotPassed
        )])])
    );
}
