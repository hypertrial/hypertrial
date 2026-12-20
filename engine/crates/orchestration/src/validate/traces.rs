//! Check traces: the model's body, failing control and witness, parsed by the contracts crate and then checked against the
//! symbol index and the subject.

use super::subjects::qualify;
use super::{array, exact_keys, string};
use hypertrial_contracts::{Check, Integer, Method, Provenance, Record, Revision, Symbol, Trace};
use hypertrial_repository::{Resolution, SymbolIndex};
use serde_json::{Map, Value, json};

/// Decodes a trace as the model writes it into the trace [`parse_check`] reads. Every scalar is a node with a `kind` and
/// a `value` of text, decoded by [`decode_scalar`]. Each expectation has a `kind` of `returns` or `raises`, and becomes
/// the `returns` or `raises` field the contracts parser reads. Any other shape or text is refused. The refusal names no
/// model value text; `exact_keys` names unexpected keys.
pub fn decode_trace(trace: &Value) -> Result<Value, String> {
    let object = object_of(trace, "a trace")?;
    exact_keys(object, &["steps"], "a trace")?;
    let steps = array(object, "steps")?
        .iter()
        .map(decode_step)
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"steps": steps}))
}

fn decode_step(step: &Value) -> Result<Value, String> {
    let object = object_of(step, "a step")?;
    exact_keys(object, &["call", "expect", "observations"], "a step")?;
    let call = decode_call(field(object, "call")?)?;
    let expect = decode_expect(field(object, "expect")?)?;
    let observations = array(object, "observations")?
        .iter()
        .map(decode_observation)
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"call": call, "expect": expect, "observations": observations}))
}

fn decode_call(call: &Value) -> Result<Value, String> {
    let object = object_of(call, "a call")?;
    exact_keys(object, &["operation", "args"], "a call")?;
    let args = array(object, "args")?
        .iter()
        .map(decode_scalar)
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"operation": string(object, "operation")?, "args": args}))
}

fn decode_expect(expect: &Value) -> Result<Value, String> {
    let object = object_of(expect, "an expectation")?;
    exact_keys(object, &["kind", "value"], "an expectation")?;
    let value = decode_scalar(field(object, "value")?)?;
    match string(object, "kind")? {
        "returns" => Ok(json!({"returns": value})),
        "raises" => match value {
            Value::String(name) => Ok(json!({"raises": name})),
            _ => Err("an expectation that raises names its exception in a string".to_owned()),
        },
        _ => Err("an expectation is returns or raises".to_owned()),
    }
}

fn decode_observation(observation: &Value) -> Result<Value, String> {
    let object = object_of(observation, "an observation")?;
    exact_keys(object, &["name", "value"], "an observation")?;
    let value = decode_scalar(field(object, "value")?)?;
    Ok(json!({"name": string(object, "name")?, "value": value}))
}

/// Decodes one scalar node. The node has `kind` and `value`, and `value` is text. A `null` has the empty text. A
/// `boolean` has `true` or `false`. An `integer` has canonical decimal digits within ±(2^53 - 1): no plus sign, no leading
/// zeros, and no `-0`. A `string` is its text, verbatim. Text that the kind does not allow is refused for this item, and
/// the repair path runs. An unknown kind never reaches this function: the schema's `enum` on `kind` refuses the whole
/// reply as malformed first, so no repair runs.
pub fn decode_scalar(node: &Value) -> Result<Value, String> {
    let object = object_of(node, "a scalar")?;
    exact_keys(object, &["kind", "value"], "a scalar")?;
    let text = string(object, "value")?;
    match string(object, "kind")? {
        "null" if text.is_empty() => Ok(Value::Null),
        "null" => Err("a null scalar has the empty text".to_owned()),
        "boolean" => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("a boolean scalar is true or false".to_owned()),
        },
        "integer" => integer_text(text)
            .map(Value::from)
            .ok_or_else(|| "an integer scalar is canonical decimal within 2^53 - 1".to_owned()),
        "string" => Ok(Value::String(text.to_owned())),
        _ => Err("a scalar is null, boolean, integer or string".to_owned()),
    }
}

