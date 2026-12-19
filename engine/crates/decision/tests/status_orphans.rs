//! The status rule and claim identity: an orphan of carry-over never gains or keeps `corroborated` at the new revision.

mod support;

use hypertrial_contracts::{CheckResult, ClaimStatus, Network, Record};
use hypertrial_decision::{
    CarryClass, Corroboration, DecisionError, OrphanReason, RevisionFacts, carry_over,
    corroborate_all,
};
use serde_json::json;
use std::collections::BTreeSet;
use support::*;

const FULL: &str = "claim-full-rejects";
const BOUNDED: &str = "claim-size-bounded";
const CHECK: &str = "check-full-enqueue";
const CHECK_B: &str = "check-full-enqueue-b";
const RESULT: &str = "result-full-enqueue-r1";
const EVIDENCES: &str = "edge-result-evidences-check";

/// The fixture at the new revision, with a counting passing result of the full claim's check recorded at that revision.
fn judged_values() -> Vec<serde_json::Value> {
    let previous = fixture_values();
    let mut next = next_revision(&previous);
    let mut result = value_of(&previous, RESULT);
    result["revision"] = json!(NEW_REV);
    next.push(result);
    let mut edge = value_of(&previous, EVIDENCES);
    edge["revision"] = json!(NEW_REV);
    next.push(edge);
    next
}

/// The fixture's previous network with a second check of the full claim, which has no run unless a test gives it one.
fn previous_with_second_check() -> Vec<serde_json::Value> {
    let mut values = fixture_values();
    let mut check = value_of(&values, CHECK);
    check["id"] = json!(CHECK_B);
    values.push(check);
    let mut edge = value_of(&values, "edge-check-discharges-size");
    edge["id"] = json!("edge-check-b-discharges-size");
    edge["from"] = json!(CHECK_B);
    values.push(edge);
    values
}

/// The new revision of the second-check fixture: the judged values plus the second check and its edge, at `NEW_REV`.
fn judged_with_second_check() -> Vec<serde_json::Value> {
    let second = previous_with_second_check();
    let mut values = judged_values();
    for name in [CHECK_B, "edge-check-b-discharges-size"] {
        let mut record = value_of(&second, name);
        record["revision"] = json!(NEW_REV);
        values.push(record);
    }
    values
}

fn facts(resolving: &[&str], run_pairs: &[(&str, CheckResult)]) -> RevisionFacts {
    RevisionFacts {
        resolving: symbols(resolving),
        runs: runs(run_pairs),
    }
}

fn all() -> Vec<&'static str> {
    vec![ENQUEUE, DEQUEUE, WAITING_QUEUE]
}

/// The outcome of the status rule for `claim`, judged on `network` at the new revision with `facts`.
fn outcome_of(network: &Network, facts: &RevisionFacts, claim: &str) -> Corroboration {
    corroborate_all(network, network, &same_symbols(NEW_REV, NEW_REV), facts)
        .expect("judged")
        .into_iter()
        .find(|(name, _)| name == &id(claim))
        .expect("the claim is judged")
        .1
}

fn carry_class(
    previous: &Network,
    current: &Network,
    facts: &RevisionFacts,
    claim: &str,
) -> CarryClass {
    carry_over(previous, current, &same_symbols(REV, NEW_REV), facts)
        .expect("carried")
        .claim(&id(claim))
        .expect("listed")
        .class
        .clone()
}

#[test]
fn an_orphan_whose_check_passes_is_orphaned_not_corroborated() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    // The subject ENQUEUE no longer resolves, so carry-over orphans the full claim even though its check passes.
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::Orphaned(vec![OrphanReason::SubjectUnresolved])
    );
    let Corroboration::Orphaned { reasons, claim } = outcome_of(&current, &facts, FULL) else {
        panic!("the orphan is listed, not corroborated");
    };
    assert_eq!(reasons, vec![OrphanReason::SubjectUnresolved]);
    assert_eq!(claim.status(), ClaimStatus::Observed);
}

#[test]
fn an_orphan_whose_other_check_has_no_run_is_orphaned_not_corroborated() {
    let previous = network_of(&previous_with_second_check());
    let current = network_of(&judged_with_second_check());
    // The first check passes and has an accepted chain, but the second check has no run, so carry-over orphans the claim.
    let facts = facts(&all(), &[(CHECK, passing())]);
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::Orphaned(vec![OrphanReason::NotRun(id(CHECK_B))])
    );
    assert!(matches!(
        outcome_of(&current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::NotRun(id(CHECK_B))]
    ));
}

#[test]
fn an_orphan_with_a_failing_check_is_listed_with_its_reason() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, failing())]);
    let report =
        carry_over(&previous, &current, &same_symbols(REV, NEW_REV), &facts).expect("carried");
    assert_eq!(
        report.claim(&id(FULL)).expect("listed").class,
        CarryClass::Orphaned(vec![OrphanReason::SubjectUnresolved])
    );
    assert!(matches!(
        outcome_of(&current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::SubjectUnresolved]
    ));
}

