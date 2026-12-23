//! Stage checks-change: checks of obligations about code that a change touches (O95). The request sends the code file as it
//! is at the base, the unified diff of each changed file of the package, and the obligations. The diff shows where the two
//! versions could behave differently; it does not say that they do.

use super::checks::{TRACE_FORMS, fill};
use super::{Prompt, PromptError, Repair, included, record_part};
use crate::ports::{Included, Part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::Value;

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "checks-change";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "checks-change/1";

/// The schema of the reply. It has the shape of the build's checks, so it is the build's schema.
pub fn schema() -> Value {
    super::checks::schema()
}

/// The prompt for one group of obligations about the changed code. `file` is the code file that defines their symbols, as
/// it is at the base; `diffs` holds one part for each changed file of the package whose text differs. The instruction's
/// trace forms are the build's own text, so the two prompts state them the same way.
pub fn prompt(
    base: &Snapshot,
    file: &RelPath,
    diffs: Vec<Included>,
    obligations: &[Record],
    package: &str,
) -> Result<Prompt, PromptError> {
    let mut parts = vec![included(base, file)?];
    parts.extend(diffs.into_iter().map(Part::Included));
    for obligation in obligations {
        parts.push(record_part(obligation)?);
    }
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: fill(&format!("{INTRO}\n\n{TRACE_FORMS}"), package),
        parts,
        schema: schema(),
        repair: Repair::Complete,
    })
}

/// The start of the instruction: the two versions, the diff, the obligations and the way each check is written.
const INTRO: &str = r#"You write checks for the Python package `{package}`. There are two versions of the package, version A and version B.

The first file below is a code file of version A. Each file after it is a unified diff of one code file, from version A to version B: a line that starts with `-` is only in version A, and a line that starts with `+` is only in version B. The records after the files are obligations about symbols of the package, numbered 1 to n in the order given. Each obligation is a record; its sentence says what the code must meet.

The diff shows where the two versions could behave differently. It does not say that they do, and it does not say which behaviour is right. The obligations say what is required.

For each obligation, write one check, or list it under `inexpressible` with a reason. Each obligation is in exactly one list. A check has three traces, each the JSON text of a trace, written as a string:
- body: a trace that tests the obligation and that version A passes.
- failing_control: a different trace that version A must fail, with an expectation version A does not meet. That expectation must be at a step that enters the subject: a step whose call is the subject, or that reaches it through the code it calls, or, for a plain property (one decorated only with `@property` or one of its setter, getter or deleter), a step whose observation reads it or whose assignment sets it. A disagreement at any other step does not count, and the run then gives no verdict.
- witness: a trace that shows the case the obligation is about can occur in version A.

Choose the inputs of the body so that it would tell the two versions apart if they differ on this obligation. Stay within the obligation's condition. Look for:
- other sizes: empty, one, and more than the usual few;
- longer histories: many calls, and calls after a refusal or an error;
- other orders of the same calls;
- equal values and repeated values;
- other types that the obligation allows;
- the constants and conditions in the lines that differ: values just below, at and just above each of them.

Work out from the code of version A what each step gives, and expect that. Each expectation in the body must be required by the obligation, or by the setup the obligation needs. Do not expect a detail that the obligation does not require, such as the wording of a message or the order of items it does not order.

If you see no input within the obligation on which the versions could differ, write the check that goes furthest from the usual case. That is not a reason to list the obligation under `inexpressible`.

Do not write a substitute that tests something else. Give a reason under `inexpressible` only when these forms cannot set up the condition or read the guarantee, in one short sentence. The obligation then stays unchecked.
"#;
