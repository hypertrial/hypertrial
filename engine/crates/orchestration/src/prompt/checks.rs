//! Stage S4: checks. For each obligation, a trace that tests it, a failing control, and a witness that the case occurs.
//! A trace is data. A pinned harness runs it, and no model code runs.

use super::{Prompt, PromptError, Repair, included, record_part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "checks";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "checks/10";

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

/// A trace: a list of steps, each a call with its expected outcome and the observations expected after it. The schema holds no
/// bound on the steps: an empty trace, or one of more than 200 steps, is refused item by item by the engine (O86).
fn trace() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["steps"],
        "properties": {
            "steps": {
                "type": "array",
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
                        "obligation": {"type": "integer"},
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
        repair: Repair::Complete,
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
- failing_control: a different trace that the code must fail, with an expectation the code does not meet. That \
expectation must be at a step that enters the subject: a step whose call is the subject, or that reaches it through the \
code it calls, or, for a plain property (one decorated only with `@property` or one of its setter, getter or deleter), a step \
whose observation reads it. A disagreement at any other step does not count, and the run then gives no verdict.\n\
- witness: a trace that shows the case the obligation is about can occur.\n\
\n\
Write each operation relative to the package: `WaitingQueue.enqueue` names `{package}.WaitingQueue.enqueue`. Every \
operation must be defined in the package. Each of the three traces must call the obligation's subject or a member of \
it, or, when the subject is a plain property (one decorated only with `@property` or one of its setter, getter or deleter), \
read it in an observation; a call of a plain property is refused. The subject may be named through its defining module, such as `queue.WaitingQueue.enqueue`, or through the package, such as `WaitingQueue.enqueue`, when the package \
re-exports it. Both name the same definition, so a call through either calls the subject.\n\
\n\
The harness runs each trace in one process, step by step, against one import of the package. A trace that breaks one of \
these rules makes the check fail or error, so write each trace to keep them. A trace has at most 200 steps.\n\
- A class is constructed by a step whose operation is `Class.__init__`, with the constructor's arguments. A step that \
names a class without `__init__` breaks the check.\n\
- Construct a class before a step that calls one of its methods or reads one of its observations, in the same trace. The \
call of a step counts for that step's observations.\n\
- Use public names. No part of an operation or of an observation name starts with an underscore, and no dunder such as \
`__len__` is called. The one exception is `__init__`, as the last part of a constructor.\n\
- A property is read as an observation and is never called. Name it as an observation; a call to it breaks the check.\n\
- An observation is named `Class.attribute`, the class and then the attribute, such as `WaitingQueue.size`. A bare name \
such as `size` breaks the check. An observation reads a property or an instance attribute, not a method.\n\
\n\
Write every scalar as an object with two fields, `kind` and `value`, where `value` is text. A null has kind `null` and \
value `\"\"`. A boolean has kind `boolean` and value `\"true\"` or `\"false\"`. An integer has kind `integer` and value its \
decimal digits: zero is `\"0\"`, a negative number has a minus sign, and there is no plus sign, no leading zero and no \
`-0`. The integer lies within ±(2^53 − 1). A string has kind `string` and \
value the string itself. An expectation has kind `returns` with a scalar, or kind `raises` with a scalar of kind `string` \
that names the exception. An exception the package defines is named by its dotted name from the package, such as \
`{package}.module.Name`; a builtin exception is named by its bare name, such as `ValueError`. Reply with JSON only, \
matching the schema, with obligation given as the number above.\n"
    )
}
