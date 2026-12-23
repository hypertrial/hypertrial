//! Stage S1b: inferred claims, what the code of one file guarantees for the symbols of the package.

use super::claims_stated::claims_schema;
use super::{Prompt, PromptError, Repair, included, symbol_list};
use hypertrial_contracts::{RelPath, Symbol};
use hypertrial_repository::{Snapshot, SymbolIndex};
use serde_json::Value;
use std::collections::BTreeSet;

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "claims-inferred";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "claims-inferred/2";

/// The schema of the reply, the same as the stated claims.
pub fn schema() -> Value {
    claims_schema()
}

/// The prompt for one code file: the symbol list, then the file, read from the snapshot. With `only`, the list names those
/// symbols alone.
pub fn prompt(
    snapshot: &Snapshot,
    index: &SymbolIndex,
    package: &str,
    file: &RelPath,
    only: Option<&BTreeSet<Symbol>>,
) -> Result<Prompt, PromptError> {
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: instruction(index, package, file, only),
        parts: vec![included(snapshot, file)?],
        schema: schema(),
        repair: Repair::RefusedClaims,
    })
}

fn instruction(
    index: &SymbolIndex,
    package: &str,
    file: &RelPath,
    only: Option<&BTreeSet<Symbol>>,
) -> String {
    format!(
        "You read one Python file of a package and state what its code guarantees about the symbols of the package.\n\
         \n\
         Each claim is about one symbol of the package. Name that symbol by its qualified name, exactly as the list below \
         shows it.\n\
         \n\
         Reply with JSON only, matching the schema. Each claim has:\n\
         - subject: the qualified name of one symbol from the list.\n\
         - condition: when the behaviour applies, as a short phrase with no final punctuation.\n\
         - guarantee: what holds when the condition holds, as a short phrase with no final punctuation.\n\
         - citations: one or more passages of the code that show the guarantee. Each has path (the file, as named below), \
         start and end (the first and last line of the passage, counting the first line of the file as 1) and quote (the \
         words of the passage, copied exactly from those lines). A quote has at least 12 characters outside spaces, and a \
         passage covers at most 40 lines. Omit a claim you cannot cite.\n\
         - assumptions: conditions the claim depends on, each with condition and invalidated_when (when it stops holding). \
         Use an empty list when there are none.\n\
         \n\
         State only what the code does. Do not state behaviour that a document or a test describes but the code does not \
         show. Do not repeat a claim.\n\
         \n\
         Symbols of the package:\n\
         {}\n\
         The file follows.\n",
        symbol_list(index, package, Some(file), only)
    )
}
