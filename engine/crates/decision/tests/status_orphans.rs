//! The status rule and claim identity: an orphan of carry-over never gains or keeps `corroborated` at the new revision, the two
//! functions agree on every orphan reason, and a corroborated claim is judged again at each revision.

mod support;

use hypertrial_contracts::{CheckResult, ClaimStatus, Network, Record};
use hypertrial_decision::{
    Attempt, CarryClass, Corroboration, DecisionError, Hold, ObligationBlock, OrphanReason,
    Rejection, RevisionFacts, carry_over, corroborate_all,
};
use serde_json::json;
use std::collections::BTreeSet;
use support::*;

const FULL: &str = "claim-full-rejects";
const BOUNDED: &str = "claim-size-bounded";
const CHECK: &str = "check-full-enqueue";
const CHECK_B: &str = "check-full-enqueue-b";
const RESULT: &str = "result-full-enqueue-r1";
const RESULT_B: &str = "result-check-b";
const EVIDENCES: &str = "edge-result-evidences-check";
const OTHER_REV: &str = "fedcba9876543210fedcba9876543210fedcba98";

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

/// The fixture's previous network with a second check of the full claim.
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

/// The new revision with the first check dropped: its check and edge are removed, and the second check has a counting
/// passing result at the new revision.
fn dropped_first_check_values() -> Vec<serde_json::Value> {
    let previous = previous_with_second_check();
    let mut values = next_revision(&previous);
    remove(&mut values, CHECK);
    remove(&mut values, "edge-check-discharges-size");
    let mut result = value_of(&previous, RESULT);
    result["id"] = json!(RESULT_B);
    result["revision"] = json!(NEW_REV);
    values.push(result);
    let mut edge = value_of(&previous, EVIDENCES);
    edge["id"] = json!("edge-result-b-evidences-check-b");
    edge["from"] = json!(RESULT_B);
    edge["to"] = json!(CHECK_B);
    edge["revision"] = json!(NEW_REV);
    values.push(edge);
    values
}

/// Sets the outcome, control outcome and witness of the result `result`, if the values have it.
fn mirror(values: &mut [serde_json::Value], result: &str, observed: (&str, &str, bool)) {
    if values.iter().any(|value| value["id"] == result) {
        edit(values, result, |record| {
            record["outcome"] = json!(observed.0);
            record["control_outcome"] = json!(observed.1);
            record["witness_reached"] = json!(observed.2);
        });
    }
}

fn facts(resolving: &[&str], run_pairs: &[(&str, CheckResult)]) -> RevisionFacts {
    RevisionFacts::new(
        revision(REV),
        revision(NEW_REV),
        symbols(resolving),
        runs(run_pairs),
    )
}

fn all() -> Vec<&'static str> {
    vec![ENQUEUE, DEQUEUE, WAITING_QUEUE]
}

/// The status rule for `claim`, with `previous` as the previous network and `current` as both the recorded and the new one.
fn outcome_of(
    previous: &Network,
    current: &Network,
    facts: &RevisionFacts,
    claim: &str,
) -> Corroboration {
    corroborate_all(
        previous,
        current,
        current,
        &same_symbols(NEW_REV, NEW_REV),
        facts,
    )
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
    let Corroboration::Orphaned { reasons, claim } = outcome_of(&previous, &current, &facts, FULL)
    else {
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
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::NotRun(id(CHECK_B))]
    ));
}

#[test]
fn a_dropped_check_is_orphaned_by_both_functions() {
    let previous = network_of(&previous_with_second_check());
    let current = network_of(&dropped_first_check_values());
    let facts = facts(&all(), &[(CHECK_B, passing())]);
    let expected = CarryClass::Orphaned(vec![OrphanReason::NotRun(id(CHECK))]);
    assert_eq!(carry_class(&previous, &current, &facts, FULL), expected);
    assert!(matches!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::NotRun(id(CHECK))]
    ));
}

