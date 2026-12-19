//! The journal of model calls: typed entries, canonical lines, a torn tail repaired by the next append, and lines
//! that are refused.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::{Journal, JournalEntry, TransferOutcome};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use tempfile::TempDir;

fn intent(call: &str) -> JournalEntry {
    JournalEntry::Intent {
        call: RecordId::new(call).expect("call"),
        stage: Text::new("claims-stated").expect("stage"),
        worst_case: Cost::from_micro_dollars(5_000),
    }
}

fn transfer(call: &str) -> JournalEntry {
    JournalEntry::Transfer {
        call: RecordId::new(call).expect("call"),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1_200),
    }
}

fn journal_in(dir: &TempDir) -> (PathBuf, Journal) {
    let path = dir.path().join("journal.jsonl");
    let journal = Journal::at(&path);
    (path, journal)
}

fn append_raw(path: &PathBuf, bytes: &[u8]) {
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
    let dir = TempDir::new().expect("dir");
    let (path, journal) = journal_in(&dir);
    assert!(journal.entries().expect("missing is empty").is_empty());
    assert!(
        journal
            .append(&intent("call-0001"))
            .expect("append")
            .is_none()
    );
    assert!(
        journal
            .append(&transfer("call-0001"))
            .expect("append")
            .is_none()
    );

    assert_eq!(
        journal.entries().expect("entries"),
        vec![intent("call-0001"), transfer("call-0001")]
    );
    let text = fs::read_to_string(&path).expect("text");
    assert_eq!(text.lines().count(), 2);
    assert!(text.ends_with('\n'));
}

#[test]
fn a_torn_tail_is_refused_on_read_and_removed_by_the_next_append_with_a_notice() {
    let dir = TempDir::new().expect("dir");
    let (path, journal) = journal_in(&dir);
    journal.append(&intent("call-0001")).expect("append");
    append_raw(&path, b"{\"call\":\"call-0002\",\"kind\":\"inte");
    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));

    let notice = journal
        .append(&transfer("call-0001"))
        .expect("append after the tear")
        .expect("a notice for the removed bytes");
    assert!(notice.reason.contains("torn bytes"), "{notice:?}");
    assert_eq!(
        journal.entries().expect("entries"),
        vec![intent("call-0001"), transfer("call-0001")]
    );
}

#[test]
fn a_carriage_return_in_a_line_is_refused() {
    let dir = TempDir::new().expect("dir");
    let (path, journal) = journal_in(&dir);
    journal.append(&intent("call-0001")).expect("append");
    let text = fs::read_to_string(&path)
        .expect("text")
        .replace('\n', "\r\n");
    fs::write(&path, text).expect("rewrite");

    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_line_that_is_not_canonical_is_refused() {
    let dir = TempDir::new().expect("dir");
    let (path, journal) = journal_in(&dir);
    fs::write(
        &path,
        "{\"kind\": \"intent\", \"call\": \"call-0001\", \"stage\": \"s\", \"worst_case\": \"0.000001\"}\n",
    )
    .expect("write");

    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_line_with_an_unknown_kind_or_an_extra_field_is_refused() {
    let dir = TempDir::new().expect("dir");
    let (path, journal) = journal_in(&dir);
    let unknown = serde_json_canonicalizer::to_vec(&json!({"kind": "other"})).expect("canonical");
    fs::write(&path, [unknown, b"\n".to_vec()].concat()).expect("write");
    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));

    let extra = serde_json_canonicalizer::to_vec(&json!({
        "kind": "intent",
        "call": "call-0001",
        "stage": "s",
        "worst_case": "0.000001",
        "extra": true,
    }))
    .expect("canonical");
    fs::write(&path, [extra, b"\n".to_vec()].concat()).expect("write");
    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));
}

#[test]
fn a_line_with_a_malformed_cost_is_refused() {
    let dir = TempDir::new().expect("dir");
    let (path, journal) = journal_in(&dir);
    let line = serde_json_canonicalizer::to_vec(&json!({
        "kind": "intent",
        "call": "call-0001",
        "stage": "s",
        "worst_case": "not a cost",
    }))
    .expect("canonical");
    fs::write(&path, [line, b"\n".to_vec()].concat()).expect("write");

    assert!(matches!(journal.entries(), Err(Error::Corrupt { .. })));
}
