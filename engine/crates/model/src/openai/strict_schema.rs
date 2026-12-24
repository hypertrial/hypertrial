//! The check that strict structured output takes a schema, made before any send. It runs on the schema as it would be
//! sent, after the constraints the Claude request also removes are taken out. A reason is a fixed phrase, so no schema
//! text reaches an error.

use serde_json::Value;
use std::collections::BTreeSet;

/// The deepest a schema may nest. The root is level 1, and each property's schema and each `items` schema is one level
/// deeper.
const MAX_LEVEL: usize = 10;

/// Refuses a schema that strict mode does not take: a root that is not an object, a node without a `type`, an object
/// without `additionalProperties: false`, an object without `properties` or `required`, a property that is not in
/// `required`, a name that `required` lists twice or that is not a property, an array without `items`, an empty `enum`, a
/// boolean where a schema is expected (`false` included: only `additionalProperties` may be `false`), a `default` or
/// `examples`, and nesting past `MAX_LEVEL`.
pub(super) fn check(schema: &Value) -> Result<(), &'static str> {
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err("the schema's root is not an object");
    }
    node(schema, 1)
}

fn node(schema: &Value, level: usize) -> Result<(), &'static str> {
    if level > MAX_LEVEL {
        return Err("the schema nests more than 10 levels");
    }
    // A boolean schema is refused, `false` included. `additionalProperties` is the only place `false` is taken, and
    // `object` reads it from its parent node, not through this function.
    let map = match schema {
        Value::Object(map) => map,
        _ => return Err("a schema is not an object"),
    };
    if map.contains_key("default") || map.contains_key("examples") {
        return Err("the schema has a default or examples, which strict mode refuses");
    }
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .ok_or("a schema node has no type")?;
    if kind == "object" {
        if map.get("additionalProperties") != Some(&Value::Bool(false)) {
            return Err("an object does not set additionalProperties to false");
        }
        let properties = map
            .get("properties")
            .and_then(Value::as_object)
            .ok_or("an object has no properties")?;
        let required = map
            .get("required")
            .and_then(Value::as_array)
            .ok_or("an object has no required list")?;
        let mut listed = BTreeSet::new();
        for name in required {
            let name = name
                .as_str()
                .ok_or("required lists a name that is not text")?;
            if !listed.insert(name) {
                return Err("required lists a name twice");
            }
            if !properties.contains_key(name) {
                return Err("required lists a name that is not a property");
            }
        }
        for (name, sub) in properties {
            if !listed.contains(name.as_str()) {
                return Err("a property is not listed in required");
            }
            node(sub, level + 1)?;
        }
    }
    if kind == "array" && !map.contains_key("items") {
        return Err("an array has no items");
    }
    if let Some(items) = map.get("items") {
        node(items, level + 1)?;
    }
    if let Some(values) = map.get("enum") {
        match values.as_array() {
            Some(values) if !values.is_empty() => {}
            _ => return Err("an enum is empty or is not a list"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_strict_object_schema_is_taken() {
        let schema = json!({
            "type": "object",
            "properties": {"answer": {"type": "boolean"}, "n": {"type": "array", "items": {"type": "integer"}}},
            "required": ["answer", "n"],
            "additionalProperties": false,
        });
        assert_eq!(check(&schema), Ok(()));
    }

    #[test]
    fn each_refusal_is_reported() {
        let object = |extra: Value| {
            let mut schema = json!({"type": "object", "properties": {"a": {"type": "string"}},
                "required": ["a"], "additionalProperties": false});
            schema
                .as_object_mut()
                .expect("object")
                .extend(extra.as_object().expect("object").clone());
            schema
        };
        assert!(
            check(&json!({"type": "string"})).is_err(),
            "root not an object"
        );
        assert!(
            check(&json!({"properties": {}})).is_err(),
            "root without a type"
        );
        assert!(check(&object(json!({"additionalProperties": true}))).is_err());
        assert!(check(&json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": [], "additionalProperties": false})).is_err());
        assert!(check(&json!({"type": "object", "properties": {"a": true}, "required": ["a"], "additionalProperties": false})).is_err());
        assert!(check(&json!({"type": "object", "properties": {"a": {"description": "no type"}}, "required": ["a"], "additionalProperties": false})).is_err());
        assert!(check(&object(json!({"default": {}}))).is_err());
        assert!(check(&json!({"type": "object", "properties": {"a": {"type": "string", "examples": ["x"]}}, "required": ["a"], "additionalProperties": false})).is_err());
    }

    #[test]
    fn nesting_past_ten_levels_is_refused_and_ten_is_taken() {
        // Each level is an object with one property, so the depth of the innermost string is the level count.
        let nested = |levels: usize| {
            let mut schema = json!({"type": "string"});
            for _ in 1..levels {
                schema = json!({"type": "array", "items": schema});
            }
            json!({"type": "object", "properties": {"a": schema}, "required": ["a"], "additionalProperties": false})
        };
        assert_eq!(check(&nested(9)), Ok(()), "root plus nine levels is ten");
        assert!(
            check(&nested(10)).is_err(),
            "root plus ten levels is eleven"
        );
    }

    #[test]
    fn a_boolean_schema_is_refused_false_included() {
        // Only `additionalProperties` may be `false`. A property or `items` schema of `false` allows nothing, and strict mode
        // does not take it, so the check refuses it before a send.
        let property = json!({"type": "object", "properties": {"a": false}, "required": ["a"], "additionalProperties": false});
        assert!(check(&property).is_err(), "a false property schema");
        let items = json!({"type": "object", "properties": {"a": {"type": "array", "items": false}}, "required": ["a"], "additionalProperties": false});
        assert!(check(&items).is_err(), "a false items schema");
        let root_true = json!({"type": "object", "properties": {"a": true}, "required": ["a"], "additionalProperties": false});
        assert!(check(&root_true).is_err(), "a true property schema");
    }

    #[test]
    fn the_object_and_array_rules_are_refused_each_on_its_own() {
        let object = |change: fn(&mut Value)| {
            let mut schema = json!({"type": "object", "properties": {"a": {"type": "string"}},
                "required": ["a"], "additionalProperties": false});
            change(&mut schema);
            schema
        };
        assert!(
            check(&object(|s| {
                s.as_object_mut().expect("object").remove("properties");
            }))
            .is_err(),
            "no properties"
        );
        assert!(
            check(&object(|s| {
                s.as_object_mut().expect("object").remove("required");
            }))
            .is_err(),
            "no required"
        );
        assert!(
            check(&object(|s| {
                s["required"] = json!(["a", "a"]);
            }))
            .is_err(),
            "a name listed twice"
        );
        assert!(
            check(&object(|s| {
                s["required"] = json!(["a", "b"]);
            }))
            .is_err(),
            "a name that is not a property"
        );
        assert!(
            check(&object(|s| {
                s["required"] = json!([1]);
            }))
            .is_err(),
            "a name that is not text"
        );
        assert!(check(&json!({"type": "object", "properties": {"a": {"type": "array"}}, "required": ["a"], "additionalProperties": false})).is_err(), "an array with no items");
        assert!(check(&json!({"type": "object", "properties": {"a": {"type": "string", "enum": []}}, "required": ["a"], "additionalProperties": false})).is_err(), "an empty enum");
        assert_eq!(
            check(
                &json!({"type": "object", "properties": {"a": {"type": "string", "enum": ["x"]}}, "required": ["a"], "additionalProperties": false})
            ),
            Ok(()),
            "a non-empty enum is taken"
        );
    }
}
