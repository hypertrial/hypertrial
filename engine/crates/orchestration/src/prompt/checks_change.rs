//! Stage checks-change: checks of obligations about code that a change touches (O95). The request sends the code file as it
//! is at the base, the unified diff of each changed file of the package, and the obligations. The diff shows where the two
//! versions could behave differently; it does not say that they do.

use super::checks::{
    EXAMPLE_ASSIGN, EXAMPLE_EXCEPTION, EXAMPLE_KEPT, Examples, TRACE_FORMS, fill_with,
};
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
/// A repeat whose round number is in a call, which completes with a save in each round.
const REPEAT: &str = r#"{"repeat": {"times": 3, "steps": [{"call": {"operation": "Counter.add", "args": [{"$round": {"plus": 1, "times": 1}}]}, "expect": {"completes": true}, "observations": [], "save": "step"}]}}"#;
/// A setup step that only leads to the tested situation, and keeps what it returns, as the object, for the later steps.
const START: &str = r#"{"call": {"operation": "make_counter", "args": [2]}, "expect": {"completes": true}, "observations": [], "save": "c"}"#;
/// The comparison, as one line: the total is kept as `start`, a step is refused, and the observation after the refusal reads
/// the kept total. Its trace starts at `{"steps"`; `{package}` is filled as the rest of the instruction is.
const COMPARE: &str = r#"Compare with a value kept earlier: the constructor keeps the instance, a call keeps the value that a later step needs with `completes` and a `save`, and a step that is refused with `raises` observes the kept value after the refusal: {"steps": [{"call": {"operation": "Counter.__init__", "args": [2]}, "expect": {"returns": null}, "observations": [], "save": "c"}, {"call": {"operation": "total_of", "args": [{"$saved": "c"}]}, "expect": {"completes": true}, "observations": [], "save": "start"}, {"call": {"operation": "Counter.add", "args": [9]}, "expect": {"raises": "{package}.errors.TooBig"}, "observations": [{"name": "Counter.total", "value": {"$saved": "start"}}]}]}"#;
/// The writing request's examples: its own, in the build's places.
const EXAMPLES: Examples<'static> = Examples {
    call: CALL,
    assign: EXAMPLE_ASSIGN,
    repeat: REPEAT,
    kept: EXAMPLE_KEPT,
    exception: EXAMPLE_EXCEPTION,
    compare: COMPARE,
};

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
        instruction: fill_with(
            &format!("{INTRO}\n{TRACE_FORMS}")
                .replace("{leading}", LEADING_STEP_RULE)
                .replace("{start}", START)
                .replace("{lead_raises}", LEAD_RAISES),
            package,
            &EXAMPLES,
        ),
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

Work out from the code of version A what each step gives. Each expectation in the body must be required by the obligation, or by the setup the obligation needs. Do not expect a detail that the obligation does not require, such as the wording of a message or the order of items it does not order. Read an attribute only when the obligation names it, or when the guarantee is read through it. A constructor and an assignment that succeed always give null, so `returns: null` on them is right and fixes nothing.

These rules are for the body; the failing control and the witness have their own purpose, given above. {leading} For example, {start} for one that returns, and {lead_raises} for one that raises. If the diff changes which exception a step raises, and the obligation does not name the exception, do not use that step in the body: the check could then fail for a reason that its obligation does not state. If the obligation cannot be tested without that step, list it under `inexpressible`. A raise that the diff adds or removes is no reason to avoid a step.

If you see no input within the obligation on which the versions could differ, write the check that goes furthest from the usual case. That is not a reason to list the obligation under `inexpressible`.

Do not write a substitute that tests something else. Give a reason under `inexpressible` only when these forms cannot set up the condition or read the guarantee, or when the obligation cannot be tested without a step that the diff rule above excludes, in one short sentence. The obligation then stays unchecked.
"#;

