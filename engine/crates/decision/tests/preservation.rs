//! Continuation compares all declared support but never grants an approval.
mod support;

use hypertrial_contracts::Network;
use hypertrial_decision::{ClaimPair, PreservationHold, SupportKind, compare_preservation};
use serde_json::{Value, json};
use support::*;

const ROOT: &str = "claim-full-rejects";
const DEPENDENCY: &str = "claim-size-bounded";

fn pair() -> ClaimPair {
    ClaimPair {
        previous: id(ROOT),
        current: id(ROOT),
    }
}
fn run(values: &[Value]) -> Vec<PreservationHold> {
    let old = fixture_network();
    let new = network_of(values);
    compare_preservation(&old, &new, &[pair()])
        .expect("compared")
        .remove(0)
        .holds
}
fn next() -> Vec<Value> {
    next_revision(&fixture_values())
}

#[test]
fn unchanged_support_is_a_candidate_only() {
    assert!(run(&next()).is_empty());
}

#[test]
fn changed_claim_and_dependency_are_held() {
    let mut v = next();
    edit(&mut v, DEPENDENCY, |x| {
        x["statement"]["condition"] = json!("an enqueue is rejected");
        x["sentence"] = json!(
            "waiting_queue.WaitingQueue: when an enqueue is rejected, the size never exceeds the capacity."
        );
    });
    assert!(run(&v).contains(&PreservationHold::ClaimChanged {
        claim: id(DEPENDENCY)
    }));
}

#[test]
fn changing_an_assumption_or_its_invalidation_holds() {
    let mut v = next();
    edit(&mut v, "assumption-single-thread", |x| {
        x["invalidated_when"] = json!("whenever the queue is shared")
    });
    assert!(run(&v).contains(&PreservationHold::SupportChanged {
        kind: SupportKind::Assumption,
        target: id("assumption-single-thread")
    }));
}

#[test]
fn deleting_an_obligation_edge_holds_even_if_record_remains() {
    let mut v = next();
    remove(&mut v, "edge-full-derives-size");
    assert!(run(&v).contains(&PreservationHold::SupportSetChanged {
        owner: id(ROOT),
        kind: SupportKind::Obligation,
        target: id("obligation-size-unchanged")
    }));
}

#[test]
fn changing_a_transitive_source_holds_the_dependent_claim() {
    let mut v = next();
    edit(&mut v, "source-queue-enqueue", |x| {
        x["content_digest"] =
            json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    });
    assert!(run(&v).contains(&PreservationHold::SupportChanged {
        kind: SupportKind::Source,
        target: id("source-queue-enqueue")
    }));
}

#[test]
fn removing_a_check_or_dependency_holds() {
    let mut v = next();
    remove(&mut v, "edge-check-discharges-size");
    remove(&mut v, "edge-full-depends-bounded");
    let holds = run(&v);
    assert!(holds.contains(&PreservationHold::SupportSetChanged {
        owner: id("obligation-size-unchanged"),
        kind: SupportKind::Check,
        target: id("check-full-enqueue")
    }));
    assert!(holds.contains(&PreservationHold::SupportSetChanged {
        owner: id(ROOT),
        kind: SupportKind::Dependency,
        target: id(DEPENDENCY)
    }));
}

#[test]
fn missing_or_forged_successor_holds() {
    let mut v = next();
    remove(&mut v, "succeeds-claim-full-rejects");
    assert!(run(&v).contains(&PreservationHold::SuccessorUnverified));
    let mut v = next();
    edit(&mut v, "succeeds-claim-full-rejects", |x| {
        x["to_digest"] = json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    });
    assert!(run(&v).contains(&PreservationHold::SuccessorUnverified));
}

#[test]
fn same_subject_claims_must_not_be_confused_or_reused() {
    let old = fixture_network();
    let new = network_of(&next());
    let duplicate = vec![pair(), pair()];
    assert!(compare_preservation(&old, &new, &duplicate).is_err());
    let mismatch = ClaimPair {
        previous: id(ROOT),
        current: id(DEPENDENCY),
    };
    let report = compare_preservation(&old, &new, &[mismatch]).expect("compared");
    assert!(report[0].holds.contains(&PreservationHold::IdentityChanged));
    assert!(
        report[0]
            .holds
            .contains(&PreservationHold::SuccessorUnverified)
    );
}

#[test]
fn missing_candidate_is_held_without_panicking() {
    let old = fixture_network();
    let new = network_of(&next());
    let candidate = ClaimPair {
        previous: id(ROOT),
        current: id("missing-claim"),
    };
    let report = compare_preservation(&old, &new, &[candidate]).expect("compared");
    assert!(
        report[0]
            .holds
            .contains(&PreservationHold::CurrentClaimMissing)
    );
    let empty = Network::new(vec![]).expect("empty network");
    assert!(compare_preservation(&old, &empty, &[pair()]).is_err());
}

#[test]
fn a_direct_claim_change_and_obligation_change_both_hold() {
    let mut v = next();
    edit(&mut v, ROOT, |x| {
        x["statement"]["condition"] = json!("the queue is nearly full");
        x["sentence"] = json!(
            "waiting_queue.WaitingQueue.enqueue: when the queue is nearly full, enqueue rejects the new item and leaves the size unchanged."
        );
    });
    edit(&mut v, "obligation-size-unchanged", |x| {
        x["statement"]["guarantee"] = json!("the size after enqueue is positive");
        x["sentence"] = json!(
            "Obligation for waiting_queue.WaitingQueue.enqueue: when the queue is full, the size after enqueue is positive."
        );
    });
    let holds = run(&v);
    assert!(holds.contains(&PreservationHold::ClaimChanged { claim: id(ROOT) }));
    assert!(holds.contains(&PreservationHold::SupportChanged {
        kind: SupportKind::Obligation,
        target: id("obligation-size-unchanged")
    }));
}

#[test]
fn check_change_and_proposed_successor_are_held() {
    let mut v = next();
    edit(&mut v, "check-full-enqueue", |x| {
        x["body"]["steps"][1]["call"]["args"][0] = json!("different")
    });
    edit(&mut v, "succeeds-claim-full-rejects", |x| {
        x["match"] = json!("proposed")
    });
    let holds = run(&v);
    assert!(holds.contains(&PreservationHold::SuccessorUnverified));
    assert!(holds.contains(&PreservationHold::SupportChanged {
        kind: SupportKind::Check,
        target: id("check-full-enqueue")
    }));
}

#[test]
fn missing_or_substituted_dependency_successor_holds_parent() {
    let mut v = next();
    remove(&mut v, "succeeds-claim-size-bounded");
    assert!(
        run(&v).contains(&PreservationHold::DependencySuccessorUnverified {
            claim: id(DEPENDENCY)
        })
    );
    let mut v = next();
    edit(&mut v, "succeeds-claim-size-bounded", |x| {
        x["to_digest"] = json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    });
    assert!(
        run(&v).contains(&PreservationHold::DependencySuccessorUnverified {
            claim: id(DEPENDENCY)
        })
    );
}

#[test]
fn a_second_successor_of_the_same_previous_dependency_is_ambiguous() {
    let mut v = next();
    let mut other = value_of(&v, DEPENDENCY);
    other["id"] = json!("claim-size-bounded-other");
    v.push(other);
    let mut edge = value_of(&v, "succeeds-claim-size-bounded");
    edge["id"] = json!("succeeds-claim-size-bounded-other");
    edge["from"] = json!("claim-size-bounded-other");
    v.push(edge);
    assert!(
        run(&v).contains(&PreservationHold::DependencySuccessorUnverified {
            claim: id(DEPENDENCY)
        })
    );
}
