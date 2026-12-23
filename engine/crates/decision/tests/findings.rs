//! Survivors, the V2-004 gate, and the Sources Disagree candidates.

mod support;

use hypertrial_decision::{
    Candidate, DecisionError, Finding, ImplementationRuns, SearchVerdict, judge_search,
    source_candidates, source_candidates_where, survivor_findings,
};
use serde_json::json;
use std::collections::BTreeMap;
use support::*;

const FULL: &str = "claim-full-rejects";
const CHECK: &str = "check-full-enqueue";

/// The network of the new revision, which the runs of these tests are at.
fn judged() -> hypertrial_contracts::Network {
    network_of(&next_revision(&fixture_values()))
}

fn implementation(name: &str, check_run: hypertrial_contracts::CheckResult) -> ImplementationRuns {
    ImplementationRuns {
        implementation: name.to_owned(),
        results: runs(&[(CHECK, check_run)]),
    }
}

#[test]
fn an_implementation_that_passes_every_counting_check_survives_and_is_a_finding() {
    let network = judged();
    let outcomes =
        judge_search(&network, &[implementation("degenerate", passing())]).expect("judged");
    let full = outcomes
        .iter()
        .find(|outcome| outcome.claim == id(FULL))
        .expect("judged");
    assert_eq!(full.verdict, SearchVerdict::Survives);
    let findings = survivor_findings(&network, &outcomes).expect("findings");
    assert_eq!(
        findings,
        vec![Finding::ProposedMissingClaim {
            claim: id(FULL),
            implementation: "degenerate".to_owned()
        }]
    );
}

#[test]
fn a_run_that_does_not_count_cannot_let_an_implementation_survive() {
    let network = judged();
    let outcomes = judge_search(
        &network,
        &[implementation("unjudged", run("passed", "passed", true))],
    )
    .expect("judged");
    let full = outcomes
        .iter()
        .find(|outcome| outcome.claim == id(FULL))
        .expect("judged");
    assert_eq!(full.verdict, SearchVerdict::Inconclusive);
    assert!(
        survivor_findings(&network, &outcomes)
            .expect("findings")
            .is_empty()
    );
}

#[test]
fn a_failing_run_fails_the_implementation_and_is_not_a_finding() {
    let network = judged();
    let outcomes = judge_search(&network, &[implementation("caught", failing())]).expect("judged");
    let full = outcomes
        .iter()
        .find(|outcome| outcome.claim == id(FULL))
        .expect("judged");
    assert_eq!(full.verdict, SearchVerdict::Fails);
    assert_eq!(full.failing, vec![id(CHECK)]);
    assert!(
        survivor_findings(&network, &outcomes)
            .expect("findings")
            .is_empty()
    );
}

#[test]
fn a_claim_with_no_obligation_is_not_judged_and_raises_nothing() {
    let network = judged();
    let outcomes =
        judge_search(&network, &[implementation("degenerate", passing())]).expect("judged");
    let bounded = outcomes
        .iter()
        .find(|outcome| outcome.claim == id("claim-size-bounded"))
        .expect("judged");
    assert_eq!(bounded.verdict, SearchVerdict::NoObligation);
    let findings = survivor_findings(&network, &outcomes).expect("findings");
    assert!(findings.iter().all(|finding| !matches!(finding, Finding::ProposedMissingClaim { claim, .. } if claim == &id("claim-size-bounded"))));
}

#[test]
fn the_v2_004_gate_holds_back_a_survivor_of_an_inferred_claim_at_its_own_revision() {
    // At its own revision, the claim is inferred at the revision it is judged at, so the gate holds the survivor back.
    let mut values = without_results(&fixture_values());
    at_revision(&mut values, REV);
    edit(&mut values, FULL, |claim| {
        claim["basis"] = json!("inferred")
    });
    let network = network_of(&values);
    let at_rev = ImplementationRuns {
        implementation: "degenerate".to_owned(),
        results: runs(&[(CHECK, run_at("passed", "failed", true, REV))]),
    };
    let outcomes = judge_search(&network, &[at_rev]).expect("judged");
    assert_eq!(
        survivor_findings(&network, &outcomes).expect("findings"),
        Vec::new()
    );
}

