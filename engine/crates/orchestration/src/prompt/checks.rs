//! Stage S4: checks. For each obligation, a trace that tests it, a failing control, and a witness that the case occurs.
//! A trace is data. A pinned harness runs it, and no model code runs.

use super::{Prompt, PromptError, included, record_part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "checks";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "checks/5";

/// A scalar, written as a node with a `kind` and a `value` of text. The kinds are null, boolean, integer and string, and
/// the node is closed, so the schema needs no union of types, which the supported subset (`model/src/schema.rs`) lacks.
/// `validate::traces::decode_scalar` decodes the node strictly before the contracts parser reads it.
fn scalar() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["kind", "value"],
        "properties": {
            "kind": {"type": "string", "enum": ["null", "boolean", "integer", "string"]},
            "value": {"type": "string"}
        }
    })
}

/// An expectation: `kind` is `returns` with a scalar value, or `raises` with a string-kind scalar naming the exception.
/// The node is closed, so it holds one of the two without `oneOf`. The decoder checks the pairing.
fn expectation() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["kind", "value"],
        "properties": {
            "kind": {"type": "string", "enum": ["returns", "raises"]},
            "value": scalar()
        }
    })
}

/// A trace: one or more steps, each a call with its expected outcome and the observations expected after it.
fn trace() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["steps"],
        "properties": {
            "steps": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["call", "expect", "observations"],
                    "properties": {
                        "call": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["operation", "args"],
                            "properties": {
                                "operation": {"type": "string"},
                                "args": {"type": "array", "items": scalar()}
                            }
                        },
                        "expect": expectation(),
                        "observations": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["name", "value"],
                                "properties": {
                                    "name": {"type": "string"},
                                    "value": scalar()
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// The schema of the reply: one check per entry, each naming the number of its obligation.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["checks"],
        "properties": {
            "checks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["obligation", "body", "failing_control", "witness"],
                    "properties": {
                        "obligation": {"type": "integer", "minimum": 1},
                        "body": trace(),
                        "failing_control": trace(),
                        "witness": trace()
                    }
                }
            }
        }
    })
}

/// The prompt for one group of a code file's obligations: at most five obligations of one subject, asked together (O73).
pub fn prompt(
    snapshot: &Snapshot,
    file: &RelPath,
    obligations: &[Record],
    package: &str,
) -> Result<Prompt, PromptError> {
    let mut parts = vec![included(snapshot, file)?];
    for obligation in obligations {
        parts.push(record_part(obligation)?);
    }
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: instruction(package),
        parts,
        schema: schema(),
    })
}

fn instruction(package: &str) -> String {
    format!(
        "The records below are obligations about symbols of the Python package `{package}`, numbered 1 to n in the order \
given. Each obligation is a record; its sentence says what the code must meet. The file follows them.\n\
\n\
For each obligation write one check with three traces. A trace is a list of steps. Each step calls one operation with \
scalar arguments, states what the call returns or the name of the exception it raises, and lists the observations \
expected after the call.\n\
- body: a trace that tests the obligation.\n\
- failing_control: a different trace that the code must fail, with an expectation the code does not meet.\n\
- witness: a trace that shows the case the obligation is about can occur.\n\
\n\
Write each operation relative to the package: `WaitingQueue.enqueue` names `{package}.WaitingQueue.enqueue`. Every \
operation must be defined in the package. The body and the witness must call the obligation's subject or a member of \
it.\n\
\n\
Write every scalar as an object with two fields, `kind` and `value`, where `value` is text. A null has kind `null` and \
value `\"\"`. A boolean has kind `boolean` and value `\"true\"` or `\"false\"`. An integer has kind `integer` and value its \
decimal digits: zero is `\"0\"`, a negative number has a minus sign, and there is no plus sign, no leading zero and no \
`-0`. The integer lies within ±(2^53 − 1). A string has kind `string` and \
value the string itself. An expectation has kind `returns` with a scalar, or kind `raises` with a scalar of kind `string` \
that names the exception. Reply with JSON only, matching the schema, with obligation given as the number above.\n"
    )
}
