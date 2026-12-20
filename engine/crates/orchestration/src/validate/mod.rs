//! Deterministic validation of model output. The model's reply is untrusted JSON: every value is checked here before it
//! becomes a record, even where the port has already validated the reply's shape.
//!
//! Each check returns a reason in words when it refuses a value. The build loop lists the reason in the rejected list
//! and never writes the value.

pub mod citations;
pub mod contract;
pub mod subjects;
pub mod traces;

use hypertrial_contracts::{InvalidValue, Text};
use serde_json::{Map, Value};

/// Requires `object` to have exactly the fields `keys`: no field outside them, and every one of them present.
pub fn exact_keys(object: &Map<String, Value>, keys: &[&str], what: &str) -> Result<(), String> {
    // Every unexpected field is named, so that a repair can fix them all at once.
    let extra: Vec<String> = object
        .keys()
        .filter(|key| !keys.contains(&key.as_str()))
        .map(|key| format!("`{key}`"))
        .collect();
    if !extra.is_empty() {
        return Err(format!(
            "{what} has the field{} {}, which {} not allowed",
            if extra.len() == 1 { "" } else { "s" },
            extra.join(", "),
            if extra.len() == 1 { "is" } else { "are" },
        ));
    }
    if let Some(missing) = keys.iter().find(|key| !object.contains_key(**key)) {
        return Err(format!("{what} lacks the field `{missing}`"));
    }
    Ok(())
}

/// The string `key` of `object`.
pub fn string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("`{key}` is not a string"))
}

/// The non-negative integer `key` of `object`, within `u32`.
pub fn integer(object: &Map<String, Value>, key: &str) -> Result<u32, String> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| format!("`{key}` is not a whole number"))
}

/// The array `key` of `object`.
pub fn array<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a Vec<Value>, String> {
    object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("`{key}` is not a list"))
}

/// The object `key` of `object`.
pub fn object<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a Map<String, Value>, String> {
    object
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| format!("`{key}` is not an object"))
}

/// The free text `value`, under the rule of [`Text`].
pub fn text(value: &str) -> Result<Text, String> {
    Text::new(value).map_err(|error: InvalidValue| format!("{value:?} is not valid text: {error}"))
}
