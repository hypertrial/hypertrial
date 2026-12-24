//! Tests of the group loop (steps 3 to 6). The build's stages run through a scripted model, and the checks through a runner
//! whose verdicts are scripted in order, per purpose. The base and the changed revisions are two trees of the build's fixture
//! package `waiting_queue`, which differ in one comparison.

use super::group;
use super::runs::{At, Ran, fault_of};
use super::{Ended, Extension, Sides, Why};
use crate::build::Run;
use crate::build::call::tests::open;
use crate::build::inventory::Inventory;
use crate::fake::{CounterNonce, FakeModel};
use crate::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, ModelCallError, ModelReply,
    RunEnvironment,
};
use crate::store::Store;
use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Cost, Coverage, CoverageDegree, Digest,
    Method, Obligation, Provenance, Purpose, Record, RecordId, RelPath, Revision, RunOutcome,
    Statement, Symbol, Text,
};
use hypertrial_repository::{FileChange, Snapshot};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tempfile::TempDir;

const PACKAGE: &str = "waiting_queue";
const ENQUEUE: &str = "waiting_queue.WaitingQueue.enqueue";
const INIT: &str = "waiting_queue.WaitingQueue.__init__";
const CHANGED_TEXT: &str = "if len(self._items) >= self.capacity:";
const REGRESSED_TEXT: &str = "if len(self._items) > self.capacity:";
const FILE: &str = "waiting_queue/__init__.py";
const RUN: &str = "run-0001";
const CLASS: &str = "waiting_queue.WaitingQueue";
const DOC: &str = "waiting_queue/README.md";

/// What a scripted run gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The body passes, the failing control fails and the witness is reached: the check qualifies at the base.
    Pass,
    /// The body passes, and the control and the witness are as in `Pass`. At the changed revision, the same shape fails.
    Fail,
    /// The body fails, at its second observation of its second step.
    FailBody,
    /// The failing control passes.
    ControlPasses,
    /// The witness is not reached.
    WitnessMissing,
    /// The runner gives no result, with a reason.
    NoResult,
    /// The runner is unavailable.
    Unavailable,
    /// The run ends in an error: its result says so, and its log is not stored.
    ErrorOutcome,
    /// The result is of another method than the check's: the engine does not take it as the check's result.
    WrongMethod,
}

/// A check runner that gives the scripted verdicts, in order, for each purpose. A run with no verdict left gives no result.
#[derive(Default)]
struct Runner {
    base: Mutex<VecDeque<Verdict>>,
    changed: Mutex<VecDeque<Verdict>>,
    runs: Mutex<Vec<Purpose>>,
}

impl Runner {
    fn script(&self, purpose: Purpose, verdicts: &[Verdict]) {
        let queue = if purpose == Purpose::Base {
            &self.base
        } else {
            &self.changed
        };
        queue.lock().expect("lock").extend(verdicts.iter().copied());
    }

    /// How many runs were asked for at each purpose.
    fn count(&self, purpose: Purpose) -> usize {
        self.runs
            .lock()
            .expect("lock")
            .iter()
            .filter(|&&found| found == purpose)
            .count()
    }
}

impl CheckRunner for Runner {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(b"harness"),
            image_id: "image-test".to_owned(),
        }
    }

    fn run_check(
        &self,
        _snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.runs.lock().expect("lock").push(inputs.purpose);
        let queue = if inputs.purpose == Purpose::Base {
            &self.base
        } else {
            &self.changed
        };
        let verdict = queue
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or(Verdict::NoResult);
        outcome(check, inputs, verdict)
    }
}

/// The outcome a verdict gives, with the result and the log the runner would write.
fn outcome(
    _check: &Check,
    inputs: &CheckInputs,
    verdict: Verdict,
) -> Result<CheckOutcome, CheckRunError> {
    let (run, control, witness, log) = match verdict {
        Verdict::Pass => (RunOutcome::Passed, RunOutcome::Failed, true, plain_log()),
        Verdict::Fail => (RunOutcome::Failed, RunOutcome::Failed, true, plain_log()),
        Verdict::FailBody => (RunOutcome::Failed, RunOutcome::Failed, true, body_log()),
        Verdict::ControlPasses => (RunOutcome::Passed, RunOutcome::Passed, true, plain_log()),
        Verdict::WitnessMissing => (RunOutcome::Passed, RunOutcome::Failed, false, plain_log()),
        Verdict::ErrorOutcome => (RunOutcome::Error, RunOutcome::Failed, true, plain_log()),
        Verdict::WrongMethod => (RunOutcome::Passed, RunOutcome::Failed, true, plain_log()),
        Verdict::NoResult => return Err(CheckRunError::new("the runner gave no result")),
        Verdict::Unavailable => return Err(CheckRunError::unavailable("the runner is gone")),
    };
    let log = log.into_bytes();
    let method = if matches!(verdict, Verdict::WrongMethod) {
        Method::Test
    } else {
        Method::Trace
    };
    Ok(CheckOutcome {
        result: CheckResult {
            common: Common {
                id: inputs.result_id.clone(),
                revision: inputs.revision.clone(),
                provenance: Provenance::Engine,
            },
            outcome: run,
            control_outcome: control,
            witness_reached: witness,
            artifact: Artifact::Source,
            method,
            coverage: Coverage::new(CoverageDegree::Sampled, inputs.subjects.clone(), Vec::new())
                .expect("coverage"),
            correspondence: Correspondence::Tested,
            log_digest: Digest::of_bytes(&log),
        },
        log,
    })
}

/// A log of a run that names no step: its body, control or witness is not what the reason is about.
fn plain_log() -> String {
    "a run of the check\n".to_owned()
}

