//! The journal of model calls, reached through a run directory: typed entries, canonical lines, a torn tail repaired by
//! the next append, lines that are refused, and a transfer that was not sent, which has no charge.

mod common;

use common::*;
use hypertrial_contracts::{Cost, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::{JournalEntry, TransferOutcome};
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
    assert!(run.append_journal(&intent(1)).expect("append").is_none());
    assert!(run.append_journal(&transfer(1)).expect("append").is_none());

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
    run.append_journal(&not_sent(1)).expect("append");

    assert_eq!(run.journal_entries().expect("entries"), vec![not_sent(1)]);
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

    let notice = run
        .append_journal(&transfer(1))
        .expect("append after the tear")
        .expect("a notice for the removed bytes");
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
