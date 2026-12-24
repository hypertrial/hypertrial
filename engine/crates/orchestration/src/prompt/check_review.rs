//! Stage check-review: each trace of a check is compared with the obligation it was written for (O96). The request sends
//! the code file that defines the symbols, the obligations, and the bodies of the traces as numbered text. It names no
//! change, so the reviewer judges each trace on its own.

use super::{
    LEADING_STEP_RULE, Prompt, PromptError, Repair, included, numbered_items, record_part,
};
use crate::build::call::{Checked, Keyed};
use crate::ports::Part;
use hypertrial_contracts::{Record, RelPath};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// The stage's name, as the journal and the rejected list name it.
pub const STAGE: &str = "check-review";
/// The prompt's version.
pub const PROMPT_VERSION: &str = "check-review/2";

/// The schema of the reply: one review for each trace, with two answers and a reason.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["reviews"],
        "properties": {
            "reviews": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["check", "tests_obligation", "only_required", "reason"],
                    "properties": {
                        "check": {"type": "integer"},
                        "tests_obligation": {"type": "boolean"},
                        "only_required": {"type": "boolean"},
                        "reason": {"type": "string"}
                    }
                }
            }
        }
    })
}

/// The prompt for one group of obligations and their traces. `traces` holds the body of each check, in the order of
/// `obligations`, and each is sent as text, so no record of the check's provenance reaches the reviewer.
pub fn prompt(
    snapshot: &Snapshot,
    file: &RelPath,
    obligations: &[Record],
    traces: &[String],
    package: &str,
) -> Result<Prompt, PromptError> {
    let mut parts = vec![included(snapshot, file)?];
    for obligation in obligations {
        parts.push(record_part(obligation)?);
    }
    let numbered = format!(
        "The traces, numbered 1 to n in the order of the obligations above:\n{}",
        numbered_items(traces)
    );
    parts.push(Part::Instruction(numbered));
    Ok(Prompt {
        stage: STAGE,
        prompt_version: PROMPT_VERSION,
        instruction: INSTRUCTION
            .replace("{leading}", LEADING_STEP_RULE)
            .replace("{package}", package),
        parts,
        schema: schema(),
        repair: Repair::RefusalWins,
    })
}

/// One answer of the reply: the obligation's number, the two answers and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// The number of the obligation the trace was written for, as the request numbers it.
    pub check: usize,
    /// Whether the trace sets up the condition of its obligation and observes its guarantee.
    pub tests_obligation: bool,
    /// Whether every expectation in the trace is required by the obligation or by its setup.
    pub only_required: bool,
    /// Why one of the answers is false. Empty when both are true.
    pub reason: String,
}

impl Keyed for Review {
    fn key(&self) -> String {
        format!("check {}", self.check)
    }
}

/// The items of a reply that reviews `count` traces, each labelled as `gather` labels a refusal. A reply that is not an
/// object holding `reviews` alone is refused as a whole. Inside it, a review is refused when its number is not one the
/// request numbers, and when a field has the wrong type. A false answer is a review like another, also without a reason:
/// it refuses its check in `settle`. A trace with no review, or with more than one, is refused by its label, so
/// the repair names it, and each review that reads well among those more than one stands.
pub fn read_reviews(value: &Value, count: usize) -> Checked<Review> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    if object.len() != 1 || !object.contains_key("reviews") {
        return Err("the reply holds reviews and nothing else".to_owned());
    }
    let items = object
        .get("reviews")
        .and_then(Value::as_array)
        .ok_or("the reply has no list of reviews")?;
    let in_request = |number: i64| usize::try_from(number).is_ok_and(|n| (1..=count).contains(&n));
    let entries: Vec<Entry> = items
        .iter()
        .enumerate()
        .map(|(position, item)| {
            let number = item.get("check").and_then(Value::as_i64);
            let label = match number {
                Some(number) if in_request(number) => format!("check {number}"),
                _ => format!("reviews[{position}]"),
            };
            Entry {
                number,
                label,
                reading: read_review(item, in_request),
            }
        })
        .collect();
    let mut out = Vec::new();
    for number in 1..=count {
        let label = format!("check {number}");
        let mine: Vec<&Entry> = entries
            .iter()
            .filter(|entry| entry.number == i64::try_from(number).ok())
            .collect();
        match mine.as_slice() {
            [] => out.push((label, Err(format!("no review for check {number}")))),
            [only] => out.push((label, only.reading.clone())),
            many => {
                out.push((
                    label.clone(),
                    Err(format!("check {number} is reviewed {} times", many.len())),
                ));
                out.extend(
                    many.iter()
                        .filter(|entry| entry.reading.is_ok())
                        .map(|entry| (label.clone(), entry.reading.clone())),
                );
            }
        }
    }
    out.extend(
        entries
            .iter()
            .filter(|entry| !entry.number.is_some_and(in_request))
            .map(|entry| (entry.label.clone(), entry.reading.clone())),
    );
    Ok(out)
}

