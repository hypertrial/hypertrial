//! Finding kinds and their candidates: Behavior Changed, orphan, gap, proposed missing claim (the search for useless
//! implementations) and the Sources Disagree candidates.

mod support;

use hypertrial_contracts::RunOutcome;
use hypertrial_decision::{
    CheckFacts, Finding, FindingKind, RevisionFacts, SearchRun, SearchVerdict, carry_findings,
    carry_over, gap_findings, judge_search, sources_disagree_candidates, survivor_findings,
};
use hypertrial_evidence::{Changes, evidence};
use serde_json::json;
use std::collections::BTreeMap;
use support::{
    DEQUEUE, ENQUEUE, NEW_REV, REV, WAITING_QUEUE, fixture_network, fixture_values, id,
    model_provenance, network_of, symbols,
};

const CLAIM: &str = "claim-full-rejects";
const CHECK: &str = "check-full-enqueue";
const OBLIGATION: &str = "obligation-size-unchanged";

/// One row of the table: a name, the resolving subjects, the check's new outcome, and the findings expected.
type FindingCase = (
    &'static str,
    &'static [&'static str],
    Option<RunOutcome>,
    Vec<Finding>,
);

fn facts(resolving: &[&str], new_outcome: Option<RunOutcome>) -> RevisionFacts {
    RevisionFacts {
        revision: hypertrial_contracts::Revision::new(NEW_REV).expect("revision"),
        resolving: resolving.iter().map(|text| support::symbol(text)).collect(),
        checks: BTreeMap::from([(
            id(CHECK),
            CheckFacts {
                old_outcome: RunOutcome::Passed,
                new_outcome,
            },
        )]),
    }
}

#[test]
fn carry_findings_name_each_behavior_change_and_each_orphan() {
    // (name, resolving subjects, new outcome, expected findings)
    let table: Vec<FindingCase> = vec![
        (
            "a no-op change raises nothing",
            &[ENQUEUE, WAITING_QUEUE],
            Some(RunOutcome::Passed),
            vec![],
        ),
        (
            "a changed check is Behavior Changed",
            &[ENQUEUE, WAITING_QUEUE],
            Some(RunOutcome::Failed),
            vec![Finding::BehaviorChanged {
                claim: id(CLAIM),
                checks: vec![id(CHECK)],
            }],
        ),
        (
            "a lost subject is an orphan",
            &[WAITING_QUEUE],
            Some(RunOutcome::Passed),
            vec![Finding::Orphan {
                claim: id(CLAIM),
                subject_resolves: false,
                unrun_checks: vec![],
            }],
        ),
    ];
    for (name, resolving, new_outcome, expected) in table {
        let report = carry_over(&fixture_network(), &facts(resolving, new_outcome)).expect("facts");
        assert_eq!(carry_findings(&report), expected, "{name}");
    }
}

#[test]
fn a_gap_finding_names_each_symbol_no_current_trace_reaches() {
    let network = fixture_network();
    let view = evidence(&network, &Changes::default(), &symbols(&[ENQUEUE, DEQUEUE]));
    // Only the unreached symbol is a finding. The structural gap on the bounded claim is listed, not reported.
    assert_eq!(
        gap_findings(&view.gaps),
        vec![Finding::Gap {
            symbol: support::symbol(DEQUEUE)
        }]
    );
    assert!(
        view.gaps.len() > 1,
        "the structural gap is still in the listing"
    );
}

fn runs(claim: &str, implementation: &str, outcomes: &[(&str, RunOutcome)]) -> SearchRun {
    SearchRun {
        implementation: implementation.to_owned(),
        claim: id(claim),
        obligations: outcomes
            .iter()
            .map(|(obligation, outcome)| (id(obligation), *outcome))
            .collect(),
    }
}

#[test]
fn a_degenerate_implementation_survives_only_by_passing_every_obligation() {
    use RunOutcome::{Failed, Passed};
    let network = fixture_network();
    // (implementation, its outcome on the one obligation of claim-full-rejects, verdict)
    let table = [
        ("empty", Passed, SearchVerdict::Survives),
        (
            "constant",
            Failed,
            SearchVerdict::Fails {
                obligations: vec![id(OBLIGATION)],
            },
        ),
        ("identity", Passed, SearchVerdict::Survives),
        ("always-reject", Passed, SearchVerdict::Survives),
        (
            "always-abort",
            Failed,
            SearchVerdict::Fails {
                obligations: vec![id(OBLIGATION)],
            },
        ),
    ];
    let search: Vec<SearchRun> = table
        .iter()
        .map(|(name, outcome, _)| runs(CLAIM, name, &[(OBLIGATION, *outcome)]))
        .collect();
    let judgements = judge_search(&network, &search).expect("the runs cover the obligations");
    for (name, _, expected) in table {
        let judgement = judgements
            .iter()
            .find(|judgement| judgement.implementation == name)
            .expect("each implementation is judged");
        assert_eq!(judgement.verdict, expected, "{name}");
    }
    let survivors = survivor_findings(&judgements);
    assert_eq!(
        survivors,
        vec![
            Finding::ProposedMissingClaim {
                claim: id(CLAIM),
                implementation: "always-reject".to_owned(),
            },
            Finding::ProposedMissingClaim {
                claim: id(CLAIM),
                implementation: "empty".to_owned(),
            },
            Finding::ProposedMissingClaim {
                claim: id(CLAIM),
                implementation: "identity".to_owned(),
            },
        ],
        "the survivors, sorted by implementation"
    );
}

