//! The waiting-queue fixture from the contracts crate, and JSON edits to it. Shared by this crate's tests only.

#![allow(dead_code)]

use hypertrial_contracts::{Network, Record, RecordId, Symbol};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The contracts crate's fixture: the waiting-queue network at revision 1, as a JSON array.
pub const FIXTURE: &str = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");

/// The fixture's revision.
pub const REV: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";

/// A second revision, for records that come from a later network.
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

/// Sets a top-level field of the record with identifier `id`.
pub fn set_field(values: &mut [Value], id: &str, field: &str, new: Value) {
    let record = values
        .iter_mut()
        .find(|value| value["id"] == id)
        .unwrap_or_else(|| panic!("no record {id}"));
    record[field] = new;
}

/// Removes the record with identifier `id`.
pub fn remove(values: &mut Vec<Value>, id: &str) {
    values.retain(|value| value["id"] != id);
}

/// Copies the claim chain of the fixture (claim, obligation, check, result and the three edges that join them) under
/// new identifiers with `-{suffix}` appended, and adds a `depends_on` edge from the copy to `claim-full-rejects`.
pub fn add_dependent_chain(values: &mut Vec<Value>, suffix: &str) {
    const CHAIN: [&str; 7] = [
        "claim-full-rejects",
        "obligation-size-unchanged",
        "check-full-enqueue",
        "result-full-enqueue-r1",
        "edge-full-derives-size",
        "edge-check-discharges-size",
        "edge-result-evidences-check",
    ];
    let renamed = |text: &str| -> Option<String> {
        CHAIN.contains(&text).then(|| format!("{text}-{suffix}"))
    };
    let mut copies = Vec::new();
    for source in CHAIN {
        let mut copy = value_of(values, source);
        let new_id = renamed(source).expect("chain ids are renamed");
        copy["id"] = json!(new_id);
        for field in ["from", "to"] {
            if let Some(text) = copy.get(field).and_then(Value::as_str).map(str::to_owned)
                && let Some(new_text) = renamed(&text)
            {
                copy[field] = json!(new_text);
            }
        }
        copies.push(copy);
    }
    copies.push(json!({
        "type": "depends_on",
        "id": format!("edge-{suffix}-depends-full"),
        "revision": REV,
        "provenance": "engine",
        "from": format!("claim-full-rejects-{suffix}"),
        "to": "claim-full-rejects"
    }));
    values.extend(copies);
}

/// The set of symbols named.
pub fn symbols(names: &[&str]) -> BTreeSet<Symbol> {
    names.iter().map(|name| symbol(name)).collect()
}

/// The fixture's records without its results and the `evidences` edges to them. A network cannot hold results at a
/// revision other than its own, and a result belongs to a run, so the tests that move the revision or judge a fresh run
/// use this.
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

/// Applies `edit` to the record with identifier `id`.
pub fn edit(values: &mut [Value], id: &str, edit: impl FnOnce(&mut Value)) {
    let record = values
        .iter_mut()
        .find(|value| value["id"] == id)
        .unwrap_or_else(|| panic!("no record {id}"));
    edit(record);
}

/// Symbol changes from `from` to `to` in which the fixture's three symbols did not change.
pub fn same_symbols(from: &str, to: &str) -> hypertrial_evidence::SymbolChanges {
    use hypertrial_evidence::{SymbolChange, SymbolChanges};
    let states = [ENQUEUE, DEQUEUE, WAITING_QUEUE]
        .into_iter()
        .map(|name| (symbol(name), SymbolChange::Same))
        .collect();
    SymbolChanges::new(
        hypertrial_contracts::Revision::new(from).expect("a revision"),
        hypertrial_contracts::Revision::new(to).expect("a revision"),
        states,
    )
}
