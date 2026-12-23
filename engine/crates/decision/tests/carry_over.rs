//! Claim identity: carry-over, behaviour changes, orphans, non-counting runs, and proposed matches.

mod support;

use hypertrial_contracts::RelPath;
use hypertrial_decision::{
    Ambiguity, CarryClass, ChangedCheck, CheckRun, DecisionError, Finding, MatchFailure,
    MatchJudgement, OrphanReason, ProposedMatch, RevisionFacts, Verdict, carry_findings,
    carry_over, judge_proposals,
};
use hypertrial_evidence::RecordChanges;
use serde_json::json;
use std::collections::BTreeMap;
use support::*;

const FULL: &str = "claim-full-rejects";
const BOUNDED: &str = "claim-size-bounded";
const CHECK: &str = "check-full-enqueue";
const OBLIGATION: &str = "obligation-size-unchanged";

/// A claim written at the new revision that proposes to succeed an orphan. Its subject is the fixture's bounded claim
/// subject, so it resolves whenever the test's resolving set says so.
fn with_proposed_claim(values: &mut Vec<serde_json::Value>, name: &str) {
    let mut claim = value_of(values, BOUNDED);
    claim["id"] = json!(name);
    claim["revision"] = json!(NEW_REV);
    claim["status"] = json!("proposed");
    values.push(claim);
}

/// The fixture's previous network with a second check of the full claim, which has no run in the tests that use it.
fn with_second_check(values: &mut Vec<serde_json::Value>) {
    let mut check = value_of(values, CHECK);
    check["id"] = json!("check-full-enqueue-b");
    values.push(check);
    let mut edge = value_of(values, "edge-check-discharges-size");
    edge["id"] = json!("edge-check-b-discharges-size");
    edge["from"] = json!("check-full-enqueue-b");
    values.push(edge);
}

fn carry(
    previous: &[serde_json::Value],
    current: &[serde_json::Value],
    resolving: &[&str],
    runs_by_check: &[(&str, hypertrial_contracts::CheckResult)],
) -> Result<hypertrial_decision::CarryoverReport, DecisionError> {
    let facts = RevisionFacts::new(
        revision(REV),
        revision(NEW_REV),
        symbols(resolving),
        runs(runs_by_check),
    );
    carry_over(
        &network_of(previous),
        &network_of(current),
        &same_symbols(REV, NEW_REV),
        &facts,
    )
}

fn class_of(report: &hypertrial_decision::CarryoverReport, claim: &str) -> CarryClass {
    report
        .claim(&id(claim))
        .expect("the claim is listed")
        .class
        .clone()
}

#[test]
fn a_no_op_change_carries_every_claim_and_raises_no_finding() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    let changes =
        RecordChanges::between(&network_of(&previous), &network_of(&current)).expect("computed");
    assert!(changes.changed.is_empty(), "{changes:?}");
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, passing())],
    )
    .expect("carried");
    assert_eq!(report.carried_count(), report.claims().len());
    assert_eq!(report.claims().len(), 2);
    assert!(report.orphans().is_empty());
    assert!(
        carry_findings(&network_of(&previous), &report)
            .expect("findings")
            .is_empty()
    );
}

#[test]
fn a_check_that_passed_and_fails_now_is_behavior_changed_and_raised() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    assert_eq!(class_of(&report, FULL), CarryClass::BehaviorChanged);
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![Finding::BehaviorChanged {
            claim: id(FULL),
            checks: vec![ChangedCheck {
                check: id(CHECK),
                obligation: id(OBLIGATION),
            }],
        }]
    );
    let full = report.claim(&id(FULL)).expect("listed");
    assert_eq!(full.checks[0].before, Verdict::Passed);
    assert_eq!(full.checks[0].now, CheckRun::Failed);
}

