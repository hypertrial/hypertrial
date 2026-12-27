//! Offline tests of the build loop, stages S0 to S6. The model and the checks are scripted fakes. The target is a small
//! fixture built as a temporary Git repository: one package module with a bounded queue, a README, and one test file.

mod common;

use hypertrial_contracts::{
    Artifact, Basis, CheckResult, ClaimStatus, Common, Correspondence, Cost, Coverage,
    CoverageDegree, Digest, Method, Provenance, Purpose, Record, RecordId, Revision, RunOutcome,
    Symbol, Text,
};
use hypertrial_orchestration::Error as StoreError;
use hypertrial_orchestration::build::{
    BuildError, BuildInput, BuildReport, InconclusiveReason, Search, SearchStatus, StageStatus,
    Suspected, build,
};
use hypertrial_orchestration::fake::{CounterNonce, FakeModel};
use hypertrial_orchestration::ports::IdKind;
use hypertrial_orchestration::ports::ModelRequest;
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, ModelCallError, ModelCalls,
    ModelIdentity, ModelProvider, ModelReply, NonceSource, Part, RunEnvironment, Stub, StubKind,
    StubOutcome,
};
use hypertrial_orchestration::report::{EngineReport, Environment, stored_report};
use hypertrial_orchestration::store::{JournalEntry, Store};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The commit date of every fixture, so that two fixtures of the same files have the same revision.
const COMMIT_DATE: &str = "2026-12-19T00:00:00Z";
/// The target name the store uses.
const TARGET: &str = "waiting-queue";
/// The package the fixture holds.
const PACKAGE: &str = "waiting_queue";
const INIT: &str = "WaitingQueue.__init__";
const ENQUEUE: &str = "WaitingQueue.enqueue";

/// A fixture target committed in a temporary Git repository, with a store beside it.
struct Fixture {
    _dir: TempDir,
    repo: PathBuf,
    scratch: PathBuf,
    state: PathBuf,
    store: Store,
    revision: String,
}

impl Fixture {
    /// The fixture, plus any extra files, committed at [`COMMIT_DATE`].
    fn new(extra: &[(&str, &str)]) -> Self {
        let raw: Vec<(&str, &[u8])> = extra
            .iter()
            .map(|(path, text)| (*path, text.as_bytes()))
            .collect();
        Self::with_raw(&raw)
    }

    /// The fixture, plus extra files given as bytes, so that a file need not be UTF-8.
    fn with_raw(extra: &[(&str, &[u8])]) -> Self {
        let dir = TempDir::new().expect("temp dir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let files: [(&str, &[u8]); 3] = [
            (
                "README.md",
                include_bytes!("fixtures/build/target/README.md"),
            ),
            (
                "waiting_queue/__init__.py",
                include_bytes!("fixtures/build/target/waiting_queue/__init__.py"),
            ),
            (
                "tests/test_queue.py",
                include_bytes!("fixtures/build/target/tests/test_queue.py"),
            ),
        ];
        for (path, bytes) in files.iter().chain(extra.iter()) {
            let target = repo.join(path);
            fs::create_dir_all(target.parent().expect("parent")).expect("parent dir");
            fs::write(&target, bytes).expect("write fixture file");
        }
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "fixture",
            ],
        );
        let revision = git(&repo, &["rev-parse", "HEAD"]);
        let state = dir.path().join("state");
        let store = Store::create(&state, TARGET).expect("store");
        let scratch = dir.path().join("scratch");
        fs::create_dir_all(&scratch).expect("scratch");
        Self {
            _dir: dir,
            repo,
            scratch,
            state,
            store,
            revision,
        }
    }

    fn revision(&self) -> Revision {
        Revision::new(&self.revision).expect("revision")
    }

    /// The build input over this fixture, with the given fakes.
    fn input<'a>(
        &'a self,
        models: &'a dyn ModelCalls,
        checks: &'a dyn CheckRunner,
        nonces: &'a CounterNonce,
    ) -> BuildInput<'a> {
        BuildInput {
            repo: &self.repo,
            revision: &self.revision,
            package: PACKAGE,
            scratch: &self.scratch,
            store: &self.store,
            state: &self.state,
            target: TARGET,
            resume: None,
            max_cost: Cost::from_micro_dollars(5_000_000),
            models,
            checks,
            nonces,
            search: Search::Off,
        }
    }

    /// The canonical bytes of the manifest of the fixture's network.
    fn manifest_bytes(&self) -> Vec<u8> {
        let (_, manifest) = self
            .store
            .load_network(&self.revision())
            .expect("the network loads");
        manifest.canonical_bytes().expect("canonical bytes")
    }
}

/// Runs git in `repo` with a fixed author and date, and returns its trimmed output.
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", COMMIT_DATE)
        .env("GIT_COMMITTER_DATE", COMMIT_DATE)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8 output")
        .trim()
        .to_owned()
}

/// What a scripted check run reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// The body passes, the control fails, and the witness is reached.
    Pass,
    /// The body fails, the control fails, and the witness is reached.
    FailBody,
    /// The control passes, so it did not fail.
    ControlPasses,
    /// The witness does not reach the case.
    WitnessMissed,
    /// The check did not run.
    Error,
    /// The run reports a result for another identifier than the one it was given.
    WrongId,
    /// The body fails before any step that entered a subject. The adapters crate refuses it as an incomplete run (O76),
    /// and the port reports that refusal as an ordinary run error.
    BodyBeforeSubject,
}

/// A check runner that plans each run by the number of steps in its body. The fixture's enqueue check has three steps,
/// and its capacity check has two.
#[derive(Debug, Default)]
struct Runner {
    by_steps: BTreeMap<usize, Plan>,
}

impl Runner {
    fn with(plans: &[(usize, Plan)]) -> Self {
        Self {
            by_steps: plans.iter().copied().collect(),
        }
    }
}

/// The enqueue checks have three body steps. The capacity check has two.
const ENQUEUE_STEPS: usize = 3;
const CAPACITY_STEPS: usize = 2;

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
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let plan = self
            .by_steps
            .get(&check.body.steps().len())
            .copied()
            .unwrap_or(Plan::Pass);
        let (outcome, control, witness) = match plan {
            Plan::Error => {
                return Err(CheckRunError {
                    reason: "the harness did not start".to_owned(),
                    unavailable: false,
                });
            }
            Plan::BodyBeforeSubject => {
                return Err(CheckRunError {
                    reason: body_before_subject_reason(),
                    unavailable: false,
                });
            }
            Plan::Pass | Plan::WrongId => (RunOutcome::Passed, RunOutcome::Failed, true),
            Plan::FailBody => (RunOutcome::Failed, RunOutcome::Failed, true),
            Plan::ControlPasses => (RunOutcome::Passed, RunOutcome::Passed, true),
            Plan::WitnessMissed => (RunOutcome::Passed, RunOutcome::Failed, false),
        };
        let log = format!("log of {}\n", check.common.id).into_bytes();
        // The run reaches the subjects it was asked about, as a real run of the check does.
        let mut reached = inputs.subjects.clone();
        reached.sort();
        reached.dedup();
        let result = CheckResult {
            common: Common {
                id: if plan == Plan::WrongId {
                    RecordId::new("res-9999").expect("id")
                } else {
                    inputs.result_id.clone()
                },
                revision: inputs.revision.clone(),
                provenance: Provenance::Engine,
            },
            outcome,
            control_outcome: control,
            witness_reached: witness,
            artifact: Artifact::Source,
            method: Method::Trace,
            coverage: Coverage::new(CoverageDegree::Sampled, reached, Vec::new())
                .expect("coverage"),
            correspondence: Correspondence::Tested,
            log_digest: Digest::of_bytes(&log),
        };
        Ok(CheckOutcome { result, log })
    }
}

/// A successful model reply.
fn ok(call: &str, micro: u64, value: Value) -> Result<ModelReply, ModelCallError> {
    Ok(ModelReply {
        value,
        call: RecordId::new(call).expect("call id"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        cost: Cost::from_micro_dollars(micro),
    })
}

fn step(operation: &str, args: Value, expect: Value, observations: Value) -> Value {
    json!({
        "call": {"operation": operation, "args": args},
        "expect": expect,
        "observations": observations,
    })
}

fn returns(value: Value) -> Value {
    json!({"returns": value})
}

fn raises(name: &str) -> Value {
    json!({"raises": name})
}

fn size(value: i64) -> Value {
    json!([{"name": "WaitingQueue.size", "value": value}])
}

fn trace(steps: Vec<Value>) -> Value {
    json!({"steps": steps})
}

/// The stated claim: enqueue, on the README's one sentence.
fn stated_reply() -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item and leaves the size unchanged",
        "citations": [{
            "path": "README.md",
            "start": 3,
            "end": 3,
            "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
        }],
        "assumptions": [{
            "condition": "items are added one at a time",
            "invalidated_when": "enqueue is called from several threads at once",
        }],
    }]})
}

/// The inferred claim: the class keeps its size within capacity, on the guard in the code.
fn inferred_reply() -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue",
        "condition": "an item is enqueued",
        "guarantee": "the size is at most the capacity",
        "citations": [{
            "path": "waiting_queue/__init__.py",
            "start": 18,
            "end": 19,
            "quote": "if len(self._items) >= self.capacity:",
        }],
        "assumptions": [],
    }]})
}

fn edges_reply(pairs: &[(u64, u64)]) -> Value {
    let edges: Vec<Value> = pairs
        .iter()
        .map(|(from, to)| json!({"from": from, "to": to}))
        .collect();
    json!({"edges": edges})
}

/// The obligations of the two claims: two for claim 1, one for claim 2.
fn obligations_reply() -> Value {
    json!({"obligations": [
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "enqueue raises QueueFull"},
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "the size is unchanged"},
        {"claim": 2, "subject": "waiting_queue.WaitingQueue", "condition": "an item is enqueued", "guarantee": "the size is at most the capacity"},
    ]})
}

/// A fidelity judgement over obligations numbered from 1, with one verdict each.
fn fidelity_reply(verdicts: &[&str], covered: bool) -> Value {
    let judgements: Vec<Value> = verdicts
        .iter()
        .enumerate()
        .map(|(index, verdict)| json!({"obligation": index + 1, "verdict": verdict}))
        .collect();
    json!({
        "judgements": judgements,
        "claim_covered": covered,
        "missing": if covered { "" } else { "the error case" },
    })
}

/// A check for an obligation numbered from 1. Each trace is written as the text of its JSON (O94).
fn check_item(obligation: u64, body: Value, control: Value, witness: Value) -> Value {
    check_text(
        obligation,
        &body.to_string(),
        &control.to_string(),
        &witness.to_string(),
    )
}

/// A check whose three traces are given as their text, so a test can write a trace that is not JSON.
fn check_text(obligation: u64, body: &str, control: &str, witness: &str) -> Value {
    json!({"obligation": obligation, "body": body, "failing_control": control, "witness": witness})
}

fn enqueue_body() -> Value {
    trace(vec![
        step(INIT, json!([1]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), returns(Value::Null), size(1)),
        step(
            ENQUEUE,
            json!(["b"]),
            raises("waiting_queue.QueueFull"),
            size(1),
        ),
    ])
}

fn enqueue_control() -> Value {
    trace(vec![
        step(INIT, json!([1]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["b"]), returns(Value::Null), json!([])),
    ])
}

fn enqueue_witness() -> Value {
    trace(vec![
        step(INIT, json!([1]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), returns(Value::Null), size(1)),
    ])
}

fn capacity_body() -> Value {
    trace(vec![
        step(INIT, json!([2]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), returns(Value::Null), size(1)),
    ])
}

fn capacity_control() -> Value {
    trace(vec![
        step(INIT, json!([2]), returns(Value::Null), json!([])),
        step(
            ENQUEUE,
            json!(["a"]),
            raises("waiting_queue.QueueFull"),
            json!([]),
        ),
    ])
}

fn capacity_witness() -> Value {
    trace(vec![
        step(INIT, json!([2]), returns(Value::Null), json!([])),
        step(
            ENQUEUE,
            json!(["a"]),
            returns(Value::Null),
            json!([{"name": "WaitingQueue.is_empty", "value": false}]),
        ),
    ])
}

/// The check of the enqueue guard: the second `checks` call of the happy fixture.
fn enqueue_reply() -> Value {
    json!({"inexpressible": [], "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())]})
}

/// The happy fixture's checks replies, one per call, in the order the calls are asked. The class's capacity obligation is not
/// asked (O75, shape 4), so the enqueue call is the only one.
fn happy_checks() -> Vec<Value> {
    vec![enqueue_reply()]
}

/// Scripts one `checks` reply for each call, in order, at 5,000 micro-dollars each.
fn script_checks(model: &FakeModel, replies: &[Value]) {
    for reply in replies {
        model.script("checks", ok("call-checks", 5_000, reply.clone()));
    }
}

/// The model's replies for the whole happy path, except the stated stage. Each stage's reply has a call identifier and a
/// cost in micro-dollars: the total is 42,000 micro-dollars over eight calls.
fn happy_rest(model: &FakeModel) {
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    script_checks(model, &happy_checks());
}

/// The complete scripted happy path.
fn happy_model() -> FakeModel {
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    happy_rest(&model);
    model
}

/// A model that names another call on every reply, as a faulty adapter would.
struct Misnamed<'m> {
    inner: &'m FakeModel,
}

impl ModelCalls for Misnamed<'_> {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        self.inner.worst_case(request)
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        self.inner.call(request).map(|mut reply| {
            reply.call = RecordId::new("call-run-0001-99").expect("call id");
            reply
        })
    }
}

/// Runs the build with fresh nonces, as a new run.
fn run(fixture: &Fixture, model: &FakeModel, runner: &Runner) -> Result<BuildReport, BuildError> {
    run_with(fixture, model, runner, None)
}

/// Runs the build with fresh nonces. `resume` names an earlier run of this build, which is resumed when it is given.
fn run_with(
    fixture: &Fixture,
    model: &FakeModel,
    runner: &Runner,
    resume: Option<&RecordId>,
) -> Result<BuildReport, BuildError> {
    run_on(fixture, model, runner, &CounterNonce::default(), resume)
}

/// Runs the build over the given ports. The nonces are the caller's, so a resumed build can continue the sequence of the
/// build it resumes.
fn run_on(
    fixture: &Fixture,
    models: &dyn ModelCalls,
    checks: &dyn CheckRunner,
    nonces: &dyn NonceSource,
    resume: Option<&RecordId>,
) -> Result<BuildReport, BuildError> {
    build(&BuildInput {
        repo: &fixture.repo,
        revision: &fixture.revision,
        package: PACKAGE,
        scratch: &fixture.scratch,
        store: &fixture.store,
        state: &fixture.state,
        target: TARGET,
        resume,
        max_cost: Cost::from_micro_dollars(5_000_000),
        models,
        checks,
        nonces,
        search: Search::Off,
    })
}

/// Counts the check runs it passes on, and panics on the run numbered `kill_at`, as a build killed during its checks would.
struct Killer<'r> {
    inner: &'r Runner,
    runs: Cell<usize>,
    kill_at: Option<usize>,
}

impl CheckRunner for Killer<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let number = self.runs.get() + 1;
        self.runs.set(number);
        if self.kill_at == Some(number) {
            panic!("the build was killed during check run {number}");
        }
        self.inner.run_check(snapshot, check, inputs)
    }
}

/// Forwards every run to `inner`, and keeps the purpose each run was given, in the order the runs were asked (O92).
struct PurposeRecording<'r> {
    inner: &'r dyn CheckRunner,
    purposes: RefCell<Vec<Purpose>>,
}

impl CheckRunner for PurposeRecording<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.purposes.borrow_mut().push(inputs.purpose);
        self.inner.run_check(snapshot, check, inputs)
    }
}

/// Forwards every run to `inner`, with no symbol reached, so that no run enters a subject. At `base` such a run is refused
/// (O92).
struct ReachingNothing<'r> {
    inner: &'r dyn CheckRunner,
}

impl CheckRunner for ReachingNothing<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let mut outcome = self.inner.run_check(snapshot, check, inputs)?;
        outcome.result.coverage =
            Coverage::new(CoverageDegree::Sampled, Vec::new(), Vec::new()).expect("coverage");
        Ok(outcome)
    }
}

/// The one run the fixture's build made.
fn only_run(fixture: &Fixture) -> RecordId {
    let runs = fixture.state.join("targets").join(TARGET).join("runs");
    let entry = fs::read_dir(&runs)
        .expect("runs")
        .next()
        .expect("one run")
        .expect("entry");
    RecordId::new(entry.file_name().to_str().expect("a run name")).expect("run id")
}

/// Every file under `root`, with its bytes, by path relative to `root`.
fn tree_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path.strip_prefix(root).expect("below root").to_owned();
                out.insert(relative, fs::read(&path).expect("file"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Counts the records of each type in a network.
fn kinds(records: &[Record]) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for record in records {
        *counts.entry(record.wire_type()).or_insert(0) += 1;
    }
    counts
}

/// The refusals of one stage.
/// The text the port reports for a body the adapters refuse before any subject step. It mirrors
/// `BODY_BEFORE_SUBJECT` in `engine/crates/adapters/src/run.rs`, inside the adapters' `Display` of `Incomplete` with role
/// `body`. This crate does not depend on the adapters crate (its README, decision 9), so the text is copied here; keep the
/// two equal.
fn body_before_subject_reason() -> String {
    "the body run did not finish with a verdict: its mismatch is before the first step that entered a subject of the check, or no step entered one".to_owned()
}

fn rejected_in(report: &BuildReport, stage: &str) -> Vec<String> {
    report
        .rejected
        .iter()
        .filter(|item| item.stage == stage)
        .map(|item| format!("{}: {}", item.item, item.reason))
        .collect()
}

/// The refusals of a stage: its rejected items without the obligations listed as not checkable (O75) and those listed as
/// inexpressible (O94), which are not refusals.
fn refusals_in(report: &BuildReport, stage: &str) -> Vec<String> {
    rejected_in(report, stage)
        .into_iter()
        .filter(|item| !item.contains("not checkable: ") && !item.contains("cannot be expressed: "))
        .collect()
}

#[test]
fn happy_path_writes_a_valid_network_with_the_expected_counts() {
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &happy_model(), &Runner::default()).expect("build");

    let digest = report.network.expect("a network");
    assert_eq!(report.stopped, None);
    // The inferred claim is about the class `WaitingQueue`, whose obligation is not asked (O75, shape 4), so it has no accepted
    // check and is held back from corroboration.
    assert_eq!(report.claims.observed, 1);
    assert_eq!(report.claims.corroborated, 1);
    assert_eq!(report.claims.stated, 1);
    assert_eq!(report.claims.inferred, 1);
    assert_eq!(report.claims.refused, 0);
    assert_eq!(report.limits.len(), 3, "{:?}", report.limits);
    assert!(report.limits[2].contains("path and extension"));
    assert_eq!(report.obligations.written, 2);
    assert_eq!(
        report.obligations.dropped, 1,
        "the `stronger` obligation is not written"
    );
    assert!(report.obligations.uncovered.is_empty());
    assert_eq!(report.checks.accepted, 1);
    assert_eq!(report.checks.refused_control, 0);
    assert_eq!(report.checks.errored, 0);
    assert_eq!(report.rejected.len(), 1, "{:?}", report.rejected);
    let not_checkable = rejected_in(&report, "checks");
    assert!(
        not_checkable[0].contains("not checkable: the search cannot stub a class"),
        "{not_checkable:?}"
    );
    assert!(report.sources_disagree_inputs.is_empty());
    assert_eq!(report.model_cost.to_string(), "0.037000");
    assert_eq!(report.calls.attempted, 7);
    assert_eq!(report.calls.billed, 7);
    assert_eq!(report.calls.failed, 0);

    let (network, manifest) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("the store loads the network");
    assert_eq!(manifest.records.len(), 17);
    assert_eq!(network.record_count(), 17);
    let records: Vec<Record> = network.records().cloned().collect();
    let counts = kinds(&records);
    assert_eq!(counts.get("claim"), Some(&2));
    assert_eq!(counts.get("assumption"), Some(&1));
    assert_eq!(counts.get("source"), Some(&2));
    assert_eq!(counts.get("obligation"), Some(&2));
    assert_eq!(counts.get("check"), Some(&1));
    assert_eq!(counts.get("result"), Some(&1));
    assert_eq!(counts.get("depends_on"), Some(&1));
    assert_eq!(counts.get("derives"), Some(&2));
    assert_eq!(counts.get("discharges"), Some(&1));
    assert_eq!(counts.get("evidences"), Some(&1));
    for record in &records {
        if let Record::Claim(claim) = record {
            // The enqueue claim is corroborated by its passing check. The class claim has no asked obligation, so it stays observed.
            let expected = if claim.subject().as_str() == ENQUEUE_SUBJECT {
                "corroborated"
            } else {
                "observed"
            };
            assert_eq!(
                claim.status().as_str(),
                expected,
                "{} is {expected}",
                claim.common.id
            );
        }
    }
    assert_eq!(manifest.snapshot_digest, report_snapshot(&fixture));
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        Some(digest)
    );
}

/// The snapshot digest the build records, read from its manifest.
fn report_snapshot(fixture: &Fixture) -> Digest {
    let (_, manifest) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    manifest.snapshot_digest
}

#[test]
fn a_quote_that_is_not_in_the_cited_lines_is_refused_and_the_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let bad = json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item and leaves the size unchanged",
        "citations": [{"path": "README.md", "start": 3, "end": 3, "quote": "Waiting queues never shrink."}],
        "assumptions": [],
    }]});
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-bad", 1_000, bad));
    model.script("claims-stated", ok("call-fixed", 1_000, stated_reply()));
    let report = run(&fixture, &model, &Runner::default()).expect("build");

    let refused = rejected_in(&report, "claims-stated");
    // The repair fixes the refusal, so it is not recorded.
    assert_eq!(refused.len(), 0, "{refused:?}");
    assert_eq!(
        report.claims.stated, 1,
        "the repair reply supplies the claim"
    );
    let stated_requests: Vec<_> = model
        .requests()
        .into_iter()
        .filter(|request| request.stage.as_str() == "claims-stated")
        .collect();
    assert_eq!(stated_requests.len(), 2, "one repair retry");
    let repair = &stated_requests[1].parts;
    assert!(
        repair.iter().any(|part| matches!(
            part,
            hypertrial_orchestration::ports::Part::Instruction(text)
                if text.contains("the quote does not occur")
        )),
        "the repair names the refusal"
    );
}

#[test]
fn citation_lines_outside_the_file_are_refused() {
    let fixture = Fixture::new(&[]);
    let reply = json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item",
        "citations": [{"path": "README.md", "start": 40, "end": 41, "quote": "waiting queue"}],
        "assumptions": [],
    }]});
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-a", 1_000, reply.clone()));
    model.script("claims-stated", ok("call-b", 1_000, reply));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = rejected_in(&report, "claims-stated");
    // The repair refuses the same claim again, so its refusal is the one record.
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("40"), "{refused:?}");
    assert_eq!(report.claims.stated, 0);
}

#[test]
fn an_unresolved_subject_and_an_ambiguous_subject_are_refused() {
    let fixture = Fixture::new(&[(
        "waiting_queue/branches.py",
        "import os\n\nif os.environ:\n    def pick():\n        return 1\nelse:\n    def pick():\n        return 2\n",
    )]);
    let claim = |subject: &str| {
        json!({"claims": [{
            "subject": subject,
            "condition": "the queue is full",
            "guarantee": "enqueue rejects the new item",
            "citations": [{"path": "README.md", "start": 3, "end": 3, "quote": "enqueue"}],
            "assumptions": [],
        }]})
    };
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-a", 1_000, claim("waiting_queue.Missing")),
    );
    model.script(
        "claims-stated",
        ok("call-b", 1_000, claim("waiting_queue.branches.pick")),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = rejected_in(&report, "claims-stated");
    // The repair names another subject, which is refused as ambiguous. The first reply's claim is recorded with its reason,
    // and the repair's refusal is recorded too.
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(refused[0].contains("does not resolve"), "{refused:?}");
    assert!(refused[1].contains("ambiguous"), "{refused:?}");
    assert_eq!(report.claims.stated, 0);
}

#[test]
fn a_stated_claim_that_cites_code_is_refused() {
    let fixture = Fixture::new(&[]);
    let reply = json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue raises QueueFull",
        "citations": [{"path": "waiting_queue/__init__.py", "start": 18, "end": 19, "quote": "if len(self._items) >= self.capacity:"}],
        "assumptions": [],
    }]});
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-a", 1_000, reply.clone()));
    model.script("claims-stated", ok("call-b", 1_000, reply));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = rejected_in(&report, "claims-stated");
    assert!(
        refused[0].contains("may cite only documents and tests"),
        "{refused:?}"
    );
    assert_eq!(report.claims.stated, 0);
}

#[test]
fn model_supplied_basis_id_sentence_and_status_are_refused() {
    let fixture = Fixture::new(&[]);
    let mut item = stated_reply()["claims"][0].clone();
    item["basis"] = json!("inferred");
    item["id"] = json!("clm-9999");
    item["sentence"] = json!("made up.");
    item["status"] = json!("corroborated");
    let reply = json!({"claims": [item]});
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-a", 1_000, reply.clone()));
    model.script("claims-stated", ok("call-b", 1_000, reply));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = rejected_in(&report, "claims-stated");
    // The repair refuses the same claim again, so its refusal is the one record.
    assert_eq!(refused.len(), 1, "{refused:?}");
    for field in ["basis", "id", "sentence", "status"] {
        assert!(
            refused
                .iter()
                .all(|reason| reason.contains(&format!("`{field}`"))),
            "field {field} is refused: {refused:?}"
        );
    }
    assert_eq!(
        report.claims.stated, 0,
        "no claim is written from such a reply"
    );
    assert_eq!(report.claims.inferred, 0);
}

#[test]
fn an_edge_that_closes_a_cycle_is_dropped_in_identifier_order() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script(
        "edges",
        ok("call-edges-cycle", 2_000, edges_reply(&[(1, 2), (2, 1)])),
    );
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-f1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok("call-f2", 3_000, fidelity_reply(&["part_of_claim"], true)),
    );
    script_checks(&model, &happy_checks());
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = rejected_in(&report, "edges");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("would close a dependency cycle"),
        "{refused:?}"
    );
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    let depends: Vec<&Record> = network
        .records()
        .filter(|record| matches!(record, Record::DependsOn(_)))
        .collect();
    assert_eq!(
        depends.len(),
        1,
        "the first edge is kept, the closing one is not"
    );
}

#[test]
fn obligations_judged_stronger_or_unrelated_are_not_written() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["unrelated"], true),
        ),
    );
    model.script(
        "obligations",
        ok("call-rederive", 1_000, json!({"obligations": []})),
    );
    // Only the surviving obligation is numbered in the checks prompt, so its one check is the only item.
    let survivor = json!({"inexpressible": [], "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())]});
    model.script("checks", ok("call-checks", 5_000, survivor));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.obligations.written, 1);
    assert_eq!(report.obligations.dropped, 2);
    assert_eq!(
        report.checks.accepted, 1,
        "only the surviving obligation has a check"
    );
}

#[test]
fn a_body_identical_to_its_control_is_refused() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    let same = json!({"inexpressible": [], "checks": [check_item(1, enqueue_body(), enqueue_body(), enqueue_witness())]});
    script_checks(&model, &[same]);
    model.script("checks", ok("call-repair", 5_000, enqueue_reply()));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = refusals_in(&report, "checks");
    // The repair fixes the refusal, so it is not recorded.
    assert_eq!(refused.len(), 0, "{refused:?}");
    assert_eq!(report.checks.accepted, 1, "the repaired enqueue check");
}

#[test]
fn a_trace_that_is_not_json_refuses_its_check_and_the_repair_is_accepted() {
    // The enqueue group's reply has the integer 007 in its body, which is not JSON. That check is refused and the group is
    // repaired, and the repair supplies the corrected enqueue check.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    let bad_body = enqueue_body().to_string().replacen("[1]", "[007]", 1);
    let bad = check_text(
        1,
        &bad_body,
        &enqueue_control().to_string(),
        &enqueue_witness().to_string(),
    );
    script_checks(&model, &[json!({"inexpressible": [], "checks": [bad]})]);
    model.script("checks", ok("call-repair", 5_000, enqueue_reply()));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = refusals_in(&report, "checks");
    // The repair fixes the refusal, so it is not recorded.
    assert_eq!(refused.len(), 0, "{refused:?}");
    assert_eq!(report.checks.accepted, 1, "the repaired check");
    assert_eq!(report.stopped, None);
    let checks_requests = model
        .requests()
        .iter()
        .filter(|request| request.stage.as_str() == "checks")
        .count();
    assert_eq!(
        checks_requests, 2,
        "one call for the enqueue group, and its repair is a second call"
    );
}

/// The happy path's replies up to the checks stage, which the test scripts itself. `happy_rest` also scripts the happy checks
/// reply, which would answer the first `checks` call before the test's own reply.
fn model_before_checks() -> FakeModel {
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    model
}

#[test]
fn a_bare_package_exception_in_any_trace_of_a_check_is_repaired_at_the_checks_stage() {
    // A trace that names the package's exception class by its bare name is refused at the checks stage (O77), and the group's
    // repair supplies the dotted name. Each trace is tried in turn.
    let bare_body = trace(vec![
        step(INIT, json!([1]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), returns(Value::Null), size(1)),
        step(ENQUEUE, json!(["b"]), raises("QueueFull"), size(1)),
    ]);
    let bare_control = trace(vec![
        step(INIT, json!([1]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["b"]), raises("QueueFull"), json!([])),
    ]);
    let bare_witness = trace(vec![
        step(INIT, json!([1]), returns(Value::Null), json!([])),
        step(ENQUEUE, json!(["a"]), raises("QueueFull"), json!([])),
    ]);
    // Each role's bare name is at this step, and the refusal names its trace as the reason does.
    for (role, trace_name, step_number, bad) in [
        (
            "body",
            "the body",
            3,
            check_item(1, bare_body, enqueue_control(), enqueue_witness()),
        ),
        (
            "failing_control",
            "the failing control",
            3,
            check_item(1, enqueue_body(), bare_control, enqueue_witness()),
        ),
        (
            "witness",
            "the witness",
            2,
            check_item(1, enqueue_body(), enqueue_control(), bare_witness),
        ),
    ] {
        let fixture = Fixture::new(&[]);
        let model = model_before_checks();
        script_checks(&model, &[json!({"inexpressible": [], "checks": [bad]})]);
        model.script("checks", ok("call-repair", 5_000, enqueue_reply()));
        let report = run(&fixture, &model, &Runner::default()).expect("build");
        let refused = refusals_in(&report, "checks");
        // The repair fixes the refusal, so it is not recorded.
        assert_eq!(refused.len(), 0, "{role}: {refused:?}");
        assert_eq!(report.checks.accepted, 1, "{role}: the repaired check");
        let checks_requests: Vec<_> = model
            .requests()
            .into_iter()
            .filter(|request| request.stage.as_str() == "checks")
            .collect();
        assert_eq!(checks_requests.len(), 2, "{role}: one call and its repair");
        let expected = format!(
            "{trace_name} raises package exception classes by bare name, and a bare name stands for a builtin to the harness: \
             step {step_number} `QueueFull` (write `waiting_queue.QueueFull`)"
        );
        assert!(
            checks_requests[1].parts.iter().any(|part| matches!(
                part,
                hypertrial_orchestration::ports::Part::Instruction(text) if text.contains(&expected)
            )),
            "{role}: the repair names the refusal and its dotted form, expected {expected:?}"
        );
    }
}

#[test]
fn a_trace_that_names_a_symbol_outside_the_package_is_refused() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    let outside = trace(vec![step(
        "Other.run",
        json!([]),
        returns(Value::Null),
        json!([]),
    )]);
    let bad = check_item(1, enqueue_body(), enqueue_control(), outside);
    script_checks(&model, &[json!({"inexpressible": [], "checks": [bad]})]);
    model.script("checks", ok("call-repair", 5_000, enqueue_reply()));
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    // The repair fixes the refusal, so it is not recorded.
    let refused = refusals_in(&report, "checks");
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(report.checks.accepted, 1, "the repaired enqueue check");
}

/// The fixture's happy model with the checks replies replaced, one per call.
fn model_with_checks(checks: &[Value]) -> FakeModel {
    model_with_fidelity(&["part_of_claim", "stronger"], checks)
}

/// A model whose first fidelity judgement has the given verdicts, so the enqueue group has as many obligations as they keep.
fn model_with_fidelity(verdicts: &[&str], checks: &[Value]) -> FakeModel {
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok("call-fidelity-1", 3_000, fidelity_reply(verdicts, true)),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    script_checks(&model, checks);
    model
}

#[test]
fn a_check_whose_control_passes_is_not_written() {
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::ControlPasses)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(report.checks.refused_control, 1);
    assert_eq!(report.checks.accepted, 0);
    assert_eq!(
        report.claims.observed, 2,
        "the enqueue claim without a written result stays observed, and so does the class claim, which is not asked"
    );
}

#[test]
fn a_check_whose_witness_does_not_reach_the_case_is_not_written() {
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::WitnessMissed)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(report.checks.refused_witness, 1);
    assert_eq!(report.checks.accepted, 0);
}

#[test]
fn a_check_that_errors_leaves_nothing_written_and_is_listed() {
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::Error)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(report.checks.errored, 1);
    assert_eq!(report.checks.accepted, 0);
    assert_eq!(rejected_in(&report, "checks-run").len(), 1);
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    let checks = network
        .records()
        .filter(|record| matches!(record, Record::Check(_) | Record::Result(_)))
        .count();
    assert_eq!(
        checks, 0,
        "a check that did not run writes no check and no result"
    );
}

#[test]
fn a_body_that_fails_before_any_subject_step_is_counted_as_errored_and_is_not_disagreement_input() {
    // O76: the body run is refused as incomplete, so the build counts it under checks.errored. Before the rule, the same
    // body was accepted and listed for Sources Disagree, so this pins the move from accepted to errored.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::BodyBeforeSubject)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(report.checks.errored, 1);
    assert_eq!(
        report.checks.accepted, 0,
        "the enqueue check errored, and no other check is asked"
    );
    assert!(report.sources_disagree_inputs.is_empty());
    let listed = rejected_in(&report, "checks-run");
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(
        listed[0].ends_with(&body_before_subject_reason()),
        "{listed:?}"
    );
}

#[test]
fn an_inferred_claim_about_the_class_is_not_asked_so_its_failing_body_is_never_run() {
    // The only inferred claim of the fixture is about the class `WaitingQueue` (O75, shape 4). Its obligation is not asked, so
    // its check, whose body would fail, is never run, and no inferred failing body is refused. No build-level test reaches
    // `checks.refused_inferred_failing`, since the fixture has no other inferred claim with an asked obligation. Its counter
    // and reason are pinned at the unit level by `build::execute::tests::a_failing_body_on_an_inferred_claim_is_refused_with_its_counter_and_reason`.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(CAPACITY_STEPS, Plan::FailBody)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(report.checks.refused_inferred_failing, 0);
    assert_eq!(report.checks.accepted, 1, "the enqueue check is accepted");
    assert!(report.sources_disagree_inputs.is_empty());
    assert!(rejected_in(&report, "checks-run").is_empty());
}

#[test]
fn a_failing_body_on_a_stated_claim_is_kept_and_listed_for_sources_disagree() {
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::FailBody)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(
        report.checks.accepted, 1,
        "the failing stated check is kept"
    );
    assert_eq!(report.checks.refused_inferred_failing, 0);
    assert_eq!(report.sources_disagree_inputs.len(), 1);
    let input = &report.sources_disagree_inputs[0];
    assert_eq!(input.claim.as_str(), "clm-0001");
    assert_eq!(input.sources, vec!["README.md".to_owned()]);
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    let results = network
        .records()
        .filter(|record| matches!(record, Record::Result(result) if result.outcome == RunOutcome::Failed))
        .count();
    assert_eq!(results, 1, "the failing result is in the network");
}

#[test]
fn a_budget_stop_is_a_clean_report_and_the_build_resumes_without_repeating_a_call() {
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    first.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(10_000),
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "claims-inferred");
    assert_eq!(stopped.network, None);
    assert_eq!(fixture.store.head(&fixture.revision()).expect("head"), None);
    assert_eq!(stopped.model_cost.to_string(), "0.010000");

    let second = FakeModel::new();
    happy_rest(&second);
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed build");
    assert_eq!(resumed.stopped, None);
    assert!(
        second
            .requests()
            .iter()
            .all(|request| request.stage.as_str() != "claims-stated"),
        "the completed stage is not asked again"
    );
    assert_eq!(resumed.claims.stated, 1);
    assert_eq!(resumed.claims.inferred, 1);
    assert_eq!(
        resumed.model_cost.to_string(),
        "0.037000",
        "each call is charged once"
    );
    assert_eq!(
        resumed.calls.attempted, 8,
        "the interrupted call and the re-issued one are both begun"
    );
}

