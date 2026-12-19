//! Carry-over and claim identity on the waiting-queue fixture: the classes, the partition, the `succeeds` edges, and the
//! proposed match of an orphan.

mod support;

use hypertrial_contracts::{
    Digest, Network, Provenance, Record, RecordId, Revision, RunOutcome, SuccessMatch, Symbol,
};
use hypertrial_decision::{
    CarryClass, CarryoverReport, CheckFacts, DecisionError, MatchFailure, MatchJudgement,
    ProposedMatch, RevisionFacts, carry_over,
};
use proptest::prelude::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use support::{ENQUEUE, NEW_REV, REV, WAITING_QUEUE, fixture_values, id, network_of, symbol};

const CLAIM: &str = "claim-full-rejects";
const BOUNDED: &str = "claim-size-bounded";
const BOTH: &[&str] = &[ENQUEUE, WAITING_QUEUE];
const CHECK: &str = "check-full-enqueue";

/// One row of the table: the resolving subjects, the check's outcomes as (old, new), and the expected classes of the two
/// claims.
type ClassCase = (
    &'static str,
    &'static [&'static str],
    Option<(RunOutcome, Option<RunOutcome>)>,
    CarryClass,
    CarryClass,
);

fn facts(resolving: &[&str], check: Option<(RunOutcome, Option<RunOutcome>)>) -> RevisionFacts {
    let mut checks = BTreeMap::new();
    if let Some((old_outcome, new_outcome)) = check {
        checks.insert(
            id(CHECK),
            CheckFacts {
                old_outcome,
                new_outcome,
            },
        );
    }
    RevisionFacts {
        revision: Revision::new(NEW_REV).expect("revision"),
        resolving: resolving
            .iter()
            .map(|text| symbol(text))
            .collect::<BTreeSet<Symbol>>(),
        checks,
    }
}

fn fixture() -> Network {
    network_of(&fixture_values())
}

fn class_of<'a>(report: &'a CarryoverReport, claim: &str) -> &'a CarryClass {
    report
        .get(&id(claim))
        .unwrap_or_else(|| panic!("{claim} is classified"))
        .class()
}

#[test]
fn every_way_a_claim_is_carried_changed_or_orphaned() {
    use RunOutcome::{Failed, Passed};
    // (name, resolving subjects, check outcomes as (old, new), class of the full-rejects claim, class of the bounded one)
    let table: Vec<ClassCase> = vec![
        (
            "a no-op change carries every claim",
            BOTH,
            Some((Passed, Some(Passed))),
            CarryClass::Carried,
            CarryClass::Carried,
        ),
        (
            "a check that passed and now fails is Behavior Changed",
            BOTH,
            Some((Passed, Some(Failed))),
            CarryClass::BehaviorChanged {
                checks: vec![id(CHECK)],
            },
            CarryClass::Carried,
        ),
        (
            "a check that failed before and fails now is not a change",
            BOTH,
            Some((Failed, Some(Failed))),
            CarryClass::Carried,
            CarryClass::Carried,
        ),
        (
            "an error now is not a failure",
            BOTH,
            Some((Passed, Some(RunOutcome::Error))),
            CarryClass::Carried,
            CarryClass::Carried,
        ),
        (
            "an error before is not a pass",
            BOTH,
            Some((RunOutcome::Error, Some(Failed))),
            CarryClass::Carried,
            CarryClass::Carried,
        ),
        (
            "a check that no longer runs orphans its claim",
            BOTH,
            Some((Passed, None)),
            CarryClass::Orphaned {
                subject_resolves: true,
                unrun_checks: vec![id(CHECK)],
            },
            CarryClass::Carried,
        ),
        (
            "a subject that no longer resolves orphans its claims",
            &[WAITING_QUEUE],
            Some((Passed, Some(Passed))),
            CarryClass::Orphaned {
                subject_resolves: false,
                unrun_checks: vec![],
            },
            CarryClass::Carried,
        ),
        (
            "a subject and a check both gone",
            &[WAITING_QUEUE],
            Some((Passed, None)),
            CarryClass::Orphaned {
                subject_resolves: false,
                unrun_checks: vec![id(CHECK)],
            },
            CarryClass::Carried,
        ),
    ];
    for (name, resolving, check, full, bounded) in table {
        let report = carry_over(&fixture(), &facts(resolving, check)).expect("valid facts");
        assert_eq!(class_of(&report, CLAIM), &full, "{name}: {CLAIM}");
        assert_eq!(class_of(&report, BOUNDED), &bounded, "{name}: {BOUNDED}");
    }
}

