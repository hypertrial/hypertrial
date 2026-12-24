//! Stage checks-change: checks of obligations about code that a change touches (O95). The request sends the code file as it
//! is at the base, the unified diff of each changed file of the package, and the obligations. The diff shows where the two
//! versions could behave differently; it does not say that they do.

use super::checks::{EXAMPLE_ASSIGN, EXAMPLE_COMPARE, EXAMPLE_EXCEPTION, EXAMPLE_KEPT};
use super::{LEADING_STEP_RULE, Prompt, PromptError, Repair, included, record_part};
use crate::ports::{Included, Part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::Value;

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "checks-change";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "checks-change/2";

/// The schema of the reply. It has the shape of the build's checks, so it is the build's schema.
pub fn schema() -> Value {
    super::checks::schema()
}

/// The examples of the writing request. Each is a value the contracts parser reads. None asks for a null that nothing needs: a
/// call whose return value nobody needs completes and keeps a `save`, and a setup step of the comparison completes too.
const CALL: &str = r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"completes": true}, "observations": [{"name": "Counter.total", "value": 1}], "save": "done"}"#;
/// A repeat whose round number is in an assignment, which expects null because an assignment always gives it.
const REPEAT: &str = r#"{"repeat": {"times": 3, "steps": [{"assign": {"name": "Counter.step", "value": {"$round": {"plus": 1, "times": 2}}}, "expect": {"returns": null}, "observations": []}]}}"#;
/// A setup step that only leads to the tested situation, and keeps what it leaves for the comparison.
const START: &str = r#"{"call": {"operation": "Counter.add", "args": [0]}, "expect": {"completes": true}, "observations": [], "save": "start"}"#;
/// A step that only leads to the tested situation and raises, with no observation on it.
const LEAD_RAISES: &str = r#"{"call": {"operation": "Counter.add", "args": [9]}, "expect": {"raises": "{package}.errors.TooBig"}, "observations": []}"#;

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
        instruction: fill(&format!("{INTRO}\n{CHANGE_TRACE_FORMS}"), package),
        parts,
        schema: schema(),
        repair: Repair::Complete,
    })
}