#[test]
fn a_changed_check_stays_raised_when_another_check_of_the_claim_does_not_run() {
    let mut previous = fixture_values();
    with_second_check(&mut previous);
    let current = next_revision(&fixture_values());
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    let full = report.claim(&id(FULL)).expect("listed");
    assert_eq!(
        full.class,
        CarryClass::Orphaned(vec![OrphanReason::NotRun(id("check-full-enqueue-b"))])
    );
    assert_eq!(full.behavior_changed, vec![id(CHECK)]);
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![Finding::BehaviorChanged {
            claim: id(FULL),
            checks: vec![ChangedCheck {
                check: id(CHECK),
                obligation: id(OBLIGATION),
            }],
        }]
    );
    assert_eq!(report.orphans().len(), 1);
}

#[test]
fn an_error_now_orphans_the_claim_and_reports_the_error() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    let errored = run("error", "failed", true);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, errored)],
    )
    .expect("carried");
    assert_eq!(
        class_of(&report, FULL),
        CarryClass::Orphaned(vec![OrphanReason::Errored(id(CHECK))])
    );
    assert!(
        carry_findings(&network_of(&previous), &report)
            .expect("findings")
            .is_empty()
    );
}

#[test]
fn a_passing_run_that_does_not_count_is_inconclusive_and_neither_raises_nor_orphans() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    for (outcome, control, witness) in [
        ("passed", "passed", true),
        ("passed", "error", true),
        ("passed", "failed", false),
    ] {
        let report = carry(
            &previous,
            &current,
            &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
            &[(CHECK, run(outcome, control, witness))],
        )
        .expect("carried");
        assert_eq!(
            class_of(&report, FULL),
            CarryClass::Carried,
            "{outcome} {control} {witness}"
        );
        assert_eq!(
            report.claim(&id(FULL)).expect("listed").checks[0].now,
            CheckRun::Inconclusive
        );
        assert!(
            carry_findings(&network_of(&previous), &report)
                .expect("findings")
                .is_empty()
        );
    }
}

#[test]
fn a_failed_run_raises_behavior_changed_whether_or_not_it_counts() {
    // O93: a passing base and a failed changed run is a change. The control and the witness are not asked.
    let previous = fixture_values();
    let current = next_revision(&previous);
    for (case, (outcome, control, witness)) in [
        ("the control passed", ("failed", "passed", true)),
        ("the control errored", ("failed", "error", true)),
        ("the witness was not reached", ("failed", "failed", false)),
    ] {
        let report = carry(
            &previous,
            &current,
            &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
            &[(CHECK, run(outcome, control, witness))],
        )
        .expect("carried");
        assert_eq!(
            class_of(&report, FULL),
            CarryClass::BehaviorChanged,
            "{case}"
        );
        let full = report.claim(&id(FULL)).expect("listed");
        assert_eq!(full.checks[0].now, CheckRun::Failed, "{case}");
        assert_eq!(full.behavior_changed, vec![id(CHECK)], "{case}");
        assert_eq!(
            carry_findings(&network_of(&previous), &report).expect("findings"),
            vec![Finding::BehaviorChanged {
                claim: id(FULL),
                checks: vec![ChangedCheck {
                    check: id(CHECK),
                    obligation: id(OBLIGATION),
                }],
            }],
            "{case}"
        );
    }
}

#[test]
fn a_base_that_does_not_count_gives_no_behavior_changed_for_a_failed_run() {
    // The base's only result does not count, so the check did not pass before, whatever the changed run says.
    for (case, control, witness) in [
        ("the base's control passed", "passed", true),
        ("the base's witness was not reached", "failed", false),
    ] {
        let mut previous = fixture_values();
        edit(&mut previous, "result-full-enqueue-r1", |result| {
            result["control_outcome"] = json!(control);
            result["witness_reached"] = json!(witness);
        });
        let current = next_revision(&previous);
        let report = carry(
            &previous,
            &current,
            &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
            &[(CHECK, failing())],
        )
        .expect("carried");
        let full = report.claim(&id(FULL)).expect("listed");
        assert_eq!(full.checks[0].before, Verdict::Inconclusive, "{case}");
        assert_eq!(full.class, CarryClass::Carried, "{case}");
        assert!(full.behavior_changed.is_empty(), "{case}");
        assert!(
            carry_findings(&network_of(&previous), &report)
                .expect("findings")
                .is_empty(),
            "{case}"
        );
    }
}