#[test]
fn a_claim_with_no_obligation_is_not_judged_and_bad_runs_are_refused() {
    let network = fixture_network();
    let judged = judge_search(&network, &[runs("claim-size-bounded", "empty", &[])]).expect("runs");
    assert_eq!(judged[0].verdict, SearchVerdict::NotJudged);

    assert_eq!(
        judge_search(
            &network,
            &[
                runs(CLAIM, "empty", &[(OBLIGATION, RunOutcome::Passed)]),
                runs(CLAIM, "empty", &[(OBLIGATION, RunOutcome::Failed)]),
            ]
        ),
        Err(hypertrial_decision::DecisionError::DuplicateRun {
            implementation: "empty".to_owned(),
            claim: id(CLAIM),
        })
    );
    assert_eq!(
        judge_search(&network, &[runs(CLAIM, "empty", &[])]),
        Err(hypertrial_decision::DecisionError::RunsDoNotMatch(id(
            CLAIM
        )))
    );
}

/// The fixture with a second claim on the same subject and condition whose guarantee contradicts the first. Its basis and
/// the source it cites are parameters, so a test can vary the case.
fn contradictory_network(second_basis: &str, second_cites: &str) -> hypertrial_contracts::Network {
    let mut values = fixture_values();
    values.push(json!({
        "type": "source",
        "id": "source-readme-capacity",
        "revision": REV,
        "provenance": "engine",
        "path": "README.md",
        "lines": {"start": 1, "end": 2},
        "role": "doc",
        "content_digest": "0".repeat(64)
    }));
    values.push(json!({
        "type": "claim",
        "id": "claim-readme-accepts",
        "revision": REV,
        "provenance": model_provenance("claude-haiku-5-5", "claim-v1", "call-readme"),
        "subject": ENQUEUE,
        "basis": second_basis,
        "status": "observed",
        "statement": {
            "subject": ENQUEUE,
            "condition": "the queue is full",
            "guarantee": "enqueue accepts the new item"
        },
        "sentence": "waiting_queue.WaitingQueue.enqueue: when the queue is full, enqueue accepts the new item."
    }));
    values.push(json!({
        "type": "cites",
        "id": "edge-readme-cites",
        "revision": REV,
        "provenance": "engine",
        "from": "claim-readme-accepts",
        "to": second_cites
    }));
    network_of(&values)
}

#[test]
fn two_stated_claims_citing_different_documents_are_a_sources_disagree_candidate() {
    let network = contradictory_network("stated", "source-readme-capacity");
    assert_eq!(
        sources_disagree_candidates(&network),
        vec![Finding::SourcesDisagree {
            claims: (id(CLAIM), id("claim-readme-accepts")),
            sources: (id("source-spec-capacity"), id("source-readme-capacity")),
        }]
    );
}

#[test]
fn a_candidate_needs_two_stated_claims_citing_two_different_documents() {
    // (name, network, expected candidates)
    let inferred = contradictory_network("inferred", "source-readme-capacity");
    let same_document = contradictory_network("stated", "source-spec-capacity");
    let fixture = fixture_network();
    let table = [
        ("an inferred claim never raises it", &inferred),
        (
            "the same document on both sides is not a disagreement",
            &same_document,
        ),
        ("the fixture has no such pair", &fixture),
    ];
    for (name, network) in table {
        assert_eq!(sources_disagree_candidates(network), vec![], "{name}");
    }
}

#[test]
fn finding_kinds_follow_their_findings() {
    assert_eq!(
        Finding::Gap {
            symbol: support::symbol(DEQUEUE)
        }
        .kind(),
        FindingKind::Gap
    );
    assert_eq!(
        Finding::Orphan {
            claim: id(CLAIM),
            subject_resolves: true,
            unrun_checks: vec![],
        }
        .kind(),
        FindingKind::Orphan
    );
}
