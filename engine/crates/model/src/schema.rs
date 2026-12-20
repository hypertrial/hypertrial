//! The JSON Schema subset a structured request may use, the removal of the keywords the Messages API rejects, and a
//! validator that checks a reply against the schema the caller asked for.
//!
//! A schema outside the subset is refused before any send. Keywords are read only where a schema is expected (the root,
//! `properties` values, `items`, `additionalProperties`), so a property that happens to be named `minimum` is left alone.

use serde_json::{Map, Value};
use std::cmp::Ordering;

/// Keywords that only annotate and never constrain the answer.
const ANNOTATIONS: [&str; 6] = [
    "title",
    "description",
    "$schema",
    "$comment",
    "default",
    "examples",
];
/// Keywords the validator checks but the Messages API does not accept. They are removed from the request and enforced
/// here, against the reply.
const CONSTRAINTS_STRIPPED: [&str; 7] = [
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minimum",
    "maximum",
    "multipleOf",
];
/// Keywords the validator checks and the request keeps.
const STRUCTURAL: [&str; 6] = [
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
];
const TYPES: [&str; 5] = ["string", "integer", "boolean", "object", "array"];

/// Refuses a schema that uses a keyword or form outside the supported subset.
pub(crate) fn check_supported(schema: &Value) -> Result<(), String> {
    match schema {
        Value::Bool(_) => Ok(()),
        Value::Object(map) => {
            for (key, value) in map {
                let known = ANNOTATIONS.contains(&key.as_str())
                    || CONSTRAINTS_STRIPPED.contains(&key.as_str())
                    || STRUCTURAL.contains(&key.as_str());
                if !known {
                    return Err(format!("the schema keyword {key} is not supported"));
                }
                match key.as_str() {
                    "type" => match value.as_str() {
                        Some(name) if TYPES.contains(&name) => {}
                        _ => return Err("the schema type is not supported".to_owned()),
                    },
                    "properties" => {
                        let properties = value.as_object().ok_or("properties must be an object")?;
                        for sub in properties.values() {
                            check_supported(sub)?;
                        }
                    }
                    "minLength" | "maxLength" | "minItems" | "maxItems" => {
                        if value.as_u64().is_none() {
                            return Err(format!("{key} must be a non-negative integer"));
                        }
                    }
                    "minimum" | "maximum" => {
                        if !value.is_number() {
                            return Err(format!("{key} must be a number"));
                        }
                        let integer_schema =
                            map.get("type").and_then(Value::as_str) == Some("integer");
                        if integer_schema && !(value.is_i64() || value.is_u64()) {
                            return Err(format!(
                                "{key} of an integer schema must be a whole number"
                            ));
                        }
                    }
                    "multipleOf" => {
                        if value.as_u64().is_none_or(|step| step < 1) {
                            return Err(
                                "multipleOf must be a whole number of at least 1".to_owned()
                            );
                        }
                    }
                    "items" => check_supported(value)?,
                    "additionalProperties" => check_supported(value)?,
                    "required" => {
                        let names = value.as_array().ok_or("required must be an array")?;
                        if !names.iter().all(Value::is_string) {
                            return Err("required must list names".to_owned());
                        }
                    }
                    "enum" if !value.is_array() => return Err("enum must be an array".to_owned()),
                    _ => {}
                }
            }
            Ok(())
        }
        _ => Err("a schema must be an object or a boolean".to_owned()),
    }
}

/// The schema with the constraints the Messages API rejects removed. Only schema positions are visited.
pub(crate) fn strip_unsupported(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, value) in map {
                if CONSTRAINTS_STRIPPED.contains(&key.as_str()) {
                    continue;
                }
                let kept = match key.as_str() {
                    "properties" => match value {
                        Value::Object(properties) => Value::Object(
                            properties
                                .iter()
                                .map(|(name, sub)| (name.clone(), strip_unsupported(sub)))
                                .collect(),
                        ),
                        other => other.clone(),
                    },
                    "items" | "additionalProperties" => strip_unsupported(value),
                    _ => value.clone(),
                };
                out.insert(key.clone(), kept);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Checks a reply against the requested schema. The reasons are fixed text, so no reply content reaches an error.
pub(crate) fn check_instance(schema: &Value, value: &Value) -> Result<(), &'static str> {
    match schema {
        Value::Bool(true) => Ok(()),
        Value::Bool(false) => Err("the reply is not allowed by the schema"),
        Value::Object(map) => check_object_schema(map, value),
        _ => Err("the schema is not supported"),
    }
}