/// Adds a second result of the full claim's check at the previous revision, with the given shape.
fn with_second_result(
    values: &mut Vec<serde_json::Value>,
    outcome: &str,
    control: &str,
    witness: bool,
) {
    let mut result = value_of(values, "result-full-enqueue-r1");
    result["id"] = json!("result-full-enqueue-r2");
    result["outcome"] = json!(outcome);
    result["control_outcome"] = json!(control);
    result["witness_reached"] = json!(witness);
    values.push(result);
    let mut edge = value_of(values, "edge-result-evidences-check");
    edge["id"] = json!("edge-result-r2-evidences-check");
    edge["from"] = json!("result-full-enqueue-r2");
    values.push(edge);
}

#[test]
fn two_counting_results_at_the_base_that_disagree_give_no_behavior_changed() {
    // Counting results at the base that disagree give Inconclusive, so a failing changed run is not a change.
    let mut previous = fixture_values();
    with_second_result(&mut previous, "failed", "failed", true);
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    let full = report.claim(&id(FULL)).expect("listed");
    assert_eq!(full.checks[0].before, Verdict::Inconclusive);
    assert_eq!(full.class, CarryClass::Carried);
    assert!(
        carry_findings(&network_of(&previous), &report)
            .expect("findings")
            .is_empty()
    );
}

#[test]
fn a_counting_pass_and_a_non_counting_failure_at_the_base_is_behavior_changed_when_the_change_fails()
 {
    // Only counting results decide the base's verdict, so the base passed, and a failing changed run is a change (O93).
    let mut previous = fixture_values();
    with_second_result(&mut previous, "failed", "passed", true);
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    assert_eq!(class_of(&report, FULL), CarryClass::BehaviorChanged);
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![Finding::BehaviorChanged {
            claim: id(FULL),
            checks: vec![ChangedCheck {
                check: id(CHECK),
                obligation: id(OBLIGATION),
            }],
        }]
    );
}

#[test]
fn an_orphan_whose_changed_check_fails_without_counting_keeps_its_finding() {
    // The subject does not resolve, so the claim is an orphan, and its changed check is still listed and raised (O93).
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[DEQUEUE, WAITING_QUEUE],
        &[(CHECK, run("failed", "passed", true))],
    )
    .expect("carried");
    let full = report.claim(&id(FULL)).expect("listed");
    assert_eq!(
        full.class,
        CarryClass::Orphaned(vec![OrphanReason::SubjectUnresolved])
    );
    assert_eq!(full.behavior_changed, vec![id(CHECK)]);
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![Finding::BehaviorChanged {
            claim: id(FULL),
            checks: vec![ChangedCheck {
                check: id(CHECK),
                obligation: id(OBLIGATION),
            }],
        }]
    );
}

#[test]
fn a_passed_changed_run_with_a_passed_control_gives_no_finding() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, run("passed", "passed", true))],
    )
    .expect("carried");
    assert_eq!(class_of(&report, FULL), CarryClass::Carried);
    assert!(
        carry_findings(&network_of(&previous), &report)
            .expect("findings")
            .is_empty()
    );
}

/// The carry-over of `previous` to `current`, where the subjects in `ambiguous` are the ones the index cannot settle at the new
/// revision. The symbols that resolve are `DEQUEUE` and `WAITING_QUEUE`, and the check passes.
fn carry_with_ambiguity(
    previous: &[serde_json::Value],
    current: &[serde_json::Value],
    ambiguous: Vec<(&str, Ambiguity)>,
) -> hypertrial_decision::CarryoverReport {
    let facts = RevisionFacts::new(
        revision(REV),
        revision(NEW_REV),
        symbols(&[DEQUEUE, WAITING_QUEUE]),
        runs(&[(CHECK, passing())]),
    )
    .with_ambiguous(
        ambiguous
            .into_iter()
            .map(|(name, cause)| (symbol(name), cause))
            .collect(),
    );
    carry_over(
        &network_of(previous),
        &network_of(current),
        &same_symbols(REV, NEW_REV),
        &facts,
    )
    .expect("carried")
}

