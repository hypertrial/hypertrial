//! The status rule and claim identity: an orphan of carry-over never gains or keeps `corroborated` at the new revision, the two
//! functions agree on every orphan reason, and a corroborated claim is judged again at each revision.

mod support;

use hypertrial_contracts::{CheckResult, Claim, ClaimStatus, Network, Record, RelPath};
use hypertrial_decision::{
    Ambiguity, Attempt, CarryClass, Corroboration, DecisionError, Hold, ObligationBlock,
    OrphanReason, Rejection, RevisionFacts, carry_over, corroborate_all, corroborate_built,
};
use hypertrial_evidence::{SymbolChange, SymbolChanges};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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
        Hold::CheckFailed { check },
    ] = holds.as_slice()
    else {
        panic!("one unsupported obligation and its failed check: {holds:?}");
    };
    assert_eq!(check, &id(CHECK));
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

/// The judged network with BOUNDED removed, and its edges: a claim absent from the new network.
fn without_bounded(mut values: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    remove(&mut values, BOUNDED);
    remove(&mut values, "edge-full-depends-bounded");
    remove(&mut values, "edge-bounded-cites-code");
    remove(&mut values, "succeeds-claim-size-bounded");
    values
}

/// One observed run: outcome, control outcome and witness.
type Observation = (&'static str, &'static str, bool);
/// One scenario: the resolving symbols, and the observed run of each check.
type Scenario = (Vec<&'static str>, Vec<(&'static str, Observation)>);

