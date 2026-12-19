//! Tampered or malformed objects, logs and manifests are refused on load, and `verify` reports every one.

mod common;

use common::*;
use hypertrial_contracts::Digest;
use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::NetworkManifest;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// Writes `bytes` at the object path of `name`, creating the shard directory.
fn write_object_at(state: &Path, name: &Digest, bytes: &[u8]) -> PathBuf {
    let path = object_path(state, name);
    fs::create_dir_all(path.parent().expect("shard")).expect("shard dir");
    fs::write(&path, bytes).expect("write object");
    path
}

/// Plants a network manifest as canonical bytes, sets HEAD to it, and returns its digest. The manifest is not
/// validated, so tests can plant one that must be refused.
fn plant_manifest(state: &Path, value: &Value) -> Digest {
    let bytes = serde_json_canonicalizer::to_vec(value).expect("canonical");
    let digest = Digest::of_bytes(&bytes);
    let networks = target_dir(state).join("networks");
    fs::create_dir_all(&networks).expect("networks dir");
    fs::write(networks.join(format!("{digest}.json")), &bytes).expect("write manifest");
    let head_dir = target_dir(state).join("revisions").join(REVISION);
    fs::create_dir_all(&head_dir).expect("revision dir");
    fs::write(head_dir.join("HEAD"), digest.to_string()).expect("write HEAD");
    digest
}

/// The manifest of the fixture network as a JSON value, to be altered.
fn fixture_manifest_value() -> Value {
    let records = fixture_records();
    let manifest = manifest_for(&records);
    let bytes = manifest.canonical_bytes().expect("canonical");
    serde_json::from_slice(&bytes).expect("json")
}

fn corrupt_reason(result: Result<impl Sized, Error>) -> String {
    match result {
        Err(Error::Corrupt { reason, .. }) => reason,
        Err(other) => panic!("expected a corruption error, got {other}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn corrupt_object_bytes_are_refused_and_reported() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    commit(&store, &records);
    let digest = records[0].digest().expect("digest");
    let path = object_path(&state, &digest);
    let mut bytes = fs::read(&path).expect("object");
    bytes.push(b' ');
    fs::write(&path, bytes).expect("tamper");

    assert!(corrupt_reason(store.get_record(&digest)).contains("hash"));
    assert!(store.load_network(&revision()).is_err());
    let report = store.verify();
    assert!(!report.ok());
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path.ends_with(&format!("{digest}.json")))
    );
}

#[test]
fn non_canonical_but_valid_json_is_refused() {
    let (_dir, state, store) = fresh();
    let record = fixture_records().remove(0);
    let canonical = record.canonical_bytes().expect("canonical");
    let value: Value = serde_json::from_slice(&canonical).expect("json");
    let pretty = serde_json::to_vec_pretty(&value).expect("pretty");
    assert_ne!(pretty, canonical);
    let name = Digest::of_bytes(&pretty);
    write_object_at(&state, &name, &pretty);

    assert!(corrupt_reason(store.get_record(&name)).contains("canonical"));
}

#[test]
fn wrong_file_name_is_refused() {
    let (_dir, state, store) = fresh();
    let record = fixture_records().remove(0);
    let bytes = record.canonical_bytes().expect("canonical");
    let wrong = Digest::of_bytes(b"some other bytes");
    write_object_at(&state, &wrong, &bytes);

    assert!(corrupt_reason(store.get_record(&wrong)).contains("hash"));
    assert!(!store.verify().ok());
}

#[test]
fn a_missing_log_is_refused() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let log = target_dir(&state)
        .join("logs")
        .join(&Digest::of_bytes(TEST_LOG).to_string()[..2])
        .join(format!("{}.log", Digest::of_bytes(TEST_LOG)));
    fs::remove_file(&log).expect("remove log");

    assert!(matches!(
        store.load_network(&revision()),
        Err(Error::Missing { .. })
    ));
    assert!(!store.verify().ok());
}

#[test]
fn a_log_with_other_bytes_is_refused() {
    let (_dir, state, store) = fresh();
    let digest = store.put_log(b"first").expect("put");
    let path = target_dir(&state)
        .join("logs")
        .join(&digest.to_string()[..2])
        .join(format!("{digest}.log"));
    fs::write(&path, b"second").expect("tamper");

    assert!(corrupt_reason(store.get_log(&digest)).contains("hash"));
}

