//! The `succeeds` edges of carried-over claims: built from a carry-over, and checked against a new network.

mod support;

use hypertrial_contracts::{
    ClaimRef, Common, Digest, Network, Provenance, Record, Revision, Succeeds, SuccessMatch,
};
use hypertrial_decision::{
    CarryoverReport, RevisionFacts, SuccessDiscrepancy, SuccessField, carry_over, check_succeeds,
    succeeds_edges,
};
use serde_json::json;
use support::*;

const FULL: &str = "claim-full-rejects";
const BOUNDED: &str = "claim-size-bounded";

fn report_for(previous: &Network, current: &Network) -> CarryoverReport {
    let facts = RevisionFacts::new(
        revision(REV),
        revision(NEW_REV),
        all_resolve(),
        runs(&[("check-full-enqueue", passing())]),
    );
    carry_over(previous, current, &same_symbols(REV, NEW_REV), &facts).expect("carried")
}

/// The new revision's records, without any `succeeds` edge.
fn bare_next() -> Vec<serde_json::Value> {
    let mut values = without_results(&fixture_values());
    at_revision(&mut values, NEW_REV);
    values
}

/// The network of `values` with extra records added to it.
fn with_records(values: &[serde_json::Value], extra: Vec<Record>) -> Network {
    let mut records: Vec<Record> = network_of(values).records().cloned().collect();
    records.extend(extra);
    Network::new(records).expect("the network is valid")
}

fn succeeds(claim: &str, to_revision: &str, digest: Digest, kind: SuccessMatch) -> Record {
    Record::Succeeds(
        Succeeds::new(
            Common {
                id: id(&format!("succeeds-{claim}")),
                revision: revision(NEW_REV),
                provenance: Provenance::Engine,
            },
            ClaimRef::new(id(claim)),
            ClaimRef::new(id(claim)),
            Revision::new(to_revision).expect("a revision"),
            digest,
            kind,
        )
        .expect("the edge is valid"),
    )
}

fn digest_of(previous: &Network, claim: &str) -> Digest {
    previous
        .get(&id(claim))
        .expect("the claim")
        .digest()
        .expect("a digest")
}

#[test]
fn the_edges_validate_and_the_check_verifies_every_carried_claim() {
    let previous = fixture_network();
    let base = network_of(&bare_next());
    let report = report_for(&previous, &base);
    let edges = succeeds_edges(&previous, &report).expect("edges");
    assert_eq!(edges.len(), 2);
    let current = with_records(&bare_next(), edges);
    let check = check_succeeds(&current, &previous, &report).expect("checked");
    assert!(check.discrepancies.is_empty(), "{:?}", check.discrepancies);
    assert_eq!(check.verified, vec![id(FULL), id(BOUNDED)]);
    assert_eq!(check.verified.len(), report.carried_count());
}

#[test]
fn a_carried_claim_without_an_edge_is_a_discrepancy_and_is_not_verified() {
    let previous = fixture_network();
    let base = network_of(&bare_next());
    let report = report_for(&previous, &base);
    let check = check_succeeds(&base, &previous, &report).expect("checked");
    assert!(check.verified.is_empty());
    assert_eq!(
        check.discrepancies,
        vec![
            SuccessDiscrepancy::Missing { claim: id(FULL) },
            SuccessDiscrepancy::Missing { claim: id(BOUNDED) },
        ]
    );
}

#[test]
fn wrong_fields_and_a_same_subject_edge_from_a_claim_that_did_not_carry_are_discrepancies() {
    let previous = fixture_network();
    let base = network_of(&bare_next());
    let report = report_for(&previous, &base);
    let wrong_revision = succeeds(
        FULL,
        "1111111111111111111111111111111111111111",
        digest_of(&previous, FULL),
        SuccessMatch::SameSubject,
    );
    let wrong_digest = succeeds(
        BOUNDED,
        REV,
        Digest::of_bytes(b"not the previous record"),
        SuccessMatch::SameSubject,
    );
    let mut values = bare_next();
    let mut proposed = value_of(&values, BOUNDED);
    proposed["id"] = json!("claim-proposed");
    proposed["status"] = json!("proposed");
    values.push(proposed);
    let stray = succeeds(
        "claim-proposed",
        REV,
        digest_of(&previous, BOUNDED),
        SuccessMatch::SameSubject,
    );
    let current = with_records(&values, vec![wrong_revision, wrong_digest, stray]);
    let check = check_succeeds(&current, &previous, &report).expect("checked");
    assert!(check.verified.is_empty(), "{:?}", check.verified);
    assert_eq!(
        check.discrepancies,
        vec![
            SuccessDiscrepancy::Mismatch {
                claim: id(FULL),
                edge: id("succeeds-claim-full-rejects"),
                field: SuccessField::ToRevision,
            },
            SuccessDiscrepancy::Mismatch {
                claim: id(BOUNDED),
                edge: id("succeeds-claim-size-bounded"),
                field: SuccessField::ToDigest,
            },
            SuccessDiscrepancy::UnexpectedSameSubject {
                claim: id("claim-proposed"),
                edge: id("succeeds-claim-proposed"),
            },
        ]
    );
}

#[test]
fn a_proposed_match_edge_is_not_a_carry_over_discrepancy() {
    let previous = fixture_network();
    let base = network_of(&bare_next());
    let report = report_for(&previous, &base);
    let mut values = bare_next();
    let mut proposed = value_of(&values, BOUNDED);
    proposed["id"] = json!("claim-proposed");
    proposed["status"] = json!("proposed");
    values.push(proposed);
    let edges = succeeds_edges(&previous, &report).expect("edges");
    let mut records = edges;
    records.push(succeeds(
        "claim-proposed",
        REV,
        digest_of(&previous, BOUNDED),
        SuccessMatch::Proposed,
    ));
    let current = with_records(&values, records);
    let check = check_succeeds(&current, &previous, &report).expect("checked");
    assert!(check.discrepancies.is_empty(), "{:?}", check.discrepancies);
}
