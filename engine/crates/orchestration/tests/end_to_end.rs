//! End-to-end offline test of the v2 engine's loops on one fixture target: build (stages S0 to S9), check, a no-op revise,
//! an unrelated change, a defect change and a change that removes a subject. Every model reply and every check run is
//! scripted, and no model, container or network is used. The fixture target is `tests/fixtures/build/target`, and the
//! scripted replies and check runner are those of `tests/build.rs`, copied here so that this test stands alone.
//!
//! What the scripts decide, and what they do not. The defect step's finding comes from the scripted runner, which fails the
//! enqueue body (`Plan::FailBody`); the edit only removes the capacity guard that the scripted run then reports as failing.
//! So the step shows that a failing check on the changed revision is reported as one Behavior Changed finding and that the
//! claim it names is downgraded. It does not measure whether a real check run detects a real defect: that is the live run's
//! question (O45 in `docs/v2-orchestration.md`).
//!
//! Regenerating the goldens. `HYPERTRIAL_WRITE_GOLDEN=1 cargo test --test end_to_end` writes every golden file and then fails
//! on purpose: the test's end asserts that the variable is unset, so a run that only writes goldens never passes. This is
//! the intended method. Unset the variable and run the test again to compare the new goldens, and review the change as a
//! diff of the golden files.

use hypertrial_contracts::{
    Artifact, CheckResult, Common, Correspondence, Cost, Coverage, CoverageDegree, Digest, Method,
    Provenance, RecordId, Revision, RunOutcome, Text,
};
use hypertrial_orchestration::bars;
use hypertrial_orchestration::build::{BuildInput, Search, build};
use hypertrial_orchestration::fake::{CounterNonce, FakeModel};
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, ModelCallError, ModelReply,
    RunEnvironment, Stub, StubKind, StubOutcome,
};
use hypertrial_orchestration::report::{EngineReport, Environment, stored_report};
use hypertrial_orchestration::revise::{
    FindingEntry, Ports, ReviseError, ReviseReport, Revised, check, revise,
};
use hypertrial_orchestration::store::{JournalEntry, Store};
use hypertrial_repository::{ChangeSource, Language, Python, Repository, Snapshot};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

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
    /// The run reports a result for another identifier than the one it was given.
    WrongId,
}

/// A check runner that plans each run by the number of steps in its body. The fixture's enqueue check has three steps.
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

/// The enqueue checks have three body steps.
const ENQUEUE_STEPS: usize = 3;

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
            Plan::Pass | Plan::WrongId => (RunOutcome::Passed, RunOutcome::Failed, true),
            Plan::FailBody => (RunOutcome::Failed, RunOutcome::Failed, true),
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
    json!({"obligation": obligation, "body": body.to_string(), "failing_control": control.to_string(), "witness": witness.to_string()})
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

/// The check of the enqueue guard: the one `checks` call of the happy fixture. The class's capacity obligation is not asked
/// (O75, shape 4).
fn enqueue_reply() -> Value {
    json!({"inexpressible": [], "checks": [check_item(1, enqueue_body(), enqueue_control(), enqueue_witness())]})
}

/// The model's replies for the whole happy path, except the stated stage. Each stage's reply has a call identifier and a
/// cost in micro-dollars: the total is 37,000 micro-dollars over seven calls.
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
    // One checks call: the enqueue group. The class's obligation is not asked (O75, shape 4).
    model.script("checks", ok("call-checks", 5_000, enqueue_reply()));
}

/// The complete scripted happy path.
fn happy_model() -> FakeModel {
    let model = FakeModel::new();
    model.script("claims-stated", ok("call-stated", 10_000, stated_reply()));
    happy_rest(&model);
    model
}

/// A stub runner for the search. The stub of kind `survivor` lets every check's body pass, and every other kind kills it.
struct Stubs {
    inner: Runner,
    survivor: Option<StubKind>,
}

impl Stubs {
    fn new(survivor: Option<StubKind>) -> Self {
        Self {
            inner: Runner::default(),
            survivor,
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
        Ok(if self.survivor == Some(stub.kind) {
            StubOutcome::Survives
        } else {
            StubOutcome::Killed
        })
    }
}

const ENQUEUE_SUBJECT: &str = "waiting_queue.WaitingQueue.enqueue";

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

/// The golden reports, one per step, in `tests/fixtures/end_to_end/golden/`.
fn golden_path(step: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/end_to_end/golden")
        .join(format!("{step}.json"))
}

/// The languages of the target: Python.
fn languages() -> [&'static dyn Language; 1] {
    [&Python]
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

/// Copies a directory tree, leaving out the Git metadata.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("directory");
    for entry in fs::read_dir(from).expect("source") {
        let entry = entry.expect("entry");
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let target = to.join(&name);
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("file copied");
        }
    }
}

