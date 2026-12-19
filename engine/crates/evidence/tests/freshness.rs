//! Freshness of the fixture's one result under each kind of change, and propagation along `depends_on`.

mod support;

use hypertrial_contracts::{Network, NetworkError, Record};
use hypertrial_evidence::{Changes, Freshness, StaleReason, claim_evidence};
use serde_json::json;
use std::collections::BTreeSet;
use support::{
    ENQUEUE, NEW_REV, add_dependent_chain, fixture_network, fixture_values, id, network_of,
    set_field, symbol, symbols,
};

fn records(ids: &[&str]) -> BTreeSet<hypertrial_contracts::RecordId> {
    ids.iter().map(|text| id(text)).collect()
}

fn result_freshness(changes: &Changes) -> Freshness {
    let network = fixture_network();
    let view = claim_evidence(&network, changes, &id("claim-full-rejects")).expect("the claim");
    view.obligations[0].checks[0].results[0].freshness.clone()
}

#[test]
fn freshness_follows_what_the_claim_depends_on_and_nothing_else() {
    // (name, changed record ids, changed symbols, expected freshness)
    let table: Vec<(&str, Vec<&str>, Vec<&str>, Freshness)> = vec![
        ("nothing changed", vec![], vec![], Freshness::Current),
        (
            "the claim's own record",
            vec!["claim-full-rejects"],
            vec![],
            Freshness::Stale(vec![StaleReason::ChangedRecord(id("claim-full-rejects"))]),
        ),
        (
            "the rests_on assumption",
            vec!["assumption-single-thread"],
            vec![],
            Freshness::Stale(vec![StaleReason::ChangedRecord(id(
                "assumption-single-thread",
            ))]),
        ),
        (
            "the cites source",
            vec!["source-spec-capacity"],
            vec![],
            Freshness::Stale(vec![StaleReason::ChangedRecord(id("source-spec-capacity"))]),
        ),
        (
            "the rests_on edge itself",
            vec!["edge-full-rests-single-thread"],
            vec![],
            Freshness::Stale(vec![StaleReason::ChangedRecord(id(
                "edge-full-rests-single-thread",
            ))]),
        ),
        (
            "the depends_on edge itself",
            vec!["edge-full-depends-bounded"],
            vec![],
            Freshness::Stale(vec![StaleReason::ChangedRecord(id(
                "edge-full-depends-bounded",
            ))]),
        ),
        (
            "a depends_on claim's record, through propagation",
            vec!["claim-size-bounded"],
            vec![],
            Freshness::Stale(vec![StaleReason::DependsOnStale(id("claim-size-bounded"))]),
        ),
        (
            "a source cited by a claim this claim depends on, through propagation",
            vec!["source-queue-enqueue"],
            vec![],
            Freshness::Stale(vec![StaleReason::DependsOnStale(id("claim-size-bounded"))]),
        ),
        (
            "an unrelated record",
            vec!["check-full-enqueue"],
            vec![],
            Freshness::Current,
        ),
        (
            "the subject symbol",
            vec![],
            vec![ENQUEUE],
            Freshness::Stale(vec![StaleReason::ChangedSymbol(symbol(ENQUEUE))]),
        ),
        (
            "a symbol the result did not reach",
            vec![],
            vec!["waiting_queue.WaitingQueue.dequeue"],
            Freshness::Current,
        ),
        (
            "two reasons, sorted",
            vec!["claim-full-rejects", "assumption-single-thread"],
            vec![],
            Freshness::Stale(vec![
                StaleReason::ChangedRecord(id("assumption-single-thread")),
                StaleReason::ChangedRecord(id("claim-full-rejects")),
            ]),
        ),
    ];
    for (name, record_ids, symbol_names, expected) in table {
        let changes = Changes {
            records: records(&record_ids),
            symbols: symbols(&symbol_names),
        };
        assert_eq!(result_freshness(&changes), expected, "{name}");
    }
}

#[test]
fn a_changed_symbol_the_result_reached_makes_it_stale() {
    // The result reached the enqueue symbol. Changing only that symbol's code makes the result stale through the
    // subject and through the reached symbol; the reason is listed once.
    let changes = Changes {
        records: BTreeSet::new(),
        symbols: symbols(&[ENQUEUE]),
    };
    assert_eq!(
        result_freshness(&changes),
        Freshness::Stale(vec![StaleReason::ChangedSymbol(symbol(ENQUEUE))])
    );
}

#[test]
fn staleness_propagates_along_depends_on_through_a_chain_of_claims() {
    // claim-full-rejects-b depends on claim-full-rejects, which depends on claim-size-bounded. A change to the last
    // makes the first's result stale, one step at a time.
    let mut values = fixture_values();
    add_dependent_chain(&mut values, "b");
    let network = network_of(&values);
    let changes = Changes {
        records: records(&["claim-size-bounded"]),
        symbols: BTreeSet::new(),
    };
    let view = claim_evidence(&network, &changes, &id("claim-full-rejects-b")).expect("the copy");
    let result = &view.obligations[0].checks[0].results[0];
    assert_eq!(
        result.freshness,
        Freshness::Stale(vec![StaleReason::DependsOnStale(id("claim-full-rejects"))]),
        "the copy's result is stale because its direct dependency is"
    );
}

#[test]
fn records_of_two_revisions_cannot_share_a_network() {
    // The revision clause of freshness is a guard. A network refuses records of two revisions, so every result inside
    // one network is at the network's revision.
    let mut values = fixture_values();
    set_field(
        &mut values,
        "result-full-enqueue-r1",
        "revision",
        json!(NEW_REV),
    );
    let records = values
        .iter()
        .map(|value| Record::from_value(value).expect("each record is valid on its own"))
        .collect();
    assert!(matches!(
        Network::new(records),
        Err(NetworkError::MixedRevisions { .. })
    ));
}
