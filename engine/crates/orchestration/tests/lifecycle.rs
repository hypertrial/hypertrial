//! Crashes, temp files, the lock, id allocation, symbolic links and target names.

mod common;

use common::*;
use hypertrial_contracts::Digest;
use hypertrial_contracts::Revision;
use hypertrial_orchestration::Error;
use hypertrial_orchestration::ports::{IdKind, IdSource};
use hypertrial_orchestration::store::{Previous, Store};
use std::fs;

#[test]
fn objects_written_without_a_manifest_or_head_leave_the_previous_head_intact() {
    let (_dir, state, store) = fresh();
    let first = fixture_records();
    let (_, first_digest) = commit(&store, &first);

    // A second network whose objects were written, then a crash before its manifest and HEAD.
    let mut second = first.clone();
    second.push(claim(
        "claim-extra",
        "enqueue keeps the order",
        hypertrial_contracts::Basis::Stated,
        1,
    ));
    for record in &second {
        store.put_record(record).expect("put");
    }
    drop(store);

    let reopened = Store::open(&state, TARGET).expect("reopen");
    assert_eq!(
        reopened.head(&revision()).expect("head"),
        Some(first_digest)
    );
    let (network, _) = reopened.load_network(&revision()).expect("load");
    assert_eq!(network, network_of(&first));
    let report = reopened.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report
            .notices
            .iter()
            .any(|notice| notice.reason.contains("unreferenced object")),
        "notices: {:?}",
        report.notices
    );
}

#[test]
fn a_manifest_written_without_its_head_leaves_the_previous_head_intact() {
    let (_dir, _state, store) = fresh();
    let first = fixture_records();
    let (_, first_digest) = commit(&store, &first);
    let mut second = first.clone();
    second.push(claim(
        "claim-extra",
        "enqueue keeps the order",
        hypertrial_contracts::Basis::Stated,
        1,
    ));
    for record in &second {
        store.put_record(record).expect("put");
    }
    store
        .write_network(&manifest_for(&second))
        .expect("write manifest");
    assert_eq!(store.head(&revision()).expect("head"), Some(first_digest));
    assert!(store.verify().ok());
}

#[test]
fn a_temp_file_left_behind_is_a_notice_and_not_a_fault() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let leftover = target_dir(&state).join("objects").join("ab");
    fs::create_dir_all(&leftover).expect("dir");
    let temp = leftover.join(".abc.json.tmp-4242-7");
    fs::write(&temp, b"partial").expect("temp");

    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report
            .notices
            .iter()
            .any(|notice| notice.path.ends_with(".abc.json.tmp-4242-7")),
        "notices: {:?}",
        report.notices
    );
}

#[test]
fn a_network_at_the_same_revision_moves_head_only_when_set() {
    let (_dir, _state, store) = fresh();
    let (_, first) = commit(&store, &fixture_records());
    let mut second_records = fixture_records();
    second_records.push(claim(
        "claim-extra",
        "enqueue keeps the order",
        hypertrial_contracts::Basis::Stated,
        1,
    ));
    for record in &second_records {
        store.put_record(record).expect("put");
    }
    let mut manifest = manifest_for(&second_records);
    manifest.previous = Some(Previous {
        revision: revision(),
        network: first,
    });
    let second = store.write_network(&manifest).expect("write second");
    assert_ne!(first, second);
    assert_eq!(store.head(&revision()).expect("head"), Some(first));

    store.set_head(&revision(), &second).expect("set head");
    let (network, _) = store.load_network(&revision()).expect("load");
    assert_eq!(network, network_of(&second_records));
}

#[test]
fn a_previous_network_that_is_not_stored_is_refused() {
    let (_dir, _state, store) = fresh();
    let records = fixture_records();
    for record in &records {
        store.put_record(record).expect("put");
        if let hypertrial_contracts::Record::Result(_) = record {
            store.put_log(TEST_LOG).expect("put log");
        }
    }
    let mut manifest = manifest_for(&records);
    manifest.previous = Some(Previous {
        revision: other_revision(),
        network: Digest::of_bytes(b"never stored"),
    });
    assert!(matches!(
        store.write_network(&manifest),
        Err(Error::Missing { .. })
    ));
}

#[test]
fn a_previous_network_at_another_revision_is_refused() {
    let (_dir, _state, store) = fresh();
    let (_, first) = commit(&store, &fixture_records());
    let mut manifest = manifest_for(&fixture_records());
    manifest.previous = Some(Previous {
        revision: other_revision(),
        network: first,
    });
    assert!(matches!(
        store.write_network(&manifest),
        Err(Error::Corrupt { .. })
    ));
}

#[test]
fn create_writes_zero_counters_for_every_kind() {
    let (_dir, state, _store) = fresh();
    let text = fs::read_to_string(target_dir(&state).join("ids.json")).expect("ids");
    for prefix in ["clm", "asm", "src", "obl", "chk", "res", "run"] {
        assert!(
            text.contains(&format!("\"{prefix}\":0")),
            "{prefix} in {text}"
        );
    }
}