#[test]
fn a_resumed_build_has_the_same_counts_and_cost_as_an_uninterrupted_one() {
    let uninterrupted = Fixture::new(&[]);
    let clean = run(&uninterrupted, &happy_model(), &Runner::default()).expect("build");

    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    first.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    first.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    first.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    first.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    first.script(
        "fidelity",
        Err(ModelCallError::Failed {
            call: RecordId::new("call-stated").expect("call id"),
            charged: Cost::from_micro_dollars(0),
            reason: "the provider was overloaded",
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "fidelity");
    assert_eq!(
        stopped.network, None,
        "no network is written for a stopped build"
    );
    assert_eq!(stopped.calls.attempted, 6);

    let second = FakeModel::new();
    second.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    script_checks(&second, &happy_checks());
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");

    assert_eq!(resumed.stopped, None);
    assert_eq!(
        second.requests().len(),
        2,
        "the completed fidelity call is replayed; the other fidelity call and the checks call are asked"
    );
    assert_eq!(resumed.calls.replayed, 1);
    assert_eq!(
        resumed.model_cost, clean.model_cost,
        "each call is charged once"
    );
    assert_eq!(resumed.claims.corroborated, clean.claims.corroborated);
    assert_eq!(resumed.obligations.written, clean.obligations.written);
    assert_eq!(resumed.checks.accepted, clean.checks.accepted);
    let (network, manifest) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    let (clean_network, clean_manifest) = uninterrupted
        .store
        .load_network(&uninterrupted.revision())
        .expect("network");
    assert_eq!(
        kinds(&network.records().cloned().collect::<Vec<_>>()),
        kinds(&clean_network.records().cloned().collect::<Vec<_>>())
    );
    assert_eq!(manifest.records.len(), clean_manifest.records.len());
}

#[test]
fn the_same_scripts_give_a_byte_identical_manifest_and_report() {
    let first = Fixture::new(&[]);
    let second = Fixture::new(&[]);
    assert_eq!(first.revision, second.revision, "fixtures share a revision");
    let report_a = run(&first, &happy_model(), &Runner::default()).expect("build a");
    let report_b = run(&second, &happy_model(), &Runner::default()).expect("build b");
    assert_eq!(
        serde_json::to_string(&report_a).expect("json"),
        serde_json::to_string(&report_b).expect("json")
    );
    assert_eq!(first.manifest_bytes(), second.manifest_bytes());
}

#[test]
fn each_call_is_charged_once_including_refused_and_failed_attempts() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    // The first reply refuses its only item, so the stage repairs it, and the repair is accepted.
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [{
                "subject": "waiting_queue.WaitingQueue.enqueue",
                "condition": "the queue is full",
                "guarantee": "enqueue rejects the new item and leaves the size unchanged",
                "citations": [{"path": "README.md", "start": 3, "end": 3, "quote": "never"}],
                "assumptions": [],
            }]}),
        ),
    );
    model.script("claims-stated", ok("call-repair", 20_000, stated_reply()));
    // The inferred call fails after it is charged. The build stops there.
    model.script(
        "claims-inferred",
        Err(ModelCallError::Failed {
            call: RecordId::new("call-stated").expect("call id"),
            charged: Cost::from_micro_dollars(3_000),
            reason: "the provider was overloaded",
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a stop is a report");
    let stop = report
        .stopped
        .clone()
        .expect("the failed call stops the build");
    assert_eq!(stop.stage, "claims-inferred");
    assert!(
        stop.reason.ends_with("failed: the provider was overloaded"),
        "{}",
        stop.reason
    );
    assert_eq!(report.network, None);
    assert_eq!(report.claims.stated, 1, "the completed stage is kept");
    // The first reply's refusal is repaired, so it is not recorded.
    assert_eq!(report.claims.refused, 0);
    // The stated stage charged 10,000 and 20,000. The failed inferred call charged 3,000, once.
    assert_eq!(report.model_cost.to_string(), "0.033000");
    assert_eq!(report.calls.attempted, 3);
    assert_eq!(report.calls.billed, 3);
    assert_eq!(report.calls.failed, 1);
}

#[test]
fn a_package_name_with_a_dot_is_refused_before_anything_runs() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    let runner = Runner::default();
    let nonces = CounterNonce::default();
    let mut input = fixture.input(&model, &runner, &nonces);
    input.package = "waiting.queue";
    let error = build(&input).expect_err("refused");
    assert!(matches!(error, BuildError::Input(_)), "{error}");
    assert!(model.requests().is_empty());
}

#[test]
fn uncovered_claims_are_listed_after_one_re_derivation() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        ok(
            "call-f1",
            3_000,
            fidelity_reply(&["part_of_claim", "part_of_claim"], false),
        ),
    );
    model.script(
        "fidelity",
        ok("call-f2", 3_000, fidelity_reply(&["part_of_claim"], false)),
    );
    model.script(
        "obligations",
        ok("call-rederive-1", 1_000, json!({"obligations": []})),
    );
    model.script(
        "obligations",
        ok("call-rederive-2", 1_000, json!({"obligations": []})),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(
        report.obligations.uncovered,
        vec!["clm-0001".to_owned(), "clm-0002".to_owned()]
    );
    let obligation_requests = model
        .requests()
        .iter()
        .filter(|request| request.stage.as_str() == "obligations")
        .count();
    assert_eq!(
        obligation_requests, 3,
        "one file call and one re-derivation for each of the two claims"
    );
}

/// The text of the Text type, used so the test files compile without an unused import in some configurations.
#[allow(dead_code)]
fn text_of(value: &str) -> Text {
    Text::new(value).expect("text")
}

/// A stated claim about the queue's `enqueue`, with the given citation, sent twice so that its repair is refused too.
fn stated_refused_twice(fixture: &Fixture, subject: &str, citation: Value) -> BuildReport {
    let reply = json!({"claims": [{
        "subject": subject,
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item",
        "citations": [citation],
        "assumptions": [],
    }]});
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-a", 1_000, reply.clone()));
    model.script("claims-stated", ok("call-b", 1_000, reply));
    run(fixture, &model, &Runner::default()).expect("a refusal is a report")
}

fn readme_citation(start: u32, end: u32, quote: &str) -> Value {
    json!({"path": "README.md", "start": start, "end": end, "quote": quote})
}

/// The replies of the stages after the stated claims, for a build whose claims need no checks: no inferred claim, no edge and
/// no obligation.
fn no_checks_rest(model: &FakeModel) {
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    // Six stated claims on one subject: the obligation derivation may ask a few more calls than the one-claim builds.
    for call in 1..=8 {
        model.script(
            "obligations",
            ok(
                &format!("call-derive-{call}"),
                1_000,
                json!({"obligations": []}),
            ),
        );
    }
}

/// A stated claim on the enqueue symbol that cites README line 3, with the given condition. Its key is its condition.
fn cited_claim(condition: &str) -> Value {
    json!({
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": condition,
        "guarantee": "enqueue rejects the new item and leaves the size unchanged",
        "citations": [readme_citation(
            3,
            3,
            "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
        )],
        "assumptions": [],
    })
}

/// A stated claim that cites nothing. Its label is the one `UNCITED` names.
fn uncited_claim() -> Value {
    json!({
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is empty",
        "guarantee": "enqueue appends the new item",
        "citations": [],
        "assumptions": [],
    })
}

/// The label of `uncited_claim`, as a rejected record names it.
const UNCITED: &str =
    r#"["waiting_queue.WaitingQueue.enqueue","the queue is empty","enqueue appends the new item"]"#;

/// The text of the instruction parts of a request, joined.
fn instruction_text(request: &ModelRequest) -> String {
    request
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Instruction(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A reply of two claims: the stated claim of `stated_reply`, and an uncited claim.
fn cited_and_uncited_reply() -> Value {
    json!({"claims": [stated_reply()["claims"][0].clone(), uncited_claim()]})
}

/// Five cited claims and one uncited claim, in the first reply of `claims-stated`.
fn five_cited_and_one_uncited() -> Value {
    let mut claims: Vec<Value> = (1..=5)
        .map(|n| cited_claim(&format!("the queue is full {n}")))
        .collect();
    claims.push(uncited_claim());
    json!({"claims": claims})
}

#[test]
fn a_fixed_claim_in_the_repair_is_kept_with_the_first_reply_and_writes_no_record() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, five_cited_and_one_uncited()),
    );
    let mut fixed = uncited_claim();
    fixed["citations"] = json!([readme_citation(
        3,
        3,
        "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
    )]);
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": [fixed]})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 6, "the five cited claims and the fix");
    assert!(rejected_in(&report, "claims-stated").is_empty());
    let requests = model.requests();
    let stated: Vec<_> = requests
        .iter()
        .filter(|request| request.stage.as_str() == "claims-stated")
        .collect();
    assert_eq!(stated.len(), 2, "one repair");
    assert!(is_repair(stated[1]));
    let text = instruction_text(stated[1]);
    assert!(text.contains(UNCITED), "{text}");
    assert!(text.contains("Include no other claim"), "{text}");
    assert_verifies(fixture);
}

#[test]
fn a_repair_that_omits_the_uncited_claim_keeps_the_five_and_records_the_first_reply_refusal() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, five_cited_and_one_uncited()),
    );
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": []})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 5);
    let refused = rejected_in(&report, "claims-stated");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(
        refused[0],
        format!("{UNCITED}: the claim has no citation"),
        "{refused:?}"
    );
    assert_verifies(fixture);
}

#[test]
fn a_reworded_fix_that_is_accepted_is_kept_and_the_first_reply_refusal_is_recorded() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, five_cited_and_one_uncited()),
    );
    // The repair re-words the uncited claim and cites it, so its label differs: the record shows the original was refused,
    // and the kept claim is its fix.
    let mut reworded = uncited_claim();
    reworded["guarantee"] = json!("enqueue appends the new item at the back");
    reworded["citations"] = json!([readme_citation(
        3,
        3,
        "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
    )]);
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": [reworded]})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 6);
    let refused = rejected_in(&report, "claims-stated");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0], format!("{UNCITED}: the claim has no citation"));
    assert_verifies(fixture);
}

#[test]
fn an_uncited_claim_still_uncited_after_the_repair_is_rejected_and_the_cited_claim_is_kept() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, cited_and_uncited_reply()),
    );
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, cited_and_uncited_reply()),
    );
    happy_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    // The repair refuses the same claim again, so its refusal is the one record.
    let refused = rejected_in(&report, "claims-stated");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0], format!("{UNCITED}: the claim has no citation"));
    assert_eq!(report.claims.stated, 1, "the cited claim is kept");
    assert_verifies(fixture);
}

#[test]
fn an_uncited_claim_inferred_and_fixed_by_the_repair_is_kept_with_the_first_reply() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    let cited = inferred_reply()["claims"][0].clone();
    let uncited = json!({
        "subject": "waiting_queue.WaitingQueue",
        "condition": "an item is dequeued",
        "guarantee": "the size goes down by one",
        "citations": [],
        "assumptions": [],
    });
    let mut fixed = uncited.clone();
    fixed["citations"] = cited["citations"].clone();
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": [cited, uncited]})),
    );
    model.script(
        "claims-inferred",
        ok("call-repair", 1_000, json!({"claims": [fixed]})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in [
        "call-derive-1",
        "call-derive-2",
        "call-rederive-1",
        "call-rederive-2",
    ] {
        model.script("obligations", ok(call, 1_000, json!({"obligations": []})));
    }
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert!(
        rejected_in(&report, "claims-inferred").is_empty(),
        "{:?}",
        report.rejected
    );
    assert_eq!(report.claims.inferred, 2, "the first claim and the fix");
    let requests = model.requests();
    let inferred: Vec<_> = requests
        .iter()
        .filter(|request| request.stage.as_str() == "claims-inferred")
        .collect();
    assert_eq!(inferred.len(), 2, "one repair");
    assert!(is_repair(inferred[1]));
    assert!(
        instruction_text(inferred[1]).contains("Include no other claim"),
        "the inferred repair asks for the refused claims only"
    );
}

/// The label of a claim on the enqueue symbol with the given condition and guarantee, as a rejected record names it.
fn label_of(condition: &str, guarantee: &str) -> String {
    serde_json::to_string(&["waiting_queue.WaitingQueue.enqueue", condition, guarantee])
        .expect("label")
}

#[test]
fn a_repair_that_refuses_a_reworded_claim_under_its_new_label_leaves_two_records() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, five_cited_and_one_uncited()),
    );
    // The repair re-words the uncited claim and still cites nothing: the old label gets the first reply's reason, and the new
    // label gets the repair's.
    let mut reworded = uncited_claim();
    reworded["guarantee"] = json!("enqueue appends the new item at the back");
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": [reworded]})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 5);
    let refused = rejected_in(&report, "claims-stated");
    let renamed = label_of(
        "the queue is empty",
        "enqueue appends the new item at the back",
    );
    assert_eq!(
        refused,
        vec![
            format!("{UNCITED}: the claim has no citation"),
            format!("{renamed}: the claim has no citation"),
        ],
        "{refused:?}"
    );
    assert_verifies(fixture);
}

#[test]
fn a_repair_claim_that_rewords_an_accepted_claim_is_kept_beside_it() {
    // The engine does not enforce the prompt's rule to send no other claim, so a re-worded accepted claim is one more claim.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, five_cited_and_one_uncited()),
    );
    let mut fixed = uncited_claim();
    fixed["citations"] = json!([readme_citation(
        3,
        3,
        "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
    )]);
    let mut reworded = cited_claim("the queue is full 1");
    reworded["guarantee"] = json!("enqueue rejects the new item");
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": [fixed, reworded]})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(
        report.claims.stated, 7,
        "five, the fix, and the re-worded claim"
    );
    assert!(rejected_in(&report, "claims-stated").is_empty());
    assert_verifies(fixture);
}

#[test]
fn a_whole_claims_reply_refused_is_repaired_as_a_whole_and_recorded_when_the_repair_yields_nothing()
{
    // The first reply of claims-inferred is refused as a whole, and its repair is the complete answer.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": "nope"})),
    );
    model.script(
        "claims-inferred",
        ok("call-repair", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in 1..=8 {
        model.script(
            "obligations",
            ok(
                &format!("call-derive-{call}"),
                1_000,
                json!({"obligations": []}),
            ),
        );
    }
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let refused = rejected_in(&report, "claims-inferred");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("reply: "), "{refused:?}");
    let requests = model.requests();
    let repair = requests
        .iter()
        .find(|request| request.stage.as_str() == "claims-inferred" && is_repair(request))
        .expect("a repair");
    assert!(
        instruction_text(repair).contains("complete corrected JSON"),
        "a whole reply is repaired as a whole"
    );
    assert_verifies(fixture);
}

#[test]
fn a_whole_claims_reply_refused_is_answered_by_a_repair_that_yields_an_item() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": "nope"})),
    );
    let cited = inferred_reply()["claims"][0].clone();
    model.script(
        "claims-inferred",
        ok("call-repair", 1_000, json!({"claims": [cited]})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in 1..=8 {
        model.script(
            "obligations",
            ok(
                &format!("call-derive-{call}"),
                1_000,
                json!({"obligations": []}),
            ),
        );
    }
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert!(rejected_in(&report, "claims-inferred").is_empty());
    assert_eq!(report.claims.inferred, 1);
    assert_verifies(fixture);
}

#[test]
fn a_refused_claim_with_a_long_label_is_recorded_under_a_bounded_item() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    let mut long = uncited_claim();
    long["condition"] = json!("the queue is empty ".repeat(40));
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [cited_claim("the queue is full"), long]}),
        ),
    );
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": []})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let items: Vec<&str> = report
        .rejected
        .iter()
        .filter(|item| item.stage == "claims-stated")
        .map(|item| item.item.as_str())
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].len() <= 512, "{}", items[0].len());
    assert!(items[0].ends_with(" bytes]"), "{}", items[0]);
    assert_verifies(fixture);
}

/// A reply's claim with no subject text: its label is its position, which names no claim.
fn position_claim() -> Value {
    json!({
        "subject": 7,
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item",
        "citations": [],
        "assumptions": [],
    })
}

#[test]
fn a_repair_refusal_of_a_claim_the_first_reply_accepted_is_not_recorded() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [stated_reply()["claims"][0].clone(), uncited_claim()]}),
        ),
    );
    // The repair sends the accepted claim again with a quote that is not in its file, so the repair refuses its label. The
    // accepted claim stands, and its refusal is not recorded.
    let mut again = stated_reply()["claims"][0].clone();
    again["citations"] = json!([readme_citation(3, 3, "Waiting queues never shrink at all.")]);
    let mut fixed = uncited_claim();
    fixed["citations"] = json!([readme_citation(
        3,
        3,
        "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
    )]);
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": [again, fixed]})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 2, "the accepted claim and the fix");
    assert!(
        rejected_in(&report, "claims-stated").is_empty(),
        "{:?}",
        report.rejected
    );
    assert_verifies(fixture);
}

#[test]
fn a_position_label_refusal_is_recorded_now_and_not_sent_for_repair() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [stated_reply()["claims"][0].clone(), position_claim(), uncited_claim()]}),
        ),
    );
    let mut fixed = uncited_claim();
    fixed["citations"] = json!([readme_citation(
        3,
        3,
        "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
    )]);
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": [fixed]})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 2, "the accepted claim and the fix");
    let refused = rejected_in(&report, "claims-stated");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("claims[1]: "), "{refused:?}");
    let requests = model.requests();
    let repair = requests
        .iter()
        .find(|request| request.stage.as_str() == "claims-stated" && is_repair(request))
        .expect("a repair");
    let text = instruction_text(repair);
    assert!(!text.contains("claims[1]"), "{text}");
    assert!(text.contains(UNCITED), "{text}");
    assert_verifies(fixture);
}

#[test]
fn a_reply_whose_refusals_are_all_position_labels_makes_no_repair_call() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [stated_reply()["claims"][0].clone(), position_claim()]}),
        ),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 1);
    let refused = rejected_in(&report, "claims-stated");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("claims[1]: "), "{refused:?}");
    let requests = model.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.stage.as_str() == "claims-stated")
            .count(),
        1,
        "no repair call"
    );
    assert_verifies(fixture);
}

#[test]
fn two_identical_refused_claims_are_asked_once_and_recorded_once() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [stated_reply()["claims"][0].clone(), uncited_claim(), uncited_claim()]}),
        ),
    );
    model.script(
        "claims-stated",
        ok("call-repair", 10_000, json!({"claims": []})),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let refused = rejected_in(&report, "claims-stated");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0], format!("{UNCITED}: the claim has no citation"));
    let requests = model.requests();
    let repair = requests
        .iter()
        .find(|request| request.stage.as_str() == "claims-stated" && is_repair(request))
        .expect("a repair");
    assert_eq!(instruction_text(repair).matches(UNCITED).count(), 1);
    assert_verifies(fixture);
}

#[test]
fn an_empty_claims_reply_is_accepted_without_a_repair() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, json!({"claims": []})),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in [
        "call-derive-1",
        "call-derive-2",
        "call-rederive-1",
        "call-rederive-2",
    ] {
        model.script("obligations", ok(call, 1_000, json!({"obligations": []})));
    }
    // With no stated claim there is no revision to judge, so the build ends after the claims stages with that error. A
    // refused reply would be a stop, or a repair; neither happens.
    let result = run(&fixture, &model, &Runner::default());
    assert!(matches!(result, Err(BuildError::Decision(_))), "{result:?}");
    let requests = model.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.stage.as_str() == "claims-stated")
            .count(),
        1,
        "no repair"
    );
}

#[test]
fn a_quote_shorter_than_twelve_characters_is_refused() {
    let fixture = Fixture::new(&[]);
    let report = stated_refused_twice(
        &fixture,
        "waiting_queue.WaitingQueue.enqueue",
        readme_citation(3, 3, "a"),
    );
    let refused = rejected_in(&report, "claims-stated");
    assert!(
        refused[0].contains("fewer than 12 characters"),
        "{refused:?}"
    );
    assert_eq!(report.claims.stated, 0);
}

#[test]
fn a_quote_outside_the_cited_lines_is_refused_even_when_the_file_has_it() {
    let fixture = Fixture::new(&[]);
    // The words are on line 3, and the range cites lines 1 and 2.
    let report = stated_refused_twice(
        &fixture,
        "waiting_queue.WaitingQueue.enqueue",
        readme_citation(1, 2, "A waiting queue holds at most"),
    );
    let refused = rejected_in(&report, "claims-stated");
    assert!(
        refused[0].contains("does not occur in README.md lines 1-2"),
        "{refused:?}"
    );
}

#[test]
fn a_citation_wider_than_forty_lines_is_refused() {
    let fixture = Fixture::new(&[]);
    let report = stated_refused_twice(
        &fixture,
        "waiting_queue.WaitingQueue.enqueue",
        readme_citation(1, 41, "A waiting queue holds at most"),
    );
    let refused = rejected_in(&report, "claims-stated");
    assert!(refused[0].contains("more than 40 lines"), "{refused:?}");
}

#[test]
fn a_quote_spanning_two_lines_is_stored_with_only_the_lines_it_spans() {
    // The note's two lines are cited with a range of three, so the stored span is narrower than the cited range.
    let fixture = Fixture::new(&[(
        "NOTES.md",
        "The queue holds at most\ncapacity items in total.\n\nUnrelated.\n",
    )]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [{
                "subject": "waiting_queue.WaitingQueue.enqueue",
                "condition": "the queue is full",
                "guarantee": "enqueue rejects the new item",
                "citations": [{"path": "NOTES.md", "start": 1, "end": 3, "quote": "The queue holds at most capacity items in total."}],
                "assumptions": [],
            }]}),
        ),
    );
    happy_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert!(report.network.is_some(), "{:?}", report.stopped);
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    let spans: Vec<(String, u32, u32)> = network
        .records()
        .filter_map(|record| match record {
            Record::Source(source) => Some((
                source.path.as_str().to_owned(),
                source.lines.start(),
                source.lines.end(),
            )),
            _ => None,
        })
        .collect();
    assert!(spans.contains(&("NOTES.md".to_owned(), 1, 2)), "{spans:?}");
}

#[test]
fn a_module_is_not_a_subject() {
    let fixture = Fixture::new(&[]);
    let report = stated_refused_twice(
        &fixture,
        "waiting_queue",
        readme_citation(
            3,
            3,
            "When the queue is full, `enqueue` rejects the new item",
        ),
    );
    let refused = rejected_in(&report, "claims-stated");
    assert!(refused[0].contains("is a module"), "{refused:?}");
}

#[test]
fn a_refused_call_stops_the_stage_and_a_resume_asks_again() {
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script(
        "claims-stated",
        Err(ModelCallError::Refused {
            call: RecordId::new("call-stated").expect("call id"),
            charged: Cost::from_micro_dollars(1_000),
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "claims-stated");
    assert!(stop.reason.contains("refused"), "{}", stop.reason);
    assert_eq!(stopped.network, None);
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        None,
        "no head moves"
    );

    let second = FakeModel::new();
    happy_rest(&second);
    second.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");
    assert_eq!(resumed.stopped, None);
    assert!(
        second
            .requests()
            .iter()
            .any(|request| request.stage.as_str() == "claims-stated"),
        "the refused stage is asked again"
    );
    assert_eq!(
        resumed.model_cost.to_string(),
        "0.038000",
        "the refused call is still charged once"
    );
}

#[test]
fn a_refused_fidelity_call_stops_the_build_at_fidelity() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script(
        "fidelity",
        Err(ModelCallError::Refused {
            call: RecordId::new("call-stated").expect("call id"),
            charged: Cost::from_micro_dollars(3_000),
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a stop is a report");
    assert_eq!(
        report.stopped.map(|stop| stop.stage),
        Some("fidelity".to_owned())
    );
    assert_eq!(report.network, None);
}

#[test]
fn a_malformed_reply_refused_twice_stops_the_stage_and_a_resume_asks_again() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-a", 1_000, json!({"claims": "nope"})),
    );
    model.script(
        "claims-inferred",
        ok("call-b", 1_000, json!({"claims": "nope"})),
    );
    let stopped = run(&fixture, &model, &Runner::default()).expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "claims-inferred");
    assert!(stop.reason.contains("still malformed"), "{}", stop.reason);
    assert_eq!(stopped.claims.inferred, 0);
    assert_eq!(stopped.network, None);
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        None,
        "no head moves"
    );

    let second = FakeModel::new();
    happy_rest(&second);
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed build");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.claims.inferred, 1);
    assert!(resumed.network.is_some());
}

#[test]
fn a_check_whose_outcome_names_another_result_is_errored_and_nothing_is_written_for_it() {
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::WrongId)]);
    let report = run(&fixture, &model, &runner).expect("build");
    assert_eq!(report.checks.errored, 1);
    assert_eq!(report.checks.accepted, 0);
    let reasons = rejected_in(&report, "checks-run");
    assert!(
        reasons.iter().any(|reason| reason.contains("res-9999")),
        "{reasons:?}"
    );
}

#[test]
fn unchecked_obligations_and_uncovered_claims_are_listed() {
    let fixture = Fixture::new(&[]);
    // The enqueue group's answer is empty, and so is its repair, so its obligation is unchecked. The class's obligation is not
    // asked (O75, shape 4), so it is unchecked too, as listed not checkable.
    let model = model_with_checks(&[
        json!({"inexpressible": [], "checks": []}),
        json!({"inexpressible": [], "checks": []}),
    ]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert!(report.network.is_some());
    assert_eq!(
        report.obligations.unchecked.len(),
        2,
        "{:?}",
        report.obligations
    );
    assert!(
        report
            .obligations
            .unchecked
            .contains(&"obl-0001".to_owned()),
        "{:?}",
        report.obligations
    );
    assert!(
        report
            .obligations
            .unchecked
            .contains(&"obl-0003".to_owned()),
        "{:?}",
        report.obligations
    );
    assert_eq!(report.claims.corroborated, 0);
    assert_eq!(
        report.claims.observed, 2,
        "both claims stay observed: each has an unchecked obligation"
    );
    assert!(report.obligations.uncovered.is_empty());
    assert_eq!(report.held.len(), 2, "{:?}", report.held);
    assert!(
        report.held[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("no accepted chain")),
        "{:?}",
        report.held
    );
}

#[test]
fn a_reply_that_leaves_out_an_obligation_is_repaired_and_nothing_is_recorded() {
    // The capacity group's first reply has no check for its obligation. The repair supplies it, so the obligation is
    // discharged, and the omission is not recorded because the repair fixes it.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&[json!({"inexpressible": [], "checks": []}), enqueue_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert!(
        rejected_in(&report, "checks")
            .iter()
            .all(|item| !item.contains("no check or reason for obligation")),
        "{:?}",
        report.rejected
    );
    // The enqueue group is repaired and answered. Only the class's obligation stays unchecked, since it is not asked (O75).
    assert_eq!(
        report.obligations.unchecked,
        ["obl-0003".to_owned()],
        "{:?}",
        report.obligations
    );
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn a_repair_refusal_for_an_obligation_the_first_reply_accepted_is_not_recorded() {
    // The first reply accepts obligation 1 and refuses obligation 2, which the group does not have, so a repair is asked. The
    // repair resends obligation 1 with a body equal to its control, which is refused, and obligation 2 again. Obligation 1's
    // check stands from the first reply, so the repair's refusal of its label is not recorded. Obligation 2's is.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&[
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_body(), capacity_control(), capacity_witness()),
            check_item(2, capacity_body(), capacity_control(), capacity_witness()),
        ]}),
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_control(), capacity_control(), capacity_witness()),
            check_item(2, capacity_body(), capacity_control(), capacity_witness()),
        ]}),
    ]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = refusals_in(&report, "checks");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("check 2:"), "{refused:?}");
    assert_eq!(
        report.checks.accepted, 1,
        "obligation 1's check from the first reply"
    );
}

#[test]
fn a_repair_refusal_for_a_label_only_the_same_repair_accepts_is_recorded() {
    // The first reply refuses obligation 1, whose body is its control, so a repair is asked. The repair accepts obligation 1
    // and refuses it again in the same reply. No earlier reply accepted obligation 1, so the refusal is recorded: the drop
    // applies only to a label an earlier reply accepted.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&[
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_control(), capacity_control(), capacity_witness()),
        ]}),
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_body(), capacity_control(), capacity_witness()),
            check_item(1, capacity_control(), capacity_control(), capacity_witness()),
        ]}),
    ]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = refusals_in(&report, "checks");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("check 1:"), "{refused:?}");
}

#[test]
fn a_first_reply_refusal_the_repair_does_not_answer_is_recorded() {
    // The first reply accepts obligation 1 and refuses obligation 2, which the group does not have, so a repair is asked. The
    // repair answers obligation 1 only: its check is accepted, and it does not mention obligation 2. Obligation 2's refusal
    // from the first reply is unanswered, so it is recorded. Nothing is recorded for obligation 1, which the repair
    // accepted.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&[
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_body(), capacity_control(), capacity_witness()),
            check_item(2, capacity_body(), capacity_control(), capacity_witness()),
        ]}),
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_body(), capacity_control(), capacity_witness()),
        ]}),
    ]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = refusals_in(&report, "checks");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("check 2:"), "{refused:?}");
    // Obligation 1's check is accepted once: the repair's check of the same obligation does not count again.
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn a_first_reply_refusal_the_repair_refuses_again_is_recorded_once() {
    // The first reply accepts obligation 1 and refuses a second item of the same label: its body is its control. The label
    // `check 1` is therefore accepted by an earlier reply, so a repair refusal for it would be dropped by that rule. The
    // repair refuses that label again, which is the refusal the first reply left unanswered, so it is recorded once, not
    // dropped.
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&[
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_body(), capacity_control(), capacity_witness()),
            check_item(1, capacity_control(), capacity_control(), capacity_witness()),
        ]}),
        json!({"inexpressible": [], "checks": [
            check_item(1, capacity_control(), capacity_control(), capacity_witness()),
        ]}),
    ]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let refused = refusals_in(&report, "checks");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("check 1:"), "{refused:?}");
    assert_eq!(report.checks.accepted, 1);
}

/// A model that cannot price a call: its worst case is refused, so nothing is sent.
struct Unpriced;

impl ModelCalls for Unpriced {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, _request: &ModelRequest) -> Result<Cost, ModelCallError> {
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(0),
        })
    }

    fn call(&self, _request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        panic!("a call that cannot be priced is never sent")
    }
}

#[test]
fn a_call_the_port_cannot_price_is_not_sent_and_stops_the_stage() {
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let report =
        build(&fixture.input(&Unpriced, &Runner::default(), &nonces)).expect("a stop is a report");
    let stop = report.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "claims-stated");
    assert_eq!(report.model_cost.to_string(), "0.000000");
    assert_eq!(report.calls.attempted, 1, "the call is journaled");
    assert_eq!(report.calls.billed, 0);
    assert_eq!(
        report.calls.failed, 0,
        "a call that was not sent did not fail"
    );
    assert_verifies(fixture);
}

/// A model that refuses every request before the send, and gives the gateway's fixed reason for it.
struct RefusedBeforeSend;

impl ModelCalls for RefusedBeforeSend {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        Err(ModelCallError::NotSent {
            call: request.call.clone(),
            reason: "the schema uses a keyword outside the supported subset",
        })
    }

    fn call(&self, _request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        panic!("a call the port refuses before the send is never sent")
    }
}

#[test]
fn a_call_refused_before_the_send_stops_the_stage_with_the_reason() {
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let report = build(&fixture.input(&RefusedBeforeSend, &Runner::default(), &nonces))
        .expect("a stop is a report");
    let stop = report.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "claims-stated");
    assert_eq!(
        stop.reason,
        "a call was refused before it was sent: the schema uses a keyword outside the supported subset",
        "the stop says the call was refused before its send, and why"
    );
    assert_eq!(report.model_cost.to_string(), "0.000000");
    assert_eq!(report.calls.billed, 0);
    assert_verifies(fixture);
}

