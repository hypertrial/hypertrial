//! Cross-record validation: identifiers, endpoint existence and kinds, self-edges, and dependency cycles.

mod common;

use common::{fixture_records, fixture_values, value_of};
use hypertrial_contracts::{
    Basis, Claim, ClaimRef, ClaimStatus, Common, DependsOn, EdgeKind, Network, NetworkError,
    NodeKind, Provenance, Record, RecordId, Revision, Statement, Symbol, Text,
};
use serde_json::{Value, json};

fn record(value: Value) -> Record {
    Record::from_value(&value).expect("the test record is valid")
}

fn network_of(values: &[Value]) -> Result<Network, NetworkError> {
    Network::new(values.iter().map(|value| record(value.clone())).collect())
}

/// A claim record at `revision` with the given identifier and subject, built from the fixture claim.
fn claim_value(id: &str, revision: &str, subject: &str) -> Value {
    let mut value = value_of("claim-size-bounded");
    value["id"] = json!(id);
    value["revision"] = json!(revision);
    value["subject"] = json!(subject);
    value["statement"]["subject"] = json!(subject);
    let sentence =
        format!("{subject}: when an enqueue is accepted, the size never exceeds the capacity.");
    value["sentence"] = json!(sentence);
    value
}

/// A `depends_on` record from `from` to `to`.
fn depends_on(id: &str, from: &str, to: &str) -> Value {
    json!({
        "type": "depends_on",
        "id": id,
        "revision": "246b8b2f94f7004707a42582b1560eba41178ea7",
        "provenance": "engine",
        "from": from,
        "to": to
    })
}

#[test]
fn the_fixture_is_a_valid_network() {
    let network = Network::new(fixture_records()).expect("the fixture network is valid");
    assert_eq!(network.record_count(), 15);
    assert!(
        network
            .get(&RecordId::new("claim-full-rejects").expect("id"))
            .is_some()
    );
    assert!(
        network
            .get(&RecordId::new("missing").expect("id"))
            .is_none()
    );
}

#[test]
fn ids_must_be_unique() {
    let mut values = fixture_values();
    values.push(value_of("source-spec-capacity"));
    assert!(matches!(
        network_of(&values),
        Err(NetworkError::DuplicateId { .. })
    ));
}

#[test]
fn an_edge_endpoint_must_exist() {
    let mut values = fixture_values();
    values.retain(|value| value["id"] != "assumption-single-thread");
    match network_of(&values) {
        Err(NetworkError::DanglingEndpoint { edge, endpoint }) => {
            assert_eq!(edge.as_str(), "edge-full-rests-single-thread");
            assert_eq!(endpoint.as_str(), "assumption-single-thread");
        }
        other => panic!("expected a dangling endpoint, got {other:?}"),
    }
}

#[test]
fn an_endpoint_must_have_the_kind_the_edge_table_requires() {
    // `depends_on` must join two claims. Point it at an assumption.
    let mut values = fixture_values();
    values.push(depends_on(
        "edge-bad",
        "claim-full-rejects",
        "assumption-single-thread",
    ));
    match network_of(&values) {
        Err(NetworkError::WrongEndpointKind {
            edge,
            endpoint,
            expected,
            found,
        }) => {
            assert_eq!(edge.as_str(), "edge-bad");
            assert_eq!(endpoint.as_str(), "assumption-single-thread");
            assert_eq!(expected, NodeKind::Claim);
            assert_eq!(found, Some(NodeKind::Assumption));
        }
        other => panic!("expected a wrong endpoint kind, got {other:?}"),
    }
}

#[test]
fn an_edge_cannot_be_an_endpoint() {
    let mut values = fixture_values();
    values.push(depends_on(
        "edge-to-edge",
        "claim-full-rejects",
        "edge-full-cites-spec",
    ));
    assert!(matches!(
        network_of(&values),
        Err(NetworkError::WrongEndpointKind { found: None, .. })
    ));
}

#[test]
fn a_claim_cannot_depend_on_itself() {
    let mut values = fixture_values();
    values.push(depends_on(
        "edge-self",
        "claim-size-bounded",
        "claim-size-bounded",
    ));
    assert!(matches!(
        network_of(&values),
        Err(NetworkError::SelfEdge {
            kind: EdgeKind::DependsOn,
            ..
        })
    ));
}