#[test]
fn a_claim_with_no_check_is_carried_when_its_subject_resolves() {
    // The bounded claim has no obligation and no check. Nothing can fail, so its subject alone decides.
    let report = carry_over(
        &fixture(),
        &facts(
            &[WAITING_QUEUE],
            Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
        ),
    )
    .expect("the facts");
    assert_eq!(class_of(&report, BOUNDED), &CarryClass::Carried);
}

/// The expected class of each claim, written from the rule in the README and not from the carry-over code.
fn partition_oracle(
    resolving: &BTreeSet<&str>,
    (old, new): (RunOutcome, Option<RunOutcome>),
) -> BTreeMap<&'static str, CarryClass> {
    let enqueue_resolves = resolving.contains(ENQUEUE);
    let full = match new {
        None => CarryClass::Orphaned {
            subject_resolves: enqueue_resolves,
            unrun_checks: vec![id(CHECK)],
        },
        Some(_) if !enqueue_resolves => CarryClass::Orphaned {
            subject_resolves: false,
            unrun_checks: vec![],
        },
        Some(RunOutcome::Failed) if old == RunOutcome::Passed => CarryClass::BehaviorChanged {
            checks: vec![id(CHECK)],
        },
        Some(_) => CarryClass::Carried,
    };
    let bounded = if resolving.contains(WAITING_QUEUE) {
        CarryClass::Carried
    } else {
        CarryClass::Orphaned {
            subject_resolves: false,
            unrun_checks: vec![],
        }
    };
    BTreeMap::from([(CLAIM, full), (BOUNDED, bounded)])
}

fn outcome_choices() -> impl Strategy<Value = Option<RunOutcome>> {
    prop::sample::select(vec![
        None,
        Some(RunOutcome::Passed),
        Some(RunOutcome::Failed),
        Some(RunOutcome::Error),
    ])
}

proptest! {
    #[test]
    fn every_previous_claim_is_in_exactly_one_class_and_the_class_follows_the_facts(
        enqueue_resolves in any::<bool>(),
        bounded_resolves in any::<bool>(),
        old in prop::sample::select(vec![RunOutcome::Passed, RunOutcome::Failed, RunOutcome::Error]),
        new in outcome_choices(),
    ) {
        let mut resolving = BTreeSet::new();
        if enqueue_resolves { resolving.insert(ENQUEUE); }
        if bounded_resolves { resolving.insert(WAITING_QUEUE); }
        let facts = RevisionFacts {
            revision: Revision::new(NEW_REV).expect("revision"),
            resolving: resolving.iter().map(|text| symbol(text)).collect(),
            checks: BTreeMap::from([(id(CHECK), CheckFacts { old_outcome: old, new_outcome: new })]),
        };
        let report = carry_over(&fixture(), &facts).expect("valid facts");

        // Every previous claim, exactly once: the report's keys are the previous network's claims.
        let claims: BTreeSet<RecordId> = report.claims().map(|(claim, _)| claim.clone()).collect();
        let expected_claims: BTreeSet<RecordId> = [id(CLAIM), id(BOUNDED)].into_iter().collect();
        prop_assert_eq!(claims, expected_claims);

        let expected = partition_oracle(&resolving, (old, new));
        for (claim, class) in &expected {
            prop_assert_eq!(class_of(&report, claim), class, "{}", claim);
        }
    }
}

