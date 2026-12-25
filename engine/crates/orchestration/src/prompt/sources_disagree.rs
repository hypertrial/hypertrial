//! Stage S9: Sources Disagree. For each candidate of the decision crate, two stated claims about one symbol cite different
//! documents or tests. The model says whether their passages cannot both hold, and it names one passage from each file.
//! Each passage is checked against its file as a citation is (S1), so the question names real text from both sources.

use super::{Prompt, PromptError, Repair, included, record_part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "sources-disagree";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "sources-disagree/2";

/// The schema of the reply: whether the two passages disagree, the question a reader must settle, and one passage from each
/// file.
pub fn schema() -> Value {
    let passage = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["path", "start", "end", "quote"],
        "properties": {
            "path": {"type": "string"},
            "start": {"type": "integer"},
            "end": {"type": "integer"},
            "quote": {"type": "string"}
        }
    });
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["disagree", "statement", "first", "second"],
        "properties": {
            "disagree": {"type": "boolean"},
            "statement": {"type": "string"},
            "first": passage,
            "second": passage
        }
    })
}

/// The prompt for one candidate: the two claims, then the two files they cite, in that order.
pub fn prompt(
    snapshot: &Snapshot,
    claims: (&Record, &Record),
    files: (&RelPath, &RelPath),
) -> Result<Prompt, PromptError> {
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: INSTRUCTION.to_owned(),
        parts: vec![
            record_part(claims.0)?,
            record_part(claims.1)?,
            included(snapshot, files.0)?,
            included(snapshot, files.1)?,
        ],
        schema: schema(),
        repair: Repair::Strict,
    })
}

/// The prompt sent once more after the answer to `prompt` reached the output limit (O106): the same prompt, with one sentence
/// added to its instruction. The sentence asks for a short answer, and says nothing about whether the sources agree. The
/// prompt version does not change; the request has a key of its own, so the first answer is not replayed for it.
pub fn after_cut(prompt: &Prompt) -> Prompt {
    let mut again = prompt.clone();
    again.instruction.push_str(AFTER_CUT);
    again
}

/// The sentence added to the instruction of the request sent after a cut-off answer (O106).
const AFTER_CUT: &str = "\nYour previous answer was cut off at the output limit before it ended, so reply with a short answer: the shortest passages that still state each requirement.\n";

const INSTRUCTION: &str = "The first two records are claims about one symbol of a Python package. Each cites a document or \
a test, and the two files named by the claims follow in the same order: the first file for the first claim, then the second \
file for the second claim.\n\
\n\
Reply with JSON only, matching the schema:\n\
- disagree: true when the two passages state requirements that cannot both hold, and false when they agree.\n\
- statement: when disagree is true, the question a reader must settle, in one sentence with no final punctuation.\n\
- first: a passage of the first file that states the first claim's requirement. It has path (the file, as named above), \
start and end (the first and last line of the passage, counting the first line of each file as 1) and quote (the words of \
the passage, copied exactly from those lines).\n\
- second: a passage of the second file that states the second claim's requirement, in the same form.\n\
\n\
Give both passages even when disagree is false.\n";

#[cfg(test)]
mod tests {
    use super::{AFTER_CUT, after_cut};
    use crate::prompt::{Prompt, Repair};

    fn prompt() -> Prompt {
        Prompt {
            stage: super::STAGE,
            prompt_version: super::PROMPT_VERSION,
            instruction: "The first two records are claims.\n".to_owned(),
            parts: Vec::new(),
            schema: super::schema(),
            repair: Repair::Strict,
        }
    }

    /// The second request adds one sentence at the end of the instruction and keeps the version and the reply's shape, so the
    /// first request's bytes are the ones before it (O106).
    #[test]
    fn the_request_after_a_cut_adds_one_sentence_and_keeps_the_version() {
        let first = prompt();
        let second = after_cut(&first);
        assert_eq!(
            second.instruction,
            format!("{}{AFTER_CUT}", first.instruction)
        );
        assert_eq!(second.prompt_version, first.prompt_version);
        assert_eq!(second.schema, first.schema);
        assert_eq!(second.repair, Repair::Strict);
        assert!(
            !AFTER_CUT.contains("agree"),
            "the sentence says nothing about whether the sources agree"
        );
    }
}