#[test]
fn an_orphan_with_a_failing_check_is_listed_with_its_reason() {
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, RESULT, |result| {
        result["outcome"] = json!("failed")
    });
    let current = network_of(&values);
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, failing())]);
    let report =
        carry_over(&previous, &current, &same_symbols(REV, NEW_REV), &facts).expect("carried");
    let carry = report.claim(&id(FULL)).expect("listed");
    assert_eq!(
        carry.class,
        CarryClass::Orphaned(vec![OrphanReason::SubjectUnresolved])
    );
    assert_eq!(carry.behavior_changed, vec![id(CHECK)]);
    assert!(matches!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::SubjectUnresolved]
    ));
}

#[test]
fn an_orphan_with_no_result_is_listed_with_its_reason() {
    let previous = network_of(&fixture_values());
    // The new revision has no result for the check, and no run is supplied for it.
    let current = network_of(&next_revision(&fixture_values()));
    let facts = facts(&all(), &[]);
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::Orphaned(vec![OrphanReason::NotRun(id(CHECK))])
    );
    assert!(matches!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Orphaned { reasons, .. } if reasons == vec![OrphanReason::NotRun(id(CHECK))]
    ));
}

#[test]
fn a_previously_corroborated_orphan_is_written_observed() {
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let current = network_of(&values);
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    let Corroboration::Orphaned { claim, .. } = outcome_of(&previous, &current, &facts, FULL)
    else {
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
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("proposed")
    });
    let current = network_of(&values);
    let facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    let Corroboration::Orphaned { claim, .. } = outcome_of(&previous, &current, &facts, FULL)
    else {
        panic!("the orphan is listed");
    };
    assert_eq!(claim.status(), ClaimStatus::Proposed);
}

#[test]
fn a_carried_claim_still_corroborates_as_before() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    let facts = facts(&all(), &[(CHECK, passing())]);
    let Corroboration::Moved(claim) = outcome_of(&previous, &current, &facts, FULL) else {
        panic!("the carried claim moves");
    };
    assert_eq!(claim.status(), ClaimStatus::Corroborated);
}

#[test]
fn a_corroborated_claim_whose_check_still_passes_stays_corroborated() {
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let current = network_of(&values);
    let facts = facts(&all(), &[(CHECK, passing())]);
    let Corroboration::Moved(claim) = outcome_of(&previous, &current, &facts, FULL) else {
        panic!("the claim is corroborated at the judged revision");
    };
    assert_eq!(claim.status(), ClaimStatus::Corroborated);
}

#[test]
fn a_corroborated_claim_whose_check_fails_lapses_to_observed() {
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    edit(&mut values, RESULT, |result| {
        result["outcome"] = json!("failed")
    });
    let current = network_of(&values);
    let facts = facts(&all(), &[(CHECK, failing())]);
    let Corroboration::Lapsed { holds, claim } = outcome_of(&previous, &current, &facts, FULL)
    else {
        panic!("the claim lapses");
    };
    assert_eq!(claim.status(), ClaimStatus::Observed);
    let [
        Hold::Obligation {
            obligation,
            block: ObligationBlock::Unsupported(attempts),
        },
    ] = holds.as_slice()
    else {
        panic!("one unsupported obligation: {holds:?}");
    };
    assert_eq!(obligation, &id("obligation-size-unchanged"));
    assert_eq!(
        attempts.as_slice(),
        [Attempt {
            check: id(CHECK),
            result: Some(id(RESULT)),
            rejection: Rejection::NotPassed,
        }]
    );
}