#[cfg(test)]
mod tests {
    use super::{COMPARE, LEAD_RAISES, LEADING_STEP_RULE, PROMPT_VERSION, STAGE, START, prompt};
    use crate::ports::{Included, Part};
    use crate::prompt::check_review::tests::obligation;
    use crate::prompt::checks::{EXAMPLE_ASSIGN, EXAMPLE_EXCEPTION, EXAMPLE_KEPT};
    use crate::validate::contract::harness_contract;
    use crate::validate::traces::parse_check;
    use hypertrial_adapters::{Harness, PythonHarness};
    use hypertrial_contracts::{Digest, Provenance, RecordId, RelPath, Revision};
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};
    use serde_json::{Value, json};
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    /// The nonce the harness reads from standard input, as the adapters' host tests send it.
    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    /// The counter package of the examples: `Counter` with `add` (refused above 5, the total unchanged), `total`, `step`,
    /// and the functions `make_counter` and `total_of`.
    const COUNTER_INIT: &str =
        "from .counter import Counter, make_counter, total_of\nfrom .errors import TooBig\n";
    const COUNTER: &str = "from .errors import TooBig\n\nLIMIT = 5\n\n\nclass Counter:\n    def __init__(self, start):\n        self._total = start\n        self.step = 0\n\n    @property\n    def total(self):\n        return self._total\n\n    def add(self, amount):\n        if amount > LIMIT:\n            raise TooBig(LIMIT)\n        self._total += amount\n        return None\n\n\ndef make_counter(start):\n    return Counter(start)\n\n\ndef total_of(counter):\n    return counter.total\n";
    const ERRORS: &str = "class TooBig(Exception):\n    def __init__(self, limit):\n        super().__init__(limit)\n        self.limit = limit\n";

    /// Writes the package `pkg` under `root`.
    fn write_counter_package(root: &Path) {
        std::fs::create_dir_all(root).expect("the package directory");
        std::fs::write(root.join("__init__.py"), COUNTER_INIT).expect("__init__.py");
        std::fs::write(root.join("counter.py"), COUNTER).expect("counter.py");
        std::fs::write(root.join("errors.py"), ERRORS).expect("errors.py");
    }

    /// The symbol index of the counter package, built as the engine builds it for a check.
    fn counter_index() -> (TempDir, SymbolIndex) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        write_counter_package(&dir.path().join("source").join("pkg"));
        let snapshot =
            Snapshot::copy_directory(&dir.path().join("source"), &dir.path().join("snapshot"))
                .expect("the snapshot");
        let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the index");
        (dir, index)
    }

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
        let digest = Digest::of_bytes(built.instruction.as_bytes()).to_string();
        assert_eq!(
            (PROMPT_VERSION, digest.as_str()),
            (
                "checks-change/2",
                "dd231126747113806e086763b2165099043d75cf52ae497506a9d2c71c4760de"
            ),
            "the version and the text are pinned together"
        );
    }

    /// The examples of the writing request, each as a trace for the package `pkg`, as the instruction shows them (O96). A step
    /// example runs after a constructor, since a step that calls a class needs one before it; the comparison is a whole trace.
    fn examples() -> Vec<String> {
        let construct = r#"{"call": {"operation": "Counter.__init__", "args": [0]}, "expect": {"returns": null}, "observations": []}"#;
        let trace = |step: &str| format!(r#"{{"steps": [{construct}, {step}]}}"#);
        let compare =
            COMPARE[COMPARE.find(r#"{"steps""#).expect("the trace")..].replace("{package}", "pkg");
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

    /// Each example is a body that the engine's validator reads: the parser, then the harness contract that refuses a call
    /// before a construction (O96).
    #[test]
    fn every_example_of_the_change_request_is_a_trace_the_validator_reads() {
        let (_dir, index) = counter_index();
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        for example in examples() {
            let check = parse_check(&revision, &Provenance::Engine, &example, &example, &example)
                .unwrap_or_else(|reason| panic!("{example}: {reason}"));
            harness_contract(&index, "pkg", "body", &check.body)
                .unwrap_or_else(|reason| panic!("{example}: {reason}"));
        }
    }

    /// Runs one trace on the repository's Python harness against the counter package, and returns the harness's report. It needs
    /// `python3` on PATH, as the adapters' host tests do (O96).
    fn run_on_the_harness(example: &str) -> Value {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let snapshot = dir.path().join("snapshot");
        write_counter_package(&snapshot.join("src").join("pkg"));
        let harness = dir.path().join("harness.py");
        std::fs::write(&harness, PythonHarness.source()).expect("the harness");
        let mut trace: Value = serde_json::from_str(example).expect(example);
        trace["format"] = json!("hypertrial-trace/2");
        trace["purpose"] = json!("base");
        trace["package"] = json!("pkg");
        let trace_path = dir.path().join("trace.json");
        std::fs::write(&trace_path, trace.to_string()).expect("the trace");
        let mut child = Command::new("python3")
            .args(["-I", "-B"])
            .arg(&harness)
            .arg("--no-isolation")
            .arg("--snapshot")
            .arg(&snapshot)
            .arg("--step-seconds")
            .arg("10")
            .arg(&trace_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("python3 starts");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(NONCE.as_bytes())
            .expect("the nonce");
        let output = child.wait_with_output().expect("the harness ends");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        serde_json::from_str(stdout.trim()).unwrap_or_else(|reason| {
            panic!(
                "{example}: {reason}\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }

    /// Each example runs on the repository's Python harness against the counter package: every expectation and observation
    /// holds, so the examples say what the package does (O96).
    #[test]
    fn every_example_passes_on_the_python_harness() {
        for example in examples() {
            let report = run_on_the_harness(&example);
            assert_eq!(report["outcome"], "passed", "{example}: {report}");
        }
    }

    /// A constructor may complete with a save instead of returning null: the validator reads that form, the Python harness
    /// passes it, and the rule's checker accepts it (O96).
    #[test]
    fn a_constructor_may_complete_with_a_save() {
        let (_dir, index) = counter_index();
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        let example = r#"{"steps": [{"call": {"operation": "Counter.__init__", "args": [2]}, "expect": {"completes": true}, "observations": [], "save": "c"}, {"call": {"operation": "total_of", "args": [{"$saved": "c"}]}, "expect": {"returns": 2}, "observations": []}]}"#;
        let check = parse_check(&revision, &Provenance::Engine, example, example, example)
            .unwrap_or_else(|reason| panic!("{example}: {reason}"));
        harness_contract(&index, "pkg", "body", &check.body)
            .unwrap_or_else(|reason| panic!("{example}: {reason}"));
        let value: Value = serde_json::from_str(example).expect(example);
        check_steps(value["steps"].as_array().expect("steps"), example);
        let report = run_on_the_harness(example);
        assert_eq!(report["outcome"], "passed", "{example}: {report}");
    }

    /// The rule's checker refuses an assignment that completes: an assignment that succeeds expects null, and only a raise is
    /// its other form (O96).
    #[test]
    #[should_panic(expected = "an assignment that succeeds expects null")]
    fn the_checker_refuses_an_assignment_that_completes() {
        let example = r#"{"steps": [{"assign": {"name": "Counter.step", "value": 2}, "expect": {"completes": true}, "observations": []}]}"#;
        let value: Value = serde_json::from_str(example).expect(example);
        check_steps(value["steps"].as_array().expect("steps"), example);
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
            if step.get("assign").is_some() {
                assert_eq!(
                    step["expect"],
                    json!({"returns": null}),
                    "an assignment that succeeds expects null: {example}"
                );
            }
            if let Some(call) = step.get("call") {
                let constructor = call["operation"]
                    .as_str()
                    .unwrap_or_default()
                    .ends_with("__init__");
                if constructor {
                    assert!(
                        step["expect"] == json!({"returns": null})
                            || step["expect"] == json!({"completes": true}),
                        "a constructor that succeeds expects null or completes: {example}"
                    );
                }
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

    /// Both requests state the one ending rule, the same text; the diff rule is the writing request's alone (O96).
    #[test]
    fn the_writing_request_and_the_review_state_one_ending_rule() {
        const DIFF_RULE: &str = "If the diff changes which exception a step raises, and the obligation does not name the exception, do not use that step in the body: the check could then fail for a reason that its obligation does not state.";
        const BODY_RULE: &str = "These rules are for the body; the failing control and the witness have their own purpose, given above.";
        const INEXPRESSIBLE_RULE: &str = "or when the obligation cannot be tested without a step that the diff rule above excludes";
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let writing = prompt(&snapshot, &file, Vec::new(), &[], "pkg")
            .expect("the prompt")
            .instruction;
        let traces = vec![r#"{"steps": []}"#.to_owned()];
        let review = crate::prompt::check_review::prompt(&snapshot, &file, &[], &traces, "pkg")
            .expect("the review")
            .instruction;
        assert!(
            writing.contains(LEADING_STEP_RULE),
            "the writing request states the rule"
        );
        assert!(
            review.contains(LEADING_STEP_RULE),
            "the review states the rule"
        );
        assert!(
            writing.contains(DIFF_RULE),
            "the writing request states the diff rule"
        );
        assert!(
            !review.contains(DIFF_RULE),
            "the review does not state the diff rule"
        );
        assert!(
            writing.contains(BODY_RULE),
            "the writing request limits the rule to the body"
        );
        assert!(
            !review.contains(BODY_RULE),
            "the review does not limit the rule to the body"
        );
        assert!(
            writing.contains(INEXPRESSIBLE_RULE),
            "the inexpressible reason is allowed"
        );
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