/// A log whose body mismatches at its second step, at the second observation. The observed value is not in any reason.
fn body_log() -> String {
    json!({"runs": [{"role": "body", "report": {"steps": [
        {"status": "matched", "observations": []},
        {"status": "mismatched", "observations": [
            {"status": "matched", "value": 987654},
            {"status": "mismatched", "value": 987654},
        ]},
    ]}}]})
    .to_string()
}

/// The traces of every check the tests write. The body and the witness pass on the base; the failing control fails there,
/// since a queue of capacity one raises on its second item.
fn body_text() -> String {
    trace(vec![
        step(INIT, json!([1]), json!({"returns": null})),
        step(
            "WaitingQueue.enqueue",
            json!(["a"]),
            json!({"returns": null}),
        ),
    ])
}

fn control_text() -> String {
    trace(vec![
        step(INIT, json!([1]), json!({"returns": null})),
        step(
            "WaitingQueue.enqueue",
            json!(["a"]),
            json!({"returns": null}),
        ),
        step(
            "WaitingQueue.enqueue",
            json!(["b"]),
            json!({"returns": null}),
        ),
    ])
}

fn witness_text() -> String {
    trace(vec![
        step(INIT, json!([1]), json!({"returns": null})),
        step(
            "WaitingQueue.enqueue",
            json!(["a"]),
            json!({"returns": null}),
        ),
    ])
}

fn trace(steps: Vec<Value>) -> String {
    json!({"steps": steps}).to_string()
}

fn step(operation: &str, args: Value, expect: Value) -> Value {
    json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": []})
}

/// The reply of `checks-change`: one check for each number given, with the same three traces.
fn checks_reply(numbers: &[u64]) -> Value {
    let checks: Vec<Value> = numbers
        .iter()
        .map(|number| {
            json!({"obligation": number, "body": body_text(), "failing_control": control_text(), "witness": witness_text()})
        })
        .collect();
    json!({"checks": checks, "inexpressible": []})
}

/// The reply of `check-review` that approves each check of the given numbers.
fn approve(numbers: &[usize]) -> Value {
    let reviews: Vec<Value> = numbers
        .iter()
        .map(|number| json!({"check": number, "tests_obligation": true, "only_required": true, "reason": ""}))
        .collect();
    json!({"reviews": reviews})
}

fn reply(value: Value) -> Result<ModelReply, ModelCallError> {
    Ok(ModelReply {
        value,
        call: RecordId::new("call-echo").expect("a call"),
        model: Text::new("model-test").expect("a model"),
        cost: Cost::from_micro_dollars(1_000),
    })
}

fn malformed() -> Result<ModelReply, ModelCallError> {
    reply(json!({"bad": true}))
}

fn truncated() -> Result<ModelReply, ModelCallError> {
    Err(ModelCallError::Truncated {
        call: RecordId::new("call-echo").expect("a call"),
        charged: Cost::from_micro_dollars(1_000),
    })
}

/// A base revision of the fixture, its changed revision, and the stores and ports one test uses.
struct Case {
    _dir: TempDir,
    store: Store,
    models: FakeModel,
    runner: Runner,
    nonces: CounterNonce,
    base: Snapshot,
    changed: Snapshot,
    base_revision: Revision,
    changed_revision: Revision,
    files: Vec<FileChange>,
    claims: BTreeMap<RecordId, RecordId>,
    obligations: Vec<Obligation>,
}

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/build")
        .join(relative)
}

/// Copies a fixture tree into a directory that can be written. A snapshot's files are read-only.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("the directory");
    for entry in std::fs::read_dir(from).expect("the fixture") {
        let entry = entry.expect("an entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("a type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("a file");
        }
    }
}

fn revision_of(snapshot: &Snapshot) -> Revision {
    Revision::new(&snapshot.digest().to_string()).expect("a revision")
}

impl Case {
    /// A case with one obligation for each `(subject, guarantee)`, in rank order. The changed tree differs in one comparison
    /// of `WaitingQueue.__init__`'s file.
    fn new(specs: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let base = Snapshot::copy_directory(&fixture("target"), &dir.path().join("base"))
            .expect("the base");
        let changed_source = dir.path().join("changed-source");
        copy_tree(&fixture("target"), &changed_source);
        let text = std::fs::read_to_string(changed_source.join(FILE)).expect("the file");
        std::fs::write(
            changed_source.join(FILE),
            text.replace(CHANGED_TEXT, REGRESSED_TEXT),
        )
        .expect("the change");
        let changed = Snapshot::copy_directory(&changed_source, &dir.path().join("changed"))
            .expect("the changed");
        let store = Store::create(&dir.path().join("state"), "waiting-queue").expect("the store");
        let mut claims = BTreeMap::new();
        let mut obligations = Vec::new();
        for (index, (subject, guarantee)) in specs.iter().enumerate() {
            let obligation_id = RecordId::new(&format!("obl-{:04}", index + 1)).expect("an id");
            let claim_id = RecordId::new(&format!("clm-{:04}", index + 1)).expect("an id");
            let base_revision = revision_of(&base);
            obligations.push(Obligation::new(
                Common {
                    id: obligation_id.clone(),
                    revision: base_revision.clone(),
                    provenance: Provenance::Engine,
                },
                Statement {
                    subject: Symbol::new(subject).expect("a symbol"),
                    condition: Text::new("the queue is full").expect("text"),
                    guarantee: Text::new(guarantee).expect("text"),
                },
            ));
            claims.insert(obligation_id, claim_id);
        }
        Self {
            base_revision: revision_of(&base),
            changed_revision: revision_of(&changed),
            files: vec![FileChange::Modified(RelPath::new(FILE).expect("a path"))],
            _dir: dir,
            store,
            models: FakeModel::new(),
            runner: Runner::default(),
            nonces: CounterNonce::default(),
            base,
            changed,
            claims,
            obligations,
        }
    }

