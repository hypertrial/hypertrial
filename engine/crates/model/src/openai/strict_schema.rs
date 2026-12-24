//! The check that strict structured output takes a schema, made before any send. It runs on the schema as it would be
//! sent, after the constraints the Claude request also removes are taken out. A reason is a fixed phrase, so no schema
//! text reaches an error.

use serde_json::Value;

/// The deepest a schema may nest. The root is level 1, and each property's schema and each `items` schema is one level
/// deeper.
const MAX_LEVEL: usize = 10;

/// Refuses a schema that strict mode does not take: a root that is not an object, a node without a `type`, an object
/// without `additionalProperties: false`, a property that is not in `required`, a boolean where a schema is expected
/// (other than `false`), a `default` or `examples`, and nesting past `MAX_LEVEL`.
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
    let map = match schema {
        // `false` allows nothing, which strict mode takes. `true` allows anything, which it does not.
        Value::Bool(false) => return Ok(()),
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
        let required: Vec<&str> = map
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if let Some(properties) = map.get("properties").and_then(Value::as_object) {
            for (name, sub) in properties {
                if !required.contains(&name.as_str()) {
                    return Err("a property is not listed in required");
                }
                node(sub, level + 1)?;
            }
        }
    }
    if let Some(items) = map.get("items") {
        node(items, level + 1)?;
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
    fn false_is_taken_as_a_schema_that_allows_nothing() {
        let schema = json!({"type": "object", "properties": {"a": false}, "required": ["a"], "additionalProperties": false});
        assert_eq!(check(&schema), Ok(()));
    }
}
