//! Stage S3: obligations, the parts of what a claim requires of the code. A claim's obligations are judged by the fidelity
//! stage before any of them is written.

use super::{Prompt, PromptError, included, record_part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "obligations";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "obligations/1";

/// The schema of the reply: obligations, each naming the number of its claim.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["obligations"],
        "properties": {
            "obligations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["claim", "subject", "condition", "guarantee"],
                    "properties": {
                        "claim": {"type": "integer", "minimum": 1},
                        "subject": {"type": "string"},
                        "condition": {"type": "string"},
                        "guarantee": {"type": "string"}
                    }
                }
            }
        }
    })
}

/// The prompt for one code file and the claims about its symbols. `feedback` carries the reason a previous list was
/// judged incomplete, for the one re-derivation a claim may have.
pub fn prompt(
    snapshot: &Snapshot,
    file: &RelPath,
    claims: &[Record],
    feedback: Option<&str>,
) -> Result<Prompt, PromptError> {
    let mut parts = vec![included(snapshot, file)?];
    for claim in claims {
        parts.push(record_part(claim)?);
    }
    let mut instruction = INSTRUCTION.to_owned();
    if let Some(reason) = feedback {
        instruction.push_str(&format!(
            "\nA previous list of obligations for these claims did not cover them. The claims require this, which the \
             list did not show: {reason}. Give the complete list again.\n"
        ));
    }
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction,
        parts,
        schema: schema(),
    })
}

const INSTRUCTION: &str = "The claims below are about symbols of one Python file, numbered 1 to n in the order given. \
Each claim is a record; its sentence says what it claims. The file follows the claims. Each line starts with its line \
number and a tab; the number is not part of the text.\n\
\n\
For each claim, list its obligations: the parts of what the claim requires of the code, each of which a test could check. \
Each obligation has claim (the number of the claim it is part of), subject (the claim's subject, exactly as the claim \
gives it), condition and guarantee (short phrases with no final punctuation).\n\
\n\
Each obligation must be part of its claim: no stronger than the claim, and about the same symbol. Do not add behaviour \
the claim does not state. Reply with JSON only, matching the schema.\n";
