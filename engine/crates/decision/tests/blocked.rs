//! Blocked checks (O108): the rule that a check which broke is blocked for a claim when its first mismatch came before the
//! claim's subject had its turn (A), or when a step that only had to end did not (B); the cause of each break; and the findings
//! and the `unchecked` list the blocked checks give. The facts are built here, as `orchestration` builds them from the logs.

mod support;

use hypertrial_contracts::{CheckResult, Record, RecordId};
use hypertrial_decision::{
    Blocker, CallOutcome, CarryoverReport, Cause, Change, ChangedCheck, Expect, Finding, Mismatch,
    Observed, RevisionFacts, Trail, blocked_findings, blocker, carry_findings, carry_over,
    change_of, is_blocked,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use support::*;

const FULL: &str = "claim-full-rejects";
const CHECK: &str = "check-full-enqueue";
const CHECK_B: &str = "check-full-enqueue-b";
const OBLIGATION: &str = "obligation-size-unchanged";
const SET_UP: &str = "WaitingQueue.fill";

/// The fixture's changed claim and check, carried from the previous network with the given runs.
fn carried(previous: &[Value], runs_by_check: &[(&str, CheckResult)]) -> CarryoverReport {
    let facts = RevisionFacts::new(
        revision(REV),
        revision(NEW_REV),
        symbols(&[ENQUEUE, DEQUEUE, WAITING_QUEUE]),
        runs(runs_by_check),
    );
    carry_over(
        &network_of(previous),
        &network_of(&next_revision(previous)),
        &same_symbols(REV, NEW_REV),
        &facts,
    )
    .expect("carried")
}

/// The fixture with a second check of the full claim, which the tests make break as well.
fn with_second_check() -> Vec<Value> {
    let mut previous = fixture_values();
    let mut check = value_of(&previous, CHECK);
    check["id"] = json!(CHECK_B);
    previous.push(check);
    let mut edge = value_of(&previous, "edge-check-discharges-size");
    edge["id"] = json!("edge-check-b-discharges-size");
    edge["from"] = json!(CHECK_B);
    previous.push(edge);
    // The second check passed at the base, so it is a check the claim's change can break: its own passing result.
    let mut result = value_of(&previous, "result-full-enqueue-r1");
    result["id"] = json!("result-full-enqueue-b-r1");
    previous.push(result);
    let mut evidence = value_of(&previous, "edge-result-evidences-check");
    evidence["id"] = json!("edge-result-b-evidences-check");
    evidence["from"] = json!("result-full-enqueue-b-r1");
    evidence["to"] = json!(CHECK_B);
    previous.push(evidence);
    previous
}

fn mismatch(
    position: usize,
    operation: &str,
    expect: Expect,
    observations: usize,
    call: CallOutcome,
    observed: Observed,
) -> Mismatch {
    Mismatch {
        position,
        operation: operation.to_owned(),
        expect,
        observations,
        call,
        observed,
        reads: Vec::new(),
        assignment: false,
    }
}

/// A trail whose first mismatch is `mismatch`, in a run of `last + 1` steps, with the given first entries at the base and at
/// the changed revision.
fn trail(
    base: &[(&str, usize)],
    changed: &[(&str, usize)],
    last: usize,
    mismatch: Mismatch,
) -> Trail {
    let map = |entries: &[(&str, usize)]| -> BTreeMap<String, usize> {
        entries
            .iter()
            .map(|(name, position)| ((*name).to_owned(), *position))
            .collect()
    };
    Trail {
        base_entered: map(base),
        entered: map(changed),
        mismatch,
        last,
    }
}

fn raised(name: &str, matches: &[&str]) -> CallOutcome {
    CallOutcome::Raised {
        name: name.to_owned(),
        matches: matches.iter().map(|m| (*m).to_owned()).collect(),
    }
}

fn returns(no_more: bool) -> Expect {
    Expect::Returns { no_more }
}

/// First entries by symbol, as `trail` takes them.
type Entries = Vec<(&'static str, usize)>;

/// A subject-reached set-up step whose call returned as it should: the subject entered at `position` at both revisions.
fn reached(position: usize) -> (Entries, Entries) {
    (vec![(ENQUEUE, position)], vec![(ENQUEUE, position)])
}

fn held(trail: &Trail) -> bool {
    is_blocked(trail, ENQUEUE)
}

// Rule A.

#[test]
fn a_constructor_that_raises_before_the_subject_is_entered_blocks_the_check() {
    let t = trail(
        &[(ENQUEUE, 3)],
        &[],
        4,
        mismatch(
            1,
            "WaitingQueue.__init__",
            returns(true),
            1,
            raised("ValueError", &[]),
            Observed::Mismatched,
        ),
    );
    assert!(held(&t));
}

#[test]
fn a_set_up_call_that_raises_before_the_assertion_blocks_the_check_by_rule_a() {
    let t = trail(
        &[(ENQUEUE, 5)],
        &[],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            raised("KeyError", &[]),
            Observed::Mismatched,
        ),
    );
    assert!(
        held(&t),
        "a set-up call with an observation is blocked by A alone"
    );
}

#[test]
fn a_set_up_step_that_raises_with_a_reading_is_blocked_by_a_when_the_subject_comes_later() {
    let t = trail(
        &[(ENQUEUE, 4)],
        &[],
        6,
        mismatch(
            1,
            SET_UP,
            returns(false),
            1,
            raised("KeyError", &[]),
            Observed::Mismatched,
        ),
    );
    assert!(held(&t));
}

#[test]
fn a_set_up_step_that_raises_with_a_reading_is_direct_once_the_subject_is_reached() {
    // The step only had to end, so rule B would hold were it not for its observation: the reading is what keeps the
    // check direct. Its expectation is `Completes`, so the test does not depend on the null rule of O96.
    let (base, changed) = reached(1);
    let t = trail(
        &base,
        &changed,
        6,
        mismatch(
            1,
            SET_UP,
            Expect::Completes,
            1,
            raised("KeyError", &[]),
            Observed::Mismatched,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_value_a_raise_and_a_reading_stay_direct_once_the_subject_is_reached() {
    let (base, changed) = reached(2);
    let value = trail(
        &base,
        &changed,
        6,
        mismatch(
            2,
            "WaitingQueue.enqueue",
            returns(false),
            0,
            CallOutcome::Returned,
            Observed::Clean,
        ),
    );
    let raise = trail(
        &base,
        &changed,
        6,
        mismatch(
            2,
            "WaitingQueue.enqueue",
            Expect::Raises("ValueError".to_owned()),
            0,
            raised("KeyError", &[]),
            Observed::Clean,
        ),
    );
    let reading = trail(
        &base,
        &changed,
        6,
        mismatch(
            2,
            "WaitingQueue.enqueue",
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    for t in [value, raise, reading] {
        assert!(!held(&t), "{t:?}");
    }
}

#[test]
fn a_member_entered_in_time_at_the_changed_revision_makes_the_subject_direct() {
    // A member counts as the subject. The base entered a method of the class after the mismatch, but the changed revision
    // entered the class itself at the mismatch, so the subject was reached in time.
    let t = trail(
        &[("waiting_queue.WaitingQueue.enqueue", 5)],
        &[(WAITING_QUEUE, 1)],
        6,
        mismatch(
            1,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert!(!is_blocked(&t, WAITING_QUEUE));
}

#[test]
fn a_subject_whose_own_call_fails_before_it_is_entered_is_direct() {
    // The subject's own call is the first mismatch, and the base entered the subject there: it is not later than the mismatch.
    let t = trail(
        &[(ENQUEUE, 2)],
        &[],
        6,
        mismatch(
            2,
            "WaitingQueue.enqueue",
            returns(false),
            0,
            raised("ValueError", &[]),
            Observed::Clean,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_subject_that_moved_is_direct() {
    // At the base the subject came later than the mismatch; at the changed revision it was entered at or before it.
    let t = trail(
        &[(ENQUEUE, 5)],
        &[(ENQUEUE, 1)],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_subject_that_the_failing_step_should_have_called_is_direct() {
    // The base entered the subject at the failing step, so it was not entered later than the mismatch.
    let t = trail(
        &[(ENQUEUE, 2)],
        &[],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_subject_the_base_never_entered_is_direct() {
    let t = trail(
        &[],
        &[],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_subject_is_not_matched_by_a_longer_name_that_starts_with_it() {
    // The base entered `QueueFull` at 5, after the mismatch, and never entered `Queue`. `Queue` was not entered, so its
    // turn never came: its check would be A, were `QueueFull` taken for it. Only the exact subject, or a member of it,
    // counts.
    let t = trail(
        &[("waiting_queue.QueueFull", 5)],
        &[],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert_eq!(blocker(&t, "waiting_queue.Queue"), None);
    assert_eq!(
        blocker(&t, "waiting_queue.QueueFull"),
        Some(Blocker::A),
        "the same name is the subject"
    );
}

// Rule B.

#[test]
fn a_completing_step_that_raises_with_no_observation_is_blocked_by_rule_b() {
    let (base, changed) = reached(1);
    let t = trail(
        &base,
        &changed,
        6,
        mismatch(
            2,
            SET_UP,
            Expect::Completes,
            0,
            raised("KeyError", &[]),
            Observed::Clean,
        ),
    );
    assert!(held(&t));
}

#[test]
fn the_same_completing_step_at_the_last_step_stays_direct() {
    let (base, changed) = reached(1);
    let t = trail(
        &base,
        &changed,
        6,
        mismatch(
            6,
            SET_UP,
            Expect::Completes,
            0,
            raised("KeyError", &[]),
            Observed::Clean,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_completing_step_that_returns_or_is_missing_is_not_rule_b() {
    // Rule B needs a call that raised: a step that completes and returns, or whose saved value is missing, is not one that
    // only had to end and did not.
    let (base, changed) = reached(1);
    for call in [CallOutcome::Returned, CallOutcome::Missing] {
        let t = trail(
            &base,
            &changed,
            6,
            mismatch(
                2,
                SET_UP,
                Expect::Completes,
                0,
                call.clone(),
                Observed::Clean,
            ),
        );
        assert!(!held(&t), "{t:?}");
    }
}

#[test]
fn a_null_from_an_ordinary_call_is_a_value_and_not_rule_b() {
    // The step expects a value from an ordinary call, not a null that only has to end, so rule B does not apply to it.
    let (base, changed) = reached(1);
    let t = trail(
        &base,
        &changed,
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            0,
            raised("KeyError", &[]),
            Observed::Clean,
        ),
    );
    assert!(!held(&t));
}

#[test]
fn a_constructor_null_that_only_has_to_end_is_rule_b_when_it_raises() {
    let (base, changed) = reached(1);
    let t = trail(
        &base,
        &changed,
        6,
        mismatch(
            2,
            "WaitingQueue.__init__",
            returns(true),
            0,
            raised("ValueError", &[]),
            Observed::Clean,
        ),
    );
    assert!(held(&t));
}

// The cause of each change.

#[test]
fn each_kind_of_change_is_classified_by_the_expectation_and_the_call() {
    let at =
        |expect, call, observed| mismatch(1, "WaitingQueue.enqueue", expect, 1, call, observed);
    let cases = [
        (
            at(returns(false), raised("KeyError", &[]), Observed::Clean),
            Change::Raised,
            Some("KeyError"),
        ),
        (
            at(Expect::Completes, raised("KeyError", &[]), Observed::Clean),
            Change::Raised,
            Some("KeyError"),
        ),
        (
            at(
                Expect::Raises("ValueError".to_owned()),
                CallOutcome::Returned,
                Observed::Clean,
            ),
            Change::Returned,
            None,
        ),
        (
            at(
                Expect::Raises("ValueError".to_owned()),
                raised("KeyError", &["KeyError"]),
                Observed::Clean,
            ),
            Change::OtherException,
            Some("KeyError"),
        ),
        (
            at(returns(false), CallOutcome::Missing, Observed::Clean),
            Change::Missing,
            None,
        ),
        (
            at(returns(false), CallOutcome::Returned, Observed::Mismatched),
            Change::Reading,
            None,
        ),
        (
            at(returns(false), CallOutcome::Returned, Observed::Clean),
            Change::Value,
            None,
        ),
    ];
    for (mismatch, change, exception) in cases {
        let (got, name) = change_of(&mismatch);
        assert_eq!((got, name.as_deref()), (change, exception), "{mismatch:?}");
    }
}

#[test]
fn a_raise_that_matches_the_expected_exception_is_reading_whatever_its_own_name() {
    // A subclass of the expected exception is as it should be: the log's `matches` names the expectation, not the raise's name.
    let subclass = mismatch(
        1,
        "WaitingQueue.enqueue",
        Expect::Raises("ValueError".to_owned()),
        1,
        raised("pkg.QueueFull", &["ValueError"]),
        Observed::Mismatched,
    );
    assert_eq!(change_of(&subclass), (Change::Reading, None));
}

#[test]
fn a_mismatched_observation_is_a_reading_even_when_its_field_is_absent() {
    let absent_field = mismatch(
        1,
        "WaitingQueue.enqueue",
        returns(false),
        1,
        CallOutcome::Returned,
        Observed::Mismatched,
    );
    assert_eq!(change_of(&absent_field), (Change::Reading, None));
}

// The findings and the blocked checks.

#[test]
fn a_claim_with_only_blocked_checks_gets_no_behavior_changed_and_one_step_changed() {
    let previous = fixture_values();
    let report = carried(&previous, &[(CHECK, failing())]);
    let (base, changed) = (vec![(ENQUEUE, 5)], vec![]);
    let trails = BTreeMap::from([(
        id(CHECK),
        trail(
            &base,
            &changed,
            6,
            mismatch(
                2,
                "WaitingQueue.__init__",
                returns(true),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        ),
    )]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    assert_eq!(blocked.findings.len(), 1, "{:?}", blocked.findings);
    let Finding::StepChanged {
        cause,
        check,
        claims,
    } = &blocked.findings[0]
    else {
        panic!("a step_changed finding is expected: {:?}", blocked.findings);
    };
    assert_eq!(cause.change, Change::Raised);
    assert_eq!(cause.exception.as_deref(), Some("ValueError"));
    assert_eq!(check, &id(CHECK));
    assert_eq!(claims, &vec![id(FULL)]);
    assert_eq!(blocked.unchecked.len(), 1);
    assert_eq!(blocked.unchecked[0].claim, id(FULL));
    assert_eq!(blocked.unchecked[0].checks[0].check, id(CHECK));
    assert_eq!(blocked.unchecked[0].checks[0].obligation, id(OBLIGATION));
}

#[test]
fn a_claim_with_a_direct_and_a_blocked_check_has_both_kinds() {
    let previous = with_second_check();
    let report = carried(&previous, &[(CHECK, failing()), (CHECK_B, failing())]);
    let trails = BTreeMap::from([(
        id(CHECK),
        trail(
            &[(ENQUEUE, 5)],
            &[],
            6,
            mismatch(
                2,
                "WaitingQueue.__init__",
                returns(true),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        ),
    )]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    let Finding::BehaviorChanged { claim, checks } = &blocked.findings[0] else {
        panic!(
            "the direct check is a behavior_changed finding: {:?}",
            blocked.findings
        );
    };
    assert_eq!(claim, &id(FULL));
    assert_eq!(
        checks.iter().map(|c| c.check.clone()).collect::<Vec<_>>(),
        vec![id(CHECK_B)]
    );
    assert!(matches!(blocked.findings[1], Finding::StepChanged { .. }));
    assert_eq!(blocked.unchecked[0].checks[0].check, id(CHECK));
}

#[test]
fn a_group_shows_the_check_whose_first_mismatch_is_at_the_lowest_position() {
    // Two blocked checks with one cause. The first check has the lower identifier, but the second one breaks earlier in its
    // run, so the group's check is the second: the position decides before the identifier does.
    let previous = with_second_check();
    let report = carried(&previous, &[(CHECK, failing()), (CHECK_B, failing())]);
    let constructor = |position: usize| {
        trail(
            &[(ENQUEUE, 5)],
            &[],
            6,
            mismatch(
                position,
                "WaitingQueue.__init__",
                returns(true),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        )
    };
    let trails = BTreeMap::from([(id(CHECK), constructor(4)), (id(CHECK_B), constructor(2))]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    let [Finding::StepChanged { check, claims, .. }] = blocked.findings.as_slice() else {
        panic!("one step_changed finding, got {:?}", blocked.findings);
    };
    assert_eq!(
        check,
        &id(CHECK_B),
        "the lowest position is shown, and not the lowest identifier"
    );
    assert_eq!(claims, &vec![id(FULL)]);
}

#[test]
fn a_tie_at_one_position_shows_the_check_with_the_lowest_identifier() {
    // Two blocked checks with one cause that break at the same position: the identifier decides.
    let previous = with_second_check();
    let report = carried(&previous, &[(CHECK, failing()), (CHECK_B, failing())]);
    let constructor = || {
        trail(
            &[(ENQUEUE, 5)],
            &[],
            6,
            mismatch(
                2,
                "WaitingQueue.__init__",
                returns(true),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        )
    };
    let trails = BTreeMap::from([(id(CHECK_B), constructor()), (id(CHECK), constructor())]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    let [Finding::StepChanged { check, claims, .. }] = blocked.findings.as_slice() else {
        panic!("one step_changed finding, got {:?}", blocked.findings);
    };
    assert_eq!(
        check,
        &id(CHECK),
        "the lowest identifier is shown when the positions tie"
    );
    assert_eq!(claims, &vec![id(FULL)]);
}

#[test]
fn two_causes_give_two_findings_and_two_unchecked_entries() {
    let previous = with_second_check();
    let report = carried(&previous, &[(CHECK, failing()), (CHECK_B, failing())]);
    let trails = BTreeMap::from([
        (
            id(CHECK),
            trail(
                &[(ENQUEUE, 5)],
                &[],
                6,
                mismatch(
                    2,
                    "WaitingQueue.__init__",
                    returns(true),
                    0,
                    raised("ValueError", &[]),
                    Observed::Clean,
                ),
            ),
        ),
        (
            id(CHECK_B),
            trail(
                &[(ENQUEUE, 5)],
                &[],
                6,
                mismatch(
                    3,
                    "WaitingQueue.fill",
                    returns(false),
                    1,
                    CallOutcome::Returned,
                    Observed::Mismatched,
                ),
            ),
        ),
    ]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    let steps: Vec<&Finding> = blocked
        .findings
        .iter()
        .filter(|f| matches!(f, Finding::StepChanged { .. }))
        .collect();
    assert_eq!(steps.len(), 2, "{:?}", blocked.findings);
    assert_eq!(blocked.unchecked.len(), 2);
    assert!(blocked.unchecked[0].cause < blocked.unchecked[1].cause);
}

#[test]
fn no_trail_is_direct_so_an_unreadable_log_gives_the_findings_of_carry_findings() {
    let previous = fixture_values();
    let report = carried(&previous, &[(CHECK, failing())]);
    let plain = carry_findings(&network_of(&previous), &report).expect("findings");
    let blocked =
        blocked_findings(&network_of(&previous), &report, &BTreeMap::new()).expect("findings");
    assert_eq!(blocked.findings, plain);
    assert!(blocked.unchecked.is_empty());
    assert!(matches!(plain[0], Finding::BehaviorChanged { .. }));
}

#[test]
fn a_harmless_change_gives_neither_a_finding_nor_an_unchecked_check() {
    let previous = fixture_values();
    let report = carried(&previous, &[(CHECK, passing())]);
    let trails = BTreeMap::from([(
        id(CHECK),
        trail(
            &[(ENQUEUE, 5)],
            &[],
            6,
            mismatch(
                2,
                "WaitingQueue.__init__",
                returns(true),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        ),
    )]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    assert!(blocked.findings.is_empty());
    assert!(blocked.unchecked.is_empty());
}

#[test]
fn a_cause_is_its_operation_change_and_exception() {
    let t = trail(
        &[(ENQUEUE, 5)],
        &[],
        6,
        mismatch(
            2,
            "WaitingQueue.enqueue",
            returns(false),
            0,
            raised("ValueError", &[]),
            Observed::Clean,
        ),
    );
    assert_eq!(
        hypertrial_decision::cause_of(&t),
        Cause {
            operation: "WaitingQueue.enqueue".to_owned(),
            change: Change::Raised,
            exception: Some("ValueError".to_owned()),
        }
    );
}

#[test]
fn a_check_is_blocked_only_for_the_subject_whose_turn_it_breaks() {
    // The subject of one claim was entered at the base before the mismatch. The subject of another claim, the class whose
    // members are entered only after it, is blocked, because a member counts as the subject.
    let t = trail(
        &[(ENQUEUE, 1)],
        &[],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert!(!is_blocked(&t, ENQUEUE));
    assert!(!is_blocked(&t, WAITING_QUEUE));
    let later = trail(
        &[(DEQUEUE, 4)],
        &[],
        6,
        mismatch(
            2,
            SET_UP,
            returns(false),
            1,
            CallOutcome::Returned,
            Observed::Mismatched,
        ),
    );
    assert!(is_blocked(&later, DEQUEUE));
    assert!(is_blocked(&later, WAITING_QUEUE));
    assert!(!is_blocked(&later, "waiting_queue.Other"));
}

/// The fixture's changed claim, carried with its basis as given. When `held` is set, the claim is inferred and has no succeeds
/// edge, so it was inferred at the revision the report is judged at, and the V2-004 gate holds it back.
fn gated_report(stated: bool, held: bool) -> CarryoverReport {
    let mut previous = fixture_values();
    if !stated {
        edit(&mut previous, FULL, |claim| {
            claim["basis"] = json!("inferred")
        });
    }
    let current = next_revision(&previous);
    if held {
        // The base says the claim succeeds one at the judged revision, so it was inferred there. The current network is
        // built first: `next_revision` would move this edge to the new revision.
        let judged = value_of(&current, FULL);
        let digest = Record::from_value(&judged)
            .expect("a claim")
            .digest()
            .expect("a digest");
        previous.push(json!({
            "type": "succeeds",
            "id": "succeeds-claim-full-rejects-held",
            "revision": REV,
            "provenance": "engine",
            "from": FULL,
            "to": FULL,
            "to_revision": NEW_REV,
            "to_digest": serde_json::to_value(digest).expect("a digest"),
            "match": "same_subject"
        }));
    }
    let facts = RevisionFacts::new(
        revision(REV),
        revision(NEW_REV),
        symbols(&[ENQUEUE, DEQUEUE, WAITING_QUEUE]),
        runs(&[(CHECK, failing())]),
    );
    carry_over(
        &network_of(&previous),
        &network_of(&current),
        &same_symbols(REV, NEW_REV),
        &facts,
    )
    .expect("carried")
}

fn enqueue_breaks_at_construction() -> BTreeMap<RecordId, Trail> {
    BTreeMap::from([(
        id(CHECK),
        trail(
            &[(ENQUEUE, 5)],
            &[],
            6,
            mismatch(
                2,
                "WaitingQueue.__init__",
                returns(true),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        ),
    )])
}

#[test]
fn a_claim_the_gate_holds_back_is_listed_nowhere() {
    let previous = fixture_values();
    let report = gated_report(false, true);
    let blocked = blocked_findings(
        &network_of(&previous),
        &report,
        &enqueue_breaks_at_construction(),
    )
    .expect("findings");
    assert!(blocked.findings.is_empty(), "{:?}", blocked.findings);
    assert!(blocked.unchecked.is_empty(), "{:?}", blocked.unchecked);
}

#[test]
fn the_same_break_of_a_claim_the_gate_does_not_hold_back_is_reported() {
    // The control: the claim is stated, so the gate does not hold it back, and its blocked check is reported.
    let previous = fixture_values();
    let report = gated_report(true, false);
    let blocked = blocked_findings(
        &network_of(&previous),
        &report,
        &enqueue_breaks_at_construction(),
    )
    .expect("findings");
    assert!(matches!(
        blocked.findings.as_slice(),
        [Finding::StepChanged { .. }]
    ));
    assert_eq!(blocked.unchecked.len(), 1);
}

#[test]
fn one_check_blocked_for_one_claim_and_direct_for_another_gives_one_of_each_kind() {
    // The check discharges an obligation of a claim about the dequeue as well as of FULL, about the enqueue. Its break is
    // direct for the dequeue claim, whose subject the base entered before the mismatch, and blocked for FULL, whose subject
    // the base entered after it. A check that is direct for some claim gives no step_changed.
    const DEQUEUE_CLAIM: &str = "claim-dequeue-rejects";
    const DEQUEUE_OBLIGATION: &str = "obligation-dequeue-unchanged";
    // The copies are about the dequeue: their subject and sentences name it.
    let about_dequeue = |value: Value| -> Value {
        serde_json::from_str(&value.to_string().replace("enqueue", "dequeue")).expect("a record")
    };
    let mut previous = fixture_values();
    let mut claim = about_dequeue(value_of(&previous, FULL));
    claim["id"] = json!(DEQUEUE_CLAIM);
    previous.push(claim);
    let mut obligation = about_dequeue(value_of(&previous, OBLIGATION));
    obligation["id"] = json!(DEQUEUE_OBLIGATION);
    previous.push(obligation);
    let mut derives = value_of(&previous, "edge-full-derives-size");
    derives["id"] = json!("edge-dequeue-derives");
    derives["from"] = json!(DEQUEUE_CLAIM);
    derives["to"] = json!(DEQUEUE_OBLIGATION);
    previous.push(derives);
    let mut discharges = value_of(&previous, "edge-check-discharges-size");
    discharges["id"] = json!("edge-check-discharges-dequeue");
    discharges["to"] = json!(DEQUEUE_OBLIGATION);
    previous.push(discharges);
    let report = carried(&previous, &[(CHECK, failing())]);
    let trails = BTreeMap::from([(
        id(CHECK),
        trail(
            &[(DEQUEUE, 1), (ENQUEUE, 5)],
            &[],
            6,
            mismatch(
                2,
                "WaitingQueue.enqueue",
                returns(false),
                0,
                raised("ValueError", &[]),
                Observed::Clean,
            ),
        ),
    )]);
    let blocked = blocked_findings(&network_of(&previous), &report, &trails).expect("findings");
    assert_eq!(
        blocked.findings,
        vec![
            Finding::BehaviorChanged {
                claim: id(DEQUEUE_CLAIM),
                checks: vec![ChangedCheck {
                    check: id(CHECK),
                    obligation: id(DEQUEUE_OBLIGATION),
                }],
            },
            Finding::StepChanged {
                cause: Cause {
                    operation: "WaitingQueue.enqueue".to_owned(),
                    change: Change::Raised,
                    exception: Some("ValueError".to_owned()),
                },
                check: id(CHECK),
                claims: vec![id(FULL)],
            },
        ]
    );
    assert_eq!(blocked.unchecked.len(), 1);
    assert_eq!(blocked.unchecked[0].claim, id(FULL));
    assert_eq!(blocked.unchecked[0].checks[0].check, id(CHECK));
    let Finding::StepChanged { cause, .. } = &blocked.findings[1] else {
        panic!("a step_changed finding is second");
    };
    assert_eq!(
        cause, &blocked.unchecked[0].cause,
        "each unchecked entry has its step_changed"
    );
}

// Rule A within one step (O108): the call comes before the observations, so a base that entered the subject at the
// mismatch itself still gives A when the subject is a property that the step reads.

const CAP: &str = "waiting_queue.WaitingQueue.capacity";
const CTOR: &str = "waiting_queue.WaitingQueue.__init__";

/// The first mismatch of a constructor step that raises at position 0, with the properties its observations read.
fn constructor_raises(reads: &[&str]) -> Mismatch {
    Mismatch {
        reads: reads.iter().map(|read| (*read).to_owned()).collect(),
        ..mismatch(
            0,
            CTOR,
            returns(true),
            1,
            raised("ValueError", &[]),
            Observed::Clean,
        )
    }
}

#[test]
fn a_property_read_in_its_own_constructor_step_that_now_raises_blocks_its_claim() {
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0)],
        3,
        constructor_raises(&[CAP]),
    );
    assert_eq!(blocker(&t, CAP), Some(Blocker::A));
}

#[test]
fn an_inherited_property_read_as_the_derived_class_blocks_the_base_claim_on_it() {
    // `D(2)` reads `D.size`, which `Q` defines: the observation names the derived attribute and the definition it reaches.
    let t = trail(
        &[("pkg.D.__init__", 0), ("pkg.Q.size", 0)],
        &[("pkg.D.__init__", 0)],
        3,
        Mismatch {
            reads: vec!["pkg.D.size".to_owned(), "pkg.Q.size".to_owned()],
            ..mismatch(
                0,
                "pkg.D.__init__",
                returns(true),
                1,
                raised("ValueError", &[]),
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, "pkg.Q.size"), Some(Blocker::A));
}

#[test]
fn the_class_and_the_constructor_as_subjects_stay_direct() {
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0)],
        3,
        constructor_raises(&[CAP]),
    );
    assert_eq!(blocker(&t, WAITING_QUEUE), None);
    assert_eq!(blocker(&t, CTOR), None);
}

#[test]
fn a_class_whose_derived_constructor_is_the_call_stays_direct_for_its_base_class() {
    let t = trail(
        &[("pkg.Q.__init__", 0), ("pkg.Q.size", 0)],
        &[("pkg.D.__init__", 0)],
        3,
        Mismatch {
            reads: vec!["pkg.D.size".to_owned(), "pkg.Q.size".to_owned()],
            ..mismatch(
                0,
                "pkg.D.__init__",
                returns(true),
                1,
                raised("ValueError", &[]),
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, "pkg.Q"), None);
}

#[test]
fn an_assignment_that_finds_the_property_gone_is_direct() {
    // `Q.cap = 3` in the step, and the changed revision has no property to set: the call is missing. The property may be the
    // thing that is gone, so the step does not show that the claim was untested.
    let t = trail(
        &[("pkg.Q.cap", 0)],
        &[],
        2,
        Mismatch {
            reads: vec!["pkg.Q.cap".to_owned()],
            assignment: true,
            ..mismatch(
                0,
                "WaitingQueue.cap",
                returns(true),
                1,
                CallOutcome::Missing,
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, "pkg.Q.cap"), None);
}

#[test]
fn an_assignment_that_raises_for_the_property_is_direct() {
    // Only the setter was removed, so the assignment raises: the property is what the step set, and the step does not
    // show that the claim was untested.
    let t = trail(
        &[("pkg.Q.cap", 0)],
        &[],
        2,
        Mismatch {
            reads: vec!["pkg.Q.cap".to_owned()],
            assignment: true,
            ..mismatch(
                0,
                "WaitingQueue.cap",
                returns(true),
                1,
                raised("AttributeError", &[]),
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, "pkg.Q.cap"), None);
}

#[test]
fn a_raise_whose_reading_of_the_property_mismatches_is_direct() {
    // `put` raises because it reads `size`, which the change removed: the reading is taken and mismatches with a missing
    // outcome, and the property is never entered. The property is what broke, so the step does not block its claim.
    let t = trail(
        &[("pkg.Q.size", 0)],
        &[],
        2,
        Mismatch {
            reads: vec!["pkg.Q.size".to_owned()],
            ..mismatch(
                0,
                "Q.put",
                returns(false),
                1,
                raised("AttributeError", &[]),
                Observed::Mismatched,
            )
        },
    );
    assert_eq!(blocker(&t, "pkg.Q.size"), None);
}

#[test]
fn a_constructor_that_raises_with_its_readings_skipped_still_blocks_its_claim() {
    // The instance is absent after the raise, so the reading of the property is skipped: no observation mismatched, and the
    // raise before the entry blocks the claim on the property.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[],
        3,
        Mismatch {
            reads: vec![CAP.to_owned()],
            ..mismatch(
                0,
                CTOR,
                returns(false),
                1,
                raised("ValueError", &[]),
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, CAP), Some(Blocker::A));
}

#[test]
fn a_missing_call_that_reads_the_property_is_direct() {
    // A call whose saved value is gone may be the property itself, named through a second spelling or a saved field.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0)],
        3,
        Mismatch {
            reads: vec![CAP.to_owned()],
            ..mismatch(
                0,
                CTOR,
                returns(true),
                1,
                CallOutcome::Missing,
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, CAP), None);
}

#[test]
fn a_constructor_that_returns_with_a_wrong_or_missing_reading_stays_direct() {
    // The constructor returned, and the reading of the property was wrong or absent: the change is a reading, not a break.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0), (CAP, 0)],
        3,
        Mismatch {
            reads: vec![CAP.to_owned()],
            ..mismatch(
                0,
                CTOR,
                returns(true),
                1,
                CallOutcome::Returned,
                Observed::Mismatched,
            )
        },
    );
    assert_eq!(blocker(&t, CAP), None);
}

#[test]
fn a_getter_that_now_raises_inside_the_constructor_is_direct() {
    // The changed run entered the property at the mismatch, so the subject was reached in time.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0), (CAP, 0)],
        3,
        constructor_raises(&[CAP]),
    );
    assert_eq!(blocker(&t, CAP), None);
}

#[test]
fn a_getter_that_now_raises_in_the_reading_is_direct() {
    // The constructor returned and the reading raised: the change is a reading, which is never rule A.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0)],
        3,
        Mismatch {
            reads: vec![CAP.to_owned()],
            ..mismatch(
                0,
                CTOR,
                returns(true),
                1,
                CallOutcome::Returned,
                Observed::Mismatched,
            )
        },
    );
    assert_eq!(blocker(&t, CAP), None);
}

#[test]
fn a_base_entry_before_the_mismatch_stays_direct_and_one_after_it_is_blocked() {
    let before = trail(
        &[(CAP, 0)],
        &[(CTOR, 1)],
        3,
        Mismatch {
            position: 1,
            ..constructor_raises(&[CAP])
        },
    );
    assert_eq!(blocker(&before, CAP), None);
    let after = trail(
        &[(CAP, 2)],
        &[(CTOR, 1)],
        3,
        Mismatch {
            position: 1,
            ..constructor_raises(&[CAP])
        },
    );
    assert_eq!(blocker(&after, CAP), Some(Blocker::A));
}

#[test]
fn a_changed_run_that_entered_the_property_at_or_before_the_mismatch_stays_direct() {
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CAP, 0)],
        3,
        constructor_raises(&[CAP]),
    );
    assert_eq!(blocker(&t, CAP), None);
}

#[test]
fn the_same_break_blocks_the_property_claim_and_leaves_the_class_claim_direct() {
    // One check, two claims: the property's is blocked by the step that reads it, the class's is direct.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0)],
        3,
        constructor_raises(&[CAP]),
    );
    assert_eq!(blocker(&t, CAP), Some(Blocker::A));
    assert_eq!(blocker(&t, WAITING_QUEUE), None);
}

#[test]
fn a_constructor_that_sets_a_property_through_a_setter_is_listed_when_it_raises() {
    // The limit (O108): the setter's property is what the constructor entered, so its claim is blocked by the constructor,
    // and the finding reports the constructor. Pinned here so that the limit is visible.
    let t = trail(
        &[(CTOR, 0), (CAP, 0)],
        &[(CTOR, 0)],
        3,
        constructor_raises(&[CAP]),
    );
    assert_eq!(blocker(&t, CAP), Some(Blocker::A));
}

#[test]
fn a_call_that_names_the_subject_is_direct_even_when_it_reads_it() {
    // The subject is a property and the step reads it, but the call is the property itself: the call names the subject.
    let t = trail(
        &[(CAP, 0)],
        &[],
        3,
        Mismatch {
            reads: vec![CAP.to_owned()],
            ..mismatch(
                0,
                CAP,
                returns(true),
                1,
                raised("ValueError", &[]),
                Observed::Clean,
            )
        },
    );
    assert_eq!(blocker(&t, CAP), None);
}

#[test]
fn a_raise_that_is_not_as_expected_blocks_the_property_claim_and_a_raise_that_is_as_expected_does_not()
 {
    // A constructor that should return and raises (`raised`), and one that should raise `ValueError` and raises `KeyError`
    // (`other_exception`), both block. One that raises the expected `ValueError` is a reading, so it stays direct.
    let cases = [
        (returns(true), raised("ValueError", &[]), Some(Blocker::A)),
        (
            Expect::Raises("ValueError".to_owned()),
            raised("KeyError", &[]),
            Some(Blocker::A),
        ),
        (
            Expect::Raises("ValueError".to_owned()),
            raised("ValueError", &["ValueError"]),
            None,
        ),
    ];
    for (expect, call, expected) in cases {
        let t = trail(
            &[(CTOR, 0), (CAP, 0)],
            &[(CTOR, 0)],
            3,
            Mismatch {
                reads: vec![CAP.to_owned()],
                ..mismatch(0, CTOR, expect, 1, call.clone(), Observed::Clean)
            },
        );
        assert_eq!(blocker(&t, CAP), expected, "{call:?}");
    }
}
