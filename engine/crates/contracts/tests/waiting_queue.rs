//! End to end on the waiting-queue fixture: the network validates, its records round-trip through canonical bytes,
//! and the chain from claim to obligation to check to result is present.

mod common;

use common::fixture_records;
use hypertrial_contracts::{EdgeKind, Network, NodeKind, Record, RecordId};
use std::collections::BTreeSet;

fn id(text: &str) -> RecordId {
    RecordId::new(text).expect("valid id")
}

#[test]
fn the_fixture_text_is_a_valid_network_of_all_fifteen_records() {
    let network = Network::new(fixture_records()).expect("valid network");
    assert_eq!(network.record_count(), 15);
    let kinds: BTreeSet<&str> = network.records().map(Record::wire_type).collect();
    // Six node kinds and six edge kinds. The fixture has no `succeeds` edge: that is covered in network.rs.
    assert_eq!(
        kinds.len(),
        12,
        "every node kind and every edge kind but succeeds appears"
    );
    assert!(!kinds.contains("succeeds"));
}

#[test]
fn every_record_survives_a_canonical_round_trip_into_the_network() {
    let records = fixture_records();
    let reparsed: Vec<Record> = records
        .iter()
        .map(|record| {
            let bytes = record.canonical_bytes().expect("serializes");
            Record::from_json(std::str::from_utf8(&bytes).expect("UTF-8")).expect("parses")
        })
        .collect();
    assert_eq!(reparsed, records);
    assert!(Network::new(reparsed).is_ok());
}

#[test]
fn digests_are_distinct_for_distinct_records() {
    let digests: BTreeSet<String> = fixture_records()
        .iter()
        .map(|record| record.digest().expect("digest").to_string())
        .collect();
    assert_eq!(digests.len(), 15);
}

#[test]
fn the_claim_reaches_its_result_through_obligation_and_check() {
    let network = Network::new(fixture_records()).expect("valid network");
    let claim = id("claim-full-rejects");
    let Some(Record::Claim(claim_record)) = network.get(&claim) else {
        panic!("the claim is in the network");
    };
    assert_eq!(
        claim_record.subject().as_str(),
        "waiting_queue.WaitingQueue.enqueue"
    );
    assert_eq!(
        claim_record.sentence().as_str(),
        "waiting_queue.WaitingQueue.enqueue: when the queue is full, enqueue rejects the new item and leaves the size unchanged."
    );

    // claim -derives-> obligation <-discharges- check <-evidences- result
    let derived: Vec<RecordId> = edges_from(&network, &claim, EdgeKind::Derives);
    assert_eq!(derived, vec![id("obligation-size-unchanged")]);
    let obligation = network.get(&derived[0]).expect("obligation exists");
    assert_eq!(obligation.node_kind(), Some(NodeKind::Obligation));

    let discharging: Vec<RecordId> = network
        .records()
        .filter_map(|record| record.endpoints())
        .filter(|ends| ends.edge == EdgeKind::Discharges && ends.to == &derived[0])
        .map(|ends| ends.from.clone())
        .collect();
    assert_eq!(discharging, vec![id("check-full-enqueue")]);

    let results: Vec<RecordId> = network
        .records()
        .filter_map(|record| record.endpoints())
        .filter(|ends| ends.edge == EdgeKind::Evidences && ends.to == &discharging[0])
        .map(|ends| ends.from.clone())
        .collect();
    assert_eq!(results, vec![id("result-full-enqueue-r1")]);
}

fn edges_from(network: &Network, claim: &RecordId, kind: EdgeKind) -> Vec<RecordId> {
    network
        .records()
        .filter_map(|record| record.endpoints())
        .filter(|ends| ends.edge == kind && ends.from == claim)
        .map(|ends| ends.to.clone())
        .collect()
}

#[test]
fn the_result_lists_the_code_no_check_reaches_as_a_gap() {
    let network = Network::new(fixture_records()).expect("valid network");
    let Some(Record::Result(result)) = network.get(&id("result-full-enqueue-r1")) else {
        panic!("the result is in the network");
    };
    let gaps: Vec<&str> = result.coverage.gaps().iter().map(|s| s.as_str()).collect();
    assert_eq!(gaps, vec!["waiting_queue.WaitingQueue.dequeue"]);
}
