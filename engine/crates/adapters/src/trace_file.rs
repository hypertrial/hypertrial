//! The trace document a harness reads: a contracts [`Trace`] with the target package named, as JSON. The format is this
//! crate's, not the harness's, so a Go harness reads the same bytes.

use crate::error::AdapterError;
use hypertrial_contracts::Trace;
use serde_json::{Value, json};

/// The format name every trace document carries. A harness refuses any other.
pub const TRACE_FORMAT: &str = "hypertrial-trace/1";

/// Whether `name` is a package name the harness will import: an ASCII identifier that does not start with `_`.
pub fn is_package_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// The bytes of the trace document for `trace` against `package`.
pub fn encode(package: &str, trace: &Trace) -> Result<Vec<u8>, AdapterError> {
    if !is_package_name(package) {
        return Err(AdapterError::InvalidInput {
            what: "target package",
            reason: "a package name is an ASCII identifier that does not start with '_'",
        });
    }
    let steps = serde_json::to_value(trace.steps()).map_err(|error| AdapterError::Log {
        detail: error.to_string(),
    })?;
    let document: Value = json!({
        "format": TRACE_FORMAT,
        "package": package,
        "steps": steps,
    });
    serde_json::to_vec(&document).map_err(|error| AdapterError::Log {
        detail: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::{Call, Expectation, Integer, Scalar, Step, Symbol};

    fn trace() -> Trace {
        let call = |operation: &str, args: Vec<Scalar>| Call {
            operation: Symbol::new(operation).expect("symbol"),
            args,
        };
        Trace::new(vec![
            Step {
                call: call(
                    "WaitingQueue.__init__",
                    vec![Scalar::Int(Integer::new(1).expect("safe integer"))],
                ),
                expect: Expectation::Returns(Scalar::Null),
                observations: vec![],
            },
            Step {
                call: call("WaitingQueue.enqueue", vec![Scalar::Str("b".to_owned())]),
                expect: Expectation::Raises(
                    Symbol::new("waiting_queue.queue.QueueFull").expect("symbol"),
                ),
                observations: vec![],
            },
        ])
        .expect("two steps")
    }

    #[test]
    fn the_document_names_the_format_package_and_steps() {
        let bytes = encode("waiting_queue", &trace()).expect("encodes");
        let document: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(document["format"], TRACE_FORMAT);
        assert_eq!(document["package"], "waiting_queue");
        assert_eq!(
            document["steps"][0],
            json!({
                "call": {"operation": "WaitingQueue.__init__", "args": [1]},
                "expect": {"returns": null},
                "observations": []
            })
        );
        assert_eq!(
            document["steps"][1]["expect"],
            json!({"raises": "waiting_queue.queue.QueueFull"})
        );
    }

    #[test]
    fn a_package_name_must_be_a_public_identifier() {
        for name in ["", "_private", "a.b", "1abc", "a-b", "wait ing"] {
            assert!(!is_package_name(name), "{name:?} must be refused");
            assert!(encode(name, &trace()).is_err(), "{name:?} must not encode");
        }
        assert!(is_package_name("waiting_queue"));
    }
}