    /// Runs the group loop over all the case's obligations, in rank order.
    fn run(&self) -> Result<Extension, Ended> {
        self.run_over(&self.obligations.iter().collect::<Vec<_>>())
    }

    fn run_over(&self, asked: &[&Obligation]) -> Result<Extension, Ended> {
        let (mut run, inventory) = self.parts();
        let sides = self.sides(&inventory);
        super::run(&mut run, &sides, asked, super::Extension::default(), None)
    }

    fn parts(&self) -> (Run<'_>, Inventory<'_>) {
        let inventory = Inventory::of(
            self.base_revision.clone(),
            &self.base,
            &Symbol::new(PACKAGE).expect("a symbol"),
        )
        .expect("the inventory");
        let run_id = RecordId::new(RUN).expect("a run");
        let mut run = open(
            &self.store,
            &run_id,
            &self.models,
            &self.runner,
            &self.nonces,
            true,
        );
        run.revision = self.base_revision.clone();
        (run, inventory)
    }

    fn sides<'a>(&'a self, inventory: &'a Inventory<'a>) -> Sides<'a> {
        Sides {
            base: &self.base,
            inventory,
            changed: &self.changed,
            revision: &self.changed_revision,
            files: &self.files,
            claims: &self.claims,
        }
    }
}

/// The verdicts of one check at each purpose, in the order the step asks for them.
fn script(case: &Case, base: &[Verdict], changed: &[Verdict]) {
    case.runner.script(Purpose::Base, base);
    case.runner.script(Purpose::Changed, changed);
}

/// A case with one obligation on `enqueue`.
fn kept_case() -> Case {
    Case::new(&[(ENQUEUE, "enqueue raises when the queue is full")])
}

#[test]
fn a_check_that_fails_on_the_base_is_asked_once_more_and_then_dropped() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    script(&case, &[Verdict::FailBody, Verdict::FailBody], &[]);
    let extension = case.run().expect("the step runs");
    assert_eq!(
        case.runner.count(Purpose::Base),
        2,
        "the check and its second request"
    );
    assert_eq!(
        case.runner.count(Purpose::Changed),
        0,
        "nothing reaches the changed revision"
    );
    let dropped = &extension.report.dropped;
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].why, Why::Base);
    assert!(extension.base.is_empty());
    assert!(extension.report.checks.is_empty());
}

#[test]
fn the_second_request_names_the_step_and_not_the_value() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    script(&case, &[Verdict::FailBody, Verdict::FailBody], &[]);
    case.run().expect("the step runs");
    let requests = case.models.requests();
    let second = requests
        .iter()
        .filter(|request| request.stage.as_str() == "checks-change")
        .nth(1)
        .expect("a second request");
    let text: String = second
        .parts
        .iter()
        .filter_map(|part| match part {
            crate::ports::Part::Instruction(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        text.contains("obligation 1: the body's step 2 was not met, at its observation 2"),
        "{text}"
    );
    assert!(text.contains("trace: {"), "{text}");
    assert!(
        !text.contains("987654"),
        "the observed value is not sent: {text}"
    );
}

#[test]
fn a_check_that_fails_on_the_base_and_passes_when_asked_again_is_kept_and_reviewed() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(
        &case,
        &[Verdict::FailBody, Verdict::Pass, Verdict::Pass],
        &[Verdict::Fail, Verdict::Fail],
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    assert!(
        extension.report.dropped.is_empty(),
        "{:?}",
        extension.report.dropped
    );
}

#[test]
fn a_check_the_review_refuses_is_dropped() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script(
        "check-review",
        reply(json!({"reviews": [{"check": 1, "tests_obligation": false, "only_required": true, "reason": "it tests nothing"}]})),
    );
    script(&case, &[Verdict::Pass], &[]);
    let extension = case.run().expect("the step runs");
    assert_eq!(case.runner.count(Purpose::Changed), 0);
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Review);
    assert_eq!(extension.report.dropped[0].reason, "it tests nothing");
}

#[test]
fn a_cut_off_review_drops_its_groups_checks() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", truncated());
    script(&case, &[Verdict::Pass], &[]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::NotReviewed);
    assert_eq!(case.runner.count(Purpose::Changed), 0);
}

#[test]
fn a_cut_off_checks_change_answer_is_split_and_each_half_is_asked_on_its_own() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises when the queue is full"),
        (ENQUEUE, "enqueue keeps the item it refuses out"),
    ]);
    case.models.script("checks-change", truncated());
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1, 2])));
    script(
        &case,
        &[Verdict::Pass, Verdict::Pass],
        &[Verdict::Pass, Verdict::Pass],
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 2, "{:?}", extension.report);
    let requests = case
        .models
        .requests()
        .into_iter()
        .filter(|request| request.stage.as_str() == "checks-change")
        .count();
    assert_eq!(requests, 3, "the whole group, then each half");
}

#[test]
fn a_malformed_half_of_a_cut_off_answer_drops_only_its_own_obligations() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises when the queue is full"),
        (ENQUEUE, "enqueue keeps the item it refuses out"),
    ]);
    case.models.script("checks-change", truncated());
    // The first half gives its check. The second half is malformed, and so is its repair.
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("checks-change", malformed());
    case.models.script("checks-change", malformed());
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    assert_eq!(
        extension.report.checks[0].obligation,
        RecordId::new("obl-0001").expect("an id"),
        "{:?}",
        extension.report.checks
    );
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(
        extension.report.dropped[0].obligation,
        RecordId::new("obl-0002").expect("an id"),
        "{:?}",
        extension.report.dropped
    );
    assert_eq!(extension.report.dropped[0].why, Why::Malformed);
}