/// A check that the reviews refuse, with the reason listed for it: the first reason a refusing review gives, or `no reason
/// given`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The number of the check, as the request numbers it.
    pub check: usize,
    /// The reason listed for the check.
    pub reason: String,
}

/// The reviews that stand: a check that some review refuses, that is, gives a false answer, is dropped and listed, whichever
/// reply gave the review, and with or without a reason. So a repair cannot undo a refusal, and an approval cannot hide one. A
/// check that no review refuses keeps its first review. The kept reviews and the refusals each come in the order of the
/// check numbers. The reviews are those of ONE request, its first reply and its repair, because the numbers are those of that
/// request. A caller must not pass the reviews of two requests, such as two halves of a group, each numbered from 1: `settle`
/// would then merge two different checks.
pub fn settle(reviews: &[Review]) -> (Vec<Review>, Vec<Refusal>) {
    let mut numbers: Vec<usize> = reviews.iter().map(|review| review.check).collect();
    numbers.sort_unstable();
    numbers.dedup();
    let mut kept = Vec::new();
    let mut refused = Vec::new();
    for number in numbers {
        let mine: Vec<&Review> = reviews
            .iter()
            .filter(|review| review.check == number)
            .collect();
        let refusing: Vec<&Review> = mine
            .iter()
            .copied()
            .filter(|review| !(review.tests_obligation && review.only_required))
            .collect();
        if refusing.is_empty() {
            kept.extend(mine.first().map(|review| (*review).clone()));
        } else {
            let reason = refusing
                .iter()
                .map(|review| review.reason.trim())
                .find(|reason| !reason.is_empty())
                .unwrap_or("no reason given");
            refused.push(Refusal {
                check: number,
                reason: reason.to_owned(),
            });
        }
    }
    (kept, refused)
}

/// An entry of the reply as it was read: its number if it has one, its label and its reading.
struct Entry {
    number: Option<i64>,
    label: String,
    reading: Result<Review, String>,
}

/// One review, read field by field. Its number must be one the request numbers.
fn read_review(item: &Value, in_request: impl Fn(i64) -> bool) -> Result<Review, String> {
    let shaped = item.as_object().is_some_and(|map| map.len() == 4);
    let check = item.get("check").and_then(Value::as_i64);
    let tests = item.get("tests_obligation").and_then(Value::as_bool);
    let only = item.get("only_required").and_then(Value::as_bool);
    let reason = item.get("reason").and_then(Value::as_str);
    let (Some(check), Some(tests_obligation), Some(only_required), Some(reason), true) =
        (check, tests, only, reason, shaped)
    else {
        return Err(
            "a review holds check, tests_obligation, only_required and reason, of the types the schema gives".to_owned(),
        );
    };
    if !in_request(check) {
        return Err(format!("check {check} is not in the request"));
    }
    Ok(Review {
        check: usize::try_from(check).unwrap_or(0),
        tests_obligation,
        only_required,
        reason: reason.to_owned(),
    })
}

/// The instruction, with the package filled in.
const INSTRUCTION: &str = r#"You compare checks with the obligations they were written for. The obligations are about symbols of the Python package `{package}`.

The file below is the code that defines those symbols. The records after it are the obligations, numbered 1 to n in the order given. Each obligation is a record; its sentence says what the code must meet. The list after the records holds one trace for each obligation, under the same number. A trace is a list of steps that run in order.

How to read a trace:
- `call` calls a function or a method with positional arguments. `Class.__init__` constructs the instance that later steps use.
- `assign` sets a public attribute of that instance.
- `repeat` runs its steps `times` times. `$round` is the round number, counted from 0: `{"$round": {"plus": p, "times": t}}` is t × round + p.
- `expect` says how the step ends: `returns` a value, `raises` an exception, or `completes`, which means only that it returns.
- `observations` are values read after the step: an attribute or a property, a `length`, or a kept result.
- `save` keeps a result under a name, and `$saved` uses it. `$bytes` is a bytes value.

