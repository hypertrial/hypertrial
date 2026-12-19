//! Shared helpers for the store tests: a fresh store, the contracts fixture network, and a commit helper.
#![allow(dead_code)]

use hypertrial_contracts::{
    Basis, Claim, ClaimStatus, Common, Cost, Digest, Network, Provenance, Record, RecordId,
    Revision, Statement, Symbol, Text,
};
use hypertrial_orchestration::store::{NetworkManifest, NetworkOrigin, RecordRef, Store};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

/// The revision the contracts fixture is at.
pub const REVISION: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";
/// The target name the tests use.
pub const TARGET: &str = "waiting-queue";
/// The bytes of the log every fixture result names. The fixture's own digest is rewritten to this log's digest.
pub const TEST_LOG: &[u8] = b"log of one fixture run\n";

/// The revision as a typed value.
pub fn revision() -> Revision {
    Revision::new(REVISION).expect("fixture revision")
}

/// A temporary state directory, and a store created in it. Keep the `TempDir` alive for the store's life.
pub fn fresh() -> (TempDir, PathBuf, Store) {
    let dir = TempDir::new().expect("temp dir");
    let state = dir.path().join("state");
    let store = Store::create(&state, TARGET).expect("create store");
    (dir, state, store)
}

/// The target directory of a state directory.
pub fn target_dir(state: &std::path::Path) -> PathBuf {
    state.join("targets").join(TARGET)
}

/// The records of `tests/fixtures/waiting_queue.json`. Its one result names a log that is not in the repository, so
/// its `log_digest` is rewritten to the digest of [`TEST_LOG`]. Everything else is as the fixture has it.
pub fn fixture_records() -> Vec<Record> {
    let text = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");
    let values: Vec<Value> = serde_json::from_str(text).expect("fixture JSON");
    values
        .into_iter()
        .map(|mut value| {
            if value["type"] == "result" {
                value["log_digest"] = Value::String(Digest::of_bytes(TEST_LOG).to_string());
            }
            Record::from_value(&value).expect("fixture record")
        })
        .collect()
}

/// The common fields of a record made by the engine, at the fixture revision.
pub fn engine_common(id: &str) -> Common {
    Common {
        id: RecordId::new(id).expect("id"),
        revision: revision(),
        provenance: Provenance::Engine,
    }
}

/// A proposed claim about `enqueue`, with the given guarantee and basis. Its cost is `micro` millionths of a dollar.
pub fn claim(id: &str, guarantee: &str, basis: Basis, micro: u64) -> Record {
    let subject = Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol");
    let statement = Statement {
        subject: subject.clone(),
        condition: Text::new("the queue is full").expect("condition"),
        guarantee: Text::new(guarantee).expect("guarantee"),
    };
    let common = Common {
        id: RecordId::new(id).expect("id"),
        revision: revision(),
        provenance: Provenance::Model {
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("claim-v1").expect("prompt"),
            call: RecordId::new(&format!("call-{id}")).expect("call"),
            cost: Cost::from_micro_dollars(micro),
        },
    };
    Record::Claim(
        Claim::new(common, subject, basis, ClaimStatus::Proposed, statement).expect("claim"),
    )
}

/// The id of a record.
pub fn id_of(record: &Record) -> RecordId {
    record.id().clone()
}

/// A manifest for `records` at the fixture revision. Records are sorted by id.
pub fn manifest_for(records: &[Record]) -> NetworkManifest {
    let mut refs: Vec<RecordRef> = records
        .iter()
        .map(|record| RecordRef {
            id: id_of(record),
            digest: record.digest().expect("digest"),
        })
        .collect();
    refs.sort_by(|a, b| a.id.cmp(&b.id));
    NetworkManifest {
        revision: revision(),
        origin: NetworkOrigin::Commit,
        snapshot_digest: Digest::of_bytes(b"snapshot of the fixture"),
        previous: None,
        records: refs,
    }
}

/// Stores a canonical engine report that names `network` at `revision`, as a check or a revise does, and moves HEAD to the
/// network with that report. Returns the report's digest.
pub fn set_head_reported(store: &Store, revision: &Revision, network: &Digest) -> Digest {
    let bytes = serde_json_canonicalizer::to_vec(&serde_json::json!({
        "format": "hypertrial-engine-report/1",
        "run": null,
        "revision": revision.as_str(),
        "network": network.to_string(),
    }))
    .expect("canonical report");
    let report = store.put_report(&bytes).expect("report");
    store
        .set_head_reported(revision, network, &report)
        .expect("head");
    report
}

/// Stores the records and the log of every result, writes the network and moves HEAD to it. Returns the manifest and
/// the network digest.
pub fn commit(store: &Store, records: &[Record]) -> (NetworkManifest, Digest) {
    for record in records {
        store.put_record(record).expect("put record");
        if let Record::Result(_) = record {
            store.put_log(TEST_LOG).expect("put log");
        }
    }
    let manifest = manifest_for(records);
    let digest = store.write_network(&manifest).expect("write network");
    store.set_head(&revision(), &digest).expect("set head");
    (manifest, digest)
}

/// The fixture records with one more claim, whose id is counter-style (`clm-0007`), so the id counters are checked.
pub fn fixture_with_counter_claim() -> Vec<Record> {
    let mut records = fixture_records();
    records.push(claim(
        "clm-0007",
        "enqueue keeps the order",
        Basis::Stated,
        1,
    ));
    records
}

/// A revision the fixture is not at, for previous-network tests.
pub fn other_revision() -> Revision {
    Revision::new("0123456789abcdef0123456789abcdef01234567").expect("revision")
}

/// The network of `records`, validated.
pub fn network_of(records: &[Record]) -> Network {
    Network::new(records.to_vec()).expect("valid network")
}

/// The identifier of call `n` of run 1, as orchestration mints it: `call-<run>-<n>`.
pub fn call_id(n: u32) -> RecordId {
    RecordId::new(&format!("call-run-0001-{n}")).expect("call id")
}

/// The identifier of run 1.
pub fn run_one() -> RecordId {
    RecordId::new("run-0001").expect("run id")
}

/// The directory of a run under the target.
pub fn run_dir_of(state: &std::path::Path, run: &str) -> PathBuf {
    target_dir(state).join("runs").join(run)
}

/// Writes `bytes` to a file below the target, creating its parent directories. Used to plant torn or malformed lines.
pub fn plant(path: &std::path::Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
    fs::write(path, bytes).expect("plant");
}

/// The canonical bytes of a record's object file, by digest.
pub fn object_path(state: &std::path::Path, digest: &Digest) -> PathBuf {
    let hex = digest.to_string();
    target_dir(state)
        .join("objects")
        .join(&hex[..2])
        .join(format!("{hex}.json"))
}
