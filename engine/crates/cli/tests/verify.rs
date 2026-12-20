//! The `verify` command on a good store, a corrupted store, a missing store and bad arguments.

use hypertrial_contracts::{
    Basis, Claim, ClaimStatus, Common, Cost, Digest, Provenance, Record, RecordId, Revision,
    Statement, Symbol, Text,
};
use hypertrial_orchestration::ports::IdKind;
use hypertrial_orchestration::store::{
    JournalEntry, NetworkManifest, NetworkOrigin, RecordRef, Store, TransferOutcome,
};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tempfile::TempDir;

const REVISION: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";
const TARGET: &str = "waiting-queue";

/// The tests of this file run one at a time. A store's lock is an open file, and a child process that another test starts
/// can hold that file from its fork until its exec. A store opened just after that reads as `Locked`. Serial tests never
/// hold a store while another test starts a child.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hypertrial(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hypertrial"))
        .args(args)
        .output()
        .expect("run hypertrial")
}

/// A store with one claim, at a network that has a head.
fn good_store(state: &Path) -> Record {
    let revision = Revision::new(REVISION).expect("revision");
    let subject = Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol");
    let statement = Statement {
        subject: subject.clone(),
        condition: Text::new("the queue is full").expect("text"),
        guarantee: Text::new("enqueue rejects the new item").expect("text"),
    };
    let common = Common {
        id: RecordId::new("claim-full-rejects").expect("id"),
        revision: revision.clone(),
        provenance: Provenance::Engine,
    };
    let record = Record::Claim(
        Claim::new(
            common,
            subject,
            Basis::Stated,
            ClaimStatus::Proposed,
            statement,
        )
        .expect("claim"),
    );
    let store = Store::create(state, TARGET).expect("create");
    let digest = store.put_record(&record).expect("put");
    let manifest = NetworkManifest {
        revision: revision.clone(),
        origin: NetworkOrigin::Commit,
        snapshot_digest: Digest::of_bytes(b"snapshot"),
        previous: None,
        records: vec![RecordRef {
            id: record.id().clone(),
            digest,
        }],
    };
    let network = store.write_network(&manifest).expect("write network");
    store.set_head(&revision, &network).expect("head");
    record
}

fn object_path(state: &Path, record: &Record) -> PathBuf {
    let hex = record.digest().expect("digest").to_string();
    state
        .join("targets")
        .join(TARGET)
        .join("objects")
        .join(&hex[..2])
        .join(format!("{hex}.json"))
}

#[test]
fn version_is_unchanged() {
    let _serial = serial();
    let output = hypertrial(&["--version", "--json"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("utf8").trim(),
        format!(
            r#"{{"name":"hypertrial","version":"{}"}}"#,
            env!("CARGO_PKG_VERSION")
        )
    );
}

#[test]
fn verify_on_a_good_store_exits_zero_and_reports_ok() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    good_store(&state);
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["format"], "hypertrial-cli/1");
    assert_eq!(report["command"], "verify");
    assert_eq!(report["ok"], true);
    assert_eq!(report["faults"], serde_json::json!([]));
}

#[test]
fn verify_on_a_corrupted_store_exits_five_and_lists_the_faults() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    let record = good_store(&state);
    fs::write(object_path(&state, &record), b"tampered").expect("tamper");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(5));
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["ok"], false);
    assert!(!report["faults"].as_array().expect("faults").is_empty());
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert!(
        stderr.lines().any(|line| line.starts_with("fault verify ")),
        "stderr: {stderr}"
    );
}

#[test]
fn verify_on_a_missing_store_exits_one_with_nothing_on_stdout() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("nothing");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_one_error_line(&output);
}

#[test]
fn verify_writes_nothing_and_reports_a_leftover_temp_file_as_a_notice() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    let record = good_store(&state);
    let shard = object_path(&state, &record)
        .parent()
        .expect("shard")
        .to_path_buf();
    let temp = shard.join(".leftover.json.tmp-1-1");
    fs::write(&temp, b"partial").expect("temp");
    let ids_before = fs::read(state.join("targets").join(TARGET).join("ids.json")).expect("ids");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(0));
    assert!(temp.exists(), "verify must not sweep the store");
    assert_eq!(
        fs::read(state.join("targets").join(TARGET).join("ids.json")).expect("ids"),
        ids_before
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["notices"].as_array().expect("notices").len(), 1);
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert!(
        stderr
            .lines()
            .all(|line| line.starts_with("notice verify ")),
        "stderr: {stderr}"
    );
}