#[test]
fn results_and_runs_draw_ids_from_the_same_counter_file() {
    let (_dir, state, store) = fresh();
    assert_eq!(
        store.allocate_id(IdKind::Result).expect("id").as_str(),
        "res-0001"
    );
    assert_eq!(
        store.allocate_id(IdKind::Run).expect("id").as_str(),
        "run-0001"
    );
    drop(store);
    let reopened = Store::open(&state, TARGET).expect("reopen");
    assert_eq!(
        reopened.allocate_id(IdKind::Result).expect("id").as_str(),
        "res-0002"
    );
}

#[test]
fn verify_faults_a_counter_below_an_id_already_issued() {
    let (_dir, _state, store) = fresh();
    commit(&store, &fixture_with_counter_claim());
    let report = store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.reason.contains("clm counter is 0")
                && fault.reason.contains("clm-0007")),
        "faults: {:?}",
        report.faults
    );
}

#[test]
fn a_counter_at_or_above_every_issued_id_is_not_a_fault() {
    let (_dir, _state, store) = fresh();
    for _ in 0..7 {
        store.allocate_id(IdKind::Claim).expect("id");
    }
    commit(&store, &fixture_with_counter_claim());
    assert!(store.verify().ok(), "{:?}", store.verify().faults);
}

#[test]
fn id_allocation_never_repeats_across_reopen() {
    let (_dir, state, store) = fresh();
    assert_eq!(
        store.allocate_id(IdKind::Claim).expect("id").as_str(),
        "clm-0001"
    );
    assert_eq!(
        store.allocate_id(IdKind::Claim).expect("id").as_str(),
        "clm-0002"
    );
    assert_eq!(
        store.allocate_id(IdKind::Assumption).expect("id").as_str(),
        "asm-0001"
    );
    drop(store);

    let reopened = Store::open(&state, TARGET).expect("reopen");
    assert_eq!(
        reopened.allocate_id(IdKind::Claim).expect("id").as_str(),
        "clm-0003"
    );
    assert_eq!(
        reopened.allocate(IdKind::Check).expect("id").as_str(),
        "chk-0001"
    );
}

#[test]
fn an_id_allocated_before_a_crash_is_not_handed_out_again() {
    let (_dir, state, store) = fresh();
    let lost = store.allocate_id(IdKind::Obligation).expect("id");
    assert_eq!(lost.as_str(), "obl-0001");
    // The process dies before any record uses the id.
    drop(store);

    let reopened = Store::open(&state, TARGET).expect("reopen");
    assert_eq!(
        reopened
            .allocate_id(IdKind::Obligation)
            .expect("id")
            .as_str(),
        "obl-0002"
    );
}

#[test]
fn a_second_open_of_the_same_target_fails_while_the_first_is_held() {
    let (_dir, state, store) = fresh();
    assert!(matches!(
        Store::open(&state, TARGET),
        Err(Error::Locked { .. })
    ));
    drop(store);
    assert!(Store::open(&state, TARGET).is_ok());
}

#[test]
fn opening_a_missing_target_says_there_is_no_store() {
    let dir = tempfile::TempDir::new().expect("dir");
    assert!(matches!(
        Store::open(dir.path(), "waiting-queue"),
        Err(Error::NoStore { .. })
    ));
}

#[test]
fn target_names_that_are_not_one_component_are_refused() {
    let dir = tempfile::TempDir::new().expect("dir");
    for name in [
        "..",
        ".",
        "",
        "a/b",
        "../escape",
        ".hidden",
        "-x",
        "a b",
        "a\\b",
        &"x".repeat(64),
    ] {
        assert!(
            matches!(
                Store::create(dir.path(), name),
                Err(Error::InvalidTarget { .. })
            ),
            "accepted {name:?}"
        );
    }
    assert!(Store::create(dir.path(), "waiting-queue_2.0").is_ok());
}