#[test]
fn a_failure_that_does_not_repeat_is_unstable() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(
        &case,
        &[Verdict::Pass, Verdict::Pass],
        &[Verdict::Fail, Verdict::Pass],
    );
    let extension = case.run().expect("the step runs");
    assert!(extension.report.checks.is_empty());
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Unstable);
    assert_eq!(case.runner.count(Purpose::Changed), 2);
    assert!(extension.changed.is_empty());
}

#[test]
fn a_check_that_fails_twice_on_the_change_is_kept_with_its_first_result() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(
        &case,
        &[Verdict::Pass, Verdict::Pass],
        &[Verdict::Fail, Verdict::Fail],
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    assert_eq!(
        extension.changed.len(),
        2,
        "the changed result and its edge"
    );
}

#[test]
fn a_check_with_no_result_at_the_change_is_dropped() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::NoResult]);
    let extension = case.run().expect("the step runs");
    assert!(extension.report.checks.is_empty());
    assert_eq!(extension.report.dropped[0].why, Why::NoResult);
    assert!(
        extension.report.dropped[0].reason.contains("no result"),
        "{:?}",
        extension.report
    );
}

#[test]
fn an_unavailable_runner_ends_the_step_with_the_check_named() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::Unavailable]);
    match case.run() {
        Err(Ended::Unavailable { check, reason }) => {
            assert!(!check.as_str().is_empty(), "the check is named");
            assert_eq!(reason, "the runner is gone");
        }
        other => panic!("expected an unavailable runner, got {other:?}"),
    }
}

#[test]
fn a_subject_the_stub_search_refuses_is_asked() {
    let case = Case::new(&[(INIT, "the queue starts empty")]);
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(
        case.models.requests().len(),
        2,
        "the request and the review"
    );
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
}

#[test]
fn groups_follow_the_rank_of_their_best_obligation() {
    let case = Case::new(&[
        (ENQUEUE, "1"),
        (INIT, "2"),
        (ENQUEUE, "3"),
        (ENQUEUE, "4"),
        (ENQUEUE, "5"),
        (ENQUEUE, "6"),
        (ENQUEUE, "7"),
        (ENQUEUE, "8"),
    ]);
    let asked: Vec<&Obligation> = case.obligations.iter().collect();
    let (_run, inventory) = case.parts();
    let sides = case.sides(&inventory);
    let (groups, dropped) = group::groups(&sides, &asked);
    assert!(dropped.is_empty());
    let sizes: Vec<(String, usize)> = groups
        .iter()
        .map(|group| (group.subject.to_string(), group.obligations.len()))
        .collect();
    assert_eq!(
        sizes,
        vec![
            (ENQUEUE.to_owned(), 5),
            (INIT.to_owned(), 1),
            (ENQUEUE.to_owned(), 2),
        ]
    );
    let first: Vec<String> = groups[0]
        .obligations
        .iter()
        .map(|obligation| obligation.common.id.to_string())
        .collect();
    assert_eq!(
        first,
        ["obl-0001", "obl-0003", "obl-0004", "obl-0005", "obl-0006"]
    );
}

#[test]
fn an_obligation_with_no_code_file_is_not_asked_and_is_dropped() {
    let case = Case::new(&[("waiting_queue.Missing.run", "nothing")]);
    let extension = case.run().expect("the step runs");
    assert!(case.models.requests().is_empty());
    assert_eq!(extension.report.dropped.len(), 1);
    assert_eq!(extension.report.dropped[0].why, Why::NoCodeFile);
}

#[test]
fn a_malformed_second_request_leaves_the_checks_that_already_count() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises when the queue is full"),
        (ENQUEUE, "enqueue keeps the item it refuses out"),
    ]);
    let both = json!({"checks": [
        {"obligation": 1, "body": body_text(), "failing_control": control_text(), "witness": witness_text()},
        {"obligation": 2, "body": body_text(), "failing_control": control_text(), "witness": witness_text()},
    ], "inexpressible": []});
    case.models.script("checks-change", reply(both));
    case.models.script("checks-change", malformed());
    case.models.script("checks-change", malformed());
    case.models.script("check-review", reply(approve(&[1])));
    script(
        &case,
        &[Verdict::Pass, Verdict::FailBody, Verdict::FailBody],
        &[Verdict::Pass],
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.malformed, ["checks-change/1/2"]);
    assert_eq!(
        extension.report.dropped.len(),
        1,
        "{:?}",
        extension.report.dropped
    );
    // The check the second request was for is dropped as malformed, as decision 7.2 lists a malformed reply's drops.
    assert_eq!(extension.report.dropped[0].why, Why::Malformed);
}

#[test]
fn a_malformed_review_drops_its_group_and_the_next_group_goes_on() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises"),
        (INIT, "the queue starts empty"),
    ]);
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", malformed());
    case.models.script("check-review", malformed());
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass, Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.malformed, ["check-review/1"]);
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Malformed);
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
}

#[test]
fn a_malformed_first_request_drops_its_group_and_the_next_group_goes_on() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises"),
        (INIT, "the queue starts empty"),
    ]);
    case.models.script("checks-change", malformed());
    case.models.script("checks-change", malformed());
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.malformed, ["checks-change/1/1"]);
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
}