#[test]
fn a_connection_refused_before_the_send_stops_the_stage_with_its_phrase_and_no_charge() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.set_worst_case(Cost::from_micro_dollars(10_000));
    model.script(
        "claims-stated",
        Err(ModelCallError::NotSent {
            call: RecordId::new("call-run-0001-1").expect("call id"),
            reason: "the connection was refused",
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a stop is a report");
    let stop = report.stopped.clone().expect("stopped");
    assert_eq!(
        stop.reason,
        format!(
            "call call-{}-1 was not sent: the connection was refused",
            report.run.as_str()
        ),
        "the stop names the phrase"
    );
    assert_eq!(report.model_cost.to_string(), "0.000000");
    assert_eq!(report.calls.billed, 0);
}

#[test]
fn a_call_that_was_not_sent_is_journaled_as_not_sent_with_no_charge_and_stops_the_stage() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.set_worst_case(Cost::from_micro_dollars(10_000));
    model.script(
        "claims-stated",
        Err(ModelCallError::NotSent {
            call: RecordId::new("call-run-0001-1").expect("call id"),
            reason: "its sign-in could not be read",
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a stop is a report");
    let stop = report.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "claims-stated");
    assert_eq!(
        stop.reason,
        format!(
            "call call-{}-1 was not sent: its sign-in could not be read",
            report.run.as_str()
        ),
        "the stop says the call was not sent, and why"
    );
    assert_eq!(report.model_cost.to_string(), "0.000000");
    assert_eq!(report.calls.attempted, 1, "the call is journaled");
    assert_eq!(report.calls.billed, 0);
    assert_eq!(
        report.calls.failed, 0,
        "a call that was not sent did not fail"
    );

    let text = fs::read_to_string(run_journal(&fixture, &report.run)).expect("journal");
    let transfers: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("a journal line"))
        .filter(|entry| entry["kind"] == "transfer")
        .collect();
    assert_eq!(transfers.len(), 1, "{text}");
    assert_eq!(transfers[0]["outcome"], "not_sent");
    assert_eq!(transfers[0]["charged"], "0.000000");
    let intents: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("a journal line"))
        .filter(|entry| entry["kind"] == "intent")
        .collect();
    assert_eq!(intents.len(), 1, "{text}");
    assert_eq!(
        intents[0]["worst_case"], "0.010000",
        "the intent reserved the worst case, and the transfer still charges nothing"
    );

    let (_, lines) = index_of(&fixture);
    assert!(
        !lines.iter().any(|line| line.contains("\"reply\"")),
        "no reply is indexed for a call that was not sent: {lines:?}"
    );
    assert_verifies(fixture);
}

#[test]
fn a_build_stopped_on_a_call_not_sent_resumes_by_asking_again_under_a_new_call_identifier() {
    let uninterrupted = Fixture::new(&[]);
    let clean = run(&uninterrupted, &happy_model(), &Runner::default()).expect("build");

    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.set_worst_case(Cost::from_micro_dollars(10_000));
    first.script(
        "claims-stated",
        Err(ModelCallError::NotSent {
            call: RecordId::new("call-run-0001-1").expect("call id"),
            reason: "its sign-in could not be read",
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a stop is a report");
    assert!(stopped.stopped.is_some());

    let second = happy_model();
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed build");
    assert_eq!(resumed.stopped, None);
    let manifest = fixture
        .store
        .run_manifest_of(&resumed.network.expect("network"))
        .expect("read")
        .expect("the completed run has a manifest");
    assert_eq!(
        manifest
            .models
            .iter()
            .map(|model| model.as_str())
            .collect::<Vec<_>>(),
        ["claude-haiku-5-5"],
        "the transfer not sent is journaled as `none`, which names no model"
    );
    let stated = second
        .requests()
        .into_iter()
        .find(|request| request.stage.as_str() == "claims-stated")
        .expect("the stage is asked again");
    assert_eq!(
        stated.call,
        RecordId::new(&format!("call-{}-2", stopped.run.as_str())).expect("call id"),
        "the stage is asked under the next call identifier"
    );
    assert_eq!(
        resumed.model_cost, clean.model_cost,
        "the call not sent was charged nothing"
    );
    assert_eq!(
        resumed.calls.attempted,
        clean.calls.attempted + 1,
        "the call not sent is journaled as begun, and the re-issued call is begun too"
    );
    assert_eq!(resumed.calls.failed, 0);
    assert_verifies(fixture);
}

#[test]
fn a_refusal_before_a_successful_reply_leaves_the_manifest_naming_only_the_model_that_answered() {
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script(
        "claims-stated",
        Err(ModelCallError::Refused {
            call: RecordId::new("call-run-0001-1").expect("call id"),
            charged: Cost::from_micro_dollars(10_000),
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a refusal is a report");
    assert!(stopped.stopped.is_some());

    let second = happy_model();
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed build");
    assert_eq!(resumed.stopped, None);
    let manifest = fixture
        .store
        .run_manifest_of(&resumed.network.expect("network"))
        .expect("read")
        .expect("the completed run has a manifest");
    assert_eq!(
        manifest
            .models
            .iter()
            .map(|model| model.as_str())
            .collect::<Vec<_>>(),
        ["claude-haiku-5-5"],
        "the refused transfer is journaled as `unknown`, which names no model"
    );
    assert_verifies(fixture);
}

#[test]
fn a_duplicate_call_identifier_in_the_journal_is_an_error() {
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    first.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(10_000),
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    // The first intent is written again, byte for byte, so the journal names one call twice.
    let path = run_journal(&fixture, &stopped.run);
    let text = fs::read_to_string(&path).expect("journal");
    let first_line = text.lines().next().expect("an intent");
    fs::write(&path, format!("{text}{first_line}\n")).expect("append");
    let second = FakeModel::new();
    let error = run_with(&fixture, &second, &Runner::default(), Some(&stopped.run))
        .expect_err("the journal names one call twice");
    assert!(matches!(error, BuildError::Store(_)), "{error}");
    assert!(error.to_string().contains("a second intent"), "{error}");
}

/// The journal of a run of the fixture's build.
fn run_journal(fixture: &Fixture, run: &RecordId) -> PathBuf {
    fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("runs")
        .join(run.as_str())
        .join("journal.jsonl")
}

/// Opens the store read-only once its writer has released the lock. The lock is an flock on the file, and a child process
/// that another test thread forks holds a copy of the descriptor until it execs. So the lock can outlive the writer's drop
/// for a moment, and a `Locked` is retried for up to two seconds. Any other error fails at once.
fn open_read_only_after_release(state: &Path) -> Store {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Store::open_read_only(state, TARGET) {
            Ok(store) => return store,
            Err(StoreError::Locked { .. }) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("the store opens read only: {error:?}"),
        }
    }
}

/// Opens the store for writing once the previous writer has released the lock, retrying as `open_read_only_after_release`
/// does for the same reason.
fn writer_after_release(state: &Path) -> Store {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Store::open(state, TARGET) {
            Ok(store) => return store,
            Err(StoreError::Locked { .. }) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("the store opens for writing: {error:?}"),
        }
    }
}

/// Verifies the fixture's store with its writer closed, and asserts that the store has no faults.
fn assert_verifies(fixture: Fixture) {
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let report = open_read_only_after_release(&state).verify();
    assert!(report.ok(), "{report:?}");
}

#[test]
fn file_roles_come_from_path_and_extension() {
    let fixture = Fixture::new(&[
        ("waiting_queue/NOTES.md", "Notes about the queue.\n"),
        ("waiting_queue/test_extra.py", "VALUE = 1\n"),
        ("tests/helper.py", "HELPER = 2\n"),
    ]);
    let model = happy_model();
    run(&fixture, &model, &Runner::default()).expect("build");
    let requests = model.requests();
    // Every request of the stage, since a stage with one call per file sends each file in its own request.
    let paths = |stage: &str| -> BTreeSet<String> {
        requests
            .iter()
            .filter(|request| request.stage.as_str() == stage)
            .flat_map(|request| request.parts.iter())
            .filter_map(|part| match part {
                Part::Included(included) => Some(included.path().as_str().to_owned()),
                _ => None,
            })
            .collect()
    };
    let stated: BTreeSet<String> = [
        "README.md",
        "tests/test_queue.py",
        "tests/helper.py",
        "waiting_queue/NOTES.md",
    ]
    .iter()
    .map(|path| (*path).to_owned())
    .collect();
    assert_eq!(
        paths("claims-stated"),
        stated,
        "a document, or a test under tests/, is a stated source"
    );
    let inferred: BTreeSet<String> = ["waiting_queue/__init__.py", "waiting_queue/test_extra.py"]
        .iter()
        .map(|path| (*path).to_owned())
        .collect();
    assert_eq!(
        paths("claims-inferred"),
        inferred,
        "code is inferred from, including a test-like name outside tests/"
    );
}

#[test]
fn a_file_that_is_not_utf_8_is_skipped_and_listed() {
    let fixture = Fixture::with_raw(&[("notes.md", &[0xff, 0xfe, 0x00][..])]);
    let model = happy_model();
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    let skipped = rejected_in(&report, "inventory");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].starts_with("notes.md"), "{skipped:?}");
    assert!(report.network.is_some(), "the rest of the build goes on");
    let sent = model.requests().iter().any(|request| {
        request.parts.iter().any(|part| matches!(part, Part::Included(included) if included.path().as_str() == "notes.md"))
    });
    assert!(!sent, "a skipped file is never sent");
}

#[test]
fn each_prompt_is_pinned_to_its_version() {
    // The digest is of the instruction and the schema of the first request of each stage. A change to either changes the
    // digest, so the version and the digest must change together. The version is checks/16: checks/7 came from PR #281, when the
    // repair request's labels changed, checks/8 when the instruction gained the dotted `raises` names (O77), checks/9 when
    // it stated the control's disagreement rule and the property read (O78, O79), checks/10 when the schema lost its
    // step bounds (O86), and checks/11 to checks/15 as the wider traces and the reasons came in (O94), and checks/16 when it
    // said which returned values a check expects (O96). The digest is re-pinned whenever they change.
    // The exception: a version's digest may be re-pinned without a version bump while that version is unmerged to main, since
    // no stored run holds its text. checks/9's wording changed under O79 for that reason, and it was not released. Once a
    // version is merged, any change to its text bumps the version.
    let fixture = Fixture::new(&[]);
    let model = happy_model();
    run(&fixture, &model, &Runner::default()).expect("build");
    // The happy path reaches no missing claim and no Sources Disagree pair, so two more builds send those stages.
    let search = search_model();
    search_build(
        &Fixture::new(&[]),
        &search,
        &Stubs::new(Some(StubKind::Empty)),
        None,
    )
    .expect("build");
    let sources = sources_model();
    run_searching(
        &sources_fixture(),
        &sources,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    let mut requests = model.requests();
    requests.extend(search.requests());
    requests.extend(sources.requests());
    let mut seen: BTreeMap<String, (String, String)> = BTreeMap::new();
    for request in requests {
        let stage = request.stage.as_str().to_owned();
        if seen.contains_key(&stage) {
            continue;
        }
        let instruction = request
            .parts
            .iter()
            .find_map(|part| match part {
                Part::Instruction(text) => Some(text.clone()),
                _ => None,
            })
            .expect("an instruction");
        let bytes = serde_json_canonicalizer::to_vec(
            &json!({"instruction": instruction, "schema": request.schema}),
        )
        .expect("canonical");
        seen.insert(
            stage,
            (
                request.prompt_version.as_str().to_owned(),
                Digest::of_bytes(&bytes).to_string(),
            ),
        );
    }
    let pinned: BTreeMap<&str, (&str, &str)> = PINNED_PROMPTS.iter().copied().collect();
    for (stage, (version, digest)) in &seen {
        let expected = pinned.get(stage.as_str()).copied().unwrap_or(("", ""));
        assert_eq!(
            (version.as_str(), digest.as_str()),
            expected,
            "stage {stage} changed: bump its version and pin its digest"
        );
    }
    assert_eq!(seen.len(), PINNED_PROMPTS.len());
}

#[test]
fn the_claims_stated_instruction_states_each_version_of_conflicting_files() {
    // The digest pin does not show that the instruction says this, so the sentence is checked on its own.
    let fixture = Fixture::new(&[]);
    let model = happy_model();
    run(&fixture, &model, &Runner::default()).expect("build");
    let stated = model
        .requests()
        .into_iter()
        .find(|request| request.stage.as_str() == "claims-stated")
        .expect("a claims-stated request");
    let sentence = "When files say different things about the same behaviour, state each version as its own claim, naming the same symbol, citing only its own file; do not reconcile, merge or drop any of them, since differing versions are not repeats.";
    assert!(
        instruction_text(&stated).contains(sentence),
        "the instruction lacks the conflicting-versions sentence: {}",
        instruction_text(&stated)
    );
}

/// The version and digest of each stage's first prompt, as the build sends it for the fixture.
const PINNED_PROMPTS: [(&str, (&str, &str)); 8] = [
    (
        "checks",
        (
            "checks/16",
            "edd9c81b44aca4ea76d2d8fa9d921d59aa1d6c9cceeebaf654953754d9b52f5e",
        ),
    ),
    (
        "claims-inferred",
        (
            "claims-inferred/2",
            "da7d564004c0dcd8dd00cc66a7f62fd8c4b5500ed21b0044f4ad1d7f6fd9c6cb",
        ),
    ),
    (
        "claims-stated",
        (
            "claims-stated/3",
            "11d0042cb1e3c16ce0245bba3ca867073d5b42f857fcbaabd2c29213b9fd92cd",
        ),
    ),
    (
        "edges",
        (
            "edges/2",
            "3dabdfe75c92003b9a21499b4df2d9063e36f939a3a4c99b848218b76f20757b",
        ),
    ),
    (
        "fidelity",
        (
            "fidelity/2",
            "3e9b3d4284cf9e5774263b94aa140a6beae5e2b35ddc76b608790cfac360fd17",
        ),
    ),
    (
        "obligations",
        (
            "obligations/2",
            "8efb60a46382d1f7ae10d8346521fd2352fe9a4f0d0020a09e0cda34fe1980a3",
        ),
    ),
    (
        "missing-claim",
        (
            "missing-claim/2",
            "16a495678e08f08e96f29371cbb16ef41762bc8de75ec66487a50c928f3a8c6e",
        ),
    ),
    (
        "sources-disagree",
        (
            "sources-disagree/2",
            "19474b1e6feda1506ac55d4baf0293e58deae6766757431ce0275399bf6b7d7a",
        ),
    ),
];

#[test]
fn a_reply_that_names_another_call_fails_the_build() {
    // The reply names `call-run-0001-99`, not the call orchestration minted, which is `call-run-0001-1`.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    let misnamed = Misnamed { inner: &model };
    let nonces = CounterNonce::default();
    let error = build(&fixture.input(&misnamed, &Runner::default(), &nonces))
        .expect_err("the reply names another call");
    assert!(matches!(error, BuildError::Invariant(_)), "{error}");
    assert!(error.to_string().contains("call-run-0001-1"), "{error}");
}

#[test]
fn verify_reports_no_faults_after_a_complete_build() {
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_verifies(fixture);
}

#[test]
fn verify_reports_no_faults_after_a_budget_stopped_build() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(10_000),
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a budget stop is a report");
    assert!(report.stopped.is_some());
    assert_verifies(fixture);
}

#[test]
fn verify_reports_no_faults_after_a_build_stopped_by_a_refused_call() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        Err(ModelCallError::Refused {
            call: RecordId::new("call-stated").expect("call id"),
            charged: Cost::from_micro_dollars(1_000),
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a stop is a report");
    assert!(report.stopped.is_some());
    assert_verifies(fixture);
}

#[test]
fn a_completed_run_resumed_runs_and_writes_nothing() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let before = tree_bytes(&fixture.state);
    let head = fixture.store.head(&fixture.revision()).expect("head");
    let checks = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: None,
    };
    let model = FakeModel::new();
    let resumed = run_on(
        &fixture,
        &model,
        &checks,
        &CounterNonce::default(),
        Some(&first.run),
    )
    .expect("resumed");
    assert_eq!(checks.runs.get(), 0, "no check runs");
    assert!(model.requests().is_empty(), "no model call");
    assert_eq!(resumed.network, first.network);
    assert_eq!(resumed.checks.accepted, first.checks.accepted);
    assert_eq!(resumed.model_cost, first.model_cost);
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        head,
        "HEAD does not move"
    );
    assert_eq!(tree_bytes(&fixture.state), before, "the store is unchanged");
}

#[test]
fn a_build_killed_during_its_checks_resumes_the_rest_to_the_same_network() {
    // The happy path asks one check, so a kill in its checks leaves nothing to resume. The 35-obligation fixture asks 20
    // checks in six calls (O75), so the kill is made in the tenth check run.
    let uninterrupted = Fixture::new(&[]);
    let clean_checks = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: None,
    };
    let model = thirty_five_model();
    let clean = run_on(
        &uninterrupted,
        &Reading::new(&model),
        &clean_checks,
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    let total = clean_checks.runs.get();
    assert_eq!(total, 20, "the checks the fixture asks");

    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let killer = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: Some(10),
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_on(
            &fixture,
            &Reading::new(&thirty_five_model()),
            &killer,
            &nonces,
            None,
        )
    }));
    assert!(crashed.is_err(), "the build was killed");

    let run = only_run(&fixture);
    let resumer = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: None,
    };
    let resumed = run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &resumer,
        &nonces,
        Some(&run),
    )
    .expect("resumed");
    assert_eq!(
        resumer.runs.get(),
        total - 9,
        "the killed check and the checks after it run again, and the nine before it do not"
    );
    assert_eq!(resumed.network, clean.network);
}

#[test]
fn a_build_passes_purpose_base_on_every_run_it_makes_and_on_a_resume() {
    // O92: a build judges at base, so each run it makes has the purpose base. The kill is made in the second check run, so the
    // resume begins the second check again (`begin`, with its begun entry) and decides the first, which completed, again
    // (`reuse`). No run reaches a symbol, so at base each of them is refused. A run decided at changed would be accepted, and
    // the resume would then differ from the check it stored (`reuse`), or its run would not be base (`begin`).
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let runner = Runner::default();
    let killer = Killer {
        inner: &runner,
        runs: Cell::new(0),
        kill_at: Some(2),
    };
    let reaching = ReachingNothing { inner: &killer };
    let recorder = PurposeRecording {
        inner: &reaching,
        purposes: RefCell::new(Vec::new()),
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_on(
            &fixture,
            &Reading::new(&thirty_five_model()),
            &recorder,
            &nonces,
            None,
        )
    }));
    assert!(crashed.is_err(), "the build was killed");

    let run = only_run(&fixture);
    run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &recorder,
        &nonces,
        Some(&run),
    )
    .expect("the resume decides the completed check as the base does");
    let purposes = recorder.purposes.borrow().clone();
    assert!(purposes.len() > 2, "{purposes:?}");
    assert_eq!(purposes, vec![Purpose::Base; purposes.len()]);
}

#[test]
fn a_symbolic_link_in_the_target_is_refused_with_its_path() {
    let fixture = Fixture::new(&[]);
    std::os::unix::fs::symlink("README.md", fixture.repo.join("link.md")).expect("symlink");
    git(&fixture.repo, &["add", "-A"]);
    git(
        &fixture.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "link"],
    );
    let revision = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let model = FakeModel::new();
    let nonces = CounterNonce::default();
    let error = build(&BuildInput {
        revision: &revision,
        ..fixture.input(&model, &Runner::default(), &nonces)
    })
    .expect_err("a target with a symbolic link is refused");
    match error {
        BuildError::UnsupportedEntry { path, kind } => {
            assert_eq!(path, "link.md");
            assert!(kind.contains("symbolic link"), "{kind}");
        }
        other => panic!("expected an unsupported entry, got {other}"),
    }
}

/// The index file of a run, which a test rewrites to forge an entry.
fn index_path(fixture: &Fixture, run: &RecordId) -> PathBuf {
    fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("runs")
        .join(run.as_str())
        .join("index.jsonl")
}

/// Forges the completed entry of kind `kind` in a run's index: its line is rewritten to name a fresh log, which is the
/// stored log after `edit`. Returns the line that was rewritten, counting from 1.
fn forge_line(
    fixture: &Fixture,
    run: &RecordId,
    kind: &str,
    edit: impl FnOnce(&mut Value),
) -> usize {
    let path = index_path(fixture, run);
    let text = fs::read_to_string(&path).expect("index");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let position = lines
        .iter()
        .position(|line| line.contains(&format!("\"kind\":\"{kind}\"")))
        .expect("the killed run completed an entry of that kind");
    let mut entry: Value = serde_json::from_str(&lines[position]).expect("an index line");
    let digest = Digest::from_hex(entry["log"].as_str().expect("a log")).expect("digest");
    let mut stored: Value =
        serde_json::from_slice(&fixture.store.get_log(&digest).expect("the stored log"))
            .expect("a check log");
    edit(&mut stored);
    let forged = serde_json_canonicalizer::to_vec(&stored).expect("canonical");
    let forged_digest = fixture.store.put_log(&forged).expect("a fresh log");
    entry["log"] = json!(forged_digest.to_string());
    lines[position] = serde_json_canonicalizer::to_string(&entry).expect("canonical line");
    fs::write(&path, lines.join("\n") + "\n").expect("rewrite the index");
    position + 1
}

/// A killed build whose one completed check is forged, then resumed: the resume is refused, and the refusal names the
/// forged line.
fn resume_after_forging(edit: impl FnOnce(&mut Value)) -> (usize, Result<BuildReport, BuildError>) {
    // The 35-obligation fixture asks more than one check, so the second check run is killed after the first completed.
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let killer = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: Some(2),
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_on(
            &fixture,
            &Reading::new(&thirty_five_model()),
            &killer,
            &nonces,
            None,
        )
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run = only_run(&fixture);
    let line = forge_line(&fixture, &run, "check", edit);
    let resumer = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: None,
    };
    let resumed = run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &resumer,
        &nonces,
        Some(&run),
    );
    (line, resumed)
}

#[test]
fn a_forged_index_line_naming_a_result_of_another_identifier_is_refused_with_its_line() {
    let (line, resumed) = resume_after_forging(|stored| {
        stored["result"]["id"] = json!("res-9999");
    });
    match resumed {
        Err(BuildError::Index {
            line: named,
            reason,
        }) => {
            assert_eq!(named, line, "the refusal names the forged line");
            assert!(reason.contains("does not match"), "{reason}");
        }
        other => panic!("expected an index refusal, got {other:?}"),
    }
}

#[test]
fn a_forged_index_line_naming_a_log_of_another_check_is_refused_with_its_line() {
    let (line, resumed) = resume_after_forging(|stored| {
        stored["check"] = json!("chk-9999");
    });
    match resumed {
        Err(BuildError::Index {
            line: named,
            reason,
        }) => {
            assert_eq!(named, line, "the refusal names the forged line");
            assert!(reason.contains("not the log of check"), "{reason}");
        }
        other => panic!("expected an index refusal, got {other:?}"),
    }
}

/// A stub runner for the search. The stub of kind `survivor` lets every check's body pass, and every other kind kills it.
/// With `silent`, no stub runs.
struct Stubs {
    inner: Runner,
    survivor: Option<StubKind>,
    silent: bool,
    unreached: bool,
    kill_at: Option<usize>,
    runs: Cell<usize>,
}

impl Stubs {
    fn new(survivor: Option<StubKind>) -> Self {
        Self {
            inner: Runner::default(),
            survivor,
            silent: false,
            unreached: false,
            kill_at: None,
            runs: Cell::new(0),
        }
    }
}

impl CheckRunner for Stubs {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.inner.run_check(snapshot, check, inputs)
    }

    fn run_stub(
        &self,
        _snapshot: &Snapshot,
        _check: &hypertrial_contracts::Check,
        stub: &Stub,
    ) -> Result<StubOutcome, CheckRunError> {
        let number = self.runs.get() + 1;
        self.runs.set(number);
        if self.kill_at == Some(number) {
            panic!("the build was killed during stub run {number}");
        }
        if self.silent {
            return Err(CheckRunError {
                reason: "the harness did not start".to_owned(),
                unavailable: false,
            });
        }
        // The harness's `stub_owner` refuses a name that is not public, so an `__init__` stub is not applicable (O75).
        if stub.subject.as_str().rsplit('.').next() == Some("__init__") {
            return Ok(StubOutcome::NotApplicable {
                reason: "__init__ is not a public name, so no trace can call it".to_owned(),
            });
        }
        Ok(if self.unreached {
            StubOutcome::NotReached
        } else if self.survivor == Some(stub.kind) {
            StubOutcome::Survives
        } else {
            StubOutcome::Killed
        })
    }
}

/// Runs the build with the search on or off, over the given ports.
fn run_searching(
    fixture: &Fixture,
    models: &dyn ModelCalls,
    checks: &dyn CheckRunner,
    nonces: &dyn NonceSource,
    resume: Option<&RecordId>,
    search: Search,
) -> Result<BuildReport, BuildError> {
    build(&BuildInput {
        repo: &fixture.repo,
        revision: &fixture.revision,
        package: PACKAGE,
        scratch: &fixture.scratch,
        store: &fixture.store,
        state: &fixture.state,
        target: TARGET,
        resume,
        max_cost: Cost::from_micro_dollars(5_000_000),
        models,
        checks,
        nonces,
        search,
    })
}

/// The verdict the search gave one implementation, by name.
fn verdict_of<'a>(report: &'a BuildReport, implementation: &str) -> &'a str {
    report
        .search
        .outcomes
        .iter()
        .find(|entry| entry.implementation == implementation)
        .map(|entry| entry.verdict.as_str())
        .unwrap_or_else(|| panic!("no verdict for {implementation}"))
}

const ENQUEUE_SUBJECT: &str = "waiting_queue.WaitingQueue.enqueue";
const CLASS_SUBJECT: &str = "waiting_queue.WaitingQueue";

#[test]
fn the_search_judges_each_kind_against_its_subject_and_raises_the_stated_survivor() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &happy_model(),
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    assert_eq!(
        report.model_cost.to_string(),
        "0.037000",
        "the search costs no model spend"
    );
    assert_eq!(
        report.search.status,
        Some(SearchStatus::Ran { runs: 5 }),
        "five kinds for the enqueue claim; the class's claim has no accepted check, so it is not searched (O75, shape 4)"
    );
    assert_eq!(stubs.runs.get(), 5);
    assert_eq!(
        report.search.outcomes.len(),
        10,
        "one verdict per implementation, for both claims"
    );
    assert_eq!(
        verdict_of(&report, &format!("empty@{ENQUEUE_SUBJECT}")),
        "survives"
    );
    assert_eq!(
        verdict_of(&report, &format!("constant@{ENQUEUE_SUBJECT}")),
        "fails"
    );
    assert_eq!(
        verdict_of(&report, &format!("empty@{CLASS_SUBJECT}")),
        "inconclusive",
        "the class's claim is not searched, since none of its obligations is asked (O75, shape 4)"
    );
    let class = report
        .search
        .outcomes
        .iter()
        .find(|entry| entry.implementation == format!("empty@{CLASS_SUBJECT}"))
        .expect("the class verdict");
    assert_eq!(class.reasons, vec![InconclusiveReason::CannotBeSearched]);
    assert_eq!(
        report.search.survivors.len(),
        1,
        "{:?}",
        report.search.survivors
    );
    assert_eq!(
        report.search.survivors[0].implementation,
        format!("empty@{ENQUEUE_SUBJECT}"),
        "the inferred claim's survivor is not raised: V2-004"
    );
    let object = report.search.object.expect("the search object");
    let bytes = fixture
        .store
        .get_search(&object)
        .expect("the object reads back");
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["format"], "hypertrial-search/1");
    assert_eq!(value["stubs"].as_array().map(Vec::len), Some(5));
    assert_verifies(fixture);
}

#[test]
fn a_search_over_its_cap_is_skipped_and_says_how_many_runs_it_would_make() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &happy_model(),
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 4 },
    )
    .expect("build");
    assert_eq!(
        report.search.status,
        Some(SearchStatus::Skipped { planned: 5, cap: 4 })
    );
    assert_eq!(stubs.runs.get(), 0, "no stub runs");
    assert!(report.search.outcomes.is_empty());
    assert!(report.gaps.is_empty(), "a skipped search raises no gap");
    assert_eq!(report.search.object, None);
    assert_eq!(report.model_cost.to_string(), "0.037000");
}

#[test]
fn a_search_skipped_for_its_cap_reads_back_the_report_it_returned() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &happy_model(),
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 4 },
    )
    .expect("build");
    assert_eq!(report.missing_claims, Some(StageStatus::Skipped));
    let returned = EngineReport::from_build(&report)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_eq!(
        stored_report(&fixture.store, &fixture.revision()).expect("stored"),
        returned,
        "the skipped search and its skipped missing claims read back"
    );
}

#[test]
fn a_search_turned_off_runs_no_stub() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &happy_model(),
        &stubs,
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(report.search.status, Some(SearchStatus::Off));
    assert_eq!(stubs.runs.get(), 0);
    assert!(report.search.survivors.is_empty());
}

#[test]
fn a_stub_that_does_not_run_leaves_its_claims_inconclusive_and_raises_nothing() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs {
        silent: true,
        ..Stubs::new(None)
    };
    let report = run_searching(
        &fixture,
        &happy_model(),
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");
    assert_eq!(
        stubs.runs.get(),
        5,
        "every stub run of the enqueue claim is asked for"
    );
    assert!(
        report
            .search
            .outcomes
            .iter()
            .all(|entry| entry.verdict == "inconclusive"),
        "{:?}",
        report.search.outcomes
    );
    assert!(report.search.survivors.is_empty());
    assert!(
        report
            .rejected
            .iter()
            .all(|item| item.reason.starts_with("not checkable: ")),
        "a stub that does not run is not a refusal: {:?}",
        report.rejected
    );
}

#[test]
fn a_search_killed_mid_way_resumes_the_rest_to_the_same_search_object() {
    let uninterrupted = Fixture::new(&[]);
    let clean = Stubs::new(Some(StubKind::Empty));
    let expected = run_searching(
        &uninterrupted,
        &happy_model(),
        &clean,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let killer = Stubs {
        kill_at: Some(3),
        ..Stubs::new(Some(StubKind::Empty))
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_searching(
            &fixture,
            &happy_model(),
            &killer,
            &nonces,
            None,
            Search::On { max_stub_runs: 10 },
        )
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run = only_run(&fixture);
    let resumer = Stubs::new(Some(StubKind::Empty));
    let resumed = run_searching(
        &fixture,
        &happy_model(),
        &resumer,
        &nonces,
        Some(&run),
        Search::On { max_stub_runs: 10 },
    )
    .expect("resumed");
    assert_eq!(
        resumer.runs.get(),
        3,
        "the two completed stub runs are restored, and the begun one and the two after it run again"
    );
    assert_eq!(resumed.search.object, expected.search.object);
    assert_eq!(resumed.search.outcomes, expected.search.outcomes);
    assert_eq!(resumed.network, expected.network);
}

/// Rewrites the outcome of the first completed stub line of a run to `outcome`, and returns that line's number. A stub
/// outcome has no log, so the line itself is the record.
fn forge_stub_outcome(fixture: &Fixture, run: &RecordId, outcome: &str) -> usize {
    let path = index_path(fixture, run);
    let text = fs::read_to_string(&path).expect("index");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let position = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"stub\""))
        .expect("the killed run completed a stub run");
    let mut entry: Value = serde_json::from_str(&lines[position]).expect("an index line");
    entry["outcome"] = json!(outcome);
    lines[position] = serde_json_canonicalizer::to_string(&entry).expect("canonical line");
    fs::write(&path, lines.join("\n") + "\n").expect("rewrite the index");
    position + 1
}

#[test]
fn a_stub_line_with_an_unknown_outcome_is_refused_with_its_line() {
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let killer = Stubs {
        kill_at: Some(2),
        ..Stubs::new(Some(StubKind::Empty))
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_searching(
            &fixture,
            &happy_model(),
            &killer,
            &nonces,
            None,
            Search::On { max_stub_runs: 10 },
        )
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run = only_run(&fixture);
    let line = forge_stub_outcome(&fixture, &run, "maybe");
    let resumer = Stubs::new(Some(StubKind::Empty));
    match run_searching(
        &fixture,
        &happy_model(),
        &resumer,
        &nonces,
        Some(&run),
        Search::On { max_stub_runs: 10 },
    ) {
        Err(BuildError::Index { line: named, .. }) => assert_eq!(named, line),
        other => panic!("expected an index refusal, got {other:?}"),
    }
}

#[test]
fn a_changed_search_object_is_a_fault_in_verify() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &happy_model(),
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");
    let object = report.search.object.expect("the search object");
    let hex = object.to_string();
    let path = fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("search")
        .join(&hex[..2])
        .join(format!("{hex}.json"));
    assert!(path.is_file(), "the search object is stored under search/");
    let Fixture { store, state, .. } = fixture;
    drop(store);
    fs::write(&path, b"{\"format\":\"forged\"}").expect("tamper");
    let verdict = open_read_only_after_release(&state).verify();
    assert!(!verdict.ok(), "a changed search object is a fault");
    assert!(
        verdict
            .faults
            .iter()
            .any(|fault| fault.path.contains("search/")),
        "{:?}",
        verdict.faults
    );
}

/// A missing claim about `subject`, citing the README sentence the stated claim cites.
fn missing_reply(subject: &str, guarantee: &str) -> Value {
    json!({"claims": [{
        "subject": subject,
        "condition": "the queue is full",
        "guarantee": guarantee,
        "citations": [{
            "path": "README.md",
            "start": 3,
            "end": 3,
            "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
        }],
        "assumptions": [],
    }]})
}

const NOT_STORED: &str = "the item is not stored when the queue is full";

#[test]
fn a_survivor_yields_one_gap_and_one_proposed_claim() {
    let fixture = Fixture::new(&[]);
    let model = happy_model();
    model.script(
        "missing-claim",
        ok(
            "call-missing",
            4_000,
            missing_reply(ENQUEUE_SUBJECT, NOT_STORED),
        ),
    );
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &model,
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    assert_eq!(report.stopped, None);
    assert_eq!(report.gaps.len(), 1, "{:?}", report.gaps);
    assert_eq!(
        report.gaps[0].implementation,
        format!("empty@{ENQUEUE_SUBJECT}")
    );
    assert_eq!(report.gaps[0].proposed.len(), 1);
    assert_eq!(report.claims.proposed, 1);
    assert_eq!(report.model_cost.to_string(), "0.041000");
    assert_eq!(
        report.calls.attempted, 8,
        "the stages' calls, one of them a checks call, and the missing-claim call"
    );
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("the network loads");
    match network.get(&report.gaps[0].proposed[0]) {
        Some(Record::Claim(claim)) => {
            assert_eq!(claim.status(), ClaimStatus::Proposed);
            assert_eq!(claim.subject().as_str(), ENQUEUE_SUBJECT);
            assert_eq!(claim.basis(), Basis::Stated);
        }
        other => panic!("expected the proposed claim, got {other:?}"),
    }
    assert_verifies(fixture);
}

#[test]
fn a_missing_claim_about_another_subject_is_refused_and_the_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let model = happy_model();
    // The first reply names another symbol, so it is refused and repaired. The repair names the survivor's subject.
    model.script(
        "missing-claim",
        ok(
            "call-missing",
            4_000,
            missing_reply(CLASS_SUBJECT, NOT_STORED),
        ),
    );
    model.script(
        "missing-claim",
        ok(
            "call-repair",
            4_000,
            missing_reply(ENQUEUE_SUBJECT, NOT_STORED),
        ),
    );
    let stubs = Stubs::new(Some(StubKind::Empty));
    let report = run_searching(
        &fixture,
        &model,
        &stubs,
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    let refused = rejected_in(&report, "missing-claim");
    // The repair names the survivor's subject, which makes it another claim: the first reply's claim is not its repair, so
    // it is recorded with its first-reply reason.
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(report.gaps.len(), 1);
    assert_eq!(
        report.gaps[0].proposed.len(),
        1,
        "the repaired claim is proposed"
    );
    assert_eq!(report.claims.proposed, 1);
    // The repair names another subject, so the first reply's refusal is recorded and counted.
    assert_eq!(report.claims.refused, 1, "{:?}", report.rejected);
    assert_eq!(report.calls.attempted, 9, "the repair is a second call");
}

#[test]
fn a_refused_missing_claim_call_stops_the_stage_and_a_resume_asks_again_to_the_same_network() {
    let clean_fixture = Fixture::new(&[]);
    let clean_model = happy_model();
    clean_model.script(
        "missing-claim",
        ok(
            "call-missing",
            4_000,
            missing_reply(ENQUEUE_SUBJECT, NOT_STORED),
        ),
    );
    let expected = run_searching(
        &clean_fixture,
        &clean_model,
        &Stubs::new(Some(StubKind::Empty)),
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let refusing = happy_model();
    refusing.script(
        "missing-claim",
        Err(ModelCallError::Refused {
            call: RecordId::new("call-run-0001-8").expect("call"),
            charged: Cost::from_micro_dollars(1_000),
        }),
    );
    let stopped = run_searching(
        &fixture,
        &refusing,
        &Stubs::new(Some(StubKind::Empty)),
        &nonces,
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("the refusal is a stop, not an error");
    assert_eq!(
        stopped.stopped.as_ref().map(|stop| stop.stage.as_str()),
        Some("missing-claim")
    );
    assert_eq!(stopped.network, None);

    let run = only_run(&fixture);
    let resuming = happy_model();
    resuming.script(
        "missing-claim",
        ok(
            "call-missing",
            4_000,
            missing_reply(ENQUEUE_SUBJECT, NOT_STORED),
        ),
    );
    let resumed = run_searching(
        &fixture,
        &resuming,
        &Stubs::new(Some(StubKind::Empty)),
        &nonces,
        Some(&run),
        Search::On { max_stub_runs: 10 },
    )
    .expect("resumed");
    assert_eq!(resumed.stopped, None);
    // A resumed call takes a new call identifier, which the proposed claim's provenance holds (open decision O28), so the
    // digests of the two networks differ. Their records do not.
    assert_eq!(resumed.gaps, expected.gaps);
    assert_eq!(resumed.claims, expected.claims);
    assert_eq!(resumed.search.object, expected.search.object);
    assert_eq!(
        resumed.model_cost.to_string(),
        "0.042000",
        "the refused attempt is charged once, and the answer once"
    );
}

#[test]
fn a_stated_claim_that_derives_no_obligation_is_listed_as_suspected() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok(
            "call-obligations",
            6_000,
            json!({"obligations": [
                {"claim": 2, "subject": "waiting_queue.WaitingQueue", "condition": "an item is enqueued", "guarantee": "the size is at most the capacity"},
            ]}),
        ),
    );
    model.script(
        "obligations",
        ok("call-rederive", 1_000, json!({"obligations": []})),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    model.script(
        "checks",
        ok(
            "call-checks",
            5_000,
            json!({"inexpressible": [], "checks": [check_item(1, capacity_body(), capacity_control(), capacity_witness())]}),
        ),
    );
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    assert_eq!(report.stopped, None);
    assert_eq!(report.obligations.uncovered, vec!["clm-0001".to_owned()]);
    assert_eq!(report.suspected.len(), 1, "{:?}", report.suspected);
    assert_eq!(report.suspected[0].claims[0].as_str(), "clm-0001");
    assert!(report.suspected[0].reasons[0].contains("derives no obligation"));
    assert_eq!(
        report.claims.observed, 2,
        "the claim without an obligation is not corroborated, and the class's claim is not corroborated: its obligation is not asked (O75, shape 4)"
    );
    assert_eq!(report.claims.corroborated, 0);
}

#[test]
fn two_stated_claims_citing_different_documents_are_judged_as_sources_disagree() {
    let fixture = Fixture::new(&[(
        "CHANGELOG.md",
        "# Changelog\n\nThe queue keeps the new item when it is full.\n",
    )]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [
                stated_reply()["claims"][0].clone(),
                {
                    "subject": "waiting_queue.WaitingQueue.enqueue",
                    "condition": "the queue is full",
                    "guarantee": "enqueue keeps the new item",
                    "citations": [{
                        "path": "CHANGELOG.md",
                        "start": 3,
                        "end": 3,
                        "quote": "The queue keeps the new item when it is full.",
                    }],
                    "assumptions": [],
                },
            ]}),
        ),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    model.script(
        "obligations",
        ok("call-derive-1", 1_000, json!({"obligations": []})),
    );
    model.script(
        "obligations",
        ok("call-derive-2", 1_000, json!({"obligations": []})),
    );
    model.script(
        "obligations",
        ok("call-rederive-1", 1_000, json!({"obligations": []})),
    );
    model.script(
        "obligations",
        ok("call-rederive-2", 1_000, json!({"obligations": []})),
    );
    model.script(
        "sources-disagree",
        ok(
            "call-disagree",
            2_000,
            json!({
                "disagree": true,
                "statement": "should a full queue keep or reject the new item",
                // The first passage is of the file of the first claim in the candidate, clm-0001, which cites CHANGELOG.md.
                "first": {
                    "path": "CHANGELOG.md",
                    "start": 3,
                    "end": 3,
                    "quote": "The queue keeps the new item when it is full.",
                },
                "second": {
                    "path": "README.md",
                    "start": 3,
                    "end": 3,
                    "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
                },
            }),
        ),
    );
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");

    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let disagreements: Vec<&Suspected> = report
        .suspected
        .iter()
        .filter(|item| item.sources.len() == 2)
        .collect();
    assert_eq!(disagreements.len(), 1, "{:?}", report.suspected);
    assert_eq!(
        disagreements[0].sources,
        vec!["CHANGELOG.md".to_owned(), "README.md".to_owned()]
    );
    assert_eq!(disagreements[0].claims.len(), 2);
    assert_eq!(
        disagreements[0].question,
        "should a full queue keep or reject the new item"
    );
    assert_eq!(report.calls.failed, 0);
    assert_verifies(fixture);
}

#[test]
fn a_refused_item_is_recorded_under_rejected_and_a_changed_record_is_a_fault() {
    let fixture = Fixture::new(&[]);
    let model = happy_model();
    model.script(
        "missing-claim",
        ok(
            "call-missing",
            4_000,
            missing_reply(CLASS_SUBJECT, NOT_STORED),
        ),
    );
    model.script(
        "missing-claim",
        ok(
            "call-repair",
            4_000,
            missing_reply(CLASS_SUBJECT, NOT_STORED),
        ),
    );
    let report = run_searching(
        &fixture,
        &model,
        &Stubs::new(Some(StubKind::Empty)),
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");

    let refused: Vec<_> = report
        .rejected
        .iter()
        .filter(|item| item.stage == "missing-claim")
        .collect();
    assert_eq!(refused.len(), 1, "{:?}", report.rejected);
    let hex = refused[0]
        .record
        .clone()
        .expect("the refusal names its record");
    let path = fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("rejected")
        .join(&hex[..2])
        .join(format!("{hex}.json"));
    let bytes = fs::read(&path).expect("the record is stored under rejected/");
    let value: Value = serde_json::from_slice(&bytes).expect("the record is JSON");
    assert_eq!(value["format"], "hypertrial-rejected/1");
    assert_eq!(value["stage"], "missing-claim");
    assert_eq!(value["item"], refused[0].item);
    assert_eq!(value["reason"], refused[0].reason);
    let mut keys: Vec<&str> = value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["format", "item", "reason", "reply", "stage"]);
    assert_eq!(
        value["reply"].as_str().map(str::len),
        Some(64),
        "a digest of the reply"
    );
    let text = String::from_utf8(bytes.clone()).expect("UTF-8");
    assert!(!text.contains("call-"), "the record names no call: {text}");

    let Fixture { store, state, .. } = fixture;
    drop(store);
    assert!(open_read_only_after_release(&state).verify().ok());
    fs::write(&path, b"{\"format\":\"forged\"}").expect("tamper");
    let verdict = open_read_only_after_release(&state).verify();
    assert!(!verdict.ok(), "a changed rejected record is a fault");
    assert!(
        verdict
            .faults
            .iter()
            .any(|fault| fault.path.contains("rejected/")),
        "{:?}",
        verdict.faults
    );
}