Answer two questions about each trace.
1. tests_obligation: does the trace set up the condition of its obligation, and then observe its guarantee? Answer false when the condition is never set up, when no expectation reads what the guarantee says, or when the trace is about something else.
2. only_required: is every expectation in the trace required by the obligation, or by the setup that it needs? Look at each `expect` and each observation, in every step. Answer false when one of them fixes something that the obligation does not require, even if the code in the file does it: for example the wording of a message, an order that the obligation does not state, or an attribute that the obligation does not name, unless the guarantee is read through it. Each call and assignment states how it ends. A call whose return value neither the obligation nor a later step needs expects `completes` with a `save`. This holds for the call under test too. A constructor and an assignment that succeed always give null, so `returns: null` on them is right and fixes nothing. {leading}

Answer from the obligation's sentence and the trace. Use the code only to see what the names mean. Do not judge whether the code meets an expectation, and do not judge whether the obligation is a good one or whether another check would be better.

Give a reason when either answer is false: one short sentence that names the step or the expectation. Give an empty reason when both are true.

Reply with JSON only, matching the schema: `{"reviews": [{"check": n, "tests_obligation": true, "only_required": true, "reason": ""}]}`, with one entry for each trace, and check given as the number of its obligation above.
"#;

#[cfg(test)]
pub(crate) mod tests {
    use super::{LEADING_STEP_RULE, PROMPT_VERSION, STAGE, prompt, settle};
    use crate::ports::Part;
    use hypertrial_contracts::{
        Common, Obligation, Provenance, Record, RecordId, RelPath, Revision, Statement, Symbol,
        Text,
    };
    use hypertrial_repository::Snapshot;
    use tempfile::TempDir;

