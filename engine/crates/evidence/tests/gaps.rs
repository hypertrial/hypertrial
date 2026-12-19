//! The gap listing: unreached code, counting by control and witness, and structural holes. A listing, not a finding.

mod support;

use hypertrial_evidence::{Gap, evidence};
use support::*;

const RESULT: &str = "result-full-enqueue-r1";

fn gaps_of(
    recorded: &[serde_json::Value],
    current: &[serde_json::Value],
    inventory: &[&str],
) -> Vec<Gap> {
    evidence(
        &network_of(recorded),
        &network_of(current),
        &same_symbols(REV, REV),
        &symbols(inventory),
    )
    .expect("evidence")
    .gaps
}

#[test]
fn code_that_no_result_reaches_is_listed() {
    let gaps = gaps_of(
        &fixture_values(),
        &without_results(&fixture_values()),
        &[ENQUEUE, DEQUEUE],
    );
    assert!(
        gaps.contains(&Gap::UnreachedSymbol(symbol(DEQUEUE))),
        "{gaps:?}"
    );
    assert!(
        !gaps.contains(&Gap::UnreachedSymbol(symbol(ENQUEUE))),
        "{gaps:?}"
    );
}

#[test]
fn a_run_that_does_not_count_does_not_reach_its_symbols() {
    let mut recorded = fixture_values();
    edit(&mut recorded, RESULT, |result| {
        result["control_outcome"] = serde_json::json!("passed")
    });
    let gaps = gaps_of(&recorded, &without_results(&recorded), &[ENQUEUE]);
    assert!(
        gaps.contains(&Gap::UnreachedSymbol(symbol(ENQUEUE))),
        "{gaps:?}"
    );
}

#[test]
fn a_stale_run_does_not_reach_its_symbols() {
    let mut current = without_results(&fixture_values());
    edit(&mut current, "check-full-enqueue", |check| {
        check["method"] = serde_json::json!("test")
    });
    let gaps = gaps_of(&fixture_values(), &current, &[ENQUEUE]);
    assert!(
        gaps.contains(&Gap::UnreachedSymbol(symbol(ENQUEUE))),
        "{gaps:?}"
    );
}

#[test]
fn an_obligation_without_a_check_and_a_check_without_a_result_are_listed() {
    let mut recorded = fixture_values();
    remove(&mut recorded, "edge-check-discharges-size");
    remove(&mut recorded, "edge-result-evidences-check");
    let gaps = gaps_of(&recorded, &without_results(&recorded), &[]);
    assert!(
        gaps.contains(&Gap::ObligationWithoutCheck(id(
            "obligation-size-unchanged"
        ))),
        "{gaps:?}"
    );
    assert!(
        gaps.contains(&Gap::CheckWithoutResult(id("check-full-enqueue"))),
        "{gaps:?}"
    );
}

#[test]
fn a_claim_that_derives_no_obligation_is_listed_as_a_structural_gap() {
    let mut recorded = fixture_values();
    remove(&mut recorded, "edge-full-derives-size");
    let gaps = gaps_of(&recorded, &without_results(&recorded), &[]);
    assert!(
        gaps.contains(&Gap::ClaimWithoutObligation(id("claim-full-rejects"))),
        "{gaps:?}"
    );
    assert!(
        gaps.contains(&Gap::ClaimWithoutObligation(id("claim-size-bounded"))),
        "{gaps:?}"
    );
}

#[test]
fn gaps_are_sorted() {
    let gaps = gaps_of(
        &fixture_values(),
        &without_results(&fixture_values()),
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
    );
    let mut sorted = gaps.clone();
    sorted.sort();
    assert_eq!(gaps, sorted);
}
