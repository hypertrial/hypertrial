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

fn refusal_reason<T>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::Corrupt { reason, .. }) => reason,
        Err(other) => panic!("expected a corruption error, got {other}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

/// The kind, counter and issued identifier of a counter refusal.
fn counter_behind<T>(result: Result<T, Error>) -> (IdKind, u64, String) {
    match result {
        Err(Error::CounterBehind {
            kind,
            counter,
            issued,
        }) => (kind, counter, issued.as_str().to_owned()),
        Err(other) => panic!("expected a counter refusal, got {other}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn a_writer_refuses_a_counter_below_an_id_issued_in_a_manifest() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_with_counter_claim());
    drop(store);

    assert_eq!(
        counter_behind(Store::open(&state, TARGET)),
        (IdKind::Claim, 0, "clm-0007".to_owned())
    );
}

#[test]
fn a_writer_accepts_counters_at_or_above_every_issued_id() {
    let (_dir, state, store) = fresh();
    for _ in 0..7 {
        store.allocate_id(IdKind::Claim).expect("id");
    }
    commit(&store, &fixture_with_counter_claim());
    drop(store);

    let store = Store::open(&state, TARGET).expect("open");
    assert!(store.verify().ok(), "{:?}", store.verify().faults);
}

#[test]
fn a_writer_refuses_a_counter_below_a_run_directory_name() {
    let (_dir, state, store) = fresh();
    drop(store);
    plant(&run_dir_of(&state, "run-0003").join("index.jsonl"), b"{}");

    assert_eq!(
        counter_behind(Store::open(&state, TARGET)),
        (IdKind::Run, 0, "run-0003".to_owned())
    );
}

#[test]
fn a_read_only_open_is_not_refused_and_verify_reports_the_counter() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_with_counter_claim());
    drop(store);

    let reader = Store::open_read_only(&state, TARGET).expect("read only");
    let report = reader.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.reason.contains("clm counter is 0")),
        "faults: {:?}",
        report.faults
    );
}

#[test]
fn a_writer_refuses_a_manifest_whose_ids_it_cannot_read() {
    let (_dir, state, store) = fresh();
    let (_, digest) = commit(&store, &fixture_records());
    drop(store);
    fs::write(
        target_dir(&state)
            .join("networks")
            .join(format!("{digest}.json")),
        b"not a manifest",
    )
    .expect("tamper");

    let reason = refusal_reason(Store::open(&state, TARGET));
    assert!(reason.contains("hash"), "{reason}");
}

#[test]
fn a_file_or_symbolic_link_named_like_a_run_is_its_own_fault_not_a_counter_fault() {
    let (dir, state, store) = fresh();
    drop(store);
    let runs = target_dir(&state).join("runs");
    plant(&runs.join("run-0005"), b"a file, not a directory");

    let reason = refusal_reason_at(Store::open(&state, TARGET), &runs.join("run-0005"));
    assert!(reason.contains("not a run directory"), "{reason}");
    let report = Store::open_read_only(&state, TARGET)
        .expect("read only")
        .verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0005" && fault.reason == "unexpected entry"),
        "faults: {:?}",
        report.faults
    );
    assert!(
        !report.faults.iter().any(|fault| fault.path == "ids.json"),
        "no counter fault is blamed on ids.json: {:?}",
        report.faults
    );

    #[cfg(unix)]
    {
        fs::remove_file(runs.join("run-0005")).expect("remove");
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).expect("elsewhere");
        std::os::unix::fs::symlink(&elsewhere, runs.join("run-0006")).expect("link");
        let reason = refusal_reason_at(Store::open(&state, TARGET), &runs.join("run-0006"));
        assert!(reason.contains("not a run directory"), "{reason}");
    }
}

/// The reason and path of a corruption refusal, asserting that the refusal names `path`.
fn refusal_reason_at<T>(result: Result<T, Error>, path: &Path) -> String {
    match result {
        Err(Error::Corrupt {
            path: named,
            reason,
        }) => {
            assert_eq!(named, path, "the refusal names the entry");
            reason
        }
        Err(other) => panic!("expected a corruption error, got {other}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn a_writer_skips_ds_store_in_runs_as_verify_does() {
    let (_dir, state, store) = fresh();
    drop(store);
    plant(&target_dir(&state).join("runs").join(".DS_Store"), b"");

    let writer = Store::open(&state, TARGET).expect("ds_store is not an entry");
    drop(writer);
}