/// Fills the examples and the package of the writing request. Its examples are its own, so the build's text does not change.
fn fill(text: &str, package: &str) -> String {
    text.replace("{leading}", LEADING_STEP_RULE)
        .replace("{call}", CALL)
        .replace("{assign}", EXAMPLE_ASSIGN)
        .replace("{repeat}", REPEAT)
        .replace("{kept}", EXAMPLE_KEPT)
        .replace("{exception}", EXAMPLE_EXCEPTION)
        .replace("{start}", START)
        .replace("{lead_raises}", LEAD_RAISES)
        .replace("{compare}", EXAMPLE_COMPARE)
        .replace("{package}", package)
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

{leading} For example, {start} for one that returns, and {lead_raises} for one that raises.

If you see no input within the obligation on which the versions could differ, write the check that goes furthest from the usual case. That is not a reason to list the obligation under `inexpressible`.

Do not write a substitute that tests something else. Give a reason under `inexpressible` only when these forms cannot set up the condition or read the guarantee, in one short sentence. The obligation then stays unchecked.
"#;

/// The trace forms of the writing request: the build's text, with its own examples and the step's setup. Its rules are the
/// build's, word for word; the tests read them from both.
const CHANGE_TRACE_FORMS: &str = "A trace is `{\"steps\": [...]}` with 1 to 200 written steps. A step is one of:
- a call, such as {call}. Add `\"save\": \"name\"` to keep what the call returns: for `Class.__init__` the instance, for an expected raise the exception. A constructor step may carry its own observations.
- an assignment, such as {assign}. It sets a public attribute of an instance the trace constructed; the attribute must already exist on it, or the run is refused. It expects returns null or a raise.
- a repeat, such as {repeat}. Its steps are calls and assignments, run in order in each round; `$round` is the round number, counted from 0.

`expect` is `{\"returns\": value}`, `{\"raises\": \"name\"}`, or `{\"completes\": true}`, which needs a `save`. An instance or other object has no form to compare, so `returns` on it gives no verdict: keep it with `completes` and a `save`, then pass it on or read one field. A constructor that raises leaves no instance, and constructing a class again replaces its instance. An observation is `{\"name\": \"Class.attribute\", \"value\": v}`, `{\"length\": \"Class\", \"value\": n}` (the `len()` of the instance, which needs a `__len__` the package defines), or `{\"saved\": \"name\", \"value\": v}` or `{\"saved\": \"name.field\", \"value\": v}` (one public field of a kept result). A call and an assignment each have `expect` and `observations`; a call may also have `save`. A repeat has only `repeat`. A save name is a lowercase letter, then lowercase letters, digits or `_`.

A value is null, true, false, an integer within ±(2^53 − 1), a string, a list, or a map whose keys are text and do not start with `$`. It can also be `{\"$bytes\": \"...\"}`, each character one byte from U+0000 to U+00FF; `{\"$saved\": \"name\"}` or `{\"$saved\": \"name.field\"}`, the kept value; or `{\"$round\": {\"plus\": p, \"times\": t}}`, which is t × round + p, only inside a repeat.

Examples:
- Keep an object and pass it on: {kept}
- Keep an exception and read one of its fields: {exception}
- Compare with a value kept earlier, after a step that completes and saves `start`, such as {start}: {compare}

Rules:
- Each trace calls the obligation's subject or a member of it, by its defining module or through the package. For a property, a trace reads it in an observation or sets it by an assignment; it is never called. A call of a plain property that is the subject is refused, and a call of any other property gives no verdict.
- Write each operation and observation relative to the package: `Counter.add` names `{package}.Counter.add`. Every operation is defined in the package. Use public names: no part starts with an underscore, and no dunder such as `__len__` is called, except `Class.__init__` as a constructor.
- Construct a class with `Class.__init__` earlier in the trace, before a step calls its method, reads its observation, assigns its attribute or takes its length. A class is never called by its name alone. An exception cannot be constructed by a step: keep the exception from the step that raises it. Nor can a class whose `__init__` or `__new__` comes from outside the package, other than `object`, such as a subclass of `list` or `dict`, an enum, a named tuple or a protocol.
- An observation with `name` reads a property or an instance attribute, never a method.
- Name a package exception by its dotted name, such as `{package}.errors.TooBig`. Name a builtin exception by its bare name, such as `ValueError`.
- A file can be written only in the working directory, by a relative name such as `data.db`. Arguments are positional, never by keyword. A kept result can be passed on or have one field read; its methods cannot be called.
- A `length` observation of a class reaches its `__len__`, so a check of `Class.__len__` can be written with one.
- A kept list or map is the object itself, not a copy: a later step that changes it changes the kept value too, so a comparison with that list or map, taken after that step, shows nothing.
- A trace runs at most 10,000 steps.

Reply with JSON only, matching the schema: `{\"checks\": [{\"obligation\": n, \"body\": \"...\", \"failing_control\": \"...\", \"witness\": \"...\"}], \"inexpressible\": [{\"obligation\": n, \"reason\": \"...\"}]}`, with obligation given as the number above.
";

#[cfg(test)]
mod tests {
    use super::{
        CHANGE_TRACE_FORMS, LEAD_RAISES, LEADING_STEP_RULE, PROMPT_VERSION, STAGE, START, prompt,
    };
    use crate::ports::{Included, Part};
    use crate::prompt::check_review::tests::obligation;
    use crate::prompt::checks::{
        EXAMPLE_ASSIGN, EXAMPLE_COMPARE, EXAMPLE_EXCEPTION, EXAMPLE_KEPT, TRACE_FORMS,
    };
    use crate::validate::traces::parse_check;
    use hypertrial_contracts::{Digest, Provenance, RecordId, RelPath, Revision};
    use hypertrial_repository::Snapshot;
    use serde_json::Value;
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
            "034d6c822bdc3d75419939d3da3be0fe8ef914ce7c1ffa060ea9b8ff965e7371"
        );
    }

    /// The examples of the writing request, each as a whole trace for the package `pkg`, as the instruction shows them (O96).
    fn examples() -> Vec<String> {
        let trace = |step: &str| format!(r#"{{"steps": [{step}]}}"#);
        let compare = format!(
            r#"{{"steps": [{START}, {{"call": {{"operation": "Counter.add", "args": [1]}}, "expect": {{"completes": true}}, "observations": [{EXAMPLE_COMPARE}], "save": "after"}}]}}"#
        );
        vec![
            trace(super::CALL),
            trace(super::REPEAT),
            trace(EXAMPLE_ASSIGN),
            trace(START),
            trace(&LEAD_RAISES.replace("{package}", "pkg")),
            EXAMPLE_KEPT.to_owned(),
            trace(&EXAMPLE_EXCEPTION.replace("{package}", "pkg")),
            compare,
        ]
    }

    /// Each example of the writing request is a trace the contracts parser and the build's validator read (O96).
    #[test]
    fn every_example_of_the_change_request_is_a_trace_the_validator_reads() {
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        for example in examples() {
            parse_check(&revision, &Provenance::Engine, &example, &example, &example)
                .unwrap_or_else(|reason| panic!("{example}: {reason}"));
        }
    }

    /// The examples meet the review's rule: a call that is not a constructor expects no null, a `completes` keeps a `save`, and a
    /// step that only leads to the tested situation reads nothing (O96).
    #[test]
    fn the_examples_meet_the_reviews_own_rule() {
        for example in examples() {
            let value: Value = serde_json::from_str(&example).expect(&example);
            check_steps(value["steps"].as_array().expect("steps"), &example);
        }
        for leading in [START, &LEAD_RAISES.replace("{package}", "pkg")] {
            let step: Value = serde_json::from_str(leading).expect(leading);
            assert_eq!(step["observations"], serde_json::json!([]), "{leading}");
        }
    }

    /// Walks the steps of one example: its calls and its repeats (O96).
    fn check_steps(steps: &[Value], example: &str) {
        for step in steps {
            if let Some(repeat) = step.get("repeat") {
                check_steps(repeat["steps"].as_array().expect("steps"), example);
                continue;
            }
            if let Some(call) = step.get("call") {
                let constructor = call["operation"]
                    .as_str()
                    .unwrap_or_default()
                    .ends_with("__init__");
                if step["expect"].get("returns") == Some(&Value::Null) {
                    assert!(
                        constructor,
                        "a call that is not a constructor expects no null: {example}"
                    );
                }
            }
            if step["expect"].get("completes").is_some() {
                assert!(
                    step.get("save").is_some(),
                    "completes keeps a save: {example}"
                );
            }
        }
    }

    /// The rules of the writing request are the build's, word for word: only its examples and its setup differ (O96).
    #[test]
    fn the_rules_are_the_builds_word_for_word() {
        fn rules(text: &str) -> &str {
            &text[text.find("Rules:").expect("the rules")..]
        }
        assert_eq!(rules(CHANGE_TRACE_FORMS), rules(TRACE_FORMS));
    }

    /// The writing request states the rule in the words the review uses, and fills every placeholder (O96).
    #[test]
    fn the_change_request_states_the_rule_and_fills_its_examples() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let built = prompt(&snapshot, &file, Vec::new(), &[], "pkg").expect("the prompt");
        assert!(
            built.instruction.contains(LEADING_STEP_RULE),
            "the rule is stated"
        );
        for placeholder in [
            "{leading}",
            "{call}",
            "{assign}",
            "{repeat}",
            "{kept}",
            "{exception}",
            "{start}",
            "{lead_raises}",
            "{compare}",
            "{package}",
        ] {
            assert!(
                !built.instruction.contains(placeholder),
                "{placeholder} is filled"
            );
        }
    }

    /// The writing request names no part of the stage under test, and no other stage's: only the package's own names (O96).
    #[test]
    fn the_change_request_names_no_queue_and_no_ledger() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let built = prompt(&snapshot, &file, Vec::new(), &[], "pkg").expect("the prompt");
        let text = built.instruction.to_lowercase();
        for word in ["queue", "ledger", "waiting"] {
            assert!(!text.contains(word), "the writing request names {word}");
        }
    }
}
