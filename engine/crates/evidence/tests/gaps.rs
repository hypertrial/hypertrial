//! The gap listing (V2-012): one table case for each kind of gap, and the reach rule that a stale result does not count.

mod support;

use hypertrial_evidence::{Changes, Gap, evidence};
use serde_json::Value;
use support::{DEQUEUE, ENQUEUE, fixture_values, id, network_of, remove, symbols};

/// One row of the table: a name, the fixture edited (or not), the symbols the result reaches, and the gaps expected.
type GapCase = (&'static str, Vec<Value>, Vec<&'static str>, Vec<Gap>);

fn gaps_of(values: &[Value], changes: &Changes, inventory: &[&str]) -> Vec<Gap> {
    evidence(&network_of(values), changes, &symbols(inventory)).gaps
}

#[test]
fn each_kind_of_gap_is_listed_and_nothing_else_is() {
    // (name, edit to the fixture, changes, inventory, expected gaps, sorted)
    let mut without_discharge = fixture_values();
    remove(&mut without_discharge, "edge-check-discharges-size");
    let mut without_evidence = fixture_values();
    remove(&mut without_evidence, "edge-result-evidences-check");

    let table: Vec<GapCase> = vec![
        (
            "the fixture with its inventory covered",
            fixture_values(),
            vec![ENQUEUE],
            vec![Gap::ClaimWithoutObligation(id("claim-size-bounded"))],
        ),
        (
            "a symbol no trace reaches",
            fixture_values(),
            vec![ENQUEUE, DEQUEUE],
            vec![
                Gap::UnreachedSymbol(support::symbol(DEQUEUE)),
                Gap::ClaimWithoutObligation(id("claim-size-bounded")),
            ],
        ),
        (
            "an obligation with no check",
            without_discharge,
            vec![ENQUEUE],
            vec![
                Gap::ObligationWithoutCheck(id("obligation-size-unchanged")),
                Gap::ClaimWithoutObligation(id("claim-size-bounded")),
            ],
        ),
        (
            "a check with no result",
            without_evidence,
            vec![ENQUEUE],
            vec![
                Gap::CheckWithoutResult(id("check-full-enqueue")),
                Gap::ClaimWithoutObligation(id("claim-size-bounded")),
            ],
        ),
    ];
    for (name, values, inventory, expected) in table {
        let mut gaps = gaps_of(&values, &Changes::default(), &inventory);
        let mut expected = expected;
        gaps.sort();
        expected.sort();
        assert_eq!(gaps, expected, "{name}");
    }
}

#[test]
fn a_symbol_reached_only_by_a_stale_result_is_a_gap() {
    // The one result reaches enqueue. Once the subject changes, that result is stale and no current trace reaches it.
    let changes = Changes {
        records: Default::default(),
        symbols: symbols(&[ENQUEUE]),
    };
    let gaps = gaps_of(&fixture_values(), &changes, &[ENQUEUE]);
    assert!(
        gaps.contains(&Gap::UnreachedSymbol(support::symbol(ENQUEUE))),
        "a stale reach does not count: {gaps:?}"
    );
}

#[test]
fn a_symbol_listed_only_as_a_gap_by_a_result_is_unreached() {
    // dequeue appears in the result's gaps, never in its reached list.
    let gaps = gaps_of(&fixture_values(), &Changes::default(), &[DEQUEUE]);
    assert!(gaps.contains(&Gap::UnreachedSymbol(support::symbol(DEQUEUE))));
}

#[test]
fn an_empty_inventory_names_no_unreached_symbol() {
    let gaps = gaps_of(&fixture_values(), &Changes::default(), &[]);
    assert!(
        gaps.iter()
            .all(|gap| !matches!(gap, Gap::UnreachedSymbol(_))),
        "with no inventory there is nothing to be unreached: {gaps:?}"
    );
}