#[test]
fn a_corroborated_claim_with_a_stale_result_lapses_to_observed() {
    // The result is at the previous revision and the claim is judged at the new one, so the result is stale.
    let previous_values = fixture_values();
    let mut recorded_values = previous_values.clone();
    edit(&mut recorded_values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let previous = network_of(&previous_values);
    let recorded = network_of(&recorded_values);
    let current = network_of(&next_revision(&previous_values));
    let facts = facts(&all(), &[(CHECK, passing())]);
    let outcomes = corroborate_all(
        &previous,
        &recorded,
        &current,
        &same_symbols(REV, NEW_REV),
        &facts,
    )
    .expect("judged");
    let (_, outcome) = outcomes
        .into_iter()
        .find(|(name, _)| name == &id(FULL))
        .expect("judged");
    let Corroboration::Lapsed { holds, claim } = outcome else {
        panic!("the claim lapses: {outcome:?}");
    };
    assert_eq!(claim.status(), ClaimStatus::Observed);
    let [
        Hold::Obligation {
            block: ObligationBlock::Unsupported(attempts),
            ..
        },
    ] = holds.as_slice()
    else {
        panic!("one unsupported obligation: {holds:?}");
    };
    assert_eq!(attempts[0].rejection, Rejection::Stale);
}

#[test]
fn a_run_that_disagrees_with_the_recorded_result_is_refused() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    // The recorded result passes with its witness reached. A run that does not count, or fails, is inconsistent with it.
    for run in [
        run_at("passed", "failed", false, NEW_REV),
        run_at("failed", "failed", true, NEW_REV),
    ] {
        let facts = facts(&all(), &[(CHECK, run)]);
        assert_eq!(
            corroborate_all(
                &previous,
                &current,
                &current,
                &same_symbols(NEW_REV, NEW_REV),
                &facts
            ),
            Err(DecisionError::RunDisagrees {
                check: id(CHECK),
                result: id(RESULT),
            })
        );
    }
}

#[test]
fn a_run_with_no_recorded_result_at_the_judged_revision_is_not_compared() {
    let previous = network_of(&fixture_values());
    let current = network_of(&next_revision(&fixture_values()));
    let facts = facts(&all(), &[(CHECK, failing())]);
    assert!(
        corroborate_all(
            &previous,
            &current,
            &current,
            &same_symbols(NEW_REV, NEW_REV),
            &facts
        )
        .is_ok()
    );
}

#[test]
fn the_facts_must_name_the_revisions_of_the_networks() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    let mismatched = RevisionFacts::new(
        revision(REV),
        revision(OTHER_REV),
        symbols(&all()),
        runs(&[(CHECK, passing())]),
    );
    assert!(matches!(
        carry_over(
            &previous,
            &current,
            &same_symbols(REV, NEW_REV),
            &mismatched
        ),
        Err(DecisionError::RevisionPair { .. })
    ));
    assert!(matches!(
        corroborate_all(
            &previous,
            &current,
            &current,
            &same_symbols(NEW_REV, NEW_REV),
            &mismatched
        ),
        Err(DecisionError::RevisionPair { .. })
    ));
}

/// The orphan reasons of a claim as carry-over reports them, if it is an orphan.
fn carry_reasons(
    previous: &Network,
    current: &Network,
    facts: &RevisionFacts,
    claim: &str,
) -> Option<Vec<OrphanReason>> {
    match carry_class(previous, current, facts, claim) {
        CarryClass::Orphaned(reasons) => Some(reasons),
        _ => None,
    }
}

/// The orphan reasons of a claim as the status rule reports them, if it is an orphan.
fn status_reasons(
    previous: &Network,
    current: &Network,
    facts: &RevisionFacts,
    claim: &str,
) -> Option<Vec<OrphanReason>> {
    match outcome_of(previous, current, facts, claim) {
        Corroboration::Orphaned { reasons, .. } => Some(reasons),
        _ => None,
    }
}

/// One observed run: outcome, control outcome and witness.
type Observation = (&'static str, &'static str, bool);
/// One scenario: the resolving symbols, and the observed run of each check.
type Scenario = (Vec<&'static str>, Vec<(&'static str, Observation)>);

