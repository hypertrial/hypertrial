//! Record changes are computed by digest, with the revision and a claim's status normalised away.

mod support;

use hypertrial_evidence::RecordChanges;
use serde_json::json;
use support::*;

#[test]
fn identical_networks_have_no_changes() {
    let before = fixture_network();
    let after = network_of(&fixture_values());
    let changes = RecordChanges::between(&before, &after).expect("computed");
    assert!(changes.all().is_empty(), "{changes:?}");
}

#[test]
fn a_new_revision_alone_is_not_a_change() {
    let before = fixture_network();
    let mut values = without_results(&fixture_values());
    at_revision(&mut values, NEW_REV);
    let after = network_of(&values);
    let changes = RecordChanges::between(&before, &after).expect("computed");
    assert!(changes.changed.is_empty(), "{changes:?}");
    assert!(changes.added.is_empty(), "{changes:?}");
}

#[test]
fn a_claim_status_change_is_not_a_change() {
    let before = fixture_network();
    let mut values = fixture_values();
    edit(&mut values, "claim-full-rejects", |claim| {
        claim["status"] = json!("corroborated");
    });
    let changes = RecordChanges::between(&before, &network_of(&values)).expect("computed");
    assert!(changes.all().is_empty(), "{changes:?}");
}

#[test]
fn a_content_change_is_a_change_and_removals_and_additions_are_listed() {
    let before = fixture_network();
    let mut values = fixture_values();
    edit(&mut values, "check-full-enqueue", |check| {
        check["provenance"] = json!("engine");
    });
    remove(&mut values, "edge-check-discharges-size");
    let changes = RecordChanges::between(&before, &network_of(&values)).expect("computed");
    assert_eq!(
        changes.changed,
        [id("check-full-enqueue")].into_iter().collect()
    );
    assert_eq!(
        changes.removed,
        [id("edge-check-discharges-size")].into_iter().collect()
    );
    assert!(changes.added.is_empty());
}