#[test]
fn the_succeeds_edges_of_a_no_op_change_form_a_valid_network_at_the_new_revision() {
    let report = carry_over(
        &fixture(),
        &facts(
            &[ENQUEUE, WAITING_QUEUE],
            Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
        ),
    )
    .expect("valid facts");
    let edge_ids: BTreeMap<RecordId, RecordId> = [
        (id(CLAIM), id("edge-succeeds-full")),
        (id(BOUNDED), id("edge-succeeds-bounded")),
    ]
    .into_iter()
    .collect();
    let edges = report
        .succeeds(&edge_ids)
        .expect("edges for every carried claim");
    assert_eq!(edges.len(), 2);
    for edge in &edges {
        assert_eq!(edge.match_kind, SuccessMatch::SameSubject);
        assert_eq!(edge.from, edge.to, "the carried claim keeps its identifier");
        assert_eq!(edge.to_revision.as_str(), REV);
        assert_eq!(edge.common.revision.as_str(), NEW_REV);
    }

    // The new network: every fixture record at the new revision, plus the edges. The contracts crate validates it.
    let mut records: Vec<Record> = fixture_values()
        .into_iter()
        .map(|mut value| {
            value["revision"] = json!(NEW_REV);
            Record::from_value(&value).expect("the record at the new revision is valid")
        })
        .collect();
    records.extend(edges.into_iter().map(Record::Succeeds));
    let network = Network::new(records).expect("the new network validates");
    assert_eq!(network.record_count(), 17);
}

#[test]
fn an_orphan_is_not_given_a_succeeds_edge_and_a_missing_edge_id_is_refused() {
    let report = carry_over(
        &fixture(),
        &facts(
            &[WAITING_QUEUE],
            Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
        ),
    )
    .expect("valid facts");
    // The full-rejects claim is an orphan here, so only the bounded claim needs an edge.
    let only_bounded: BTreeMap<RecordId, RecordId> = [(id(BOUNDED), id("edge-succeeds-bounded"))]
        .into_iter()
        .collect();
    let edges = report
        .succeeds(&only_bounded)
        .expect("the orphan needs no edge");
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].from.id(), &id(BOUNDED));

    let none = BTreeMap::new();
    assert_eq!(
        report.succeeds(&none),
        Err(DecisionError::MissingEdgeId(id(BOUNDED)))
    );
}

#[test]
fn facts_must_cover_exactly_the_previous_checks_and_name_a_new_revision() {
    let network = fixture();
    assert_eq!(
        carry_over(&network, &facts(&[ENQUEUE], None)),
        Err(DecisionError::MissingCheckFacts(id(CHECK)))
    );
    let mut extra = facts(
        &[ENQUEUE],
        Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
    );
    extra.checks.insert(
        id("check-extra"),
        CheckFacts {
            old_outcome: RunOutcome::Passed,
            new_outcome: None,
        },
    );
    assert_eq!(
        carry_over(&network, &extra),
        Err(DecisionError::UnknownCheckFacts(id("check-extra")))
    );
    let mut same = facts(
        &[ENQUEUE],
        Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
    );
    same.revision = Revision::new(REV).expect("revision");
    assert_eq!(
        carry_over(&network, &same),
        Err(DecisionError::SameRevision(
            Revision::new(REV).expect("revision")
        ))
    );
}

fn orphaned_report() -> CarryoverReport {
    // The enqueue subject is gone, so the full-rejects claim is an orphan; the bounded claim is carried.
    carry_over(
        &fixture(),
        &facts(
            &[WAITING_QUEUE],
            Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
        ),
    )
    .expect("valid facts")
}

fn proposal(runs: &[(&str, Option<RunOutcome>)]) -> ProposedMatch {
    ProposedMatch {
        edge: id("edge-proposed-full"),
        new_claim: id("claim-new-enqueue"),
        provenance: Provenance::Engine,
        runs_on_new_subject: runs
            .iter()
            .map(|(check, outcome)| (id(check), *outcome))
            .collect(),
    }
}

