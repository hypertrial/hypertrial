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
        instruction: fill(&format!("{INTRO}\n{TRACE_FORMS}"), package),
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
- failing_control: a different trace that version A must fail, with an expectation version A does not meet. That expectation must be at a step that enters the subject: a step whose call is the subject, or that reaches it through the code it calls, or, for a plain property (one decorated only with `@property` or one of its setter, getter or deleter), a step whose observation reads it or whose assignment sets it, or, for `Class.__len__`, a `length` observation of that class. A disagreement at any other step does not count, and the run then gives no verdict.
- witness: a trace that shows the case the obligation is about can occur in version A.

Choose the inputs of the body so that it would tell the two versions apart if they differ on this obligation. Stay within the obligation's condition. The body must be a trace that version A passes: choose inputs on which version A meets the obligation, and not inputs on which it breaks it. Look for:
- other sizes: empty, one, and more than the usual few;
- longer histories: many calls, and calls after a refusal or an error;
- other orders of the same calls;
- equal values and repeated values;
- other types that the obligation allows;
- the constants and conditions in the lines that differ: values just below, at and just above each of them.

Work out from the code of version A what each step gives, and expect that where the obligation or a later step needs it. Each expectation in the body must be required by the obligation, or by the setup the obligation needs. Do not expect a detail that the obligation does not require, such as the wording of a message or the order of items it does not order. Read an attribute only when the obligation names it, or when the guarantee is read through it. A call whose return value neither the obligation nor a later step needs expects `completes` with a `save`. This holds for the call under test too. A constructor and an assignment that succeed always give null, so `returns: null` on them is right and fixes nothing.

If you see no input within the obligation on which the versions could differ, write the check that goes furthest from the usual case. That is not a reason to list the obligation under `inexpressible`.

Do not write a substitute that tests something else. Give a reason under `inexpressible` only when these forms cannot set up the condition or read the guarantee, in one short sentence. The obligation then stays unchecked.
"#;

#[cfg(test)]
mod tests {
    use super::{PROMPT_VERSION, STAGE, prompt};
    use crate::ports::{Included, Part};
    use crate::prompt::check_review::tests::obligation;
    use hypertrial_contracts::{Digest, RecordId, RelPath};
    use hypertrial_repository::Snapshot;
    use tempfile::TempDir;

    /// A snapshot of one code file, which the change request sends whole.
    fn snapshot() -> (TempDir, Snapshot) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the directory");
        std::fs::write(source.join("pkg/queue.py"), "class Queue:\n    pass\n").expect("the file");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        (dir, snapshot)
    }

    /// The parts of the change request: the base file, each diff, and one record for each obligation (O96).
    #[test]
    fn the_change_request_sends_the_base_file_the_diffs_and_the_obligations() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let diff = Included::new(
            RelPath::new("pkg/queue.py").expect("a path"),
            None,
            b"--- a/pkg/queue.py\n+++ b/pkg/queue.py\n".to_vec(),
        );
        let records = [obligation(1)];
        let built = prompt(&snapshot, &file, vec![diff], &records, "pkg").expect("the prompt");
        let request = built
            .request(RecordId::new("call-change-1").expect("a call"))
            .expect("the request");
        assert_eq!(request.stage.as_str(), STAGE);
        assert_eq!(request.prompt_version.as_str(), PROMPT_VERSION);
        assert_eq!(
            request.parts.len(),
            4,
            "instruction, base file, diff, obligation"
        );
        let Part::Included(base) = &request.parts[1] else {
            panic!("the base file follows the instruction");
        };
        assert_eq!(base.path().as_str(), "pkg/queue.py");
        let Part::Included(sent) = &request.parts[2] else {
            panic!("the diff follows the base file");
        };
        assert_eq!(sent.bytes(), b"--- a/pkg/queue.py\n+++ b/pkg/queue.py\n");
        assert!(matches!(request.parts[3], Part::Record { .. }));
    }

    /// The instruction of the change prompt, byte for byte, for the package `pkg`. Any change to its text moves the pin.
    #[test]
    fn the_change_instruction_is_pinned_to_its_text() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let built = prompt(&snapshot, &file, Vec::new(), &[], "pkg").expect("the prompt");
        let digest = Digest::of_bytes(built.instruction.as_bytes());
        assert_eq!(
            digest.to_string(),
            "2d725c76141b92bea378a20398d28b88bdc68c2cb4222fd121c4413b03f6b024"
        );
    }
}