#[test]
fn carry_over_and_the_status_rule_agree_on_every_claim_present_in_the_new_network() {
    let previous = network_of(&previous_with_second_check());
    let passed = ("passed", "failed", true);
    let failed = ("failed", "failed", true);
    let errored = ("error", "failed", true);
    let inconclusive = ("passed", "passed", true);
    // Each scenario: the resolving symbols, and each check's observed run. A check with no run has not run.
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
    // New networks: the first check still exists, the first check was dropped, and BOUNDED is absent from the new network.
    let networks = [
        judged_with_second_check(),
        dropped_first_check_values(),
        without_bounded(judged_with_second_check()),
    ];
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
            let outcomes = corroborate_all(
                &previous,
                &current,
                &current,
                &same_symbols(NEW_REV, NEW_REV),
                &facts,
            )
            .expect("judged");
            let carried = carry_over(&previous, &current, &same_symbols(REV, NEW_REV), &facts)
                .expect("carried");
            for claim in [FULL, BOUNDED] {
                let status = outcomes
                    .iter()
                    .find(|(name, _)| name == &id(claim))
                    .map(|(_, outcome)| outcome);
                let class = carried.claim(&id(claim)).expect("listed").class.clone();
                let context = format!("claim {claim} in scenario {resolving:?} {observed:?}");
                if !matches!(current.get(&id(claim)), Some(Record::Claim(_))) {
                    // Absent from the new network: carry-over lists it, and the status rule gives it no outcome.
                    assert!(status.is_none(), "{context}: {status:?}");
                    assert!(
                        !matches!(class, CarryClass::Carried | CarryClass::BehaviorChanged),
                        "{context}: {class:?}"
                    );
                    continue;
                }
                let status_reasons = match status {
                    Some(Corroboration::Orphaned { reasons, .. }) => Some(reasons.clone()),
                    _ => None,
                };
                let carry_reasons = match &class {
                    CarryClass::Orphaned(reasons) => Some(reasons.clone()),
                    _ => None,
                };
                assert_eq!(status_reasons, carry_reasons, "{context}");
                if class == CarryClass::BehaviorChanged {
                    assert!(
                        !matches!(status, Some(Corroboration::Moved(_))),
                        "{context}: {status:?}"
                    );
                }
                for reason in carry_reasons.unwrap_or_default() {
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

/// The judged network with the second check's result passing and the first check's result failing. Both checks are
/// evidence of the full claim's obligation, so the claim has an accepted chain through the second check.
fn two_checks_one_failing() -> Vec<serde_json::Value> {
    let mut values = judged_with_second_check();
    let mut result_b = value_of(&values, RESULT);
    result_b["id"] = json!(RESULT_B);
    values.push(result_b);
    let mut edge = value_of(&values, EVIDENCES);
    edge["id"] = json!("edge-result-b-evidences-check-b");
    edge["from"] = json!(RESULT_B);
    edge["to"] = json!(CHECK_B);
    values.push(edge);
    edit(&mut values, RESULT, |result| {
        result["outcome"] = json!("failed")
    });
    values
}

#[test]
fn an_absent_claim_gets_no_outcome_and_carry_over_lists_it() {
    let previous_values = fixture_values();
    let previous = network_of(&previous_values);
    let current = network_of(&without_bounded(judged_values()));
    let facts = facts(&all(), &[(CHECK, passing())]);
    let outcomes = corroborate_all(
        &previous,
        &current,
        &current,
        &same_symbols(NEW_REV, NEW_REV),
        &facts,
    )
    .expect("judged");
    assert!(
        outcomes.iter().all(|(claim, _)| claim != &id(BOUNDED)),
        "absent claim judged: {outcomes:?}"
    );
    let carried =
        carry_over(&previous, &current, &same_symbols(REV, NEW_REV), &facts).expect("carried");
    assert_eq!(
        carried.claim(&id(BOUNDED)).expect("listed").class,
        CarryClass::Removed
    );
}

#[test]
fn a_failing_check_holds_a_claim_even_when_another_check_passes() {
    let previous = network_of(&previous_with_second_check());
    let current = network_of(&two_checks_one_failing());
    let facts = facts(&all(), &[(CHECK, failing()), (CHECK_B, passing())]);
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::BehaviorChanged
    );
    assert_eq!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Stays(vec![Hold::CheckFailed { check: id(CHECK) }])
    );
}

#[test]
fn a_corroborated_claim_with_a_failing_check_lapses_even_when_another_check_passes() {
    let previous = network_of(&previous_with_second_check());
    let mut values = two_checks_one_failing();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let current = network_of(&values);
    let facts = facts(&all(), &[(CHECK, failing()), (CHECK_B, passing())]);
    let Corroboration::Lapsed { holds, claim } = outcome_of(&previous, &current, &facts, FULL)
    else {
        panic!("the claim lapses");
    };
    assert_eq!(holds, vec![Hold::CheckFailed { check: id(CHECK) }]);
    assert_eq!(claim.status(), ClaimStatus::Observed);
}

#[test]
fn a_failing_run_of_a_check_missing_from_the_new_network_holds_the_claim() {
    let previous = network_of(&previous_with_second_check());
    let current = network_of(&dropped_first_check_values());
    // CHECK is dropped from the new network, but its run in the facts failed, so the claim is held through the run.
    let facts = facts(&all(), &[(CHECK, failing()), (CHECK_B, passing())]);
    assert_eq!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Stays(vec![Hold::CheckFailed { check: id(CHECK) }])
    );
}

#[test]
fn a_failure_that_does_not_count_holds_the_claim_even_when_another_check_passes() {
    // O93, settled for the status rule: a failed run holds the claim whether or not it counts. A counting pass of
    // another check on the same obligation does not outweigh it.
    let previous = network_of(&previous_with_second_check());
    let mut values = two_checks_one_failing();
    edit(&mut values, RESULT, |result| {
        result["control_outcome"] = json!("passed")
    });
    let current = network_of(&values);
    let facts = facts(
        &all(),
        &[
            (CHECK, run_at("failed", "passed", true, NEW_REV)),
            (CHECK_B, passing()),
        ],
    );
    assert_eq!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Stays(vec![Hold::CheckFailed { check: id(CHECK) }])
    );
}