#[test]
fn an_existing_object_with_different_bytes_is_a_conflict_and_is_kept() {
    let (_dir, state, store) = fresh();
    let record = fixture_records().remove(0);
    let digest = record.digest().expect("digest");
    write_object_at(&state, &digest, b"not the record");

    assert!(matches!(
        store.put_record(&record),
        Err(Error::Conflict { .. })
    ));
    assert_eq!(
        fs::read(object_path(&state, &digest)).expect("read"),
        b"not the record"
    );
}

#[test]
fn a_manifest_with_unsorted_records_is_refused() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let mut value = fixture_manifest_value();
    value["records"].as_array_mut().expect("records").reverse();
    plant_manifest(&state, &value);

    assert!(corrupt_reason(store.load_network(&revision())).contains("sorted"));
    assert!(!store.verify().ok());
}

#[test]
fn a_manifest_with_a_duplicate_record_is_refused() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let mut value = fixture_manifest_value();
    let records = value["records"].as_array_mut().expect("records");
    records[1] = records[0].clone();
    plant_manifest(&state, &value);

    assert!(corrupt_reason(store.load_network(&revision())).contains("sorted"));
}

#[test]
fn a_manifest_naming_an_unknown_id_is_refused() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let mut value = fixture_manifest_value();
    // "0-ghost" sorts first, so the manifest is still sorted and the mismatch with the stored record is what fails.
    value["records"][0]["id"] = Value::String("0-ghost".to_owned());
    plant_manifest(&state, &value);

    assert!(corrupt_reason(store.load_network(&revision())).contains("stored as"));
}

#[test]
fn a_manifest_with_the_removed_reuse_field_is_refused() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let mut value = fixture_manifest_value();
    value["reused_results"] = serde_json::json!([]);
    plant_manifest(&state, &value);

    assert!(corrupt_reason(store.load_network(&revision())).contains("exactly"));
}

#[test]
fn a_manifest_with_an_extra_field_is_refused() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let mut value = fixture_manifest_value();
    value["extra"] = Value::Bool(true);
    plant_manifest(&state, &value);

    assert!(corrupt_reason(store.load_network(&revision())).contains("exactly"));
}

#[test]
fn write_network_refuses_an_unsorted_manifest_before_writing() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    for record in &records {
        store.put_record(record).expect("put");
    }
    let mut manifest: NetworkManifest = manifest_for(&records);
    manifest.records.reverse();

    assert!(matches!(
        store.write_network(&manifest),
        Err(Error::Encode { .. })
    ));
    assert!(
        !target_dir(&state)
            .join("networks")
            .read_dir()
            .expect("dir")
            .any(|_| true)
    );
}

#[test]
fn verify_reports_every_fault_not_only_the_first() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    commit(&store, &records);
    for record in &records[..2] {
        let digest = record.digest().expect("digest");
        fs::write(object_path(&state, &digest), b"broken").expect("tamper");
    }
    let report = store.verify();
    assert!(report.faults.len() >= 2, "faults: {:?}", report.faults);
}

#[test]
fn verify_reports_a_corrupt_object_and_a_missing_log_together() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    commit(&store, &records);
    let digest = records[0].digest().expect("digest");
    fs::write(object_path(&state, &digest), b"broken").expect("tamper");
    fs::remove_file(
        target_dir(&state)
            .join("logs")
            .join(&Digest::of_bytes(TEST_LOG).to_string()[..2])
            .join(format!("{}.log", Digest::of_bytes(TEST_LOG))),
    )
    .expect("remove log");

    let report = store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path.ends_with(&format!("{digest}.json"))),
        "faults: {:?}",
        report.faults
    );
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path.ends_with(".log") && fault.reason == "missing"),
        "faults: {:?}",
        report.faults
    );
}

#[test]
fn a_fault_found_by_two_walks_is_listed_once() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    commit(&store, &records);
    let digest = records[0].digest().expect("digest");
    fs::write(object_path(&state, &digest), b"broken").expect("tamper");

    let report = store.verify();
    let for_object = report
        .faults
        .iter()
        .filter(|fault| fault.path.ends_with(&format!("{digest}.json")))
        .count();
    assert_eq!(for_object, 1, "faults: {:?}", report.faults);
}

#[test]
fn the_error_source_names_the_io_cause() {
    let error = Error::Io {
        path: PathBuf::from("/x"),
        source: std::io::Error::other("disk"),
    };
    assert!(std::error::Error::source(&error).is_some());
}