#[test]
fn a_subject_the_index_cannot_settle_orphans_the_claim_with_its_cause() {
    // A star import may bind the subject's name, so the index does not settle it: the orphan names the module.
    let previous = fixture_values();
    let current = next_revision(&previous);
    let path = RelPath::new("waiting_queue/queue.py").expect("a path");
    let report = carry_with_ambiguity(
        &previous,
        &current,
        vec![(ENQUEUE, Ambiguity::DynamicModule { path: path.clone() })],
    );
    assert_eq!(
        class_of(&report, FULL),
        CarryClass::Orphaned(vec![OrphanReason::SubjectAmbiguous(
            Ambiguity::DynamicModule { path }
        )])
    );
    assert_eq!(report.orphans().len(), 1);
}

#[test]
fn a_subject_whose_re_exports_are_too_long_orphans_the_claim_as_ambiguous() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry_with_ambiguity(&previous, &current, vec![(ENQUEUE, Ambiguity::TooManyHops)]);
    assert_eq!(
        class_of(&report, FULL),
        CarryClass::Orphaned(vec![OrphanReason::SubjectAmbiguous(Ambiguity::TooManyHops)])
    );
}

#[test]
fn a_miss_is_unresolved_even_when_another_subject_is_ambiguous() {
    // The ambiguity names a different symbol, so the claim's subject is a real miss.
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry_with_ambiguity(
        &previous,
        &current,
        vec![("waiting_queue.Gone", Ambiguity::TooManyHops)],
    );
    assert_eq!(
        class_of(&report, FULL),
        CarryClass::Orphaned(vec![OrphanReason::SubjectUnresolved])
    );
}

#[test]
fn an_unresolved_subject_orphans_the_claim() {
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[DEQUEUE, WAITING_QUEUE],
        &[(CHECK, passing())],
    )
    .expect("carried");
    assert_eq!(
        class_of(&report, FULL),
        CarryClass::Orphaned(vec![OrphanReason::SubjectUnresolved])
    );
    assert_eq!(report.orphans().len(), 1);
}

#[test]
fn a_claim_absent_from_the_new_network_without_an_orphan_reason_is_removed() {
    let previous = fixture_values();
    let mut current = previous.clone();
    remove(&mut current, BOUNDED);
    remove(&mut current, "edge-full-depends-bounded");
    remove(&mut current, "edge-bounded-cites-code");
    let current = next_revision(&current);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, passing())],
    )
    .expect("carried");
    assert_eq!(class_of(&report, BOUNDED), CarryClass::Removed);
    assert!(
        report
            .claim(&id(BOUNDED))
            .expect("listed")
            .behavior_changed
            .is_empty()
    );
    assert_eq!(report.carried_count(), 1);
}

#[test]
fn a_new_revision_must_differ_and_runs_must_be_at_it() {
    let previous = fixture_values();
    let same = carry(&previous, &previous, &[ENQUEUE], &[]);
    assert!(
        matches!(same, Err(DecisionError::SameRevision(_))),
        "{same:?}"
    );
    let current = next_revision(&previous);
    let stale = carry(
        &previous,
        &current,
        &[ENQUEUE],
        &[(CHECK, run_at("passed", "failed", true, REV))],
    );
    assert!(
        matches!(stale, Err(DecisionError::RunRevision { .. })),
        "{stale:?}"
    );
    let unknown = carry(
        &previous,
        &current,
        &[ENQUEUE],
        &[("check-missing", passing())],
    );
    assert!(
        matches!(unknown, Err(DecisionError::UnknownCheck(_))),
        "{unknown:?}"
    );
}

#[test]
fn a_proposed_match_counts_when_the_old_checks_pass_identically() {
    let previous = fixture_values();
    let mut current = next_revision(&previous);
    with_proposed_claim(&mut current, "claim-proposed");
    let report = carry(
        &previous,
        &current,
        &[DEQUEUE, WAITING_QUEUE],
        &[(CHECK, passing())],
    )
    .expect("carried");
    let proposal = ProposedMatch {
        edge: id("edge-proposed"),
        new_claim: id("claim-proposed"),
        orphan: id(FULL),
        runs: runs(&[(CHECK, passing())]),
    };
    let outcomes = judge_proposals(&network_of(&current), &report, &[proposal]).expect("judged");
    assert_eq!(outcomes[0].judgement, MatchJudgement::Counts);
}

