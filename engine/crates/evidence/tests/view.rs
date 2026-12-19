//! The evidence view: claims, obligations, checks and results, with the five dimensions on every result.

mod support;

use hypertrial_contracts::{Artifact, Correspondence, CoverageDegree, Method, RunOutcome};
use hypertrial_evidence::{EvidenceError, Freshness, claim_evidence, evidence};
use support::*;

fn full_view() -> hypertrial_evidence::Evidence {
    evidence(
        &fixture_network(),
        &fixture_network(),
        &same_symbols(REV, REV),
        &symbols(&[ENQUEUE, DEQUEUE]),
    )
    .expect("evidence")
}

#[test]
fn a_claim_lists_its_obligation_check_and_result_with_five_dimensions() {
    let view = full_view();
    let claim = view
        .claims
        .iter()
        .find(|claim| claim.claim == id("claim-full-rejects"))
        .expect("the claim is listed");
    assert_eq!(claim.obligations.len(), 1);
    let check = &claim.obligations[0].checks[0];
    assert_eq!(check.check, id("check-full-enqueue"));
    let result = &check.results[0];
    assert_eq!(result.result, id("result-full-enqueue-r1"));
    assert_eq!(result.outcome, RunOutcome::Passed);
    assert_eq!(result.artifact, Artifact::Source);
    assert_eq!(result.method, Method::Trace);
    assert_eq!(result.coverage.degree(), CoverageDegree::Sampled);
    assert_eq!(result.correspondence, Correspondence::Tested);
    assert!(result.counts_as_evidence);
    assert_eq!(result.freshness, Freshness::Current);
}

#[test]
fn a_claim_that_derives_no_obligation_is_listed_with_none() {
    let view = full_view();
    let bounded = view
        .claims
        .iter()
        .find(|claim| claim.claim == id("claim-size-bounded"))
        .expect("the claim is listed");
    assert!(bounded.obligations.is_empty());
}

#[test]
fn claims_are_sorted_by_identifier() {
    let view = full_view();
    let ids: Vec<_> = view
        .claims
        .iter()
        .map(|claim| claim.claim.clone())
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);
}

#[test]
fn record_order_does_not_change_the_view() {
    let mut reversed = fixture_values();
    reversed.reverse();
    let base = full_view();
    let other = evidence(
        &network_of(&reversed),
        &network_of(&reversed),
        &same_symbols(REV, REV),
        &symbols(&[ENQUEUE, DEQUEUE]),
    )
    .expect("evidence");
    assert_eq!(base, other);
}

#[test]
fn claim_evidence_refuses_an_unknown_record_and_a_non_claim() {
    let network = fixture_network();
    let changes = same_symbols(REV, REV);
    let unknown = claim_evidence(&network, &network, &changes, &id("claim-missing"));
    assert_eq!(
        unknown,
        Err(EvidenceError::UnknownRecord(id("claim-missing")))
    );
    let not_claim = claim_evidence(&network, &network, &changes, &id("check-full-enqueue"));
    assert_eq!(
        not_claim,
        Err(EvidenceError::NotAClaim(id("check-full-enqueue")))
    );
    let one =
        claim_evidence(&network, &network, &changes, &id("claim-full-rejects")).expect("a claim");
    assert_eq!(one.obligations.len(), 1);
}