fn check_object_schema(map: &Map<String, Value>, value: &Value) -> Result<(), &'static str> {
    if let Some(kind) = map.get("type").and_then(Value::as_str)
        && !type_matches(kind, value)
    {
        return Err("the reply has the wrong type");
    }
    if let Some(choices) = map.get("enum").and_then(Value::as_array)
        && !choices.contains(value)
    {
        return Err("the reply is not one of the allowed values");
    }
    if let Some(text) = value.as_str() {
        check_bounds(map, "minLength", "maxLength", text.chars().count() as u64)?;
    }
    if value.is_number() {
        if let Some(min) = map.get("minimum")
            && compare_numbers(value, min) == Some(Ordering::Less)
        {
            return Err("the reply is below the minimum");
        }
        if let Some(max) = map.get("maximum")
            && compare_numbers(value, max) == Some(Ordering::Greater)
        {
            return Err("the reply is above the maximum");
        }
        if let Some(step) = map.get("multipleOf")
            && !is_multiple(value, step)
        {
            return Err("the reply is not a multiple of the required step");
        }
    }
    if let Some(items) = value.as_array() {
        check_bounds(map, "minItems", "maxItems", items.len() as u64)?;
        if let Some(item_schema) = map.get("items") {
            for item in items {
                check_instance(item_schema, item)?;
            }
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(names) = map.get("required").and_then(Value::as_array) {
            for name in names.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err("the reply is missing a required property");
                }
            }
        }
        let properties = map.get("properties").and_then(Value::as_object);
        for (name, child) in object {
            match properties.and_then(|properties| properties.get(name)) {
                Some(sub) => check_instance(sub, child)?,
                None => match map.get("additionalProperties") {
                    Some(Value::Bool(false)) => return Err("the reply has an unexpected property"),
                    Some(sub @ Value::Object(_)) => check_instance(sub, child)?,
                    _ => {}
                },
            }
        }
    }
    Ok(())
}

fn check_bounds(
    map: &Map<String, Value>,
    min_key: &str,
    max_key: &str,
    size: u64,
) -> Result<(), &'static str> {
    if let Some(min) = map.get(min_key).and_then(Value::as_u64)
        && size < min
    {
        return Err("the reply is shorter than the schema allows");
    }
    if let Some(max) = map.get(max_key).and_then(Value::as_u64)
        && size > max
    {
        return Err("the reply is longer than the schema allows");
    }
    Ok(())
}

/// An integer held exactly, for JSON integers of either sign. Values beyond 64 bits are not integers here.
fn exact_integer(value: &Value) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
}

/// Orders two numbers. Integers compare exactly, so values above 2^53 are not rounded together. Other numbers compare as
/// floats.
fn compare_numbers(value: &Value, bound: &Value) -> Option<Ordering> {
    match (exact_integer(value), exact_integer(bound)) {
        (Some(left), Some(right)) => Some(left.cmp(&right)),
        _ => value.as_f64()?.partial_cmp(&bound.as_f64()?),
    }
}

/// Whether a number is a multiple of `step`. The step is positive, as `check_supported` requires. Integers are tested
/// exactly. Other numbers are tested with a small tolerance, which is the one approximation in the validator.
fn is_multiple(value: &Value, step: &Value) -> bool {
    match (exact_integer(value), exact_integer(step)) {
        (Some(number), Some(step)) => number % step == 0,
        _ => match (value.as_f64(), step.as_f64()) {
            (Some(number), Some(step)) => {
                let quotient = number / step;
                (quotient - quotient.round()).abs() <= 1e-9
            }
            _ => false,
        },
    }
}