    /// A snapshot of one code file, which the review request sends whole.
    fn snapshot() -> (TempDir, Snapshot) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the directory");
        std::fs::write(source.join("pkg/queue.py"), "class Queue:\n    pass\n").expect("the file");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        (dir, snapshot)
    }

    /// The text the engine writes for the request: its instruction, its schema, and each instruction part.
    fn engine_text(request: &crate::ports::ModelRequest) -> String {
        let mut text = request.schema.to_string();
        for part in &request.parts {
            if let Part::Instruction(instruction) = part {
                text.push_str(instruction);
            }
        }
        text
    }

    /// The review request says nothing of a change, a version or a diff: the engine's own text holds none of them (O96).
    #[test]
    fn the_review_request_says_nothing_of_a_change() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let traces = vec![r#"{"steps": []}"#.to_owned()];
        let built = prompt(&snapshot, &file, &[], &traces, "pkg").expect("the prompt");
        let request = built
            .request(RecordId::new("call-review-1").expect("a call"))
            .expect("the request");
        assert_eq!(request.stage.as_str(), STAGE);
        assert_eq!(request.prompt_version.as_str(), PROMPT_VERSION);
        let text = engine_text(&request).to_lowercase();
        for word in ["change", "version", "diff", "revision"] {
            assert!(!text.contains(word), "the review request names {word}");
        }
        assert!(
            text.contains("the traces, numbered 1 to n"),
            "the traces are numbered"
        );
    }

    /// The review states the rule in the words the writing request uses, and fills its placeholder (O96).
    #[test]
    fn the_review_request_states_the_rule_the_writing_request_states() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let traces = vec![r#"{"steps": []}"#.to_owned()];
        let built = prompt(&snapshot, &file, &[], &traces, "pkg").expect("the prompt");
        assert!(
            built.instruction.contains(LEADING_STEP_RULE),
            "the rule is stated"
        );
        assert!(
            !built.instruction.contains("{leading}"),
            "the placeholder is filled"
        );
    }

    /// The reply reads each review, and a trace with no review is refused by its label (O96).
    #[test]
    fn a_reply_refuses_a_trace_with_no_review_and_reads_a_false_answer_without_a_reason_as_a_review()
     {
        use super::read_reviews;
        use serde_json::json;
        let items = read_reviews(
            &json!({"reviews": [
                {"check": 1, "tests_obligation": true, "only_required": true, "reason": ""},
                {"check": 2, "tests_obligation": false, "only_required": true, "reason": ""},
            ]}),
            3,
        )
        .expect("the shape is right");
        let labelled = |label: &str| items.iter().find(|(name, _)| name == label).expect(label);
        assert!(labelled("check 1").1.is_ok());
        // A false answer without a reason is a review: it stands, and `settle` refuses its check.
        let false_without_reason = labelled("check 2").1.as_ref().expect("a review");
        assert!(!false_without_reason.tests_obligation && false_without_reason.reason.is_empty());
        assert_eq!(
            labelled("check 3").1.as_ref().err().map(String::as_str),
            Some("no review for check 3")
        );
        let whole = read_reviews(&json!({"reviews": [], "extra": 1}), 1);
        assert!(whole.is_err());
        let stray = read_reviews(
            &json!({"reviews": [
                {"check": 9, "tests_obligation": true, "only_required": true, "reason": ""},
                {"check": 1, "tests_obligation": true, "only_required": true, "reason": ""},
                {"check": 1, "tests_obligation": true, "only_required": true, "reason": ""},
            ]}),
            2,
        )
        .expect("the shape is right");
        let refused = |label: &str| {
            stray
                .iter()
                .filter(|(name, _)| name == label)
                .map(|(_, reading)| reading.as_ref().err().cloned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            refused("reviews[0]"),
            [Some("check 9 is not in the request".to_owned())]
        );
        // One refusal for the count, and each reading that reads well stands as a review.
        assert_eq!(
            refused("check 1"),
            [Some("check 1 is reviewed 2 times".to_owned()), None, None]
        );
    }

    /// An obligation record about a method of the fixture's queue, numbered in the test's request.
    pub(crate) fn obligation(number: u32) -> Record {
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        Record::Obligation(Obligation::new(
            Common {
                id: RecordId::new(&format!("obl-{number:04}")).expect("an identifier"),
                revision,
                provenance: Provenance::Engine,
            },
            Statement {
                subject: Symbol::new("pkg.queue.Queue.put").expect("a symbol"),
                condition: Text::new("the queue has room").expect("a condition"),
                guarantee: Text::new("the item is stored").expect("a guarantee"),
            },
        ))
    }

    /// The parts of the review request: the file, one record for each obligation, and the numbered traces (O96).
    #[test]
    fn the_review_request_sends_the_file_the_obligations_and_the_numbered_traces() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let traces = vec![r#"{"steps": []}"#.to_owned(), r#"{"steps": []}"#.to_owned()];
        let records = [obligation(1), obligation(2)];
        let built = prompt(&snapshot, &file, &records, &traces, "pkg").expect("the prompt");
        let request = built
            .request(RecordId::new("call-review-2").expect("a call"))
            .expect("the request");
        let Part::Included(included) = &request.parts[1] else {
            panic!("the file follows the instruction");
        };
        assert_eq!(included.path().as_str(), "pkg/queue.py");
        let records_sent = request
            .parts
            .iter()
            .filter(|part| matches!(part, Part::Record { .. }))
            .count();
        assert_eq!(records_sent, 2, "one record for each obligation");
        let Some(Part::Instruction(numbered)) = request.parts.last() else {
            panic!("the traces are the last part");
        };
        assert!(
            numbered.contains("1. {\"steps\": []}\n2. {\"steps\": []}\n"),
            "{numbered}"
        );
    }

    /// A review that is not an object with four fields of the right types is refused (mutants of the shape rule). Its answer
    /// `only_required` is answered on its own: a false one is a review with or without a reason (O96).
    #[test]
    fn a_review_has_exactly_its_four_fields_and_a_false_only_required_without_a_reason_is_a_refusal()
     {
        use super::read_reviews;
        use serde_json::json;
        let extra = read_reviews(
            &json!({"reviews": [
                {"check": 1, "tests_obligation": true, "only_required": true, "reason": "", "extra": 1}
            ]}),
            1,
        )
        .expect("the shape is right");
        assert!(
            extra[0].1.is_err(),
            "a review with an extra field is refused"
        );
        let only = read_reviews(
            &json!({"reviews": [
                {"check": 1, "tests_obligation": true, "only_required": false, "reason": ""}
            ]}),
            1,
        )
        .expect("the shape is right");
        let review = only[0].1.as_ref().expect("a review");
        assert!(review.reason.is_empty(), "the reason is empty, as given");
        let (kept, refused) = settle(std::slice::from_ref(review));
        assert!(kept.is_empty(), "a false answer drops its check");
        assert_eq!(
            refused,
            vec![super::Refusal {
                check: 1,
                reason: "no reason given".to_owned()
            }]
        );
    }

    /// The reviews that stand: a refusal of a check in either reply drops it, an approval alone keeps the check once.
    #[test]
    fn settle_drops_a_check_with_a_refusal_and_keeps_one_approval_of_the_others() {
        use super::Review;
        let review = |check: usize, tests_obligation: bool| Review {
            check,
            tests_obligation,
            only_required: true,
            reason: String::new(),
        };
        let (kept, refused) = settle(&[
            review(2, true),
            review(1, true),
            review(1, false),
            review(2, true),
        ]);
        let numbers: Vec<usize> = kept.iter().map(|review| review.check).collect();
        assert_eq!(
            numbers,
            [2],
            "check 1 has a refusal, and check 2 is kept once"
        );
        assert_eq!(
            refused,
            vec![super::Refusal {
                check: 1,
                reason: "no reason given".to_owned()
            }],
            "the refusal of check 1 is listed"
        );
    }

    /// Two approvals of one check keep the first of them, whatever reason each gives: the reviews are those of one request, and
    /// the first reply's approval stands (O96).
    #[test]
    fn settle_keeps_the_first_approval_of_a_check_with_two_reasons() {
        let approval = |reason: &str| super::Review {
            check: 1,
            tests_obligation: true,
            only_required: true,
            reason: reason.to_owned(),
        };
        let (kept, refused) = settle(&[approval("first"), approval("second")]);
        assert!(refused.is_empty(), "two approvals refuse nothing");
        assert_eq!(kept.len(), 1, "the check is kept once");
        assert_eq!(kept[0].reason, "first", "the first approval is kept");
    }

    /// A false `only_required` is a refusal as much as a false `tests_obligation`, and the reason it gives is listed.
    #[test]
    fn settle_refuses_a_check_whose_only_required_is_false_and_lists_its_reason() {
        let review = super::Review {
            check: 3,
            tests_obligation: true,
            only_required: false,
            reason: "  it also asserts the message  ".to_owned(),
        };
        let (kept, refused) = settle(&[review]);
        assert!(kept.is_empty());
        assert_eq!(
            refused,
            vec![super::Refusal {
                check: 3,
                reason: "it also asserts the message".to_owned()
            }]
        );
    }

    /// The repair of the review is answered by `Repair::RefusalWins`, so a refusal in it drops the check.
    #[test]
    fn the_review_prompt_repairs_by_refusal_wins() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let built = prompt(&snapshot, &file, &[], &[], "pkg").expect("the prompt");
        assert_eq!(built.repair, crate::prompt::Repair::RefusalWins);
    }

    /// A check reviewed twice in one reply: its refusal counts, and each reading that is a review stands, so a false one
    /// among them refuses the check.
    #[test]
    fn a_check_reviewed_twice_keeps_each_reading_that_is_a_review() {
        use super::read_reviews;
        use serde_json::json;
        let items = read_reviews(
            &json!({"reviews": [
                {"check": 1, "tests_obligation": true, "only_required": true, "reason": ""},
                {"check": 1, "tests_obligation": false, "only_required": true, "reason": ""},
            ]}),
            1,
        )
        .expect("the shape is right");
        let reviews: Vec<super::Review> = items
            .iter()
            .filter_map(|(_, reading)| reading.as_ref().ok().cloned())
            .collect();
        assert_eq!(reviews.len(), 2, "both readings are reviews");
        let (kept, refused) = settle(&reviews);
        assert!(kept.is_empty(), "the false one drops the check");
        assert_eq!(refused.len(), 1);
    }

    /// The instruction of the review prompt, byte for byte, for the package `pkg`. Any change to its text moves the pin.
    #[test]
    fn the_review_instruction_is_pinned_to_its_text() {
        let (_dir, snapshot) = snapshot();
        let file = RelPath::new("pkg/queue.py").expect("a path");
        let built = prompt(&snapshot, &file, &[], &[], "pkg").expect("the prompt");
        let digest = hypertrial_contracts::Digest::of_bytes(built.instruction.as_bytes());
        assert_eq!(
            digest.to_string(),
            "84ceecb7f2758e477e38259dd356d5d336d4bdd03c9925abd757384115d4ab6b"
        );
    }
}
