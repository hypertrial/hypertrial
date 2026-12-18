//! Helpers shared by the integration tests: the waiting-queue fixture, and edits to its JSON.

#![allow(dead_code)]

use hypertrial_contracts::Record;
use serde_json::Value;

/// The waiting-queue fixture at revision 1: fifteen records, as a JSON array.
pub const FIXTURE: &str = include_str!("../fixtures/waiting_queue.json");

/// The fixture as JSON values, in file order.
pub fn fixture_values() -> Vec<Value> {
    serde_json::from_str(FIXTURE).expect("the fixture is a JSON array")
}

/// The fixture record with identifier `id`, as an editable JSON value.
pub fn value_of(id: &str) -> Value {
    fixture_values()
        .into_iter()
        .find(|value| value["id"] == id)
        .unwrap_or_else(|| panic!("no fixture record {id}"))
}

/// The fixture records, validated.
pub fn fixture_records() -> Vec<Record> {
    fixture_values()
        .iter()
        .map(|value| Record::from_value(value).expect("every fixture record is valid"))
        .collect()
}

/// Removes a top-level field.
pub fn without(mut value: Value, field: &str) -> Value {
    value
        .as_object_mut()
        .expect("a record is an object")
        .remove(field);
    value
}

/// Sets a top-level field.
pub fn with(mut value: Value, field: &str, new: Value) -> Value {
    value
        .as_object_mut()
        .expect("a record is an object")
        .insert(field.to_owned(), new);
    value
}

/// Follows a path of object keys and array indexes, such as `["body", "steps", 0]`.
pub fn at_mut<'a>(mut value: &'a mut Value, path: &[&str]) -> &'a mut Value {
    for segment in path {
        value = match segment.parse::<usize>() {
            Ok(index) => &mut value[index],
            Err(_) => &mut value[*segment],
        };
    }
    value
}