#[test]
fn the_engine_report_of_a_build_has_the_same_bytes_when_its_completed_run_is_resumed() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let resumed = run_on(
        &fixture,
        &FakeModel::new(),
        &Runner::default(),
        &CounterNonce::default(),
        Some(&first.run),
    )
    .expect("resumed");

    let report = EngineReport::from_build(&first).expect("report");
    let bytes = report.canonical_json().expect("canonical");
    assert_eq!(
        bytes,
        EngineReport::from_build(&resumed)
            .expect("report")
            .canonical_json()
            .expect("canonical"),
        "a resumed completed run gives the loop's report"
    );
    let value: Value = serde_json::from_slice(&bytes).expect("JSON");
    let mut keys: Vec<&str> = value
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "environment",
            "error",
            "findings",
            "format",
            "gaps",
            "identity",
            "limits",
            "missing_claims",
            "network",
            "revision",
            "run",
            "search",
            "sources_disagree",
            "spent_usd",
            "suspected",
        ]
    );
    assert_eq!(value["format"], "hypertrial-engine-report/1");
    assert_eq!(value["spent_usd"], "0.037000");
    assert_eq!(value["error"], Value::Null);
    assert_eq!(
        value["limits"].as_array().map(Vec::len),
        Some(3),
        "the inherent limits"
    );
    assert_eq!(value["identity"], Value::Null, "a build has no identity");
}

// End to end: the build path, offline, from an empty store to the engine report.

/// The scripted build with the search on, and a missing claim for the implementation that survives it.
fn search_model() -> FakeModel {
    let model = happy_model();
    model.script(
        "missing-claim",
        ok(
            "call-missing",
            4_000,
            missing_reply(ENQUEUE_SUBJECT, NOT_STORED),
        ),
    );
    model
}

/// The scripted build of two stated claims that cite different documents, so that Sources Disagree asks once.
fn sources_fixture() -> Fixture {
    Fixture::new(&[(
        "CHANGELOG.md",
        "# Changelog\n\nThe queue keeps the new item when it is full.\n",
    )])
}

fn sources_model() -> FakeModel {
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [
                stated_reply()["claims"][0].clone(),
                {
                    "subject": "waiting_queue.WaitingQueue.enqueue",
                    "condition": "the queue is full",
                    "guarantee": "enqueue keeps the new item",
                    "citations": [{
                        "path": "CHANGELOG.md",
                        "start": 3,
                        "end": 3,
                        "quote": "The queue keeps the new item when it is full.",
                    }],
                    "assumptions": [],
                },
            ]}),
        ),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in [
        "call-derive-1",
        "call-derive-2",
        "call-rederive-1",
        "call-rederive-2",
    ] {
        model.script("obligations", ok(call, 1_000, json!({"obligations": []})));
    }
    model.script(
        "sources-disagree",
        ok(
            "call-disagree",
            2_000,
            json!({
                "disagree": true,
                "statement": "should a full queue keep or reject the new item",
                "first": {
                    "path": "CHANGELOG.md",
                    "start": 3,
                    "end": 3,
                    "quote": "The queue keeps the new item when it is full.",
                },
                "second": {
                    "path": "README.md",
                    "start": 3,
                    "end": 3,
                    "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
                },
            }),
        ),
    );
    model
}

/// A model that crashes when it is asked for a call of `stage`, before the call is sent, as a process killed there would.
struct CrashAt<'m> {
    inner: &'m FakeModel,
    stage: &'static str,
}

impl ModelCalls for CrashAt<'_> {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        self.inner.worst_case(request)
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        assert!(
            request.stage.as_str() != self.stage,
            "crash at {}",
            self.stage
        );
        self.inner.call(request)
    }
}

/// The micro-dollars the run's journal charged, summed over its transfers.
fn journal_spent(fixture: &Fixture, run: &RecordId) -> u64 {
    fixture
        .store
        .run_dir(run)
        .expect("run directory")
        .journal_entries()
        .expect("journal")
        .iter()
        .map(|entry| match entry {
            JournalEntry::Transfer { charged, .. } => charged.micro_dollars(),
            _ => 0,
        })
        .sum()
}

fn search_build(
    fixture: &Fixture,
    model: &dyn ModelCalls,
    checks: &dyn CheckRunner,
    resume: Option<&RecordId>,
) -> Result<BuildReport, BuildError> {
    run_searching(
        fixture,
        model,
        checks,
        &CounterNonce::default(),
        resume,
        Search::On { max_stub_runs: 10 },
    )
}

#[test]
fn end_to_end_build_matches_the_golden_report_and_is_identical_in_a_fresh_store() {
    let first = Fixture::new(&[]);
    let report = search_build(
        &first,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        None,
    )
    .expect("build");
    let bytes = EngineReport::from_build(&report)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_eq!(
        bytes,
        include_bytes!("fixtures/build/golden/engine_report.json").as_slice(),
        "the golden report"
    );
    assert_eq!(
        journal_spent(&first, &report.run),
        report.model_cost.micro_dollars(),
        "the budget is the sum of the journal's transfers"
    );

    let second = Fixture::new(&[]);
    let again = search_build(
        &second,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        None,
    )
    .expect("build");
    assert_eq!(
        EngineReport::from_build(&again)
            .expect("report")
            .canonical_json()
            .expect("canonical"),
        bytes,
        "two fresh builds give the same bytes"
    );
    assert_eq!(again.network, report.network);
    assert_verifies(first);
    assert_verifies(second);
}

#[test]
fn end_to_end_a_crash_inside_the_search_resumes_to_the_same_network() {
    let uninterrupted = Fixture::new(&[]);
    let expected = search_build(
        &uninterrupted,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        None,
    )
    .expect("build");

    let fixture = Fixture::new(&[]);
    let killer = Stubs {
        kill_at: Some(3),
        ..Stubs::new(Some(StubKind::Empty))
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        search_build(&fixture, &search_model(), &killer, None)
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run = only_run(&fixture);
    let resumed = search_build(
        &fixture,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        Some(&run),
    )
    .expect("resumed");
    assert_eq!(resumed.network, expected.network, "the same network");
    assert_eq!(resumed.gaps, expected.gaps);
    assert_eq!(resumed.search.object, expected.search.object);
    assert_verifies(fixture);
    assert_verifies(uninterrupted);
}

#[test]
fn a_crash_during_sources_disagree_holds_the_unresolved_charge() {
    let uninterrupted = sources_fixture();
    let expected = run_searching(
        &uninterrupted,
        &sources_model(),
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(
        expected.suspected.len(),
        1,
        "the disagreement; the missing-claim stage, which lists the claims without an obligation, is off under --no-search"
    );

    let fixture = sources_fixture();
    let model = sources_model();
    let nonces = CounterNonce::default();
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_searching(
            &fixture,
            &CrashAt {
                inner: &model,
                stage: "sources-disagree",
            },
            &Runner::default(),
            &nonces,
            None,
            Search::Off,
        )
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run = only_run(&fixture);
    let calls = model.requests().len();
    let resumed = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &nonces,
        Some(&run),
        Search::Off,
    )
    .expect("the resume reports the unresolved call");
    assert!(
        resumed.network.is_none(),
        "a partial run must not publish a network"
    );
    let stopped = resumed
        .stopped
        .expect("the unresolved charge holds the run");
    assert_eq!(stopped.stage, "sources-disagree");
    assert!(stopped.reason.contains("unresolved charge"), "{stopped:?}");
    assert_eq!(
        model.requests().len(),
        calls,
        "the interrupted call is never repeated"
    );
    assert_verifies(fixture);
    assert_verifies(uninterrupted);
}

#[test]
fn a_stub_the_body_never_reaches_leaves_its_claims_inconclusive_and_raises_nothing() {
    let fixture = Fixture::new(&[]);
    let stubs = Stubs {
        unreached: true,
        ..Stubs::new(Some(StubKind::Empty))
    };
    let report = search_build(&fixture, &search_model(), &stubs, None).expect("build");

    assert_eq!(report.stopped, None);
    assert_eq!(
        stubs.runs.get(),
        5,
        "every stub of the enqueue claim still runs"
    );
    assert!(
        report.search.survivors.is_empty(),
        "{:?}",
        report.search.survivors
    );
    assert!(report.gaps.is_empty());
    assert_eq!(report.claims.proposed, 0);
    assert!(
        report
            .search
            .outcomes
            .iter()
            .all(|entry| entry.verdict == "inconclusive"),
        "{:?}",
        report.search.outcomes
    );
    assert_verifies(fixture);
}

/// A runner that passes each check's inputs on to the runner it wraps, and keeps the subjects of each run in order.
struct Recording<'r> {
    inner: &'r dyn CheckRunner,
    subjects: RefCell<Vec<(String, Vec<Symbol>)>>,
}

impl CheckRunner for Recording<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.subjects
            .borrow_mut()
            .push((check.common.id.as_str().to_owned(), inputs.subjects.clone()));
        self.inner.run_check(snapshot, check, inputs)
    }
}

#[test]
fn each_check_is_run_with_the_subject_of_the_claim_it_discharges() {
    let fixture = Fixture::new(&[]);
    let recording = Recording {
        inner: &Runner::default(),
        subjects: RefCell::new(Vec::new()),
    };
    run_searching(
        &fixture,
        &happy_model(),
        &recording,
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    let seen = recording.subjects.borrow();
    let subject = |check: &str| {
        seen.iter()
            .find(|(id, _)| id == check)
            .map(|(_, subjects)| {
                subjects
                    .iter()
                    .map(|s| s.as_str().to_owned())
                    .collect::<Vec<_>>()
            })
            .expect("the check ran")
    };
    // Only the enqueue claim's check is asked: the class's obligation is not asked (O75, shape 4), so no class check runs.
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(subject("chk-0001"), vec![ENQUEUE_SUBJECT.to_owned()]);
    assert_verifies(fixture);
}

/// A runner that is unavailable at the `at`th check run, and at every run after it, as a runner that went down would be.
struct Outage<'r> {
    inner: &'r dyn CheckRunner,
    at: usize,
    runs: Cell<usize>,
}

impl CheckRunner for Outage<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let number = self.runs.get() + 1;
        self.runs.set(number);
        if number >= self.at {
            return Err(CheckRunError::unavailable("the harness is down"));
        }
        self.inner.run_check(snapshot, check, inputs)
    }
}

#[test]
fn an_unavailable_runner_at_the_first_or_last_check_stops_the_build_and_a_resume_reaches_the_same_network()
 {
    // The 35-obligation fixture asks 20 checks (O75), so the outage is at the first and at the last of them.
    let uninterrupted = Fixture::new(&[]);
    let expected = run_on(
        &uninterrupted,
        &Reading::new(&thirty_five_model()),
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    for at in [1, 20] {
        let fixture = Fixture::new(&[]);
        let nonces = CounterNonce::default();
        let inner = Runner::default();
        let outage = Outage {
            inner: &inner,
            at,
            runs: Cell::new(0),
        };
        let stopped = run_on(
            &fixture,
            &Reading::new(&thirty_five_model()),
            &outage,
            &nonces,
            None,
        )
        .expect("a stop is a report, not an error");
        let stop = stopped.stopped.clone().expect("the build stopped");
        assert_eq!(stop.stage, "execute");
        assert!(stop.reason.contains("unavailable"), "{}", stop.reason);
        assert_eq!(stopped.network, None, "no network at check {at}");
        assert_eq!(
            fixture.store.head(&fixture.revision()).expect("head"),
            None,
            "no head moved at check {at}"
        );
        let stopped_run = stopped.run.clone();
        let resumed = run_on(
            &fixture,
            &Reading::new(&thirty_five_model()),
            &Runner::default(),
            &nonces,
            Some(&stopped_run),
        )
        .expect("resumed");
        assert_eq!(resumed.stopped, None, "the resume completes at check {at}");
        assert_eq!(
            resumed.network, expected.network,
            "the same network as an uninterrupted build, after an outage at check {at}"
        );
        assert_verifies(fixture);
    }
    assert_verifies(uninterrupted);
}

#[test]
fn a_claim_that_cites_one_source_twice_is_built_and_resumes_to_the_same_network() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    let mut reply = stated_reply();
    let citation = reply["claims"][0]["citations"][0].clone();
    reply["claims"][0]["citations"] = json!([citation.clone(), citation]);
    model.script("claims-stated", ok("call-stated", 10_000, reply));
    happy_rest(&model);
    let first = run(&fixture, &model, &Runner::default()).expect("the build completes");
    assert_eq!(first.stopped, None);
    let resumed = run_on(
        &fixture,
        &FakeModel::new(),
        &Runner::default(),
        &CounterNonce::default(),
        Some(&first.run),
    )
    .expect("the completed build resumes");
    assert_eq!(resumed.network, first.network);
    assert_verifies(fixture);
}

/// Removes the first transfer from a run's journal, as a run killed after a reply was indexed and before it was settled
/// would leave the journal.
fn drop_first_transfer(fixture: &Fixture, run: &RecordId) {
    let path = fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("runs")
        .join(run.as_str())
        .join("journal.jsonl");
    let text = fs::read_to_string(&path).expect("journal");
    let mut lines: Vec<&str> = text.lines().collect();
    let position = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"transfer\""))
        .expect("a transfer");
    lines.remove(position);
    fs::write(&path, lines.join("\n") + "\n").expect("rewrite the journal");
}

#[test]
fn a_reply_whose_transfer_was_not_written_is_charged_once_at_its_recorded_cost_on_resume() {
    let refused = json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item and leaves the size unchanged",
        "citations": [readme_citation(3, 3, "a quote that is not in the file")],
        "assumptions": [],
    }]});
    let clean = Fixture::new(&[]);
    let clean_model = FakeModel::new();
    clean_model.set_worst_case(Cost::from_micro_dollars(50_000));
    clean_model.script("claims-stated", ok("call-refused", 10_000, refused.clone()));
    clean_model.script("claims-stated", ok("call-repaired", 10_000, stated_reply()));
    happy_rest(&clean_model);
    let uninterrupted = run(&clean, &clean_model, &Runner::default()).expect("build");
    assert_eq!(uninterrupted.stopped, None);

    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.set_worst_case(Cost::from_micro_dollars(50_000));
    first.script("claims-stated", ok("call-refused", 10_000, refused));
    first.script(
        "claims-stated",
        Err(ModelCallError::Failed {
            call: RecordId::new("call-repaired").expect("call id"),
            charged: Cost::from_micro_dollars(0),
            reason: "the provider was overloaded",
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a stop is a report");
    assert!(stopped.stopped.is_some(), "the repaired call failed");
    drop_first_transfer(&fixture, &stopped.run);

    let second = FakeModel::new();
    second.script("claims-stated", ok("call-again", 10_000, stated_reply()));
    happy_rest(&second);
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");
    assert_eq!(resumed.stopped, None);
    assert_eq!(
        resumed.model_cost, uninterrupted.model_cost,
        "the replayed reply is charged its recorded cost, not its worst case"
    );
    assert_verifies(fixture);
}

const CHANGELOG: &str = "# Changelog\n\nThe queue keeps the new item when it is full.\n";
const CHANGELOG_LINE: &str = "The queue keeps the new item when it is full.";

/// A build whose two stated claims cite two different files, README.md and CHANGELOG.md, so one Sources Disagree pair is
/// asked. Its replies are scripted up to Sources Disagree, which the caller scripts.
fn two_files() -> (Fixture, FakeModel) {
    let fixture = Fixture::new(&[("CHANGELOG.md", CHANGELOG)]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [
                stated_reply()["claims"][0].clone(),
                {
                    "subject": "waiting_queue.WaitingQueue.enqueue",
                    "condition": "the queue is full",
                    "guarantee": "enqueue keeps the new item",
                    "citations": [{
                        "path": "CHANGELOG.md",
                        "start": 3,
                        "end": 3,
                        "quote": CHANGELOG_LINE,
                    }],
                    "assumptions": [],
                },
            ]}),
        ),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in [
        "call-derive-1",
        "call-derive-2",
        "call-rederive-1",
        "call-rederive-2",
    ] {
        model.script("obligations", ok(call, 1_000, json!({"obligations": []})));
    }
    (fixture, model)
}

/// A Sources Disagree reply that judges the pair to disagree, with the given passages.
fn disagreement(first: Value, second: Value) -> Value {
    json!({
        "disagree": true,
        "statement": "should a full queue keep or reject the new item",
        "first": first,
        "second": second,
    })
}

fn changelog_passage(quote: &str) -> Value {
    json!({"path": "CHANGELOG.md", "start": 3, "end": 3, "quote": quote})
}

fn readme_passage() -> Value {
    json!({
        "path": "README.md",
        "start": 3,
        "end": 3,
        "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
    })
}

#[test]
fn a_sources_disagree_passage_whose_quote_is_not_in_its_file_is_refused_twice_and_the_build_completes()
 {
    let (fixture, model) = two_files();
    let bad = disagreement(
        changelog_passage("The queue drops the new item when it is full."),
        readme_passage(),
    );
    model.script(
        "sources-disagree",
        ok("call-disagree-1", 2_000, bad.clone()),
    );
    model.script("sources-disagree", ok("call-disagree-2", 2_000, bad));
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let refused = refusals_in(&report, "sources-disagree");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("pair clm-"), "{refused:?}");
    assert!(
        refused[0].contains("does not occur in CHANGELOG.md lines 3-3"),
        "{refused:?}"
    );
    assert!(
        report.suspected.iter().all(|item| item.sources.len() != 2),
        "the refused pair produces no suspected item: {:?}",
        report.suspected
    );
    let requests = model.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.stage.as_str() == "sources-disagree")
            .count(),
        2,
        "one repair"
    );
    assert_verifies(fixture);
}

#[test]
fn a_sources_disagree_passage_that_the_repair_fixes_is_judged() {
    let (fixture, model) = two_files();
    model.script(
        "sources-disagree",
        ok(
            "call-disagree-1",
            2_000,
            disagreement(
                changelog_passage("The queue drops the new item when it is full."),
                readme_passage(),
            ),
        ),
    );
    model.script(
        "sources-disagree",
        ok(
            "call-disagree-2",
            2_000,
            disagreement(changelog_passage(CHANGELOG_LINE), readme_passage()),
        ),
    );
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert!(refusals_in(&report, "sources-disagree").is_empty());
    assert_eq!(
        report
            .suspected
            .iter()
            .filter(|item| item.sources.len() == 2)
            .count(),
        1,
        "{:?}",
        report.suspected
    );
    assert_verifies(fixture);
}

#[test]
fn a_sources_disagree_shape_fault_refused_twice_stops_the_stage() {
    let (fixture, model) = two_files();
    let malformed = json!({
        "disagree": "yes",
        "statement": "should a full queue keep or reject the new item",
        "first": changelog_passage(CHANGELOG_LINE),
        "second": readme_passage(),
    });
    model.script(
        "sources-disagree",
        ok("call-disagree-1", 2_000, malformed.clone()),
    );
    model.script("sources-disagree", ok("call-disagree-2", 2_000, malformed));
    let stopped = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "sources-disagree");
    assert!(stop.reason.contains("still malformed"), "{}", stop.reason);
    assert_eq!(stopped.network, None);
}

#[test]
fn a_sources_disagree_passage_on_line_zero_refuses_only_its_pair() {
    // The schema no longer bounds a line at 1, so line 0 reaches the validator, which refuses the pair and not the stage.
    let (fixture, model) = two_files();
    let line_zero = disagreement(
        json!({"path": "CHANGELOG.md", "start": 0, "end": 3, "quote": CHANGELOG_LINE}),
        readme_passage(),
    );
    model.script(
        "sources-disagree",
        ok("call-disagree-1", 2_000, line_zero.clone()),
    );
    model.script("sources-disagree", ok("call-disagree-2", 2_000, line_zero));
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let refused = refusals_in(&report, "sources-disagree");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("pair clm-"), "{refused:?}");
    assert!(
        report.suspected.iter().all(|item| item.sources.len() != 2),
        "{:?}",
        report.suspected
    );
    assert_verifies(fixture);
}

#[test]
fn a_sources_disagree_statement_ending_in_a_question_mark_refuses_only_its_pair() {
    // A statement is one sentence with no final punctuation, so a question mark is a text fault of the pair.
    let (fixture, model) = two_files();
    let question = json!({
        "disagree": true,
        "statement": "should a full queue keep or reject the new item?",
        "first": changelog_passage(CHANGELOG_LINE),
        "second": readme_passage(),
    });
    model.script(
        "sources-disagree",
        ok("call-disagree-1", 2_000, question.clone()),
    );
    model.script("sources-disagree", ok("call-disagree-2", 2_000, question));
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let refused = refusals_in(&report, "sources-disagree");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("pair clm-"), "{refused:?}");
    assert!(
        report.suspected.iter().all(|item| item.sources.len() != 2),
        "{:?}",
        report.suspected
    );
    assert_verifies(fixture);
}

#[test]
fn two_stated_claims_citing_one_file_are_not_sent_to_sources_disagree() {
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated",
            10_000,
            json!({"claims": [
                stated_reply()["claims"][0].clone(),
                {
                    "subject": "waiting_queue.WaitingQueue.enqueue",
                    "condition": "the queue is full",
                    "guarantee": "enqueue keeps the new item",
                    "citations": [readme_citation(1, 1, "# waiting-queue")],
                    "assumptions": [],
                },
            ]}),
        ),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
    for call in [
        "call-derive-1",
        "call-derive-2",
        "call-rederive-1",
        "call-rederive-2",
    ] {
        model.script("obligations", ok(call, 1_000, json!({"obligations": []})));
    }
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "no call is made for the pair");
    assert!(
        model
            .requests()
            .iter()
            .all(|request| request.stage.as_str() != "sources-disagree"),
        "two passages of one file are not a disagreement between sources"
    );
}

#[test]
fn an_outage_requires_resume_instead_of_starting_a_second_build() {
    let fixture = Fixture::new(&[]);
    let inner = Runner::default();
    let outage = Outage {
        inner: &inner,
        at: 2,
        runs: Cell::new(0),
    };
    let older = run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &outage,
        &CounterNonce::default(),
        None,
    )
    .expect("a stop is a report");
    assert!(older.stopped.is_some(), "the older run stopped");

    let before = tree_bytes(&fixture.state);
    let model = happy_model();
    let error =
        run(&fixture, &model, &Runner::default()).expect_err("a fresh duplicate is refused");
    assert!(error.to_string().contains(older.run.as_str()), "{error}");
    assert!(error.to_string().contains("resume"), "{error}");
    assert!(model.requests().is_empty(), "no additional request is sent");
    assert_eq!(
        tree_bytes(&fixture.state),
        before,
        "the refused build changes no state"
    );
    assert_eq!(fixture.store.head(&fixture.revision()).expect("head"), None);

    assert_verifies(fixture);
}

/// A runner that reaches none of the subjects it is asked about, whatever its own run reached.
struct Blind<'r> {
    inner: &'r dyn CheckRunner,
}

impl CheckRunner for Blind<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let mut outcome = self.inner.run_check(snapshot, check, inputs)?;
        outcome.result.coverage =
            Coverage::new(CoverageDegree::Sampled, Vec::new(), Vec::new()).expect("coverage");
        Ok(outcome)
    }
}

#[test]
fn a_runner_that_reaches_none_of_the_subjects_corroborates_nothing() {
    let fixture = Fixture::new(&[]);
    let inner = Runner::default();
    let report = run_on(
        &fixture,
        &happy_model(),
        &Blind { inner: &inner },
        &CounterNonce::default(),
        None,
    )
    .expect("a refusal is a report");
    assert_eq!(report.claims.corroborated, 0, "no claim is corroborated");
    assert!(report.checks.errored > 0, "each check is refused");
    assert_verifies(fixture);
}

#[test]
fn no_search_skips_the_search_and_the_missing_claims_and_still_runs_sources_disagree() {
    let fixture = sources_fixture();
    let model = sources_model();
    let report = run_searching(
        &fixture,
        &model,
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::Off,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(report.search.status, Some(SearchStatus::Off));
    assert!(
        report.search.outcomes.is_empty(),
        "the search made no verdicts"
    );
    assert_eq!(report.missing_claims, Some(StageStatus::Off));
    assert_eq!(report.sources_disagree, Some(StageStatus::Ran));
    assert!(
        model
            .requests()
            .iter()
            .all(|request| request.stage.as_str() != "missing-claim"),
        "the missing-claim stage makes no call under --no-search"
    );
    assert!(
        model
            .requests()
            .iter()
            .any(|request| request.stage.as_str() == "sources-disagree"),
        "Sources Disagree runs under --no-search"
    );
    assert_eq!(report.suspected.len(), 1, "{:?}", report.suspected);
    assert_verifies(fixture);
}

#[test]
fn a_resume_with_another_search_setting_is_refused_and_writes_nothing() {
    let fixture = Fixture::new(&[]);
    let first = run_searching(
        &fixture,
        &search_model(),
        &Runner::default(),
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");
    assert_eq!(first.stopped, None);
    let head = fixture.store.head(&fixture.revision()).expect("head");
    let error = run_searching(
        &fixture,
        &search_model(),
        &Runner::default(),
        &CounterNonce::default(),
        Some(&first.run),
        Search::Off,
    )
    .expect_err("the resume is refused");
    assert!(
        matches!(&error, BuildError::Input(reason) if reason.contains("was started with search on:10")),
        "got {error}"
    );
    assert_eq!(fixture.store.head(&fixture.revision()).expect("head"), head);
    assert_verifies(fixture);
}

/// A runner whose every check fails its body. A check of a stated claim is kept as a failing check, which the search does
/// not run; a check of an inferred claim is refused.
struct Failing<'r> {
    inner: &'r dyn CheckRunner,
}

impl CheckRunner for Failing<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let mut outcome = self.inner.run_check(snapshot, check, inputs)?;
        outcome.result.outcome = RunOutcome::Failed;
        Ok(outcome)
    }
}

#[test]
fn a_failing_check_is_inconclusive_for_every_implementation_and_raises_no_gap() {
    let fixture = Fixture::new(&[]);
    let inner = Runner::default();
    let report = run_searching(
        &fixture,
        &search_model(),
        &Failing { inner: &inner },
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert!(
        !report.search.outcomes.is_empty(),
        "every claim has verdicts"
    );
    let mut stated = false;
    for entry in &report.search.outcomes {
        assert_eq!(entry.verdict, "inconclusive", "{}", entry.implementation);
        // The class's claim is not searched, since none of its obligations is asked (O75, shape 4).
        if entry.implementation.ends_with(CLASS_SUBJECT) {
            assert_eq!(
                entry.reasons,
                [InconclusiveReason::CannotBeSearched],
                "{}",
                entry.implementation
            );
            continue;
        }
        assert!(
            entry.reasons.iter().all(|reason| matches!(
                reason,
                InconclusiveReason::NoCheck | InconclusiveReason::NormalNotCounting
            )),
            "{}: {:?}",
            entry.implementation,
            entry.reasons
        );
        stated |= entry.reasons == [InconclusiveReason::NormalNotCounting];
    }
    assert!(stated, "the stated claim's failing check does not count");
    assert!(
        report.gaps.is_empty(),
        "an inconclusive verdict is not a gap"
    );
    assert_verifies(fixture);
}

/// A runner whose stub runs are unavailable from the `at`th one on, as a harness that went down during the search would be.
struct StubOutage<'r> {
    inner: &'r dyn CheckRunner,
    at: usize,
    runs: Cell<usize>,
}

impl CheckRunner for StubOutage<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.inner.run_check(snapshot, check, inputs)
    }

    fn run_stub(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        stub: &Stub,
    ) -> Result<StubOutcome, CheckRunError> {
        let number = self.runs.get() + 1;
        self.runs.set(number);
        if number >= self.at {
            return Err(CheckRunError::unavailable("the harness is down"));
        }
        self.inner.run_stub(snapshot, check, stub)
    }
}

#[test]
fn an_unavailable_runner_during_the_search_stops_it_and_a_resume_reaches_the_same_search() {
    let search = Search::On { max_stub_runs: 10 };
    let uninterrupted = Fixture::new(&[]);
    let expected = run_searching(
        &uninterrupted,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        &CounterNonce::default(),
        None,
        search,
    )
    .expect("build");
    assert_eq!(expected.stopped, None);

    let fixture = Fixture::new(&[]);
    let inner = Stubs::new(Some(StubKind::Empty));
    let outage = StubOutage {
        inner: &inner,
        at: 3,
        runs: Cell::new(0),
    };
    let stopped = run_searching(
        &fixture,
        &search_model(),
        &outage,
        &CounterNonce::default(),
        None,
        search,
    )
    .expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("the search stopped");
    assert_eq!(stop.stage, "search");
    assert!(stop.reason.contains("unavailable"), "{}", stop.reason);
    assert_eq!(stopped.network, None);
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        None,
        "no head moved"
    );

    let resumed = run_searching(
        &fixture,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        &CounterNonce::default(),
        Some(&stopped.run),
        search,
    )
    .expect("resumed");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.search.object, expected.search.object);
    assert_eq!(resumed.search.outcomes, expected.search.outcomes);
    assert_verifies(fixture);
    assert_verifies(uninterrupted);
}

/// The file that holds the head of the fixture's revision.
fn head_file(fixture: &Fixture) -> PathBuf {
    fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("revisions")
        .join(&fixture.revision)
        .join("HEAD")
}

#[test]
fn a_run_stopped_after_its_head_moved_finishes_at_the_head_on_resume() {
    let uninterrupted = Fixture::new(&[]);
    let expected = run(&uninterrupted, &happy_model(), &Runner::default()).expect("build");

    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    // A crash after HEAD moved and before the run's complete entry leaves every file as it was, but no complete entry.
    remove_first_line(&fixture, &first.run, "complete");
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        first.network
    );

    let resumed = run_with(
        &fixture,
        &happy_model(),
        &Runner::default(),
        Some(&first.run),
    )
    .expect("the resume finishes at the head");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.network, expected.network);
    assert_eq!(resumed.network, first.network);

    let before = tree_bytes(&fixture.state);
    let again = run_with(
        &fixture,
        &happy_model(),
        &Runner::default(),
        Some(&first.run),
    )
    .expect("a second resume");
    assert_eq!(again.network, first.network);
    assert_eq!(
        tree_bytes(&fixture.state),
        before,
        "a second resume writes nothing"
    );
    assert_verifies(fixture);
}

#[test]
fn a_run_stopped_after_its_head_moved_is_refused_when_the_head_names_another_network() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    remove_first_line(&fixture, &first.run, "complete");
    // The head names a network this run does not make. The refusal is at commit, after the replay, and the replay
    // writes nothing here, because every record and log of the run is already stored.
    fs::write(head_file(&fixture), "0".repeat(64)).expect("the head is rewritten");

    let before = tree_bytes(&fixture.state);
    let error = run_with(
        &fixture,
        &happy_model(),
        &Runner::default(),
        Some(&first.run),
    )
    .expect_err("the resume is refused");
    assert!(
        matches!(
            error,
            BuildError::HeadMoved {
                network: Some(_),
                ..
            }
        ),
        "got {error}"
    );
    assert_eq!(
        tree_bytes(&fixture.state),
        before,
        "the refused resume leaves the whole store as it was"
    );
}

/// Removes the first index line of `kind` from a run's index, and returns the 1-based line that was removed.
fn remove_first_line(fixture: &Fixture, run: &RecordId, kind: &str) -> usize {
    let path = index_path(fixture, run);
    let text = fs::read_to_string(&path).expect("index");
    let mut lines: Vec<&str> = text.lines().collect();
    let position = lines
        .iter()
        .position(|line| line.contains(&format!("\"kind\":\"{kind}\"")))
        .expect("a line of that kind");
    lines.remove(position);
    fs::write(&path, lines.join("\n") + "\n").expect("rewrite the index");
    position + 1
}

#[test]
fn a_forged_errored_line_without_its_begun_entry_is_refused_with_its_line() {
    let fixture = Fixture::new(&[]);
    let model = model_with_checks(&happy_checks());
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::Error)]);
    let first = run(&fixture, &model, &runner).expect("build");
    assert_eq!(first.checks.errored, 1);
    remove_first_line(&fixture, &first.run, "check_begun");
    let check_line = fs::read_to_string(index_path(&fixture, &first.run))
        .expect("index")
        .lines()
        .position(|line| line.contains("\"kind\":\"check\""))
        .expect("a check line")
        + 1;

    let error = run_with(&fixture, &model, &runner, Some(&first.run))
        .expect_err("the errored check's line has no begun entry, so it is refused");
    assert!(
        matches!(
            &error,
            BuildError::Index { line, reason }
                if *line == check_line && reason.contains("not the refusal of an errored run")
        ),
        "got {error}"
    );
}

#[test]
fn a_fresh_build_over_a_head_is_refused_and_the_head_stays() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let head = fixture.store.head(&fixture.revision()).expect("head");
    assert_eq!(head, first.network);

    // A fresh build is refused before it allocates a run, so the store is byte-identical: no run directory, counter or log.
    let before = tree_bytes(&fixture.state);
    let error =
        run(&fixture, &happy_model(), &Runner::default()).expect_err("a second build is refused");
    assert!(
        matches!(error, BuildError::HeadMoved { network: None, .. }),
        "got {error}"
    );
    assert_eq!(
        tree_bytes(&fixture.state),
        before,
        "the refused build leaves the whole store as it was"
    );
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        head,
        "the head is not moved"
    );
    assert_verifies(fixture);
}

#[test]
fn the_build_report_states_the_engine_limits_and_no_other() {
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let engine: Vec<String> = hypertrial_orchestration::report::LIMITS
        .iter()
        .map(|limit| (*limit).to_owned())
        .collect();
    assert_eq!(report.limits, engine);
    assert_verifies(fixture);
}

/// The path of a log in the fixture's store.
fn log_path(fixture: &Fixture, digest: &Digest) -> PathBuf {
    let hex = digest.to_string();
    fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("logs")
        .join(&hex[..2])
        .join(format!("{hex}.log"))
}

/// The index lines of the fixture's one run, and the path of the index.
fn index_of(fixture: &Fixture) -> (PathBuf, Vec<String>) {
    let path = run_journal(fixture, &only_run(fixture)).with_file_name("index.jsonl");
    let text = fs::read_to_string(&path).expect("index");
    (path, text.lines().map(str::to_owned).collect())
}

/// Writes the index lines back, each on its own line.
fn write_index(path: &Path, lines: &[String]) {
    let mut text = lines.join("\n");
    text.push('\n');
    fs::write(path, text).expect("index written");
}

#[test]
fn a_completed_build_writes_a_run_manifest_that_verifies() {
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let network = report.network.expect("network");
    let manifest = fixture
        .store
        .run_manifest_of(&network)
        .expect("read")
        .expect("the completed run has a manifest");
    assert_eq!(manifest.run, report.run);
    assert_eq!(manifest.revision, fixture.revision());
    assert_eq!(manifest.network, network);
    assert_eq!(manifest.spent, report.model_cost);
    assert_eq!(manifest.calls.attempted, report.calls.attempted);
    assert_eq!(manifest.calls.billed, report.calls.billed);
    assert_eq!(manifest.calls.failed, report.calls.failed);
    assert_eq!(manifest.package.as_str(), PACKAGE);
    assert_eq!(manifest.search, "off");
    assert_eq!(manifest.status["missing_claims"], json!("off"));
    assert_eq!(manifest.status["sources_disagree"], json!("ran"));
    assert_eq!(manifest.models.len(), 1);
    assert_eq!(manifest.models[0].as_str(), "claude-haiku-5-5");
    assert_eq!(
        manifest.harness_sha256,
        Digest::of_bytes(b"harness"),
        "the harness of the port's environment"
    );
    let report_faults = fixture.store.verify().faults;
    assert!(report_faults.is_empty(), "{report_faults:?}");
    assert_verifies(fixture);
}

#[test]
fn a_completed_run_whose_manifest_is_removed_is_a_fault() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (_, lines) = index_of(&fixture);
    let complete: Value = serde_json::from_str(lines.last().expect("a last line")).expect("json");
    let manifest = complete["manifest"].as_str().expect("manifest").to_owned();
    fs::remove_file(log_path(
        &fixture,
        &Digest::from_hex(&manifest).expect("hex"),
    ))
    .expect("manifest removed");
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.path.contains(&manifest)),
        "{verified:?}"
    );
}