#[test]
fn a_budget_stop_keeps_the_finished_groups_and_counts_the_rest() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises"),
        (INIT, "the queue starts empty"),
    ]);
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::Pass]);
    // The second group has no scripted reply, so its call fails and the step stops there.
    let extension = case.run().expect("a stop is not an error");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    let stopped = extension.report.stopped.expect("the step stopped");
    assert_eq!(stopped.stage, "checks-change");
    assert_eq!(stopped.unfinished, 1);
}

#[test]
fn a_check_with_an_inexpressible_answer_is_listed_and_not_run() {
    let case = kept_case();
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": [{"obligation": 1, "reason": "no form reads it"}]})),
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(case.runner.count(Purpose::Base), 0);
    assert_eq!(extension.report.inexpressible.len(), 1);
    assert_eq!(extension.report.inexpressible[0].1, "no form reads it");
}

#[test]
fn an_answer_that_gives_no_check_for_an_obligation_is_dropped_as_refused() {
    let case = kept_case();
    // An answer that leaves the obligation out is repaired once, and the repair leaves it out again.
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": []})),
    );
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": []})),
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Refused);
}

#[test]
fn a_changed_file_that_is_not_text_has_no_diff_and_is_listed() {
    let case = kept_case();
    let source = case._dir.path().join("not-text-source");
    copy_tree(&fixture("target"), &source);
    std::fs::write(source.join(FILE), [0xff_u8, 0xfe, 0x00]).expect("the file");
    let changed = Snapshot::copy_directory(&source, &case._dir.path().join("not-text"))
        .expect("the snapshot");
    let (_run, inventory) = case.parts();
    let sides = Sides {
        base: &case.base,
        inventory: &inventory,
        changed: &changed,
        revision: &case.changed_revision,
        files: &case.files,
        claims: &case.claims,
    };
    let (parts, no_diff) = group::diffs(&sides).expect("the diffs");
    assert!(parts.is_empty());
    assert_eq!(no_diff, [FILE]);
}

#[test]
fn the_fault_of_a_base_run_names_the_body_step_and_observation_and_nothing_else() {
    let body = fault_of(&result_of(Verdict::FailBody), Some(body_log().as_bytes()));
    assert_eq!(
        body.map(|fault| fault.reason).as_deref(),
        Some("the body's step 2 was not met, at its observation 2")
    );
    let control = fault_of(&result_of(Verdict::ControlPasses), None);
    assert_eq!(
        control.map(|fault| fault.reason).as_deref(),
        Some("the failing control passed: every expectation in it was met")
    );
    let witness = fault_of(&result_of(Verdict::WitnessMissing), None);
    assert_eq!(
        witness.map(|fault| fault.reason).as_deref(),
        Some("the witness did not pass, or did not enter the subject")
    );
    assert!(fault_of(&result_of(Verdict::Pass), None).is_none());
}

#[test]
fn a_run_that_is_restored_from_its_index_is_not_run_again() {
    let case = kept_case();
    let subject = Symbol::new(ENQUEUE).expect("a symbol");
    let check = check_with("chk-0001", &case.base_revision);
    let (mut run, _inventory) = case.parts();
    let at = At {
        snapshot: &case.base,
        revision: &case.base_revision,
        purpose: Purpose::Base,
    };
    script(&case, &[Verdict::Pass], &[]);
    let first = super::runs::run_once(&mut run, &at, &check, &subject, 1).expect("the run");
    assert!(first.qualifies());
    let again = super::runs::run_once(&mut run, &at, &check, &subject, 1).expect("restored");
    assert_eq!(again, first);
    assert_eq!(
        case.runner.count(Purpose::Base),
        1,
        "the second call reads the index"
    );
}

#[test]
fn a_repeat_of_the_group_loop_makes_no_call_for_a_malformed_reply() {
    let case = kept_case();
    case.models.script("checks-change", malformed());
    case.models.script("checks-change", malformed());
    let first = case.run().expect("the step runs");
    assert_eq!(first.report.malformed, ["checks-change/1/1"]);
    let calls = case.models.requests().len();
    let again = case.run().expect("the step runs again");
    assert_eq!(again.report.malformed, ["checks-change/1/1"]);
    assert_eq!(
        case.models.requests().len(),
        calls,
        "a malformed reply is final: nothing is asked again"
    );
}

/// A check with the test traces, at `revision`, with the identifier `id`.
fn check_with(id: &str, revision: &Revision) -> Check {
    let mut check = crate::validate::traces::parse_check(
        revision,
        &Provenance::Engine,
        &body_text(),
        &control_text(),
        &witness_text(),
    )
    .expect("a check");
    check.common.id = RecordId::new(id).expect("an id");
    check
}

/// The result of a verdict at the base, for the fault rules.
fn result_of(verdict: Verdict) -> CheckResult {
    let revision = Revision::new(&"a".repeat(40)).expect("a revision");
    let inputs = CheckInputs {
        result_id: RecordId::new("result-0001").expect("an id"),
        revision: revision.clone(),
        nonce: "nonce".to_owned(),
        subjects: vec![Symbol::new(ENQUEUE).expect("a symbol")],
        purpose: Purpose::Base,
    };
    outcome(&check_with("chk-0001", &revision), &inputs, verdict)
        .expect("an outcome")
        .result
}

/// A checks reply whose bodies do not call the obligation's subject: the validator refuses each of them.
fn checks_reply_not_calling_the_subject(numbers: &[u64]) -> Value {
    let body = trace(vec![step(INIT, json!([1]), json!({"returns": null}))]);
    let checks: Vec<Value> = numbers
        .iter()
        .map(|number| {
            json!({"obligation": number, "body": body, "failing_control": control_text(), "witness": witness_text()})
        })
        .collect();
    json!({"checks": checks, "inexpressible": []})
}