#[test]
fn a_proposed_match_does_not_count_when_a_verdict_changes_or_is_not_judged() {
    let previous = fixture_values();
    let mut current = next_revision(&previous);
    with_proposed_claim(&mut current, "claim-proposed");
    let report = carry(
        &previous,
        &current,
        &[DEQUEUE, WAITING_QUEUE],
        &[(CHECK, passing())],
    )
    .expect("carried");
    let cases = [
        (failing(), MatchFailure::NotIdentical(id(CHECK))),
        (
            run("passed", "passed", true),
            MatchFailure::Inconclusive(id(CHECK)),
        ),
        // A failed run that does not count is not a counting run, so the proposal does not count either (O93 keeps this).
        (
            run("failed", "passed", true),
            MatchFailure::Inconclusive(id(CHECK)),
        ),
    ];
    for (run, expected) in cases {
        let proposal = ProposedMatch {
            edge: id("edge-proposed"),
            new_claim: id("claim-proposed"),
            orphan: id(FULL),
            runs: runs(&[(CHECK, run)]),
        };
        let outcomes =
            judge_proposals(&network_of(&current), &report, &[proposal]).expect("judged");
        assert_eq!(
            outcomes[0].judgement,
            MatchJudgement::DoesNotCount(vec![expected])
        );
    }
    let missing = ProposedMatch {
        edge: id("edge-proposed"),
        new_claim: id("claim-proposed"),
        orphan: id(FULL),
        runs: BTreeMap::new(),
    };
    let outcomes = judge_proposals(&network_of(&current), &report, &[missing]).expect("judged");
    assert_eq!(
        outcomes[0].judgement,
        MatchJudgement::DoesNotCount(vec![MatchFailure::Inconclusive(id(CHECK))])
    );
}

#[test]
fn two_orphans_proposed_for_one_new_claim_are_both_refused_in_any_order() {
    let previous = fixture_values();
    let mut current = next_revision(&previous);
    with_proposed_claim(&mut current, "claim-proposed");
    let report = carry(&previous, &current, &[DEQUEUE], &[(CHECK, passing())]).expect("carried");
    let first = ProposedMatch {
        edge: id("edge-one"),
        new_claim: id("claim-proposed"),
        orphan: id(FULL),
        runs: runs(&[(CHECK, passing())]),
    };
    let second = ProposedMatch {
        edge: id("edge-two"),
        new_claim: id("claim-proposed"),
        orphan: id(BOUNDED),
        runs: BTreeMap::new(),
    };
    let network = network_of(&current);
    let forward =
        judge_proposals(&network, &report, &[first.clone(), second.clone()]).expect("judged");
    let backward = judge_proposals(&network, &report, &[second, first]).expect("judged");
    assert_eq!(forward, backward);
    for outcome in &forward {
        let MatchJudgement::DoesNotCount(reasons) = &outcome.judgement else {
            panic!("a collision does not count: {outcome:?}");
        };
        assert!(
            reasons
                .iter()
                .any(|reason| matches!(reason, MatchFailure::Collision(_))),
            "{reasons:?}"
        );
    }
}

#[test]
fn a_proposal_to_a_claim_already_carried_over_is_refused() {
    let previous = fixture_values();
    let mut current = next_revision(&previous);
    with_proposed_claim(&mut current, "claim-proposed");
    let report = carry(
        &previous,
        &current,
        &[DEQUEUE, WAITING_QUEUE],
        &[(CHECK, passing())],
    )
    .expect("carried");
    let proposal = ProposedMatch {
        edge: id("edge-proposed"),
        new_claim: id(BOUNDED),
        orphan: id(FULL),
        runs: BTreeMap::new(),
    };
    let outcomes = judge_proposals(&network_of(&current), &report, &[proposal]).expect("judged");
    let MatchJudgement::DoesNotCount(reasons) = &outcomes[0].judgement else {
        panic!("a carried claim is taken");
    };
    assert!(
        reasons.contains(&MatchFailure::TakenByCarryOver),
        "{reasons:?}"
    );
}