#[test]
fn a_completed_entry_with_no_manifest_is_a_fault() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (path, mut lines) = index_of(&fixture);
    let mut complete: Value = serde_json::from_str(&lines.pop().expect("line")).expect("json");
    complete.as_object_mut().expect("object").remove("manifest");
    lines.push(complete.to_string());
    write_index(&path, &lines);
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(
        verified.faults.iter().any(|fault| fault.reason
            == "a completed run has no run manifest, or its digest is not a digest"),
        "{verified:?}"
    );
}

#[test]
fn a_manifest_whose_spend_is_not_the_journal_sum_is_a_fault() {
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let network = report.network.expect("network");
    let mut manifest = fixture
        .store
        .run_manifest_of(&network)
        .expect("read")
        .expect("manifest");
    manifest.spent = Cost::from_micro_dollars(1);
    let stored = fixture.store.put_run_manifest(&manifest).expect("stored");
    let (path, mut lines) = index_of(&fixture);
    let mut complete: Value = serde_json::from_str(&lines.pop().expect("line")).expect("json");
    complete["manifest"] = json!(stored.to_string());
    lines.push(complete.to_string());
    write_index(&path, &lines);
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason.contains("not the sum of the run's journal")),
        "{verified:?}"
    );
}

#[test]
fn a_crash_before_the_complete_entry_resumes_to_a_complete_run_with_its_manifest() {
    let mut fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let run_id = first.run.clone();
    // The crash: the manifest is stored and the complete entry is not appended.
    let (path, mut lines) = index_of(&fixture);
    lines.pop();
    write_index(&path, &lines);
    drop(fixture.store);
    let verified = open_read_only_after_release(&fixture.state).verify();
    assert!(verified.faults.is_empty(), "{verified:?}");
    fixture.store = writer_after_release(&fixture.state);
    let resumed = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect("the resume completes");
    assert_eq!(resumed.network, first.network);
    assert!(
        fixture
            .store
            .run_manifest_of(&first.network.expect("network"))
            .expect("read")
            .is_some(),
        "the resumed run has its manifest"
    );
    assert_verifies(fixture);
}

#[test]
fn a_stopped_build_writes_no_manifest() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(0),
        }),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("a budget stop is a report");
    assert!(report.stopped.is_some());
    let (_, lines) = index_of(&fixture);
    assert!(
        !lines.iter().any(|line| line.contains("\"complete\"")),
        "{lines:?}"
    );
    assert_verifies(fixture);
}

#[test]
fn the_stored_report_of_a_completed_build_is_the_engine_report_the_build_returned() {
    let searching = Fixture::new(&[]);
    let report = search_build(
        &searching,
        &search_model(),
        &Stubs::new(Some(StubKind::Empty)),
        None,
    )
    .expect("build");
    let returned = EngineReport::from_build(&report).expect("report");
    let recorded = Environment {
        harness_sha256: Digest::of_bytes(b"harness"),
        image_id: "image-test".to_owned(),
    };
    assert_eq!(
        returned.environment,
        Some(recorded.clone()),
        "the run's environment"
    );
    let returned = returned.canonical_json().expect("canonical");
    let stored = stored_report(&searching.store, &searching.revision()).expect("stored");
    assert_eq!(stored, returned, "the search is on");

    let plain = Fixture::new(&[]);
    let report = run(&plain, &happy_model(), &Runner::default()).expect("build");
    let returned = EngineReport::from_build(&report).expect("report");
    assert_eq!(
        returned.environment,
        Some(recorded),
        "the run's environment"
    );
    let returned = returned.canonical_json().expect("canonical");
    assert_eq!(
        stored_report(&plain.store, &plain.revision()).expect("stored"),
        returned,
        "the search is off"
    );
    assert_verifies(plain);
    assert_verifies(searching);
}

#[test]
fn a_build_head_whose_network_is_not_stored_is_a_fault_not_a_missing_report() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let network = fixture
        .store
        .head(&fixture.revision())
        .expect("head")
        .expect("a head");
    let hex = network.to_string();
    let file = fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("networks")
        .join(format!("{hex}.json"));
    fs::remove_file(&file).expect("network removed");
    assert!(
        matches!(
            stored_report(&fixture.store, &fixture.revision()),
            Err(StoreError::Missing { .. })
        ),
        "a head whose network is not stored is a store fault, not a report that is not yet there"
    );
}

/// Appends one line to a run's index, in canonical JSON, after the lines it has.
fn append_index_line(fixture: &Fixture, run: &RecordId, line: &Value) {
    let path = index_path(fixture, run);
    let mut text = fs::read_to_string(&path).expect("index");
    text.push_str(&serde_json_canonicalizer::to_string(line).expect("canonical line"));
    text.push('\n');
    fs::write(&path, text).expect("rewrite the index");
}

#[test]
fn a_stage_line_that_names_its_records_makes_them_referenced_and_a_missing_one_is_a_fault() {
    // A stage line may name the records it wrote, as a check line does. A record that a line names is not a notice, and a
    // record that no line names is one. A line that names a record the store does not hold is a fault.
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let run_id = only_run(&fixture);
    let id = fixture.store.allocate_id(IdKind::Claim).expect("an id");
    let object = fixture
        .store
        .put_record(&common::claim(
            id.as_str(),
            "a stage named this object",
            Basis::Stated,
            1,
        ))
        .expect("object");
    let log = fixture.store.put_log(b"the log of a stage\n").expect("log");
    let is_notice = |report: &hypertrial_orchestration::store::StoreReport| {
        report
            .notices
            .iter()
            .any(|notice| notice.path.as_str().ends_with(&format!("{object}.json")))
    };
    assert!(is_notice(&fixture.store.verify()), "no line names it yet");

    append_index_line(
        &fixture,
        &run_id,
        &json!({
            "kind": "stage",
            "stage": "stage-that-names-records",
            "log": log.to_string(),
            "records": [object.to_string()],
        }),
    );
    let report = fixture.store.verify();
    assert!(report.ok(), "{report:?}");
    assert!(!is_notice(&report), "{:?}", report.notices);

    append_index_line(
        &fixture,
        &run_id,
        &json!({
            "kind": "stage",
            "stage": "stage-that-names-a-missing-record",
            "log": log.to_string(),
            "records": [Digest::of_bytes(b"a record the store does not hold").to_string()],
        }),
    );
    let report = fixture.store.verify();
    assert!(!report.ok(), "{report:?}");
}

#[test]
fn a_clean_build_has_no_notices_and_an_orphaned_log_or_object_is_one() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let report = fixture.store.verify();
    assert!(report.ok(), "{report:?}");
    assert!(report.notices.is_empty(), "{:?}", report.notices);

    // A log that no index and no result names is a notice, and so is an object that no network names.
    let orphan_log = fixture
        .store
        .put_log(b"nothing names this log\n")
        .expect("log");
    let id = fixture.store.allocate_id(IdKind::Claim).expect("an id");
    let orphan_object = fixture
        .store
        .put_record(&common::claim(
            id.as_str(),
            "nothing names this object",
            Basis::Stated,
            1,
        ))
        .expect("object");
    let report = fixture.store.verify();
    assert!(report.ok(), "{report:?}");
    let notices: Vec<&str> = report
        .notices
        .iter()
        .map(|notice| notice.path.as_str())
        .collect();
    assert!(
        notices
            .iter()
            .any(|path| path.ends_with(&format!("{orphan_log}.log"))),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|path| path.ends_with(&format!("{orphan_object}.json"))),
        "{notices:?}"
    );
    assert_eq!(report.notices.len(), 2, "{:?}", report.notices);
}

/// The digest a named field of the first index line of `kind` holds.
fn named_digest(lines: &[String], kind: &str, field: &str) -> Digest {
    lines
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).expect("an index line"))
        .find(|entry| {
            entry["kind"] == kind && entry.get(field).is_some_and(|value| !value.is_null())
        })
        .and_then(|entry| entry[field].as_str().map(str::to_owned))
        .map(|hex| Digest::from_hex(&hex).expect("a digest"))
        .unwrap_or_else(|| panic!("no {kind} line names {field}"))
}

/// The file of a record object, below the target.
fn record_file(fixture: &Fixture, digest: &Digest) -> PathBuf {
    let hex = digest.to_string();
    fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("objects")
        .join(&hex[..2])
        .join(format!("{hex}.json"))
}

#[test]
fn a_deleted_stage_log_that_the_index_names_is_a_fault() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (_, lines) = index_of(&fixture);
    let stage = named_digest(&lines, "stage", "log");
    fs::remove_file(log_path(&fixture, &stage)).expect("log removed");
    let report = fixture.store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path.contains(&stage.to_string())),
        "{report:?}"
    );
}

#[test]
fn a_deleted_check_outcome_log_that_the_index_names_is_a_fault() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (_, lines) = index_of(&fixture);
    let outcome = named_digest(&lines, "check", "outcome");
    fs::remove_file(log_path(&fixture, &outcome)).expect("log removed");
    let report = fixture.store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path.contains(&outcome.to_string())),
        "{report:?}"
    );
}

#[test]
fn a_deleted_record_that_a_check_wrote_before_its_entry_is_a_fault() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (_, lines) = index_of(&fixture);
    let record = lines
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).expect("an index line"))
        .filter(|entry| entry["kind"] == "check")
        .find_map(|entry| {
            entry["records"]
                .as_array()?
                .first()?
                .as_str()
                .map(str::to_owned)
        })
        .map(|hex| Digest::from_hex(&hex).expect("a digest"))
        .expect("a check line names a record");
    fs::remove_file(record_file(&fixture, &record)).expect("record removed");
    let report = fixture.store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path.contains(&record.to_string())),
        "{report:?}"
    );
}

#[test]
fn a_complete_entry_that_names_a_network_that_is_not_stored_is_a_fault() {
    let fixture = Fixture::new(&[]);
    run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (path, mut lines) = index_of(&fixture);
    let network = named_digest(&lines, "complete", "network").to_string();
    let index = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"complete\""))
        .expect("a complete line");
    lines[index] = lines[index].replace(&network, &"0".repeat(64));
    write_index(&path, &lines);
    let report = fixture.store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.reason == "the complete entry names a network that is not stored"),
        "{report:?}"
    );
}

/// A runner that reports another image than the one it runs in, as a resume under another container would.
struct Imaged<'r> {
    inner: &'r dyn CheckRunner,
    image: &'static str,
}

impl CheckRunner for Imaged<'_> {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            image_id: self.image.to_owned(),
            ..self.inner.environment()
        }
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.inner.run_check(snapshot, check, inputs)
    }
}

#[test]
fn the_run_records_its_environment_and_a_resume_under_another_is_refused() {
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let inner = Runner::default();
    let outage = Outage {
        inner: &inner,
        at: 2,
        runs: Cell::new(0),
    };
    let stopped = run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &outage,
        &nonces,
        None,
    )
    .expect("a stop");
    let (_, lines) = index_of(&fixture);
    let first = serde_json::from_str::<Value>(&lines[0]).expect("the run line");
    assert_eq!(first["kind"], "run");
    assert_eq!(first["environment"]["image"], "image-test");
    assert_eq!(
        first["environment"]["harness"],
        Digest::of_bytes(b"harness").to_string()
    );

    let other = Imaged {
        inner: &Runner::default(),
        image: "image-other",
    };
    let refused = run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &other,
        &CounterNonce::default(),
        Some(&stopped.run),
    );
    assert!(
        matches!(&refused, Err(BuildError::ResumeEnvironment { run, .. }) if *run == stopped.run),
        "{refused:?}"
    );
    assert_eq!(
        fixture.store.head(&fixture.revision()).expect("head"),
        None,
        "the refused resume wrote no head"
    );
    let resumed = run_on(
        &fixture,
        &happy_model(),
        &Runner::default(),
        &nonces,
        Some(&stopped.run),
    )
    .expect("the resume under the first environment");
    assert!(resumed.network.is_some());
    assert_verifies(fixture);
}

#[test]
fn a_run_stranded_after_its_head_moved_finishes_under_another_environment_when_it_only_replays() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    // The crash after HEAD moved: no complete entry. Every check and stub of the run is already in its index.
    remove_first_line(&fixture, &first.run, "complete");

    let other = Imaged {
        inner: &Runner::default(),
        image: "image-other",
    };
    let resumed = run_on(
        &fixture,
        &happy_model(),
        &other,
        &CounterNonce::default(),
        Some(&first.run),
    )
    .expect("a replay that runs no check finishes under another environment");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.network, first.network);
    // The replay ran under the runner's image, but the results are the run's: the report names the recorded environment.
    assert_eq!(
        first
            .environment
            .as_ref()
            .map(|environment| environment.image_id.as_str()),
        Some("image-test")
    );
    assert_eq!(resumed.environment, first.environment);
    assert_eq!(
        stored_report(&fixture.store, &fixture.revision()).expect("stored"),
        EngineReport::from_build(&resumed)
            .expect("report")
            .canonical_json()
            .expect("canonical"),
        "the stored report of the resumed build is its printed report"
    );
    assert_verifies(fixture);
}

#[test]
fn a_run_that_records_no_environment_is_refused_at_the_start_of_resume_and_writes_nothing() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    remove_first_line(&fixture, &first.run, "complete");
    // A run started before the environment was recorded: its `run` line names no environment.
    let (path, mut lines) = index_of(&fixture);
    let position = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"run\""))
        .expect("the run line");
    let mut line: Value = serde_json::from_str(&lines[position]).expect("the run line");
    line.as_object_mut()
        .expect("an object")
        .remove("environment");
    lines[position] = line.to_string();
    write_index(&path, &lines);

    let before = tree_bytes(&fixture.state);
    let refused = run_on(
        &fixture,
        &happy_model(),
        &Runner::default(),
        &CounterNonce::default(),
        Some(&first.run),
    );
    assert!(
        matches!(&refused, Err(BuildError::LegacyRun { run }) if *run == first.run),
        "{refused:?}"
    );
    assert_eq!(
        tree_bytes(&fixture.state),
        before,
        "the refused resume writes nothing: it is refused before any call, check or write"
    );
    let fresh = run(&fixture, &happy_model(), &Runner::default());
    assert!(
        matches!(fresh, Err(BuildError::HeadMoved { .. })),
        "the head that the legacy run moved is still in force, so a fresh build is refused"
    );
}

#[test]
fn an_outage_after_one_completed_check_leaves_no_notices() {
    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let inner = Runner::default();
    let outage = Outage {
        inner: &inner,
        at: 2,
        runs: Cell::new(0),
    };
    let stopped = run_on(
        &fixture,
        &Reading::new(&thirty_five_model()),
        &outage,
        &nonces,
        None,
    )
    .expect("a stop");
    assert!(stopped.stopped.is_some(), "the build stopped");
    let report = fixture.store.verify();
    assert!(report.ok(), "{report:?}");
    assert!(report.notices.is_empty(), "{:?}", report.notices);
}

#[test]
fn a_completed_build_with_a_refused_check_has_no_notices() {
    let fixture = Fixture::new(&[]);
    let runner = Runner::with(&[(ENQUEUE_STEPS, Plan::ControlPasses)]);
    let report = run(&fixture, &happy_model(), &runner).expect("build");
    assert!(report.network.is_some());
    assert!(report.checks.refused_control > 0, "{report:?}");
    let verified = fixture.store.verify();
    assert!(verified.ok(), "{verified:?}");
    assert!(verified.notices.is_empty(), "{:?}", verified.notices);
}

/// A build stopped at its budget after its first stage: its run is incomplete, and its index holds the stages and replies
/// that completed before the stop.
fn stopped_build(fixture: &Fixture) -> RecordId {
    let first = FakeModel::new();
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    first.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(10_000),
        }),
    );
    run(fixture, &first, &Runner::default())
        .expect("a budget stop is a report")
        .run
}

#[test]
fn an_index_line_that_is_complete_but_not_json_is_a_store_fault_on_resume() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let (_, lines) = index_of(&fixture);
    fixture
        .store
        .run_dir(&run_id)
        .expect("run dir")
        .append_index("not json at all")
        .expect("the line is appended");
    let resumed = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id));
    match resumed {
        Err(BuildError::Store(StoreError::Corrupt { path, reason })) => {
            assert!(path.ends_with("runs/run-0001/index.jsonl"), "{path:?}");
            assert_eq!(
                reason,
                format!(
                    "line {}: an index line is not a JSON object",
                    lines.len() + 1
                )
            );
        }
        other => panic!("expected a store fault at the index, got {other:?}"),
    }
}

#[test]
fn a_torn_last_line_of_the_index_is_removed_by_the_resume_and_reported() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let index = index_path(&fixture, &run_id);
    let mut bytes = fs::read(&index).expect("index");
    bytes.extend_from_slice(br#"{"kind":"reply","key":"torn"#);
    fs::write(&index, &bytes).expect("the torn line");

    let resumed = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect("the resume repairs the torn line and finishes");
    assert_eq!(resumed.stopped, None);
    assert!(resumed.network.is_some());
    assert_eq!(resumed.notices.len(), 1, "{:?}", resumed.notices);
    assert_eq!(resumed.notices[0].path, "runs/run-0001/index.jsonl");
    assert!(
        resumed.notices[0].reason.contains("removed"),
        "{:?}",
        resumed.notices
    );
    let repaired = fs::read_to_string(&index).expect("index");
    assert!(!repaired.contains("torn"), "the torn bytes are gone");
    assert!(repaired.ends_with('\n'));

    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(verified.faults.is_empty(), "{verified:?}");
    assert!(
        !verified
            .notices
            .iter()
            .any(|notice| notice.reason.contains("torn")),
        "{verified:?}"
    );
}

#[test]
fn a_torn_complete_entry_is_removed_by_the_resume_that_finishes_its_run() {
    let fixture = Fixture::new(&[]);
    let first = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let network = first.network.expect("network");
    let (path, lines) = index_of(&fixture);
    let last = lines.last().expect("a last line");
    assert!(last.contains("\"kind\":\"complete\""), "{last}");
    // The crash tore the complete entry after the head moved: its line is partial and has no newline.
    let mut text = lines[..lines.len() - 1].join("\n");
    text.push('\n');
    text.push_str(&last[..last.len() / 2]);
    fs::write(&path, text).expect("the torn complete entry");

    let resumed = run_with(
        &fixture,
        &happy_model(),
        &Runner::default(),
        Some(&first.run),
    )
    .expect("the resume finishes the run at its head");
    assert_eq!(resumed.network, Some(network));
    assert_eq!(resumed.notices.len(), 1, "{:?}", resumed.notices);
    assert!(
        fixture
            .store
            .run_manifest_of(&network)
            .expect("read")
            .is_some(),
        "the resumed run has its manifest"
    );
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(verified.faults.is_empty(), "{verified:?}");
}

#[test]
fn a_run_manifest_that_names_another_revision_than_its_networks_is_a_fault_in_verify() {
    let fixture = Fixture::new(&[]);
    let report = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let network = report.network.expect("network");
    let mut manifest = fixture
        .store
        .run_manifest_of(&network)
        .expect("read")
        .expect("manifest");
    manifest.revision = Revision::new(&"a".repeat(40)).expect("revision");
    let stored = fixture.store.put_run_manifest(&manifest).expect("stored");
    let (path, mut lines) = index_of(&fixture);
    let mut complete: Value = serde_json::from_str(&lines.pop().expect("line")).expect("json");
    complete["manifest"] = json!(stored.to_string());
    lines.push(complete.to_string());
    write_index(&path, &lines);
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason == "the run manifest names another revision than its network"),
        "{verified:?}"
    );
}

/// The calls of a run's journal, read strictly: the journal must have no torn line when this is called.
fn journal_of(fixture: &Fixture, run: &RecordId) -> Vec<JournalEntry> {
    fixture
        .store
        .run_dir(run)
        .expect("run dir")
        .journal_entries()
        .expect("the journal reads strictly")
}

/// What a run's journal charges in all: the transfers' charges, in micro-dollars.
fn journal_charged(entries: &[JournalEntry]) -> u64 {
    entries
        .iter()
        .map(|entry| match entry {
            JournalEntry::Transfer { charged, .. } => charged.micro_dollars(),
            _ => 0,
        })
        .sum()
}

#[test]
fn a_torn_first_line_of_the_run_is_refused_by_the_resume_and_nothing_is_written() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let index = index_path(&fixture, &run_id);
    let text = fs::read_to_string(&index).expect("index");
    let first = text.lines().next().expect("the run line");
    fs::write(&index, &first[..first.len() / 2]).expect("the torn first line");
    // The crash tore the first line before any call was made, so the journal holds no entry.
    fs::write(run_journal(&fixture, &run_id), b"").expect("the journal is empty");
    let before = fs::read(&index).expect("index");

    let refused = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect_err("a run with no first line cannot be resumed");
    assert!(
        matches!(&refused, BuildError::Unstarted { run } if *run == run_id),
        "{refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains("never recorded its first line")
            && message.contains("no call was made")
            && message.contains("start a new build"),
        "{message}"
    );
    assert_eq!(
        fs::read(&index).expect("index"),
        before,
        "nothing was removed"
    );
}

#[test]
fn a_torn_intent_at_the_journal_tail_is_removed_by_the_resume_and_costs_nothing() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let journal = run_journal(&fixture, &run_id);
    let mut bytes = fs::read(&journal).expect("journal");
    // The crash tore an intent before its call was sent: nothing was sent, so nothing is charged for it. Its call identifier
    // is one the run never issues, since the run now makes more calls than it did.
    bytes.extend_from_slice(
        br#"{"kind":"intent","call":"call-run-0001-99","stage":"claims-inferred","worst_case":"#,
    );
    fs::write(&journal, &bytes).expect("the torn intent");

    let resumed = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect("the resume removes the torn intent and finishes");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.notices.len(), 1, "{:?}", resumed.notices);
    assert_eq!(resumed.notices[0].path, "runs/run-0001/journal.jsonl");
    assert!(
        resumed.notices[0].reason.contains("removed"),
        "{:?}",
        resumed.notices
    );
    let entries = journal_of(&fixture, &run_id);
    assert!(
        !entries.iter().any(|entry| matches!(entry, JournalEntry::Intent { call, .. } if call.as_str() == "call-run-0001-99")),
        "the torn intent is not an entry"
    );
    assert_eq!(
        resumed.model_cost.micro_dollars(),
        journal_charged(&entries),
        "the spend is the journal's charges, with nothing for the torn intent"
    );
}

#[test]
fn a_torn_transfer_at_the_journal_tail_is_settled_at_the_recorded_cost_when_the_reply_is_replayed()
{
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let index = index_path(&fixture, &run_id);
    let (_, lines) = index_of(&fixture);
    let reply = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"reply\""))
        .expect("the reply line");
    let entries = journal_of(&fixture, &run_id);
    let (call, charged) = match &entries[1] {
        JournalEntry::Transfer { call, charged, .. } => (call.clone(), charged.micro_dollars()),
        other => panic!("the second entry is the transfer of the first call: {other:?}"),
    };
    assert!(matches!(&entries[0], JournalEntry::Intent { call: begun, .. } if *begun == call));
    // The reply is indexed, and the crash tore its transfer: the intent is unsettled until the reply is replayed.
    write_index(&index, &lines[..=reply]);
    let journal = run_journal(&fixture, &run_id);
    let kept = fs::read_to_string(&journal).expect("journal");
    let intent = kept.lines().next().expect("the intent line");
    let transfer = kept.lines().nth(1).expect("the transfer line");
    fs::write(
        &journal,
        format!("{intent}\n{}", &transfer[..transfer.len() / 2]),
    )
    .expect("tear");

    let resumed = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect("the resume replays the reply and finishes");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.notices.len(), 1, "{:?}", resumed.notices);
    assert_eq!(resumed.notices[0].path, "runs/run-0001/journal.jsonl");
    let entries = journal_of(&fixture, &run_id);
    let settled = entries.iter().find_map(|entry| match entry {
        JournalEntry::Transfer {
            call: ended,
            charged,
            ..
        } if *ended == call => Some(charged.micro_dollars()),
        _ => None,
    });
    assert_eq!(
        settled,
        Some(charged),
        "the call is settled at the reply's recorded cost"
    );
    assert_eq!(
        resumed.model_cost.micro_dollars(),
        journal_charged(&entries)
    );
}

#[test]
fn a_torn_reply_line_holds_without_repeating_the_call() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let index = index_path(&fixture, &run_id);
    let (_, lines) = index_of(&fixture);
    let reply = lines
        .iter()
        .position(|line| line.contains("\"kind\":\"reply\""))
        .expect("the reply line");
    let entries = journal_of(&fixture, &run_id);
    let (first_call, worst_case) = match &entries[0] {
        JournalEntry::Intent {
            call, worst_case, ..
        } => (call.clone(), worst_case.micro_dollars()),
        other => panic!("the first entry is an intent: {other:?}"),
    };
    // The crash tore the reply line before its transfer was written: only the intent of the call is in the journal.
    let mut torn = lines[reply].clone();
    torn.truncate(torn.len() / 2);
    fs::write(&index, format!("{}\n{torn}", lines[..reply].join("\n"))).expect("the torn reply");
    let journal = run_journal(&fixture, &run_id);
    let intent = fs::read_to_string(&journal)
        .expect("journal")
        .lines()
        .next()
        .expect("the intent line")
        .to_owned();
    fs::write(&journal, format!("{intent}\n")).expect("only the intent");

    let model = happy_model();
    let resumed = run_with(&fixture, &model, &Runner::default(), Some(&run_id))
        .expect("the resume reports its hold");
    let stopped = resumed.stopped.expect("an uncertain charge holds the run");
    assert_eq!(stopped.stage, "claims-stated");
    assert!(stopped.reason.contains("unresolved charge"), "{stopped:?}");
    assert!(model.requests().is_empty(), "no second call is sent");
    assert!(resumed.network.is_none());
    let entries = journal_of(&fixture, &run_id);
    assert_eq!(
        entries.len(),
        1,
        "the original intent remains the only entry"
    );
    assert!(
        matches!(&entries[0], JournalEntry::Intent { call, worst_case: cost, .. } if *call == first_call && cost.micro_dollars() == worst_case)
    );
}

#[test]
fn a_torn_failed_transfer_holds_before_any_further_call() {
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.set_worst_case(Cost::from_micro_dollars(5_000));
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    // The inferred call fails after a charge of 9,000, which is above its worst case of 5,000.
    first.script(
        "claims-inferred",
        Err(ModelCallError::Failed {
            call: RecordId::new("call-inferred").expect("call id"),
            charged: Cost::from_micro_dollars(9_000),
            reason: "the connection was reset or closed",
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a failure is a report");
    assert_eq!(
        stopped.stopped.as_ref().map(|stop| stop.stage.as_str()),
        Some("claims-inferred")
    );
    let run_id = stopped.run.clone();

    // The crash tore the failed transfer: only its intent is complete in the journal.
    let journal = run_journal(&fixture, &run_id);
    let text = fs::read_to_string(&journal).expect("journal");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    let torn = &lines[3][..lines[3].len() / 2];
    fs::write(
        &journal,
        format!("{}\n{}\n{}\n{torn}", lines[0], lines[1], lines[2]),
    )
    .expect("tear");

    let before = fs::read(&journal).expect("read torn journal");
    let model = happy_model();
    let resumed = run_with(&fixture, &model, &Runner::default(), Some(&run_id))
        .expect("the resume reports its hold");
    let stopped = resumed.stopped.expect("an uncertain charge holds the run");
    assert_eq!(stopped.stage, "claims-inferred");
    assert!(stopped.reason.contains("unresolved charge"), "{stopped:?}");
    assert!(model.requests().is_empty(), "no second call is sent");
    assert!(resumed.network.is_none());
    assert_eq!(
        fs::read(&journal).unwrap(),
        before,
        "the failed call remains unresolved"
    );
}

#[test]
fn a_resume_that_appends_nothing_leaves_a_torn_tail_in_place_and_prints_no_notice() {
    let fixture = Fixture::new(&[]);
    let finished = run(&fixture, &happy_model(), &Runner::default()).expect("build");
    let (path, _) = index_of(&fixture);
    let mut bytes = fs::read(&path).expect("index");
    bytes.extend_from_slice(br#"{"kind":"reply","key":"torn"#);
    fs::write(&path, &bytes).expect("the torn tail");

    let resumed = run_with(
        &fixture,
        &happy_model(),
        &Runner::default(),
        Some(&finished.run),
    )
    .expect("a completed run resumes without appending");
    assert_eq!(resumed.network, finished.network);
    assert!(resumed.notices.is_empty(), "{:?}", resumed.notices);
    assert_eq!(
        fs::read(&path).expect("index"),
        bytes,
        "the torn tail is removed by the next append, and this resume made none"
    );
}

#[test]
fn an_index_with_entries_and_no_run_line_is_a_store_fault_on_resume_not_an_unstarted_run() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let (path, _) = index_of(&fixture);
    fs::write(&path, "{\"kind\":\"void\",\"key\":\"x\"}\n").expect("the index without a run line");

    let refused = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect_err("an index with entries and no run line cannot be resumed");
    assert!(
        matches!(
            &refused,
            BuildError::Store(StoreError::Corrupt { reason, .. })
                if reason == "the index has entries and no run line"
        ),
        "{refused:?}"
    );
}

#[test]
fn build_resume_and_verify_refuse_the_same_index_lines() {
    let digest = "0".repeat(64);
    let complete = format!(r#"{{"kind":"complete","network":"{digest}"}}"#);
    let stage = format!(r#"{{"kind":"stage","stage":"zz","log":"{digest}"}}"#);
    let reply_without_key =
        format!(r#"{{"kind":"reply","call":"call-run-0001-1","log":"{digest}"}}"#);
    let check = r#"{"kind":"check_begun","check":"c","result":"call-run-0001-1","nonce":"n"}"#;
    let run = r#"{"kind":"run","run":"run-0001","build":"b","search":"off"}"#;
    let cases: Vec<(&str, Vec<String>)> = vec![
        ("not a JSON object", vec!["not json at all".to_owned()]),
        ("an unknown kind", vec![r#"{"kind":"other"}"#.to_owned()]),
        ("a reply without its key", vec![reply_without_key]),
        (
            "a check begun twice",
            vec![check.to_owned(), check.to_owned()],
        ),
        ("a second run line", vec![run.to_owned()]),
        ("a stage named twice", vec![stage.clone(), stage]),
        ("a second complete entry", vec![complete.clone(), complete]),
    ];
    for (name, lines) in cases {
        let fixture = Fixture::new(&[]);
        let run_id = stopped_build(&fixture);
        let (path, mut existing) = index_of(&fixture);
        existing.extend(lines);
        write_index(&path, &existing);

        let resumed = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id));
        assert!(
            matches!(&resumed, Err(BuildError::Store(StoreError::Corrupt { .. }))),
            "the resume refuses {name}: {resumed:?}"
        );
        let Fixture { store, state, .. } = fixture;
        drop(store);
        let verified = open_read_only_after_release(&state).verify();
        let index = format!("runs/{}/index.jsonl", run_id.as_str());
        assert!(
            verified.faults.iter().any(|fault| fault.path == index),
            "verify faults {name}: {:?}",
            verified.faults
        );
    }
}

#[test]
fn a_run_line_that_names_another_run_is_a_store_fault_on_resume_and_in_verify() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let (path, mut lines) = index_of(&fixture);
    lines[0] = lines[0].replace(run_id.as_str(), "run-0002");
    write_index(&path, &lines);

    let refused = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect_err("a run line of another run is a fault in the store");
    assert!(
        matches!(
            &refused,
            BuildError::Store(StoreError::Corrupt { reason, .. })
                if reason == "the run line names run run-0002, not run-0001"
        ),
        "{refused:?}"
    );
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/index.jsonl"
                && fault.reason == "line 1: the run line names another run"),
        "{:?}",
        verified.faults
    );
}

#[test]
fn a_journal_with_entries_over_an_empty_or_missing_index_is_a_store_fault_on_resume_and_in_verify()
{
    for missing in [false, true] {
        let fixture = Fixture::new(&[]);
        let run_id = stopped_build(&fixture);
        let (path, _) = index_of(&fixture);
        if missing {
            fs::remove_file(&path).expect("the index is removed");
        } else {
            fs::write(&path, "").expect("the index is emptied");
        }

        let refused = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
            .expect_err("a journal with entries has started, so its index must name the run");
        assert!(
            matches!(
                &refused,
                BuildError::Store(StoreError::Corrupt { reason, .. })
                    if reason == "the journal has entries and the index has no run line"
            ),
            "missing {missing}: {refused:?}"
        );
        let Fixture { store, state, .. } = fixture;
        drop(store);
        let verified = open_read_only_after_release(&state).verify();
        assert!(
            verified
                .faults
                .iter()
                .any(|fault| fault.path == "runs/run-0001/index.jsonl"
                    && fault.reason == "the journal has entries and the index has no run line"),
            "missing {missing}: {:?}",
            verified.faults
        );
    }
}

#[test]
fn a_torn_first_line_over_journal_entries_is_a_store_fault_on_resume_and_in_verify() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let index = index_path(&fixture, &run_id);
    let text = fs::read_to_string(&index).expect("index");
    let first = text.lines().next().expect("the run line");
    fs::write(&index, &first[..first.len() / 2]).expect("the torn first line");

    let refused = run_with(&fixture, &happy_model(), &Runner::default(), Some(&run_id))
        .expect_err("a journal with entries has started, so its index must name the run");
    assert!(
        matches!(
            &refused,
            BuildError::Store(StoreError::Corrupt { reason, .. })
                if reason == "the journal has entries and the index has no run line"
        ),
        "{refused:?}"
    );
    let Fixture { store, state, .. } = fixture;
    drop(store);
    let verified = open_read_only_after_release(&state).verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/index.jsonl"
                && fault.reason == "the journal has entries and the index has no run line"),
        "{:?}",
        verified.faults
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// The checks stage in groups (O73). The fixture is the build fixture's one code file, with 35 obligations over its six
// subjects. The model answers the obligation, fidelity and check stages from the records each request carries, so the
// subjects and the numbers come from the build.
// ---------------------------------------------------------------------------------------------------------------------

/// The six subjects of the 35-obligation fixture, in the order the checks stage asks them, with the obligations each has.
const SUBJECTS: [(&str, usize); 6] = [
    ("waiting_queue.QueueFull", 8),
    ("waiting_queue.WaitingQueue", 7),
    ("waiting_queue.WaitingQueue.__init__", 6),
    ("waiting_queue.WaitingQueue.dequeue", 4),
    ("waiting_queue.WaitingQueue.enqueue", 4),
    ("waiting_queue.WaitingQueue.size", 6),
];

/// The obligations each checks call carries, in the order the calls are made. QueueFull's 8 obligations are not asked, since
/// no check can call its constructor directly under the strict subject rule (O75, shape 1), and the WaitingQueue class's 7 are
/// not asked, since the search cannot stub a class (O75, shape 4). The other 20 are split into groups of at most five per
/// subject: `WaitingQueue.__init__` 6 into 5 and 1, `dequeue` 4, `enqueue` 4, and `WaitingQueue.size` 6 into 5 and 1. No call is
/// refused, so no call is a repair.
const ASKED_SIZES: [usize; 6] = [5, 1, 4, 4, 5, 1];

/// The subjects whose obligations are not asked: `QueueFull`'s constructor comes from `Exception.__init__`, so no check can
/// call it directly under the strict subject rule (O75, shape 1), and `WaitingQueue` is a class, which the search cannot stub
/// (O75, shape 4).
const UNCALLABLE: [&str; 2] = ["waiting_queue.QueueFull", "waiting_queue.WaitingQueue"];

/// A model for the 35-obligation fixture. Its claims-stated, claims-inferred and edges stages are scripted on `inner`. Its
/// obligation, fidelity and checks stages are answered here. It records every checks request as the obligations it carries
/// (identifier and subject, in the order the prompt numbers them), and the stage of every request it answers.
struct Reading<'m> {
    inner: &'m FakeModel,
    /// The checks request (counted from 1, repairs included) that the budget stops before it is sent, or none.
    stop_at: Option<usize>,
    /// The checks requests (counted from 1) whose reply refuses its first item, repairs included. A repair not listed is
    /// answered in full.
    refuse_at: Vec<usize>,
    /// The checks request (counted from 1) that is a repair and whose reply is malformed as a whole, or none.
    malform_at: Option<usize>,
    /// The checks requests (counted from 1, repairs included) whose checks call the plain property `WaitingQueue.size` rather
    /// than reading it, which the checks stage refuses (O79). A request not listed reads it.
    call_property_at: Vec<usize>,
    /// The checks requests (counted from 1, repairs included) whose first body is an empty trace (O86). A request not listed
    /// has a body of its own.
    empty_at: Vec<usize>,
    /// The checks requests (counted from 1, repairs included) whose first body is 201 steps long (O86).
    long_at: Vec<usize>,
    /// The checks requests (counted from 1, repairs included) whose first obligation is listed as inexpressible (O94), and
    /// whose other checks are answered in full.
    inexpressible_at: Vec<usize>,
    /// The checks requests (counted from 1, repairs included) whose answer reaches the output limit (O87).
    cut_at: Vec<usize>,
    /// The checks requests (counted from 1, repairs included) whose reply is malformed as a whole (O87).
    whole_at: Vec<usize>,
    /// The obligations of each subject the obligations stage writes, in the order it writes them.
    counts: Vec<(&'static str, usize)>,
    checks_requests: Cell<usize>,
    stages: RefCell<Vec<String>>,
    asked: RefCell<Vec<Vec<(RecordId, String)>>>,
    /// Each checks request, by its call identifier, and whether it is a repair.
    checks_calls: RefCell<Vec<(RecordId, bool)>>,
}

impl<'m> Reading<'m> {
    fn new(inner: &'m FakeModel) -> Self {
        Self {
            inner,
            stop_at: None,
            refuse_at: Vec::new(),
            malform_at: None,
            call_property_at: Vec::new(),
            empty_at: Vec::new(),
            long_at: Vec::new(),
            inexpressible_at: Vec::new(),
            cut_at: Vec::new(),
            whole_at: Vec::new(),
            counts: SUBJECTS.to_vec(),
            checks_requests: Cell::new(0),
            stages: RefCell::new(Vec::new()),
            asked: RefCell::new(Vec::new()),
            checks_calls: RefCell::new(Vec::new()),
        }
    }
}

impl ModelCalls for Reading<'_> {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        self.inner.worst_case(request)
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        let stage = request.stage.as_str();
        if !matches!(stage, "obligations" | "fidelity" | "checks") {
            return self.inner.call(request);
        }
        self.stages.borrow_mut().push(stage.to_owned());
        let value = match stage {
            "obligations" => obligations_answer(request, &self.counts),
            "fidelity" => fidelity_answer(request),
            _ => {
                let number = self.checks_requests.get() + 1;
                self.checks_requests.set(number);
                let repair = is_repair(request);
                self.asked.borrow_mut().push(obligations_of(request));
                self.checks_calls
                    .borrow_mut()
                    .push((request.call.clone(), repair));
                if self.stop_at == Some(number) {
                    return Err(ModelCallError::BudgetStop {
                        spent: Cost::from_micro_dollars(0),
                    });
                }
                if self.cut_at.contains(&number) {
                    return Err(ModelCallError::Truncated {
                        call: request.call.clone(),
                        charged: Cost::from_micro_dollars(CUT_CHARGE),
                    });
                }
                if self.whole_at.contains(&number) || (repair && self.malform_at == Some(number)) {
                    json!({"inexpressible": [], "checks": "malformed"})
                } else {
                    let refuse = self.refuse_at.contains(&number);
                    let property = self.call_property_at.contains(&number);
                    let empty = self.empty_at.contains(&number);
                    let long = self.long_at.contains(&number);
                    let inexpressible = self.inexpressible_at.contains(&number);
                    checks_answer(request, refuse, property, empty, long, inexpressible)
                }
            }
        };
        Ok(ModelReply {
            value,
            call: request.call.clone(),
            model: Text::new("claude-haiku-5-5").expect("model"),
            cost: Cost::from_micro_dollars(1_000),
        })
    }
}