#[test]
fn survivor_findings_do_not_depend_on_the_order_of_the_outcomes() {
    let network = judged();
    let runs = [
        implementation("alpha", passing()),
        implementation("beta", passing()),
    ];
    let outcomes = judge_search(&network, &runs).expect("judged");
    let mut reversed = outcomes.clone();
    reversed.reverse();
    assert_eq!(
        survivor_findings(&network, &outcomes).expect("findings"),
        survivor_findings(&network, &reversed).expect("findings")
    );
    let mut swapped = runs.to_vec();
    swapped.reverse();
    assert_eq!(judge_search(&network, &swapped).expect("judged"), outcomes);
}

#[test]
fn a_duplicate_implementation_name_and_an_unknown_check_are_refused() {
    let network = judged();
    let duplicate = judge_search(
        &network,
        &[
            implementation("same", passing()),
            implementation("same", failing()),
        ],
    );
    assert!(
        matches!(duplicate, Err(DecisionError::DuplicateRun(_))),
        "{duplicate:?}"
    );
    let unknown = judge_search(
        &network,
        &[ImplementationRuns {
            implementation: "x".to_owned(),
            results: BTreeMap::from([(id("check-missing"), passing())]),
        }],
    );
    assert!(
        matches!(unknown, Err(DecisionError::UnknownCheck(_))),
        "{unknown:?}"
    );
}

#[test]
fn two_stated_claims_citing_different_documents_are_a_candidate_and_inferred_ones_are_not() {
    let mut values = fixture_values();
    let mut doc = value_of(&values, "source-spec-capacity");
    doc["id"] = json!("source-spec-capacity-b");
    doc["path"] = json!("docs/spec-b.md");
    values.push(doc);
    let mut claim = value_of(&values, FULL);
    claim["id"] = json!("claim-full-rejects-b");
    values.push(claim);
    values.push(json!({
        "type": "cites",
        "id": "edge-full-b-cites-spec",
        "revision": REV,
        "provenance": "engine",
        "from": "claim-full-rejects-b",
        "to": "source-spec-capacity-b"
    }));
    let network = network_of(&values);
    let candidates = source_candidates(&network);
    assert_eq!(
        candidates,
        vec![Candidate::SourcesDisagree {
            subject: symbol(ENQUEUE),
            claims: (id(FULL), id("claim-full-rejects-b")),
            sources: (id("source-spec-capacity"), id("source-spec-capacity-b")),
        }]
    );
    let mut inferred = values.clone();
    edit(&mut inferred, "claim-full-rejects-b", |claim| {
        claim["basis"] = json!("inferred")
    });
    assert!(source_candidates(&network_of(&inferred)).is_empty());
}

#[test]
fn two_stated_claims_prefer_the_pair_of_two_files_over_a_pair_of_one_file() {
    let mut values = fixture_values();
    // The first claim cites two ranges of the spec, and the second claim cites one of them and a decision record. The record
    // sorts after the spec, so the first pair in the order of the sources is two ranges of one file, and the candidate is the
    // next pair, which is two different files. A record that sorted before the spec would make the first pair two files, and
    // the test would not tell the rule apart from a rule that takes the first pair.
    let mut spec = value_of(&values, "source-spec-capacity");
    spec["id"] = json!("source-spec-capacity-b");
    spec["lines"] = json!({"start": 7, "end": 9});
    values.push(spec);
    let mut decision = value_of(&values, "source-spec-capacity");
    decision["id"] = json!("source-zz-decision");
    decision["path"] = json!("docs/decision.md");
    values.push(decision);
    values.push(json!({
        "type": "cites",
        "id": "edge-full-cites-spec-b",
        "revision": REV,
        "provenance": "engine",
        "from": FULL,
        "to": "source-spec-capacity-b"
    }));
    let mut claim = value_of(&values, FULL);
    claim["id"] = json!("claim-full-rejects-b");
    values.push(claim);
    values.push(json!({
        "type": "cites",
        "id": "edge-full-b-cites-spec-b",
        "revision": REV,
        "provenance": "engine",
        "from": "claim-full-rejects-b",
        "to": "source-spec-capacity-b"
    }));
    values.push(json!({
        "type": "cites",
        "id": "edge-full-b-cites-decision",
        "revision": REV,
        "provenance": "engine",
        "from": "claim-full-rejects-b",
        "to": "source-zz-decision"
    }));
    assert_eq!(
        source_candidates(&network_of(&values)),
        vec![Candidate::SourcesDisagree {
            subject: symbol(ENQUEUE),
            claims: (id(FULL), id("claim-full-rejects-b")),
            sources: (id("source-spec-capacity"), id("source-zz-decision")),
        }]
    );
    // When the second claim cites only the spec, every pair of sources is one file, so there is no candidate.
    values.retain(|value| value["id"] != "edge-full-b-cites-decision");
    assert!(source_candidates(&network_of(&values)).is_empty());
}

