//! Offline recovery boundaries for model-call accounting and competing writers.

mod common;

use common::{TARGET, call_id, fresh, revision, run_one};
use hypertrial_contracts::{Cost, Digest, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::{JournalEntry, Store, TransferOutcome};
use serde_json::json;
use std::fs;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn intent(stage: &str) -> JournalEntry {
    JournalEntry::Intent {
        call: call_id(1),
        stage: Text::new(stage).unwrap(),
        worst_case: Cost::from_micro_dollars(5_000),
    }
}

fn transfer(stage: &str) -> JournalEntry {
    JournalEntry::Transfer {
        call: call_id(1),
        stage: Text::new(stage).unwrap(),
        model: Text::new("fixture-model").unwrap(),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1_200),
    }
}

#[test]
fn settlement_must_belong_to_the_intent_stage_on_append() {
    let (_temp, state, store) = fresh();
    let run = store.run_dir(&run_one()).unwrap();
    run.append_journal(&intent("claims-stated")).unwrap();
    let journal = state
        .join("targets")
        .join(TARGET)
        .join("runs/run-0001/journal.jsonl");
    let before = fs::read(&journal).unwrap();
    assert!(run.append_journal(&transfer("sources-disagree")).is_err());
    assert_eq!(fs::read(&journal).unwrap(), before);
}

#[test]
fn replay_rejects_a_settlement_with_a_different_stage() {
    let (_temp, state, store) = fresh();
    store
        .allocate_id(hypertrial_orchestration::ports::IdKind::Run)
        .unwrap();
    let run = store.run_dir(&run_one()).unwrap();
    run.append_journal(&intent("claims-stated")).unwrap();
    let journal = state
        .join("targets")
        .join(TARGET)
        .join("runs/run-0001/journal.jsonl");
    // A forged complete line must fail when replayed, not settle the earlier
    // reservation under a different stage.
    run.append_journal(&transfer("claims-stated")).unwrap();
    let valid = fs::read_to_string(&journal).unwrap();
    let (intent_line, transfer_line) = valid.split_once('\n').unwrap();
    let bad = format!(
        "{}\n{}",
        intent_line,
        transfer_line.replace("claims-stated", "sources-disagree")
    );
    fs::write(&journal, bad).unwrap();
    drop(store);
    let reopened = Store::open(&state, TARGET).unwrap();
    assert!(
        reopened
            .run_dir(&run_one())
            .unwrap()
            .journal_entries()
            .is_err()
    );
}

#[test]
fn competing_resumes_cannot_both_hold_the_store_writer_lock() {
    let (_temp, state, store) = fresh();
    drop(store);
    let (send, receive) = mpsc::channel();
    let mut workers = Vec::new();
    let mut releases = Vec::new();
    for _ in 0..2 {
        let state = state.clone();
        let send = send.clone();
        let (release, wait) = mpsc::channel::<()>();
        releases.push(release);
        workers.push(std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                let store = Store::open(&state, TARGET);
                let status = match &store {
                    Ok(_) => "opened".to_owned(),
                    Err(Error::Locked { .. }) => "locked".to_owned(),
                    Err(other) => format!("unexpected store error: {other}"),
                };
                let _ = send.send(status);
                let _ = wait.recv_timeout(Duration::from_secs(30));
            });
            if result.is_err() {
                let _ = send.send("worker panicked".to_owned());
            }
        }));
    }
    drop(send);
    let results = [
        receive.recv_timeout(Duration::from_secs(10)),
        receive.recv_timeout(Duration::from_secs(10)),
    ];
    drop(releases);
    for worker in workers {
        worker.join().unwrap();
    }
    let [first, second] = results;
    let mut results = [first.unwrap(), second.unwrap()];
    results.sort();
    assert_eq!(results, ["locked", "opened"]);
    assert!(
        Store::open(&state, TARGET).is_ok(),
        "a finished writer releases its lock"
    );
}

