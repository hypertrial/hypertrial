//! Recovery fixtures exercise the public feedback journal API in a separate process.
use hypertrial_contracts::Digest;
use hypertrial_decision::review::feedback::{Event, Kind};
use hypertrial_orchestration::feedback::{
    append, decode, encode, protect_legacy_writers, read, reconcile,
};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    path::Path,
};

// Documented physical header. Digest pins cover only the following logical journal.
const READ_BARRIER: &[u8] = b"hypertrial-feedback-v2\n";
const LEGACY_BARRIER: &[u8] = b"hypertrial-feedback-v2\n";
fn event(n: u64) -> Event {
    Event {
        version: 1,
        id: Digest::of_bytes(&n.to_be_bytes()),
        sequence: n,
        week: 1,
        kind: Kind::MissedBug {
            bug: Digest::of_bytes(&[n as u8]),
            evidence: Digest::of_bytes(b"proof"),
        },
    }
}
fn journal_dir() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}
#[test]
fn committed_journal_loss_or_truncation_never_resets_usage() {
    let d = journal_dir();
    let empty = Digest::of_bytes(b"");
    let tip = append(d.path(), empty, &event(1), 2, &|_| true).unwrap();
    let path = d.path().join("feedback.jsonl");
    let original = fs::read(&path).unwrap();
    fs::write(&path, b"").unwrap();
    assert!(
        read(d.path(), 2, &|_| true).is_err(),
        "truncation reset the journal"
    );
    fs::write(&path, &original).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(
        read(d.path(), 2, &|_| true).is_err(),
        "deletion reset the journal"
    );
    fs::write(&path, original).unwrap();
    assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
}
fn prepare_interruption(dir: &Path, event: &Event) -> (Vec<u8>, Vec<u8>) {
    let physical = fs::read(dir.join("feedback.jsonl")).unwrap();
    let previous = physical.strip_prefix(READ_BARRIER).unwrap().to_vec();
    let line = encode(event).unwrap();
    let mut next = previous.clone();
    next.extend_from_slice(&line);
    next.push(b'\n');
    let pending = json!({
        "previous": Digest::of_bytes(&previous).to_string(),
        "previous_len": previous.len(),
        "next": Digest::of_bytes(&next).to_string(),
        "event": String::from_utf8(line).unwrap(),
    });
    fs::write(
        dir.join("feedback.pending"),
        serde_json_canonicalizer::to_vec(&pending).unwrap(),
    )
    .unwrap();
    (previous, next)
}
fn pending_prefix_len(dir: &Path) -> u64 {
    serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join("feedback.pending")).unwrap())
        .unwrap()["previous_len"]
        .as_u64()
        .unwrap()
}
#[test]
fn interrupted_transactions_recover_once_and_only_with_authenticated_events() {
    for existing in [false, true] {
        for phase in 0..=3 {
            let d = journal_dir();
            let prior = if existing {
                append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
                event(2)
            } else {
                protect_legacy_writers(d.path()).unwrap();
                event(1)
            };
            let (_, next) = prepare_interruption(d.path(), &prior);
            if phase == 1 {
                let partial = usize::try_from(pending_prefix_len(d.path())).unwrap() + 3;
                fs::write(
                    d.path().join("feedback.jsonl"),
                    [READ_BARRIER, &next[..partial]].concat(),
                )
                .unwrap();
            } else if phase >= 2 {
                fs::write(
                    d.path().join("feedback.jsonl"),
                    [READ_BARRIER, &next].concat(),
                )
                .unwrap();
            }
            if phase >= 3 {
                fs::write(
                    d.path().join("feedback.anchor"),
                    Digest::of_bytes(&next).to_string(),
                )
                .unwrap();
            }
            assert!(read(d.path(), 2, &|_| true).is_err());
            assert!(reconcile(d.path(), 2, &|_| false).is_err());
            reconcile(d.path(), 2, &|_| true).unwrap();
            assert_eq!(
                read(d.path(), 2, &|_| true).unwrap().0,
                Digest::of_bytes(&next)
            );
            reconcile(d.path(), 2, &|_| true).unwrap();
            assert_eq!(
                fs::read(d.path().join("feedback.jsonl")).unwrap(),
                [READ_BARRIER, &next].concat()
            );
        }
    }
}
#[test]
fn interrupted_transaction_does_not_restore_a_truncated_committed_journal() {
    let d = journal_dir();
    let tip = append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
    let (_, next) = prepare_interruption(d.path(), &event(2));
    fs::write(
        d.path().join("feedback.anchor"),
        Digest::of_bytes(&next).to_string(),
    )
    .unwrap();
    assert!(reconcile(d.path(), 2, &|_| true).is_err());
    assert_ne!(tip, Digest::of_bytes(&next));
}
#[test]
fn interrupted_unpublished_transaction_can_be_replaced() {
    let d = journal_dir();
    fs::write(
        d.path().join("feedback.pending.new"),
        b"partial transaction",
    )
    .unwrap();
    let tip = append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
    assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
}
#[test]
fn inactive_os_lock_file_allows_resume_but_active_lock_blocks() {
    let d = journal_dir();
    protect_legacy_writers(d.path()).unwrap();
    let held = OpenOptions::new()
        .write(true)
        .open(d.path().join("feedback.lock.v2"))
        .unwrap();
    held.try_lock().unwrap();
    assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).is_err());
    drop(held);
    assert!(d.path().join("feedback.lock.v2").exists());
    assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).is_ok());
}
#[test]
fn legacy_barrier_blocks_old_writers_and_holds_if_removed() {
    let d = journal_dir();
    protect_legacy_writers(d.path()).unwrap();
    assert!(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(d.path().join("feedback.lock"))
            .is_err()
    );
    let tip = append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
    assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
    fs::remove_file(d.path().join("feedback.lock")).unwrap();
    assert!(read(d.path(), 2, &|_| true).is_err());
    let other = journal_dir();
    protect_legacy_writers(other.path()).unwrap();
    fs::remove_file(other.path().join("feedback-protected-v2")).unwrap();
    assert!(read(other.path(), 2, &|_| true).is_err());
    assert!(protect_legacy_writers(other.path()).is_err());
    assert!(append(d.path(), tip, &event(2), 2, &|_| true).is_err());
    assert!(read(d.path(), 2, &|_| true).is_err());
}
#[test]
fn read_barrier_preserves_legacy_bytes_and_prevents_old_callbacks() {
    let d = journal_dir();
    let mut original = encode(&event(1)).unwrap();
    original.push(b'\n');
    fs::write(d.path().join("feedback.jsonl"), &original).unwrap();
    let tip = Digest::of_bytes(&original);
    fs::write(d.path().join("feedback.anchor"), tip.to_string()).unwrap();
    protect_legacy_writers(d.path()).unwrap();
    assert_eq!(read(d.path(), 3, &|_| true).unwrap().0, tip);
    let physical = fs::read(d.path().join("feedback.jsonl")).unwrap();
    assert_eq!(physical, [READ_BARRIER, original.as_slice()].concat());
    // The previous reader decodes every line before reaching callbacks.
    let callbacks = std::cell::Cell::new(0);
    let old_read: Result<(), Box<dyn std::error::Error>> = (|| {
        let events = physical
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(decode)
            .collect::<Result<Vec<_>, _>>()?;
        for _ in events {
            callbacks.set(callbacks.get() + 1);
        }
        Ok(())
    })();
    assert!(old_read.is_err());
    assert_eq!(callbacks.get(), 0);
}
#[test]
fn interrupted_barrier_upgrade_does_not_open_unprotected_journal() {
    let d = journal_dir();
    fs::write(d.path().join("feedback.lock"), LEGACY_BARRIER).unwrap();
    fs::write(d.path().join("feedback-protected-v2"), LEGACY_BARRIER).unwrap();
    fs::write(d.path().join("feedback.jsonl"), b"").unwrap();
    assert!(read(d.path(), 3, &|_| true).is_err());
    assert!(protect_legacy_writers(d.path()).is_err());
    assert!(read(d.path(), 3, &|_| true).is_err());
    assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 3, &|_| true).is_err());
}