/// A change directory: the fixture's target with `edit` applied to it.
fn change(fixture: &Fixture, root: &Path, name: &str, edit: impl FnOnce(&Path)) -> PathBuf {
    let dir = root.join(name);
    copy_tree(&fixture.repo, &dir);
    edit(&dir);
    dir
}

/// The micro-dollars the run's journal charged, summed over its transfers.
fn journal_spent(store: &Store, run: &RecordId) -> u64 {
    store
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

/// The snapshot of the fixture's revision, exported to `out`.
fn base_snapshot(fixture: &Fixture, out: &Path) -> Snapshot {
    Repository::open(&fixture.repo)
        .expect("repository")
        .export(&fixture.revision(), out)
        .expect("export")
}

/// The store has no faults, and the step's own report is valid.
fn assert_no_faults(store: &Store, step: &str) {
    let report = store.verify();
    assert!(report.ok(), "{step}: {:?}", report.faults);
}

/// Compares a step's report with its golden file. With `HYPERTRIAL_WRITE_GOLDEN` set it writes the golden file instead, and
/// the test then fails, so that a run which only writes goldens can never pass (see the test's end).
fn assert_golden(step: &str, bytes: &[u8]) {
    let path = golden_path(step);
    if std::env::var_os("HYPERTRIAL_WRITE_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().expect("parent")).expect("golden directory");
        fs::write(&path, bytes).expect("golden written");
        return;
    }
    let golden = fs::read(&path).unwrap_or_else(|_| {
        panic!(
            "no golden report {}: run with HYPERTRIAL_WRITE_GOLDEN=1",
            path.display()
        )
    });
    assert_eq!(bytes, golden.as_slice(), "the golden report of {step}");
}

/// One run of the whole sequence, from scratch: each step's engine report, in order.
fn sequence() -> Vec<(&'static str, Vec<u8>)> {
    let fixture = Fixture::new(&[]);
    let work = fixture.scratch.join("work");
    fs::create_dir_all(&work).expect("work directory");
    let mut steps = Vec::new();
    let mut spend_total = 0;

    // S0 to S9: the build, with the search on and the stub runs answered by the harness fake.
    let stubs = Stubs::new(Some(StubKind::Empty));
    let nonces = CounterNonce::default();
    let report = build(&BuildInput {
        repo: &fixture.repo,
        revision: &fixture.revision,
        package: PACKAGE,
        scratch: &fixture.scratch,
        store: &fixture.store,
        state: &fixture.state,
        target: TARGET,
        max_cost: Cost::from_micro_dollars(5_000_000),
        resume: None,
        models: &search_model(),
        checks: &stubs,
        nonces: &nonces,
        search: Search::On { max_stub_runs: 10 },
    })
    .expect("build");
    assert!(report.stopped.is_none(), "the build completes");
    let bytes = EngineReport::from_build(&report)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_golden("build", &bytes);
    let gaps = bars::gaps(&EngineReport::from_build(&report).expect("report"));
    assert_eq!(
        (gaps.survivors, gaps.survivors_with_proposal),
        (1, 1),
        "the Gaps bar's survivor"
    );
    assert!(
        !gaps.all_evaluated(),
        "the held-back verdicts are not evaluated"
    );
    assert_eq!(
        stored_report(&fixture.store, &fixture.revision()).expect("stored"),
        bytes,
        "the stored report of the build"
    );
    let journal = journal_spent(&fixture.store, &report.run);
    assert_eq!(
        journal,
        report.model_cost.micro_dollars(),
        "the spend is the journal sum"
    );
    spend_total += journal;
    assert_no_faults(&fixture.store, "build");
    steps.push(("build", bytes));

    let base = base_snapshot(&fixture, &work.join("base"));
    let languages = languages();

    // The check of the built network at its own revision: every check runs once.
    let checks = Runner::default();
    let ports = Ports {
        runner: &checks,
        nonces: &nonces,
        languages: &languages,
    };
    let checked = check(&fixture.store, &fixture.revision(), &base, &ports).expect("check");
    // One check: the class's claim has no accepted check, since its obligation is not asked (O75, shape 4).
    assert_eq!(checked.check_runs, 1, "every check runs once");
    assert!(checked.check_errors.is_empty());
    let bytes = EngineReport::from_check(&checked)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_golden("check", &bytes);
    assert_eq!(
        stored_report(&fixture.store, &fixture.revision()).expect("stored"),
        bytes,
        "the stored report of the check"
    );
    assert_no_faults(&fixture.store, "check");
    steps.push(("check", bytes));

    // A no-op revise: the change is the base itself. It writes nothing, runs nothing and calls no model.
    let before = tree_bytes(&fixture.state);
    let repository = Repository::open(&fixture.repo).expect("repository");
    let out = work.join("out-noop");
    let noop = revise(
        &fixture.store,
        &fixture.revision(),
        &base,
        ChangeSource::Commit {
            repository: &repository,
            revision: &fixture.revision,
        },
        &out,
        &ports,
        None,
    )
    .map(made)
    .expect("no-op revise");
    assert_eq!(noop.revision, fixture.revision());
    assert_eq!(
        noop.network,
        fixture.store.head(&fixture.revision()).unwrap().unwrap()
    );
    assert!(noop.already_applied);
    assert_eq!(noop.check_runs, 0);
    assert_eq!(noop.model_cost.micro_dollars(), 0, "no model call");
    assert_eq!(
        noop.identity.carried, noop.identity.previous,
        "every claim carries"
    );
    assert!(noop.identity.orphans.is_empty() && noop.findings.is_empty());
    assert!(bars::identity(&noop).carries_all());
    assert_eq!(tree_bytes(&fixture.state), before, "nothing is written");
    let bytes = EngineReport::from_revise(&noop)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_golden("noop", &bytes);
    // The no-op writes no report, so the head's stored report is still the check's: it is not the no-op's own report.
    let checked = steps
        .iter()
        .find(|(step, _)| *step == "check")
        .map(|(_, bytes)| bytes.clone())
        .expect("the check's report");
    assert_eq!(
        stored_report(&fixture.store, &fixture.revision()).expect("stored"),
        checked,
        "after the no-op, the stored report is the check's"
    );
    assert_ne!(bytes, checked, "the no-op's own report is not stored");
    steps.push(("noop", bytes));

    // A comment outside the cited lines leaves symbols intact. The whole-file citation still changes,
    // so its directly and transitively dependent claims retain identity but lose current source support.
    let comment = change(&fixture, &work, "unrelated", |dir| {
        append(
            &dir.join("waiting_queue/__init__.py"),
            "\n# The queue is documented above.\n",
        );
    });
    let runner = Runner::default();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let unrelated = revise(
        &fixture.store,
        &fixture.revision(),
        &base,
        ChangeSource::Directory(&comment),
        &work.join("out-unrelated"),
        &ports,
        None,
    )
    .map(made)
    .expect("unrelated revise");
    assert_eq!(unrelated.check_runs, 1, "every check of the base runs once");
    assert_changed_source(&unrelated);
    assert_eq!(unrelated.identity.carried, unrelated.identity.previous);
    assert!(unrelated.identity.orphans.is_empty());
    assert!(unrelated.findings.is_empty(), "{:?}", unrelated.findings);
    assert!(bars::identity(&unrelated).carries_all());
    assert_eq!(bars::findings(&unrelated).total(), 0);
    spend_total += unrelated.model_cost.micro_dollars();
    let bytes = EngineReport::from_revise(&unrelated)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_golden("unrelated", &bytes);
    assert_eq!(
        stored_report(&fixture.store, &unrelated.revision).expect("stored"),
        bytes,
        "the stored report of the unrelated change"
    );
    assert_no_faults(&fixture.store, "unrelated");
    steps.push(("unrelated", bytes));

    // A defect: the enqueue body no longer guards the capacity, and its check fails. One Behavior Changed finding, on the
    // stated claim about enqueue, which is then no longer corroborated.
    let defect = change(&fixture, &work, "defect", |dir| {
        replace(
            &dir.join("waiting_queue/__init__.py"),
            "        if len(self._items) >= self.capacity:\n            raise QueueFull(item)\n",
            "",
        );
    });
    let failing = Runner::with(&[(ENQUEUE_STEPS, Plan::FailBody)]);
    let ports = Ports {
        runner: &failing,
        nonces: &nonces,
        languages: &languages,
    };
    let defected = revise(
        &fixture.store,
        &fixture.revision(),
        &base,
        ChangeSource::Directory(&defect),
        &work.join("out-defect"),
        &ports,
        None,
    )
    .map(made)
    .expect("defect revise");
    assert_changed_source(&defected);
    assert_eq!(defected.findings.len(), 1, "{:?}", defected.findings);
    assert!(matches!(
        &defected.findings[0],
        FindingEntry::BehaviorChanged { claim, .. } if claim.as_str() == "clm-0001"
    ));
    assert_eq!(
        defected.downgraded,
        vec![RecordId::new("clm-0001").expect("claim")]
    );
    assert_eq!(bars::findings(&defected).total(), 1);
    assert_eq!(
        bars::recheck(&defected).check_runs,
        1,
        "the enqueue check only"
    );
    let bytes = EngineReport::from_revise(&defected)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_golden("defect", &bytes);
    assert_eq!(
        stored_report(&fixture.store, &defected.revision).expect("stored"),
        bytes,
        "the stored report of the defect"
    );
    assert_no_faults(&fixture.store, "defect");
    steps.push(("defect", bytes));

    // A change that removes a subject: the enqueue method is gone, so the claims about it are orphans, kept and listed.
    // The check runner is the default one, which passes.
    let passing = Runner::default();
    let ports = Ports {
        runner: &passing,
        nonces: &nonces,
        languages: &languages,
    };
    let removed = change(&fixture, &work, "orphan", |dir| {
        replace(
            &dir.join("waiting_queue/__init__.py"),
            "    def enqueue(self, item):\n        if len(self._items) >= self.capacity:\n            raise QueueFull(item)\n        self._items.append(item)\n\n",
            "",
        );
    });
    let orphaned = revise(
        &fixture.store,
        &fixture.revision(),
        &base,
        ChangeSource::Directory(&removed),
        &work.join("out-orphan"),
        &ports,
        None,
    )
    .map(made)
    .expect("orphan revise");
    assert_changed_source(&orphaned);
    // The stated claim about enqueue, and the missing claim the search proposed for it.
    let orphans: Vec<&str> = orphaned
        .identity
        .orphans
        .iter()
        .map(|orphan| orphan.claim.as_str())
        .collect();
    assert_eq!(orphans, ["clm-0001", "clm-0003"], "{:?}", orphaned.identity);
    assert_eq!(bars::identity(&orphaned).orphans.len(), 2);
    let bytes = EngineReport::from_revise(&orphaned)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_golden("orphan", &bytes);
    assert_eq!(
        stored_report(&fixture.store, &orphaned.revision).expect("stored"),
        bytes,
        "the stored report of the orphan change"
    );
    assert_no_faults(&fixture.store, "orphan");
    steps.push(("orphan", bytes));

    assert_eq!(
        spend_total,
        journal_spent(&fixture.store, &report.run),
        "the total spend"
    );
    steps
}

fn append(path: &Path, text: &str) {
    let mut bytes = fs::read(path).expect("file");
    bytes.extend_from_slice(text.as_bytes());
    fs::write(path, bytes).expect("file written");
}

/// Replaces the one occurrence of `from` in the file, and fails when there is not exactly one.
fn replace(path: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(path).expect("file");
    assert_eq!(
        text.matches(from).count(),
        1,
        "the edit applies once to {}",
        path.display()
    );
    fs::write(path, text.replacen(from, to, 1)).expect("file written");
}

/// The report of a revise that ran. These tests never ask for the new checks, so a stored report is a fault.
fn made(revised: Revised) -> ReviseReport {
    match revised {
        Revised::Made(report) => *report,
        Revised::Stored(_) => panic!("a revise without the new checks returned a stored report"),
    }
}

#[test]
fn end_to_end_the_sequence_matches_its_golden_reports_and_is_byte_identical_from_scratch() {
    let first = sequence();
    let names: Vec<&str> = first.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        ["build", "check", "noop", "unrelated", "defect", "orphan"]
    );
    for (name, bytes) in &first {
        assert_golden(name, bytes);
    }
    assert!(
        std::env::var_os("HYPERTRIAL_WRITE_GOLDEN").is_none(),
        "the golden reports were written; unset HYPERTRIAL_WRITE_GOLDEN and run the test again to compare them"
    );
    let second = sequence();
    assert_eq!(
        first, second,
        "a second run from scratch gives the same bytes"
    );
}