// Invoked by the parent test in a disposable process. The ready marker is
// created only after the actual journal append has completed and synced.
#[test]
fn recovery_subprocess_writer() {
    let Some(state) = std::env::var_os("HYPERTRIAL_TEST_RECOVERY_STATE") else {
        return;
    };
    let ready = std::env::var_os("HYPERTRIAL_TEST_RECOVERY_READY").unwrap();
    let store = Store::open(std::path::Path::new(&state), TARGET).unwrap();
    let run = store.run_dir(&run_one()).unwrap();
    run.append_index(r#"{"kind":"run","run":"run-0001","build":"b","search":"off"}"#)
        .unwrap();
    run.append_journal(&intent("claims-stated")).unwrap();
    let boundary =
        std::env::var("HYPERTRIAL_TEST_RECOVERY_BOUNDARY").unwrap_or_else(|_| "intent".to_owned());
    if boundary == "reply" || boundary == "settled" {
        let payload = json!({
            "call": call_id(1).as_str(),
            "model": "fixture-model",
            "cost": "0.001200",
            "prompt_version": "fixture-v1",
            "value": {"claims": []}
        });
        let bytes = serde_json_canonicalizer::to_vec(&payload).unwrap();
        let digest = store.put_log(&bytes).unwrap();
        let entry = json!({
            "kind": "reply",
            "key": "fixture-request",
            "call": call_id(1).as_str(),
            "log": digest.to_string()
        });
        run.append_index(
            &String::from_utf8(serde_json_canonicalizer::to_vec(&entry).unwrap()).unwrap(),
        )
        .unwrap();
    }
    if boundary == "settled" {
        run.append_journal(&transfer("claims-stated")).unwrap();
    }
    assert!(matches!(boundary.as_str(), "intent" | "reply" | "settled"));
    let ready = std::path::PathBuf::from(ready);
    let temporary = ready.with_extension("pending");
    fs::write(&temporary, boundary).unwrap();
    fs::rename(temporary, ready).unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn killed_writer_releases_lock_and_preserves_its_unsettled_reservation() {
    let (temp, state, store) = fresh();
    store
        .allocate_id(hypertrial_orchestration::ports::IdKind::Run)
        .unwrap();
    drop(store);
    let ready = temp.path().join("child-ready");
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "recovery_subprocess_writer", "--nocapture"])
        .env("HYPERTRIAL_TEST_RECOVERY_STATE", &state)
        .env("HYPERTRIAL_TEST_RECOVERY_READY", &ready)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut child = ChildGuard(child);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "writer did not report readiness");
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "writer exited before readiness"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(
        Store::open(&state, TARGET),
        Err(Error::Locked { .. })
    ));
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());

    let reopened = Store::open(&state, TARGET).unwrap();
    assert_eq!(reopened.unsettled_call().unwrap(), Some(call_id(1)));
    let run = reopened.run_dir(&run_one()).unwrap();
    assert_eq!(
        run.journal_entries().unwrap(),
        vec![intent("claims-stated")]
    );
    run.append_journal(&transfer("claims-stated")).unwrap();
    assert_eq!(reopened.unsettled_call().unwrap(), None);
    drop(reopened);

    let last = Store::open(&state, TARGET).unwrap();
    assert_eq!(last.unsettled_call().unwrap(), None);
    assert_eq!(
        last.run_dir(&run_one()).unwrap().journal_entries().unwrap(),
        vec![intent("claims-stated"), transfer("claims-stated")]
    );
}

#[test]
fn killed_writer_preserves_indexed_reply_and_settlement_boundaries() {
    for boundary in ["reply", "settled"] {
        let (temp, state, store) = fresh();
        store
            .allocate_id(hypertrial_orchestration::ports::IdKind::Run)
            .unwrap();
        drop(store);
        let ready = temp.path().join("child-ready");
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "recovery_subprocess_writer", "--nocapture"])
            .env("HYPERTRIAL_TEST_RECOVERY_STATE", &state)
            .env("HYPERTRIAL_TEST_RECOVERY_READY", &ready)
            .env("HYPERTRIAL_TEST_RECOVERY_BOUNDARY", boundary)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut child = ChildGuard(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "writer did not reach {boundary}");
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "writer exited before {boundary}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(&ready).unwrap(), boundary);
        assert!(matches!(
            Store::open(&state, TARGET),
            Err(Error::Locked { .. })
        ));
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());

        let reopened = Store::open(&state, TARGET).unwrap();
        assert_eq!(
            reopened.head(&revision()).unwrap(),
            None,
            "no head was invented"
        );
        let run = reopened.run_dir(&run_one()).unwrap();
        let lines = run.index_lines().unwrap();
        assert_eq!(
            lines.len(),
            2,
            "no completion or repeated reply was invented"
        );
        let entry: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(entry["kind"], "reply");
        assert_eq!(entry["call"], call_id(1).as_str());
        let digest = Digest::from_hex(entry["log"].as_str().unwrap()).unwrap();
        let reply: serde_json::Value =
            serde_json::from_slice(&reopened.get_log(&digest).unwrap()).unwrap();
        assert_eq!(reply["cost"], "0.001200");
        assert_eq!(reply["value"], json!({"claims": []}));
        let expected = if boundary == "reply" {
            assert_eq!(reopened.unsettled_call().unwrap(), Some(call_id(1)));
            vec![intent("claims-stated")]
        } else {
            assert_eq!(reopened.unsettled_call().unwrap(), None);
            vec![intent("claims-stated"), transfer("claims-stated")]
        };
        assert_eq!(run.journal_entries().unwrap(), expected);
        if boundary == "settled" {
            assert!(run.append_journal(&transfer("claims-stated")).is_err());
            assert_eq!(
                run.journal_entries().unwrap(),
                expected,
                "duplicate settlement must not be written"
            );
        }
        drop(reopened);
        let again = Store::open(&state, TARGET).unwrap();
        assert_eq!(
            again
                .run_dir(&run_one())
                .unwrap()
                .journal_entries()
                .unwrap(),
            expected
        );
        assert_eq!(
            again.run_dir(&run_one()).unwrap().index_lines().unwrap(),
            lines
        );
    }
}