#[test]
fn a_failed_run_that_does_not_count_holds_the_claim_and_is_behavior_changed() {
    // Two checks discharge the same obligation: CHECK fails (its run does not count) and CHECK_B passes and counts. The
    // claim is held, never corroborated, and carry-over raises the change: no claim is both.
    let previous = network_of(&previous_with_second_check());
    for (case, (control, witness)) in [
        ("the control errored", ("error", true)),
        ("the witness was not reached", ("failed", false)),
        ("the control passed", ("passed", true)),
    ] {
        let mut values = two_checks_one_failing();
        mirror(&mut values, RESULT, ("failed", control, witness));
        let current = network_of(&values);
        let facts = facts(
            &all(),
            &[
                (CHECK, run_at("failed", control, witness, NEW_REV)),
                (CHECK_B, passing()),
            ],
        );
        assert_eq!(
            outcome_of(&previous, &current, &facts, FULL),
            Corroboration::Stays(vec![Hold::CheckFailed { check: id(CHECK) }]),
            "{case}"
        );
        assert_eq!(
            carry_class(&previous, &current, &facts, FULL),
            CarryClass::BehaviorChanged,
            "{case}"
        );
    }
}

#[test]
fn a_built_failure_that_does_not_count_holds_only_at_a_revision_with_a_base() {
    // A build has no base, so it judges the failure as today (O76): the counting pass of the other check moves the claim.
    // A check of a revision with a base holds it, since a failed result holds whether or not it counts (O93).
    let mut values = two_checks_one_failing();
    mirror(&mut values, RESULT, ("failed", "passed", true));
    let network = network_of(&values);
    let outcome_for = |has_base: bool| {
        corroborate_built(&network, &network, &all_resolve(), has_base)
            .expect("built")
            .into_iter()
            .find(|(name, _)| name == &id(FULL))
            .expect("the claim is judged")
            .1
    };
    assert!(matches!(outcome_for(false), Corroboration::Moved(_)));
    assert_eq!(
        outcome_for(true),
        Corroboration::Stays(vec![Hold::CheckFailed { check: id(CHECK) }])
    );
}

#[test]
fn a_passed_run_that_does_not_count_corroborates_nothing_as_before() {
    let previous = network_of(&previous_with_second_check());
    for (control, witness) in [("error", true), ("failed", false), ("passed", true)] {
        let mut values = two_checks_one_failing();
        mirror(&mut values, RESULT, ("passed", control, witness));
        let current = network_of(&values);
        let facts = facts(
            &all(),
            &[
                (CHECK, run_at("passed", control, witness, NEW_REV)),
                (CHECK_B, passing()),
            ],
        );
        assert!(
            matches!(
                outcome_of(&previous, &current, &facts, FULL),
                Corroboration::Moved(_)
            ),
            "control {control}, witness {witness}"
        );
    }
    // With no second check there is no counting chain, so the same passed run leaves the claim observed.
    let previous = network_of(&fixture_values());
    for (control, witness) in [("error", true), ("failed", false), ("passed", true)] {
        let mut values = judged_values();
        mirror(&mut values, RESULT, ("passed", control, witness));
        let current = network_of(&values);
        let facts = facts(
            &all(),
            &[(CHECK, run_at("passed", control, witness, NEW_REV))],
        );
        assert!(
            matches!(
                outcome_of(&previous, &current, &facts, FULL),
                Corroboration::Stays(_)
            ),
            "no second check: control {control}, witness {witness}"
        );
    }
}

#[test]
fn a_fresh_build_holds_a_claim_whose_subject_does_not_resolve() {
    let values = network_of(&judged_values());
    let outcomes = corroborate_built(&values, &values, &symbols(&[DEQUEUE, WAITING_QUEUE]), false)
        .expect("built");
    let outcome = outcomes
        .into_iter()
        .find(|(claim, _)| claim == &id(FULL))
        .expect("judged")
        .1;
    assert_eq!(outcome, Corroboration::Stays(vec![Hold::SubjectUnresolved]));
}

