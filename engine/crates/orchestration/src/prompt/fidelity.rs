//! Stage S3f: fidelity. For one claim, judge each of its obligations and say whether together they cover the claim.

use super::{Prompt, PromptError, Repair, record_part};
use hypertrial_contracts::Record;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "fidelity";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "fidelity/1";

/// The verdicts an obligation may take, in the reply's wire form.
pub const VERDICTS: [&str; 3] = ["part_of_claim", "stronger", "unrelated"];

/// The schema of the reply: one judgement per numbered obligation, and whether the obligations cover the claim.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["judgements", "claim_covered", "missing"],
        "properties": {
            "judgements": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["obligation", "verdict"],
                    "properties": {
                        "obligation": {"type": "integer", "minimum": 1},
                        "verdict": {"type": "string", "enum": VERDICTS}
                    }
                }
            },
            "claim_covered": {"type": "boolean"},
            "missing": {"type": "string"}
        }
    })
}

/// The prompt for one claim and its obligations, numbered in the order given.
pub fn prompt(claim: &Record, obligations: &[Record]) -> Result<Prompt, PromptError> {
    let mut parts = vec![record_part(claim)?];
    for obligation in obligations {
        parts.push(record_part(obligation)?);
    }
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: INSTRUCTION.to_owned(),
        parts,
        schema: schema(),
        repair: Repair::Complete,
    })
}

const INSTRUCTION: &str = "The first record is a claim about a symbol of a Python package. The records after it are \
obligations, numbered 1 to n in the order given: each is a part of what the claim is taken to require of the code.\n\
\n\
Judge each obligation against the claim, with one verdict:\n\
- part_of_claim: the obligation is a part of what the claim requires.\n\
- stronger: the obligation requires more than the claim states.\n\
- unrelated: the obligation is about something other than the claim.\n\
\n\
Then say whether the obligations that are part_of_claim together cover what the claim requires (claim_covered: true or \
false). If they do not, say in missing what the claim requires that they leave out; otherwise leave missing empty.\n\
\n\
Give exactly one judgement per obligation. Reply with JSON only, matching the schema.\n";
