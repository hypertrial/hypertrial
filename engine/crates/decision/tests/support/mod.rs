//! The waiting-queue fixture from the contracts crate, and JSON edits and runs built on it. Shared by this crate's tests.

#![allow(dead_code)]

use hypertrial_contracts::{CheckResult, Network, Record, RecordId, Revision, Symbol};
use hypertrial_evidence::{SymbolChange, SymbolChanges};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The contracts crate's fixture: the waiting-queue network at revision 1, as a JSON array.
pub const FIXTURE: &str = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");

/// The fixture's revision.
pub const REV: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";

/// A second revision, the one the new runs and the new network are at.
pub const NEW_REV: &str = "0123456789abcdef0123456789abcdef01234567";

pub const ENQUEUE: &str = "waiting_queue.WaitingQueue.enqueue";
pub const DEQUEUE: &str = "waiting_queue.WaitingQueue.dequeue";
pub const WAITING_QUEUE: &str = "waiting_queue.WaitingQueue";

pub fn fixture_values() -> Vec<Value> {
    serde_json::from_str(FIXTURE).expect("the fixture is a JSON array")
}

pub fn value_of(values: &[Value], id: &str) -> Value {
    values
        .iter()
        .find(|value| value["id"] == id)
        .unwrap_or_else(|| panic!("no record {id}"))
        .clone()
}

pub fn id(text: &str) -> RecordId {
    RecordId::new(text).expect("a valid record id")
}

pub fn symbol(text: &str) -> Symbol {
    Symbol::new(text).expect("a valid symbol")
}

pub fn revision(text: &str) -> Revision {
    Revision::new(text).expect("a valid revision")
}

pub fn symbols(names: &[&str]) -> BTreeSet<Symbol> {
    names.iter().map(|name| symbol(name)).collect()
}

/// Builds a network from JSON values. Panics when a value or the network is invalid.
pub fn network_of(values: &[Value]) -> Network {
    let records = values
        .iter()
        .map(|value| Record::from_value(value).expect("every record is valid"))
        .collect();
    Network::new(records).expect("the network is valid")
}

pub fn fixture_network() -> Network {
    network_of(&fixture_values())
}

/// Removes the record with identifier `id`.
pub fn remove(values: &mut Vec<Value>, id: &str) {
    values.retain(|value| value["id"] != id);
}

/// Applies `edit` to the record with identifier `id`.
pub fn edit(values: &mut [Value], id: &str, edit: impl FnOnce(&mut Value)) {
    let record = values
        .iter_mut()
        .find(|value| value["id"] == id)
        .unwrap_or_else(|| panic!("no record {id}"));
    edit(record);
}

/// The fixture's records without its results and the `evidences` edges to them.
pub fn without_results(values: &[Value]) -> Vec<Value> {
    values
        .iter()
        .filter(|value| value["type"] != "result" && value["type"] != "evidences")
        .cloned()
        .collect()
}

/// Sets the revision of every record.
pub fn at_revision(values: &mut [Value], revision: &str) {
    for value in values.iter_mut() {
        value["revision"] = json!(revision);
    }
}

/// The records of the next revision of `values`: results dropped, every record at `NEW_REV`, and a `succeeds` edge from
/// each claim to the same claim at `REV`, with the digest of the old record.
pub fn next_revision(values: &[Value]) -> Vec<Value> {
    let mut next = without_results(values);
    at_revision(&mut next, NEW_REV);
    let claims: Vec<Value> = values
        .iter()
        .filter(|value| value["type"] == "claim")
        .cloned()
        .collect();
    for claim in claims {
        let digest = Record::from_value(&claim)
            .expect("a claim")
            .digest()
            .expect("a digest");
        let name = claim["id"].as_str().expect("an id").to_owned();
        next.push(json!({
            "type": "succeeds",
            "id": format!("succeeds-{name}"),
            "revision": NEW_REV,
            "provenance": "engine",
            "from": name,
            "to": name,
            "to_revision": REV,
            "to_digest": serde_json::to_value(digest).expect("a digest"),
            "match": "same_subject"
        }));
    }
    next
}

/// Symbol changes from `from` to `to` in which the fixture's three symbols did not change.
pub fn same_symbols(from: &str, to: &str) -> SymbolChanges {
    let states = [ENQUEUE, DEQUEUE, WAITING_QUEUE]
        .into_iter()
        .map(|name| (symbol(name), SymbolChange::Same))
        .collect();
    SymbolChanges::new(revision(from), revision(to), states)
}

/// The fixture's symbols that resolve at the new revision: all three.
pub fn all_resolve() -> BTreeSet<Symbol> {
    symbols(&[ENQUEUE, DEQUEUE, WAITING_QUEUE])
}

/// A run of the fixture's check: a `CheckResult` built from the fixture's result, with the given outcomes at `NEW_REV`.
pub fn run(outcome: &str, control: &str, witness: bool) -> CheckResult {
    run_at(outcome, control, witness, NEW_REV)
}

pub fn run_at(outcome: &str, control: &str, witness: bool, at: &str) -> CheckResult {
    let mut value = value_of(&fixture_values(), "result-full-enqueue-r1");
    value["id"] = json!("run-of-check");
    value["outcome"] = json!(outcome);
    value["control_outcome"] = json!(control);
    value["witness_reached"] = json!(witness);
    value["revision"] = json!(at);
    match Record::from_value(&value).expect("a run") {
        Record::Result(result) => result,
        _ => panic!("the run is a result"),
    }
}

pub fn passing() -> CheckResult {
    run("passed", "failed", true)
}

pub fn failing() -> CheckResult {
    run("failed", "failed", true)
}

/// Runs keyed by check identifier.
pub fn runs(pairs: &[(&str, CheckResult)]) -> BTreeMap<RecordId, CheckResult> {
    pairs
        .iter()
        .map(|(check, run)| (id(check), run.clone()))
        .collect()
}
