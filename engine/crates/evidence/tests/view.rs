//! The evidence view on the waiting-queue fixture: the claim chain, the five dimensions on every result, and the errors.

mod support;

use hypertrial_contracts::{Artifact, Correspondence, CoverageDegree, Method, RunOutcome};
use hypertrial_evidence::{Changes, EvidenceError, Freshness, claim_evidence, evidence};
use support::{ENQUEUE, fixture_network, id, symbols};

#[test]
fn a_claim_reaches_its_results_through_obligation_and_check() {
    let network = fixture_network();
    let view = claim_evidence(&network, &Changes::default(), &id("claim-full-rejects"))
        .expect("the claim is in the network");
    assert_eq!(view.obligations.len(), 1);
    let obligation = &view.obligations[0];
    assert_eq!(obligation.obligation, id("obligation-size-unchanged"));
    assert_eq!(obligation.checks.len(), 1);
    let check = &obligation.checks[0];
    assert_eq!(check.check, id("check-full-enqueue"));
    assert_eq!(check.results.len(), 1);
    assert_eq!(check.results[0].result, id("result-full-enqueue-r1"));
}

#[test]
fn every_result_view_carries_the_five_dimensions_and_the_run_facts() {
    let network = fixture_network();
    let evidence = evidence(&network, &Changes::default(), &symbols(&[ENQUEUE]));
    assert_eq!(evidence.results.len(), 1);
    let result = &evidence.results[0];
    assert_eq!(result.result, id("result-full-enqueue-r1"));
    assert_eq!(result.checks, vec![id("check-full-enqueue")]);
    // Artifact, method, coverage, correspondence and freshness: the five dimensions.
    assert_eq!(result.artifact, Artifact::Source);
    assert_eq!(result.method, Method::Trace);
    assert_eq!(result.coverage.degree(), CoverageDegree::Sampled);
    assert_eq!(result.correspondence, Correspondence::Tested);
    assert_eq!(result.freshness, Freshness::Current);
    // The run's own facts, reported separately from whether it counts.
    assert_eq!(result.outcome, RunOutcome::Passed);
    assert_eq!(result.control_outcome, RunOutcome::Failed);
    assert!(result.witness_reached);
    assert!(result.counts_as_evidence);
}

#[test]
fn the_claim_evidence_view_matches_the_network_view() {
    let network = fixture_network();
    let changes = Changes::default();
    let whole = evidence(&network, &changes, &symbols(&[]));
    let single = claim_evidence(&network, &changes, &id("claim-full-rejects"))
        .expect("the claim is in the network");
    let from_whole = whole
        .claims
        .iter()
        .find(|claim| claim.claim == id("claim-full-rejects"))
        .expect("the whole view has the claim");
    assert_eq!(&single, from_whole);
}

#[test]
fn claim_evidence_names_what_it_was_given_when_it_cannot_read_it() {
    let network = fixture_network();
    let changes = Changes::default();
    assert_eq!(
        claim_evidence(&network, &changes, &id("no-such-record")),
        Err(EvidenceError::UnknownRecord(id("no-such-record")))
    );
    assert_eq!(
        claim_evidence(&network, &changes, &id("result-full-enqueue-r1")),
        Err(EvidenceError::NotAClaim(id("result-full-enqueue-r1")))
    );
}

#[test]
fn every_list_is_sorted_by_identifier() {
    let network = fixture_network();
    let view = evidence(
        &network,
        &Changes::default(),
        &symbols(&[ENQUEUE, "waiting_queue.WaitingQueue.dequeue"]),
    );
    let claims: Vec<_> = view
        .claims
        .iter()
        .map(|claim| claim.claim.clone())
        .collect();
    let mut sorted = claims.clone();
    sorted.sort();
    assert_eq!(claims, sorted);
    let results: Vec<_> = view
        .results
        .iter()
        .map(|result| result.result.clone())
        .collect();
    let mut sorted = results.clone();
    sorted.sort();
    assert_eq!(results, sorted);
    let mut gaps = view.gaps.clone();
    gaps.sort();
    assert_eq!(view.gaps, gaps);
}

#[test]
fn obligations_are_sorted_by_identifier_whatever_order_their_edges_have() {
    // A second obligation, derived by the same claim through an edge whose identifier sorts after the first edge's. Its
    // identifier sorts before the fixture obligation's, so edge order and identifier order disagree.
    let mut values = support::fixture_values();
    let mut obligation = support::value_of(&values, "obligation-size-unchanged");
    obligation["id"] = serde_json::json!("obligation-a");
    values.push(obligation);
    values.push(serde_json::json!({
        "type": "derives",
        "id": "edge-z-derives-a",
        "revision": support::REV,
        "provenance": "engine",
        "from": "claim-full-rejects",
        "to": "obligation-a"
    }));
    let network = support::network_of(&values);
    let view = claim_evidence(&network, &Changes::default(), &id("claim-full-rejects"))
        .expect("the claim is in the network");
    let obligations: Vec<_> = view
        .obligations
        .iter()
        .map(|o| o.obligation.clone())
        .collect();
    assert_eq!(
        obligations,
        vec![id("obligation-a"), id("obligation-size-unchanged")]
    );
}