#[test]
fn a_check_left_out_of_the_review_is_not_reviewed() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises when the queue is full"),
        (ENQUEUE, "enqueue keeps the item it refuses out"),
    ]);
    case.models
        .script("checks-change", reply(checks_reply(&[1, 2])));
    // A review that leaves a check out is repaired once, and the repair leaves it out again.
    case.models.script("check-review", reply(approve(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass, Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::NotReviewed);
    assert_eq!(extension.report.dropped[0].reason, group::NOT_REVIEWED);
}

#[test]
fn a_check_refused_in_both_readings_keeps_the_models_reason() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    let refusal = json!({"check": 1, "tests_obligation": false, "only_required": true, "reason": "it tests nothing"});
    case.models.script(
        "check-review",
        reply(json!({"reviews": [refusal, refusal]})),
    );
    case.models
        .script("check-review", reply(json!({"reviews": [refusal]})));
    script(&case, &[Verdict::Pass], &[]);
    let extension = case.run().expect("the step runs");
    assert_eq!(case.runner.count(Purpose::Changed), 0);
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Review);
    assert_eq!(extension.report.dropped[0].reason, "it tests nothing");
}

#[test]
fn an_approval_in_the_reply_is_kept_when_its_repair_is_malformed() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    // The first reply reads the check twice, so the repair is asked; the repair is malformed, and the first reply's reading stands.
    case.models.script("check-review", reply(approve(&[1, 1])));
    case.models.script("check-review", malformed());
    script(&case, &[Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
    assert!(
        extension.report.dropped.is_empty(),
        "{:?}",
        extension.report
    );
    assert!(
        extension
            .report
            .malformed
            .contains(&"check-review/1".to_owned()),
        "{:?}",
        extension.report.malformed
    );
}

#[test]
fn a_second_request_that_cannot_express_an_obligation_lists_it_as_inexpressible() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": [{"obligation": 1, "reason": "no form reads it"}]})),
    );
    script(&case, &[Verdict::FailBody], &[]);
    let extension = case.run().expect("the step runs");
    assert_eq!(case.runner.count(Purpose::Base), 1);
    assert!(
        extension.report.dropped.is_empty(),
        "{:?}",
        extension.report
    );
    assert_eq!(
        extension.report.inexpressible.len(),
        1,
        "{:?}",
        extension.report
    );
    assert_eq!(extension.report.inexpressible[0].1, "no form reads it");
}

#[test]
fn a_second_request_refused_keeps_its_reason_beside_the_first_fault() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    // The second request's check is refused, and so is its repair.
    case.models.script(
        "checks-change",
        reply(checks_reply_not_calling_the_subject(&[1])),
    );
    case.models.script(
        "checks-change",
        reply(checks_reply_not_calling_the_subject(&[1])),
    );
    script(&case, &[Verdict::FailBody], &[]);
    let extension = case.run().expect("the step runs");
    assert!(
        extension.report.inexpressible.is_empty(),
        "{:?}",
        extension.report
    );
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Refused);
    assert!(
        extension.report.dropped[0]
            .reason
            .contains("does not call the subject"),
        "{:?}",
        extension.report.dropped[0]
    );
    assert!(
        extension.report.dropped[0]
            .reason
            .contains("the first check's fault"),
        "{:?}",
        extension.report.dropped[0]
    );
}

#[test]
fn a_refused_check_of_the_first_request_keeps_its_own_reason() {
    let case = kept_case();
    case.models.script(
        "checks-change",
        reply(checks_reply_not_calling_the_subject(&[1])),
    );
    case.models.script(
        "checks-change",
        reply(checks_reply_not_calling_the_subject(&[1])),
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Refused);
    assert!(
        extension.report.dropped[0]
            .reason
            .contains("does not call the subject"),
        "{:?}",
        extension.report.dropped[0]
    );
}

#[test]
fn a_run_that_ends_in_an_error_is_no_result_and_its_reason_is_kept() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    // The second request gives no check, and its repair gives none either: the first run's reason is the one kept.
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": []})),
    );
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": []})),
    );
    script(&case, &[Verdict::ErrorOutcome], &[]);
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert!(
        extension.report.dropped[0]
            .reason
            .contains("the check ended in an error"),
        "{:?}",
        extension.report.dropped[0]
    );
}

#[test]
fn a_second_request_that_gives_no_check_drops_with_the_first_fault() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": []})),
    );
    case.models.script(
        "checks-change",
        reply(json!({"checks": [], "inexpressible": []})),
    );
    script(&case, &[Verdict::FailBody], &[]);
    let extension = case.run().expect("the step runs");
    // The second request gives no check for the obligation, and its repair gives none: that refusal keeps its own reason
    // beside the first check's fault.
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(extension.report.dropped[0].why, Why::Refused);
    assert!(
        extension.report.dropped[0]
            .reason
            .contains("the first check's fault"),
        "{:?}",
        extension.report.dropped[0]
    );
}

#[test]
fn each_kept_check_carries_the_claim_of_its_own_obligation() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises when the queue is full"),
        (ENQUEUE, "enqueue keeps the item it refuses out"),
    ]);
    case.models
        .script("checks-change", reply(checks_reply(&[1, 2])));
    case.models.script("check-review", reply(approve(&[1, 2])));
    script(
        &case,
        &[Verdict::Pass, Verdict::Pass],
        &[Verdict::Pass, Verdict::Pass],
    );
    let extension = case.run().expect("the step runs");
    assert_eq!(extension.report.checks.len(), 2, "{:?}", extension.report);
    for kept in &extension.report.checks {
        assert_eq!(kept.claim, case.claims[&kept.obligation], "{kept:?}");
    }
    assert_ne!(
        extension.report.checks[0].claim, extension.report.checks[1].claim,
        "the two obligations have two claims"
    );
}