/// The integer that `text` spells, when it is canonical decimal within ±(2^53 - 1). Canonical means digits only, with a
/// minus sign for a negative number, and no leading zero; so `-0`, `007` and `+1` are refused.
fn integer_text(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && ((digits == "0" && !text.starts_with('-')) || !digits.starts_with('0'));
    if !canonical {
        return None;
    }
    let value: i64 = text.parse().ok()?;
    Integer::new(value).ok().map(Integer::value)
}

fn object_of<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} is not an object"))
}

fn field<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a Value, String> {
    object
        .get(key)
        .ok_or_else(|| format!("the object lacks the field `{key}`"))
}

/// The identifier a check carries until the build allocates its real one. It is a valid identifier, so the contracts
/// parser accepts it.
pub const PENDING_ID: &str = "chk-pending";

/// Parses a check from the model's three traces, with the contracts parser. The check's method is `trace`, which the
/// engine sets. The identifier is [`PENDING_ID`] until the caller replaces it.
pub fn parse_check(
    revision: &Revision,
    provenance: &Provenance,
    body: &Value,
    failing_control: &Value,
    witness: &Value,
) -> Result<Check, String> {
    let provenance = serde_json::to_value(provenance).map_err(|error| error.to_string())?;
    let value = json!({
        "type": "check",
        "id": PENDING_ID,
        "revision": revision.as_str(),
        "provenance": provenance,
        "method": Method::Trace.as_str(),
        "body": body,
        "failing_control": failing_control,
        "witness": witness,
    });
    match Record::from_value(&value) {
        Ok(Record::Check(check)) => Ok(check),
        Ok(_) => Err("the trace is not a check".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// The engine's own rules for a parsed check: the body differs from its failing control, every operation of every trace
/// resolves to a definition inside `package`, and the body, the failing control and the witness all call `subject` or a
/// member of it. The rule is the engine's, so it can refuse a check the model wrote; it does not make the check true.
pub fn check_rules(
    index: &SymbolIndex,
    package: &str,
    subject: &Symbol,
    check: &Check,
) -> Result<(), String> {
    if check.body == check.failing_control {
        return Err("the body is the same trace as its failing control".to_owned());
    }
    for (name, trace) in [
        ("body", &check.body),
        ("failing control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        for step in trace.steps() {
            let operation = qualify(package, step.call.operation.as_str())?;
            if !defined_inside(index, package, &operation) {
                return Err(format!(
                    "the {name} calls {operation}, which is not a definition of the package"
                ));
            }
        }
    }
    for (name, trace) in [
        ("body", &check.body),
        ("failing control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        if !calls(trace, package, subject) {
            return Err(format!("the {name} does not call the subject {subject}"));
        }
    }
    Ok(())
}

/// Whether `symbol` resolves to a definition whose name is inside `package`.
fn defined_inside(index: &SymbolIndex, package: &str, symbol: &Symbol) -> bool {
    match index.resolve(symbol) {
        Resolution::Defined(definition) => definition
            .symbol
            .as_str()
            .starts_with(&format!("{package}.")),
        _ => false,
    }
}

/// Whether some step of `trace` calls `subject` or a member of it.
fn calls(trace: &Trace, package: &str, subject: &Symbol) -> bool {
    trace.steps().iter().any(|step| {
        qualify(package, step.call.operation.as_str()).is_ok_and(|operation| {
            operation == *subject
                || operation
                    .as_str()
                    .starts_with(&format!("{}.", subject.as_str()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{decode_scalar, decode_trace};
    use serde_json::{Value, json};

    fn node(kind: &str, value: &str) -> Value {
        json!({"kind": kind, "value": value})
    }

    #[test]
    fn a_null_is_the_empty_text_and_nothing_else() {
        assert_eq!(decode_scalar(&node("null", "")), Ok(Value::Null));
        assert!(decode_scalar(&node("null", "x")).is_err());
        assert!(decode_scalar(&node("null", "null")).is_err());
    }

    #[test]
    fn a_boolean_is_true_or_false_and_nothing_else() {
        assert_eq!(decode_scalar(&node("boolean", "true")), Ok(json!(true)));
        assert_eq!(decode_scalar(&node("boolean", "false")), Ok(json!(false)));
        for bad in ["True", "1", "", "true "] {
            assert!(decode_scalar(&node("boolean", bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_integer_is_canonical_decimal_within_two_to_the_53_minus_one() {
        for (text, number) in [
            ("0", 0_i64),
            ("42", 42),
            ("-7", -7),
            ("9007199254740991", 9_007_199_254_740_991),
            ("-9007199254740991", -9_007_199_254_740_991),
        ] {
            assert_eq!(
                decode_scalar(&node("integer", text)),
                Ok(json!(number)),
                "{text}"
            );
        }
        for bad in [
            "-0",
            "007",
            "-05",
            "+1",
            "",
            "-",
            "1.5",
            "1e3",
            " 1",
            "9007199254740992",
            "-9007199254740992",
            "x",
        ] {
            assert!(decode_scalar(&node("integer", bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_string_is_its_text_verbatim() {
        for text in ["", "a", " spaced ", "null", "true", "7"] {
            assert_eq!(
                decode_scalar(&node("string", text)),
                Ok(json!(text)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_scalar_with_another_kind_or_another_shape_is_refused() {
        assert!(decode_scalar(&node("number", "1")).is_err());
        assert!(decode_scalar(&json!("1")).is_err());
        assert!(
            decode_scalar(&json!({"kind": "string"})).is_err(),
            "no value"
        );
        assert!(decode_scalar(&json!({"kind": "string", "value": "a", "extra": 1})).is_err());
        assert!(
            decode_scalar(&json!({"kind": "integer", "value": 1})).is_err(),
            "not text"
        );
    }

    fn trace(expect: Value, args: Value, observations: Value) -> Value {
        json!({"steps": [{
            "call": {"operation": "pkg.Queue.enqueue", "args": args},
            "expect": expect,
            "observations": observations,
        }]})
    }

    #[test]
    fn a_trace_decodes_to_the_contracts_shape() {
        let decoded = decode_trace(&trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([node("integer", "2"), node("string", "a")]),
            json!([{"name": "Queue.size", "value": node("integer", "1")}]),
        ))
        .expect("a valid trace");
        assert_eq!(
            decoded,
            json!({"steps": [{
                "call": {"operation": "pkg.Queue.enqueue", "args": [2, "a"]},
                "expect": {"returns": null},
                "observations": [{"name": "Queue.size", "value": 1}],
            }]})
        );
    }

    #[test]
    fn an_expectation_that_raises_names_its_exception_in_a_string() {
        let decoded = decode_trace(&trace(
            json!({"kind": "raises", "value": node("string", "pkg.QueueFull")}),
            json!([]),
            json!([]),
        ))
        .expect("a valid trace");
        assert_eq!(
            decoded["steps"][0]["expect"],
            json!({"raises": "pkg.QueueFull"})
        );
        for bad in [
            json!({"kind": "raises", "value": node("integer", "1")}),
            json!({"kind": "raises", "value": node("null", "")}),
        ] {
            assert!(decode_trace(&trace(bad, json!([]), json!([]))).is_err());
        }
    }

    #[test]
    fn an_expectation_is_returns_or_raises_and_nothing_else() {
        for kind in ["maybe", "Returns", ""] {
            let expect = json!({"kind": kind, "value": node("null", "")});
            assert!(
                decode_trace(&trace(expect, json!([]), json!([]))).is_err(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_trace_or_step_with_an_extra_or_missing_field_is_refused() {
        assert!(
            decode_trace(&json!({"steps": []})).is_ok(),
            "an empty list of steps decodes"
        );
        assert!(decode_trace(&json!({"steps": [], "extra": 1})).is_err());
        assert!(decode_trace(&json!({})).is_err());
        let mut extra_step = trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([]),
            json!([]),
        );
        extra_step["steps"][0]["extra"] = json!(true);
        assert!(decode_trace(&extra_step).is_err());
        let mut missing_observations = trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([]),
            json!([]),
        );
        missing_observations["steps"][0]
            .as_object_mut()
            .expect("a step")
            .remove("observations");
        assert!(decode_trace(&missing_observations).is_err());
    }

    #[test]
    fn a_trace_whose_scalar_is_not_canonical_is_refused() {
        let bad = trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([node("integer", "-0")]),
            json!([]),
        );
        assert!(decode_trace(&bad).is_err());
    }
}
