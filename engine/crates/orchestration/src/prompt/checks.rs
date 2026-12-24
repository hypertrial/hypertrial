//! Stage S4: checks. For each obligation, a trace that tests it, a failing control, and a witness that the case occurs.
//! A trace is data. A pinned harness runs it, and no model code runs. A trace is written as the JSON text of its steps, in a
//! string, and the contracts crate reads it (O94).

use super::{Prompt, PromptError, Repair, included, record_part};
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "checks";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "checks/16";

/// The schema of the reply (O94): one check per obligation it names, each trace a string, and one reason per obligation the
/// model says cannot be expressed. The engine refuses an obligation that is in both lists.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["checks", "inexpressible"],
        "properties": {
            "checks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["obligation", "body", "failing_control", "witness"],
                    "properties": {
                        "obligation": {"type": "integer"},
                        "body": {"type": "string"},
                        "failing_control": {"type": "string"},
                        "witness": {"type": "string"}
                    }
                }
            },
            "inexpressible": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["obligation", "reason"],
                    "properties": {
                        "obligation": {"type": "integer"},
                        "reason": {"type": "string"}
                    }
                }
            }
        }
    })
}

/// The prompt for one group of a code file's obligations: at most five obligations of one subject, asked together (O73).
pub fn prompt(
    snapshot: &Snapshot,
    file: &RelPath,
    obligations: &[Record],
    package: &str,
) -> Result<Prompt, PromptError> {
    let mut parts = vec![included(snapshot, file)?];
    for obligation in obligations {
        parts.push(record_part(obligation)?);
    }
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: instruction(package),
        parts,
        schema: schema(),
        repair: Repair::Complete,
    })
}

/// A call step as the instruction shows it. The tests read each example through the contracts parser.
pub(crate) const EXAMPLE_CALL: &str = r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"returns": null}, "observations": [{"name": "Counter.total", "value": 1}]}"#;
/// An assignment step.
pub(crate) const EXAMPLE_ASSIGN: &str = r#"{"assign": {"name": "Counter.step", "value": 2}, "expect": {"returns": null}, "observations": []}"#;
/// A repeat whose round number is in an argument.
pub(crate) const EXAMPLE_REPEAT: &str = r#"{"repeat": {"times": 3, "steps": [{"call": {"operation": "Counter.add", "args": [{"$round": {"plus": 1, "times": 2}}]}, "expect": {"returns": null}, "observations": []}]}}"#;
/// A whole trace that keeps an object and passes it on, and expects the value it gives.
pub(crate) const EXAMPLE_KEPT: &str = r#"{"steps": [{"call": {"operation": "make_counter", "args": [2]}, "expect": {"completes": true}, "observations": [], "save": "c"}, {"call": {"operation": "total_of", "args": [{"$saved": "c"}]}, "expect": {"returns": 2}, "observations": []}]}"#;
/// A step that keeps the exception it expects, and reads one field of it.
pub(crate) const EXAMPLE_EXCEPTION: &str = r#"{"call": {"operation": "Counter.add", "args": [9]}, "expect": {"raises": "{package}.errors.TooBig"}, "observations": [{"saved": "err.limit", "value": 5}], "save": "err"}"#;
/// The build's comparison line: an observation that compares with the value that a step before it saves as `start`.
const BUILD_COMPARE: &str = r#"Compare with a value kept earlier, after a step that saves `start`: {"name": "Counter.total", "value": {"$saved": "start"}}"#;

/// The examples a trace-forms text shows, each as a whole line or value. The build shows its own; the writing request of a
/// change shows its own, so that its examples can set up a comparison without a null that nothing needs (O96).
pub(crate) struct Examples<'a> {
    pub(crate) call: &'a str,
    pub(crate) assign: &'a str,
    pub(crate) repeat: &'a str,
    pub(crate) kept: &'a str,
    pub(crate) exception: &'a str,
    pub(crate) compare: &'a str,
}

/// The examples of the build's instruction.
pub(crate) const BUILD_EXAMPLES: Examples<'static> = Examples {
    call: EXAMPLE_CALL,
    assign: EXAMPLE_ASSIGN,
    repeat: EXAMPLE_REPEAT,
    kept: EXAMPLE_KEPT,
    exception: EXAMPLE_EXCEPTION,
    compare: BUILD_COMPARE,
};

