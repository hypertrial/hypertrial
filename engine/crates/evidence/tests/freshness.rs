//! Freshness: a result is current when nothing it depends on changed, and each reason is listed.

mod support;

use hypertrial_contracts::Revision;
use hypertrial_evidence::{
    Evidence, Freshness, StaleReason, SymbolChange, SymbolChanges, evidence,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use support::*;

const RESULT: &str = "result-full-enqueue-r1";

fn judge(
    recorded: &[serde_json::Value],
    current: &[serde_json::Value],
    symbols: &SymbolChanges,
) -> Evidence {
    evidence(
        &network_of(recorded),
        &network_of(current),
        symbols,
        &BTreeSet::new(),
    )
    .expect("evidence")
}

fn freshness_of(view: &Evidence) -> Freshness {
    view.results
        .iter()
        .find(|result| result.result == id(RESULT))
        .expect("the result is listed")
        .freshness
        .clone()
}

#[test]
fn an_unchanged_network_is_current() {
    let view = judge(
        &fixture_values(),
        &without_results(&fixture_values()),
        &same_symbols(REV, REV),
    );
    assert_eq!(freshness_of(&view), Freshness::Current);
}

#[test]
fn a_new_revision_makes_results_of_the_old_revision_stale() {
    let mut current = without_results(&fixture_values());
    at_revision(&mut current, NEW_REV);
    let view = judge(&fixture_values(), &current, &same_symbols(REV, NEW_REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::RevisionDiffers(
            Revision::new(REV).expect("rev")
        )])
    );
}

#[test]
fn an_edited_check_makes_its_result_stale() {
    let mut current = without_results(&fixture_values());
    edit(&mut current, "check-full-enqueue", |check| {
        check["method"] = json!("test")
    });
    let view = judge(&fixture_values(), &current, &same_symbols(REV, REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::ChangedRecord(id("check-full-enqueue"))])
    );
}

#[test]
fn an_edited_obligation_makes_its_result_stale() {
    let snapshot = fixture_values();
    let mut current = without_results(&snapshot);
    edit(&mut current, "obligation-size-unchanged", |obligation| {
        obligation["provenance"] = value_of(&snapshot, "claim-full-rejects")["provenance"].clone();
    });
    let view = judge(&fixture_values(), &current, &same_symbols(REV, REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::ChangedRecord(id(
            "obligation-size-unchanged"
        ))])
    );
}

#[test]
fn a_removed_discharges_edge_makes_its_result_stale() {
    let mut current = without_results(&fixture_values());
    remove(&mut current, "edge-check-discharges-size");
    let view = judge(&fixture_values(), &current, &same_symbols(REV, REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::ChangedRecord(id(
            "edge-check-discharges-size"
        ))])
    );
}

#[test]
fn a_removed_derives_edge_makes_its_result_stale() {
    let mut current = without_results(&fixture_values());
    remove(&mut current, "edge-full-derives-size");
    let view = judge(&fixture_values(), &current, &same_symbols(REV, REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::ChangedRecord(id(
            "edge-full-derives-size"
        ))])
    );
}

#[test]
fn an_edited_claim_makes_its_result_stale() {
    let mut current = without_results(&fixture_values());
    edit(&mut current, "claim-full-rejects", |claim| {
        claim["provenance"] = json!("engine")
    });
    let view = judge(&fixture_values(), &current, &same_symbols(REV, REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::ChangedRecord(id("claim-full-rejects"))])
    );
}

#[test]
fn a_changed_dependency_makes_a_dependent_result_stale_through_depends_on() {
    let snapshot = fixture_values();
    let mut current = without_results(&snapshot);
    edit(&mut current, "claim-size-bounded", |claim| {
        claim["provenance"] = value_of(&snapshot, "claim-full-rejects")["provenance"].clone();
    });
    let view = judge(&fixture_values(), &current, &same_symbols(REV, REV));
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::DependsOnStale(id("claim-size-bounded"))])
    );
}

#[test]
fn a_changed_symbol_makes_a_result_that_reaches_it_stale() {
    let mut states = BTreeMap::new();
    states.insert(symbol(ENQUEUE), SymbolChange::Changed);
    states.insert(symbol(WAITING_QUEUE), SymbolChange::Same);
    let symbols = SymbolChanges::new(
        Revision::new(REV).expect("rev"),
        Revision::new(REV).expect("rev"),
        states,
    );
    let view = judge(
        &fixture_values(),
        &without_results(&fixture_values()),
        &symbols,
    );
    assert_eq!(
        freshness_of(&view),
        Freshness::Stale(vec![StaleReason::ChangedSymbol(symbol(ENQUEUE))])
    );
}

#[test]
fn an_unlisted_symbol_is_treated_as_changed() {
    let symbols = SymbolChanges::new(
        Revision::new(REV).expect("rev"),
        Revision::new(REV).expect("rev"),
        BTreeMap::new(),
    );
    let view = judge(
        &fixture_values(),
        &without_results(&fixture_values()),
        &symbols,
    );
    let Freshness::Stale(reasons) = freshness_of(&view) else {
        panic!("the result is stale");
    };
    assert!(
        reasons.contains(&StaleReason::ChangedSymbol(symbol(ENQUEUE))),
        "{reasons:?}"
    );
}

#[test]
fn symbol_changes_that_do_not_name_the_network_revisions_are_refused() {
    let symbols = same_symbols(NEW_REV, NEW_REV);
    let result = evidence(
        &fixture_network(),
        &network_of(&without_results(&fixture_values())),
        &symbols,
        &BTreeSet::new(),
    );
    assert!(result.is_err(), "{result:?}");
}