#[test]
fn carry_over_and_the_status_rule_agree_on_every_orphan_reason() {
    let passed = ("passed", "failed", true);
    let failed = ("failed", "failed", true);
    let errored = ("error", "failed", true);
    let inconclusive = ("passed", "passed", true);
    // Each scenario: the resolving symbols, and each check's run. A check with no run has not run.
    let scenarios: Vec<Scenario> = vec![
        (all(), vec![(CHECK, passed), (CHECK_B, passed)]),
        (
            vec![DEQUEUE, WAITING_QUEUE],
            vec![(CHECK, passed), (CHECK_B, passed)],
        ),
        (all(), vec![(CHECK_B, passed)]),
        (all(), vec![(CHECK, errored), (CHECK_B, passed)]),
        (all(), vec![(CHECK, passed)]),
        (all(), vec![(CHECK, failed), (CHECK_B, passed)]),
        (all(), vec![(CHECK, inconclusive), (CHECK_B, passed)]),
        (vec![], vec![(CHECK, errored), (CHECK_B, passed)]),
        (all(), vec![(CHECK, errored), (CHECK_B, errored)]),
    ];
    // Two new revisions: one where the first check still exists, and one where it was dropped.
    let networks = [judged_with_second_check(), dropped_first_check_values()];
    let mut kinds = BTreeSet::new();
    for values in networks {
        for (resolving, observed) in &scenarios {
            let mut values = values.clone();
            let mut pairs = Vec::new();
            for (check, observation) in observed {
                let result = if *check == CHECK { RESULT } else { RESULT_B };
                mirror(&mut values, result, *observation);
                pairs.push((
                    *check,
                    run_at(observation.0, observation.1, observation.2, NEW_REV),
                ));
            }
            let current = network_of(&values);
            let facts = facts(resolving, &pairs);
            let previous = network_of(&previous_with_second_check());
            for claim in [FULL, BOUNDED] {
                let carry = carry_reasons(&previous, &current, &facts, claim);
                let status = status_reasons(&previous, &current, &facts, claim);
                assert_eq!(
                    status, carry,
                    "claim {claim} in scenario {resolving:?} {observed:?}"
                );
                for reason in carry.unwrap_or_default() {
                    kinds.insert(match reason {
                        OrphanReason::SubjectUnresolved => "subject",
                        OrphanReason::NotRun(_) => "not run",
                        OrphanReason::Errored(_) => "errored",
                        _ => "other",
                    });
                }
            }
        }
    }
    assert_eq!(kinds, BTreeSet::from(["subject", "not run", "errored"]));
}

#[test]
fn outcomes_are_sorted_and_do_not_depend_on_record_order() {
    let previous = network_of(&fixture_values());
    let values = judged_values();
    let mut reversed = values.clone();
    reversed.reverse();
    // With no resolving symbols every claim is an orphan, so every outcome is `Orphaned`.
    let facts = facts(&[], &[]);
    let judge = |values: &[serde_json::Value]| -> Vec<_> {
        let current = network_of(values);
        corroborate_all(
            &previous,
            &current,
            &current,
            &same_symbols(NEW_REV, NEW_REV),
            &facts,
        )
        .expect("judged")
    };
    let first = judge(&values);
    let ids: Vec<_> = first.iter().map(|(claim, _)| claim.clone()).collect();
    assert_eq!(ids, vec![id(FULL), id(BOUNDED)]);
    assert_eq!(first, judge(&values));
    assert_eq!(first, judge(&reversed));
    assert!(
        first
            .iter()
            .all(|(_, outcome)| matches!(outcome, Corroboration::Orphaned { .. }))
    );
}

#[test]
fn a_run_at_another_revision_is_refused() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    let facts = facts(&all(), &[(CHECK, run_at("passed", "failed", true, REV))]);
    assert!(matches!(
        corroborate_all(
            &previous,
            &current,
            &current,
            &same_symbols(NEW_REV, NEW_REV),
            &facts
        ),
        Err(DecisionError::RunRevision { .. })
    ));
}

#[test]
fn a_run_of_an_unknown_check_is_refused() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    let facts = facts(&all(), &[("check-missing", passing())]);
    assert!(matches!(
        corroborate_all(
            &previous,
            &current,
            &current,
            &same_symbols(NEW_REV, NEW_REV),
            &facts
        ),
        Err(DecisionError::UnknownCheck(_))
    ));
}

#[test]
fn a_network_without_a_revision_is_refused() {
    let previous = network_of(&fixture_values());
    let empty = Network::new(Vec::new()).expect("an empty network");
    let facts = facts(&all(), &[]);
    assert!(matches!(
        corroborate_all(
            &previous,
            &empty,
            &empty,
            &same_symbols(NEW_REV, NEW_REV),
            &facts
        ),
        Err(DecisionError::NoRevision)
    ));
}