/// The instruction, with the package and the examples filled in. Every example is a value the contracts parser reads.
fn instruction(package: &str) -> String {
    fill(&format!("{INTRO}{TRACE_FORMS}"), package)
}

/// Fills the examples and the package in an instruction text. The package is filled last, so that the examples' names are
/// filled as well.
pub(crate) fn fill(text: &str, package: &str) -> String {
    fill_with(text, package, &BUILD_EXAMPLES)
}

/// Fills the examples and the package in an instruction text with the given examples.
pub(crate) fn fill_with(text: &str, package: &str, examples: &Examples) -> String {
    text.replace("{call}", examples.call)
        .replace("{assign}", examples.assign)
        .replace("{repeat}", examples.repeat)
        .replace("{kept}", examples.kept)
        .replace("{exception}", examples.exception)
        .replace("{compare}", examples.compare)
        .replace("{package}", package)
}

/// The start of the instruction for the build's checks: what the obligations ask, and how each check is written.
const INTRO: &str = "The records below are obligations about symbols of the Python package `{package}`, numbered 1 to n in the order given. Each obligation is a record; its sentence says what the code must meet. The file follows them.

For each obligation, write one check, or list it under `inexpressible` with a reason. Each obligation is in exactly one list. A check has three traces, each the JSON text of a trace, written as a string:
- body: a trace that tests the obligation.
- failing_control: a different trace that the code must fail, with an expectation the code does not meet. That expectation must be at a step that enters the subject: a step whose call is the subject, or that reaches it through the code it calls, or, for a plain property (one decorated only with `@property` or one of its setter, getter or deleter), a step whose observation reads it or whose assignment sets it. A disagreement at any other step does not count, and the run then gives no verdict.
- witness: a trace that shows the case the obligation is about can occur.

Do not write a substitute that tests something else. Give a reason under `inexpressible` only when these forms cannot set up the condition or read the guarantee, in one short sentence. The obligation then stays unchecked.

";

/// The part of the instruction that tells a check's traces apart from prose: the trace forms, the examples, the rules and the
/// reply. The build and the check-change instruction share it, so each prompt states the forms the same way.
pub(crate) const TRACE_FORMS: &str = "A trace is `{\"steps\": [...]}` with 1 to 200 written steps. A step is one of:
- a call, such as {call}. Add `\"save\": \"name\"` to keep what the call returns: for `Class.__init__` the instance, for an expected raise the exception. A constructor step may carry its own observations.
- an assignment, such as {assign}. It sets a public attribute of an instance the trace constructed; the attribute must already exist on it, or the run is refused. It expects returns null or a raise.
- a repeat, such as {repeat}. Its steps are calls and assignments, run in order in each round; `$round` is the round number, counted from 0.

`expect` is `{\"returns\": value}`, `{\"raises\": \"name\"}`, or `{\"completes\": true}`, which needs a `save`. An instance or other object has no form to compare, so `returns` on it gives no verdict: keep it with `completes` and a `save`, then pass it on or read one field. A constructor that raises leaves no instance, and constructing a class again replaces its instance. An observation is `{\"name\": \"Class.attribute\", \"value\": v}`, `{\"length\": \"Class\", \"value\": n}` (the `len()` of the instance, which needs a `__len__` the package defines), or `{\"saved\": \"name\", \"value\": v}` or `{\"saved\": \"name.field\", \"value\": v}` (one public field of a kept result). A call and an assignment each have `expect` and `observations`; a call may also have `save`. A repeat has only `repeat`. A save name is a lowercase letter, then lowercase letters, digits or `_`.

A value is null, true, false, an integer within ±(2^53 − 1), a string, a list, or a map whose keys are text and do not start with `$`. It can also be `{\"$bytes\": \"...\"}`, each character one byte from U+0000 to U+00FF; `{\"$saved\": \"name\"}` or `{\"$saved\": \"name.field\"}`, the kept value; or `{\"$round\": {\"plus\": p, \"times\": t}}`, which is t × round + p, only inside a repeat.