/// A source digest covers the full file, and its hold propagates through dependencies.
fn assert_changed_source(report: &ReviseReport) {
    assert_eq!(
        serde_json::to_value(&report.missing_sources).expect("missing source report"),
        json!([{ "path": "waiting_queue/__init__.py", "reason": "content_changed", "claims": ["clm-0001", "clm-0002"] }]),
    );
}

/// A check runner under another harness: it checks as [`Runner`] does, and reports another harness digest.
struct AnotherHarness(Runner);

impl CheckRunner for AnotherHarness {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(b"another harness"),
            image_id: "image-test".to_owned(),
        }
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.0.run_check(snapshot, check, inputs)
    }
}

#[test]
fn a_base_whose_head_is_a_build_is_refused_under_another_harness_with_the_builds_environment() {
    let fixture = Fixture::new(&[]);
    let work = fixture.scratch.join("work");
    fs::create_dir_all(&work).expect("work directory");
    let nonces = CounterNonce::default();
    // The build's head has no stored report: its environment is read from its run manifest.
    let report = build(&BuildInput {
        repo: &fixture.repo,
        revision: &fixture.revision,
        package: PACKAGE,
        scratch: &fixture.scratch,
        store: &fixture.store,
        state: &fixture.state,
        target: TARGET,
        max_cost: Cost::from_micro_dollars(5_000_000),
        resume: None,
        models: &happy_model(),
        checks: &Runner::default(),
        nonces: &nonces,
        search: Search::Off,
    })
    .expect("build");
    assert!(report.stopped.is_none(), "the build completes");
    let base = base_snapshot(&fixture, &work.join("base"));
    let changed = change(&fixture, &work, "comment", |dir| {
        append(&dir.join("waiting_queue/__init__.py"), "\n# a comment\n");
    });
    let before = tree_bytes(&fixture.state);
    let another = AnotherHarness(Runner::default());
    let languages = languages();
    let ports = Ports {
        runner: &another,
        nonces: &nonces,
        languages: &languages,
    };
    let error = revise(
        &fixture.store,
        &fixture.revision(),
        &base,
        ChangeSource::Directory(&changed),
        &work.join("out-comment"),
        &ports,
        None,
    )
    .map(made)
    .expect_err("refused under another harness");
    let ReviseError::Environment {
        base: named,
        recorded,
        runner,
        successor,
    } = &error
    else {
        panic!("an environment refusal, got {error}");
    };
    assert_eq!(named, &fixture.revision());
    assert_eq!(
        recorded.as_deref(),
        Some(&Environment {
            harness_sha256: Digest::of_bytes(b"harness"),
            image_id: "image-test".to_owned(),
        }),
        "the environment of the build's run"
    );
    assert_eq!(
        **runner,
        Environment {
            harness_sha256: Digest::of_bytes(b"another harness"),
            image_id: "image-test".to_owned(),
        }
    );
    assert_eq!(successor, &None);
    assert_eq!(
        tree_bytes(&fixture.state),
        before,
        "nothing is written, ids.json included"
    );
}