/// The records a request carries, as JSON values, in the order it sends them.
fn records_of(request: &ModelRequest) -> Vec<Value> {
    request
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Record { json, .. } => Some(serde_json::from_str(json).expect("a record's JSON")),
            _ => None,
        })
        .collect()
}

/// Whether a request is a repair, which names the refusals of the reply before it.
fn is_repair(request: &ModelRequest) -> bool {
    request.parts.iter().any(
        |part| matches!(part, Part::Instruction(text) if text.starts_with("Your previous reply ")),
    )
}

/// The obligations a checks request carries: identifier and subject, in the order its prompt numbers them.
fn obligations_of(request: &ModelRequest) -> Vec<(RecordId, String)> {
    request
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Record { id, json } => {
                let record: Value = serde_json::from_str(json).expect("a record's JSON");
                let subject = record["statement"]["subject"].as_str().expect("a subject");
                Some((id.clone(), subject.to_owned()))
            }
            _ => None,
        })
        .collect()
}

/// The obligations for the claims a request carries, each claim numbered from 1 in the order given.
fn obligations_answer(request: &ModelRequest, counts: &[(&str, usize)]) -> Value {
    let mut items = Vec::new();
    for (index, claim) in records_of(request).iter().enumerate() {
        let subject = claim["subject"].as_str().expect("a subject");
        let count = counts
            .iter()
            .find(|(name, _)| *name == subject)
            .map(|(_, count)| *count)
            .expect("a subject of the fixture");
        for number in 0..count {
            items.push(json!({
                "claim": index + 1,
                "subject": subject,
                "condition": format!("call {number} is made"),
                "guarantee": format!("part {number} of {subject} holds"),
            }));
        }
    }
    json!({"obligations": items})
}

/// A fidelity judgement: the first record is the claim, and each later record is one of its obligations, judged part of it.
fn fidelity_answer(request: &ModelRequest) -> Value {
    let obligations = records_of(request).len() - 1;
    fidelity_reply(&vec!["part_of_claim"; obligations], true)
}

/// The checks of a request: one check for each obligation, numbered from 1. A refused reply numbers its first obligation 0.
/// With `property`, a check of `WaitingQueue.size` calls the property instead of reading it. With `empty` or `long`, the first
/// check's body is an empty trace or one of 201 steps (O86).
fn checks_answer(
    request: &ModelRequest,
    refuse: bool,
    property: bool,
    empty: bool,
    long: bool,
    inexpressible: bool,
) -> Value {
    let mut checks: Vec<Value> = obligations_of(request)
        .iter()
        .enumerate()
        .map(|(index, (id, subject))| {
            let number = if refuse && index == 0 {
                0
            } else {
                index as u64 + 1
            };
            subject_check(subject, id, number, property)
        })
        .collect();
    if let Some(first) = checks.first_mut() {
        if empty {
            first["body"] = json!(json!({"steps": []}).to_string());
        }
        if long {
            let step_of_init = step(INIT, json!([1]), returns(Value::Null), json!([]));
            first["body"] = json!(trace(vec![step_of_init; 201]).to_string());
        }
    }
    let mut listed = Vec::new();
    if inexpressible {
        // The first obligation is listed with a reason, and its check is left out of the reply.
        listed.push(json!({"obligation": 1, "reason": "no trace can show it without the clock"}));
        checks.remove(0);
    }
    json!({"inexpressible": listed, "checks": checks})
}

/// A check of an obligation about `subject`. Each trace calls the subject, and follows the harness contract where the subject
/// allows it: a method is called on an instance that a constructor step made earlier in the trace, and a class is
/// constructed by its `__init__`. The body names the obligation by its identifier, so each check is distinct and can be
/// matched to its obligation. The fake runner decides each outcome, so the traces need only be well formed and about the
/// subject. A subject that no trace can call under the contract is refused by the engine's rules, so its group is repaired:
/// `QueueFull` has no `__init__` of its own in the target, and `WaitingQueue.size` is a property, read as an observation. With
/// `property`, the `size` checks call the property instead, which the stage refuses (O79).
fn subject_check(subject: &str, obligation: &RecordId, number: u64, property: bool) -> Value {
    let name = subject
        .strip_prefix("waiting_queue.")
        .expect("a symbol of the package");
    let call = |arg: String| match name.rsplit_once('.') {
        Some(("WaitingQueue", "size")) if property => trace(vec![
            step(
                "WaitingQueue.__init__",
                json!([1]),
                returns(Value::Null),
                json!([]),
            ),
            step(
                "WaitingQueue.size",
                json!([arg]),
                returns(Value::Null),
                json!([]),
            ),
        ]),
        // A property is read as an observation, never called (O79): the constructor step reads it, and carries the
        // obligation's identifier as its argument.
        Some(("WaitingQueue", "size")) => trace(vec![step(
            "WaitingQueue.__init__",
            json!([arg]),
            returns(Value::Null),
            size(0),
        )]),
        // A member: construct the class first, then call the member on the instance.
        Some((class, member)) if member != "__init__" => trace(vec![
            step(
                &format!("{class}.__init__"),
                json!([1]),
                returns(Value::Null),
                json!([]),
            ),
            step(
                &format!("{class}.{member}"),
                json!([arg]),
                returns(Value::Null),
                json!([]),
            ),
        ]),
        // A class, or its constructor: the constructor call is the subject.
        _ => {
            let class = name.rsplit_once('.').map_or(name, |(class, _)| class);
            trace(vec![step(
                &format!("{class}.__init__"),
                json!([arg]),
                returns(Value::Null),
                json!([]),
            )])
        }
    };
    check_item(
        number,
        call(obligation.to_string()),
        call(format!("{obligation} control")),
        call(format!("{obligation} witness")),
    )
}

/// The inferred claims of the 35-obligation fixture: one claim about each subject, each citing the guard in the code.
fn six_claims_reply() -> Value {
    let claims: Vec<Value> = SUBJECTS
        .iter()
        .map(|(subject, _)| {
            json!({
                "subject": subject,
                "condition": "an item is enqueued",
                "guarantee": format!("{subject} keeps its contract"),
                "citations": [{
                    "path": "waiting_queue/__init__.py",
                    "start": 18,
                    "end": 19,
                    "quote": "if len(self._items) >= self.capacity:",
                }],
                "assumptions": [],
            })
        })
        .collect();
    json!({"claims": claims})
}

/// The scripted stages of the 35-obligation fixture: no stated claim, the six inferred claims, and no edge.
fn thirty_five_model() -> FakeModel {
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, json!({"claims": []})),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, six_claims_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[])));
    model
}

/// The obligation identifiers a build wrote, from its network.
fn written_obligations(fixture: &Fixture) -> BTreeSet<RecordId> {
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    network
        .records()
        .filter_map(|record| match record {
            Record::Obligation(obligation) => Some(obligation.common.id.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn checks_are_asked_in_groups_of_at_most_five_per_subject() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let reading = Reading::new(&model);
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");

    assert_eq!(report.stopped, None);
    assert_eq!(report.obligations.written, 35);
    // QueueFull's 8 and WaitingQueue's 7 obligations are not asked (O75), and the other 20 are asked and accepted.
    assert_eq!(report.checks.accepted, 20);
    let asked = reading.asked.borrow();
    let sizes: Vec<usize> = asked.iter().map(Vec::len).collect();
    assert_eq!(
        sizes, ASKED_SIZES,
        "each subject's obligations in calls of at most five, subjects in order, and each refused group asked again"
    );
    assert!(sizes.iter().all(|size| *size <= 5), "{sizes:?}");
    for call in asked.iter() {
        assert!(
            call.iter().all(|(_, subject)| *subject == call[0].1),
            "a call holds one subject: {call:?}"
        );
    }

    let calls = reading.checks_calls.borrow();
    assert!(calls.iter().all(|(_, repair)| !repair), "{calls:?}");
    // Each obligation the stage asks is in one call. QueueFull's 8 and WaitingQueue's 7 are not among them.
    let asked_ids: Vec<RecordId> = asked
        .iter()
        .flat_map(|call| call.iter().map(|(id, _)| id.clone()))
        .collect();
    let checkable: BTreeSet<RecordId> = asked_ids.iter().cloned().collect();
    assert_eq!(asked_ids.len(), 20);
    assert_eq!(checkable.len(), 20, "no obligation is asked twice");
    assert!(
        asked
            .iter()
            .flatten()
            .all(|(_, subject)| !UNCALLABLE.contains(&subject.as_str())),
        "no subject that no check can call directly is asked: {asked:?}"
    );
    // QueueFull's 8 obligations (shape 1) and WaitingQueue's 7 (shape 4) are listed as not checkable with their rule, and stay
    // unchecked (O75).
    let not_checkable: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| item.contains("not checkable: "))
        .collect();
    assert_eq!(not_checkable.len(), 15, "{not_checkable:?}");
    assert_eq!(
        not_checkable
            .iter()
            .filter(|item| item.contains("constructed by code outside the package"))
            .count(),
        8,
        "{not_checkable:?}"
    );
    assert_eq!(
        not_checkable
            .iter()
            .filter(|item| item.contains("the search cannot stub a class"))
            .count(),
        7,
        "{not_checkable:?}"
    );
    assert_eq!(report.obligations.unchecked.len(), 15);
    let unchecked: BTreeSet<RecordId> = report
        .obligations
        .unchecked
        .iter()
        .map(|id| RecordId::new(id).expect("an obligation identifier"))
        .collect();
    for id in &unchecked {
        assert!(
            not_checkable.iter().any(|item| item.contains(id.as_str())),
            "{id} is unchecked with its reason: {not_checkable:?}"
        );
    }
    assert!(unchecked.is_disjoint(&checkable));
    assert_eq!(
        unchecked
            .union(&checkable)
            .cloned()
            .collect::<BTreeSet<_>>(),
        written_obligations(&fixture),
        "each obligation is asked or listed as not checkable"
    );

    // Each check names the obligation it was asked for: its body carries that identifier, and its discharge points at it.
    let discharged = check_discharges(&fixture);
    assert_eq!(discharged.len(), 20);
    for (check, obligation, body) in &discharged {
        assert!(
            body.contains(&format!("\"{obligation}\"")),
            "{check} is discharged to {obligation}, but its body names another obligation: {body}"
        );
    }
    let distinct: BTreeSet<&String> = discharged.iter().map(|(_, _, body)| body).collect();
    assert_eq!(distinct.len(), 20, "each obligation has its own traces");
    let named: BTreeSet<RecordId> = discharged
        .iter()
        .map(|(_, obligation, _)| RecordId::new(obligation).expect("an obligation identifier"))
        .collect();
    let expected: BTreeSet<RecordId> = checkable.difference(&unchecked).cloned().collect();
    assert_eq!(named, expected);

    // The stated, inferred, edges and obligations calls (one each), six fidelity calls, and six checks calls, none a repair.
    assert_eq!(report.calls.attempted, 16);
}

/// Each check of a network, with the obligation its discharge points at and its body as canonical JSON.
fn check_discharges(fixture: &Fixture) -> Vec<(String, String, String)> {
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("network");
    let mut bodies = BTreeMap::new();
    let mut targets = BTreeMap::new();
    for record in network.records() {
        let value: Value =
            serde_json::from_slice(&record.canonical_bytes().expect("canonical")).expect("JSON");
        match record {
            Record::Check(_) => {
                bodies.insert(
                    value["id"].as_str().expect("an id").to_owned(),
                    value["body"].to_string(),
                );
            }
            Record::Discharges(_) => {
                targets.insert(
                    value["from"].as_str().expect("from").to_owned(),
                    value["to"].as_str().expect("to").to_owned(),
                );
            }
            _ => {}
        }
    }
    bodies
        .into_iter()
        .map(|(check, body)| {
            let obligation = targets
                .get(&check)
                .expect("a discharge names the check")
                .clone();
            (check, obligation, body)
        })
        .collect()
}

#[test]
fn a_stop_partway_through_the_checks_resumes_with_only_the_missing_groups() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut first = Reading::new(&model);
    first.stop_at = Some(3);
    let stopped = run_on(
        &fixture,
        &first,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a budget stop is a report");
    assert_eq!(stopped.stopped.clone().expect("stopped").stage, "checks");
    assert_eq!(stopped.network, None);
    assert_eq!(fixture.store.head(&fixture.revision()).expect("head"), None);
    let stopped_asked = first.asked.borrow().clone();
    let stopped_sizes: Vec<usize> = stopped_asked.iter().map(Vec::len).collect();
    assert_eq!(
        stopped_sizes,
        ASKED_SIZES[..3],
        "the third call, the dequeue group, is the one stopped"
    );

    let rest = Reading::new(&model);
    let resumed = run_on(
        &fixture,
        &rest,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("resumed build");

    assert_eq!(resumed.stopped, None);
    assert_eq!(
        model.requests().len(),
        3,
        "the stated, inferred and edges calls are replayed, not asked again"
    );
    assert!(
        rest.stages.borrow().iter().all(|stage| stage == "checks"),
        "only the checks stage is asked again: {:?}",
        rest.stages.borrow()
    );
    let resumed_asked = rest.asked.borrow().clone();
    let resumed_sizes: Vec<usize> = resumed_asked.iter().map(Vec::len).collect();
    assert_eq!(
        resumed_sizes,
        ASKED_SIZES[2..],
        "the two calls with a reply are replayed, and the other four are asked"
    );
    assert_eq!(
        resumed_asked[0], stopped_asked[2],
        "the first group asked is the one that was stopped"
    );
    // The stages that completed before the stop are restored from their stage logs, so only the two checks calls with an
    // indexed reply are replayed.
    assert_eq!(resumed.calls.replayed, 2);

    // An uninterrupted build over another copy of the fixture: the same counts, and each call charged once.
    let clean_fixture = Fixture::new(&[]);
    let clean_model = thirty_five_model();
    let clean_reading = Reading::new(&clean_model);
    let clean = run_on(
        &clean_fixture,
        &clean_reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("uninterrupted build");
    assert_eq!(
        resumed_asked,
        clean_reading.asked.borrow()[2..].to_vec(),
        "the calls asked after the stop are the uninterrupted build's calls three to eight, by identifier"
    );
    assert_eq!(
        resumed.model_cost, clean.model_cost,
        "each call is charged once"
    );
    assert_eq!(resumed.checks.accepted, clean.checks.accepted);
    assert_eq!(resumed.obligations.written, clean.obligations.written);
    assert_eq!(
        written_obligations(&fixture),
        written_obligations(&clean_fixture),
        "the resumed build writes the obligations of the uninterrupted one"
    );
}

#[test]
fn a_refused_item_in_one_group_repairs_that_group_only() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    // Request 1 is the first call, the WaitingQueue.__init__ group of five (the class's group is not asked, O75). Its repair,
    // request 2, is answered in full.
    reading.refuse_at = vec![1];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");

    assert_eq!(report.stopped, None);
    // The first reply's refused item carries an obligation number the group does not have, so the repair, which answers the
    // group's real obligations, does not answer its label. The refusal is written, since no label of the repair
    // matches it. The obligations listed as not checkable (O75) are not refusals, so they are left out here.
    let refused: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| !item.contains("not checkable: "))
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].starts_with("check 0:"), "{refused:?}");
    assert_eq!(report.checks.accepted, 20);
    let asked = reading.asked.borrow();
    assert_eq!(asked.len(), 7, "the repair is one more call");
    assert_eq!(
        asked[1], asked[0],
        "the repair asks the group that was refused, with the same records"
    );
    assert_eq!(report.calls.attempted, 17);
}

#[test]
fn a_checks_reply_that_calls_a_plain_property_subject_is_refused_and_its_repair_reads_it() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    // Without a repair before it, request 5 is the first group of the subject `WaitingQueue.size`, in ASKED_SIZES order. Its
    // checks call the property, which the stage refuses (O79), so the group is repaired by request 6, which reads it.
    reading.call_property_at = vec![5];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");

    assert_eq!(report.stopped, None);
    let asked = reading.asked.borrow();
    assert_eq!(
        asked.len(),
        7,
        "the refused group is repaired by one more call"
    );
    assert_eq!(
        asked[5], asked[4],
        "the repair asks the group that was refused, with the same records"
    );
    let refused: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| !item.contains("not checkable: "))
        .collect();
    assert!(
        refused.is_empty(),
        "the repair reads the property, so no check is left refused: {refused:?}"
    );
    assert_eq!(report.checks.accepted, 20);
}

#[test]
fn a_refusal_that_the_repair_keeps_is_recorded_once() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    // Requests 1 and 2 are the group of five and its repair, and both refuse their first item.
    reading.refuse_at = vec![1, 2];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");

    assert_eq!(report.stopped, None);
    // The obligations listed as not checkable (O75) are not refusals, so they are left out here.
    let refused: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| !item.contains("not checkable: "))
        .collect();
    let invented: Vec<&String> = refused
        .iter()
        .filter(|item| item.contains("not in the list"))
        .collect();
    assert_eq!(invented.len(), 1, "{refused:?}");
    // The refused obligation has no check, so the reply's missing check is refused as well. The other four of its
    // group are accepted.
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(
        refused
            .iter()
            .any(|item| item.contains("no check or reason for obligation 1")),
        "{refused:?}"
    );
    assert_eq!(report.checks.accepted, 19);
    assert_eq!(reading.asked.borrow().len(), 7);
}

#[test]
fn a_malformed_repair_in_one_group_voids_that_group_and_a_resume_asks_it_again() {
    // The group of five of WaitingQueue.__init__ (request 1) refuses an item on its first reply, and its repair (request 2) is
    // malformed as a whole. The stage stops, and that group's replies are voided. The replies of the groups before it are not.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut first = Reading::new(&model);
    first.refuse_at = vec![1];
    first.malform_at = Some(2);
    let stopped = run_on(
        &fixture,
        &first,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a malformed reply is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "checks");
    assert!(stop.reason.contains("still malformed"), "{}", stop.reason);
    assert_eq!(stopped.network, None);
    let first_calls = first.checks_calls.borrow().clone();
    assert_eq!(
        first_calls.len(),
        2,
        "the group of five of WaitingQueue.__init__ and its repair"
    );
    assert!(first_calls[1].1, "the second request is the repair");

    let rest = Reading::new(&model);
    let resumed = run_on(
        &fixture,
        &rest,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("resumed build");
    assert_eq!(resumed.stopped, None);
    // No call precedes the group. The voided group, and every call after it, is asked again.
    assert_eq!(resumed.calls.replayed, 0);
    let sizes: Vec<usize> = rest.asked.borrow().iter().map(Vec::len).collect();
    assert_eq!(sizes, ASKED_SIZES);
    let resumed_calls = rest.checks_calls.borrow().clone();
    assert!(
        !resumed_calls[0].1,
        "the voided group is asked again, not as a repair"
    );
    for (call, _) in &resumed_calls {
        assert!(
            first_calls.iter().all(|(old, _)| old != call),
            "{call} was issued before the stop"
        );
    }
}

#[test]
fn a_budget_stop_on_a_checks_repair_replays_the_first_reply_and_asks_only_the_repair() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut first = Reading::new(&model);
    first.refuse_at = vec![1];
    first.stop_at = Some(2);
    let stopped = run_on(
        &fixture,
        &first,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a budget stop is a report");
    assert_eq!(stopped.stopped.clone().expect("stopped").stage, "checks");
    assert_eq!(stopped.network, None);
    let first_calls = first.checks_calls.borrow().clone();
    assert_eq!(
        first_calls.len(),
        2,
        "the group of five of WaitingQueue.__init__, and its stopped repair"
    );
    assert!(first_calls[1].1, "the stopped request is the repair");

    let rest = Reading::new(&model);
    let resumed = run_on(
        &fixture,
        &rest,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("resumed build");
    assert_eq!(resumed.stopped, None);
    // The first reply is replayed. Only the repair is asked, then the calls after it.
    assert_eq!(resumed.calls.replayed, 1);
    let resumed_calls = rest.checks_calls.borrow().clone();
    assert!(resumed_calls[0].1, "the first request asked is the repair");
    assert_ne!(
        resumed_calls[0].0, first_calls[1].0,
        "the repair has a new call identifier"
    );
    let sizes: Vec<usize> = rest.asked.borrow().iter().map(Vec::len).collect();
    assert_eq!(sizes, ASKED_SIZES);
    assert_eq!(
        rest.asked.borrow()[0],
        first.asked.borrow()[0],
        "the repair asks the group's obligations, as its first call did"
    );

    // An uninterrupted build with the same refusal: each call is charged once, the replayed reply included.
    let clean_fixture = Fixture::new(&[]);
    let clean_model = thirty_five_model();
    let mut clean_reading = Reading::new(&clean_model);
    clean_reading.refuse_at = vec![1];
    let clean = run_on(
        &clean_fixture,
        &clean_reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("uninterrupted build");
    assert_eq!(
        resumed.model_cost, clean.model_cost,
        "each call is charged once"
    );
    assert_eq!(resumed.checks.accepted, clean.checks.accepted);
}

// ---------------------------------------------------------------------------------------------------------------------
// Subjects no check can call directly under the strict subject rule (O75). The extra file has a private method and a dunder on `Quiet`, `Frozen` on `Exception`,
// `Quiet.__init__` with the package's constructor, and `Lazy` on an unknown base. A subject is skipped only when the engine is
// certain, so `Frozen` is skipped only when no class of the package can be built on it: `Lazy`'s base could be `Frozen`.
// ---------------------------------------------------------------------------------------------------------------------

const EXTRA_CLASSES: &str = "class Quiet:
    def __init__(self, size):
        self.size = size

    def _tick(self):
        return self.size

    def __len__(self):
        return self.size


class Frozen(Exception):
    pass
";

const EXTRA_WITH_UNKNOWN_BASE: &str = "class Quiet:
    def __init__(self, size):
        self.size = size

    def _tick(self):
        return self.size

    def __len__(self):
        return self.size


class Frozen(Exception):
    pass


class Lazy(make_base()):
    def run(self):
        return 1
";

/// The inferred claims of the extra file, one about each subject, citing its second line.
fn extra_claims_reply(subjects: &[(&str, usize)]) -> Value {
    let claims: Vec<Value> = subjects
        .iter()
        .map(|(subject, _)| {
            json!({
                "subject": subject,
                "condition": "an item is kept",
                "guarantee": format!("{subject} keeps its contract"),
                "citations": [{"path": "waiting_queue/extra.py", "start": 2, "end": 2, "quote": "def __init__(self, size):"}],
                "assumptions": [],
            })
        })
        .collect();
    json!({"claims": claims})
}

/// A model for the extra file: no stated claim, no claim on the package's `__init__.py`, the extra file's claims, and no edge.
fn extra_model(subjects: &[(&str, usize)]) -> FakeModel {
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, json!({"claims": []})),
    );
    // One inferred call per code file, in path order: the package's `__init__.py` has no claim, and the extra file has these.
    model.script(
        "claims-inferred",
        ok("call-inferred-init", 8_000, json!({"claims": []})),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred-extra", 8_000, extra_claims_reply(subjects)),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[])));
    model
}

/// The reasons the extra file's claims of `subjects` are inconclusive, by subject: every implementation of each claim.
fn outcomes_of<'r>(
    report: &'r BuildReport,
    subject: &str,
) -> Vec<&'r hypertrial_orchestration::build::SearchEntry> {
    report
        .search
        .outcomes
        .iter()
        .filter(|entry| entry.implementation.ends_with(&format!("@{subject}")))
        .collect()
}

#[test]
fn a_subject_no_check_can_search_is_not_asked_and_its_claim_cannot_be_searched() {
    // The package has no class with an unknown base, so no class could be built on `Frozen`: no check can call it directly.
    let subjects = [
        ("waiting_queue.extra.Quiet.__init__", 2),
        ("waiting_queue.extra.Quiet._tick", 2),
        ("waiting_queue.extra.Quiet.__len__", 2),
        ("waiting_queue.extra.Frozen", 2),
    ];
    let fixture = Fixture::new(&[("waiting_queue/extra.py", EXTRA_CLASSES)]);
    let model = extra_model(&subjects);
    let mut reading = Reading::new(&model);
    reading.counts = subjects.to_vec();
    let report = run_searching(
        &fixture,
        &reading,
        &Stubs::new(Some(StubKind::Empty)),
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");
    assert_eq!(report.stopped, None);

    // The private method, the dunder and the class on `Exception` are not asked. Each is listed with its rule, twice.
    let not_checkable: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| item.contains("not checkable: "))
        .collect();
    assert_eq!(not_checkable.len(), 6, "{not_checkable:?}");
    assert_eq!(
        not_checkable
            .iter()
            .filter(|item| item.contains("the search cannot stub a non-public name"))
            .count(),
        4,
        "{not_checkable:?}"
    );
    assert_eq!(
        not_checkable
            .iter()
            .filter(|item| item.contains("constructed by code outside the package"))
            .count(),
        2,
        "{not_checkable:?}"
    );
    assert_eq!(
        reading.asked.borrow().len(),
        1,
        "only the __init__ is asked"
    );
    assert_eq!(report.checks.accepted, 2);

    // The four claims are inconclusive for their reason. Each was listed above, so none of them is searched.
    for subject in subjects.iter().map(|(subject, _)| *subject) {
        let entries = outcomes_of(&report, subject);
        assert_eq!(entries.len(), StubKind::ALL.len(), "{subject}");
        for entry in entries {
            assert_eq!(entry.verdict, "inconclusive", "{subject}");
            assert_eq!(
                entry.reasons,
                vec![InconclusiveReason::CannotBeSearched],
                "{subject}"
            );
        }
    }
}

#[test]
fn a_class_that_an_unknown_base_could_extend_is_skipped_as_a_class_and_its_members_are_asked() {
    // `Frozen` is a class, which the search cannot stub whatever its bases (O75, shape 4), so it is skipped, though `Lazy`'s
    // unreadable base could be `Frozen`. `Lazy` is a class too. `Lazy.run` and `Quiet.__init__` are methods, and are asked.
    let subjects = [
        ("waiting_queue.extra.Quiet.__init__", 2),
        ("waiting_queue.extra.Quiet._tick", 2),
        ("waiting_queue.extra.Quiet.__len__", 2),
        ("waiting_queue.extra.Frozen", 2),
        ("waiting_queue.extra.Lazy.run", 2),
    ];
    let fixture = Fixture::new(&[("waiting_queue/extra.py", EXTRA_WITH_UNKNOWN_BASE)]);
    let model = extra_model(&subjects);
    let mut reading = Reading::new(&model);
    reading.counts = subjects.to_vec();
    let report = run_searching(
        &fixture,
        &reading,
        &Stubs::new(Some(StubKind::Empty)),
        &CounterNonce::default(),
        None,
        Search::On { max_stub_runs: 10 },
    )
    .expect("build");
    assert_eq!(report.stopped, None);

    let asked: BTreeSet<String> = reading
        .asked
        .borrow()
        .iter()
        .flatten()
        .map(|(_, subject)| subject.clone())
        .collect();
    assert_eq!(
        asked,
        BTreeSet::from([
            "waiting_queue.extra.Lazy.run".to_owned(),
            "waiting_queue.extra.Quiet.__init__".to_owned(),
        ])
    );
    let not_checkable: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| item.contains("not checkable: "))
        .collect();
    assert_eq!(
        not_checkable.len(),
        6,
        "the private method, the dunder, and the class Frozen, two obligations each: {not_checkable:?}"
    );
    for entry in outcomes_of(&report, "waiting_queue.extra.Frozen") {
        assert_eq!(entry.reasons, vec![InconclusiveReason::CannotBeSearched]);
    }
    for subject in ["waiting_queue.extra.Lazy.run"] {
        for entry in outcomes_of(&report, subject) {
            assert!(
                !entry
                    .reasons
                    .contains(&InconclusiveReason::CannotBeSearched),
                "{subject} is asked, so a check can call it directly: {entry:?}"
            );
        }
    }
    for entry in outcomes_of(&report, "waiting_queue.extra.Quiet.__init__") {
        assert_eq!(entry.reasons, vec![InconclusiveReason::CannotBeSearched]);
    }
}

/// The checks stage journals the unsearchable obligations it skips (O75), and a resumed build restores them. The run stops
/// in `execute`, after the checks stage completed and before the search, so the resumed search reads the restored entries:
/// the claims of `QueueFull` are inconclusive for `cannot_be_searched`, as in the uninterrupted build.
#[test]
fn the_unsearchable_obligations_of_a_completed_checks_stage_survive_a_resume() {
    let search = Search::On {
        max_stub_runs: 1_000,
    };
    let model = || {
        let model = thirty_five_model();
        model.script(
            "missing-claim",
            ok(
                "call-missing",
                4_000,
                missing_reply(ENQUEUE_SUBJECT, NOT_STORED),
            ),
        );
        model
    };
    let queue_full = "waiting_queue.QueueFull";

    let uninterrupted = Fixture::new(&[]);
    let expected_model = model();
    let expected = run_searching(
        &uninterrupted,
        &Reading::new(&expected_model),
        &Stubs::new(None),
        &CounterNonce::default(),
        None,
        search,
    )
    .expect("build");
    assert_eq!(expected.stopped, None);
    let expected_entries = outcomes_of(&expected, queue_full);
    assert!(!expected_entries.is_empty(), "QueueFull is searched");
    for entry in &expected_entries {
        assert_eq!(
            entry.reasons,
            vec![InconclusiveReason::CannotBeSearched],
            "{queue_full}"
        );
    }

    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let stopping = Stubs::new(None);
    let outage = Outage {
        inner: &stopping,
        at: 1,
        runs: Cell::new(0),
    };
    let stopped = run_searching(
        &fixture,
        &Reading::new(&model()),
        &outage,
        &nonces,
        None,
        search,
    )
    .expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("the build stopped");
    assert_eq!(stop.stage, "execute");
    assert_eq!(stopped.network, None);

    let resumed = run_searching(
        &fixture,
        &Reading::new(&model()),
        &Stubs::new(None),
        &nonces,
        Some(&stopped.run),
        search,
    )
    .expect("resumed build");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.network, expected.network);
    assert_eq!(resumed.rejected, expected.rejected);
    assert_eq!(resumed.search, expected.search);
    let resumed_entries = outcomes_of(&resumed, queue_full);
    assert_eq!(resumed_entries.len(), expected_entries.len());
    for entry in resumed_entries {
        assert_eq!(
            entry.reasons,
            vec![InconclusiveReason::CannotBeSearched],
            "{queue_full}"
        );
    }
}

/// A model for the O86 tests: the stages are scripted as given, so a test can answer an edges or obligations reply and its
/// repair. Fidelity and checks are the happy path's.
fn model_with_stages(edges: &[Value], obligations: &[Value]) -> FakeModel {
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    for reply in edges {
        model.script("edges", ok("call-edges", 2_000, reply.clone()));
    }
    for reply in obligations {
        model.script("obligations", ok("call-obligations", 6_000, reply.clone()));
    }
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    script_checks(&model, &happy_checks());
    model
}

#[test]
fn an_empty_trace_refuses_its_check_item_and_the_repair_is_accepted() {
    // O86: the schema no longer bounds `steps`, so an empty body reaches the validator. It refuses that one check, and the
    // repair of the group, which asks the same obligations again, is accepted.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.empty_at = vec![1];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(refusals_in(&report, "checks"), Vec::<String>::new());
    assert_eq!(report.checks.accepted, 20, "every obligation is checked");
    let sizes: Vec<usize> = reading.asked.borrow().iter().map(Vec::len).collect();
    assert_eq!(
        sizes,
        [5, 5, 1, 4, 4, 5, 1],
        "the first group is asked twice"
    );
}

#[test]
fn an_empty_or_long_trace_that_the_repair_repeats_is_recorded_and_the_rest_of_the_group_is_kept() {
    // The first check of the first group is refused as an item, once for an empty trace and once for one of 201 steps, and the
    // repair repeats the refusal. Its refusal is recorded once under its check number, and the other four checks of the group
    // are kept: the build completes with 19 and 19 accepted checks.
    for (empty, reason) in [(true, "at least one step"), (false, "at most 200 steps")] {
        let fixture = Fixture::new(&[]);
        let model = thirty_five_model();
        let mut reading = Reading::new(&model);
        if empty {
            reading.empty_at = vec![1, 2];
        } else {
            reading.long_at = vec![1, 2];
        }
        let report = run_on(
            &fixture,
            &reading,
            &Runner::default(),
            &CounterNonce::default(),
            None,
        )
        .expect("build");
        assert_eq!(report.stopped, None);
        let refused = refusals_in(&report, "checks");
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].starts_with("check 1: "), "{refused:?}");
        assert!(refused[0].contains(reason), "{refused:?}");
        assert_eq!(report.checks.accepted, 19, "{refused:?}");
    }
}

