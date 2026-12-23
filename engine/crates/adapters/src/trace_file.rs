//! The trace document a harness reads: a contracts [`Trace`] with the target package named, as JSON. The format is this
//! crate's, not the harness's, so a Go harness reads the same bytes.

use crate::error::AdapterError;
use crate::run::Purpose;
use crate::stub::Stub;
use hypertrial_contracts::Trace;
use serde_json::{Value, json};

/// The format name every trace document carries. A harness refuses any other.
pub const TRACE_FORMAT: &str = "hypertrial-trace/2";

/// Whether `name` is a package name the harness will import: an ASCII identifier that does not start with `_`.
pub fn is_package_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// The bytes of the trace document for `trace` against `package`, for a run with `purpose`.
pub fn encode(package: &str, trace: &Trace, purpose: Purpose) -> Result<Vec<u8>, AdapterError> {
    document(package, trace, purpose, None)
}

/// The bytes of the trace document for `trace` against `package`, with `stub` in place: the document asks the harness to
/// replace the stub's subject with its kind before the first step. Nothing else differs from [`encode`].
pub(crate) fn encode_stubbed(
    package: &str,
    trace: &Trace,
    purpose: Purpose,
    stub: &Stub,
) -> Result<Vec<u8>, AdapterError> {
    let replace = json!({"symbol": stub.subject.as_str(), "with": stub.kind.name()});
    document(package, trace, purpose, Some(replace))
}

fn document(
    package: &str,
    trace: &Trace,
    purpose: Purpose,
    replace: Option<Value>,
) -> Result<Vec<u8>, AdapterError> {
    if !is_package_name(package) {
        return Err(AdapterError::InvalidInput {
            what: "target package",
            reason: "a package name is an ASCII identifier that does not start with '_'",
        });
    }
    let steps = serde_json::to_value(trace.steps()).map_err(|error| AdapterError::Log {
        detail: error.to_string(),
    })?;
    let mut document: Value = json!({
        "format": TRACE_FORMAT,
        "package": package,
        "purpose": purpose.name(),
        "steps": steps,
    });
    if let Some(replace) = replace {
        document["replace"] = replace;
    }
    serde_json::to_vec(&document).map_err(|error| AdapterError::Log {
        detail: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stub::StubKind;
    use hypertrial_contracts::{
        Call, CallStep, Expectation, Integer, Scalar, Step, Symbol, Value as TraceValue,
    };

    fn trace() -> Trace {
        let call = |operation: &str, args: Vec<TraceValue>| Call {
            operation: Symbol::new(operation).expect("symbol"),
            args,
        };
        Trace::new(vec![
            Step::Call(CallStep {
                call: call(
                    "WaitingQueue.__init__",
                    vec![TraceValue::Scalar(Scalar::Int(
                        Integer::new(1).expect("safe integer"),
                    ))],
                ),
                save: None,
                expect: Expectation::Returns(TraceValue::Scalar(Scalar::Null)),
                observations: vec![],
            }),
            Step::Call(CallStep {
                call: call(
                    "WaitingQueue.enqueue",
                    vec![TraceValue::Scalar(Scalar::Str("b".to_owned()))],
                ),
                save: None,
                expect: Expectation::Raises(
                    Symbol::new("waiting_queue.queue.QueueFull").expect("symbol"),
                ),
                observations: vec![],
            }),
        ])
        .expect("two steps")
    }

    #[test]
    fn the_document_names_the_format_package_and_steps() {
        let bytes = encode("waiting_queue", &trace(), Purpose::Base).expect("encodes");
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
    fn a_stubbed_document_differs_from_the_normal_one_only_by_the_replace_key() {
        let stub = Stub {
            subject: Symbol::new("waiting_queue.queue.WaitingQueue.enqueue").expect("symbol"),
            kind: StubKind::Constant,
        };
        let plain: Value = serde_json::from_slice(
            &encode("waiting_queue", &trace(), Purpose::Base).expect("encodes"),
        )
        .expect("json");
        let stubbed: Value = serde_json::from_slice(
            &encode_stubbed("waiting_queue", &trace(), Purpose::Base, &stub).expect("encodes"),
        )
        .expect("json");
        assert_eq!(
            stubbed["replace"],
            json!({"symbol": "waiting_queue.queue.WaitingQueue.enqueue", "with": "constant"})
        );
        let mut without = stubbed;
        without
            .as_object_mut()
            .expect("an object")
            .remove("replace");
        assert_eq!(without, plain);
    }

    #[test]
    fn a_package_name_must_be_a_public_identifier() {
        for name in ["", "_private", "a.b", "1abc", "a-b", "wait ing"] {
            assert!(!is_package_name(name), "{name:?} must be refused");
            assert!(
                encode(name, &trace(), Purpose::Base).is_err(),
                "{name:?} must not encode"
            );
        }
        assert!(is_package_name("waiting_queue"));
    }
}
