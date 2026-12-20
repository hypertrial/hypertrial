//! Size limits. A file over its limit is refused before it is read, and a write over the limit is refused before it is
//! written.

mod common;

use common::*;
use hypertrial_contracts::Digest;
use hypertrial_contracts::{Cost, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::ports::IdKind;
use hypertrial_orchestration::store::{
    JournalEntry, MAX_HEAD_BYTES, MAX_IDS_BYTES, MAX_INDEX_BYTES, MAX_INDEX_LINE_BYTES,
    MAX_JOURNAL_BYTES, MAX_LOG_BYTES, MAX_MANIFEST_BYTES, MAX_OBJECT_BYTES, TransferOutcome,
};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::FileExt;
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

/// The journal entry the limit tests append.
fn small_entry() -> JournalEntry {
    JournalEntry::Transfer {
        call: call_id(1),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1),
    }
}

#[test]
fn an_oversized_journal_is_refused_before_it_is_read() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let path = run_dir_of(&state, "run-0001").join("journal.jsonl");
    plant(&path, b"");
    grow(&path, MAX_JOURNAL_BYTES + 1);

    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
    assert!(matches!(
        run.append_journal(&intent_for_limits()),
        Err(Error::Corrupt { .. })
    ));
    assert_eq!(
        fs::metadata(&path).expect("meta").len(),
        MAX_JOURNAL_BYTES + 1,
        "the refused append wrote nothing"
    );
}

#[test]
fn a_journal_torn_tail_is_removed_before_the_size_check_so_the_append_fits() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent_for_limits())
        .expect("first append");
    let path = run_dir_of(&state, "run-0001").join("journal.jsonl");
    let complete = fs::metadata(&path).expect("meta").len();
    // A torn tail that takes the raw file to the limit. Without the repair first, the append would not fit.
    grow(&path, MAX_JOURNAL_BYTES - 10);

    run.append_journal(&small_entry())
        .expect("the append fits once the torn tail is removed");
    let notices = store.take_repairs();
    assert_eq!(notices.len(), 1, "the removal is reported: {notices:?}");
    assert_eq!(notices[0].path, "runs/run-0001/journal.jsonl");
    assert!(notices[0].reason.contains("torn"), "{}", notices[0].reason);
    assert_eq!(run.journal_entries().expect("entries").len(), 2);
    assert!(fs::metadata(&path).expect("meta").len() < complete + 1_000);
}

/// The intent the journal limit tests write first, so that their transfer pairs with it.
fn intent_for_limits() -> JournalEntry {
    JournalEntry::Intent {
        call: call_id(1),
        stage: Text::new("claims-stated").expect("stage"),
        worst_case: Cost::from_micro_dollars(5),
    }
}

#[test]
fn an_oversized_index_is_refused_before_it_is_read() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let path = run_dir_of(&state, "run-0001").join("index.jsonl");
    plant(&path, b"");
    grow(&path, MAX_INDEX_BYTES + 1);

    assert!(reason_of(run.index_lines()).contains("limit"));
    assert!(
        store.verify().faults.iter().any(
            |fault| fault.path == "runs/run-0001/index.jsonl" && fault.reason.contains("limit")
        ),
        "verify reports the index"
    );
}

#[test]
fn an_index_line_over_the_limit_is_refused_on_write_and_nothing_is_created() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let too_long = "x".repeat(MAX_INDEX_LINE_BYTES as usize + 1);
    assert!(matches!(
        run.append_index(&too_long),
        Err(Error::Encode { .. })
    ));
    assert!(
        !run_dir_of(&state, "run-0001").exists(),
        "a refused line creates no run directory"
    );
}

#[test]
fn an_index_append_that_would_pass_the_limit_is_refused_before_it_writes() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let path = run_dir_of(&state, "run-0001").join("index.jsonl");
    plant(&path, b"");
    // One complete line that fills the file to within 5 bytes of the limit. A torn tail would be removed instead.
    grow(&path, MAX_INDEX_BYTES - 5);
    OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .write_all_at(b"\n", MAX_INDEX_BYTES - 6)
        .expect("end the line");

    assert!(matches!(
        run.append_index("0123456789"),
        Err(Error::Encode { .. })
    ));
    assert_eq!(
        fs::metadata(&path).expect("meta").len(),
        MAX_INDEX_BYTES - 5
    );
}

#[test]
fn a_log_under_the_limit_is_still_read() {
    let (_dir, _state, store) = fresh();
    let digest: Digest = store.put_log(TEST_LOG).expect("put");
    assert_eq!(store.get_log(&digest).expect("get"), TEST_LOG);
}
