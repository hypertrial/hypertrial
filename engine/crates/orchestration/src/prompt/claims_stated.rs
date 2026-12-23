//! Stage S1a: stated claims, what the documents and tests of the target say the package must do.

use super::{Prompt, PromptError, Repair, included, symbol_list};
use hypertrial_contracts::RelPath;
use hypertrial_repository::{Snapshot, SymbolIndex};
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "claims-stated";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "claims-stated/3";

/// The schema of the reply: a list of claims, each with a subject, a condition, a guarantee, citations and assumptions.
pub fn schema() -> Value {
    claims_schema()
}

/// The schema shared by the claim stages: the same claim fields, with no basis, identifier, status or sentence.
pub(crate) fn claims_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["claims"],
        "properties": {
            "claims": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["subject", "condition", "guarantee", "citations", "assumptions"],
                    "properties": {
                        "subject": {"type": "string"},
                        "condition": {"type": "string"},
                        "guarantee": {"type": "string"},
                        "citations": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["path", "start", "end", "quote"],
                                "properties": {
                                    "path": {"type": "string"},
                                    "start": {"type": "integer"},
                                    "end": {"type": "integer"},
                                    "quote": {"type": "string"}
                                }
                            }
                        },
                        "assumptions": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["condition", "invalidated_when"],
                                "properties": {
                                    "condition": {"type": "string"},
                                    "invalidated_when": {"type": "string"}
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// The prompt for one stage call: the symbol list, then the given documents and tests, read from the snapshot.
pub fn prompt(
    snapshot: &Snapshot,
    index: &SymbolIndex,
    package: &str,
    files: &[RelPath],
) -> Result<Prompt, PromptError> {
    let parts = files
        .iter()
        .map(|path| included(snapshot, path))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: instruction(index, package),
        parts,
        schema: schema(),
        repair: Repair::RefusedClaims,
    })
}

fn instruction(index: &SymbolIndex, package: &str) -> String {
    format!(
        "You read the documents and tests of a Python package and state what they say the package must do.\n\
         \n\
         Each claim is about one symbol of the package. Name that symbol by its qualified name, exactly as the list below \
         shows it.\n\
         \n\
         Reply with JSON only, matching the schema. Each claim has:\n\
         - subject: the qualified name of one symbol from the list.\n\
         - condition: when the behaviour applies, as a short phrase with no final punctuation.\n\
         - guarantee: what holds when the condition holds, as a short phrase with no final punctuation.\n\
         - citations: one or more passages that support the claim. Each has path (the file, as named below), start and end \
         (the first and last line of the passage, counting the first line of each file as 1) and quote (the words of the \
         passage, copied exactly from those lines). A quote has at least 12 characters outside spaces, and a passage covers \
         at most 40 lines. Omit a claim you cannot cite.\n\
         - assumptions: conditions the claim depends on, each with condition and invalidated_when (when it stops holding). \
         Use an empty list when there are none.\n\
         \n\
         State only what a document or a test says. Do not state behaviour that only the code shows. Do not repeat a claim. \
         When files say different things about the same behaviour, state each version as its own claim, naming the same symbol, \
         citing only its own file; do not reconcile, merge or drop any of them, since differing versions are not repeats.\n\
         \n\
         Symbols of the package:\n\
         {}\n\
         The files follow.\n",
        symbol_list(index, package, None, None)
    )
}