#[test]
fn an_orphan_with_no_result_is_listed_with_its_reason() {
    let previous = network_of(&fixture_values());
    // The new revision has no result for the check, and no run is supplied for it.
    let current = network_of(&next_revision(&fixture_values()));
    let facts = facts(&all(), &[]);
    assert!(matches!(
        outcome_of(&current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::NotRun(id(CHECK))]
    ));
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::Orphaned(vec![OrphanReason::NotRun(id(CHECK))])
    );
}

#[test]
fn a_previously_corroborated_orphan_is_written_observed() {
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let current = network_of(&values);
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    let Corroboration::Orphaned { claim, .. } = outcome_of(&current, &facts, FULL) else {
        panic!("the orphan is listed");
    };
    assert_eq!(claim.status(), ClaimStatus::Observed);
    let Some(Record::Claim(original)) = current.get(&id(FULL)).cloned() else {
        panic!("the claim is in the network");
    };
    assert_eq!(claim.common, original.common);
    assert_eq!(claim.subject(), original.subject());
    assert_eq!(claim.basis(), original.basis());
    assert_eq!(claim.statement(), original.statement());
}

#[test]
fn a_proposed_orphan_keeps_its_status() {
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("proposed")
    });
    let current = network_of(&values);
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    let Corroboration::Orphaned { claim, .. } = outcome_of(&current, &facts, FULL) else {
        panic!("the orphan is listed");
    };
    assert_eq!(claim.status(), ClaimStatus::Proposed);
}

#[test]
fn a_carried_claim_still_corroborates_as_before() {
    let current = network_of(&judged_values());
    let facts = facts(&all(), &[(CHECK, passing())]);
    let Corroboration::Moved(claim) = outcome_of(&current, &facts, FULL) else {
        panic!("the carried claim moves");
    };
    assert_eq!(claim.status(), ClaimStatus::Corroborated);
}

#[test]
fn the_status_rule_lists_exactly_the_orphans_of_carry_over() {
    let previous = network_of(&previous_with_second_check());
    let current = network_of(&judged_with_second_check());
    let scenarios = [
        facts(&all(), &[(CHECK, passing())]),
        facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]),
        facts(&all(), &[(CHECK, passing()), (CHECK_B, passing())]),
        facts(&all(), &[(CHECK, run("error", "failed", true))]),
        facts(&all(), &[(CHECK, failing())]),
        facts(&[], &[]),
    ];
    for facts in &scenarios {
        let report =
            carry_over(&previous, &current, &same_symbols(REV, NEW_REV), facts).expect("carried");
        let carry_orphans: BTreeSet<_> = report
            .orphans()
            .iter()
            .map(|claim| claim.claim.clone())
            .collect();
        let status_orphans: BTreeSet<_> =
            corroborate_all(&current, &current, &same_symbols(NEW_REV, NEW_REV), facts)
                .expect("judged")
                .into_iter()
                .filter(|(_, outcome)| matches!(outcome, Corroboration::Orphaned { .. }))
                .map(|(claim, _)| claim)
                .collect();
        assert_eq!(status_orphans, carry_orphans);
    }
}

#[test]
fn outcomes_are_sorted_and_do_not_depend_on_record_order() {
    let current_values = judged_values();
    let mut reversed = current_values.clone();
    reversed.reverse();
    // With no resolving symbols every claim is an orphan, so the outcomes are all `Orphaned`.
    let facts = facts(&[], &[]);
    let judge = |values: &[serde_json::Value]| -> Vec<_> {
        corroborate_all(
            &network_of(values),
            &network_of(values),
            &same_symbols(NEW_REV, NEW_REV),
            &facts,
        )
        .expect("judged")
    };
    let first = judge(&current_values);
    let ids: Vec<_> = first.iter().map(|(claim, _)| claim.clone()).collect();
    assert_eq!(ids, vec![id(FULL), id(BOUNDED)]);
    assert_eq!(first, judge(&current_values));
    assert_eq!(first, judge(&reversed));
    assert!(
        first
            .iter()
            .all(|(_, outcome)| matches!(outcome, Corroboration::Orphaned { .. }))
    );
}

#[test]
fn a_run_at_another_revision_is_refused() {
    let current = network_of(&judged_values());
    let facts = facts(&all(), &[(CHECK, run_at("passed", "failed", true, REV))]);
    assert!(matches!(
        corroborate_all(&current, &current, &same_symbols(NEW_REV, NEW_REV), &facts),
        Err(DecisionError::RunRevision { .. })
    ));
}

#[test]
fn a_run_of_an_unknown_check_is_refused() {
    let current = network_of(&judged_values());
    let facts = facts(&all(), &[("check-missing", passing())]);
    assert!(matches!(
        corroborate_all(&current, &current, &same_symbols(NEW_REV, NEW_REV), &facts),
        Err(DecisionError::UnknownCheck(_))
    ));
}

#[test]
fn a_network_without_a_revision_is_refused() {
    let empty = Network::new(Vec::new()).expect("an empty network");
    let facts = facts(&all(), &[]);
    assert!(matches!(
        corroborate_all(&empty, &empty, &same_symbols(NEW_REV, NEW_REV), &facts),
        Err(DecisionError::NoRevision)
    ));
}
