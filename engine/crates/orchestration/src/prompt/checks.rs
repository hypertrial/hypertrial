//! Stage S4: checks. For each obligation, a trace that tests it, a failing control, and a witness that the case occurs.
//! A trace is data. A pinned harness runs it, and no model code runs.

use super::{Prompt, PromptError, included, record_part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "checks";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "checks/2";

/// A scalar: null, a boolean, an integer, or a string. The schema leaves the type open, because the supported subset has no
/// union of types and no `null` (see `engine/crates/model/README.md`). The contracts parser still refuses any other value,
/// so the engine checks the type of every scalar after the reply.
fn scalar() -> Value {
    json!({})
}

/// A trace: one or more steps, each a call with its expected outcome and the observations expected after it. The schema
/// does not say that `expect` holds exactly one of `returns` and `raises`, since the supported subset has no `oneOf`. The
/// contracts parser refuses an expectation with neither or both.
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
                        "expect": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "returns": scalar(),
                                "raises": {"type": "string"}
                            }
                        },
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

/// The prompt for one code file and the obligations of the claims about its symbols.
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
it. Give scalar values only: null, booleans, whole numbers and strings. Reply with JSON only, matching the schema, with \
obligation given as the number above.\n"
    )
}
