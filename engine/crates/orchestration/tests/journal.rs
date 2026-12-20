//! The journal of model calls, reached through a run directory: typed entries, canonical lines, a torn tail repaired by
//! the next append, lines that are refused, and a transfer that was not sent, which has no charge.

mod common;

use common::*;
use hypertrial_contracts::{Cost, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::{JournalEntry, Store, TransferOutcome};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

fn intent(call: u32) -> JournalEntry {
    JournalEntry::Intent {
        call: call_id(call),
        stage: Text::new("claims-stated").expect("stage"),
        worst_case: Cost::from_micro_dollars(5_000),
    }
}

fn transfer(call: u32) -> JournalEntry {
    JournalEntry::Transfer {
        call: call_id(call),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1_200),
    }
}

fn not_sent(call: u32) -> JournalEntry {
    JournalEntry::Transfer {
        call: call_id(call),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::NotSent,
        charged: Cost::from_micro_dollars(0),
    }
}

/// The journal of run 1 in `state`.
fn journal_file(state: &Path) -> std::path::PathBuf {
    run_dir_of(state, "run-0001").join("journal.jsonl")
}

fn append_raw(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .expect("open")
        .write_all(bytes)
        .expect("write");
}

#[test]
fn intents_and_transfers_round_trip_in_order_as_canonical_lines() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    assert!(run.journal_entries().expect("missing is empty").is_empty());
    run.append_journal(&intent(1)).expect("append");
    run.append_journal(&transfer(1)).expect("append");
    assert!(store.take_repairs().is_empty(), "no torn line was removed");

    assert_eq!(
        run.journal_entries().expect("entries"),
        vec![intent(1), transfer(1)]
    );
    let text = fs::read_to_string(journal_file(&state)).expect("text");
    assert_eq!(text.lines().count(), 2);
    assert!(text.ends_with('\n'));
}

#[test]
fn a_transfer_that_was_not_sent_round_trips_with_no_charge() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent(1)).expect("append");
    run.append_journal(&not_sent(1)).expect("append");

    assert_eq!(
        run.journal_entries().expect("entries"),
        vec![intent(1), not_sent(1)]
    );
    let text = fs::read_to_string(journal_file(&state)).expect("text");
    assert!(text.contains("\"outcome\":\"not_sent\""), "{text}");
}

#[test]
fn a_transfer_that_was_not_sent_but_is_charged_is_refused_on_append_and_on_read() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let charged = JournalEntry::Transfer {
        call: call_id(1),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::NotSent,
        charged: Cost::from_micro_dollars(1),
    };
    assert!(matches!(
        run.append_journal(&charged),
        Err(Error::Encode { .. })
    ));
    assert!(!journal_file(&state).exists(), "nothing was written");

    let line = serde_json_canonicalizer::to_vec(&json!({
        "kind": "transfer",
        "call": "call-run-0001-1",
        "stage": "s",
        "model": "m",
        "outcome": "not_sent",
        "charged": "0.000001",
    }))
    .expect("canonical");
    append_raw(&journal_file(&state), &[line, b"\n".to_vec()].concat());
    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_torn_tail_is_refused_on_read_and_removed_by_the_next_append_with_a_notice() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent(1)).expect("append");
    append_raw(
        &journal_file(&state),
        b"{\"call\":\"call-run-0001-2\",\"kind\":\"inte",
    );
    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));

    run.append_journal(&transfer(1))
        .expect("append after the tear");
    let notices = store.take_repairs();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let notice = &notices[0];
    assert!(notice.reason.contains("torn bytes"), "{notice:?}");
    assert_eq!(
        notice.path, "runs/run-0001/journal.jsonl",
        "the notice names the file relative to the target"
    );
    assert_eq!(
        run.journal_entries().expect("entries"),
        vec![intent(1), transfer(1)]
    );
}

#[test]
fn a_carriage_return_in_a_line_is_refused() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent(1)).expect("append");
    let text = fs::read_to_string(journal_file(&state))
        .expect("text")
        .replace('\n', "\r\n");
    fs::write(journal_file(&state), text).expect("rewrite");

    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_line_that_is_not_canonical_is_refused() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    plant(
        &journal_file(&state),
        b"{\"kind\": \"intent\", \"call\": \"call-run-0001-1\", \"stage\": \"s\", \"worst_case\": \"0.000001\"}\n",
    );

    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_line_with_an_unknown_kind_or_an_extra_field_is_refused() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let unknown = serde_json_canonicalizer::to_vec(&json!({"kind": "other"})).expect("canonical");
    plant(&journal_file(&state), &[unknown, b"\n".to_vec()].concat());
    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));

    let extra = serde_json_canonicalizer::to_vec(&json!({
        "kind": "intent",
        "call": "call-run-0001-1",
        "stage": "s",
        "worst_case": "0.000001",
        "extra": true,
    }))
    .expect("canonical");
    plant(&journal_file(&state), &[extra, b"\n".to_vec()].concat());
    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_line_with_a_malformed_cost_is_refused() {
    let (_dir, state, store) = fresh();
    let run = store.run_dir(&run_one()).expect("run dir");
    let line = serde_json_canonicalizer::to_vec(&json!({
        "kind": "intent",
        "call": "call-run-0001-1",
        "stage": "s",
        "worst_case": "not a cost",
    }))
    .expect("canonical");
    plant(&journal_file(&state), &[line, b"\n".to_vec()].concat());

    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
}