#[test]
fn a_stop_counts_the_obligations_of_every_group_it_leaves_unfinished() {
    let case = Case::new(&[
        (ENQUEUE, "enqueue raises when the queue is full"),
        (INIT, "a queue is built with its capacity"),
    ]);
    case.models.script(
        "checks-change",
        Err(ModelCallError::BudgetStop {
            spent: hypertrial_contracts::Cost::from_micro_dollars(1_000),
        }),
    );
    let extension = case.run().expect("the step runs");
    let stopped = extension.report.stopped.expect("the step stopped");
    assert_eq!(stopped.unfinished, 2, "{stopped:?}");
}

#[test]
fn a_result_of_another_method_is_no_result_and_its_reason_is_named() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    // The check is asked once more at the base, and that run is of the other method too.
    script(
        &case,
        &[Verdict::WrongMethod, Verdict::WrongMethod],
        &[Verdict::Pass],
    );
    let extension = case.run().expect("the step runs");
    assert!(extension.report.checks.is_empty(), "{:?}", extension.report);
    assert_eq!(extension.report.dropped.len(), 1, "{:?}", extension.report);
    assert_eq!(
        extension.report.dropped[0].reason, "the result's method is not the check's method",
        "{:?}",
        extension.report.dropped[0]
    );
}

#[test]
fn a_restored_base_fault_keeps_its_reason() {
    let case = kept_case();
    let subject = Symbol::new(ENQUEUE).expect("a symbol");
    let check = check_with("chk-0001", &case.base_revision);
    let (mut run, _inventory) = case.parts();
    let at = At {
        snapshot: &case.base,
        revision: &case.base_revision,
        purpose: Purpose::Base,
    };
    script(&case, &[Verdict::FailBody], &[]);
    let first = super::runs::run_once(&mut run, &at, &check, &subject, 1).expect("the run");
    let Ran::Result {
        fault: Some(first_fault),
        ..
    } = &first
    else {
        panic!("the first run keeps its fault");
    };
    let reason = first_fault.reason.clone();
    let again = super::runs::run_once(&mut run, &at, &check, &subject, 1).expect("restored");
    let Ran::Result {
        fault: Some(again_fault),
        ..
    } = &again
    else {
        panic!("the restored run keeps its fault");
    };
    assert_eq!(again_fault.reason, reason);
    assert_eq!(
        case.runner.count(Purpose::Base),
        1,
        "the second call reads the index"
    );
}

#[test]
fn the_step_line_of_a_replay_must_match_the_line_its_run_recorded() {
    let case = kept_case();
    let (mut run, _inventory) = case.parts();
    super::record(&mut run, &Extension::default()).expect("the first record");
    let other = Extension {
        groups: 1,
        ..Extension::default()
    };
    assert!(super::record(&mut run, &other).is_err());
}

#[test]
fn the_step_log_names_the_records_it_wrote() {
    let case = kept_case();
    let (mut run, _inventory) = case.parts();
    let mut extension = Extension::default();
    extension
        .base
        .push(Record::Obligation(case.obligations[0].clone()));
    super::record(&mut run, &extension).expect("the record");
    // The records are in the log, which the index names and `verify` checks, so an altered list is not this log.
    let digest = run.index.stage(super::STEP).expect("the step line");
    let bytes = run.store.get_log(&digest).expect("the step log");
    let payload: Value = serde_json::from_slice(&bytes).expect("a json log");
    assert_eq!(
        payload["records"].as_array().map(Vec::len),
        Some(1),
        "{payload}"
    );
}

#[test]
fn the_step_key_names_the_package_and_the_base_network() {
    let case = kept_case();
    let network = Digest::of_bytes(b"network");
    let other_network = Digest::of_bytes(b"another network");
    let snapshot = Digest::of_bytes(b"snapshot");
    let key = |network: &Digest, package: &str| {
        super::key(
            &case.base_revision,
            network,
            &case.changed_revision,
            &snapshot,
            package,
            40,
        )
        .expect("a key")
    };
    let first = key(&network, PACKAGE);
    assert_ne!(first, key(&network, "another_package"));
    assert_ne!(first, key(&other_network, PACKAGE));
}

#[test]
fn a_class_the_stub_search_cannot_stub_is_asked() {
    let case = Case::new(&[(CLASS, "a queue holds its items")]);
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models.script("check-review", reply(approve(&[1])));
    script(&case, &[Verdict::Pass], &[Verdict::Pass]);
    let extension = case.run().expect("the step runs");
    assert_eq!(
        case.models.requests().len(),
        2,
        "the request and the review"
    );
    assert_eq!(extension.report.checks.len(), 1, "{:?}", extension.report);
}

#[test]
fn a_changed_document_is_not_sent_as_a_diff() {
    let case = kept_case();
    let root = case._dir.path().join("document");
    let base_source = root.join("base-source");
    copy_tree(&fixture("target"), &base_source);
    std::fs::write(base_source.join(DOC), "the old words\n").expect("the base document");
    let changed_source = root.join("changed-source");
    copy_tree(&fixture("target"), &changed_source);
    let text = std::fs::read_to_string(changed_source.join(FILE)).expect("the file");
    std::fs::write(
        changed_source.join(FILE),
        text.replace(CHANGED_TEXT, REGRESSED_TEXT),
    )
    .expect("the change");
    std::fs::write(changed_source.join(DOC), "the new words\n").expect("the changed document");
    let base = Snapshot::copy_directory(&base_source, &root.join("base")).expect("the base");
    let changed =
        Snapshot::copy_directory(&changed_source, &root.join("changed")).expect("the changed");
    let files = [
        FileChange::Modified(RelPath::new(FILE).expect("a path")),
        FileChange::Modified(RelPath::new(DOC).expect("a path")),
    ];
    let (_run, inventory) = case.parts();
    let sides = Sides {
        base: &base,
        inventory: &inventory,
        changed: &changed,
        revision: &case.changed_revision,
        files: &files,
        claims: &case.claims,
    };
    let (parts, no_diff) = group::diffs(&sides).expect("the diffs");
    assert_eq!(parts.len(), 1, "only the code file has a diff");
    assert!(no_diff.is_empty(), "{no_diff:?}");
}