#[test]
fn an_orphan_without_checks_cannot_be_matched_and_a_non_orphan_is_refused() {
    let previous = fixture_values();
    let mut current = next_revision(&previous);
    with_proposed_claim(&mut current, "claim-proposed");
    let report = carry(&previous, &current, &[DEQUEUE], &[(CHECK, passing())]).expect("carried");
    let no_checks = ProposedMatch {
        edge: id("edge-proposed"),
        new_claim: id("claim-proposed"),
        orphan: id(BOUNDED),
        runs: BTreeMap::new(),
    };
    let outcomes = judge_proposals(&network_of(&current), &report, &[no_checks]).expect("judged");
    assert_eq!(
        outcomes[0].judgement,
        MatchJudgement::DoesNotCount(vec![MatchFailure::NoChecks])
    );
    let not_orphan = ProposedMatch {
        edge: id("edge-proposed"),
        new_claim: id("claim-proposed"),
        orphan: id("assumption-single-thread"),
        runs: BTreeMap::new(),
    };
    let refused = judge_proposals(&network_of(&current), &report, &[not_orphan]);
    assert!(
        matches!(refused, Err(DecisionError::NotOrphaned(_))),
        "{refused:?}"
    );
}

#[test]
fn two_proposals_sharing_an_edge_id_are_both_refused() {
    let previous = fixture_values();
    let mut current = next_revision(&previous);
    with_proposed_claim(&mut current, "claim-proposed");
    with_proposed_claim(&mut current, "claim-proposed-2");
    let report = carry(&previous, &current, &[DEQUEUE], &[(CHECK, passing())]).expect("carried");
    let first = ProposedMatch {
        edge: id("edge-shared"),
        new_claim: id("claim-proposed"),
        orphan: id(FULL),
        runs: runs(&[(CHECK, passing())]),
    };
    let second = ProposedMatch {
        edge: id("edge-shared"),
        new_claim: id("claim-proposed-2"),
        orphan: id(BOUNDED),
        runs: BTreeMap::new(),
    };
    let outcomes =
        judge_proposals(&network_of(&current), &report, &[first, second]).expect("judged");
    assert_eq!(outcomes.len(), 2);
    for outcome in &outcomes {
        let MatchJudgement::DoesNotCount(reasons) = &outcome.judgement else {
            panic!("a shared edge does not count: {outcome:?}");
        };
        assert!(
            reasons.contains(&MatchFailure::DuplicateEdge),
            "{reasons:?}"
        );
    }
}

/// Adds obligation `name` on `subject`, derived by `claim` and discharged by `check`. The fixture's obligation and its two
/// edges are the templates, so only the identifiers, the subject and the endpoints differ.
fn with_obligation(
    values: &mut Vec<serde_json::Value>,
    name: &str,
    subject: &str,
    claim: &str,
    check: &str,
) {
    let mut obligation = value_of(values, OBLIGATION);
    obligation["id"] = json!(name);
    obligation["statement"]["subject"] = json!(subject);
    let sentence = obligation["sentence"]
        .as_str()
        .expect("sentence")
        .replace(ENQUEUE, subject);
    obligation["sentence"] = json!(sentence);
    values.push(obligation);
    let mut derives = value_of(values, "edge-full-derives-size");
    // Sorts after edge-full-derives-size, so record order alone would list the fixture's obligation first.
    derives["id"] = json!(format!("edge-{name}-derives-from-{claim}"));
    derives["from"] = json!(claim);
    derives["to"] = json!(name);
    values.push(derives);
    let mut discharges = value_of(values, "edge-check-discharges-size");
    discharges["id"] = json!(format!("edge-{check}-discharges-{name}"));
    discharges["from"] = json!(check);
    discharges["to"] = json!(name);
    values.push(discharges);
}

