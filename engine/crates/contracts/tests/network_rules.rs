//! Cross-record rules of a network, checked through `Network::new`: endpoints must exist and have the kind the edge
//! table names, no record may be duplicated, no edge may leave and arrive at one record, no claim may depend on
//! itself through `depends_on`, and none of this may depend on the order the records arrive in.

mod support;

use hypertrial_contracts::{Network, NetworkError, NodeKind};
use proptest::prelude::*;
use serde_json::{Value, json};
use support::*;

/// A network built from JSON values, each valid as a record.
fn network(values: &[Value]) -> Result<Network, NetworkError> {
    let records = values
        .iter()
        .map(|value| parse(value).expect("the test record is valid"))
        .collect();
    Network::new(records)
}

/// A node of `kind` with identifier `id`, taken from the fixture's record of that kind. The claim template has the
/// subject of the obligation template, so a `derives` edge between them is valid.
fn node(kind: &str, id: &str) -> Value {
    let template = match kind {
        "claim" => "claim-full-rejects",
        "assumption" => "assumption-single-thread",
        "source" => "source-spec-capacity",
        "obligation" => "obligation-size-unchanged",
        "check" => "check-full-enqueue",
        "result" => "result-full-enqueue-r1",
        other => panic!("no node template for {other}"),
    };
    let mut value = fixture_values()
        .into_iter()
        .find(|value| value["id"] == template)
        .expect("the template is in the fixture");
    value["id"] = json!(id);
    value
}

/// An edge of `kind` from `from` to `to`. A `succeeds` edge gets the carry-over fields, with a previous revision
/// that differs from REV.
fn edge(kind: &str, id: &str, from: &str, to: &str) -> Value {
    let mut value = json!({
        "type": kind,
        "id": id,
        "revision": REV,
        "provenance": "engine",
        "from": from,
        "to": to,
    });
    if kind == "succeeds" {
        value["to_revision"] = json!("3c1a0b0c5d2e4f6a7b8c9d0e1f2a3b4c5d6e7f80");
        value["to_digest"] = json!("0".repeat(64));
        value["match"] = json!("same_subject");
    }
    value
}

/// The records that stand for an endpoint of kind `kind` (a node kind, or `edge`) with identifier `id`.
fn endpoint(kind: &str, id: &str) -> Vec<Value> {
    if kind == "edge" {
        vec![edge("depends_on", id, "p", "q")]
    } else {
        vec![node(kind, id)]
    }
}

/// The two claims the edge endpoints of kind `edge` depend on.
fn claims_pq() -> Vec<Value> {
    vec![node("claim", "p"), node("claim", "q")]
}

fn wire_of(kind: &str) -> Option<&str> {
    (kind != "edge").then_some(kind)
}

#[test]
fn only_the_pairs_the_edge_table_names_are_accepted_for_every_edge_kind() {
    let endpoint_kinds: Vec<&str> = NODE_KINDS.iter().copied().chain(["edge"]).collect();
    let mut checked = 0;
    for (edge_kind, want_from, want_to) in EDGE_TABLE {
        for from_kind in &endpoint_kinds {
            for to_kind in &endpoint_kinds {
                let mut records = claims_pq();
                records.extend(endpoint(from_kind, "x"));
                records.extend(endpoint(to_kind, "y"));
                records.push(edge(edge_kind, "e", "x", "y"));
                let result = network(&records);
                // A succeeds edge's `to` is a claim of an earlier revision, so it is never checked.
                let to_checked = edge_kind != "succeeds";
                let allowed = *from_kind == want_from && (!to_checked || *to_kind == want_to);
                if allowed {
                    assert!(
                        result.is_ok(),
                        "{edge_kind} from {from_kind} to {to_kind} must be accepted: {result:?}"
                    );
                } else {
                    let (endpoint_id, kind, actual) = if *from_kind != want_from {
                        ("x", want_from, *from_kind)
                    } else {
                        ("y", want_to, *to_kind)
                    };
                    match result {
                        Err(NetworkError::WrongEndpointKind {
                            edge,
                            endpoint,
                            expected,
                            found,
                        }) => {
                            assert_eq!(edge.as_str(), "e");
                            assert_eq!(
                                endpoint.as_str(),
                                endpoint_id,
                                "{edge_kind} {from_kind}->{to_kind}"
                            );
                            assert_eq!(expected.wire(), kind);
                            assert_eq!(
                                found.map(NodeKind::wire),
                                wire_of(actual),
                                "{edge_kind} {from_kind}->{to_kind}"
                            );
                        }
                        other => panic!(
                            "{edge_kind} from {from_kind} to {to_kind} must be a wrong endpoint kind, got {other:?}"
                        ),
                    }
                }
                checked += 1;
            }
        }
    }
    assert_eq!(
        checked,
        7 * 7 * 7,
        "every edge kind against every pair of endpoint kinds"
    );
}

