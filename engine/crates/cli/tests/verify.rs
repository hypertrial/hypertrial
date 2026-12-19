//! The `verify` command on a good store, a corrupted store, a missing store and bad arguments.

use hypertrial_contracts::{
    Basis, Claim, ClaimStatus, Common, Digest, Provenance, Record, RecordId, Revision, Statement,
    Symbol, Text,
};
use hypertrial_orchestration::store::{NetworkManifest, NetworkOrigin, RecordRef, Store};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const REVISION: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";
const TARGET: &str = "waiting-queue";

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
        reused_results: Vec::new(),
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
    assert!(!output.stderr.is_empty(), "diagnostics go to stderr");
}

#[test]
fn verify_on_a_missing_store_exits_one_with_nothing_on_stdout() {
    let dir = TempDir::new().expect("dir");
    let state = dir.path().join("nothing");
    let state_text = state.to_str().expect("utf8 path");

    let output = hypertrial(&["verify", "--state", state_text, "--target", TARGET]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}

#[test]
fn bad_arguments_exit_two() {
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
    }
}
