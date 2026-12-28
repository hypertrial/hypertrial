use super::*;
use crate::store::{NetworkManifest, NetworkOrigin, Previous};
use serde_json::json;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    store: Store,
    revision: Revision,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let store = Store::create(temp.path(), "sample").unwrap();
        Self {
            _temp: temp,
            store,
            revision: Revision::new("1111111111111111111111111111111111111111").unwrap(),
        }
    }

    fn network(&self, previous: Option<Digest>, snapshot: &[u8]) -> Digest {
        self.store
            .write_network(&NetworkManifest {
                revision: self.revision.clone(),
                origin: NetworkOrigin::Commit,
                snapshot_digest: Digest::of_bytes(snapshot),
                previous: previous.map(|network| Previous {
                    revision: self.revision.clone(),
                    network,
                }),
                records: vec![],
            })
            .unwrap()
    }

    fn report(&self, network: Digest, extra: &str) -> Digest {
        let bytes = serde_json_canonicalizer::to_vec(&json!({
            "format": "hypertrial-engine-report/1",
            "revision": self.revision.as_str(),
            "network": network.to_string(),
            "run": null,
            "fixture": extra,
        }))
        .unwrap();
        self.store.put_report(&bytes).unwrap()
    }

    fn set(&self, network: Digest, report: Digest) {
        self.store
            .set_head_reported(&self.revision, &network, &report)
            .unwrap();
    }
}

#[test]
fn committed_same_revision_rechecks_keep_reports_reachable() {
    let f = Fixture::new();
    let first = f.network(None, b"first");
    let first_report = f.report(first, "first");
    f.set(first, first_report);
    let second = f.network(Some(first), b"second");
    let second_report = f.report(second, "second");
    f.set(second, second_report);
    let third = f.network(Some(second), b"third");
    let third_report = f.report(third, "third");
    f.set(third, third_report);
    let verified = f.store.verify();
    assert!(verified.ok(), "{verified:?}");
    assert!(verified.notices.is_empty(), "{verified:?}");
    assert!(f.store.get_report(&first_report).is_ok());
    assert!(f.store.get_report(&second_report).is_ok());
}

#[test]
fn prepared_transition_stays_held_until_head_commits() {
    let f = Fixture::new();
    let first = f.network(None, b"first");
    let first_report = f.report(first, "first");
    f.set(first, first_report);
    let second = f.network(Some(first), b"second");
    let second_report = f.report(second, "second");
    f.store
        .write_transition(&f.revision, first, first_report, second, second_report)
        .unwrap();
    let before = f.store.verify();
    assert!(before.ok(), "{before:?}");
    assert!(
        before
            .notices
            .iter()
            .any(|n| n.reason.contains("transition not reached"))
    );
    assert!(
        before
            .notices
            .iter()
            .any(|n| n.reason.contains("unreferenced report"))
    );
    f.set(second, second_report);
    let after = f.store.verify();
    assert!(after.ok(), "{after:?}");
    assert!(after.notices.is_empty(), "{after:?}");
}

#[test]
fn unproven_report_remains_held_even_with_valid_history() {
    let f = Fixture::new();
    let first = f.network(None, b"first");
    let first_report = f.report(first, "first");
    f.set(first, first_report);
    let orphan = f.report(first, "uncommitted");
    let second = f.network(Some(first), b"second");
    let second_report = f.report(second, "second");
    f.set(second, second_report);
    let verified = f.store.verify();
    assert!(verified.ok(), "{verified:?}");
    assert!(
        verified
            .notices
            .iter()
            .any(|n| n.path.contains(&orphan.to_string()))
    );
    assert!(
        !verified
            .notices
            .iter()
            .any(|n| n.path.contains(&first_report.to_string()))
    );
}

#[test]
fn damaged_prior_report_and_mismatched_transition_are_faults() {
    let f = Fixture::new();
    let first = f.network(None, b"first");
    let first_report = f.report(first, "first");
    f.set(first, first_report);
    let second = f.network(Some(first), b"second");
    let second_report = f.report(second, "second");
    f.set(second, second_report);
    std::fs::write(f.store.report_path(&first_report), b"altered").unwrap();
    assert!(!f.store.verify().ok());

    let other = Fixture::new();
    let first = other.network(None, b"first");
    let first_report = other.report(first, "first");
    other.set(first, first_report);
    let unrelated = other.network(None, b"unrelated");
    let wrong = other.network(Some(unrelated), b"wrong");
    let wrong_report = other.report(wrong, "wrong");
    other
        .store
        .write_transition(&other.revision, first, first_report, wrong, wrong_report)
        .unwrap();
    let verified = other.store.verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason.contains("mismatched predecessor")),
        "{verified:?}"
    );
}

#[test]
fn missing_or_altered_transition_cannot_prove_an_old_report() {
    let f = Fixture::new();
    let first = f.network(None, b"first");
    let first_report = f.report(first, "first");
    f.set(first, first_report);
    let second = f.network(Some(first), b"second");
    let second_report = f.report(second, "second");
    f.set(second, second_report);
    let directory = f
        .store
        .root()
        .join("revisions")
        .join(f.revision.as_str())
        .join("history");
    let path = std::fs::read_dir(directory)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&path, b"altered").unwrap();
    assert!(!f.store.verify().ok());
    std::fs::remove_file(path).unwrap();
    let verified = f.store.verify();
    assert!(verified.ok(), "{verified:?}");
    assert!(
        verified
            .notices
            .iter()
            .any(|n| n.path.contains(&first_report.to_string()))
    );
}