#[test]
fn a_base_whose_head_is_a_build_is_revised_under_the_same_environment() {
    let fixture = Fixture::new(&[]);
    let work = fixture.scratch.join("work");
    fs::create_dir_all(&work).expect("work directory");
    let nonces = CounterNonce::default();
    let built = build(&BuildInput {
        repo: &fixture.repo,
        revision: &fixture.revision,
        package: PACKAGE,
        scratch: &fixture.scratch,
        store: &fixture.store,
        state: &fixture.state,
        target: TARGET,
        max_cost: Cost::from_micro_dollars(5_000_000),
        resume: None,
        models: &happy_model(),
        checks: &Runner::default(),
        nonces: &nonces,
        search: Search::Off,
    })
    .expect("build");
    assert!(built.stopped.is_none(), "the build completes");
    let base = base_snapshot(&fixture, &work.join("base"));
    let changed = change(&fixture, &work, "comment", |dir| {
        append(&dir.join("waiting_queue/__init__.py"), "\n# a comment\n");
    });
    let languages = languages();
    let runner = Runner::default();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let report = revise(
        &fixture.store,
        &fixture.revision(),
        &base,
        ChangeSource::Directory(&changed),
        &work.join("out-comment"),
        &ports,
        None,
    )
    .map(made)
    .expect("a revise under the environment the build recorded");
    assert_eq!(
        report.environment,
        Some(Environment {
            harness_sha256: Digest::of_bytes(b"harness"),
            image_id: "image-test".to_owned(),
        })
    );
    assert_no_faults(&fixture.store, "the revise under the same environment");
}

#[path = "continuous/mod.rs"]
mod continuous;
