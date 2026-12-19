//! Access modes: read-only opens and the locks they take, the temp sweep a writer makes on open, the lock file, the
//! id counter requirement, and the files the store ignores.

mod common;

use common::*;
use hypertrial_orchestration::Error;
use hypertrial_orchestration::ports::IdKind;
use hypertrial_orchestration::store::Store;
use std::fs;
use std::path::{Path, PathBuf};

/// Plants a temp file of an interrupted write in `objects/ab`, and returns its path.
fn plant_temp(state: &Path) -> PathBuf {
    let shard = target_dir(state).join("objects").join("ab");
    fs::create_dir_all(&shard).expect("shard");
    let temp = shard.join(".abc.json.tmp-4242-7");
    fs::write(&temp, b"partial").expect("temp");
    temp
}

#[test]
fn a_read_only_verify_writes_nothing_and_leaves_temp_files_for_a_writer() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    drop(store);
    let temp = plant_temp(&state);
    let ids_before = fs::read(target_dir(&state).join("ids.json")).expect("ids");

    let reader = Store::open_read_only(&state, TARGET).expect("open read only");
    let report = reader.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report
            .notices
            .iter()
            .any(|notice| notice.path.ends_with(".abc.json.tmp-4242-7")),
        "notices: {:?}",
        report.notices
    );
    assert!(temp.exists(), "a read-only open must not sweep");
    assert_eq!(
        fs::read(target_dir(&state).join("ids.json")).expect("ids"),
        ids_before
    );
    assert!(matches!(
        reader.put_record(&fixture_records()[0]),
        Err(Error::ReadOnly { .. })
    ));
    assert!(matches!(
        reader.allocate_id(IdKind::Claim),
        Err(Error::ReadOnly { .. })
    ));
}

#[test]
fn a_writer_sweeps_temp_files_when_it_opens_and_says_so() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    drop(store);
    let temp = plant_temp(&state);

    let store = Store::open(&state, TARGET).expect("open");
    assert!(!temp.exists(), "the writer removes the temp file");
    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report.notices.iter().any(|notice| {
            notice.path.ends_with(".abc.json.tmp-4242-7") && notice.reason.contains("removed")
        }),
        "notices: {:?}",
        report.notices
    );
}

#[test]
fn a_read_only_open_without_a_lock_file_notices_it_and_does_not_create_it() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    drop(store);
    let lock = target_dir(&state).join(".lock");
    fs::remove_file(&lock).expect("remove lock");

    let reader = Store::open_read_only(&state, TARGET).expect("open");
    let report = reader.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report
            .notices
            .iter()
            .any(|notice| notice.path == ".lock" && notice.reason.contains("no lock file")),
        "notices: {:?}",
        report.notices
    );
    assert!(!lock.exists(), "the lock file is not created");
}

#[test]
fn a_read_only_open_is_refused_while_a_writer_holds_the_lock() {
    let (_dir, state, _store) = fresh();
    assert!(matches!(
        Store::open_read_only(&state, TARGET),
        Err(Error::Locked { .. })
    ));
}

#[test]
fn read_only_opens_share_the_target_and_exclude_a_writer() {
    let (_dir, state, store) = fresh();
    drop(store);
    let first = Store::open_read_only(&state, TARGET).expect("first reader");
    let second = Store::open_read_only(&state, TARGET).expect("second reader");
    assert!(first.verify().ok() && second.verify().ok());
    assert!(matches!(
        Store::open(&state, TARGET),
        Err(Error::Locked { .. })
    ));
}

#[test]
fn a_store_with_records_but_no_counter_file_is_refused_on_open() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    drop(store);
    fs::remove_file(target_dir(&state).join("ids.json")).expect("remove ids");

    assert!(matches!(
        Store::open(&state, TARGET),
        Err(Error::Corrupt { .. })
    ));
    let reader = Store::open_read_only(&state, TARGET).expect("read only");
    assert!(!reader.verify().ok());
}

#[test]
fn a_target_without_records_opens_without_a_counter_file() {
    let (_dir, state, store) = fresh();
    drop(store);
    fs::remove_file(target_dir(&state).join("ids.json")).expect("remove ids");

    let store = Store::open(&state, TARGET).expect("open an empty store");
    assert!(store.verify().ok());
    assert_eq!(
        store.allocate_id(IdKind::Claim).expect("id").as_str(),
        "clm-0001"
    );
}

#[test]
fn ds_store_files_are_ignored_without_a_notice_or_fault() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    let shard = target_dir(&state).join("objects").join("ab");
    fs::create_dir_all(&shard).expect("shard");
    for directory in [
        target_dir(&state),
        target_dir(&state).join("objects"),
        shard,
    ] {
        fs::write(directory.join(".DS_Store"), b"finder").expect("ds store");
    }
    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        !report
            .notices
            .iter()
            .any(|notice| notice.path.contains(".DS_Store")),
        "notices: {:?}",
        report.notices
    );
}
