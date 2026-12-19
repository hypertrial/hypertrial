//! Size limits. A file over its limit is refused before it is read, and a write over the limit is refused before it is
//! written.

mod common;

use common::*;
use hypertrial_contracts::Digest;
use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::ports::IdKind;
use hypertrial_orchestration::store::{
    Journal, JournalEntry, MAX_HEAD_BYTES, MAX_IDS_BYTES, MAX_JOURNAL_BYTES, MAX_LOG_BYTES,
    MAX_MANIFEST_BYTES, MAX_OBJECT_BYTES, TransferOutcome,
};
use std::fs::{self, OpenOptions};
use std::path::Path;

/// Makes `path` a sparse file of `len` bytes, so a limit can be exceeded without writing the bytes.
fn grow(path: &Path, len: u64) {
    OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open")
        .set_len(len)
        .expect("grow");
}

fn reason_of<T>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::Corrupt { reason, .. }) => reason,
        Err(other) => panic!("expected a corruption error, got {other}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn an_oversized_object_is_refused_before_it_is_read() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    commit(&store, &records);
    let digest = records[0].digest().expect("digest");
    grow(&object_path(&state, &digest), MAX_OBJECT_BYTES + 1);

    assert!(reason_of(store.get_record(&digest)).contains("limit"));
    assert!(store.load_network(&revision()).is_err());
    assert!(
        store
            .verify()
            .faults
            .iter()
            .any(|fault| fault.reason.contains("limit")),
    );
}

#[test]
fn an_oversized_log_is_refused_before_it_is_read() {
    let (_dir, state, store) = fresh();
    let digest = store.put_log(TEST_LOG).expect("put");
    let path = target_dir(&state)
        .join("logs")
        .join(&digest.to_string()[..2])
        .join(format!("{digest}.log"));
    grow(&path, MAX_LOG_BYTES + 1);

    assert!(reason_of(store.get_log(&digest)).contains("limit"));
}

#[test]
fn an_oversized_log_is_refused_on_write_and_nothing_is_written() {
    let (_dir, state, store) = fresh();
    let too_big = vec![0u8; (MAX_LOG_BYTES + 1) as usize];
    assert!(matches!(store.put_log(&too_big), Err(Error::Encode { .. })));
    assert_eq!(
        fs::read_dir(target_dir(&state).join("logs"))
            .expect("logs")
            .count(),
        0
    );
}

#[test]
fn an_oversized_manifest_is_refused_before_it_is_read() {
    let (_dir, state, store) = fresh();
    let (_, digest) = commit(&store, &fixture_records());
    grow(
        &target_dir(&state)
            .join("networks")
            .join(format!("{digest}.json")),
        MAX_MANIFEST_BYTES + 1,
    );

    assert!(reason_of(store.load_network(&revision())).contains("limit"));
}

#[test]
fn an_oversized_head_is_refused_before_it_is_read() {
    let (_dir, state, store) = fresh();
    commit(&store, &fixture_records());
    grow(
        &target_dir(&state)
            .join("revisions")
            .join(REVISION)
            .join("HEAD"),
        MAX_HEAD_BYTES + 1,
    );

    assert!(reason_of(store.head(&revision())).contains("limit"));
}

#[test]
fn an_oversized_counter_file_stops_allocation() {
    let (_dir, state, store) = fresh();
    grow(&target_dir(&state).join("ids.json"), MAX_IDS_BYTES + 1);

    assert!(reason_of(store.allocate_id(IdKind::Claim)).contains("limit"));
}

#[test]
fn an_oversized_journal_is_refused_before_it_is_read() {
    let dir = tempfile::TempDir::new().expect("dir");
    let path = dir.path().join("journal.jsonl");
    fs::write(&path, b"").expect("create");
    grow(&path, MAX_JOURNAL_BYTES + 1);
    let journal = Journal::at(&path);

    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));
    let entry = JournalEntry::Transfer {
        call: RecordId::new("call-0001").expect("call"),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1),
    };
    assert!(matches!(journal.append(&entry), Err(Error::Corrupt { .. })));
}

#[test]
fn a_log_under_the_limit_is_still_read() {
    let (_dir, _state, store) = fresh();
    let digest: Digest = store.put_log(TEST_LOG).expect("put");
    assert_eq!(store.get_log(&digest).expect("get"), TEST_LOG);
}