#[test]
fn a_fresh_build_judges_a_check_with_no_result_as_no_result_and_never_as_an_orphan() {
    let values = network_of(&next_revision(&fixture_values()));
    let outcomes = corroborate_built(&values, &values, &all_resolve(), false).expect("built");
    let outcome = outcomes
        .into_iter()
        .find(|(claim, _)| claim == &id(FULL))
        .expect("judged")
        .1;
    let Corroboration::Stays(holds) = outcome else {
        panic!("the claim stays: {outcome:?}");
    };
    assert!(matches!(
        holds.as_slice(),
        [Hold::Obligation { block: ObligationBlock::Unsupported(attempts), .. }]
            if attempts[0].rejection == Rejection::NoResult
    ));
}

#[test]
fn a_fresh_build_refuses_a_recorded_network_at_another_revision() {
    let recorded = network_of(&fixture_values());
    let current = network_of(&judged_values());
    assert!(matches!(
        corroborate_built(&recorded, &current, &all_resolve(), false),
        Err(DecisionError::NotOneRevision { .. })
    ));
}

#[test]
fn a_change_refuses_the_same_revision_for_both_networks() {
    let values = network_of(&judged_values());
    let facts = facts(&all(), &[(CHECK, passing())]);
    assert!(matches!(
        corroborate_all(
            &values,
            &values,
            &values,
            &same_symbols(NEW_REV, NEW_REV),
            &facts
        ),
        Err(DecisionError::SameRevision(_))
    ));
}

/// Whether `network` with `claim` in place of the claim of the same identifier validates.
fn fits(network: &Network, claim: &Claim) -> bool {
    let records = network
        .records()
        .map(|record| {
            if record.id() == &claim.common.id {
                Record::Claim(claim.clone())
            } else {
                record.clone()
            }
        })
        .collect();
    Network::new(records).is_ok()
}

#[test]
fn returned_claims_are_at_the_judged_revision_and_fit_the_new_network() {
    let previous_values = fixture_values();
    let previous = network_of(&previous_values);
    let current = network_of(&judged_values());
    // Orphaned: its subject does not resolve.
    let orphaned_facts = facts(&[DEQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    let Corroboration::Orphaned { claim, .. } =
        outcome_of(&previous, &current, &orphaned_facts, FULL)
    else {
        panic!("orphaned");
    };
    assert_eq!(claim.common.revision, revision(NEW_REV));
    assert!(fits(&current, &claim));
    // Moved: a carried claim whose chain passes.
    let moved_facts = facts(&all(), &[(CHECK, passing())]);
    let Corroboration::Moved(claim) = outcome_of(&previous, &current, &moved_facts, FULL) else {
        panic!("moved");
    };
    assert_eq!(claim.common.revision, revision(NEW_REV));
    assert!(fits(&current, &claim));
    // Lapsed from the previous revision: the recorded network is the previous one, so its claim is at the old revision.
    let mut recorded_values = previous_values.clone();
    edit(&mut recorded_values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let recorded = network_of(&recorded_values);
    let next = network_of(&next_revision(&previous_values));
    let lapse_facts = facts(&all(), &[(CHECK, passing())]);
    let outcomes = corroborate_all(
        &previous,
        &recorded,
        &next,
        &same_symbols(REV, NEW_REV),
        &lapse_facts,
    )
    .expect("judged");
    let Corroboration::Lapsed { claim, .. } = outcomes
        .into_iter()
        .find(|(c, _)| c == &id(FULL))
        .expect("judged")
        .1
    else {
        panic!("lapsed");
    };
    assert_eq!(claim.common.revision, revision(NEW_REV));
    assert!(fits(&next, &claim));
}

#[test]
fn carry_over_refuses_a_run_that_disagrees_with_a_recorded_result() {
    let previous = network_of(&fixture_values());
    let current = network_of(&judged_values());
    let facts = facts(
        &all(),
        &[(CHECK, run_at("passed", "failed", false, NEW_REV))],
    );
    assert_eq!(
        carry_over(&previous, &current, &same_symbols(REV, NEW_REV), &facts),
        Err(DecisionError::RunDisagrees {
            check: id(CHECK),
            result: id(RESULT)
        })
    );
}

#[test]
fn a_claim_resubjected_to_an_unresolved_symbol_is_carried_but_held_not_orphaned() {
    // The new record names DEQUEUE as its subject, which does not resolve. The previous subject ENQUEUE still resolves, so
    // carry-over (which judges identity on the previous subject) carries the claim. The status rule holds it on the subject
    // of the record it judges, so it is not corroborated.
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    // A claim's subject must equal the subject of the obligation it derives, so the obligation moves with it.
    edit(&mut values, FULL, resubject);
    edit(&mut values, "obligation-size-unchanged", resubject);
    let current = network_of(&values);
    let facts = facts(&[ENQUEUE, WAITING_QUEUE], &[(CHECK, passing())]);
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::Carried
    );
    assert_eq!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Stays(vec![Hold::SubjectUnresolved])
    );
}

#[test]
fn a_claim_resubjected_to_an_ambiguous_symbol_is_held_with_its_cause() {
    // As the test above, but the index cannot settle DEQUEUE: the hold names the cause, and the claim is still carried.
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, FULL, resubject);
    edit(&mut values, "obligation-size-unchanged", resubject);
    let current = network_of(&values);
    let cause = Ambiguity::DynamicModule {
        path: RelPath::new("waiting_queue/queue.py").expect("a path"),
    };
    let facts = facts(&[ENQUEUE, WAITING_QUEUE], &[(CHECK, passing())])
        .with_ambiguous(BTreeMap::from([(symbol(DEQUEUE), cause.clone())]));
    assert_eq!(
        carry_class(&previous, &current, &facts, FULL),
        CarryClass::Carried
    );
    assert_eq!(
        outcome_of(&previous, &current, &facts, FULL),
        Corroboration::Stays(vec![Hold::SubjectAmbiguous(cause)])
    );
}