/// Asserts stderr is exactly one `error: ` line.
fn assert_one_error_line(output: &Output) {
    let stderr = String::from_utf8(output.stderr.clone()).expect("utf8");
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 1, "stderr: {stderr}");
    assert!(lines[0].starts_with("error: "), "stderr: {stderr}");
}

#[test]
fn bad_arguments_exit_two() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().to_str().expect("utf8 path").to_owned();
    let cases: Vec<Vec<&str>> = vec![
        vec!["verify"],
        vec!["verify", "--state", &state],
        vec!["verify", "--state", &state, "--target", TARGET, "extra"],
        vec!["verify", "--state", &state, "--target", "../escape"],
        vec![
            "verify", "--state", &state, "--state", &state, "--target", TARGET,
        ],
        vec!["bogus"],
    ];
    for args in cases {
        let output = hypertrial(&args);
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(output.stdout.is_empty(), "args {args:?}");
        assert_one_error_line(&output);
    }
}

/// Allocates run 1 from the store's counter, as a loop does, and writes its journal and index.
fn run_one_with_journal_and_index(state: &Path) {
    let store = Store::open(state, TARGET).expect("open");
    let run = store.allocate_id(IdKind::Run).expect("run id");
    let dir = store.run_dir(&run).expect("run dir");
    dir.append_journal(&JournalEntry::Intent {
        call: RecordId::new("call-run-0001-1").expect("call"),
        stage: Text::new("claims-stated").expect("stage"),
        worst_case: Cost::from_micro_dollars(5_000),
    })
    .expect("intent");
    dir.append_journal(&JournalEntry::Transfer {
        call: RecordId::new("call-run-0001-1").expect("call"),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1_200),
    })
    .expect("transfer");
    dir.append_index(r#"{"kind":"run","run":"run-0001","build":"b","search":"off"}"#)
        .expect("index");
}

fn run_journal(state: &Path) -> PathBuf {
    state
        .join("targets")
        .join(TARGET)
        .join("runs")
        .join("run-0001")
        .join("journal.jsonl")
}

#[test]
fn verify_accepts_a_run_directory_and_notices_its_other_files() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    good_store(&state);
    run_one_with_journal_and_index(&state);
    let other = state
        .join("targets")
        .join(TARGET)
        .join("runs")
        .join("run-0001")
        .join("run.json");
    fs::write(&other, b"{}").expect("other file");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["ok"], true);
    assert_eq!(report["faults"], serde_json::json!([]));
    assert_eq!(
        report["notices"],
        serde_json::json!([{
            "path": "runs/run-0001/run.json",
            "reason": "not a file the store checks in a run directory; left in place",
        }])
    );
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert_eq!(stderr.lines().count(), 1, "stderr: {stderr}");
    assert!(
        stderr.starts_with("notice verify runs/run-0001/run.json: "),
        "stderr: {stderr}"
    );
}

#[test]
fn verify_notices_a_torn_journal_tail_and_still_exits_zero() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    good_store(&state);
    run_one_with_journal_and_index(&state);
    let mut bytes = fs::read(run_journal(&state)).expect("journal");
    bytes.extend_from_slice(b"{\"kind\":\"tran");
    fs::write(run_journal(&state), bytes).expect("tear");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["ok"], true);
    assert!(
        report["notices"]
            .as_array()
            .expect("notices")
            .iter()
            .any(|notice| notice["path"] == "runs/run-0001/journal.jsonl"
                && notice["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("torn"))),
        "notices: {}",
        report["notices"]
    );
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("notice verify runs/run-0001/journal.jsonl: ")),
        "stderr: {stderr}"
    );
}

#[test]
fn verify_faults_a_malformed_journal_line_and_exits_five() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    good_store(&state);
    run_one_with_journal_and_index(&state);
    fs::write(run_journal(&state), b"{\"not\":\"an entry\"}\n").expect("malformed");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(5));
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["ok"], false);
    assert!(
        report["faults"]
            .as_array()
            .expect("faults")
            .iter()
            .any(|fault| fault["path"] == "runs/run-0001/journal.jsonl"),
        "faults: {}",
        report["faults"]
    );
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("fault verify runs/run-0001/journal.jsonl: ")),
        "stderr: {stderr}"
    );
}

#[test]
fn verify_faults_a_run_counter_below_its_run_directory() {
    let _serial = serial();
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("state");
    good_store(&state);
    fs::create_dir_all(
        state
            .join("targets")
            .join(TARGET)
            .join("runs")
            .join("run-0002"),
    )
    .expect("run dir");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert!(
        stderr.lines().any(|line| line.starts_with(
            "fault verify ids.json: the run counter is 0, below the issued id run-0002"
        )),
        "stderr: {stderr}"
    );
}