#[test]
fn an_edge_to_a_missing_record_names_the_missing_endpoint() {
    for (edge_kind, want_from, want_to) in EDGE_TABLE {
        for missing_side in ["from", "to"] {
            if edge_kind == "succeeds" && missing_side == "to" {
                // The previous revision's claim is not in this network, so a missing `to` is expected.
                continue;
            }
            let mut records = claims_pq();
            records.extend(endpoint(want_from, "x"));
            records.extend(endpoint(want_to, "y"));
            let (from, to) = match missing_side {
                "from" => ("absent-1", "y"),
                _ => ("x", "absent-1"),
            };
            records.push(edge(edge_kind, "e", from, to));
            match network(&records) {
                Err(NetworkError::DanglingEndpoint { edge, endpoint }) => {
                    assert_eq!(edge.as_str(), "e");
                    assert_eq!(
                        endpoint.as_str(),
                        "absent-1",
                        "{edge_kind} missing {missing_side}"
                    );
                }
                other => panic!("{edge_kind} with a missing {missing_side} must dangle: {other:?}"),
            }
        }
    }
}

#[test]
fn both_endpoints_missing_reports_the_from_endpoint_first() {
    let records = vec![edge("depends_on", "e", "absent-a", "absent-b")];
    assert!(matches!(
        network(&records),
        Err(NetworkError::DanglingEndpoint { endpoint, .. }) if endpoint.as_str() == "absent-a"
    ));
}

proptest! {
    #[test]
    fn an_endpoint_id_that_no_record_has_is_dangling(absent in "absent-[a-z0-9]{1,12}") {
        let mut records = fixture_values();
        records.push(edge("depends_on", "dangling", "claim-size-bounded", &absent));
        assert!(matches!(
            network(&records),
            Err(NetworkError::DanglingEndpoint { endpoint, .. }) if endpoint.as_str() == absent
        ));
    }
}

#[test]
fn the_same_identifier_twice_is_refused_whatever_the_records_hold() {
    for value in fixture_values() {
        let id = value["id"].as_str().expect("an id").to_owned();
        let mut repeated = fixture_values();
        repeated.push(value.clone());
        assert!(
            matches!(network(&repeated), Err(NetworkError::DuplicateId { id: found }) if found.as_str() == id),
            "the same record twice: {id}"
        );
        let mut reissued = value.clone();
        reissued["revision"] = json!("0".repeat(40));
        let mut different = fixture_values();
        different.push(reissued);
        assert!(
            matches!(network(&different), Err(NetworkError::DuplicateId { id: found }) if found.as_str() == id),
            "a different record with id {id}"
        );
    }
}

#[test]
fn a_depends_on_edge_from_a_claim_to_itself_is_refused() {
    let records = vec![node("claim", "c"), edge("depends_on", "loop", "c", "c")];
    match network(&records) {
        Err(NetworkError::SelfEdge { edge, kind }) => {
            assert_eq!(edge.as_str(), "loop");
            assert_eq!(kind.wire(), "depends_on");
        }
        other => panic!("a depends_on self-loop must be refused: {other:?}"),
    }
}

#[test]
fn a_succeeds_edge_from_a_claim_to_its_own_id_is_the_carry_over_of_that_claim() {
    // A carried-over claim keeps its id: the new record is `c` at this revision, and the edge's `to` is `c` at the
    // previous revision, which is not in the network.
    let records = vec![node("claim", "c"), edge("succeeds", "carry", "c", "c")];
    assert!(network(&records).is_ok());
}

#[test]
fn a_claim_that_depends_on_itself_is_a_self_edge_not_a_cycle() {
    let records = vec![node("claim", "c"), edge("depends_on", "loop", "c", "c")];
    assert!(matches!(
        network(&records),
        Err(NetworkError::SelfEdge { .. })
    ));
}

proptest! {
    /// A ring of `n` claims, each depending on the next, is refused as a cycle, and the claim named is on the ring.
    #[test]
    fn a_dependency_ring_of_any_length_is_a_cycle(n in 2_usize..=12) {
        let mut records = Vec::new();
        for i in 0..n {
            records.push(node("claim", &format!("ring-{i}")));
        }
        for i in 0..n {
            records.push(edge(
                "depends_on",
                &format!("dep-{i}"),
                &format!("ring-{i}"),
                &format!("ring-{}", (i + 1) % n),
            ));
        }
        let ring: Vec<String> = (0..n).map(|i| format!("ring-{i}")).collect();
        match network(&records) {
            Err(NetworkError::DependencyCycle { claim }) => {
                prop_assert!(ring.iter().any(|id| id == claim.as_str()), "{claim} is not on the ring");
            }
            other => prop_assert!(false, "a ring of {n} must be a cycle: {other:?}"),
        }
    }

    /// A claim that depends on a ring is not itself on the cycle: the ring is still reported, and the tail is removable.
    #[test]
    fn a_claim_upstream_of_a_cycle_does_not_change_its_refusal(n in 2_usize..=6) {
        let mut records = Vec::new();
        for i in 0..n {
            records.push(node("claim", &format!("ring-{i}")));
        }
        for i in 0..n {
            records.push(edge("depends_on", &format!("dep-{i}"), &format!("ring-{i}"), &format!("ring-{}", (i + 1) % n)));
        }
        records.push(node("claim", "tail"));
        records.push(edge("depends_on", "dep-tail", "tail", "ring-0"));
        match network(&records) {
            Err(NetworkError::DependencyCycle { claim }) => {
                prop_assert!(claim.as_str().starts_with("ring-"), "{claim} is not on the ring");
            }
            other => prop_assert!(false, "the ring must still be a cycle: {other:?}"),
        }
    }

    /// A chain of dependencies of any length, and a chain of succeeds edges, are accepted.
    #[test]
    fn acyclic_chains_of_depends_on_and_succeeds_are_accepted(n in 2_usize..=30) {
        let mut records = Vec::new();
        for i in 0..n {
            records.push(node("claim", &format!("c-{i}")));
        }
        for i in 0..n - 1 {
            records.push(edge("depends_on", &format!("d-{i}"), &format!("c-{i}"), &format!("c-{}", i + 1)));
        }
        for i in 0..n {
            records.push(edge("succeeds", &format!("s-{i}"), &format!("c-{i}"), &format!("old-{i}")));
        }
        prop_assert!(network(&records).is_ok());
    }
}