/// Moves a record's subject from ENQUEUE to DEQUEUE, in its fields and its sentence.
fn resubject(record: &mut Value) {
    if record.get("subject").is_some() {
        record["subject"] = json!(DEQUEUE);
    }
    record["statement"]["subject"] = json!(DEQUEUE);
    let sentence = record["sentence"]
        .as_str()
        .expect("a sentence")
        .replace(ENQUEUE, DEQUEUE);
    record["sentence"] = json!(sentence);
}

/// The judged network's symbol changes from its revision to itself, with the subject ENQUEUE in the given state, or unlisted
/// when `state` is `None`.
fn enqueue_changes(state: Option<SymbolChange>) -> SymbolChanges {
    let mut states = BTreeMap::new();
    for name in [DEQUEUE, WAITING_QUEUE] {
        states.insert(symbol(name), SymbolChange::Same);
    }
    if let Some(state) = state {
        states.insert(symbol(ENQUEUE), state);
    }
    SymbolChanges::new(revision(NEW_REV), revision(NEW_REV), states)
}

#[test]
fn a_corroborated_claim_lapses_when_its_subject_changed_or_is_unknown_and_stays_when_it_is_same() {
    let previous = network_of(&fixture_values());
    let mut values = judged_values();
    edit(&mut values, FULL, |claim| {
        claim["status"] = json!("corroborated")
    });
    let current = network_of(&values);
    let facts = facts(&all(), &[(CHECK, passing())]);
    let judge = |changes: &SymbolChanges| {
        corroborate_all(&previous, &current, &current, changes, &facts)
            .expect("judged")
            .into_iter()
            .find(|(claim, _)| claim == &id(FULL))
            .expect("judged")
            .1
    };
    assert!(matches!(
        judge(&enqueue_changes(Some(SymbolChange::Same))),
        Corroboration::Moved(_)
    ));
    assert!(matches!(
        judge(&enqueue_changes(Some(SymbolChange::Changed))),
        Corroboration::Lapsed { .. }
    ));
    assert!(matches!(
        judge(&enqueue_changes(None)),
        Corroboration::Lapsed { .. }
    ));
}
