//! Stage S2: dependencies between claims. Claim A depends on claim B when A relies on B's guarantee.

use super::{Prompt, PromptError, Repair, record_part};
use hypertrial_contracts::Record;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "edges";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "edges/1";

/// The schema of the reply: a list of pairs of claim numbers, `from` depends on `to`.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["edges"],
        "properties": {
            "edges": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["from", "to"],
                    "properties": {
                        "from": {"type": "integer", "minimum": 1},
                        "to": {"type": "integer", "minimum": 1}
                    }
                }
            }
        }
    })
}

/// The prompt for a set of claim records, numbered in the order given.
pub fn prompt(claims: &[Record]) -> Result<Prompt, PromptError> {
    let parts = claims
        .iter()
        .map(record_part)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: INSTRUCTION.to_owned(),
        parts,
        schema: schema(),
        repair: Repair::Complete,
    })
}

const INSTRUCTION: &str = "The claims about one Python package follow, numbered 1 to n in the order given. Each claim \
is a record; its sentence says what it claims.\n\
\n\
Give an edge from claim A to claim B when claim A relies on the guarantee of claim B: A is not fully true unless B is. \
Give only real dependencies, not every pair of claims that share a symbol. A claim does not depend on itself.\n\
\n\
Reply with JSON only, matching the schema, with each edge as {\"from\": A, \"to\": B} using the numbers above.\n";