#[test]
fn a_control_fault_sends_the_control_trace_in_the_second_request() {
    let case = kept_case();
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    case.models
        .script("checks-change", reply(checks_reply(&[1])));
    script(
        &case,
        &[Verdict::ControlPasses, Verdict::ControlPasses],
        &[],
    );
    case.run().expect("the step runs");
    let requests = case.models.requests();
    let second = requests
        .iter()
        .filter(|request| request.stage.as_str() == "checks-change")
        .nth(1)
        .expect("a second request");
    let text: String = second
        .parts
        .iter()
        .filter_map(|part| match part {
            crate::ports::Part::Instruction(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(text.contains("the failing control passed"), "{text}");
    // The control trace runs a second enqueue of "b", which the body does not: only the control trace has it.
    assert!(text.contains("\"b\""), "{text}");
}

/// What the fill keeps (S3, and the fill's edges): a claim that is not kept takes its own sources, assumptions and edges with
/// it, and a source or an assumption that no kept edge names is dropped. A base source is not among the new records.
#[test]
fn the_fill_drops_what_no_kept_claim_names() {
    use super::fill::kept;
    use crate::build::state::State;
    use hypertrial_contracts::{
        Assumption, AssumptionRef, AssumptionStatement, Basis, Cites, Claim, ClaimRef, ClaimStatus,
        Derives, LineRange, ObligationRef, RelPath, RestsOn, Source, SourceRef, SourceRole, Symbol,
        Text,
    };
    use std::collections::BTreeSet;
    let revision = Revision::new(&Digest::of_bytes(b"fill").to_string()).expect("a revision");
    let common = |id: &str| Common {
        id: RecordId::new(id).expect("id"),
        revision: revision.clone(),
        provenance: Provenance::Engine,
    };
    let subject = Symbol::new("waiting_queue.queue.WaitingQueue.__init__").expect("symbol");
    let statement = Statement {
        subject: subject.clone(),
        condition: Text::new("a queue is built").expect("text"),
        guarantee: Text::new("the capacity is stored").expect("text"),
    };
    let source = |id: &str| {
        Record::Source(Source {
            common: common(id),
            path: RelPath::new("waiting_queue/queue.py").expect("path"),
            lines: LineRange::new(1, 1).expect("lines"),
            role: SourceRole::Code,
            content_digest: Digest::of_bytes(id.as_bytes()),
        })
    };
    let assumption = |id: &str| {
        Record::Assumption(Assumption::new(
            common(id),
            AssumptionStatement {
                subject: subject.clone(),
                condition: Text::new("callers wait").expect("text"),
            },
            Text::new("they do not").expect("text"),
        ))
    };
    let claim = |id: &str| {
        Record::Claim(
            Claim::new(
                common(id),
                subject.clone(),
                Basis::Stated,
                ClaimStatus::Observed,
                statement.clone(),
            )
            .expect("claim"),
        )
    };
    let cites = |id: &str, from: &str, to: &str| {
        Record::Cites(Cites {
            common: common(id),
            from: ClaimRef::new(RecordId::new(from).expect("id")),
            to: SourceRef::new(RecordId::new(to).expect("id")),
        })
    };
    let rests = |id: &str, from: &str, to: &str| {
        Record::RestsOn(RestsOn {
            common: common(id),
            from: ClaimRef::new(RecordId::new(from).expect("id")),
            to: AssumptionRef::new(RecordId::new(to).expect("id")),
        })
    };
    let derives = |id: &str, from: &str, to: &str| {
        Record::Derives(Derives {
            common: common(id),
            from: ClaimRef::new(RecordId::new(from).expect("id")),
            to: ObligationRef::new(RecordId::new(to).expect("id")),
        })
    };
    let base_source = "src-base";
    let mut state = State::default();
    for record in [
        source(base_source),
        claim("clm-kept"),
        derives("drv-kept", "clm-kept", "obl-kept"),
        cites("cts-kept", "clm-kept", "src-kept"),
        cites("cts-base", "clm-kept", base_source),
        rests("rst-kept", "clm-kept", "asm-kept"),
        source("src-kept"),
        assumption("asm-kept"),
        claim("clm-dropped"),
        cites("cts-dropped", "clm-dropped", "src-dropped"),
        rests("rst-dropped", "clm-dropped", "asm-kept"),
        rests("rst-dropped-own", "clm-dropped", "asm-dropped"),
        source("src-dropped"),
        assumption("asm-dropped"),
    ] {
        state.records.insert(record.id().clone(), record);
    }
    let base: BTreeSet<RecordId> = [RecordId::new(base_source).expect("id")].into();

    let filled = kept(&state, &base);

    let ids: BTreeSet<String> = filled
        .records
        .iter()
        .map(|record| record.id().to_string())
        .collect();
    let expected: BTreeSet<String> = [
        "clm-kept", "drv-kept", "cts-kept", "cts-base", "rst-kept", "src-kept", "asm-kept",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(ids, expected);
    assert_eq!(filled.filled.len(), 1);
}