/// A fresh store whose run 1 is allocated, as a loop allocates it, so that its run directory is not a counter fault.
fn fresh_with_run() -> (tempfile::TempDir, std::path::PathBuf, Store) {
    let (dir, state, store) = fresh();
    store
        .allocate_id(hypertrial_orchestration::ports::IdKind::Run)
        .expect("run id");
    (dir, state, store)
}

/// Writes an intent and a transfer for call 1 through a run directory, and returns the journal's lines.
fn paired_lines(state: &Path, store: &Store) -> Vec<Vec<u8>> {
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent(1)).expect("intent");
    run.append_journal(&transfer(1)).expect("transfer");
    let bytes = fs::read(journal_file(state)).expect("read");
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .map(<[u8]>::to_vec)
        .collect()
}

fn reason_of_journal(result: Result<impl Sized, Error>) -> String {
    match result {
        Err(Error::Corrupt { reason, .. }) => reason,
        Err(other) => panic!("expected a corruption error, got {other}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn a_transfer_with_no_intent_before_it_is_refused_on_append_and_read_and_is_a_fault() {
    let (_dir, state, store) = fresh_with_run();
    let lines = paired_lines(&state, &store);
    let path = journal_file(&state);
    plant(&path, &lines[1]);

    assert!(
        reason_of_journal(
            store
                .run_dir(&run_one())
                .expect("run dir")
                .journal_entries()
        )
        .contains("has no intent before it")
    );
    assert!(
        store
            .verify()
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/journal.jsonl"
                && fault.reason.contains("has no intent before it")),
        "verify faults the journal"
    );

    fs::remove_file(&path).expect("remove");
    let run = store.run_dir(&run_one()).expect("run dir");
    let before = fs::read(&path).ok();
    assert!(reason_of_journal(run.append_journal(&transfer(1)).map(|_| ())).contains("no intent"));
    assert_eq!(fs::read(&path).ok(), before, "nothing was written");
}

#[test]
fn a_second_intent_or_a_second_transfer_for_a_call_is_refused_and_a_fault() {
    let (_dir, state, store) = fresh_with_run();
    let lines = paired_lines(&state, &store);
    let path = journal_file(&state);

    let mut doubled_intent = lines[0].clone();
    doubled_intent.extend_from_slice(&lines[0]);
    plant(&path, &doubled_intent);
    assert!(
        reason_of_journal(
            store
                .run_dir(&run_one())
                .expect("run dir")
                .journal_entries()
        )
        .contains("a second intent for call-run-0001-1")
    );
    assert!(
        store
            .verify()
            .faults
            .iter()
            .any(|fault| fault.reason.contains("a second intent")),
        "verify faults the second intent"
    );

    let mut doubled_transfer = lines[0].clone();
    doubled_transfer.extend_from_slice(&lines[1]);
    doubled_transfer.extend_from_slice(&lines[1]);
    plant(&path, &doubled_transfer);
    assert!(
        reason_of_journal(
            store
                .run_dir(&run_one())
                .expect("run dir")
                .journal_entries()
        )
        .contains("a second transfer for call-run-0001-1")
    );
    assert!(
        store
            .verify()
            .faults
            .iter()
            .any(|fault| fault.reason.contains("a second transfer")),
        "verify faults the second transfer"
    );
}

#[test]
fn an_append_that_would_not_pair_is_refused_and_writes_nothing() {
    let (_dir, state, store) = fresh_with_run();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent(1)).expect("intent");
    let path = journal_file(&state);
    let before = fs::read(&path).expect("read");

    assert!(
        reason_of_journal(run.append_journal(&intent(1)).map(|_| ())).contains("second intent")
    );
    assert_eq!(fs::read(&path).expect("read"), before);
}

#[test]
fn an_intent_with_no_transfer_is_valid_and_is_unsettled_until_its_transfer_is_written() {
    let (_dir, _state, store) = fresh_with_run();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_index(r#"{"kind":"run","run":"run-0001","build":"b","search":"off"}"#)
        .expect("the run line");
    run.append_journal(&intent(1)).expect("intent 1");
    run.append_journal(&intent(2)).expect("intent 2");
    run.append_journal(&transfer(1)).expect("transfer 1");

    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert_eq!(
        run.journal_entries_tolerant().expect("entries"),
        vec![intent(1), intent(2), transfer(1)]
    );

    run.append_journal(&transfer(2)).expect("transfer 2");
    assert_eq!(run.journal_entries().expect("entries").len(), 4);
}

#[test]
fn a_torn_transfer_leaves_its_intent_unsettled() {
    let (_dir, state, store) = fresh_with_run();
    let run = store.run_dir(&run_one()).expect("run dir");
    run.append_journal(&intent(1)).expect("intent");
    let path = journal_file(&state);
    let mut bytes = fs::read(&path).expect("read");
    bytes.extend_from_slice(b"{\"kind\":\"transfer\",\"ca");
    fs::write(&path, bytes).expect("tear");

    assert_eq!(
        run.journal_entries_tolerant().expect("entries"),
        vec![intent(1)]
    );
}