#[test]
fn source_candidates_where_takes_the_later_pair_of_sources_that_is_kept() {
    // The first pair of the two claims' sources is the spec and the second spec. `keep` refuses that pair, so the pair with the
    // decision, which is in another file, is taken. A `keep` that refuses every pair gives no candidate.
    let mut values = fixture_values();
    let mut doc = value_of(&values, "source-spec-capacity");
    doc["id"] = json!("source-spec-capacity-b");
    doc["path"] = json!("docs/spec-b.md");
    values.push(doc);
    let mut decision = value_of(&values, "source-spec-capacity");
    decision["id"] = json!("source-zz-decision");
    decision["path"] = json!("docs/decision.md");
    values.push(decision);
    let mut claim = value_of(&values, FULL);
    claim["id"] = json!("claim-full-rejects-b");
    values.push(claim);
    values.push(json!({
        "type": "cites",
        "id": "edge-full-b-cites-spec-b",
        "revision": REV,
        "provenance": "engine",
        "from": "claim-full-rejects-b",
        "to": "source-spec-capacity-b"
    }));
    values.push(json!({
        "type": "cites",
        "id": "edge-full-b-cites-decision",
        "revision": REV,
        "provenance": "engine",
        "from": "claim-full-rejects-b",
        "to": "source-zz-decision"
    }));
    let network = network_of(&values);
    let first = Candidate::SourcesDisagree {
        subject: symbol(ENQUEUE),
        claims: (id(FULL), id("claim-full-rejects-b")),
        sources: (id("source-spec-capacity"), id("source-spec-capacity-b")),
    };
    assert_eq!(source_candidates(&network), vec![first]);
    let kept = source_candidates_where(&network, &|_, second| {
        second.common.id != id("source-spec-capacity-b")
    });
    assert_eq!(
        kept,
        vec![Candidate::SourcesDisagree {
            subject: symbol(ENQUEUE),
            claims: (id(FULL), id("claim-full-rejects-b")),
            sources: (id("source-spec-capacity"), id("source-zz-decision")),
        }]
    );
    assert!(source_candidates_where(&network, &|_, _| false).is_empty());
}

#[test]
fn an_obligation_with_no_check_keeps_a_claim_from_surviving_even_when_its_one_check_passes() {
    let mut values = next_revision(&fixture_values());
    let mut obligation = value_of(&values, "obligation-size-unchanged");
    obligation["id"] = json!("obligation-extra");
    values.push(obligation);
    values.push(json!({
        "type": "derives",
        "id": "edge-full-derives-extra",
        "revision": NEW_REV,
        "provenance": "engine",
        "from": FULL,
        "to": "obligation-extra"
    }));
    let network = network_of(&values);
    let outcomes =
        judge_search(&network, &[implementation("degenerate", passing())]).expect("judged");
    let full = outcomes
        .iter()
        .find(|outcome| outcome.claim == id(FULL))
        .expect("judged");
    assert_eq!(full.verdict, SearchVerdict::Inconclusive);
    assert_eq!(full.unchecked, vec![id("obligation-extra")]);
    assert!(
        survivor_findings(&network, &outcomes)
            .expect("findings")
            .is_empty()
    );
}
