//! Stage S8: missing claims. A survivor of the search (S7) is a stated claim that passes every check under a stub. The
//! model is asked for a requirement that the documents and tests state, which the claim lacks and the stub would break.
//! Its reply is validated as the stated claims are (S1), and an accepted claim is written with status `proposed`.

use super::{Prompt, PromptError, Repair, included, record_part, symbol_list};
use crate::prompt::claims_stated::claims_schema;
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::{Snapshot, SymbolIndex};
use serde_json::Value;

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "missing-claim";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "missing-claim/2";

/// The schema of the reply: the schema of the stated claims, so the same validation applies.
pub fn schema() -> Value {
    claims_schema()
}

/// The prompt for one survivor: the claim, the implementation that survives it, and the documents and tests of the target.
pub fn prompt(
    snapshot: &Snapshot,
    index: &SymbolIndex,
    package: &str,
    claim: &Record,
    implementation: &str,
    files: &[RelPath],
) -> Result<Prompt, PromptError> {
    let mut parts = vec![record_part(claim)?];
    for path in files {
        parts.push(included(snapshot, path)?);
    }
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: instruction(index, package, implementation),
        parts,
        schema: schema(),
        repair: Repair::RefusedClaims,
    })
}

fn instruction(index: &SymbolIndex, package: &str, implementation: &str) -> String {
    format!(
        "The first record is a claim about one symbol of a Python package. An automated search replaced that symbol with \
         `{implementation}`, a stub, and the stub passes every check of the claim, so the claim does not catch it.\n\
         \n\
         The documents and tests of the package follow. If they state a requirement about the same symbol that the claim \
         does not state, and that the stub would break, reply with it as a claim. Reply with JSON only, matching the \
         schema. Each claim has:\n\
         - subject: the qualified name of the symbol the first record is about, exactly as written there.\n\
         - condition: when the requirement applies, as a short phrase with no final punctuation.\n\
         - guarantee: what holds when the condition holds, as a short phrase with no final punctuation.\n\
         - citations: one or more passages of the documents or tests that state it. Each has path (the file, as named \
         below), start and end (the first and last line of the passage, counting the first line of each file as 1) and \
         quote (the words of the passage, copied exactly from those lines). A quote has at least 12 characters outside \
         spaces, and a passage covers at most 40 lines. Omit a claim you cannot cite.\n\
         - assumptions: conditions the requirement depends on, each with condition and invalidated_when. Use an empty list \
         when there are none.\n\
         \n\
         Reply with an empty list when the documents and tests state no such requirement. Do not restate the first record.\n\
         \n\
         Symbols of the package:\n\
         {}\n\
         The files follow.\n",
        symbol_list(index, package, None, None)
    )
}
