//! The status rule (V2-003). No provenance is read: a model's own check counts, so the prototype's normal case corroborates.

mod support;

use hypertrial_contracts::{ClaimStatus, Network, Record};
use hypertrial_decision::{
    Attempt, Corroboration, Hold, ObligationBlock, Rejection, RevisionFacts, corroborate_all,
};
use hypertrial_evidence::{Freshness, evidence};
use serde_json::json;
use std::collections::BTreeSet;
use support::*;

const FULL: &str = "claim-full-rejects";
const CHECK: &str = "check-full-enqueue";
const RESULT: &str = "result-full-enqueue-r1";

fn outcome_of(
    recorded: &[serde_json::Value],
    current: &[serde_json::Value],
    claim: &str,
) -> Corroboration {
    let recorded = network_of(recorded);
    // The run of the check is the recorded result itself, so the run and the network agree. A check with no recorded
    // result gets a passing run, which keeps the claim from being an orphan.
    let run = match recorded.get(&id(RESULT)) {
        Some(Record::Result(result)) => result.clone(),
        _ => run_at("passed", "failed", true, REV),
    };
    let facts = RevisionFacts::new(
        revision(REV),
        revision(REV),
        all_resolve(),
        runs(&[(CHECK, run)]),
    );
    corroborate_all(
        &recorded,
        &recorded,
        &network_of(current),
        &same_symbols(REV, REV),
        &facts,
    )
    .expect("corroborated")
    .into_iter()
    .find(|(name, _)| name == &id(claim))
    .expect("the claim is judged")
    .1
}

fn block_of(outcome: &Corroboration) -> Vec<Attempt> {
    let Corroboration::Stays(holds) = outcome else {
        panic!("the claim stays observed: {outcome:?}");
    };
    let Some(Hold::Obligation {
        block: ObligationBlock::Unsupported(attempts),
        ..
    }) = holds.first()
    else {
        panic!("one unsupported obligation: {holds:?}");
    };
    attempts.clone()
}

#[test]
fn an_observed_claim_with_a_counting_passing_chain_moves_to_corroborated() {
    let values = fixture_values();
    let Corroboration::Moved(claim) = outcome_of(&values, &values, FULL) else {
        panic!("the claim moves");
    };
    assert_eq!(claim.status(), ClaimStatus::Corroborated);
    let Some(Record::Claim(original)) = fixture_network().get(&id(FULL)).cloned() else {
        panic!("the fixture claim");
    };
    assert_eq!(claim.common.provenance, original.common.provenance);
    assert_eq!(claim.common.id, id(FULL));
}

#[test]
fn a_model_checking_its_own_claim_still_corroborates() {
    let mut values = fixture_values();
    let claim_provenance = value_of(&values, FULL)["provenance"].clone();
    edit(&mut values, "check-full-enqueue", |check| {
        check["provenance"] = claim_provenance.clone()
    });
    edit(&mut values, RESULT, |result| {
        result["provenance"] = claim_provenance.clone()
    });
    assert!(matches!(
        outcome_of(&values, &values, FULL),
        Corroboration::Moved(_)
    ));
}

#[test]
fn a_run_whose_control_did_not_fail_does_not_count() {
    let mut values = fixture_values();
    edit(&mut values, RESULT, |result| {
        result["control_outcome"] = json!("passed")
    });
    let attempts = block_of(&outcome_of(&values, &values, FULL));
    assert_eq!(attempts[0].rejection, Rejection::ControlNotFailed);
    assert_eq!(attempts[0].result, Some(id(RESULT)));
}

#[test]
fn a_run_whose_witness_did_not_reach_does_not_count() {
    let mut values = fixture_values();
    edit(&mut values, RESULT, |result| {
        result["witness_reached"] = json!(false)
    });
    let attempts = block_of(&outcome_of(&values, &values, FULL));
    assert_eq!(attempts[0].rejection, Rejection::WitnessNotReached);
}

#[test]
fn a_failed_run_does_not_count_as_passing() {
    let mut values = fixture_values();
    edit(&mut values, RESULT, |result| {
        result["outcome"] = json!("failed")
    });
    let attempts = block_of(&outcome_of(&values, &values, FULL));
    assert_eq!(attempts[0].rejection, Rejection::NotPassed);
}

#[test]
fn a_check_with_no_result_is_listed_with_no_result() {
    let mut values = fixture_values();
    remove(&mut values, RESULT);
    remove(&mut values, "edge-result-evidences-check");
    let attempts = block_of(&outcome_of(&values, &values, FULL));
    assert_eq!(attempts[0].rejection, Rejection::NoResult);
    assert_eq!(attempts[0].result, None);
}

#[test]
fn a_stale_result_does_not_count() {
    let recorded = fixture_values();
    let mut current = without_results(&recorded);
    edit(&mut current, "check-full-enqueue", |check| {
        check["method"] = json!("test")
    });
    let attempts = block_of(&outcome_of(&recorded, &current, FULL));
    assert_eq!(attempts[0].rejection, Rejection::Stale);
}

#[test]
fn an_unchecked_obligation_holds_the_claim_back() {
    let mut values = fixture_values();
    remove(&mut values, "edge-check-discharges-size");
    let outcome = outcome_of(&values, &values, FULL);
    let Corroboration::Stays(holds) = outcome else {
        panic!("the claim stays");
    };
    assert!(matches!(
        holds.first(),
        Some(Hold::Obligation {
            block: ObligationBlock::Unchecked,
            ..
        })
    ));
}

#[test]
fn a_proposed_claim_never_corroborates_and_a_claim_without_obligations_has_nothing_to_corroborate()
{
    let mut values = fixture_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("proposed")
    });
    assert_eq!(
        outcome_of(&values, &values, FULL),
        Corroboration::Stays(vec![Hold::NotObserved(ClaimStatus::Proposed)])
    );
    let values = fixture_values();
    assert_eq!(
        outcome_of(&values, &values, "claim-size-bounded"),
        Corroboration::Stays(vec![Hold::NoObligations])
    );
}

#[test]
fn corroborating_a_claim_keeps_its_results_current() {
    let values = fixture_values();
    let Corroboration::Moved(moved) = outcome_of(&values, &values, FULL) else {
        panic!("the claim moves");
    };
    let recorded = fixture_network();
    let records: Vec<Record> = recorded
        .records()
        .map(|record| {
            if record.id() == &id(FULL) {
                Record::Claim((*moved).clone())
            } else {
                record.clone()
            }
        })
        .collect();
    let corroborated = Network::new(records).expect("the corroborated network is valid");
    let view = evidence(
        &recorded,
        &corroborated,
        &same_symbols(REV, REV),
        &BTreeSet::new(),
    )
    .expect("evidence");
    assert!(!view.results.is_empty());
    assert!(
        view.results
            .iter()
            .all(|result| result.freshness == Freshness::Current),
        "{:?}",
        view.results
    );
}