#[test]
fn no_claim_depends_on_itself_through_other_claims() {
    // Two claims that depend on each other, and a third that depends on one of them, is still a cycle.
    let a = claim_value(
        "claim-a",
        "246b8b2f94f7004707a42582b1560eba41178ea7",
        "waiting_queue.WaitingQueue",
    );
    let b = claim_value(
        "claim-b",
        "246b8b2f94f7004707a42582b1560eba41178ea7",
        "waiting_queue.WaitingQueue.enqueue",
    );
    let mut values = fixture_values();
    values.push(a);
    values.push(b);
    values.push(depends_on("edge-ab", "claim-a", "claim-b"));
    values.push(depends_on("edge-ba", "claim-b", "claim-a"));
    assert!(matches!(
        network_of(&values),
        Err(NetworkError::DependencyCycle { .. })
    ));
}

#[test]
fn a_longer_cycle_is_refused() {
    let rev = "246b8b2f94f7004707a42582b1560eba41178ea7";
    let mut values = fixture_values();
    for id in ["claim-a", "claim-b", "claim-c"] {
        values.push(claim_value(id, rev, "waiting_queue.WaitingQueue"));
    }
    values.push(depends_on("edge-ab", "claim-a", "claim-b"));
    values.push(depends_on("edge-bc", "claim-b", "claim-c"));
    values.push(depends_on("edge-ca", "claim-c", "claim-a"));
    assert!(matches!(
        network_of(&values),
        Err(NetworkError::DependencyCycle { .. })
    ));
}

#[test]
fn an_acyclic_chain_of_dependencies_is_accepted() {
    let rev = "246b8b2f94f7004707a42582b1560eba41178ea7";
    let mut values = fixture_values();
    for id in ["claim-a", "claim-b", "claim-c"] {
        values.push(claim_value(id, rev, "waiting_queue.WaitingQueue"));
    }
    values.push(depends_on("edge-ab", "claim-a", "claim-b"));
    values.push(depends_on("edge-bc", "claim-b", "claim-c"));
    values.push(depends_on("edge-ac", "claim-a", "claim-c"));
    assert!(network_of(&values).is_ok());
}

#[test]
fn succeeds_links_a_claim_to_the_same_claim_at_a_previous_revision() {
    let new = "3c1a0b0c5d2e4f6a7b8c9d0e1f2a3b4c5d6e7f80";
    let mut values = fixture_values();
    values.push(claim_value(
        "claim-size-bounded-r2",
        new,
        "waiting_queue.WaitingQueue",
    ));
    values.push(json!({
        "type": "succeeds",
        "id": "edge-succeeds",
        "revision": new,
        "provenance": "engine",
        "from": "claim-size-bounded-r2",
        "to": "claim-size-bounded"
    }));
    assert!(network_of(&values).is_ok());
}

#[test]
fn succeeds_cannot_join_a_claim_to_itself() {
    let mut values = fixture_values();
    values.push(json!({
        "type": "succeeds",
        "id": "edge-self-succeeds",
        "revision": "246b8b2f94f7004707a42582b1560eba41178ea7",
        "provenance": "engine",
        "from": "claim-size-bounded",
        "to": "claim-size-bounded"
    }));
    assert!(matches!(
        network_of(&values),
        Err(NetworkError::SelfEdge {
            kind: EdgeKind::Succeeds,
            ..
        })
    ));
}

#[test]
fn a_typed_reference_is_built_from_the_record_it_names() {
    let claim = match record(value_of("claim-full-rejects")) {
        Record::Claim(claim) => claim,
        other => panic!("expected a claim, got {other:?}"),
    };
    let target = match record(value_of("claim-size-bounded")) {
        Record::Claim(claim) => claim,
        other => panic!("expected a claim, got {other:?}"),
    };
    let edge = DependsOn {
        common: Common {
            id: RecordId::new("edge-built").expect("id"),
            revision: Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision"),
            provenance: Provenance::Engine,
        },
        from: ClaimRef::from(&claim),
        to: ClaimRef::from(&target),
    };
    let mut values = fixture_values();
    values.push(serde_json::to_value(Record::DependsOn(edge)).expect("serializes"));
    assert!(network_of(&values).is_ok());
}

#[test]
fn a_claim_cannot_be_built_with_a_subject_that_differs_from_its_statement() {
    let common = Common {
        id: RecordId::new("claim-mismatch").expect("id"),
        revision: Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision"),
        provenance: Provenance::Engine,
    };
    let statement = Statement {
        subject: Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol"),
        condition: Text::new("the queue is full").expect("text"),
        guarantee: Text::new("enqueue rejects the item").expect("text"),
    };
    let result = Claim::new(
        common,
        Symbol::new("waiting_queue.WaitingQueue.dequeue").expect("symbol"),
        Basis::Stated,
        ClaimStatus::Observed,
        statement,
    );
    assert!(result.is_err());
}

#[test]
fn network_iteration_is_in_identifier_order() {
    let network = Network::new(fixture_records()).expect("valid");
    let ids: Vec<&str> = network.records().map(|r| r.id().as_str()).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
}