#[test]
fn the_fixture_network_is_accepted_in_every_order() {
    for seed in 0..32_u64 {
        let records = shuffled(fixture_values(), seed, |value| {
            value["id"].as_str().expect("an id").to_owned()
        });
        assert!(network(&records).is_ok(), "seed {seed}");
    }
}

proptest! {
    /// Shuffling the records of a network with at most one fault never changes the verdict, or the error.
    #[test]
    fn validation_does_not_depend_on_the_order_of_the_records(seed in any::<u64>(), fault in 0_u8..6) {
        let mut records = fixture_values();
        match fault {
            0 => {}
            1 => records.push(edge("depends_on", "dangling", "claim-size-bounded", "nowhere")),
            2 => records.push(fixture_record("claim-size-bounded")),
            3 => records.push(edge("depends_on", "self", "claim-size-bounded", "claim-size-bounded")),
            4 => records.push(edge("depends_on", "cycle", "claim-size-bounded", "claim-full-rejects")),
            _ => records.push(edge("cites", "wrong-kind", "claim-size-bounded", "check-full-enqueue")),
        }
        let key = |value: &Value| value["id"].as_str().expect("an id").to_owned();
        let in_order = network(&records);
        let reordered = network(&shuffled(records.clone(), seed, key));
        prop_assert_eq!(&in_order, &reordered);
        if fault == 0 {
            prop_assert!(in_order.is_ok());
        } else {
            prop_assert!(in_order.is_err(), "fault {fault} must be refused");
        }
    }
}

fn fixture_record(id: &str) -> Value {
    fixture_values()
        .into_iter()
        .find(|value| value["id"] == id)
        .expect("the fixture has the record")
}

#[test]
fn records_of_two_revisions_are_refused_as_one_network() {
    // Every record in a network is at one revision. A record at another revision is refused by name.
    let mut values = fixture_values();
    let claim = values
        .iter_mut()
        .find(|value| value["id"] == "claim-size-bounded")
        .expect("the fixture has the claim");
    claim["revision"] = json!("0".repeat(40));
    assert!(matches!(
        network(&values),
        Err(NetworkError::MixedRevisions { record, .. }) if record.as_str() == "claim-size-bounded"
    ));
}

#[test]
fn a_result_whose_method_differs_from_its_check_is_refused() {
    // The fixture's result and check are both `trace`. A result that claims another method than its check is refused.
    let mut values = fixture_values();
    let result = values
        .iter_mut()
        .find(|value| value["id"] == "result-full-enqueue-r1")
        .expect("the fixture has the result");
    result["method"] = json!("test");
    assert!(matches!(
        network(&values),
        Err(NetworkError::MethodMismatch { result, check, .. })
            if result.as_str() == "result-full-enqueue-r1" && check.as_str() == "check-full-enqueue"
    ));
}

#[test]
fn a_derives_edge_between_claim_and_obligation_of_different_subjects_is_refused() {
    // `claim-size-bounded` is about the queue as a whole; `obligation-size-unchanged` is about `enqueue`.
    let mut claim = fixture_values()
        .into_iter()
        .find(|value| value["id"] == "claim-size-bounded")
        .expect("the fixture has the claim");
    claim["id"] = json!("c");
    let values = vec![
        claim,
        node("obligation", "o"),
        edge("derives", "d", "c", "o"),
    ];
    assert!(matches!(
        network(&values),
        Err(NetworkError::SubjectMismatch { claim, obligation, .. })
            if claim.as_str() == "c" && obligation.as_str() == "o"
    ));
}

#[test]
fn a_longer_cycle_is_named_without_saying_a_claim_depends_on_itself() {
    let mut records = Vec::new();
    for id in ["a", "b", "c"] {
        records.push(node("claim", id));
    }
    records.push(edge("depends_on", "ab", "a", "b"));
    records.push(edge("depends_on", "bc", "b", "c"));
    records.push(edge("depends_on", "ca", "c", "a"));
    let error = network(&records).expect_err("a three-claim ring is a cycle");
    let message = error.to_string();
    assert!(message.contains("lies on a cycle"), "{message}");
    assert!(!message.contains("itself"), "{message}");
}