/// Adds a passing result of `check` at the previous revision, as the fixture's result is for its check. Without one, the
/// check's verdict before the change is not a pass, so a change to it is not behaviour changed.
fn with_passing_result(values: &mut Vec<serde_json::Value>, check: &str) {
    let mut result = value_of(values, "result-full-enqueue-r1");
    result["id"] = json!(format!("result-{check}"));
    values.push(result);
    let mut evidences = value_of(values, "edge-result-evidences-check");
    evidences["id"] = json!(format!("edge-result-{check}-evidences-{check}"));
    evidences["from"] = json!(format!("result-{check}"));
    evidences["to"] = json!(check);
    values.push(evidences);
}

#[test]
fn a_changed_check_stands_for_the_lowest_identifier_obligation_of_its_claim_that_it_discharges() {
    // The check discharges obligation-size-unchanged and obligation-size-kept. The second sorts first.
    let mut previous = fixture_values();
    with_obligation(&mut previous, "obligation-size-kept", ENQUEUE, FULL, CHECK);
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![Finding::BehaviorChanged {
            claim: id(FULL),
            checks: vec![ChangedCheck {
                check: id(CHECK),
                obligation: id("obligation-size-kept"),
            }],
        }]
    );
}

#[test]
fn a_check_that_discharges_another_claims_lower_identifier_obligation_stands_for_its_own_claims() {
    // The bounded claim derives obligation-a-bounded, which sorts before the full claim's obligation, and the check
    // discharges it too. The full claim's finding names its own obligation. The bounded claim is raised as well.
    let mut previous = fixture_values();
    with_obligation(
        &mut previous,
        "obligation-a-bounded",
        WAITING_QUEUE,
        BOUNDED,
        CHECK,
    );
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![
            Finding::BehaviorChanged {
                claim: id(FULL),
                checks: vec![ChangedCheck {
                    check: id(CHECK),
                    obligation: id(OBLIGATION),
                }],
            },
            Finding::BehaviorChanged {
                claim: id(BOUNDED),
                checks: vec![ChangedCheck {
                    check: id(CHECK),
                    obligation: id("obligation-a-bounded"),
                }],
            },
        ]
    );
}

#[test]
fn each_changed_check_is_named_with_its_own_obligation_in_identifier_order() {
    // check-full-enqueue-b discharges obligation-size-kept, which sorts first, and obligation-size-unchanged. The first
    // check discharges obligation-size-unchanged only.
    let mut previous = fixture_values();
    with_second_check(&mut previous);
    with_passing_result(&mut previous, "check-full-enqueue-b");
    with_obligation(
        &mut previous,
        "obligation-size-kept",
        ENQUEUE,
        FULL,
        "check-full-enqueue-b",
    );
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing()), ("check-full-enqueue-b", failing())],
    )
    .expect("carried");
    assert_eq!(
        carry_findings(&network_of(&previous), &report).expect("findings"),
        vec![Finding::BehaviorChanged {
            claim: id(FULL),
            checks: vec![
                ChangedCheck {
                    check: id(CHECK),
                    obligation: id(OBLIGATION),
                },
                ChangedCheck {
                    check: id("check-full-enqueue-b"),
                    obligation: id("obligation-size-kept"),
                },
            ],
        }]
    );
}

#[test]
fn a_changed_check_with_no_obligation_of_its_claim_in_the_network_is_refused() {
    // carry_over lists a changed check only when it discharges an obligation of the claim. Without the claim's derives
    // edge, this network has none of the claim's obligations, so the findings cannot name one.
    let previous = fixture_values();
    let current = next_revision(&previous);
    let report = carry(
        &previous,
        &current,
        &[ENQUEUE, DEQUEUE, WAITING_QUEUE],
        &[(CHECK, failing())],
    )
    .expect("carried");
    let mut without_derives = fixture_values();
    remove(&mut without_derives, "edge-full-derives-size");
    assert_eq!(
        carry_findings(&network_of(&without_derives), &report),
        Err(DecisionError::ChangedCheckWithoutObligation {
            claim: id(FULL),
            check: id(CHECK),
        })
    );
}