#[test]
fn an_obligation_numbered_zero_is_refused_as_an_item_and_the_repair_is_accepted() {
    // O86: `claim` is not bounded in the schema, so a claim numbered 0 is refused as one obligation, and the repair (the
    // complete list) is accepted. Nothing is recorded.
    let fixture = Fixture::new(&[]);
    let mut bad = obligations_reply();
    bad["obligations"][0]["claim"] = json!(0);
    let model = model_with_stages(&[edges_reply(&[(1, 2)])], &[bad, obligations_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(rejected_in(&report, "obligations"), Vec::<String>::new());
    assert_eq!(report.obligations.written, 2);
    assert_eq!(
        model
            .requests()
            .iter()
            .filter(|request| request.stage.as_str() == "obligations")
            .count(),
        2,
        "the reply and its repair"
    );
}

#[test]
fn an_obligation_numbered_zero_that_the_repair_repeats_is_recorded_and_the_build_completes() {
    // The first reply's obligation for claim 0 is refused, and so is the repair's, so the item is recorded once. The reply's
    // other obligations are kept, one for each claim, and each is judged part of its claim.
    let fixture = Fixture::new(&[]);
    let mut bad = obligations_reply();
    bad["obligations"][0]["claim"] = json!(0);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script("obligations", ok("call-obligations", 6_000, bad.clone()));
    model.script("obligations", ok("call-repair", 6_000, bad));
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    script_checks(&model, &happy_checks());
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(
        rejected_in(&report, "obligations"),
        ["obligations[0]: claim 0 is not in the list".to_owned()]
    );
    assert_eq!(report.obligations.written, 2);
}

#[test]
fn an_edge_numbered_zero_keeps_the_good_edge_and_a_repeated_refusal_is_recorded_once() {
    let fixture = Fixture::new(&[]);
    let bad = json!({"edges": [{"from": 0, "to": 2}, {"from": 1, "to": 2}]});
    let model = model_with_stages(&[bad.clone(), bad], &[obligations_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(
        rejected_in(&report, "edges"),
        ["edges[0]: claim 0 is not in the list".to_owned()]
    );
    let (network, _) = fixture
        .store
        .load_network(&fixture.revision())
        .expect("the store loads the network");
    let records: Vec<Record> = network.records().cloned().collect();
    assert_eq!(kinds(&records).get("depends_on"), Some(&1), "the good edge");
}

#[test]
fn a_judgement_numbered_zero_twice_leaves_its_claim_uncovered_and_the_build_completes() {
    // The first judgement of each claim names obligation 0 twice. Its repair does the same, so each claim has no judgement:
    // it is derived once more (to nothing here, so it has no obligation), and it is listed as uncovered.
    let fixture = Fixture::new(&[]);
    let bad = json!({
        "judgements": [
            {"obligation": 0, "verdict": "part_of_claim"},
            {"obligation": 0, "verdict": "part_of_claim"}
        ],
        "claim_covered": true,
        "missing": "",
    });
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    for number in 1..=4 {
        model.script(
            "fidelity",
            ok(&format!("call-fidelity-{number}"), 3_000, bad.clone()),
        );
    }
    model.script(
        "obligations",
        ok("call-rederive-1", 1_000, json!({"obligations": []})),
    );
    model.script(
        "obligations",
        ok("call-rederive-2", 1_000, json!({"obligations": []})),
    );
    script_checks(&model, &happy_checks());
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(
        report.obligations.uncovered,
        vec!["clm-0001".to_owned(), "clm-0002".to_owned()]
    );
    let refused = rejected_in(&report, "fidelity");
    assert_eq!(refused.len(), 2, "one refusal per claim: {refused:?}");
    assert!(
        refused
            .iter()
            .all(|item| item.starts_with("judgements: obligation 0 is not in the list")),
        "{refused:?}"
    );
}

#[test]
fn a_judgement_with_a_wrong_field_type_still_refuses_the_whole_reply() {
    // `missing` is not text: that is a shape fault of the reply, not one judgement, so the reply is refused as a whole and
    // the repair is asked for the complete reply, which is accepted.
    let fixture = Fixture::new(&[]);
    let malformed = json!({
        "judgements": [{"obligation": 1, "verdict": "part_of_claim"}, {"obligation": 2, "verdict": "part_of_claim"}],
        "claim_covered": true,
        "missing": 5,
    });
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script(
        "obligations",
        ok("call-obligations", 6_000, obligations_reply()),
    );
    model.script("fidelity", ok("call-f1", 3_000, malformed));
    model.script(
        "fidelity",
        ok(
            "call-f2",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok("call-f3", 3_000, fidelity_reply(&["part_of_claim"], true)),
    );
    script_checks(&model, &happy_checks());
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(rejected_in(&report, "fidelity"), Vec::<String>::new());
    assert_eq!(report.obligations.uncovered, Vec::<String>::new());
}

// ---------------------------------------------------------------------------------------------------------------------
// O87: an answer cut off at the output limit.
// ---------------------------------------------------------------------------------------------------------------------

/// What a cut-off answer costs in the tests: charged in full, as the gateway charges a truncated reply.
const CUT_CHARGE: u64 = 4_000;

/// A cut-off answer from the model port, for a stage's call.
fn truncated(call: &str) -> Result<ModelReply, ModelCallError> {
    Err(ModelCallError::Truncated {
        call: RecordId::new(call).expect("call id"),
        charged: Cost::from_micro_dollars(CUT_CHARGE),
    })
}

/// The index lines of a run of the given kind.
fn index_entries(fixture: &Fixture, run: &RecordId, kind: &str) -> Vec<Value> {
    fs::read_to_string(index_path(fixture, run))
        .expect("index")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("a line"))
        .filter(|entry| entry["kind"] == kind)
        .collect()
}

/// The sizes of the checks groups a build asked, in call order.
fn asked_sizes(reading: &Reading<'_>) -> Vec<usize> {
    reading.asked.borrow().iter().map(Vec::len).collect()
}

/// An uninterrupted build of the 35-obligation fixture, with no answer cut off.
fn clean_build() -> (Fixture, BuildReport) {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let report = run_on(
        &fixture,
        &Reading::new(&model),
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    (fixture, report)
}

/// An uninterrupted build of the 35-obligation fixture whose first checks call is cut off once.
fn clean_cut_build() -> (Fixture, BuildReport) {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.cut_at = vec![1];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    (fixture, report)
}

#[test]
fn a_five_obligation_group_cut_off_once_is_asked_as_groups_of_three_and_two() {
    // The first checks call carries five obligations, and its answer reaches the output limit. The group is split into two
    // halves, the larger first, and each is asked as a group of its own, so all five are checked. The cut answer is indexed
    // as a truncated line and charged in full.
    let (fixture, report) = clean_cut_build();
    assert_eq!(report.stopped, None);
    assert_eq!(
        report.checks.accepted, 20,
        "every obligation of the group is checked"
    );
    assert_eq!(refusals_in(&report, "checks"), Vec::<String>::new());
    assert_eq!(
        report.calls.failed, 1,
        "the cut answer is a failed transfer"
    );
    let truncated_lines = index_entries(&fixture, &report.run, "truncated");
    assert_eq!(truncated_lines.len(), 1, "{truncated_lines:?}");
    assert_eq!(truncated_lines[0]["charged"], "0.004000");
    // Each answered checks call costs 1,000 micro-dollars: the cut build answers seven, the clean build six, and the cut
    // answer adds its 4,000 charge.
    let (_clean_fixture, clean) = clean_build();
    assert_eq!(clean.model_cost.to_string(), "0.033000");
    assert_eq!(report.model_cost.to_string(), "0.038000");
    assert_verifies(fixture);
}

#[test]
fn the_sizes_of_a_cut_group_and_its_halves_are_five_then_three_and_two() {
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.cut_at = vec![1];
    run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(asked_sizes(&reading), [5, 3, 2, 1, 4, 4, 5, 1]);
}

#[test]
fn an_obligation_whose_answer_is_cut_off_alone_is_a_gap_and_the_build_completes() {
    // The second checks call is the one obligation left in the class's constructor group. Its answer reaches the output
    // limit, so it is refused as an item, its record holds a null reply, and the stage goes on: the obligation stays unchecked.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.cut_at = vec![2];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(report.checks.accepted, 19);
    let refused = refusals_in(&report, "checks");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].ends_with(": the answer reached the output limit"),
        "{refused:?}"
    );
    let rejected = report
        .rejected
        .iter()
        .find(|item| item.reason == "the answer reached the output limit")
        .expect("the refusal");
    let obligation = rejected
        .item
        .strip_prefix("obligation ")
        .expect("an obligation");
    assert!(
        report
            .obligations
            .unchecked
            .iter()
            .any(|id| id == obligation),
        "{:?}",
        report.obligations.unchecked
    );
    let digest = Digest::from_hex(rejected.record.as_deref().expect("a record")).expect("digest");
    let record: Value =
        serde_json::from_slice(&fixture.store.get_rejected(&digest).expect("the record"))
            .expect("JSON");
    assert!(record["reply"].is_null(), "{record}");
    assert_eq!(record["item"], rejected.item.as_str());
}

#[test]
fn a_cut_off_answer_is_not_asked_again_when_a_later_stop_resumes_the_stage() {
    // The build stops before the fifth checks call. The resume replays the cut answer and its halves from the index, and
    // asks only the groups that have no reply: the cut group is not sent again.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut first = Reading::new(&model);
    first.cut_at = vec![1];
    first.stop_at = Some(5);
    let stopped = run_on(
        &fixture,
        &first,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a budget stop is a report");
    assert_eq!(stopped.stopped.clone().expect("stopped").stage, "checks");
    assert_eq!(asked_sizes(&first), [5, 3, 2, 1, 4]);

    let rest = Reading::new(&model);
    let resumed = run_on(
        &fixture,
        &rest,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("resumed build");
    assert_eq!(resumed.stopped, None);
    assert_eq!(asked_sizes(&rest), [4, 4, 5, 1]);
    assert_eq!(
        resumed.calls.replayed, 3,
        "the three answered halves are replayed, and the cut answer is not counted"
    );

    let (_clean_fixture, clean) = clean_cut_build();
    assert_eq!(
        resumed.model_cost, clean.model_cost,
        "each call is charged once"
    );
    assert_eq!(resumed.checks.accepted, clean.checks.accepted);
}

#[test]
fn a_cut_off_answer_whose_transfer_was_never_written_is_settled_once_at_its_recorded_charge() {
    // The build stops after the cut answer's halves begin. The cut answer's transfer is removed from the journal, as a kill
    // between its index line and its transfer would leave it. The resume makes no call for the cut answer and writes its
    // transfer once, at the charge its index line recorded.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut first = Reading::new(&model);
    first.cut_at = vec![1];
    first.stop_at = Some(2);
    let stopped = run_on(
        &fixture,
        &first,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a budget stop is a report");
    let run = stopped.run.clone();
    let cut_call = index_entries(&fixture, &run, "truncated")[0]["call"]
        .as_str()
        .expect("a call")
        .to_owned();
    let journal = run_journal(&fixture, &run);
    let transfers_of = |path: &Path| {
        fs::read_to_string(path)
            .expect("journal")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("an entry"))
            .filter(|entry| entry["kind"] == "transfer" && entry["call"] == cut_call.as_str())
            .count()
    };
    assert_eq!(transfers_of(&journal), 1);
    let kept: Vec<String> = fs::read_to_string(&journal)
        .expect("journal")
        .lines()
        .filter(|line| {
            let entry: Value = serde_json::from_str(line).expect("an entry");
            !(entry["kind"] == "transfer" && entry["call"] == cut_call.as_str())
        })
        .map(str::to_owned)
        .collect();
    fs::write(&journal, kept.join("\n") + "\n").expect("rewrite the journal");
    assert_eq!(transfers_of(&journal), 0);

    let rest = Reading::new(&model);
    let resumed = run_on(
        &fixture,
        &rest,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&run),
    )
    .expect("resumed build");
    assert_eq!(resumed.stopped, None);
    assert_eq!(transfers_of(&journal), 1, "settled once");
    assert_eq!(
        asked_sizes(&rest),
        [3, 2, 1, 4, 4, 5, 1],
        "the cut group is not asked"
    );
    let (_clean_fixture, clean) = clean_cut_build();
    assert_eq!(
        resumed.model_cost, clean.model_cost,
        "charged at the recorded cost"
    );
}

#[test]
fn a_cut_off_repair_keeps_the_accepted_items_of_its_first_reply_and_records_their_refusals() {
    // The first reply of the first group refuses its first check, numbered 0. Its repair is cut off, so it yields nothing:
    // the other four checks of the first reply are kept, and the refusal is recorded with its first reason.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.refuse_at = vec![1];
    reading.cut_at = vec![2];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(asked_sizes(&reading), [5, 5, 1, 4, 4, 5, 1]);
    assert_eq!(
        refusals_in(&report, "checks"),
        [
            "check 1: no check or reason for obligation 1".to_owned(),
            "check 0: obligation 0 is not in the list".to_owned(),
        ]
    );
    assert_eq!(report.checks.accepted, 19);
}

// ---------------------------------------------------------------------------------------------------------------------
// O99: a claims answer cut off at the output limit is asked again over fewer files.
// ---------------------------------------------------------------------------------------------------------------------

/// The fixture of five documents and tests, which the stated stage sends in path order: the README, three more documents
/// and the test file.
fn five_file_fixture() -> Fixture {
    Fixture::new(&[
        ("docs/one.md", "# One\n\nThe first note.\n"),
        ("docs/three.md", "# Three\n\nThe third note.\n"),
        ("docs/two.md", "# Two\n\nThe second note.\n"),
    ])
}

/// A reply of one stated claim, as `cited_claim` gives it.
fn cited_reply(condition: &str) -> Value {
    json!({"claims": [cited_claim(condition)]})
}

/// Paths as a request names them, in order.
fn paths(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// The requests of the `claims-stated` stage the model received, in order.
fn stated_requests(model: &FakeModel) -> Vec<ModelRequest> {
    model
        .requests()
        .into_iter()
        .filter(|request| request.stage.as_str() == "claims-stated")
        .collect()
}

/// The files a request sends, by path, in order.
fn sent_paths(request: &ModelRequest) -> Vec<String> {
    request
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Included(included) => Some(included.path().as_str().to_owned()),
            _ => None,
        })
        .collect()
}

/// The files each `claims-stated` request sent, in the order the requests were made.
fn stated_groups(model: &FakeModel) -> Vec<Vec<String>> {
    stated_requests(model).iter().map(sent_paths).collect()
}

/// A model that crashes when it prices the `nth` new request of `stage`, before that request's intent is journaled. A process
/// killed between two requests of a stage stops there, so the resumed build numbers its calls as an uninterrupted one does.
struct CrashBefore<'m> {
    inner: &'m FakeModel,
    stage: &'static str,
    nth: usize,
    seen: Cell<usize>,
}

impl ModelCalls for CrashBefore<'_> {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        if request.stage.as_str() == self.stage {
            let seen = self.seen.get() + 1;
            self.seen.set(seen);
            assert!(
                seen != self.nth,
                "crash before request {seen} of {}",
                self.stage
            );
        }
        self.inner.worst_case(request)
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        self.inner.call(request)
    }
}

/// A budget stop at a model call, as the port reports one.
fn budget_stop() -> Result<ModelReply, ModelCallError> {
    Err(ModelCallError::BudgetStop {
        spent: Cost::from_micro_dollars(0),
    })
}

/// The refusal of a claims-stated item whose answer was cut off down to it, with its null reply, read from the store.
fn cut_refusal_record(fixture: &Fixture, report: &BuildReport, item: &str) -> Value {
    let refusal = report
        .rejected
        .iter()
        .find(|rejected| rejected.item == item)
        .expect("the refusal");
    assert_eq!(refusal.reason, "the answer reached the output limit");
    let digest = Digest::from_hex(refusal.record.as_deref().expect("a record")).expect("digest");
    serde_json::from_slice(&fixture.store.get_rejected(&digest).expect("the record")).expect("JSON")
}