fn type_matches(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integer_bounds_above_two_to_the_53_are_exact() {
        let schema = json!({"type": "integer", "minimum": 9_007_199_254_740_993_i64});
        assert!(check_instance(&schema, &json!(9_007_199_254_740_992_i64)).is_err());
        assert!(check_instance(&schema, &json!(9_007_199_254_740_993_i64)).is_ok());
        let step = json!({"type": "integer", "multipleOf": 2});
        assert!(check_instance(&step, &json!(9_007_199_254_740_993_i64)).is_err());
    }

    #[test]
    fn wrongly_typed_or_nonpositive_constraints_are_refused() {
        assert!(check_supported(&json!({"type": "string", "minLength": -1})).is_err());
        assert!(check_supported(&json!({"type": "string", "minLength": "2"})).is_err());
        assert!(check_supported(&json!({"type": "integer", "multipleOf": 0})).is_err());
        assert!(check_supported(&json!({"type": "integer", "multipleOf": -2})).is_err());
        assert!(check_supported(&json!({"type": "integer", "minimum": "1"})).is_err());
        assert!(
            check_supported(&json!({"type": "integer", "multipleOf": 2, "minimum": 0})).is_ok()
        );
    }

    #[test]
    fn keywords_outside_the_subset_are_refused() {
        assert!(check_supported(&json!({"type": "object", "pattern": "x"})).is_err());
        assert!(check_supported(&json!({"type": "object", "anyOf": []})).is_err());
        assert!(check_supported(&json!({"type": "number"})).is_err());
        assert!(
            check_supported(&json!({"type": "object", "properties": {"a": {"$ref": "#"}}}))
                .is_err()
        );
    }

    #[test]
    fn a_property_named_like_a_constraint_is_kept() {
        let schema = json!({
            "type": "object",
            "properties": {"minimum": {"type": "integer", "minimum": 1}, "maxLength": {"type": "string"}},
            "required": ["minimum"],
        });
        check_supported(&schema).expect("supported");
        let stripped = strip_unsupported(&schema);
        assert_eq!(
            stripped,
            json!({
                "type": "object",
                "properties": {"minimum": {"type": "integer"}, "maxLength": {"type": "string"}},
                "required": ["minimum"],
            })
        );
    }

    #[test]
    fn constraints_are_enforced_on_the_reply() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "minLength": 2, "maxLength": 4},
                "count": {"type": "integer", "minimum": 0, "maximum": 10, "multipleOf": 2},
                "kind": {"enum": ["a", "b"]},
            },
            "required": ["name", "count"],
            "additionalProperties": false,
        });
        assert!(check_instance(&schema, &json!({"name": "abc", "count": 4, "kind": "a"})).is_ok());
        assert!(check_instance(&schema, &json!({"name": "a", "count": 4})).is_err());
        assert!(check_instance(&schema, &json!({"name": "abc", "count": 3})).is_err());
        assert!(check_instance(&schema, &json!({"name": "abc", "count": 12})).is_err());
        assert!(check_instance(&schema, &json!({"name": "abc"})).is_err());
        assert!(check_instance(&schema, &json!({"name": "abc", "count": 4, "extra": 1})).is_err());
        assert!(check_instance(&schema, &json!({"name": "abc", "count": 4, "kind": "c"})).is_err());
        assert!(check_instance(&schema, &json!({"name": 5, "count": 4})).is_err());
    }

    #[test]
    fn array_bounds_and_items_are_enforced() {
        let schema =
            json!({"type": "array", "items": {"type": "boolean"}, "minItems": 1, "maxItems": 2});
        assert!(check_instance(&schema, &json!([true])).is_ok());
        assert!(check_instance(&schema, &json!([])).is_err());
        assert!(check_instance(&schema, &json!([true, false, true])).is_err());
        assert!(check_instance(&schema, &json!([1])).is_err());
    }

    #[test]
    fn stripping_keeps_a_supported_schema_supported() {
        // Shapes the stages send: closed nodes with an enum, an array of nodes with bounds, and an integer with bounds
        // that stripping removes. Each is supported before stripping, so it must stay supported after.
        let schemas = [
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "value"],
                "properties": {
                    "kind": {"type": "string", "enum": ["null", "boolean", "integer", "string"]},
                    "value": {"type": "string", "minLength": 0, "maxLength": 64}
                }
            }),
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["steps"],
                "properties": {
                    "steps": {"type": "array", "minItems": 1, "maxItems": 9, "items": {"type": "object"}}
                }
            }),
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["obligation"],
                "properties": {"obligation": {"type": "integer", "minimum": 1, "maximum": 99, "multipleOf": 1}}
            }),
        ];
        for schema in schemas {
            check_supported(&schema).expect("supported before stripping");
            check_supported(&strip_unsupported(&schema)).expect("supported after stripping");
        }
    }

    /// A copy of the checks stage's reply schema, as `orchestration/src/prompt/checks.rs` builds it (`checks::schema()`).
    /// This crate cannot reach that function, so the copy is here. Refresh it when that schema changes.
    const CHECKS_SCHEMA: &str = r##"{"additionalProperties":false,"properties":{"checks":{"items":{"additionalProperties":false,"properties":{"body":{"additionalProperties":false,"properties":{"steps":{"items":{"additionalProperties":false,"properties":{"call":{"additionalProperties":false,"properties":{"args":{"items":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"},"type":"array"},"operation":{"type":"string"}},"required":["operation","args"],"type":"object"},"expect":{"additionalProperties":false,"properties":{"kind":{"enum":["returns","raises"],"type":"string"},"value":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"}},"required":["kind","value"],"type":"object"},"observations":{"items":{"additionalProperties":false,"properties":{"name":{"type":"string"},"value":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"}},"required":["name","value"],"type":"object"},"type":"array"}},"required":["call","expect","observations"],"type":"object"},"minItems":1,"type":"array"}},"required":["steps"],"type":"object"},"failing_control":{"additionalProperties":false,"properties":{"steps":{"items":{"additionalProperties":false,"properties":{"call":{"additionalProperties":false,"properties":{"args":{"items":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"},"type":"array"},"operation":{"type":"string"}},"required":["operation","args"],"type":"object"},"expect":{"additionalProperties":false,"properties":{"kind":{"enum":["returns","raises"],"type":"string"},"value":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"}},"required":["kind","value"],"type":"object"},"observations":{"items":{"additionalProperties":false,"properties":{"name":{"type":"string"},"value":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"}},"required":["name","value"],"type":"object"},"type":"array"}},"required":["call","expect","observations"],"type":"object"},"minItems":1,"type":"array"}},"required":["steps"],"type":"object"},"obligation":{"minimum":1,"type":"integer"},"witness":{"additionalProperties":false,"properties":{"steps":{"items":{"additionalProperties":false,"properties":{"call":{"additionalProperties":false,"properties":{"args":{"items":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"},"type":"array"},"operation":{"type":"string"}},"required":["operation","args"],"type":"object"},"expect":{"additionalProperties":false,"properties":{"kind":{"enum":["returns","raises"],"type":"string"},"value":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"}},"required":["kind","value"],"type":"object"},"observations":{"items":{"additionalProperties":false,"properties":{"name":{"type":"string"},"value":{"additionalProperties":false,"properties":{"kind":{"enum":["null","boolean","integer","string"],"type":"string"},"value":{"type":"string"}},"required":["kind","value"],"type":"object"}},"required":["name","value"],"type":"object"},"type":"array"}},"required":["call","expect","observations"],"type":"object"},"minItems":1,"type":"array"}},"required":["steps"],"type":"object"}},"required":["obligation","body","failing_control","witness"],"type":"object"},"type":"array"}},"required":["checks"],"type":"object"}"##;

    #[test]
    fn the_checks_schema_is_supported_before_and_after_stripping() {
        let schema: Value = serde_json::from_str(CHECKS_SCHEMA).expect("the copy is JSON");
        check_supported(&schema).expect("supported before stripping");
        check_supported(&strip_unsupported(&schema)).expect("supported after stripping");
    }
}

#[cfg(test)]
mod whole_number_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integer_schemas_take_whole_number_bounds_and_steps_only() {
        assert!(check_supported(&json!({"type": "integer", "minimum": 1.5})).is_err());
        assert!(check_supported(&json!({"type": "integer", "maximum": 2.0})).is_err());
        assert!(check_supported(&json!({"type": "integer", "multipleOf": 0.5})).is_err());
        assert!(check_supported(&json!({"type": "integer", "multipleOf": 1})).is_ok());
    }
}