#[cfg(unix)]
#[test]
fn a_symlinked_objects_directory_is_refused() {
    let (dir, state, store) = fresh();
    drop(store);
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("elsewhere");
    let objects = target_dir(&state).join("objects");
    fs::remove_dir(&objects).expect("remove objects");
    std::os::unix::fs::symlink(&elsewhere, &objects).expect("link");

    let store = Store::open(&state, TARGET).expect("open");
    let record = fixture_records().remove(0);
    assert!(matches!(
        store.put_record(&record),
        Err(Error::Symlink { .. })
    ));
    assert!(!store.verify().ok());
    assert_eq!(
        fs::read_dir(&elsewhere).expect("read").count(),
        0,
        "nothing written through the link"
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_target_directory_is_refused_on_open() {
    let (dir, state, store) = fresh();
    drop(store);
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("elsewhere");
    let target = target_dir(&state);
    fs::rename(&target, dir.path().join("moved")).expect("move");
    std::os::unix::fs::symlink(&elsewhere, &target).expect("link");

    assert!(matches!(
        Store::open(&state, TARGET),
        Err(Error::Symlink { .. })
    ));
}

#[test]
fn a_store_refuses_an_unknown_revision_head_as_missing() {
    let (_dir, _state, store) = fresh();
    let other = Revision::new("0123456789abcdef0123456789abcdef01234567").expect("revision");
    assert!(store.head(&other).expect("head").is_none());
    assert!(matches!(
        store.load_network(&other),
        Err(Error::Missing { .. })
    ));
}

#[test]
fn set_head_refuses_a_network_at_another_revision() {
    let (_dir, _state, store) = fresh();
    let (_, digest) = commit(&store, &fixture_records());
    let other = Revision::new("0123456789abcdef0123456789abcdef01234567").expect("revision");
    assert!(matches!(
        store.set_head(&other, &digest),
        Err(Error::Corrupt { .. })
    ));
}

/// A claim with id `id`, at `at`. It is the only record of a one-claim network.
fn claim_at(id: &str, at: &Revision) -> hypertrial_contracts::Record {
    use hypertrial_contracts::{
        Basis, Claim, ClaimStatus, Common, Provenance, Record, RecordId, Statement, Symbol, Text,
    };
    let subject = Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol");
    let statement = Statement {
        subject: subject.clone(),
        condition: Text::new("the queue is full").expect("condition"),
        guarantee: Text::new("enqueue keeps the order").expect("guarantee"),
    };
    let common = Common {
        id: RecordId::new(id).expect("id"),
        revision: at.clone(),
        provenance: Provenance::Engine,
    };
    Record::Claim(
        Claim::new(
            common,
            subject,
            Basis::Stated,
            ClaimStatus::Proposed,
            statement,
        )
        .expect("claim"),
    )
}

/// Writes a one-claim network at `at`, built from `previous`, and returns its digest. HEAD is not moved.
fn write_claim_network(
    store: &Store,
    at: &Revision,
    id: &str,
    previous: Option<Previous>,
) -> Digest {
    let record = claim_at(id, at);
    store.put_record(&record).expect("put");
    let manifest = hypertrial_orchestration::store::NetworkManifest {
        revision: at.clone(),
        origin: hypertrial_orchestration::store::NetworkOrigin::Commit,
        snapshot_digest: Digest::of_bytes(id.as_bytes()),
        previous,
        records: vec![hypertrial_orchestration::store::RecordRef {
            id: record.id().clone(),
            digest: record.digest().expect("digest"),
        }],
    };
    store.write_network(&manifest).expect("write network")
}

#[test]
fn heads_lists_each_revision_that_has_a_head_sorted_and_skips_a_revision_without_one() {
    let (_dir, state, store) = fresh();
    let (_, first) = commit(&store, &fixture_records());
    let other = other_revision();
    let other_digest = write_claim_network(&store, &other, "claim-other", None);
    store.set_head(&other, &other_digest).expect("head");
    fs::create_dir_all(
        target_dir(&state)
            .join("revisions")
            .join("ffffffffffffffffffffffffffffffffffffffff"),
    )
    .expect("a revision with no HEAD");

    let mut expected = vec![(revision(), first), (other, other_digest)];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(store.heads().expect("heads"), expected);
}

#[test]
fn successors_names_each_network_that_builds_on_a_network() {
    let (_dir, _state, store) = fresh();
    let (_, first) = commit(&store, &fixture_records());
    let previous = || Previous {
        revision: revision(),
        network: first,
    };
    let second = write_claim_network(&store, &revision(), "claim-two", Some(previous()));
    let third = write_claim_network(&store, &revision(), "claim-three", Some(previous()));

    let mut expected = vec![second, third];
    expected.sort();
    assert_eq!(store.successors(&first).expect("successors"), expected);
    assert!(store.successors(&second).expect("successors").is_empty());
    assert!(
        store
            .successors(&Digest::of_bytes(b"stored nowhere"))
            .expect("successors")
            .is_empty()
    );
}

#[test]
fn a_previous_network_that_is_no_longer_stored_is_a_fault_of_the_network_that_names_it() {
    let (_dir, state, store) = fresh();
    let (_, first) = commit(&store, &fixture_records());
    let second = write_claim_network(
        &store,
        &revision(),
        "claim-two",
        Some(Previous {
            revision: revision(),
            network: first,
        }),
    );
    store
        .set_head(&revision(), &second)
        .expect("head moves to the second");
    assert!(store.verify().ok(), "{:?}", store.verify().faults);

    fs::remove_file(
        target_dir(&state)
            .join("networks")
            .join(format!("{first}.json")),
    )
    .expect("remove the previous network");
    let report = store.verify();
    assert!(
        report.faults.iter().any(|fault| {
            fault.path == format!("networks/{first}.json") && fault.reason == "missing"
        }),
        "faults: {:?}",
        report.faults
    );
}