#[test]
fn a_claims_answer_over_five_files_cut_off_once_is_asked_in_halves_of_three_and_two() {
    // The first request sends all five files and is cut off. Its halves are the first three files and the last two, each with
    // the whole symbol list and the same instruction. Both answers are kept, and no item is refused.
    let fixture = five_file_fixture();
    let model = FakeModel::new();
    model.script("claims-stated", truncated("call-stated"));
    model.script(
        "claims-stated",
        ok(
            "call-stated-first",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    model.script(
        "claims-stated",
        ok(
            "call-stated-second",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    let five = paths(&[
        "README.md",
        "docs/one.md",
        "docs/three.md",
        "docs/two.md",
        "tests/test_queue.py",
    ]);
    assert_eq!(
        stated_groups(&model),
        [
            five,
            paths(&["README.md", "docs/one.md", "docs/three.md"]),
            paths(&["docs/two.md", "tests/test_queue.py"]),
        ]
    );
    let stated = stated_requests(&model);
    let symbols = instruction_text(&stated[0]);
    assert!(
        symbols.contains("waiting_queue.WaitingQueue.enqueue"),
        "{symbols}"
    );
    assert!(
        stated
            .iter()
            .all(|request| instruction_text(request) == symbols)
    );
    assert_eq!(report.claims.stated, 2, "the claims of both halves");
    assert!(rejected_in(&report, "claims-stated").is_empty());
    assert_eq!(index_entries(&fixture, &report.run, "truncated").len(), 1);
    assert_eq!(
        report.calls.failed, 1,
        "the cut answer is a failed transfer"
    );
    assert_verifies(fixture);
}

#[test]
fn a_half_of_a_claims_answer_cut_off_again_is_split_again() {
    // The five files are cut off, and so is their first half of three. That half is split into two and one, and the last two
    // files are answered whole.
    let fixture = five_file_fixture();
    let model = FakeModel::new();
    model.script("claims-stated", truncated("call-stated"));
    model.script("claims-stated", truncated("call-stated-first"));
    model.script(
        "claims-stated",
        ok("call-stated-a", 10_000, cited_reply("the queue is full 1")),
    );
    model.script(
        "claims-stated",
        ok("call-stated-b", 10_000, cited_reply("the queue is full 2")),
    );
    model.script(
        "claims-stated",
        ok("call-stated-c", 10_000, cited_reply("the queue is full 3")),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(
        stated_groups(&model),
        [
            paths(&[
                "README.md",
                "docs/one.md",
                "docs/three.md",
                "docs/two.md",
                "tests/test_queue.py",
            ]),
            paths(&["README.md", "docs/one.md", "docs/three.md"]),
            paths(&["README.md", "docs/one.md"]),
            paths(&["docs/three.md"]),
            paths(&["docs/two.md", "tests/test_queue.py"]),
        ]
    );
    assert_eq!(report.claims.stated, 3);
    assert!(rejected_in(&report, "claims-stated").is_empty());
    assert_eq!(index_entries(&fixture, &report.run, "truncated").len(), 2);
    assert_verifies(fixture);
}

#[test]
fn a_claims_answer_over_one_file_cut_off_once_keeps_the_second_answer_and_names_the_file() {
    // The two files are split. The README alone is cut off, so it is asked once more with the added sentence, which asks for at
    // most 15 claims. Its second answer is kept, and the rejected list says that claims may be missing for the README.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", truncated("call-stated"));
    model.script("claims-stated", truncated("call-stated-readme"));
    model.script(
        "claims-stated",
        ok(
            "call-stated-again",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    model.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(
        rejected_in(&report, "claims-stated"),
        ["reply: the answer for README.md reached the output limit, so claims may be missing from it".to_owned()]
    );
    assert_eq!(report.claims.stated, 2);
    let stated = stated_requests(&model);
    assert_eq!(
        stated.len(),
        4,
        "the pair, the README cut off, its retry and the test file"
    );
    assert!(!instruction_text(&stated[1]).contains("at most 15 claims"));
    assert!(instruction_text(&stated[2]).contains("at most 15 claims"));
    assert!(!instruction_text(&stated[2]).contains("at most 30 claims"));
    assert_eq!(report.calls.failed, 2);
    assert_verifies(fixture);
}

#[test]
fn a_claims_file_cut_off_twice_is_refused_by_its_path_and_the_build_goes_on() {
    // The README is cut off, and its retry is cut off too. It is refused by its path, with the reason and a null reply, and the
    // test file's claims are kept.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", truncated("call-stated"));
    model.script("claims-stated", truncated("call-stated-readme"));
    model.script("claims-stated", truncated("call-stated-again"));
    model.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(
        stated_groups(&model),
        [
            paths(&["README.md", "tests/test_queue.py"]),
            paths(&["README.md"]),
            paths(&["README.md"]),
            paths(&["tests/test_queue.py"]),
        ]
    );
    assert_eq!(
        rejected_in(&report, "claims-stated"),
        ["README.md: the answer reached the output limit".to_owned()]
    );
    let record = cut_refusal_record(&fixture, &report, "README.md");
    assert!(record["reply"].is_null(), "{record}");
    assert_eq!(record["item"], "README.md");
    assert_eq!(report.claims.stated, 1);
    assert_eq!(report.calls.failed, 3);
    assert_verifies(fixture);
}

#[test]
fn a_claims_inferred_answer_cut_off_twice_is_refused_by_its_path_and_the_build_goes_on() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script("claims-inferred", truncated("call-inferred-cut"));
    model.script("claims-inferred", truncated("call-inferred-again"));
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(
        rejected_in(&report, "claims-inferred"),
        ["waiting_queue/__init__.py: the answer reached the output limit".to_owned()]
    );
    let record = cut_refusal_record(&fixture, &report, "waiting_queue/__init__.py");
    assert!(record["reply"].is_null(), "{record}");
    assert_eq!(report.claims.inferred, 0);
    assert_eq!(report.claims.stated, 1, "the stated claim is kept");
    let inferred = model
        .requests()
        .iter()
        .filter(|request| request.stage.as_str() == "claims-inferred")
        .count();
    assert_eq!(inferred, 2, "the cut answer and its retry");
    assert_verifies(fixture);
}

#[test]
fn a_resume_after_a_budget_stop_between_the_halves_asks_only_the_half_not_answered() {
    // The README half is answered, and the build stops at the test file's request, before its reply. The resume replays the
    // answered half and the cut answer, and asks only the test file. Its stated claims and rejected list are those of a build
    // that did not stop; the call identifiers may differ, as O28 records, so the network is not compared.
    let clean_fixture = Fixture::new(&[]);
    let clean_model = FakeModel::new();
    clean_model.script("claims-stated", truncated("call-stated"));
    clean_model.script(
        "claims-stated",
        ok(
            "call-stated-readme",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    clean_model.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&clean_model);
    let clean = run(&clean_fixture, &clean_model, &Runner::default()).expect("build");

    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script("claims-stated", truncated("call-stated"));
    first.script(
        "claims-stated",
        ok(
            "call-stated-readme",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    first.script("claims-stated", budget_stop());
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    assert_eq!(
        stopped.stopped.clone().expect("stopped").stage,
        "claims-stated"
    );
    assert_eq!(
        stated_groups(&first).len(),
        3,
        "the cut request, the README and the stopped test file"
    );

    let second = FakeModel::new();
    second.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&second);
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");
    assert_eq!(resumed.stopped, None, "{:?}", resumed.stopped);
    assert_eq!(
        stated_groups(&second),
        [paths(&["tests/test_queue.py"])],
        "the cut request and the README are not sent again"
    );
    assert_eq!(resumed.calls.replayed, 1, "the README's answer is replayed");
    assert_eq!(resumed.claims.stated, clean.claims.stated);
    assert_eq!(
        rejected_in(&resumed, "claims-stated"),
        rejected_in(&clean, "claims-stated")
    );
    assert_verifies(fixture);
    assert_verifies(clean_fixture);
}

#[test]
fn a_crash_between_the_halves_of_a_cut_claims_answer_resumes_to_the_same_network() {
    // The process is killed after the README's half is answered, before the test file's request is priced or journaled. The
    // resume replays the cut answer and the README's answer, asks only the test file, and writes the network of a build that
    // was not killed.
    let scripted = || {
        let model = FakeModel::new();
        model.script("claims-stated", truncated("call-stated"));
        model.script(
            "claims-stated",
            ok(
                "call-stated-readme",
                10_000,
                cited_reply("the queue is full 1"),
            ),
        );
        model.script(
            "claims-stated",
            ok(
                "call-stated-tests",
                10_000,
                cited_reply("the queue is full 2"),
            ),
        );
        no_checks_rest(&model);
        model
    };
    let clean_fixture = Fixture::new(&[]);
    let clean = run(&clean_fixture, &scripted(), &Runner::default()).expect("build");
    assert_eq!(clean.stopped, None);

    let fixture = Fixture::new(&[]);
    let model = scripted();
    let nonces = CounterNonce::default();
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_on(
            &fixture,
            &CrashBefore {
                inner: &model,
                stage: "claims-stated",
                nth: 3,
                seen: Cell::new(0),
            },
            &Runner::default(),
            &nonces,
            None,
        )
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run_id = only_run(&fixture);
    let resumed = run_on(&fixture, &model, &Runner::default(), &nonces, Some(&run_id))
        .expect("resumed build");
    assert_eq!(resumed.stopped, None, "{:?}", resumed.stopped);
    assert_eq!(
        stated_groups(&model),
        [
            paths(&["README.md", "tests/test_queue.py"]),
            paths(&["README.md"]),
            paths(&["tests/test_queue.py"]),
        ],
        "each request is sent once"
    );
    assert_eq!(resumed.network, clean.network, "the same network");
    assert_eq!(resumed.claims.stated, 2);
    assert_verifies(fixture);
    assert_verifies(clean_fixture);
}

#[test]
fn a_stop_in_a_later_stage_does_not_ask_a_cut_claims_answer_again() {
    // The stated stage completes with its cut answer's halves. The build stops at the inferred claims, a later stage, so the
    // resume asks no stated request and writes both halves' claims.
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script("claims-stated", truncated("call-stated"));
    first.script(
        "claims-stated",
        ok(
            "call-stated-readme",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    first.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    first.script("claims-inferred", budget_stop());
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    assert_eq!(
        stopped.stopped.clone().expect("stopped").stage,
        "claims-inferred"
    );

    let second = FakeModel::new();
    no_checks_rest(&second);
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");
    assert_eq!(resumed.stopped, None, "{:?}", resumed.stopped);
    assert!(
        stated_requests(&second).is_empty(),
        "the stated stage is not asked again"
    );
    assert_eq!(resumed.claims.stated, 2);
    assert!(rejected_in(&resumed, "claims-stated").is_empty());
    assert_eq!(index_entries(&fixture, &stopped.run, "truncated").len(), 1);
    assert_verifies(fixture);
}

#[test]
fn a_claims_request_voided_by_the_older_engine_is_asked_whole_once_more_and_then_split() {
    // The older engine stopped a claims stage on a second cut-off and wrote a `void` line for each of its two requests, after
    // their `truncated` lines. This emulates its index for one of them: the whole request is cut off, the build stops at the
    // test file's request, and a `void` line follows the `truncated` line of the whole request, as the older engine wrote it.
    // The resume asks the whole request once more. That answer is cut off, so it is split, and the README's answer is replayed.
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.script("claims-stated", truncated("call-stated"));
    first.script(
        "claims-stated",
        ok(
            "call-stated-readme",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    first.script("claims-stated", budget_stop());
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    let cut_key = index_entries(&fixture, &stopped.run, "truncated")[0]["key"]
        .as_str()
        .expect("a key")
        .to_owned();
    let index = index_path(&fixture, &stopped.run);
    let mut lines = fs::read_to_string(&index).expect("index");
    lines.push_str(&format!("{{\"key\":\"{cut_key}\",\"kind\":\"void\"}}\n"));
    fs::write(&index, lines).expect("write the void line");
    assert_eq!(index_entries(&fixture, &stopped.run, "void").len(), 1);

    let second = FakeModel::new();
    second.script("claims-stated", truncated("call-stated-whole"));
    second.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&second);
    let resumed =
        run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");
    assert_eq!(resumed.stopped, None, "{:?}", resumed.stopped);
    assert_eq!(
        stated_groups(&second),
        [
            paths(&["README.md", "tests/test_queue.py"]),
            paths(&["tests/test_queue.py"]),
        ],
        "the whole request is asked once more, and the README's answer is not"
    );
    assert_eq!(resumed.claims.stated, 2);
    assert!(rejected_in(&resumed, "claims-stated").is_empty());
    assert_verifies(fixture);
}

#[test]
fn the_same_claim_in_the_same_words_from_both_halves_is_written_once() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", truncated("call-stated"));
    model.script(
        "claims-stated",
        ok(
            "call-stated-readme",
            10_000,
            cited_reply("the queue is full"),
        ),
    );
    model.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full"),
        ),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(report.claims.stated, 1, "one claim, written once");
    assert!(rejected_in(&report, "claims-stated").is_empty());
    assert_verifies(fixture);
}

#[test]
fn a_stated_answer_that_fits_is_asked_once_over_every_file() {
    let fixture = Fixture::new(&[]);
    let model = happy_model();
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert_eq!(
        stated_groups(&model),
        [paths(&["README.md", "tests/test_queue.py"])]
    );
    assert!(index_entries(&fixture, &report.run, "truncated").is_empty());
    assert_verifies(fixture);
}

#[test]
fn a_cut_off_edges_or_fidelity_answer_stops_its_stage_writes_no_cut_line_and_a_resume_asks_again() {
    for stage in ["edges", "fidelity"] {
        let fixture = Fixture::new(&[]);
        let first = FakeModel::new();
        first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
        first.script(
            "claims-inferred",
            ok("call-inferred", 8_000, inferred_reply()),
        );
        first.script(
            "obligations",
            ok("call-obligations", 6_000, obligations_reply()),
        );
        if stage == "edges" {
            first.script("edges", truncated("call-edges"));
        } else {
            first.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
            first.script("fidelity", truncated("call-fidelity"));
        }
        let stopped = run(&fixture, &first, &Runner::default()).expect("a stop is a report");
        assert_eq!(stopped.stopped.clone().expect("stopped").stage, stage);
        assert_eq!(index_entries(&fixture, &stopped.run, "truncated").len(), 0);
        assert_eq!(stopped.calls.failed, 1);

        let second = happy_model();
        let resumed =
            run_with(&fixture, &second, &Runner::default(), Some(&stopped.run)).expect("resumed");
        assert_eq!(resumed.stopped, None, "{stage}");
        assert!(
            second
                .requests()
                .iter()
                .any(|request| request.stage.as_str() == stage),
            "{stage} is asked again"
        );
    }
}

#[test]
fn an_obligations_answer_cut_off_for_two_claims_is_asked_again_one_claim_at_a_time() {
    // The stage's first request carries both claims and is cut off. Its halves are asked as groups of one claim each, which
    // are numbered from 1 on their own, and the claims' obligations are the same as the uncut answer's.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script("obligations", truncated("call-obligations"));
    model.script(
        "obligations",
        ok(
            "call-first-claim",
            6_000,
            json!({"obligations": [
                {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "enqueue raises QueueFull"},
                {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "the size is unchanged"},
            ]}),
        ),
    );
    model.script(
        "obligations",
        ok(
            "call-second-claim",
            6_000,
            json!({"obligations": [
                {"claim": 1, "subject": "waiting_queue.WaitingQueue", "condition": "an item is enqueued", "guarantee": "the size is at most the capacity"},
            ]}),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-f1",
            3_000,
            fidelity_reply(&["part_of_claim", "stronger"], true),
        ),
    );
    model.script(
        "fidelity",
        ok("call-f2", 3_000, fidelity_reply(&["part_of_claim"], true)),
    );
    script_checks(&model, &happy_checks());
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    let sizes: Vec<usize> = model
        .requests()
        .iter()
        .filter(|request| request.stage.as_str() == "obligations")
        .map(|request| records_of(request).len())
        .collect();
    assert_eq!(
        sizes,
        [2, 1, 1],
        "the cut request has two claims, its halves one each"
    );
    assert_eq!(report.obligations.written, 2);
    assert_eq!(rejected_in(&report, "obligations"), Vec::<String>::new());
}

#[test]
fn a_claim_whose_obligations_are_cut_off_alone_has_none_and_is_listed_as_uncovered() {
    // The first claim is the one left of a cut group, so it is refused and has no obligation. The second claim's halves are
    // not cut. The first claim is derived once more, to nothing, and listed as uncovered.
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, inferred_reply()),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    model.script("obligations", truncated("call-obligations"));
    model.script("obligations", truncated("call-first-claim"));
    model.script(
        "obligations",
        ok("call-second-claim", 6_000, json!({"obligations": [
            {"claim": 1, "subject": "waiting_queue.WaitingQueue", "condition": "an item is enqueued", "guarantee": "the size is at most the capacity"},
        ]})),
    );
    model.script(
        "obligations",
        ok("call-rederive", 1_000, json!({"obligations": []})),
    );
    model.script(
        "fidelity",
        ok("call-f", 3_000, fidelity_reply(&["part_of_claim"], true)),
    );
    script_checks(&model, &[]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(
        rejected_in(&report, "obligations"),
        ["claim clm-0001: the answer reached the output limit".to_owned()]
    );
    assert_eq!(report.obligations.uncovered, ["clm-0001".to_owned()]);
    assert_eq!(report.obligations.written, 1);
}

#[test]
fn a_repair_of_a_reply_refused_as_a_whole_that_is_cut_off_asks_the_group_again_without_recording_the_reply()
 {
    // The first reply is refused as a whole, so its repair is the group's second request. Cut off, it leaves the group cut:
    // the group is split, and the whole-reply refusal is not recorded.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.whole_at = vec![1];
    reading.cut_at = vec![2];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(asked_sizes(&reading), [5, 5, 3, 2, 1, 4, 4, 5, 1]);
    assert_eq!(refusals_in(&report, "checks"), Vec::<String>::new());
    assert_eq!(report.checks.accepted, 20);
}

#[test]
fn a_one_item_group_refused_as_a_whole_whose_repair_is_cut_off_is_refused_once_with_a_null_reply() {
    // The second checks group has one obligation. Its first reply is refused as a whole, so nothing is accepted and no
    // `reply` refusal is recorded. Its repair is cut off, so the group is refused as its one item, with a null reply.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.whole_at = vec![2];
    reading.cut_at = vec![3];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(asked_sizes(&reading), [5, 1, 1, 4, 4, 5, 1]);
    let checks = refusals_in(&report, "checks");
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert!(
        checks[0].ends_with(": the answer reached the output limit"),
        "{checks:?}"
    );
    assert_eq!(report.checks.accepted, 19);
    let rejected = report
        .rejected
        .iter()
        .find(|item| item.reason == "the answer reached the output limit")
        .expect("the refusal");
    assert!(rejected.item.starts_with("obligation "), "{rejected:?}");
    let digest = Digest::from_hex(rejected.record.as_deref().expect("a record")).expect("digest");
    let record: Value =
        serde_json::from_slice(&fixture.store.get_rejected(&digest).expect("the record"))
            .expect("JSON");
    assert!(record["reply"].is_null(), "{record}");
    assert_eq!(record["item"], rejected.item.as_str());
}

#[test]
fn a_claims_reply_refused_as_a_whole_whose_repair_is_cut_off_is_split_with_no_reply_refusal() {
    // The first reply is refused as a whole and its repair is cut off, so the group is cut and split. The whole-reply refusal
    // is not recorded: nothing of the group was accepted, and its halves answer it (O87, O99).
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        ok(
            "call-stated-malformed",
            10_000,
            json!({"claims": "malformed"}),
        ),
    );
    model.script("claims-stated", truncated("call-stated-repair"));
    model.script(
        "claims-stated",
        ok(
            "call-stated-readme",
            10_000,
            cited_reply("the queue is full 1"),
        ),
    );
    model.script(
        "claims-stated",
        ok(
            "call-stated-tests",
            10_000,
            cited_reply("the queue is full 2"),
        ),
    );
    no_checks_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None, "{:?}", report.stopped);
    assert!(rejected_in(&report, "claims-stated").is_empty());
    assert_eq!(report.claims.stated, 2);
    assert_eq!(
        stated_groups(&model),
        [
            paths(&["README.md", "tests/test_queue.py"]),
            paths(&["README.md", "tests/test_queue.py"]),
            paths(&["README.md"]),
            paths(&["tests/test_queue.py"]),
        ]
    );
    assert_verifies(fixture);
}

#[test]
fn a_claims_inferred_answer_cut_off_once_names_its_file_in_the_missing_claims_entry() {
    let fixture = Fixture::new(&[]);
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    model.script("claims-inferred", truncated("call-inferred-cut"));
    happy_rest(&model);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(
        rejected_in(&report, "claims-inferred"),
        ["reply: the answer for waiting_queue/__init__.py reached the output limit, so claims may be missing from it".to_owned()]
    );
}

#[test]
fn a_resume_of_a_five_item_group_refused_as_a_whole_and_cut_off_asks_only_the_missing_groups() {
    // The first group's reply is refused as a whole and its repair is cut off, so the group is split into 3 and 2. The build
    // stops at the third group, and the resume asks only the groups that have no reply.
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut first = Reading::new(&model);
    first.whole_at = vec![1];
    first.cut_at = vec![2];
    first.stop_at = Some(6);
    let stopped = run_on(
        &fixture,
        &first,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a budget stop is a report");
    assert_eq!(stopped.stopped.clone().expect("stopped").stage, "checks");
    assert_eq!(asked_sizes(&first), [5, 5, 3, 2, 1, 4]);

    let rest = Reading::new(&model);
    let resumed = run_on(
        &fixture,
        &rest,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("resumed build");
    assert_eq!(resumed.stopped, None);
    assert_eq!(asked_sizes(&rest), [4, 4, 5, 1]);
    assert_eq!(refusals_in(&resumed, "checks"), Vec::<String>::new());
    assert_eq!(resumed.checks.accepted, 20);
}

#[test]
fn an_uninterrupted_cut_off_build_and_a_killed_and_resumed_one_give_the_same_network_and_rejected_records()
 {
    // The build is killed in its tenth check run, as in the test of the same network without a cut-off answer. A kill in a
    // check run makes no model call, so the resumed run's call identifiers are the uninterrupted run's. (A budget stop at a
    // model call changes the network, as O28 records, so it is not used here.)
    let rejected_of = |report: &BuildReport| {
        report
            .rejected
            .iter()
            .map(|item| {
                (
                    item.stage.clone(),
                    item.item.clone(),
                    item.reason.clone(),
                    item.record.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let cut_off = |report: &BuildReport| {
        rejected_of(report)
            .into_iter()
            .filter(|(_, _, reason, _)| reason == "the answer reached the output limit")
            .count()
    };
    // Each run has its own model, since a fake model's scripted replies are used up by the run that asks for them.
    fn cut_at_two(model: &FakeModel) -> Reading<'_> {
        let mut reading = Reading::new(model);
        reading.cut_at = vec![2];
        reading
    }
    let clean_model = thirty_five_model();
    let killed_model = thirty_five_model();
    let uninterrupted = Fixture::new(&[]);
    let clean_checks = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: None,
    };
    let clean = run_on(
        &uninterrupted,
        &cut_at_two(&clean_model),
        &clean_checks,
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(cut_off(&clean), 1, "one cut-off refusal");

    let fixture = Fixture::new(&[]);
    let nonces = CounterNonce::default();
    let killer = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: Some(10),
    };
    let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
        run_on(&fixture, &cut_at_two(&killed_model), &killer, &nonces, None)
    }));
    assert!(crashed.is_err(), "the build was killed");
    let run = only_run(&fixture);
    let resumer = Killer {
        inner: &Runner::default(),
        runs: Cell::new(0),
        kill_at: None,
    };
    let resumed = run_on(
        &fixture,
        &cut_at_two(&killed_model),
        &resumer,
        &nonces,
        Some(&run),
    )
    .expect("resumed");
    assert_eq!(resumed.stopped, None);
    assert_eq!(resumed.network, clean.network);
    assert_eq!(rejected_of(&resumed), rejected_of(&clean));
}

/// The instruction of the repair that follows a checks reply, which names what the reply got wrong.
fn repair_instruction(model: &FakeModel) -> String {
    let requests = model.requests();
    let repair = requests
        .iter()
        .filter(|request| request.stage.as_str() == "checks")
        .nth(1)
        .expect("a repair request");
    repair
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Instruction(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_mixed_reply_keeps_its_checks_and_lists_its_reason_without_a_repair() {
    // The first request lists its first obligation as inexpressible (O94) and answers the other four in full. The listed
    // obligation is a gap: it is counted and listed with its reason, and no repair asks for it.
    let baseline_model = thirty_five_model();
    let baseline = run_on(
        &Fixture::new(&[]),
        &Reading::new(&baseline_model),
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    let fixture = Fixture::new(&[]);
    let model = thirty_five_model();
    let mut reading = Reading::new(&model);
    reading.inexpressible_at = vec![1];
    let report = run_on(
        &fixture,
        &reading,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(report.checks.inexpressible, 1);
    assert_eq!(refusals_in(&report, "checks"), Vec::<String>::new());
    let listed: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| item.contains("cannot be expressed: "))
        .collect();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0].starts_with("obligation "), "{listed:?}");
    assert!(
        listed[0].ends_with("cannot be expressed: no trace can show it without the clock"),
        "{listed:?}"
    );
    assert!(
        reading
            .checks_calls
            .borrow()
            .iter()
            .all(|(_, repair)| !repair),
        "a reason is an answer, so nothing is repaired"
    );
    assert_eq!(
        report.checks.accepted + 1,
        baseline.checks.accepted,
        "the listed obligation is a gap"
    );
}

#[test]
fn an_obligation_both_checked_and_listed_is_refused_and_its_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let bad = json!({
        "inexpressible": [{"obligation": 1, "reason": "no trace can show it"}],
        "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())],
    });
    let model = model_with_checks(&[bad, enqueue_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert!(
        repair_instruction(&model)
            .contains("obligation 1 is both checked and listed as inexpressible: give one of them"),
        "the repair names the refusal"
    );
    assert_eq!(report.checks.inexpressible, 0);
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn an_empty_reason_is_refused_and_its_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let bad = json!({"inexpressible": [{"obligation": 1, "reason": "  "}], "checks": []});
    let model = model_with_checks(&[bad, enqueue_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert!(
        repair_instruction(&model)
            .contains("the reason is empty: say why the obligation cannot be expressed"),
        "the repair names the refusal"
    );
    assert_eq!(report.checks.inexpressible, 0);
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn a_second_reason_for_an_obligation_is_refused_and_the_first_is_kept() {
    // Two reasons for one obligation are two answers: the first is kept and listed, and the second is refused (O94). No
    // repair is asked, since the reply is well formed.
    let fixture = Fixture::new(&[]);
    let reply = json!({
        "inexpressible": [
            {"obligation": 1, "reason": "the clock is needed"},
            {"obligation": 1, "reason": "a retry is needed"},
        ],
        "checks": [],
    });
    let model = model_with_checks(&[reply]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(report.checks.inexpressible, 1);
    let refusals = refusals_in(&report, "checks");
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        refusals[0].ends_with(": a second answer for this obligation, which is refused"),
        "{refusals:?}"
    );
    let listed: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| item.contains("cannot be expressed: "))
        .collect();
    assert_eq!(listed.len(), 1, "{listed:?}");
    // The first given is kept, not the first in text order: "a retry is needed" sorts first.
    assert!(
        listed[0].ends_with("cannot be expressed: the clock is needed"),
        "{listed:?}"
    );
}

#[test]
fn an_inexpressible_entry_for_an_obligation_not_asked_is_refused_and_its_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let bad = json!({
        "inexpressible": [{"obligation": 9, "reason": "no trace can show it"}],
        "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())],
    });
    let model = model_with_checks(&[bad, enqueue_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert!(
        repair_instruction(&model).contains("obligation 9 is not in the list"),
        "the repair names the refusal"
    );
    assert_eq!(report.checks.inexpressible, 0);
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn an_extra_field_in_an_inexpressible_entry_is_refused_and_its_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let bad = json!({
        "inexpressible": [{"obligation": 1, "reason": "no trace can show it", "extra": true}],
        "checks": [],
    });
    let model = model_with_checks(&[bad, enqueue_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert!(
        repair_instruction(&model)
            .contains("the entry has the field `extra`, which is not allowed"),
        "the repair names the refusal"
    );
    assert_eq!(report.checks.inexpressible, 0);
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn an_extra_field_in_the_reply_is_refused_and_its_repair_is_accepted() {
    let fixture = Fixture::new(&[]);
    let bad = json!({
        "inexpressible": [],
        "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())],
        "notes": "the queue is full",
    });
    let model = model_with_checks(&[bad, enqueue_reply()]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert!(
        repair_instruction(&model)
            .contains("the reply has the field `notes`, which is not allowed"),
        "the repair names the refusal"
    );
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn a_long_reason_is_cut_in_the_report() {
    // The reason is kept for the report and the index, cut to 256 bytes and marked with `...` (O94), so a long reason cannot
    // fill the report.
    let fixture = Fixture::new(&[]);
    let long = "a".repeat(300);
    let reply = json!({"inexpressible": [{"obligation": 1, "reason": long}], "checks": []});
    let model = model_with_checks(&[reply]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(report.checks.inexpressible, 1);
    let listed: Vec<String> = rejected_in(&report, "checks")
        .into_iter()
        .filter(|item| item.contains("cannot be expressed: "))
        .collect();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0].ends_with("..."), "{listed:?}");
    assert!(!listed[0].contains(&"a".repeat(300)), "{listed:?}");
}

#[test]
fn a_check_beats_a_reason_for_the_same_obligation_given_in_another_reply() {
    // The first reply lists obligation 2 as inexpressible and checks obligation 1. It also names obligation 9, which is refused,
    // so the group is repaired. The repair checks obligation 2: the check is kept and the reason is refused (O94).
    let fixture = Fixture::new(&[]);
    let first = json!({
        "inexpressible": [
            {"obligation": 2, "reason": "the clock is needed"},
            {"obligation": 9, "reason": "no trace can show it"},
        ],
        "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())],
    });
    let repair = json!({
        "inexpressible": [],
        "checks": [
            check_item(1, enqueue_body(), enqueue_control(), enqueue_witness()),
            check_item(2, enqueue_body(), enqueue_control(), enqueue_witness()),
        ],
    });
    let model = model_with_fidelity(&["part_of_claim", "part_of_claim"], &[first, repair]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(report.checks.inexpressible, 0);
    assert_eq!(report.checks.accepted, 2);
    let second: Vec<String> = refusals_in(&report, "checks")
        .into_iter()
        .filter(|refusal| {
            refusal.ends_with(": a second answer for this obligation, which is refused")
        })
        .collect();
    assert_eq!(second.len(), 1, "{second:?}");
}

#[test]
fn identical_checks_for_one_obligation_are_merged_into_one() {
    let fixture = Fixture::new(&[]);
    let item = check_item(1, enqueue_body(), enqueue_control(), enqueue_witness());
    let reply = json!({"inexpressible": [], "checks": [item.clone(), item]});
    let model = model_with_checks(&[reply]);
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(refusals_in(&report, "checks"), Vec::<String>::new());
    assert_eq!(report.checks.accepted, 1);
}

#[test]
fn every_form_of_a_trace_is_stored_as_canonical_json() {
    // One body with each form of O90: a kept object, a repeat with a round, an assignment, bytes, a list, a map, a kept
    // exception read by one field, a kept value passed back, and a length of a class of the package that defines `__len__`
    // (`Quiet`, from `zextra.py`, which sorts after the file of the enqueue claim). The check is accepted and its stored body is the trace as written.
    let body = json!({"steps": [
        {"call": {"operation": "WaitingQueue.__init__", "args": [1]}, "expect": {"returns": null}, "observations": [], "save": "queue"},
        {"assign": {"name": "WaitingQueue.capacity", "value": 2}, "expect": {"returns": null}, "observations": []},
        {"repeat": {"times": 2, "steps": [
            {"call": {"operation": "WaitingQueue.enqueue", "args": [{"$round": {"plus": 1, "times": 2}}]}, "expect": {"returns": null}, "observations": []}
        ]}},
        {"call": {"operation": "waiting_queue.zextra.Quiet.__init__", "args": [1]}, "expect": {"returns": null}, "observations": []},
        {"call": {"operation": "WaitingQueue.enqueue", "args": [{"$bytes": "\u{0}\u{ff}"}]}, "expect": {"raises": "waiting_queue.QueueFull"}, "observations": [{"saved": "err.limit", "value": 1}], "save": "err"},
        {"call": {"operation": "WaitingQueue.enqueue", "args": [[1, {"k": 2}]]}, "expect": {"completes": true}, "observations": [], "save": "done"},
        {"call": {"operation": "WaitingQueue.enqueue", "args": [{"$saved": "queue"}]}, "expect": {"returns": null}, "observations": [{"length": "waiting_queue.zextra.Quiet", "value": 1}]}
    ]});
    let fixture = Fixture::new(&[("waiting_queue/zextra.py", EXTRA_CLASSES)]);
    let bad = json!({
        "inexpressible": [],
        "checks": [check_text(1, &body.to_string(), &enqueue_control().to_string(), &enqueue_witness().to_string())],
    });
    let model = model_with_checks(&[bad, enqueue_reply()]);
    // The extra file has one inferred call of its own, which claims nothing, after the file of the enqueue claim.
    model.script(
        "claims-inferred",
        ok("call-inferred-zextra", 8_000, json!({"claims": []})),
    );
    let report = run(&fixture, &model, &Runner::default()).expect("build");
    assert_eq!(report.stopped, None);
    assert_eq!(refusals_in(&report, "checks"), Vec::<String>::new());
    assert_eq!(report.checks.accepted, 1);
    let stored: Vec<String> = check_discharges(&fixture)
        .into_iter()
        .map(|(_, _, text)| text)
        .collect();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(
        serde_json::from_str::<Value>(&stored[0]).expect("the stored body is JSON"),
        body
    );
}

/// The identity of the scripted calls of these tests: Claude, as the Claude provider would report it.
fn claude_identity() -> ModelIdentity {
    ModelIdentity::new(
        ModelProvider::Anthropic,
        hypertrial_contracts::Text::new("claude-haiku-5-5").expect("a model name"),
    )
}

/// The identity of a model port: its provider, its model, and the effort the provider gives by default.
fn model_identity(provider: ModelProvider, model: &str) -> ModelIdentity {
    ModelIdentity::new(provider, Text::new(model).expect("a model name"))
}

#[test]
fn a_build_resumed_with_another_provider_model_or_effort_than_its_run_began_with_is_refused_before_any_call()
 {
    // The run began with OpenAI at its default effort, and stopped at the budget. The build's own check refuses a resume
    // that names another identity, with no call and no write, even where the CLI's check is not in the way (O102).
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.set_identity(model_identity(ModelProvider::OpenAi, "gpt-6.1-terra"));
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    first.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(10_000),
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    assert!(stopped.stopped.is_some(), "the first build stopped");

    let others = [
        ModelIdentity::new(
            ModelProvider::Anthropic,
            Text::new("claude-haiku-5-5").expect("model"),
        ),
        model_identity(ModelProvider::Anthropic, "claude-sonnet-5-5"),
        ModelIdentity::recorded(
            ModelProvider::OpenAi,
            Text::new("gpt-6.1-terra").expect("model"),
            Some(Text::new("medium").expect("effort")),
        ),
    ];
    for other in others {
        let second = FakeModel::new();
        second.set_identity(other.clone());
        happy_rest(&second);
        let refused = run_with(&fixture, &second, &Runner::default(), Some(&stopped.run));
        let reason = match refused {
            Err(BuildError::Input(reason)) => reason,
            unexpected => panic!("a refused resume is an input error, got {unexpected:?}"),
        };
        assert!(
            reason.starts_with(
                "run run-0001 began with provider openai, model gpt-6.1-terra, effort xhigh; this resume names "
            ),
            "{reason}"
        );
        assert!(second.requests().is_empty(), "{other}: no call was sent");
    }
}

#[test]
fn a_finished_build_is_returned_whatever_identity_its_resume_names() {
    let fixture = Fixture::new(&[]);
    let first = FakeModel::new();
    first.set_identity(model_identity(ModelProvider::OpenAi, "gpt-6.1-terra"));
    first.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    first.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(10_000),
        }),
    );
    let stopped = run(&fixture, &first, &Runner::default()).expect("a budget stop is a report");
    let finish = FakeModel::new();
    finish.set_identity(model_identity(ModelProvider::OpenAi, "gpt-6.1-terra"));
    happy_rest(&finish);
    let finished = run_with(&fixture, &finish, &Runner::default(), Some(&stopped.run))
        .expect("the resume finishes the run");
    assert_eq!(finished.stopped, None);

    let other = FakeModel::new();
    other.set_identity(model_identity(ModelProvider::Anthropic, "claude-haiku-5-5"));
    let repeat = run_with(&fixture, &other, &Runner::default(), Some(&stopped.run))
        .expect("a finished run is returned as stored, whatever identity is named (O102)");
    assert_eq!(repeat.network, finished.network);
    assert!(other.requests().is_empty(), "no call was sent");
}

// ---------------------------------------------------------------------------------------------------------------------
// O106: a pair of Sources Disagree whose answer is cut off at the output limit.
// ---------------------------------------------------------------------------------------------------------------------

/// The sentence the second request of a cut-off pair adds (O106).
const AFTER_CUT: &str = "reply with a short answer";

/// The extra files of the four-claim fixture. Their third line is [`CHANGELOG_LINE`], which the claims cite.
const NOTES: &str = "# Notes\n\nThe queue keeps the new item when it is full.\n";

/// A stated claim about `enqueue` that cites `path` at its third line. Its guarantee ends in `letter`, which names the claim in
/// the Sources Disagree answers.
fn claim_on(path: &str, letter: char) -> Value {
    let quote = if path == "README.md" {
        "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged."
    } else {
        CHANGELOG_LINE
    };
    json!({
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": format!("the queue is full, claim {letter}"),
        "guarantee": format!("enqueue keeps the new item, claim {letter}"),
        "citations": [{"path": path, "start": 3, "end": 3, "quote": quote}],
        "assumptions": [],
    })
}

/// The third line of `path`, as a passage: the one `stated_reply` quotes for README.md, and [`CHANGELOG_LINE`] elsewhere.
fn line_three(path: &str) -> Value {
    if path == "README.md" {
        readme_passage()
    } else {
        json!({"path": path, "start": 3, "end": 3, "quote": CHANGELOG_LINE})
    }
}

/// One way the model answers a Sources Disagree request: cut off at the output limit, with a passage that is not in its file
/// (so the reply is refused and repaired), or with a judgement.
#[derive(Clone, Copy)]
enum Answer {
    Cut,
    Refused,
    Judged,
}

/// A pair of Sources Disagree, by the letters of its claims, with the answers it has left.
type PairState = ((char, char), Vec<Answer>);

/// A model that answers the Sources Disagree requests by the pair of claims each judges, and leaves every other stage to
/// `inner`. The pairs are numbered in the order their first request is sent. Pair `k` answers its requests from `plan[k]`, in
/// order, and a request past the plan is judged. The pairs are named by the letters of their claims (see [`claim_on`]).
struct Judging<'m> {
    inner: &'m FakeModel,
    plan: Vec<Vec<Answer>>,
    /// The pairs in the order they were first asked, each with the answers it has left.
    pairs: RefCell<Vec<PairState>>,
    /// Every Sources Disagree request, in the order it was sent.
    requests: RefCell<Vec<ModelRequest>>,
}

impl<'m> Judging<'m> {
    fn new(inner: &'m FakeModel, plan: Vec<Vec<Answer>>) -> Self {
        Self {
            inner,
            plan,
            pairs: RefCell::new(Vec::new()),
            requests: RefCell::new(Vec::new()),
        }
    }

    /// How many Sources Disagree requests were sent for pair `k`, in all the runs this model answered.
    fn asked(&self, k: usize) -> usize {
        let pairs = self.pairs.borrow();
        let Some((letters, _)) = pairs.get(k) else {
            return 0;
        };
        self.requests
            .borrow()
            .iter()
            .filter(|request| letters_of(request) == *letters)
            .count()
    }

    /// The pair with the letters `letters`, numbered when it is first asked.
    fn answers_of(&self, letters: (char, char)) -> Answer {
        let mut pairs = self.pairs.borrow_mut();
        let index = match pairs.iter().position(|(known, _)| *known == letters) {
            Some(index) => index,
            None => {
                let planned = self.plan.get(pairs.len()).cloned().unwrap_or_default();
                pairs.push((letters, planned));
                pairs.len() - 1
            }
        };
        let answers = &mut pairs[index].1;
        if answers.is_empty() {
            Answer::Judged
        } else {
            answers.remove(0)
        }
    }
}

/// The letters of the two claims of a Sources Disagree request, in alphabetical order.
fn letters_of(request: &ModelRequest) -> (char, char) {
    let mut letters: Vec<char> = records_of(request)
        .iter()
        .map(|record| {
            record["statement"]["guarantee"]
                .as_str()
                .and_then(|text| text.chars().last())
                .expect("a claim's guarantee ends in its letter")
        })
        .collect();
    letters.sort_unstable();
    (letters[0], letters[1])
}

/// The instruction text of a request, all its instructions in order.
fn instructions(request: &ModelRequest) -> String {
    request
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Instruction(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The paths of the files a request includes, in order.
fn included_paths(request: &ModelRequest) -> Vec<String> {
    request
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Included(included) => Some(included.path().as_str().to_owned()),
            _ => None,
        })
        .collect()
}

impl ModelCalls for Judging<'_> {
    fn identity(&self) -> ModelIdentity {
        claude_identity()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        self.inner.worst_case(request)
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        if request.stage.as_str() != "sources-disagree" {
            return self.inner.call(request);
        }
        self.requests.borrow_mut().push(request.clone());
        let paths = included_paths(request);
        let value = match self.answers_of(letters_of(request)) {
            Answer::Cut => {
                return Err(ModelCallError::Truncated {
                    call: request.call.clone(),
                    charged: Cost::from_micro_dollars(CUT_CHARGE),
                });
            }
            Answer::Refused => disagreement(
                json!({"path": paths[0], "start": 3, "end": 3, "quote": "a line the file does not hold"}),
                line_three(&paths[1]),
            ),
            Answer::Judged => disagreement(line_three(&paths[0]), line_three(&paths[1])),
        };
        Ok(ModelReply {
            value,
            call: request.call.clone(),
            model: Text::new("claude-haiku-5-5").expect("model"),
            cost: Cost::from_micro_dollars(1_000),
        })
    }
}

/// A build whose stated claims are `claims`, each citing its file: README.md, CHANGELOG.md or one of the extra notes files,
/// which [`lettered_fixture`] adds. Its replies are scripted up to Sources Disagree, which a [`Judging`] model answers.
fn lettered_model(claims: &[(&str, char)]) -> FakeModel {
    let model = FakeModel::new();
    let stated: Vec<Value> = claims
        .iter()
        .map(|(path, letter)| claim_on(path, *letter))
        .collect();
    model.script(
        "claims-stated",
        ok("call-stated", 10_000, json!({"claims": stated})),
    );
    model.script(
        "claims-inferred",
        ok("call-inferred", 1_000, json!({"claims": []})),
    );
    for _ in 0..claims.len() * 4 {
        model.script("edges", ok("call-edges", 1_000, edges_reply(&[])));
        model.script(
            "obligations",
            ok("call-obligations", 1_000, json!({"obligations": []})),
        );
    }
    model
}

/// The fixture for [`lettered_model`]: CHANGELOG.md and the notes files named, so that every claim cites its own file.
fn lettered_fixture(notes: &[&str]) -> Fixture {
    let mut extra = vec![("CHANGELOG.md", CHANGELOG)];
    extra.extend(notes.iter().map(|path| (*path, NOTES)));
    Fixture::new(&extra)
}

/// The count a stop's reason ends with: the pairs lost to answers cut off, as the stage gives it.
fn lost_in(reason: &str) -> usize {
    reason
        .rsplit(':')
        .next()
        .and_then(|count| count.trim().parse().ok())
        .expect("the reason ends with the count")
}

#[test]
fn a_pair_cut_off_once_is_judged_by_its_second_answer_which_alone_says_the_sentence() {
    let fixture = lettered_fixture(&[]);
    let model = lettered_model(&[("README.md", 'A'), ("CHANGELOG.md", 'B')]);
    let judging = Judging::new(&model, vec![vec![Answer::Cut]]);
    let report = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a build");
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.suspected.len(), 1, "{:?}", report.suspected);
    assert!(report.sources_cut_off.is_empty());
    let requests = judging.requests.borrow().clone();
    assert_eq!(requests.len(), 2, "the cut answer and its second request");
    let sentence = AFTER_CUT;
    assert!(
        !instructions(&requests[0]).contains(sentence),
        "the first request keeps its bytes"
    );
    assert!(
        instructions(&requests[1]).contains(sentence),
        "the second request says it"
    );
    assert_eq!(requests[0].prompt_version, requests[1].prompt_version);
    let engine = EngineReport::from_build(&report).expect("the engine report");
    let bytes = engine.canonical_json().expect("canonical");
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(
        value.get("sources_cut_off").is_none(),
        "a report with no lost pair keeps its bytes"
    );
}

#[test]
fn a_pair_cut_off_twice_is_listed_and_the_build_still_completes_with_the_next_pair() {
    let fixture = lettered_fixture(&["NOTES-A.md", "NOTES-B.md"]);
    let model = lettered_model(&[
        ("README.md", 'A'),
        ("CHANGELOG.md", 'B'),
        ("NOTES-A.md", 'C'),
        ("NOTES-B.md", 'D'),
    ]);
    let judging = Judging::new(&model, vec![vec![Answer::Cut, Answer::Cut]]);
    let report = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a build");
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(
        report.sources_cut_off.len(),
        1,
        "{:?}",
        report.sources_cut_off
    );
    let lost = &report.sources_cut_off[0];
    assert_eq!(lost.claims.len(), 2);
    assert_eq!(lost.sources.len(), 2);
    assert_eq!(report.suspected.len(), 5, "the other five pairs are judged");
    assert_eq!(judging.asked(0), 2, "the lost pair asked twice");
    assert_eq!(judging.asked(1), 1, "the next pair is asked, and judged");
    let revision = fixture.revision();
    let stored = stored_report(&fixture.store, &revision).expect("stored");
    let stored: Value = serde_json::from_slice(&stored).expect("json");
    assert_eq!(stored["sources_cut_off"][0]["claims"], json!(lost.claims));
    assert_eq!(stored["sources_cut_off"][0]["sources"], json!(lost.sources));
}

#[test]
fn a_stage_of_two_pairs_both_cut_off_twice_stops_at_the_second_and_a_resume_asks_them_again() {
    let fixture = lettered_fixture(&[]);
    // README.md and CHANGELOG.md, then README.md again: the pairs of A and B, and of B and C, have two files, and the pair of A
    // and C has one file, so it has no candidate.
    let model = lettered_model(&[
        ("README.md", 'A'),
        ("CHANGELOG.md", 'B'),
        ("README.md", 'C'),
    ]);
    let judging = Judging::new(
        &model,
        vec![
            vec![Answer::Cut, Answer::Cut],
            vec![Answer::Cut, Answer::Cut],
        ],
    );
    let stopped = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "sources-disagree");
    assert_eq!(lost_in(&stop.reason), 2, "{}", stop.reason);
    assert_eq!(judging.asked(0), 2);
    assert_eq!(judging.asked(1), 2);
    assert_eq!(stopped.network, None);
    let resumed = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("the resumed build");
    assert!(resumed.stopped.is_none(), "{:?}", resumed.stopped);
    assert_eq!(resumed.suspected.len(), 2);
    assert!(resumed.sources_cut_off.is_empty());
    assert_eq!(judging.asked(0), 3, "the voided pair is asked again");
    assert_eq!(judging.asked(1), 3, "the other voided pair is asked again");
}

#[test]
fn the_only_pair_of_a_build_cut_off_twice_stops_it_and_a_resume_asks_it_again() {
    let fixture = lettered_fixture(&[]);
    let model = lettered_model(&[("README.md", 'A'), ("CHANGELOG.md", 'B')]);
    let judging = Judging::new(&model, vec![vec![Answer::Cut, Answer::Cut]]);
    let stopped = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "sources-disagree");
    assert_eq!(lost_in(&stop.reason), 1, "{}", stop.reason);
    assert_eq!(judging.asked(0), 2);
    let sent = judging.requests.borrow().len();
    let resumed = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("the resumed build");
    assert!(resumed.stopped.is_none(), "{:?}", resumed.stopped);
    assert_eq!(resumed.suspected.len(), 1);
    let resumed_requests = judging.requests.borrow()[sent..].to_vec();
    assert_eq!(
        resumed_requests.len(),
        1,
        "the voided first request is asked again, and judged"
    );
    assert!(
        !instructions(&resumed_requests[0]).contains(AFTER_CUT),
        "the resume sends the first request, which keeps its bytes"
    );
    assert_eq!(
        judging.asked(0),
        3,
        "the voided pair is asked again, and judged"
    );
}

/// The four-claim fixture of the limit: six pairs, numbered in the order their first requests are sent (see [`Judging`]).
fn four_claims() -> (Fixture, FakeModel) {
    let fixture = lettered_fixture(&["NOTES-A.md", "NOTES-B.md"]);
    let model = lettered_model(&[
        ("README.md", 'A'),
        ("CHANGELOG.md", 'B'),
        ("NOTES-A.md", 'C'),
        ("NOTES-B.md", 'D'),
    ]);
    (fixture, model)
}

#[test]
fn four_pairs_skip_a_lost_pair_go_on_and_stop_at_the_third_lost_pair() {
    let (fixture, model) = four_claims();
    let judging = Judging::new(
        &model,
        vec![
            vec![Answer::Cut, Answer::Cut],
            vec![],
            vec![Answer::Refused, Answer::Cut],
            vec![Answer::Cut, Answer::Cut],
        ],
    );
    let stopped = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a stop is a report");
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(stop.stage, "sources-disagree");
    assert_eq!(lost_in(&stop.reason), 3, "{}", stop.reason);
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(|k| judging.asked(k)),
        [2, 1, 2, 2, 0, 0],
        "the stage skips the lost pairs and goes on, and the pairs after the third are not asked"
    );
    // The lost pairs' requests are voided, so a resume asks them again. The judged pair is replayed and is not asked again.
    let resumed = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("the resumed build");
    assert!(resumed.stopped.is_none(), "{:?}", resumed.stopped);
    assert_eq!(resumed.suspected.len(), 6, "{:?}", resumed.suspected);
    assert!(resumed.sources_cut_off.is_empty());
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(|k| judging.asked(k)),
        [3, 1, 3, 3, 1, 1],
        "a resume asks the voided pairs once more and makes no call for the judged pair"
    );
}

/// Drops the last transfer of a run's journal, as a run killed after a cut-off answer was indexed and before its transfer was
/// written would leave the journal.
fn drop_last_transfer(fixture: &Fixture, run: &RecordId) {
    let path = fixture
        .state
        .join("targets")
        .join(TARGET)
        .join("runs")
        .join(run.as_str())
        .join("journal.jsonl");
    let text = fs::read_to_string(&path).expect("journal");
    let mut lines: Vec<&str> = text.lines().collect();
    let position = lines
        .iter()
        .rposition(|line| line.contains("\"kind\":\"transfer\""))
        .expect("a transfer");
    lines.remove(position);
    fs::write(&path, lines.join("\n") + "\n").expect("rewrite the journal");
}

/// The voids of a run's index.
fn voids(fixture: &Fixture, run: &RecordId) -> usize {
    fs::read_to_string(index_path(fixture, run))
        .expect("index")
        .matches("\"kind\":\"void\"")
        .count()
}

/// Removes the voids of a run's index, as a run killed after its stop was written and before its voids were would leave it.
/// Returns how many lines it removed.
fn drop_voids(fixture: &Fixture, run: &RecordId) -> usize {
    let path = index_path(fixture, run);
    let text = fs::read_to_string(&path).expect("index");
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.contains("\"kind\":\"void\""))
        .collect();
    let dropped = text.lines().count() - kept.len();
    fs::write(&path, kept.join("\n") + "\n").expect("rewrite the index");
    dropped
}

/// The build of one pair cut off twice, stopped at the limit of one: the stop every crash test below resumes.
fn stopped_at_the_only_pair() -> (Fixture, FakeModel, BuildReport) {
    let fixture = lettered_fixture(&[]);
    let model = lettered_model(&[("README.md", 'A'), ("CHANGELOG.md", 'B')]);
    let judging = Judging::new(&model, vec![vec![Answer::Cut, Answer::Cut]]);
    let stopped = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a stop is a report");
    (fixture, model, stopped)
}

/// A crash between a cut-off line and its transfer: the resume replays both answers with no call, stops with the same reason,
/// charges each answer once, and the next resume asks the lost pair again (O106).
#[test]
fn a_crash_between_a_cut_off_line_and_its_transfer_resumes_with_no_call_and_asks_again_after_its_stop()
 {
    let (fixture, model, stopped) = stopped_at_the_only_pair();
    let stop = stopped.stopped.clone().expect("stopped");
    let spent = journal_spent(&fixture, &stopped.run);
    // A run killed after the second answer was indexed as cut off, and before its transfer, has no stop and no voids yet.
    assert_eq!(drop_voids(&fixture, &stopped.run), 2);
    drop_last_transfer(&fixture, &stopped.run);
    let judging = Judging::new(&model, vec![]);

    let resumed = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("a stop is a report");
    assert!(judging.requests.borrow().is_empty(), "no call");
    assert_eq!(
        resumed.stopped.as_ref().map(|stop| stop.reason.as_str()),
        Some(stop.reason.as_str()),
        "the same stop"
    );
    assert_eq!(
        journal_spent(&fixture, &stopped.run),
        spent,
        "each answer is charged once, at its recorded charge"
    );
    assert_eq!(
        voids(&fixture, &stopped.run),
        2,
        "the resume writes the voids of the lost pair"
    );

    let again = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("the resumed build");
    assert!(again.stopped.is_none(), "{:?}", again.stopped);
    assert_eq!(again.suspected.len(), 1);
    assert_eq!(
        judging.requests.borrow().len(),
        1,
        "the lost pair is asked again, and judged"
    );
    assert_verifies(fixture);
}

/// A crash before the voids of a stop: the resume replays both lost answers with no call, stops with the same reason and writes
/// the voids, and the next resume asks the pair again (O106).
#[test]
fn a_crash_before_the_voids_of_a_stop_resumes_with_no_call_writes_them_and_asks_again_after() {
    let (fixture, model, stopped) = stopped_at_the_only_pair();
    let stop = stopped.stopped.clone().expect("stopped");
    assert_eq!(
        drop_voids(&fixture, &stopped.run),
        2,
        "both requests of the lost pair were voided"
    );
    let judging = Judging::new(&model, vec![]);

    let resumed = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("a stop is a report");
    assert!(judging.requests.borrow().is_empty(), "no call");
    assert_eq!(
        resumed.stopped.as_ref().map(|stop| stop.reason.as_str()),
        Some(stop.reason.as_str()),
        "the same stop"
    );

    let again = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        Some(&stopped.run),
    )
    .expect("the resumed build");
    assert!(again.stopped.is_none(), "{:?}", again.stopped);
    assert_eq!(
        judging.requests.borrow().len(),
        1,
        "the voids were written, so the lost pair is asked again, and judged"
    );
    assert_verifies(fixture);
}

/// A pair refused twice leaves one rejected entry under its stage, and a pair judged after a refusal leaves none. With a pair cut
/// off twice, the pairs not judged are the lost one and the refused one, so a build counts two (O106).
#[test]
fn a_pair_refused_twice_leaves_one_rejected_entry_and_a_pair_judged_after_a_refusal_leaves_none() {
    let (fixture, model) = four_claims();
    let judging = Judging::new(
        &model,
        vec![
            vec![Answer::Refused, Answer::Refused],
            vec![Answer::Refused],
            vec![Answer::Cut, Answer::Cut],
            vec![],
        ],
    );
    let report = run_on(
        &fixture,
        &judging,
        &Runner::default(),
        &CounterNonce::default(),
        None,
    )
    .expect("a build");
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(
        report.sources_cut_off.len(),
        1,
        "{:?}",
        report.sources_cut_off
    );
    let refused = report
        .rejected
        .iter()
        .filter(|entry| entry.stage == "sources-disagree")
        .count();
    assert_eq!(refused, 1, "{:?}", report.rejected);
    assert_eq!(
        report.suspected.len(),
        4,
        "four of the six pairs are judged"
    );
}

#[test]
fn an_interrupted_build_refuses_a_fresh_duplicate_and_a_changed_cap_before_model_calls() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let model = happy_model();
    let runner = Runner::default();
    let nonces = CounterNonce::default();
    let fresh = build(&fixture.input(&model, &runner, &nonces));
    assert!(
        fresh.is_err(),
        "a fresh duplicate must be refused: {fresh:?}"
    );
    assert!(fresh.unwrap_err().to_string().contains("resume"));
    assert!(model.requests().is_empty());

    let different_cap = build(&BuildInput {
        resume: Some(&run_id),
        max_cost: Cost::from_micro_dollars(5_000_001),
        ..fixture.input(&model, &runner, &nonces)
    });
    let error = different_cap.expect_err("a changed cap must be refused");
    assert!(error.to_string().contains("spending cap"), "{error}");
    assert!(model.requests().is_empty(), "the cap check precedes calls");
}

/// A second local commit makes a distinct build key in the same evidence store.
fn next_revision(fixture: &Fixture) -> String {
    fs::write(
        fixture.repo.join("new-file.txt"),
        "second fixture revision\n",
    )
    .unwrap();
    git(&fixture.repo, &["add", "new-file.txt"]);
    git(
        &fixture.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "second"],
    );
    git(&fixture.repo, &["rev-parse", "HEAD"])
}

#[test]
fn an_unresolved_charge_in_another_run_holds_a_new_revision_before_provider_calls() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let journal = run_journal(&fixture, &run_id);
    let content = fs::read_to_string(&journal).unwrap();
    let intent = content.lines().next().unwrap();
    fs::write(&journal, format!("{intent}\n")).unwrap();
    let revision = next_revision(&fixture);
    let model = happy_model();
    let runner = Runner::default();
    let nonces = CounterNonce::default();
    let result = build(&BuildInput {
        revision: &revision,
        ..fixture.input(&model, &runner, &nonces)
    });
    match result {
        Ok(report) => {
            let stopped = report.stopped.expect("unresolved charge must stop the run");
            assert!(stopped.reason.contains("unresolved charge"), "{stopped:?}");
            assert!(report.network.is_none());
        }
        Err(error) => assert!(error.to_string().contains("unresolved"), "{error}"),
    }
    assert!(
        model.requests().is_empty(),
        "an unrelated revision must not trigger a provider call"
    );
}

#[test]
fn a_run_with_journal_entries_and_a_missing_or_torn_run_index_fails_closed() {
    for torn in [false, true] {
        let fixture = Fixture::new(&[]);
        let run_id = stopped_build(&fixture);
        let index = index_path(&fixture, &run_id);
        if torn {
            fs::write(&index, b"{\"kind\":\"run\"").unwrap();
        } else {
            fs::remove_file(&index).unwrap();
        }
        let revision = next_revision(&fixture);
        let model = happy_model();
        let runner = Runner::default();
        let nonces = CounterNonce::default();
        let result = build(&BuildInput {
            revision: &revision,
            ..fixture.input(&model, &runner, &nonces)
        });
        assert!(
            matches!(result, Err(BuildError::Store(_))),
            "torn={torn}: {result:?}"
        );
        assert!(model.requests().is_empty(), "torn={torn}: no model request");
    }
}

#[test]
fn a_torn_transfer_in_another_run_keeps_its_intent_unsettled() {
    let fixture = Fixture::new(&[]);
    let run_id = stopped_build(&fixture);
    let journal = run_journal(&fixture, &run_id);
    let text = fs::read_to_string(&journal).unwrap();
    let intent = text.lines().next().unwrap();
    fs::write(&journal, format!("{intent}\n{{\"kind\":\"transfer\"")).unwrap();
    let revision = next_revision(&fixture);
    let model = happy_model();
    let runner = Runner::default();
    let nonces = CounterNonce::default();
    let result = build(&BuildInput {
        revision: &revision,
        ..fixture.input(&model, &runner, &nonces)
    });
    match result {
        Ok(report) => {
            let stopped = report
                .stopped
                .expect("the torn transfer leaves an unresolved charge");
            assert!(stopped.reason.contains("unresolved charge"), "{stopped:?}");
            assert!(report.network.is_none());
        }
        Err(error) => assert!(error.to_string().contains("unresolved"), "{error}"),
    }
    assert!(model.requests().is_empty());
}