#[test]
fn a_proposed_match_counts_only_when_its_checks_pass_or_fail_identically_on_the_new_subject() {
    use RunOutcome::{Error, Failed, Passed};
    let report = orphaned_report();
    let orphan = id(CLAIM);
    // (name, runs on the new subject, expected judgement)
    let table: Vec<(&str, Option<RunOutcome>, MatchJudgement)> = vec![
        (
            "the same outcome counts",
            Some(Passed),
            MatchJudgement::Counts(Box::new(
                hypertrial_contracts::Succeeds::new(
                    hypertrial_contracts::Common {
                        id: id("edge-proposed-full"),
                        revision: Revision::new(NEW_REV).expect("revision"),
                        provenance: Provenance::Engine,
                    },
                    hypertrial_contracts::ClaimRef::new(id("claim-new-enqueue")),
                    hypertrial_contracts::ClaimRef::new(orphan.clone()),
                    Revision::new(REV).expect("revision"),
                    digest_of(&orphan),
                    SuccessMatch::Proposed,
                )
                .expect("the edge"),
            )),
        ),
        (
            "a different outcome does not count",
            Some(Failed),
            MatchJudgement::DoesNotCount(vec![MatchFailure::OutcomeDiffers {
                check: id(CHECK),
                old: Passed,
                new: Failed,
            }]),
        ),
        (
            "a check that does not run does not count",
            None,
            MatchJudgement::DoesNotCount(vec![MatchFailure::DidNotRun { check: id(CHECK) }]),
        ),
        (
            "an error on the new subject is inconclusive",
            Some(Error),
            MatchJudgement::DoesNotCount(vec![MatchFailure::Inconclusive { check: id(CHECK) }]),
        ),
    ];
    for (name, outcome, expected) in table {
        let judgement = report
            .judge_proposed_match(&orphan, &proposal(&[(CHECK, outcome)]))
            .expect("the proposal is well formed");
        assert_eq!(judgement, expected, "{name}");
    }
}

fn digest_of(claim: &RecordId) -> Digest {
    let values = fixture_values();
    let value = support::value_of(&values, claim.as_str());
    Record::from_value(&value)
        .expect("valid")
        .digest()
        .expect("digest")
}

#[test]
fn a_proposal_for_an_orphan_with_no_check_does_not_count() {
    // The bounded claim has no check. Once its subject is gone it is an orphan with nothing to compare.
    let report = carry_over(
        &fixture(),
        &facts(
            &[ENQUEUE],
            Some((RunOutcome::Passed, Some(RunOutcome::Passed))),
        ),
    )
    .expect("valid facts");
    let judgement = report
        .judge_proposed_match(
            &id(BOUNDED),
            &ProposedMatch {
                edge: id("edge-proposed-bounded"),
                new_claim: id("claim-new-bounded"),
                provenance: Provenance::Engine,
                runs_on_new_subject: BTreeMap::new(),
            },
        )
        .expect("well formed");
    assert_eq!(
        judgement,
        MatchJudgement::DoesNotCount(vec![MatchFailure::NoChecks])
    );
}

#[test]
fn a_proposal_is_refused_for_a_carried_claim_an_unknown_claim_or_mismatched_runs() {
    let report = orphaned_report();
    assert_eq!(
        report.judge_proposed_match(&id(BOUNDED), &proposal(&[])),
        Err(DecisionError::NotOrphaned(id(BOUNDED)))
    );
    assert_eq!(
        report.judge_proposed_match(&id("no-such-claim"), &proposal(&[])),
        Err(DecisionError::UnknownRecord(id("no-such-claim")))
    );
    assert_eq!(
        report.judge_proposed_match(
            &id(CLAIM),
            &proposal(&[
                (CHECK, Some(RunOutcome::Passed)),
                ("check-extra", Some(RunOutcome::Passed))
            ])
        ),
        Err(DecisionError::RunsDoNotMatch(id(CLAIM)))
    );
}

#[test]
fn the_old_outcomes_and_digest_are_recorded_for_each_claim() {
    let report = orphaned_report();
    let carry = report.get(&id(CLAIM)).expect("classified");
    assert_eq!(
        carry.old_outcomes().get(&id(CHECK)),
        Some(&RunOutcome::Passed)
    );
    assert_eq!(carry.old_digest(), digest_of(&id(CLAIM)));
    assert_eq!(carry.old_revision().as_str(), REV);
}