Examples:
- Keep an object and pass it on: {kept}
- Keep an exception and read one of its fields: {exception}
- {compare}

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
        EXAMPLE_ASSIGN, EXAMPLE_CALL, EXAMPLE_EXCEPTION, EXAMPLE_KEPT, EXAMPLE_REPEAT, instruction,
    };
    use crate::validate::traces::parse_check;
    use hypertrial_contracts::{Provenance, Revision};

    /// Each example is a trace the contracts parser reads. A step or an observation is wrapped in a trace of its own.
    #[test]
    fn every_example_is_a_trace_the_contracts_parser_reads() {
        // The comparison reads the value a step keeps, so that step comes first.
        let observation = r#"{"name": "Counter.total", "value": {"$saved": "start"}}"#;
        let observed = format!(
            r#"{{"steps": [{{"call": {{"operation": "Counter.add", "args": [0]}}, "expect": {{"completes": true}}, "observations": [], "save": "start"}}, {{"call": {{"operation": "Counter.add", "args": [1]}}, "expect": {{"returns": null}}, "observations": [{observation}]}}]}}"#
        );
        let examples = [
            format!(r#"{{"steps": [{EXAMPLE_CALL}]}}"#),
            format!(r#"{{"steps": [{EXAMPLE_ASSIGN}]}}"#),
            format!(r#"{{"steps": [{EXAMPLE_REPEAT}]}}"#),
            EXAMPLE_KEPT.to_owned(),
            format!(
                r#"{{"steps": [{}]}}"#,
                EXAMPLE_EXCEPTION.replace("{package}", "pkg")
            ),
            observed,
        ];
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        for example in examples {
            parse_check(&revision, &Provenance::Engine, &example, &example, &example)
                .unwrap_or_else(|reason| panic!("{example}: {reason}"));
        }
    }

    /// Each form the instruction states, as the contracts parser reads it: whether a trace that uses it is read (O90). A step is
    /// wrapped in a trace of its own; a case that is a whole trace is given as it is.
    #[test]
    fn each_form_the_instruction_states_is_read_as_it_says() {
        let call = r#"{"call": {"operation": "Counter.add", "args": [0]}, "expect": {"returns": null}, "observations": []}"#;
        let repeat_with_expect = format!(
            r#"{{"repeat": {{"times": 1, "steps": [{call}]}}, "expect": {{"returns": null}}}}"#
        );
        let repeat_with_observations =
            format!(r#"{{"repeat": {{"times": 1, "steps": [{call}]}}, "observations": []}}"#);
        let repeat_plain = format!(r#"{{"repeat": {{"times": 1, "steps": [{call}]}}}}"#);
        // (a step, or a whole trace when it starts with `{"steps"`, whether the parser reads it).
        let cases = [
            // A repeat has only `repeat`: a field on it is refused.
            (repeat_with_expect.as_str(), false),
            (repeat_with_observations.as_str(), false),
            (repeat_plain.as_str(), true),
            // A call may have `save`; an assignment may not.
            (
                r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"returns": null}, "observations": [], "save": "x"}"#,
                true,
            ),
            (
                r#"{"assign": {"name": "Counter.step", "value": 1}, "expect": {"returns": null}, "observations": [], "save": "x"}"#,
                false,
            ),
            // A save name: a lowercase letter, then lowercase letters, digits or `_`.
            (
                r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"returns": null}, "observations": [], "save": "Bad"}"#,
                false,
            ),
            (
                r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"returns": null}, "observations": [], "save": "1x"}"#,
                false,
            ),
            (
                r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"returns": null}, "observations": [], "save": "a_1"}"#,
                true,
            ),
            // `completes` needs a `save`.
            (
                r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"completes": true}, "observations": []}"#,
                false,
            ),
            // A field that is not allowed on a step is refused.
            (
                r#"{"call": {"operation": "Counter.add", "args": [1]}, "expect": {"returns": null}, "observations": [], "extra": 1}"#,
                false,
            ),
            // A map key does not start with `$`; a `$bytes` character is one byte, U+0000 to U+00FF.
            (
                r#"{"call": {"operation": "Counter.add", "args": [{"$x": 1}]}, "expect": {"returns": null}, "observations": []}"#,
                false,
            ),
            (
                r#"{"call": {"operation": "Counter.add", "args": [{"$bytes": "\u0100"}]}, "expect": {"returns": null}, "observations": []}"#,
                false,
            ),
            // An assignment expects returns null or a raise.
            (
                r#"{"assign": {"name": "Counter.step", "value": 1}, "expect": {"completes": true}, "observations": []}"#,
                false,
            ),
            (
                r#"{"assign": {"name": "Counter.step", "value": 1}, "expect": {"raises": "ValueError"}, "observations": []}"#,
                true,
            ),
            // An integer within plus or minus 2^53 - 1.
            (
                r#"{"call": {"operation": "Counter.add", "args": [9007199254740992]}, "expect": {"returns": null}, "observations": []}"#,
                false,
            ),
            (
                r#"{"call": {"operation": "Counter.add", "args": [9007199254740991]}, "expect": {"returns": null}, "observations": []}"#,
                true,
            ),
            // `$round` is only inside a repeat.
            (
                r#"{"call": {"operation": "Counter.add", "args": [{"$round": {"plus": 0, "times": 1}}]}, "expect": {"returns": null}, "observations": []}"#,
                false,
            ),
        ];
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        for (step, read) in cases {
            let text = format!(r#"{{"steps": [{step}]}}"#);
            let outcome = parse_check(&revision, &Provenance::Engine, &text, &text, &text);
            assert_eq!(outcome.is_ok(), read, "{text}: {outcome:?}");
        }
        // A saved reference reads one public field of a kept result: a field that starts with `_` is refused.
        let keep = r#"{"call": {"operation": "Counter.add", "args": [0]}, "expect": {"completes": true}, "observations": [], "save": "q"}"#;
        for (field, read) in [("x", true), ("_x", false)] {
            let text = format!(
                r#"{{"steps": [{keep}, {{"call": {{"operation": "Counter.add", "args": [1]}}, "expect": {{"returns": null}}, "observations": [{{"saved": "q.{field}", "value": 1}}]}}]}}"#
            );
            let outcome = parse_check(&revision, &Provenance::Engine, &text, &text, &text);
            assert_eq!(outcome.is_ok(), read, "{text}: {outcome:?}");
        }
        // A trace has 1 to 200 written steps.
        let empty = r#"{"steps": []}"#;
        assert!(parse_check(&revision, &Provenance::Engine, empty, empty, empty).is_err());
    }

    /// The rules the runner and the harness enforce: a file is written only in the working directory, and arguments are
    /// positional (O90, the runner's read-only root; the call's `args` list).
    #[test]
    fn the_instruction_states_the_file_and_argument_rules() {
        let text = instruction("pkg");
        for sentence in [
            "A file can be written only in the working directory, by a relative name such as `data.db`.",
            "Arguments are positional, never by keyword.",
        ] {
            assert!(text.contains(sentence), "the instruction lacks: {sentence}");
        }
    }

    #[test]
    fn the_instruction_names_every_placeholder_it_fills() {
        let text = instruction("pkg");
        assert!(
            !text.contains('{') || !text.contains("{call}"),
            "a placeholder is unfilled"
        );
        for placeholder in [
            "{package}",
            "{call}",
            "{assign}",
            "{repeat}",
            "{kept}",
            "{exception}",
            "{compare}",
        ] {
            assert!(!text.contains(placeholder), "{placeholder} is not filled");
        }
        assert!(text.contains("pkg"));
    }

    /// The build's instruction, byte for byte as checks/16 renders it (O94, O96). The digest moved from checks/15's
    /// (`b0e1bf…`, 5913 bytes) when the shared trace forms gained the `length` and the kept-object sentences, and nothing else
    /// moved it. Any other change to the text moves this pin.
    #[test]
    fn the_build_prompt_keeps_its_bytes() {
        let text = instruction("pkg");
        let digest = hypertrial_contracts::Digest::of_bytes(text.as_bytes());
        assert_eq!(
            digest.to_string(),
            "3135ff5d1e1fbdebefb7cf4ebabc9f865b72f9343ff9be5768dbbedbe0396bda"
        );
        assert_eq!(text.len(), 6216);
    }
}
