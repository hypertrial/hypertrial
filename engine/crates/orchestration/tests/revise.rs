//! Offline tests of the check and revision loops. Each test builds a small target as directories in a temporary folder,
//! a hand-written network at revision 1, and a scripted check runner. Nothing touches a container, a model or the network.

use hypertrial_contracts::{
    Artifact, Assumption, AssumptionRef, AssumptionStatement, Basis, Check, CheckRef, CheckResult,
    Cites, Claim, ClaimRef, ClaimStatus, Common, Correspondence, Cost, Coverage, CoverageDegree,
    DependsOn, Derives, Digest, Discharges, LineRange, Method, Network, Obligation, ObligationRef,
    Provenance, Purpose, Record, RecordId, RelPath, RestsOn, Revision, RunOutcome, Source,
    SourceRef, SourceRole, Statement, Symbol, Text,
};
use hypertrial_orchestration::Error as StoreError;
use hypertrial_orchestration::fake::{CounterNonce, FakeModel};
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, IdKind, IdSource, ModelCallError,
    ModelIdentity, ModelProvider, ModelReply, Part, RunEnvironment,
};
use hypertrial_orchestration::report::{EngineReport, Environment, stored_report};
use hypertrial_orchestration::revise::{
    AmbiguityEntry, CheckReport, Extend, FindingEntry, GapEntry, Ledger, MissingReason,
    OrphanReasonEntry, Ports, ReviseError, ReviseReport, Revised, check, revise,
};
use hypertrial_orchestration::store::{
    NetworkManifest, NetworkOrigin, Previous, RecordRef, RunManifest, Store,
};
use hypertrial_repository::{ChangeSource, Language, Python, Snapshot};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

const TARGET: &str = "waiting-queue";
const ENQUEUE: &str = "waiting_queue.queue.WaitingQueue.enqueue";
const SIZE: &str = "waiting_queue.queue.WaitingQueue.size";
const CHECK_ENQUEUE: &str = "chk-enqueue-full";
const CHECK_SIZE: &str = "chk-size-reports";
/// A second check on the enqueue obligation, which only the tests that call `bootstrap_with_second_check` have.
const CHECK_ENQUEUE_AGAIN: &str = "chk-enqueue-again";
const CLAIM_ENQUEUE: &str = "clm-enqueue-rejects";
const CLAIM_SIZE: &str = "clm-size-reports";
/// The sentences the base network's enqueue claim and its obligation render to (`Sentence::for_claim` and
/// `Sentence::for_obligation`).
const ENQUEUE_SENTENCE: &str = "waiting_queue.queue.WaitingQueue.enqueue: when the queue is full, enqueue rejects the new item and leaves the size unchanged.";
const ENQUEUE_OBLIGATION_SENTENCE: &str = "Obligation for waiting_queue.queue.WaitingQueue.enqueue: when the queue is full, the size after enqueue equals the size before.";

// ---------------------------------------------------------------------------------------------------------------------
// Fixtures and workspaces
// ---------------------------------------------------------------------------------------------------------------------

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/revise")
        .join(relative)
}

/// Copies a directory tree. Only regular files and directories are expected in the fixtures.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create directory");
    for entry in fs::read_dir(from).expect("read fixture") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

/// A directory holding the base tree with `queue.py` replaced by the named variant. `base` keeps the base file.
fn change_tree(root: &Path, variant: &str) -> PathBuf {
    copy_tree(&fixture("base"), root);
    if variant != "base" {
        // The variant that does not parse is stored as `.py.txt`, so the repository's Python syntax check skips it.
        let named = fixture(&format!("changes/{variant}.py"));
        let path = if named.exists() {
            named
        } else {
            fixture(&format!("changes/{variant}.py.txt"))
        };
        let source = fs::read(path).expect("variant");
        fs::write(root.join("waiting_queue/queue.py"), source).expect("write variant");
    }
    root.to_path_buf()
}

/// One state directory with a store for the target.
struct Workspace {
    _dir: TempDir,
    state: PathBuf,
    store: Store,
}

impl Workspace {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let state = dir.path().join("state");
        let store = Store::create(&state, TARGET).expect("create store");
        Self {
            _dir: dir,
            state,
            store,
        }
    }

    fn scratch(&self, name: &str) -> PathBuf {
        self._dir.path().join(name)
    }

    fn target_dir(&self) -> PathBuf {
        self.state.join("targets").join(TARGET)
    }
}

/// The export of the base tree, read from the fixture.
fn base_snapshot(ws: &Workspace) -> Snapshot {
    Snapshot::copy_directory(&fixture("base"), &ws.scratch("base")).expect("base snapshot")
}

/// The revision of a directory snapshot: its digest.
fn directory_revision(snapshot: &Snapshot) -> Revision {
    Revision::new(&snapshot.digest().to_string()).expect("revision")
}

fn languages() -> [&'static dyn Language; 1] {
    [&Python]
}

/// Every file below `dir`, sorted, so that a test can check that nothing was written.
fn listing(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).expect("list") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

// ---------------------------------------------------------------------------------------------------------------------
// Scripted runner
// ---------------------------------------------------------------------------------------------------------------------

type Behaviour =
    Box<dyn Fn(&Snapshot, &Check, &CheckInputs) -> Result<CheckOutcome, CheckRunError>>;

/// A check runner that answers from a function, and counts every run it is asked for. Unlike `FakeChecks`, it builds each
/// outcome from the inputs it is given, so its result has the identifier and revision of the run.
struct Scripted {
    behaviour: Behaviour,
    runs: AtomicUsize,
}

impl Scripted {
    fn new(
        behaviour: impl Fn(&Snapshot, &Check, &CheckInputs) -> Result<CheckOutcome, CheckRunError>
        + 'static,
    ) -> Self {
        Self {
            behaviour: Box::new(behaviour),
            runs: AtomicUsize::new(0),
        }
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::Relaxed)
    }
}

impl CheckRunner for Scripted {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(b"harness"),
            image_id: "image-test".to_owned(),
        }
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        (self.behaviour)(snapshot, check, inputs)
    }
}

/// The symbols each check reaches: the symbol of its own subject, and the subjects it was asked about, as a real run does.
fn reached_by(check: &Check, subjects: &[Symbol]) -> Vec<Symbol> {
    let name = if matches!(
        check.common.id.as_str(),
        CHECK_ENQUEUE | CHECK_ENQUEUE_AGAIN
    ) {
        ENQUEUE
    } else {
        SIZE
    };
    let mut reached = vec![Symbol::new(name).expect("symbol")];
    reached.extend(subjects.iter().cloned());
    reached.sort();
    reached.dedup();
    reached
}

/// How a run's result is shaped: the outcome of its failing control, whether its witness reached the case, and how the
/// result corresponds to the code.
#[derive(Clone, Copy)]
struct Shape {
    control: RunOutcome,
    witness_reached: bool,
    correspondence: Correspondence,
}

/// The shape of the results the base network is built from: the control fails, the witness is reached, and the
/// correspondence is tested.
const COUNTING: Shape = Shape {
    control: RunOutcome::Failed,
    witness_reached: true,
    correspondence: Correspondence::Tested,
};

/// An outcome for a run that finished, with the [`COUNTING`] shape. The log names the check, the revision and the nonce.
fn ran(check: &Check, inputs: &CheckInputs, outcome: RunOutcome) -> CheckOutcome {
    shaped(check, inputs, outcome, COUNTING)
}

/// An outcome for a run that finished, with the given shape.
fn shaped(check: &Check, inputs: &CheckInputs, outcome: RunOutcome, shape: Shape) -> CheckOutcome {
    let log = format!(
        "{} at {} with {}\n",
        check.common.id, inputs.revision, inputs.nonce
    )
    .into_bytes();
    CheckOutcome {
        result: CheckResult {
            common: Common {
                id: inputs.result_id.clone(),
                revision: inputs.revision.clone(),
                provenance: Provenance::Engine,
            },
            outcome,
            control_outcome: shape.control,
            witness_reached: shape.witness_reached,
            artifact: Artifact::Source,
            method: check.method,
            coverage: Coverage::new(
                CoverageDegree::Sampled,
                reached_by(check, &inputs.subjects),
                Vec::new(),
            )
            .expect("coverage"),
            correspondence: shape.correspondence,
            log_digest: Digest::of_bytes(&log),
        },
        log,
    }
}

/// A check outcome whose log is `log`, which is what the harness writes for a run of the body (O108).
fn with_log(mut outcome: CheckOutcome, log: Vec<u8>) -> CheckOutcome {
    outcome.result.log_digest = Digest::of_bytes(&log);
    outcome.log = log;
    outcome
}

/// A harness log with one run, the body's, holding `steps`.
fn harness_log(entered: Value, steps: Vec<Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "runs": [{"role": "body", "report": {"entered": entered, "steps": steps}}]
    }))
    .expect("a log")
}

/// One step of a harness log, in its order in the body.
fn harness_step(
    index: usize,
    status: &str,
    last_mismatch: Value,
    call: Value,
    observations: Value,
) -> Value {
    json!({
        "index": index, "rounds": 1, "round": null, "status": status, "call": call,
        "observations": observations, "reached": [], "mismatch_reached": [], "last_mismatch": last_mismatch
    })
}

/// The log of the enqueue check's body when every step matches, as the base run writes it.
fn matched_log() -> Vec<u8> {
    let observed = json!([{"status": "matched", "outcome": {"status": "value", "value": 1}}]);
    harness_log(
        json!({
            "waiting_queue.queue.WaitingQueue.__init__": 0,
            "waiting_queue.queue.WaitingQueue.enqueue": 1
        }),
        vec![
            harness_step(
                0,
                "matched",
                Value::Null,
                json!({"status": "returned"}),
                json!([]),
            ),
            harness_step(
                1,
                "matched",
                Value::Null,
                json!({"status": "returned"}),
                observed.clone(),
            ),
            harness_step(
                2,
                "matched",
                Value::Null,
                json!({"status": "raised", "name": "waiting_queue.queue.QueueFull", "matches": ["waiting_queue.queue.QueueFull"], "message": ""}),
                observed,
            ),
        ],
    )
}

/// The log of the enqueue check's body when the constructor raises: the subject is never entered, and the two steps after
/// the raise are skipped.
fn constructor_raises_log() -> Vec<u8> {
    let skipped = |index: usize| {
        harness_step(
            index,
            "skipped",
            Value::Null,
            json!({"status": "missing"}),
            json!([{"status": "skipped", "reason": "the step did not run"}]),
        )
    };
    harness_log(
        json!({"waiting_queue.queue.WaitingQueue.__init__": 0}),
        vec![
            harness_step(
                0,
                "mismatched",
                json!(0),
                json!({"status": "raised", "name": "ValueError", "matches": [], "message": "capacity must not be one"}),
                json!([]),
            ),
            skipped(1),
            skipped(2),
        ],
    )
}

/// A check runner that writes the harness's logs for the enqueue check: the constructor raises when the source raises a
/// `ValueError` (the `init_raises` change), and every other run matches. The other checks write plain logs.
fn harness_logs() -> Scripted {
    harness_logs_with(matched_log, constructor_raises_log)
}

/// The harness runner, with `passing` as the log of a run that matches and `raising` as the log of a run whose constructor
/// raises.
fn harness_logs_with(passing: fn() -> Vec<u8>, raising: fn() -> Vec<u8>) -> Scripted {
    Scripted::new(move |snapshot, check, inputs| {
        if check.common.id.as_str() != CHECK_ENQUEUE {
            return Ok(ran(check, inputs, RunOutcome::Passed));
        }
        let text = snapshot
            .read_source("waiting_queue/queue.py", None)
            .expect("queue.py")
            .text;
        if text.contains("raise ValueError") {
            Ok(with_log(ran(check, inputs, RunOutcome::Failed), raising()))
        } else {
            Ok(with_log(ran(check, inputs, RunOutcome::Passed), passing()))
        }
    })
}

/// Every check passes.
fn all_pass() -> Scripted {
    Scripted::new(|_, check, inputs| Ok(ran(check, inputs, RunOutcome::Passed)))
}

/// A harness that reads the snapshot. The enqueue check fails when the capacity test uses `>`, as the regression variant
/// does. It passes otherwise, whether or not `enqueue` is defined: a missing subject is decision's to judge, not the
/// runner's.
fn judged_by_source() -> Scripted {
    Scripted::new(|snapshot, check, inputs| {
        let text = snapshot
            .read_source("waiting_queue/queue.py", None)
            .expect("queue.py")
            .text;
        if check.common.id.as_str() != CHECK_ENQUEUE {
            return Ok(ran(check, inputs, RunOutcome::Passed));
        }
        let regressed = text.contains("len(self.items) > self.capacity");
        let outcome = if regressed {
            RunOutcome::Failed
        } else {
            RunOutcome::Passed
        };
        Ok(ran(check, inputs, outcome))
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// The base network, hand-written at revision 1
// ---------------------------------------------------------------------------------------------------------------------

fn engine(id: &str, revision: &Revision) -> Common {
    Common {
        id: RecordId::new(id).expect("id"),
        revision: revision.clone(),
        provenance: Provenance::Engine,
    }
}

fn model(id: &str, revision: &Revision) -> Common {
    Common {
        id: RecordId::new(id).expect("id"),
        revision: revision.clone(),
        provenance: Provenance::Model {
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("claim-v1").expect("prompt"),
            call: RecordId::new(&format!("call-{id}")).expect("call"),
            cost: Cost::from_micro_dollars(1000),
        },
    }
}

fn id(value: &str) -> RecordId {
    RecordId::new(value).expect("id")
}

fn statement(subject: &str, condition: &str, guarantee: &str) -> Statement {
    Statement {
        subject: Symbol::new(subject).expect("symbol"),
        condition: Text::new(condition).expect("condition"),
        guarantee: Text::new(guarantee).expect("guarantee"),
    }
}

/// A check record from the contracts fixture, with its identifier and revision replaced. The trace is the fixture's.
fn check_record(check_id: &str, revision: &Revision) -> Record {
    check_record_observing(check_id, revision, json!([]))
}

/// The check record, with its constructor observing `constructor_observations` in place of none.
fn check_record_observing(
    check_id: &str,
    revision: &Revision,
    constructor_observations: Value,
) -> Record {
    let text = include_str!("../../contracts/tests/fixtures/waiting_queue.json");
    let values: Vec<serde_json::Value> = serde_json::from_str(text).expect("fixture");
    let mut value = values
        .into_iter()
        .find(|value| value["type"] == "check")
        .expect("fixture check");
    value["id"] = check_id.into();
    value["revision"] = revision.as_str().into();
    value["provenance"] = "engine".into();
    // The constructor is spelled through its module, which resolves at the base, and it observes nothing: an observation of
    // the constructor would switch rule B off, and the base-log tests of O108 need rule B on to show the fallback (O108).
    let constructor = &mut value["body"]["steps"][0];
    constructor["call"]["operation"] = "queue.WaitingQueue.__init__".into();
    constructor["observations"] = constructor_observations;
    Record::from_value(&value).expect("check record")
}

/// The network of the base revision, before any check has run: claims, obligations, sources, checks and edges.
fn base_records(revision: &Revision, base: &Snapshot) -> Vec<Record> {
    let digest = |path: &str| {
        base.file(&RelPath::new(path).expect("path"))
            .expect("file")
            .digest()
    };
    let source = |id: &str, path: &str, start: u32, end: u32, role: SourceRole| {
        Record::Source(Source {
            common: engine(id, revision),
            path: RelPath::new(path).expect("path"),
            lines: LineRange::new(start, end).expect("lines"),
            role,
            content_digest: digest(path),
        })
    };
    let enqueue_statement = statement(
        ENQUEUE,
        "the queue is full",
        "enqueue rejects the new item and leaves the size unchanged",
    );
    let size_statement = statement(
        SIZE,
        "the queue holds items",
        "size reports the number of items held",
    );
    let claim = |common: Common, subject: &str, basis: Basis, statement: Statement| {
        Record::Claim(
            Claim::new(
                common,
                Symbol::new(subject).expect("symbol"),
                basis,
                ClaimStatus::Observed,
                statement,
            )
            .expect("claim"),
        )
    };
    let obligation = |common: Common, statement: Statement| {
        Record::Obligation(Obligation::new(common, statement))
    };
    vec![
        source("src-spec", "docs/spec.md", 4, 4, SourceRole::Doc),
        source(
            "src-enqueue",
            "waiting_queue/queue.py",
            13,
            16,
            SourceRole::Code,
        ),
        source(
            "src-size",
            "waiting_queue/queue.py",
            18,
            19,
            SourceRole::Code,
        ),
        Record::Assumption(Assumption::new(
            engine("asm-single-thread", revision),
            AssumptionStatement {
                subject: Symbol::new(ENQUEUE).expect("symbol"),
                condition: Text::new("callers use the queue from one thread at a time")
                    .expect("text"),
            },
            Text::new("the queue is shared between concurrent callers").expect("text"),
        )),
        claim(
            model(CLAIM_ENQUEUE, revision),
            ENQUEUE,
            Basis::Stated,
            enqueue_statement.clone(),
        ),
        claim(
            model(CLAIM_SIZE, revision),
            SIZE,
            Basis::Inferred,
            size_statement.clone(),
        ),
        obligation(
            model("obl-enqueue-size", revision),
            statement(
                ENQUEUE,
                "the queue is full",
                "the size after enqueue equals the size before",
            ),
        ),
        obligation(
            model("obl-size-count", revision),
            statement(
                SIZE,
                "the queue holds items",
                "size equals the length of the items",
            ),
        ),
        check_record(CHECK_ENQUEUE, revision),
        check_record(CHECK_SIZE, revision),
        Record::Cites(Cites {
            common: engine("cites-enqueue-spec", revision),
            from: ClaimRef::new(id(CLAIM_ENQUEUE)),
            to: SourceRef::new(id("src-spec")),
        }),
        Record::Cites(Cites {
            common: engine("cites-enqueue-code", revision),
            from: ClaimRef::new(id(CLAIM_ENQUEUE)),
            to: SourceRef::new(id("src-enqueue")),
        }),
        Record::Cites(Cites {
            common: engine("cites-size-code", revision),
            from: ClaimRef::new(id(CLAIM_SIZE)),
            to: SourceRef::new(id("src-size")),
        }),
        Record::RestsOn(RestsOn {
            common: engine("rests-enqueue", revision),
            from: ClaimRef::new(id(CLAIM_ENQUEUE)),
            to: AssumptionRef::new(id("asm-single-thread")),
        }),
        Record::DependsOn(DependsOn {
            common: engine("depends-enqueue-size", revision),
            from: ClaimRef::new(id(CLAIM_ENQUEUE)),
            to: ClaimRef::new(id(CLAIM_SIZE)),
        }),
        Record::Derives(Derives {
            common: engine("derives-enqueue", revision),
            from: ClaimRef::new(id(CLAIM_ENQUEUE)),
            to: ObligationRef::new(id("obl-enqueue-size")),
        }),
        Record::Derives(Derives {
            common: engine("derives-size", revision),
            from: ClaimRef::new(id(CLAIM_SIZE)),
            to: ObligationRef::new(id("obl-size-count")),
        }),
        Record::Discharges(Discharges {
            common: engine("discharges-enqueue", revision),
            from: CheckRef::new(id(CHECK_ENQUEUE)),
            to: ObligationRef::new(id("obl-enqueue-size")),
        }),
        Record::Discharges(Discharges {
            common: engine("discharges-size", revision),
            from: CheckRef::new(id(CHECK_SIZE)),
            to: ObligationRef::new(id("obl-size-count")),
        }),
    ]
}

/// Writes records as the network of `revision` and moves its head there. Returns the network digest.
fn commit(store: &Store, revision: &Revision, snapshot: &Snapshot, records: &[Record]) -> Digest {
    let mut refs: Vec<RecordRef> = records
        .iter()
        .map(|record| RecordRef {
            id: record.id().clone(),
            digest: store.put_record(record).expect("put record"),
        })
        .collect();
    refs.sort_by(|a, b| a.id.cmp(&b.id));
    let manifest = NetworkManifest {
        revision: revision.clone(),
        origin: match snapshot.origin() {
            hypertrial_repository::Origin::Commit(_) => NetworkOrigin::Commit,
            _ => NetworkOrigin::Directory,
        },
        snapshot_digest: snapshot.digest(),
        previous: None,
        records: refs,
    };
    let digest = store.write_network(&manifest).expect("write network");
    store.set_head(revision, &digest).expect("set head");
    digest
}

/// Builds revision 1: the base records committed, then the check loop run once with every check passing. Returns the
/// revision and the snapshot it was made from.
fn bootstrap(ws: &Workspace) -> (Revision, Snapshot) {
    bootstrap_with(ws, &all_pass())
}

/// The base network with its checks run by `runner`.
fn bootstrap_with(ws: &Workspace, runner: &dyn CheckRunner) -> (Revision, Snapshot) {
    bootstrap_base(ws, base_snapshot(ws), runner, base_records)
}

/// The base network of `base`, with the records that `records` gives, and its checks run by `runner`.
fn bootstrap_base(
    ws: &Workspace,
    base: Snapshot,
    runner: &dyn CheckRunner,
    records: fn(&Revision, &Snapshot) -> Vec<Record>,
) -> (Revision, Snapshot) {
    let revision = directory_revision(&base);
    commit(&ws.store, &revision, &base, &records(&revision, &base));
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = Ports {
        runner,
        nonces: &nonces,
        languages: &languages,
    };
    let report = check(&ws.store, &revision, &base, &ports).expect("bootstrap check");
    assert_eq!(report.check_runs, 2);
    assert!(report.check_errors.is_empty());
    (revision, base)
}

fn run_revise(
    ws: &Workspace,
    base_revision: &Revision,
    base: &Snapshot,
    change: &Path,
    runner: &dyn CheckRunner,
) -> Result<ReviseReport, ReviseError> {
    let out = ws.scratch(&format!("out-{}", listing_key(change)));
    run_revise_into(ws, base_revision, base, change, runner, &out)
}

/// A revise whose output folder is `out`, which must not exist yet.
fn run_revise_into(
    ws: &Workspace,
    base_revision: &Revision,
    base: &Snapshot,
    change: &Path,
    runner: &dyn CheckRunner,
    out: &Path,
) -> Result<ReviseReport, ReviseError> {
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = Ports {
        runner,
        nonces: &nonces,
        languages: &languages,
    };
    revise(
        &ws.store,
        base_revision,
        base,
        ChangeSource::Directory(change),
        out,
        &ports,
        None,
    )
    .map(made)
}

/// The report of a revise without the new checks, which makes its report. A stored report would mean the revision was already
/// made, which no test of this helper repeats.
fn made(revised: Revised) -> ReviseReport {
    match revised {
        Revised::Made(report) => *report,
        Revised::Stored(_) => panic!("a revise without the new checks returned a stored report"),
    }
}

/// A name for an output directory, unique per change directory.
fn listing_key(change: &Path) -> String {
    change
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The network the report names, loaded from the store at the report's revision.
fn load(ws: &Workspace, revision: &Revision) -> Network {
    ws.store.load_network(revision).expect("load network").0
}

fn status_of(network: &Network, claim: &str) -> ClaimStatus {
    match network.get(&id(claim)) {
        Some(Record::Claim(claim)) => claim.status(),
        other => panic!("{claim} is not a claim: {other:?}"),
    }
}

fn results_of(network: &Network) -> Vec<&CheckResult> {
    network
        .records()
        .filter_map(|record| match record {
            Record::Result(result) => Some(result),
            _ => None,
        })
        .collect()
}

fn evidence_targets(network: &Network) -> BTreeMap<RecordId, RecordId> {
    network
        .records()
        .filter_map(|record| match record {
            Record::Evidences(edge) => Some((edge.from.id().clone(), edge.to.id().clone())),
            _ => None,
        })
        .collect()
}

fn claim_ids() -> Vec<RecordId> {
    let mut ids = vec![id(CLAIM_ENQUEUE), id(CLAIM_SIZE)];
    ids.sort();
    ids
}

/// Runs git in `dir` with a fixed identity, and returns its trimmed standard output.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn bootstrap_corroborates_both_claims() {
    let ws = Workspace::new();
    let (revision, _) = bootstrap(&ws);
    let network = load(&ws, &revision);
    assert_eq!(
        status_of(&network, CLAIM_ENQUEUE),
        ClaimStatus::Corroborated
    );
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Corroborated);
    assert_eq!(results_of(&network).len(), 2);
}

#[test]
fn no_op_change_runs_nothing_and_writes_nothing() {
    let ws = Workspace::new();
    let (revision, base) = bootstrap(&ws);
    let head = ws.store.head(&revision).expect("head");
    let before = listing(&ws.target_dir());

    let change = change_tree(&ws.scratch("change"), "base");
    let runner = all_pass();
    let report = run_revise(&ws, &revision, &base, &change, &runner).expect("no-op revise");

    assert_eq!(runner.runs(), 0, "no check may run");
    assert_eq!(report.check_runs, 0);
    assert_eq!(report.revision, revision);
    assert_eq!(Some(report.network), head);
    assert_eq!(report.identity.previous, claim_ids());
    assert_eq!(
        report.identity.carried,
        claim_ids(),
        "every claim is carried"
    );
    assert!(report.identity.orphans.is_empty());
    assert!(report.identity.removed.is_empty());
    assert!(report.findings.is_empty());
    assert_eq!(report.model_cost, Cost::from_micro_dollars(0));
    let engine = EngineReport::from_revise(&report).expect("engine report");
    let json: serde_json::Value =
        serde_json::from_slice(&engine.canonical_json().expect("canonical")).expect("JSON");
    assert_eq!(json["run"], serde_json::Value::Null, "a revise has no run");
    assert_eq!(
        json["search"],
        serde_json::Value::Null,
        "a revise runs no search"
    );
    assert_eq!(json["spent_usd"], "0.000000");
    assert_eq!(ws.store.head(&revision).expect("head"), head);
    assert_eq!(listing(&ws.target_dir()), before, "no file was written");
}

#[test]
fn behaviour_preserving_change_carries_every_claim_and_reissues_results() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "comment");
    let changed = Snapshot::copy_directory(&change, &ws.scratch("probe")).expect("probe");
    let new_revision = directory_revision(&changed);
    let runner = judged_by_source();
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert_eq!(report.revision, new_revision);
    assert_eq!(report.check_runs, 2, "every check of the base runs once");
    assert_eq!(runner.runs(), 2);
    assert_eq!(report.identity.previous, claim_ids());
    assert_eq!(report.identity.carried, claim_ids());
    assert!(report.identity.orphans.is_empty());
    assert!(report.findings.is_empty());
    assert!(report.check_errors.is_empty());
    assert!(
        !report
            .gaps
            .iter()
            .any(|gap| matches!(gap, GapEntry::CheckWithoutResult { .. }))
    );
    let unreached: Vec<&GapEntry> = report
        .gaps
        .iter()
        .filter(|gap| matches!(gap, GapEntry::UnreachedSymbol { .. }))
        .collect();
    assert!(
        unreached.contains(&&GapEntry::UnreachedSymbol {
            symbol: Symbol::new("waiting_queue.queue.QueueFull").expect("symbol"),
        }),
        "a symbol no check reaches is a gap"
    );
    assert!(
        !unreached.iter().any(
            |gap| matches!(gap, GapEntry::UnreachedSymbol { symbol } if symbol.as_str() == ENQUEUE)
        ),
        "a symbol a passing check reaches is not a gap"
    );

    let network = load(&ws, &report.revision);
    assert_eq!(network.revision(), Some(&new_revision));
    assert!(
        network
            .records()
            .all(|record| record.common().revision == new_revision)
    );
    // Both claims cite the changed code file. Fresh results remain visible, but cannot validate the earlier source.
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Observed);

    let results = results_of(&network);
    assert_eq!(
        results.len(),
        2,
        "results are issued again at the new revision"
    );
    assert!(
        results
            .iter()
            .all(|result| result.common.revision == new_revision)
    );
    let mut checks: Vec<RecordId> = evidence_targets(&network).into_values().collect();
    checks.sort();
    assert_eq!(checks, vec![id(CHECK_ENQUEUE), id(CHECK_SIZE)]);

    let succeeds: Vec<_> = network
        .records()
        .filter_map(|record| match record {
            Record::Succeeds(edge) => Some(edge),
            _ => None,
        })
        .collect();
    assert_eq!(succeeds.len(), 2);
    assert!(
        succeeds
            .iter()
            .all(|edge| edge.to_revision == base_revision)
    );
}

#[test]
fn regressed_check_raises_behavior_changed_and_keeps_the_claim_observed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "regression");
    let runner = judged_by_source();
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");

    assert_eq!(
        report.findings,
        vec![FindingEntry::BehaviorChanged {
            added_claim: false,
            claim: id(CLAIM_ENQUEUE),
            sentence: ENQUEUE_SENTENCE.to_owned(),
            checks: vec![id(CHECK_ENQUEUE)],
            obligations: vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()],
        }]
    );
    assert_eq!(
        report.identity.carried,
        claim_ids(),
        "a claim whose check changed still carries over"
    );
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Observed);
}

#[test]
fn a_break_before_the_subject_is_a_step_changed_and_its_claim_is_unchecked() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with(&ws, &harness_logs());
    let change = change_tree(&ws.scratch("change"), "init_raises");
    let report = run_revise(&ws, &base_revision, &base, &change, &harness_logs()).expect("revise");

    let [
        FindingEntry::StepChanged {
            operation,
            change,
            exception,
            check,
            added_claim,
            ..
        },
    ] = report.findings.as_slice()
    else {
        panic!("one step_changed finding, got {:?}", report.findings);
    };
    assert_eq!(operation, "waiting_queue.queue.WaitingQueue.__init__");
    assert_eq!(change, "raised");
    assert_eq!(exception.as_deref(), Some("ValueError"));
    assert_eq!(check, &id(CHECK_ENQUEUE));
    assert!(!added_claim);

    let [entry] = report.unchecked.as_slice() else {
        panic!("one unchecked entry, got {:?}", report.unchecked);
    };
    assert_eq!(entry.claim, id(CLAIM_ENQUEUE));
    assert_eq!(entry.sentence, ENQUEUE_SENTENCE);
    assert_eq!(entry.checks, vec![id(CHECK_ENQUEUE)]);
    assert_eq!(
        entry.obligations,
        vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()]
    );
    assert_eq!(entry.operation, "waiting_queue.queue.WaitingQueue.__init__");
    assert_eq!(entry.change, "raised");
    assert_eq!(entry.exception.as_deref(), Some("ValueError"));
    assert_eq!(
        report.identity.carried,
        claim_ids(),
        "the claim still carries over"
    );
}

/// The base of the property test: the fixture base, with `size` a property and the package re-exporting its class, so that
/// an observation of `WaitingQueue.size` resolves to the property (O108). The fixture base itself is unchanged.
fn property_base(ws: &Workspace) -> PathBuf {
    let root = ws.scratch("property-base");
    copy_tree(&fixture("base"), &root);
    let queue = fs::read_to_string(root.join("waiting_queue/queue.py")).expect("queue.py");
    let property = queue.replace(
        "    def size(self):\n",
        "    @property\n    def size(self):\n",
    );
    assert_ne!(property, queue, "the size method");
    fs::write(root.join("waiting_queue/queue.py"), property).expect("write queue.py");
    fs::write(
        root.join("waiting_queue/__init__.py"),
        "from waiting_queue.queue import QueueFull, WaitingQueue\n",
    )
    .expect("write __init__.py");
    root
}

/// The changed revision of the property test: the property's base, where the constructor raises, so no instance is left.
fn property_change(ws: &Workspace) -> PathBuf {
    let root = ws.scratch("property-change");
    copy_tree(&ws.scratch("property-base"), &root);
    let queue = fs::read_to_string(root.join("waiting_queue/queue.py")).expect("queue.py");
    let raising = queue.replace(
        "    def __init__(self, capacity):\n",
        "    def __init__(self, capacity):\n        raise ValueError(\"capacity is refused\")\n",
    );
    assert_ne!(raising, queue, "the constructor");
    fs::write(root.join("waiting_queue/queue.py"), raising).expect("write queue.py");
    root
}

/// The records of the property test: the base records, with the size check's constructor reading `WaitingQueue.size`, so
/// that the break at the constructor is a step that reads the property (O108).
fn property_records(revision: &Revision, base: &Snapshot) -> Vec<Record> {
    let mut records = base_records(revision, base);
    let at = records
        .iter()
        .position(|record| record.id().as_str() == CHECK_SIZE)
        .expect("the size check");
    records[at] = check_record_observing(
        CHECK_SIZE,
        revision,
        json!([{"name": "WaitingQueue.size", "value": 0}]),
    );
    records
}

/// The harness logs of the size check: a run whose constructor raises ValueError breaks at the constructor; every other run
/// matches, and enters the property at the constructor, which reads it.
fn size_harness() -> Scripted {
    Scripted::new(|snapshot, check, inputs| {
        if check.common.id.as_str() != CHECK_SIZE {
            return Ok(ran(check, inputs, RunOutcome::Passed));
        }
        let text = snapshot
            .read_source("waiting_queue/queue.py", None)
            .expect("queue.py")
            .text;
        if text.contains("raise ValueError") {
            Ok(with_log(
                ran(check, inputs, RunOutcome::Failed),
                size_raises_log(),
            ))
        } else {
            Ok(with_log(
                ran(check, inputs, RunOutcome::Passed),
                size_matches_log(),
            ))
        }
    })
}

/// The size check's log when every step matches: the constructor and the two `enqueue` steps read `size`, so the property is
/// entered by the constructor.
fn size_matches_log() -> Vec<u8> {
    let reading =
        |value: i64| json!([{"status": "matched", "outcome": {"status": "value", "value": value}}]);
    harness_log(
        json!({
            "waiting_queue.queue.WaitingQueue.__init__": 0,
            "waiting_queue.queue.WaitingQueue.size": 0,
            "waiting_queue.queue.WaitingQueue.enqueue": 1
        }),
        vec![
            harness_step(
                0,
                "matched",
                Value::Null,
                json!({"status": "returned"}),
                reading(0),
            ),
            harness_step(
                1,
                "matched",
                Value::Null,
                json!({"status": "returned"}),
                reading(1),
            ),
            harness_step(
                2,
                "matched",
                Value::Null,
                json!({"status": "raised", "name": "waiting_queue.queue.QueueFull", "matches": ["waiting_queue.queue.QueueFull"], "message": ""}),
                reading(1),
            ),
        ],
    )
}

/// The size check's log when the constructor raises ValueError: the instance is absent, so the reading of `size` is skipped,
/// and the steps after the constructor did not run. The property is never entered at the changed revision.
fn size_raises_log() -> Vec<u8> {
    let skipped = |reason: &str| json!([{"outcome": {"expected": {"form": true, "value": 0}, "reason": reason, "status": "skipped"}, "status": "skipped"}]);
    let absent = "the WaitingQueue instance was left absent by a mismatch";
    harness_log(
        json!({}),
        vec![
            harness_step(
                0,
                "mismatched",
                json!(0),
                json!({"status": "raised", "name": "ValueError", "matches": [], "message": "capacity is refused"}),
                skipped(absent),
            ),
            harness_step(
                1,
                "skipped",
                Value::Null,
                json!({"status": "skipped", "reason": absent}),
                skipped("the step did not run"),
            ),
            harness_step(
                2,
                "skipped",
                Value::Null,
                json!({"status": "skipped", "reason": absent}),
                skipped("the step did not run"),
            ),
        ],
    )
}

#[test]
fn a_property_read_by_the_constructor_that_now_raises_is_unchecked_and_not_a_behavior_change() {
    // The constructor reads `size` and now raises, so the instance is absent and the reading is skipped. The claim on `size`
    // is blocked by the one-step exception (O108): the base entered the property at the same break and the changed run never
    // did. The reader's properties make that hold, so without them the claim would be a behavior change.
    let ws = Workspace::new();
    let base_dir = property_base(&ws);
    let base_snapshot =
        Snapshot::copy_directory(&base_dir, &ws.scratch("base")).expect("base snapshot");
    let (base_revision, base) =
        bootstrap_base(&ws, base_snapshot, &size_harness(), property_records);
    let change = property_change(&ws);
    let report = run_revise(&ws, &base_revision, &base, &change, &size_harness()).expect("revise");

    assert!(
        !report.findings.iter().any(|finding| matches!(
            finding,
            FindingEntry::BehaviorChanged { claim, .. } if claim == &id(CLAIM_SIZE)
        )),
        "the claim on size is not a behavior change: {:?}",
        report.findings
    );
    let entries: Vec<_> = report
        .unchecked
        .iter()
        .filter(|entry| entry.claim == id(CLAIM_SIZE))
        .collect();
    let [entry] = entries.as_slice() else {
        panic!(
            "one unchecked entry for the claim on size, got {:?}",
            report.unchecked
        );
    };
    assert_eq!(entry.checks, vec![id(CHECK_SIZE)]);
    assert_eq!(entry.operation, "waiting_queue.queue.WaitingQueue.__init__");
    assert_eq!(entry.change, "raised");
    assert_eq!(entry.exception.as_deref(), Some("ValueError"));
}

#[test]
fn a_constructor_the_changed_revision_cannot_settle_is_named_as_the_base_names_it() {
    // At the changed revision the class is decorated by a function the engine cannot see through, so the constructor's
    // spelling settles to nothing there. The operation is the symbol it resolves to at the base revision (O108).
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with(&ws, &harness_logs());
    let change = change_tree(&ws.scratch("change"), "init_raises_decorated");
    let report = run_revise(&ws, &base_revision, &base, &change, &harness_logs()).expect("revise");

    let [FindingEntry::StepChanged { operation, .. }] = report.findings.as_slice() else {
        panic!("one step_changed finding, got {:?}", report.findings);
    };
    assert_eq!(operation, "waiting_queue.queue.WaitingQueue.__init__");
}

#[test]
fn a_repeat_of_the_revise_gives_the_same_step_changed_and_unchecked_entries() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with(&ws, &harness_logs());
    let change = change_tree(&ws.scratch("change"), "init_raises");
    let first = run_revise(&ws, &base_revision, &base, &change, &harness_logs()).expect("revise");
    assert!(
        !first.unchecked.is_empty(),
        "the first run leaves a claim unchecked"
    );

    let again = run_revise_into(
        &ws,
        &base_revision,
        &base,
        &change,
        &harness_logs(),
        &ws.scratch("out-again"),
    )
    .expect("the repeat");
    assert!(again.already_applied);
    assert_eq!(again.findings, first.findings);
    assert_eq!(again.unchecked, first.unchecked);
}

#[test]
fn an_unreadable_changed_log_leaves_the_check_direct() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with(&ws, &harness_logs());
    let change = change_tree(&ws.scratch("change"), "init_raises");
    let runner = harness_logs_with(matched_log, || b"the enqueue check ran\n".to_vec());
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert_eq!(
        report.findings,
        vec![FindingEntry::BehaviorChanged {
            added_claim: false,
            claim: id(CLAIM_ENQUEUE),
            sentence: ENQUEUE_SENTENCE.to_owned(),
            checks: vec![id(CHECK_ENQUEUE)],
            obligations: vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()],
        }]
    );
    assert!(report.unchecked.is_empty());
}

#[test]
fn a_base_log_that_the_reader_cannot_get_leaves_the_check_direct() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with(&ws, &harness_logs());
    let network = load(&ws, &base_revision);
    let targets = evidence_targets(&network);
    let base_log = results_of(&network)
        .into_iter()
        .find(|result| targets.get(&result.common.id) == Some(&id(CHECK_ENQUEUE)))
        .expect("the base result of the enqueue check")
        .log_digest;
    let change = change_tree(&ws.scratch("change"), "init_raises");
    let ledger = Unreadable {
        inner: &ws.store,
        network: None,
        log: Some(base_log),
    };
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = harness_logs();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let report = revise(
        &ledger,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-missing"),
        &ports,
        None,
    )
    .map(made)
    .expect("revise");
    assert_eq!(
        report.findings,
        vec![FindingEntry::BehaviorChanged {
            added_claim: false,
            claim: id(CLAIM_ENQUEUE),
            sentence: ENQUEUE_SENTENCE.to_owned(),
            checks: vec![id(CHECK_ENQUEUE)],
            obligations: vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()],
        }]
    );
    assert!(report.unchecked.is_empty());
}

#[test]
fn an_unreadable_base_log_leaves_the_check_direct() {
    let ws = Workspace::new();
    let unreadable = || b"the enqueue check ran\n".to_vec();
    let (base_revision, base) =
        bootstrap_with(&ws, &harness_logs_with(unreadable, constructor_raises_log));
    let change = change_tree(&ws.scratch("change"), "init_raises");
    let report = run_revise(&ws, &base_revision, &base, &change, &harness_logs()).expect("revise");
    assert_eq!(
        report.findings,
        vec![FindingEntry::BehaviorChanged {
            added_claim: false,
            claim: id(CLAIM_ENQUEUE),
            sentence: ENQUEUE_SENTENCE.to_owned(),
            checks: vec![id(CHECK_ENQUEUE)],
            obligations: vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()],
        }]
    );
    assert!(report.unchecked.is_empty());
}

#[test]
fn the_engine_report_keeps_the_unchecked_entries_when_stored_printed_and_returned_on_a_repeat() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with(&ws, &harness_logs());
    let change = change_tree(&ws.scratch("change"), "init_raises");
    let first = run_revise(&ws, &base_revision, &base, &change, &harness_logs()).expect("revise");
    assert!(!first.unchecked.is_empty());

    // Stored: the report the fresh revise wrote as the head's.
    let stored_bytes = Ledger::head_report(&ws.store, &first.revision)
        .expect("the head report")
        .expect("a stored report");
    let stored: Value = serde_json::from_slice(&stored_bytes).expect("JSON");
    assert_eq!(
        stored["unchecked"],
        serde_json::to_value(&first.unchecked).expect("the entries")
    );

    // Returned and printed: a repeat recomputes the report, and the CLI prints the engine report of it.
    let again = run_revise_into(
        &ws,
        &base_revision,
        &base,
        &change,
        &harness_logs(),
        &ws.scratch("out-again"),
    )
    .expect("the repeat");
    assert_eq!(
        again.unchecked, first.unchecked,
        "the repeat returns the entries"
    );
    let printed = EngineReport::from_revise(&again)
        .expect("the engine report")
        .canonical_json()
        .expect("its bytes");
    assert_eq!(
        printed, stored_bytes,
        "the repeat prints the report that was stored"
    );
}

#[test]
fn a_report_with_no_unchecked_entry_has_no_unchecked_key() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");
    assert!(report.unchecked.is_empty());
    let stored_bytes = Ledger::head_report(&ws.store, &report.revision)
        .expect("the head report")
        .expect("a stored report");
    let stored: Value = serde_json::from_slice(&stored_bytes).expect("JSON");
    assert!(stored.get("unchecked").is_none(), "{stored}");
}

#[test]
fn behavior_changed_finding_carries_the_stored_sentences_of_its_claim_and_obligations() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "regression");
    let runner = judged_by_source();
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    // The sentences come from the base network's records. The parser refuses a stored sentence that differs from the
    // sentence regenerated from its statement, so the stored sentence is that rendering.
    let network = load(&ws, &base_revision);

    let [
        FindingEntry::BehaviorChanged {
            claim,
            sentence,
            checks,
            obligations,
            ..
        },
    ] = report.findings.as_slice()
    else {
        panic!("one finding, got {:?}", report.findings);
    };
    let Some(Record::Claim(stored)) = network.get(claim) else {
        panic!("{claim} is not a claim of the network");
    };
    assert_eq!(sentence, stored.sentence().as_str(), "byte for byte");
    assert_eq!(sentence, ENQUEUE_SENTENCE);

    // The obligations of the claim, through its derives edges. Each check gives the obligation it discharges, in the
    // order of `checks`.
    let derived: Vec<&RecordId> = network
        .records()
        .filter_map(|record| match record {
            Record::Derives(edge) if edge.from.id() == claim => Some(edge.to.id()),
            _ => None,
        })
        .collect();
    assert_eq!(checks.len(), obligations.len());
    for (check, text) in checks.iter().zip(obligations) {
        let discharged = network
            .records()
            .find_map(|record| match record {
                Record::Discharges(edge)
                    if edge.from.id() == check && derived.contains(&edge.to.id()) =>
                {
                    Some(edge.to.id())
                }
                _ => None,
            })
            .expect("the check discharges an obligation of the claim");
        let Some(Record::Obligation(stored)) = network.get(discharged) else {
            panic!("{discharged} is not an obligation of the network");
        };
        assert_eq!(text, stored.sentence().as_str(), "{check}");
    }
    assert_eq!(obligations, &[ENQUEUE_OBLIGATION_SENTENCE.to_owned()]);
}

#[test]
fn removed_subject_is_listed_as_an_orphan_and_kept_in_the_network() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "removed");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");

    assert_eq!(report.identity.orphans.len(), 1);
    let orphan = &report.identity.orphans[0];
    assert_eq!(orphan.claim, id(CLAIM_ENQUEUE));
    assert_eq!(orphan.subject, Symbol::new(ENQUEUE).expect("symbol"));
    assert_eq!(orphan.reasons, vec![OrphanReasonEntry::SubjectUnresolved]);
    assert_eq!(report.identity.carried, vec![id(CLAIM_SIZE)]);
    assert!(report.identity.removed.is_empty());

    // The orphan is listed, not dropped, and it is observed although its check passed.
    let network = load(&ws, &report.revision);
    assert!(network.get(&id(CLAIM_ENQUEUE)).is_some());
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
}

#[test]
fn an_orphan_whose_changed_check_fails_is_a_finding_with_its_base_sentences() {
    // The enqueue method is removed, so clm-enqueue-rejects is an orphan. Its check runs and fails, which the decision
    // rule counts as a changed check on the orphan. The raise gate admits it, since the claim is stated.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "removed");
    let runner = Scripted::new(|_, check, inputs| {
        let outcome = if check.common.id.as_str() == CHECK_ENQUEUE {
            RunOutcome::Failed
        } else {
            RunOutcome::Passed
        };
        Ok(ran(check, inputs, outcome))
    });
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");

    assert_eq!(report.identity.orphans.len(), 1);
    assert_eq!(report.identity.orphans[0].claim, id(CLAIM_ENQUEUE));
    assert_eq!(
        report.identity.orphans[0].behavior_changed,
        vec![id(CHECK_ENQUEUE)]
    );
    // The sentences are those of the base network's records. In this fixture the new network's records render the same
    // text, because the statements are unchanged, so the equality shows the content and not the source of the text.
    let base_network = load(&ws, &base_revision);
    let Some(Record::Claim(stored)) = base_network.get(&id(CLAIM_ENQUEUE)) else {
        panic!("the claim is not in the base network");
    };
    assert_eq!(stored.sentence().as_str(), ENQUEUE_SENTENCE);
    assert_eq!(
        report.findings,
        vec![FindingEntry::BehaviorChanged {
            added_claim: false,
            claim: id(CLAIM_ENQUEUE),
            sentence: ENQUEUE_SENTENCE.to_owned(),
            checks: vec![id(CHECK_ENQUEUE)],
            obligations: vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()],
        }]
    );
}

#[test]
fn a_star_import_after_the_class_makes_its_claims_ambiguous_orphans_not_misses() {
    // The star import may bind `WaitingQueue`, so the index cannot settle the class or its members. The orphans name the
    // module that may bind the name, not a removed symbol.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "base");
    let queue = change.join("waiting_queue/queue.py");
    let text = fs::read_to_string(&queue).expect("queue");
    fs::write(&queue, format!("{text}\nfrom .helpers import *\n")).expect("write queue");
    fs::write(change.join("waiting_queue/helpers.py"), "VALUE = 1\n").expect("write helpers");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");

    let module = RelPath::new("waiting_queue/queue.py").expect("a path");
    let ambiguous = OrphanReasonEntry::SubjectAmbiguous {
        cause: AmbiguityEntry::DynamicModule {
            path: module.clone(),
        },
    };
    assert_eq!(
        report.identity.orphans.len(),
        2,
        "{:?}",
        report.identity.orphans
    );
    for orphan in &report.identity.orphans {
        assert_eq!(orphan.reasons, vec![ambiguous.clone()], "{}", orphan.claim);
    }
    assert_eq!(
        serde_json::to_value(&ambiguous).expect("json"),
        serde_json::json!({
            "kind": "subject_ambiguous",
            "cause": {"kind": "dynamic_module", "path": "waiting_queue/queue.py"},
        })
    );
    assert!(
        report.identity.carried.is_empty(),
        "{:?}",
        report.identity.carried
    );
}

#[test]
fn renamed_symbol_is_an_orphan_because_identity_does_not_match_by_name() {
    // The identity limit: a rename is one removed symbol and one added symbol, and carry-over does not rematch it.
    // This test records the current behaviour, so a later rematch must change it deliberately.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "renamed");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");

    let orphans: Vec<_> = report
        .identity
        .orphans
        .iter()
        .map(|orphan| orphan.claim.clone())
        .collect();
    assert_eq!(orphans, vec![id(CLAIM_ENQUEUE)]);
    assert_eq!(
        report.identity.orphans[0].reasons,
        vec![OrphanReasonEntry::SubjectUnresolved]
    );
    assert_eq!(report.identity.carried, vec![id(CLAIM_SIZE)]);
    assert!(report.findings.is_empty());
}

#[test]
fn errored_check_has_no_result_and_its_gap_is_listed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = Scripted::new(|_, check, inputs| {
        if check.common.id.as_str() == CHECK_SIZE {
            Err(CheckRunError {
                reason: "the harness did not start".to_owned(),
                unavailable: false,
            })
        } else {
            Ok(ran(check, inputs, RunOutcome::Passed))
        }
    });
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");

    assert_eq!(
        report.check_runs, 2,
        "a check that errors still counts as a run"
    );
    assert_eq!(report.check_errors.len(), 1);
    assert_eq!(report.check_errors[0].check, id(CHECK_SIZE));
    assert_eq!(report.check_errors[0].reason, "the harness did not start");
    assert!(
        report
            .gaps
            .contains(&GapEntry::CheckWithoutResult { id: id(CHECK_SIZE) })
    );

    let network = load(&ws, &report.revision);
    let targets = evidence_targets(&network);
    assert!(
        !targets.values().any(|check| check == &id(CHECK_SIZE)),
        "no result for the errored check"
    );
    assert_eq!(results_of(&network).len(), 1);

    assert_eq!(report.identity.orphans.len(), 1);
    assert_eq!(report.identity.orphans[0].claim, id(CLAIM_SIZE));
    assert_eq!(
        report.identity.orphans[0].reasons,
        vec![OrphanReasonEntry::NotRun {
            check: id(CHECK_SIZE),
        }]
    );
    assert_eq!(report.identity.carried, vec![id(CLAIM_ENQUEUE)]);
}

/// The text the port reports for a body the adapters refuse before any subject step. It mirrors
/// `BODY_BEFORE_SUBJECT` in `engine/crates/adapters/src/run.rs`, inside the adapters' `Display` of `Incomplete` with role
/// `body`. This crate does not depend on the adapters crate (its README, decision 9), so the text is copied here; keep the
/// two equal.
fn body_before_subject_reason() -> String {
    "the body run did not finish with a verdict: its mismatch is before the first step that entered a subject of the check, or no step entered one".to_owned()
}

#[test]
fn a_counting_failed_body_is_behavior_changed() {
    // The adapters crate counts a failing body whose mismatch is at or after the first step that entered a subject (O76).
    // That counting result is scripted here as a failed, counting run of the enqueue check. Revise reads it as a change of
    // behaviour for the claim that passed before.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = Scripted::new(|_, check, inputs| {
        let outcome = if check.common.id.as_str() == CHECK_ENQUEUE {
            RunOutcome::Failed
        } else {
            RunOutcome::Passed
        };
        Ok(ran(check, inputs, outcome))
    });
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");

    assert_eq!(
        report.findings,
        vec![FindingEntry::BehaviorChanged {
            added_claim: false,
            claim: id(CLAIM_ENQUEUE),
            sentence: ENQUEUE_SENTENCE.to_owned(),
            checks: vec![id(CHECK_ENQUEUE)],
            obligations: vec![ENQUEUE_OBLIGATION_SENTENCE.to_owned()],
        }]
    );
    assert_eq!(report.identity.carried, claim_ids());
}

#[test]
fn a_body_that_fails_before_any_subject_step_orphans_its_claim_as_a_control_outside_every_subject_does()
 {
    // O76, option B: the body run is refused as an incomplete run. Revise then treats that check as not run, exactly as
    // it treats a failing control outside every subject on main: the claim is an orphan with reason NotRun, observed, and
    // the reason is listed under check errors. This is the documented consequence, not Inconclusive.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = Scripted::new(|_, check, inputs| {
        if check.common.id.as_str() == CHECK_ENQUEUE {
            Err(CheckRunError {
                reason: body_before_subject_reason(),
                unavailable: false,
            })
        } else {
            Ok(ran(check, inputs, RunOutcome::Passed))
        }
    });
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");

    assert_eq!(report.check_errors.len(), 1);
    assert_eq!(report.check_errors[0].check, id(CHECK_ENQUEUE));
    assert_eq!(report.check_errors[0].reason, body_before_subject_reason());
    assert_eq!(report.identity.orphans.len(), 1);
    assert_eq!(report.identity.orphans[0].claim, id(CLAIM_ENQUEUE));
    assert_eq!(
        report.identity.orphans[0].reasons,
        vec![OrphanReasonEntry::NotRun {
            check: id(CHECK_ENQUEUE),
        }]
    );
    assert_eq!(report.identity.carried, vec![id(CLAIM_SIZE)]);
    assert!(report.findings.is_empty());
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
}

#[test]
fn a_changed_verdict_that_reached_none_of_its_subjects_does_not_stop_the_revise() {
    // O92: at a revision with a base a verdict need not enter a subject, so the revise commits its network.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    let change = change_tree(&ws.scratch("change"), "comment");
    let report = run_revise(&ws, &base_revision, &base, &change, &enters_no_subject())
        .expect("a verdict about no subject does not stop a changed run");
    assert_eq!(report.check_runs, 2);
    assert!(report.check_errors.is_empty());
    assert_eq!(
        ws.store.head(&report.revision).expect("head"),
        Some(report.network),
        "the changed revision is committed"
    );
}

#[test]
fn log_digest_mismatch_is_refused_and_the_base_head_stays() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let head = ws.store.head(&base_revision).expect("head");

    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = Scripted::new(|_, check, inputs| {
        let mut outcome = ran(check, inputs, RunOutcome::Passed);
        outcome.log = b"a different log\n".to_vec();
        Ok(outcome)
    });
    let error = run_revise(&ws, &base_revision, &base, &change, &runner)
        .expect_err("a mismatched log is refused");
    assert!(matches!(error, ReviseError::Outcome { .. }), "got {error}");

    assert_eq!(ws.store.head(&base_revision).expect("head"), head);
    let changed = directory_revision(
        &Snapshot::copy_directory(&change, &ws.scratch("probe")).expect("probe"),
    );
    assert_eq!(
        ws.store.head(&changed).expect("head"),
        None,
        "nothing was committed"
    );
}

/// A ledger that fails one write, to simulate a crash in the middle of a run.
struct Crashing<'a> {
    inner: &'a Store,
    fail_put_record_at: Option<usize>,
    fail_set_head: bool,
    puts: Cell<usize>,
}

impl IdSource for Crashing<'_> {
    fn allocate(&self, kind: IdKind) -> Result<RecordId, StoreError> {
        self.inner.allocate(kind)
    }
}

impl Ledger for Crashing<'_> {
    fn unfinished_revision(
        &self,
        base: &Revision,
        changed: &Revision,
    ) -> Result<Option<RecordId>, StoreError> {
        Ledger::unfinished_revision(self.inner, base, changed)
    }

    fn run_provider(&self, run: &RecordId) -> Result<ModelProvider, StoreError> {
        self.inner.run_provider(run)
    }

    fn log(&self, digest: &Digest) -> Result<Vec<u8>, StoreError> {
        Ledger::log(self.inner, digest)
    }

    fn head(&self, revision: &Revision) -> Result<Option<Digest>, StoreError> {
        self.inner.head(revision)
    }

    fn head_report(&self, revision: &Revision) -> Result<Option<Vec<u8>>, StoreError> {
        Ledger::head_report(self.inner, revision)
    }

    fn completed_run(&self, network: &Digest) -> Result<Option<RunManifest>, StoreError> {
        self.inner.completed_run(network)
    }

    fn load_network(&self, revision: &Revision) -> Result<(Network, NetworkManifest), StoreError> {
        self.inner.load_network(revision)
    }

    fn put_record(&self, record: &Record) -> Result<Digest, StoreError> {
        let count = self.puts.get() + 1;
        self.puts.set(count);
        if self.fail_put_record_at == Some(count) {
            return Err(injected());
        }
        self.inner.put_record(record)
    }

    fn put_log(&self, bytes: &[u8]) -> Result<Digest, StoreError> {
        self.inner.put_log(bytes)
    }

    fn put_report(&self, bytes: &[u8]) -> Result<Digest, StoreError> {
        self.inner.put_report(bytes)
    }

    fn network_manifest(&self, network: &Digest) -> Result<NetworkManifest, StoreError> {
        self.inner.network_manifest(network)
    }

    fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, StoreError> {
        self.inner.write_network(manifest)
    }

    fn set_head_reported(
        &self,
        revision: &Revision,
        network: &Digest,
        report: &Digest,
    ) -> Result<(), StoreError> {
        if self.fail_set_head {
            return Err(injected());
        }
        self.inner.set_head_reported(revision, network, report)
    }

    fn successors(&self, network: &Digest) -> Result<Vec<Digest>, StoreError> {
        self.inner.successors(network)
    }

    fn environment(
        &self,
        revision: &Revision,
    ) -> Result<Option<hypertrial_orchestration::report::Environment>, StoreError> {
        self.inner.environment(revision)
    }
}

fn injected() -> StoreError {
    StoreError::Corrupt {
        path: PathBuf::from("injected"),
        reason: "injected crash".to_owned(),
    }
}

#[test]
fn crash_before_the_head_moves_keeps_the_base_head_and_a_rerun_succeeds() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let head = ws.store.head(&base_revision).expect("head");
    let change = change_tree(&ws.scratch("change"), "comment");
    let changed_revision = directory_revision(
        &Snapshot::copy_directory(&change, &ws.scratch("probe")).expect("probe"),
    );

    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = judged_by_source();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    // Fail after the manifest is written: the head is the only write left.
    let crashing = Crashing {
        inner: &ws.store,
        fail_put_record_at: None,
        fail_set_head: true,
        puts: Cell::new(0),
    };
    let out = ws.scratch("out-crash");
    let error = revise(
        &crashing,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &out,
        &ports,
        None,
    )
    .expect_err("the head write fails");
    assert!(matches!(error, ReviseError::Store(_)), "got {error}");
    assert_eq!(
        ws.store.head(&base_revision).expect("head"),
        head,
        "the base head stays"
    );
    assert_eq!(ws.store.head(&changed_revision).expect("head"), None);

    // A crash in the middle of the object writes is also no commit.
    let crashing = Crashing {
        inner: &ws.store,
        fail_put_record_at: Some(3),
        fail_set_head: false,
        puts: Cell::new(0),
    };
    let out = ws.scratch("out-crash-2");
    let error = revise(
        &crashing,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &out,
        &ports,
        None,
    )
    .expect_err("a record write fails");
    assert_eq!(error.to_string(), format!("store: {}", injected()));
    assert_eq!(ws.store.head(&base_revision).expect("head"), head);
    assert_eq!(ws.store.head(&changed_revision).expect("head"), None);

    // The same change, run again on the real store, commits.
    let out = ws.scratch("out-rerun");
    let report = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &out,
        &ports,
        None,
    )
    .map(made)
    .expect("rerun");
    assert_eq!(report.revision, changed_revision);
    assert_eq!(
        ws.store.head(&changed_revision).expect("head"),
        Some(report.network)
    );
    let network = load(&ws, &report.revision);
    assert_eq!(network.revision(), Some(&changed_revision));
    assert!(
        ws.store.verify().ok(),
        "the store is valid after the crashes"
    );
}

#[test]
fn two_runs_with_the_same_inputs_give_byte_identical_networks_and_reports() {
    let mut outputs = Vec::new();
    for _ in 0..2 {
        let ws = Workspace::new();
        let (base_revision, base) = bootstrap(&ws);
        let change = change_tree(&ws.scratch("change"), "regression");
        let runner = judged_by_source();
        let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
        let manifest = ws
            .target_dir()
            .join("networks")
            .join(format!("{}.json", report.network));
        let manifest_bytes = fs::read(&manifest).expect("manifest bytes");
        let report_bytes = serde_json::to_vec(&report).expect("report json");
        outputs.push((manifest_bytes, report_bytes));
    }
    assert_eq!(outputs[0], outputs[1]);
}

#[test]
fn check_loop_refuses_a_snapshot_that_is_not_the_networks() {
    let ws = Workspace::new();
    let (revision, _) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let other = Snapshot::copy_directory(&change, &ws.scratch("other")).expect("other snapshot");
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let error = check(&ws.store, &revision, &other, &ports).expect_err("the snapshot differs");
    assert!(matches!(error, ReviseError::Base { .. }), "got {error}");
    assert_eq!(runner.runs(), 0);
}

#[test]
fn check_loop_replaces_the_previous_results_and_keeps_one_per_check() {
    let ws = Workspace::new();
    let (revision, base) = bootstrap(&ws);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let report = check(&ws.store, &revision, &base, &ports).expect("second check");
    assert_eq!(report.check_runs, 2);
    assert_eq!(
        report.corroborated,
        claim_ids(),
        "the status is judged again from observed, so both claims corroborate again"
    );
    let network = load(&ws, &revision);
    assert_eq!(results_of(&network).len(), 2, "one result per check");
    assert_eq!(
        status_of(&network, CLAIM_ENQUEUE),
        ClaimStatus::Corroborated
    );
}

#[test]
fn a_change_to_a_committed_revision_is_applied_from_a_repository() {
    let ws = Workspace::new();
    let repo_dir = ws.scratch("repo");
    copy_tree(&fixture("base"), &repo_dir);
    git(&repo_dir, &["init", "-q"]);
    git(&repo_dir, &["add", "-A"]);
    git(&repo_dir, &["commit", "-q", "-m", "base"]);
    let base_hash = git(&repo_dir, &["rev-parse", "HEAD"]);
    fs::write(
        repo_dir.join("waiting_queue/queue.py"),
        fs::read(fixture("changes/comment.py")).expect("variant"),
    )
    .expect("write variant");
    git(&repo_dir, &["commit", "-q", "-am", "comment"]);
    let changed_hash = git(&repo_dir, &["rev-parse", "HEAD"]);

    let repository = hypertrial_repository::Repository::open(&repo_dir).expect("open");
    let base_revision = Revision::new(&base_hash).expect("revision");
    let changed_revision = Revision::new(&changed_hash).expect("revision");
    let base = repository
        .export(&base_revision, &ws.scratch("base-export"))
        .expect("export base");
    commit(
        &ws.store,
        &base_revision,
        &base,
        &base_records(&base_revision, &base),
    );
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &base_revision, &base, &ports).expect("base check");

    let runner = judged_by_source();
    let out = ws.scratch("commit-out");
    let report = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Commit {
            repository: &repository,
            revision: &changed_hash,
        },
        &out,
        &Ports {
            runner: &runner,
            nonces: &nonces,
            languages: &languages,
        },
        None,
    )
    .map(made)
    .expect("commit revise");
    assert_eq!(report.revision, changed_revision);
    assert_eq!(report.identity.carried, claim_ids());
    let network = load(&ws, &changed_revision);
    assert_eq!(network.revision(), Some(&changed_revision));
}

#[test]
fn non_counting_outcomes_leave_the_claim_observed() {
    let cases = [
        (
            "the control passed",
            Shape {
                control: RunOutcome::Passed,
                ..COUNTING
            },
        ),
        (
            "the witness was not reached",
            Shape {
                witness_reached: false,
                ..COUNTING
            },
        ),
    ];
    for (case, shape) in cases {
        let ws = Workspace::new();
        let (base_revision, base) = bootstrap(&ws);
        let change = change_tree(&ws.scratch("change"), "comment");
        let runner = Scripted::new(move |_, check, inputs| {
            let outcome = if check.common.id.as_str() == CHECK_SIZE {
                shaped(check, inputs, RunOutcome::Passed, shape)
            } else {
                ran(check, inputs, RunOutcome::Passed)
            };
            Ok(outcome)
        });
        let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
        assert!(report.check_errors.is_empty(), "{case}");
        let network = load(&ws, &report.revision);
        assert_eq!(
            status_of(&network, CLAIM_SIZE),
            ClaimStatus::Observed,
            "{case}"
        );
        assert_eq!(
            status_of(&network, CLAIM_ENQUEUE),
            ClaimStatus::Observed,
            "{case}"
        );
    }
}

/// The base of `bootstrap`, with a second check that discharges the enqueue obligation too. Both checks pass when judged.
fn bootstrap_with_second_check(ws: &Workspace) -> (Revision, Snapshot) {
    let base = base_snapshot(ws);
    let revision = directory_revision(&base);
    let mut records = base_records(&revision, &base);
    records.push(check_record(CHECK_ENQUEUE_AGAIN, &revision));
    records.push(Record::Discharges(Discharges {
        common: engine("discharges-enqueue-again", &revision),
        from: CheckRef::new(id(CHECK_ENQUEUE_AGAIN)),
        to: ObligationRef::new(id("obl-enqueue-size")),
    }));
    commit(&ws.store, &revision, &base, &records);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let report = check(&ws.store, &revision, &base, &ports).expect("bootstrap check");
    assert_eq!(report.check_runs, 3);
    assert!(report.check_errors.is_empty());
    (revision, base)
}

/// The enqueue check fails with a control that passed, so its failure does not count. The second enqueue check passes and
/// counts. Every other check passes.
fn enqueue_failure_that_does_not_count() -> Scripted {
    Scripted::new(|_, check, inputs| {
        if check.common.id.as_str() == CHECK_ENQUEUE {
            let shape = Shape {
                control: RunOutcome::Passed,
                ..COUNTING
            };
            Ok(shaped(check, inputs, RunOutcome::Failed, shape))
        } else {
            Ok(ran(check, inputs, RunOutcome::Passed))
        }
    })
}

#[test]
fn a_failure_that_does_not_count_holds_the_claim_through_revise_and_a_later_check() {
    // O93: at a revision with a base, a failed result holds its claim whether or not it counts. The second check passes
    // and counts, so only the failure holds the claim back.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with_second_check(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = enqueue_failure_that_does_not_count();
    let revised = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert!(
        revised.findings.iter().any(|finding| matches!(
            finding,
            FindingEntry::BehaviorChanged { claim, .. } if claim == &id(CLAIM_ENQUEUE)
        )),
        "{:?}",
        revised.findings
    );
    assert_eq!(
        status_of(&load(&ws, &revised.revision), CLAIM_ENQUEUE),
        ClaimStatus::Observed
    );

    let changed = Snapshot::copy_directory(&change, &ws.scratch("changed")).expect("snapshot");
    let checked = check_with(&ws, &revised.revision, &changed, &runner).expect("check");
    assert!(!checked.corroborated.contains(&id(CLAIM_ENQUEUE)));
    assert_eq!(
        status_of(&load(&ws, &revised.revision), CLAIM_ENQUEUE),
        ClaimStatus::Observed
    );
}

#[test]
fn a_failure_that_does_not_count_keeps_the_claim_held_across_repeated_checks_of_a_revised_revision()
{
    // O93 with the base walk: a second and a third check of a revised revision still see the base through the links of its
    // networks, so the failure keeps holding the claim after each.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with_second_check(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = enqueue_failure_that_does_not_count();
    let revised = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    for round in 1..=3 {
        let changed = Snapshot::copy_directory(&change, &ws.scratch(&format!("changed-{round}")))
            .expect("snapshot");
        let checked = check_with(&ws, &revised.revision, &changed, &runner).expect("check");
        assert!(
            !checked.corroborated.contains(&id(CLAIM_ENQUEUE)),
            "check {round}"
        );
        assert_eq!(
            status_of(&load(&ws, &revised.revision), CLAIM_ENQUEUE),
            ClaimStatus::Observed,
            "check {round}"
        );
    }
}

#[test]
fn a_failure_that_does_not_count_is_judged_as_today_on_a_network_with_no_base() {
    // A build writes a network with no `previous`, and keeps only counting results. Its checks then run again: with no base
    // the failure does not hold, so the counting pass of the other check corroborates the claim, as before O93.
    let ws = Workspace::new();
    let base = base_snapshot(&ws);
    let revision = directory_revision(&base);
    let mut records = base_records(&revision, &base);
    records.push(check_record(CHECK_ENQUEUE_AGAIN, &revision));
    records.push(Record::Discharges(Discharges {
        common: engine("discharges-enqueue-again", &revision),
        from: CheckRef::new(id(CHECK_ENQUEUE_AGAIN)),
        to: ObligationRef::new(id("obl-enqueue-size")),
    }));
    commit(&ws.store, &revision, &base, &records);
    let runner = enqueue_failure_that_does_not_count();
    for round in 1..=3 {
        let report = check_with(&ws, &revision, &base, &runner).expect("check");
        assert!(
            report.corroborated.contains(&id(CLAIM_ENQUEUE)),
            "check {round}"
        );
        assert_eq!(
            status_of(&load(&ws, &revision), CLAIM_ENQUEUE),
            ClaimStatus::Corroborated,
            "check {round}"
        );
    }
}

/// Forwards every run to `inner`, and keeps the purpose each run was given, in the order the runs were asked (O92).
struct Recording<'a> {
    inner: &'a dyn CheckRunner,
    purposes: RefCell<Vec<Purpose>>,
}

impl<'a> Recording<'a> {
    fn new(inner: &'a dyn CheckRunner) -> Self {
        Self {
            inner,
            purposes: RefCell::new(Vec::new()),
        }
    }

    fn purposes(&self) -> Vec<Purpose> {
        self.purposes.borrow().clone()
    }
}

impl CheckRunner for Recording<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.purposes.borrow_mut().push(inputs.purpose);
        self.inner.run_check(snapshot, check, inputs)
    }
}

/// Every run reaches a symbol that no subject is, so it enters none of its subjects (O92).
fn enters_no_subject() -> Scripted {
    Scripted::new(|_, check, inputs| {
        let mut outcome = ran(check, inputs, RunOutcome::Passed);
        outcome.result.coverage = Coverage::new(
            CoverageDegree::Sampled,
            vec![Symbol::new("waiting_queue.other.Unrelated.run").expect("symbol")],
            Vec::new(),
        )
        .expect("coverage");
        Ok(outcome)
    })
}

#[test]
fn a_check_of_a_revision_with_no_base_runs_its_checks_at_base() {
    // O92: a check of a revision with no base judges a build's network, so its runs are base runs.
    let ws = Workspace::new();
    let base = base_snapshot(&ws);
    let revision = directory_revision(&base);
    commit(&ws.store, &revision, &base, &base_records(&revision, &base));
    let scripted = all_pass();
    let recorder = Recording::new(&scripted);
    check_with(&ws, &revision, &base, &recorder).expect("check");
    assert_eq!(recorder.purposes(), vec![Purpose::Base; 2]);
}

#[test]
fn a_revise_runs_its_checks_at_changed() {
    // O92: a revise at the new revision runs its checks as changed runs.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let scripted = all_pass();
    let recorder = Recording::new(&scripted);
    run_revise(&ws, &base_revision, &base, &change, &recorder).expect("revise");
    assert_eq!(recorder.purposes(), vec![Purpose::Changed; 2]);
}

#[test]
fn a_check_of_a_revised_revision_runs_its_checks_at_changed() {
    // O92: a check of a revision that has a base runs its checks as changed runs.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let revised = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");
    let changed = Snapshot::copy_directory(&change, &ws.scratch("changed")).expect("snapshot");
    let scripted = all_pass();
    let recorder = Recording::new(&scripted);
    check_with(&ws, &revised.revision, &changed, &recorder).expect("check");
    assert_eq!(recorder.purposes(), vec![Purpose::Changed; 2]);
}

#[test]
fn a_run_that_enters_no_subject_is_refused_at_base_and_not_at_changed() {
    // O92: at a revision with no base a verdict must enter a subject, so a check of it refuses the run. At a revision with a
    // base the same run is accepted, by the revise that makes the revision and by a later check of it.
    let ws = Workspace::new();
    let base = base_snapshot(&ws);
    let revision = directory_revision(&base);
    commit(&ws.store, &revision, &base, &base_records(&revision, &base));
    let refused = check_with(&ws, &revision, &base, &enters_no_subject());
    assert!(
        matches!(refused, Err(ReviseError::Outcome { .. })),
        "{refused:?}"
    );

    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let revised = run_revise(&ws, &base_revision, &base, &change, &enters_no_subject())
        .expect("a changed run need not enter a subject");
    let changed = Snapshot::copy_directory(&change, &ws.scratch("changed")).expect("snapshot");
    check_with(&ws, &revised.revision, &changed, &enters_no_subject())
        .expect("a later check of the changed revision accepts it too");
}

#[test]
fn a_missing_attribute_at_the_changed_revision_leaves_the_claim_uncorroborated_through_a_revise_and_a_check()
 {
    // O92: a changed body that fails on a missing attribute is a failed result whose control passed, so it does not count.
    // A second enqueue check passes and counts. Both a revise and a later check leave the claim uncorroborated, and both
    // run their checks as changed runs.
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with_second_check(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let scripted = enqueue_failure_that_does_not_count();
    let recorder = Recording::new(&scripted);
    let revised = run_revise(&ws, &base_revision, &base, &change, &recorder).expect("revise");
    assert_eq!(
        status_of(&load(&ws, &revised.revision), CLAIM_ENQUEUE),
        ClaimStatus::Observed
    );

    let changed = Snapshot::copy_directory(&change, &ws.scratch("changed")).expect("snapshot");
    let checked = check_with(&ws, &revised.revision, &changed, &recorder).expect("check");
    assert!(!checked.corroborated.contains(&id(CLAIM_ENQUEUE)));
    assert_eq!(
        status_of(&load(&ws, &revised.revision), CLAIM_ENQUEUE),
        ClaimStatus::Observed
    );
    assert_eq!(recorder.purposes(), vec![Purpose::Changed; 6]);
}

/// A ledger that reads every network manifest and log as the store does, except `network`, whose manifest it cannot read,
/// and `log`, whose bytes it cannot read.
struct Unreadable<'a> {
    inner: &'a Store,
    network: Option<Digest>,
    log: Option<Digest>,
}

impl IdSource for Unreadable<'_> {
    fn allocate(&self, kind: IdKind) -> Result<RecordId, StoreError> {
        self.inner.allocate(kind)
    }
}

impl Ledger for Unreadable<'_> {
    fn unfinished_revision(
        &self,
        base: &Revision,
        changed: &Revision,
    ) -> Result<Option<RecordId>, StoreError> {
        Ledger::unfinished_revision(self.inner, base, changed)
    }

    fn run_provider(&self, run: &RecordId) -> Result<ModelProvider, StoreError> {
        self.inner.run_provider(run)
    }

    fn log(&self, digest: &Digest) -> Result<Vec<u8>, StoreError> {
        if self.log.as_ref() == Some(digest) {
            return Err(injected());
        }
        Ledger::log(self.inner, digest)
    }

    fn head(&self, revision: &Revision) -> Result<Option<Digest>, StoreError> {
        self.inner.head(revision)
    }

    fn head_report(&self, revision: &Revision) -> Result<Option<Vec<u8>>, StoreError> {
        Ledger::head_report(self.inner, revision)
    }

    fn completed_run(&self, network: &Digest) -> Result<Option<RunManifest>, StoreError> {
        self.inner.completed_run(network)
    }

    fn load_network(&self, revision: &Revision) -> Result<(Network, NetworkManifest), StoreError> {
        self.inner.load_network(revision)
    }

    fn put_record(&self, record: &Record) -> Result<Digest, StoreError> {
        self.inner.put_record(record)
    }

    fn put_log(&self, bytes: &[u8]) -> Result<Digest, StoreError> {
        self.inner.put_log(bytes)
    }

    fn put_report(&self, bytes: &[u8]) -> Result<Digest, StoreError> {
        self.inner.put_report(bytes)
    }

    fn network_manifest(&self, network: &Digest) -> Result<NetworkManifest, StoreError> {
        if self.network.as_ref() == Some(network) {
            return Err(injected());
        }
        self.inner.network_manifest(network)
    }

    fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, StoreError> {
        self.inner.write_network(manifest)
    }

    fn set_head_reported(
        &self,
        revision: &Revision,
        network: &Digest,
        report: &Digest,
    ) -> Result<(), StoreError> {
        self.inner.set_head_reported(revision, network, report)
    }

    fn successors(&self, network: &Digest) -> Result<Vec<Digest>, StoreError> {
        self.inner.successors(network)
    }

    fn environment(
        &self,
        revision: &Revision,
    ) -> Result<Option<hypertrial_orchestration::report::Environment>, StoreError> {
        self.inner.environment(revision)
    }
}

#[test]
fn a_check_whose_base_link_cannot_be_read_fails_before_any_check_runs_and_moves_no_head() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with_second_check(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = enqueue_failure_that_does_not_count();
    let revised = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    let changed = Snapshot::copy_directory(&change, &ws.scratch("changed")).expect("snapshot");
    // A first check makes a network whose previous is the revised network, so the base is reached through it.
    check_with(&ws, &revised.revision, &changed, &runner).expect("first check");
    let head_before = ws.store.head(&revised.revision).expect("head");
    let runs = runner.runs();
    let nonces = CounterNonce::default();
    let languages = languages();
    let ledger = Unreadable {
        inner: &ws.store,
        network: Some(revised.network),
        log: None,
    };
    let error = check(
        &ledger,
        &revised.revision,
        &changed,
        &Ports {
            runner: &runner,
            nonces: &nonces,
            languages: &languages,
        },
    )
    .expect_err("the base link cannot be read");
    assert!(matches!(error, ReviseError::Store(_)), "{error:?}");
    assert_eq!(runner.runs(), runs, "no check runs");
    assert_eq!(ws.store.head(&revised.revision).expect("head"), head_before);
}

#[test]
fn a_repeated_revise_with_a_failure_that_does_not_count_is_already_applied_with_the_same_findings()
{
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap_with_second_check(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = enqueue_failure_that_does_not_count();
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let first = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-first"),
        &ports,
        None,
    )
    .map(made)
    .expect("first");
    assert!(!first.already_applied);
    assert!(
        first.findings.iter().any(|finding| matches!(
            finding,
            FindingEntry::BehaviorChanged { claim, .. } if claim == &id(CLAIM_ENQUEUE)
        )),
        "{:?}",
        first.findings
    );
    let runs = runner.runs();
    let second = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-second"),
        &ports,
        None,
    )
    .map(made)
    .expect("second");
    assert!(second.already_applied);
    assert_eq!(second.check_runs, 0);
    assert_eq!(second.findings, first.findings);
    assert_eq!(runner.runs(), runs, "no check runs the second time");
}

#[test]
fn error_outcome_is_not_stored_and_its_reason_is_listed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = Scripted::new(|_, check, inputs| {
        let outcome = if check.common.id.as_str() == CHECK_SIZE {
            RunOutcome::Error
        } else {
            RunOutcome::Passed
        };
        Ok(ran(check, inputs, outcome))
    });
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");

    assert_eq!(report.check_runs, 2);
    assert_eq!(report.check_errors.len(), 1);
    assert_eq!(report.check_errors[0].check, id(CHECK_SIZE));
    assert!(
        report.check_errors[0]
            .reason
            .starts_with("the check ended in an error; its log is not stored"),
        "{}",
        report.check_errors[0].reason
    );
    assert!(
        report
            .gaps
            .contains(&GapEntry::CheckWithoutResult { id: id(CHECK_SIZE) })
    );
    let network = load(&ws, &report.revision);
    assert!(
        !evidence_targets(&network)
            .values()
            .any(|check| check == &id(CHECK_SIZE)),
        "an errored run writes no result"
    );
    assert_eq!(results_of(&network).len(), 1);
    assert_eq!(report.identity.orphans.len(), 1);
    assert_eq!(
        report.identity.orphans[0].check_errors, report.check_errors,
        "the orphan carries the reason its check did not produce a result"
    );
    let verified = ws.store.verify();
    assert!(verified.ok(), "{verified:?}");
    assert!(
        verified.notices.is_empty(),
        "a committed revise with an errored check leaves no unreferenced log: {:?}",
        verified.notices
    );
}

/// The error of a revision in which the runner's outcome for the size check is changed by `mutate`, and the head state
/// after it. Nothing is committed at the changed revision.
fn refusal(mutate: fn(&mut CheckOutcome)) -> ReviseError {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let changed = directory_revision(
        &Snapshot::copy_directory(&change, &ws.scratch("probe")).expect("probe"),
    );
    let runner = Scripted::new(move |_, check, inputs| {
        let mut outcome = ran(check, inputs, RunOutcome::Passed);
        if check.common.id.as_str() == CHECK_SIZE {
            mutate(&mut outcome);
        }
        Ok(outcome)
    });
    let head = ws.store.head(&base_revision).expect("head");
    let error = run_revise(&ws, &base_revision, &base, &change, &runner)
        .expect_err("the outcome is refused");
    assert_eq!(ws.store.head(&base_revision).expect("head"), head);
    assert_eq!(ws.store.head(&changed).expect("head"), None);
    error
}

#[test]
fn outcome_of_another_run_is_refused_and_nothing_is_committed() {
    let error = refusal(|outcome| outcome.result.common.id = id("res-9999"));
    assert_eq!(
        error.to_string(),
        format!(
            "check {}: the result is res-9999, not res-0004",
            id(CHECK_SIZE)
        )
    );
}

#[test]
fn outcome_with_another_method_is_refused_and_nothing_is_committed() {
    let error = refusal(|outcome| outcome.result.method = Method::Ruling);
    assert_eq!(
        error.to_string(),
        format!(
            "check {}: the result's method is not the check's method",
            id(CHECK_SIZE)
        )
    );
}

#[test]
fn orphan_whose_check_still_passes_stays_observed_and_is_listed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "removed");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");

    // Every check passes. The claim's subject does not resolve, so decision orphans it, and writes it observed.
    assert_eq!(report.identity.orphans.len(), 1);
    assert_eq!(report.identity.orphans[0].claim, id(CLAIM_ENQUEUE));
    assert_eq!(
        report.identity.orphans[0].reasons,
        vec![OrphanReasonEntry::SubjectUnresolved]
    );
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
    // A passing check cannot restore support for missing cited lines.
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Observed);
    assert!(
        report
            .missing_sources
            .iter()
            .any(|entry| entry.reason == MissingReason::LinesMissing
                && entry.claims.contains(&id(CLAIM_SIZE)))
    );
    // Orphans are not lapsed, while the size claim lost its source support.
    assert_eq!(report.downgraded, vec![id(CLAIM_SIZE)]);
}

#[test]
fn deleted_cited_file_is_listed_and_its_claims_are_orphans_observed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "base");
    fs::remove_file(change.join("waiting_queue/queue.py")).expect("remove the file");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass())
        .expect("a deleted cited file does not fail the revision");

    assert_eq!(report.missing_sources.len(), 2);
    for entry in &report.missing_sources {
        assert_eq!(entry.path, "waiting_queue/queue.py");
        assert_eq!(entry.reason, MissingReason::FileMissing);
    }
    let cited: Vec<RecordId> = report
        .missing_sources
        .iter()
        .flat_map(|entry| entry.claims.clone())
        .collect();
    assert!(cited.contains(&id(CLAIM_ENQUEUE)));
    assert!(cited.contains(&id(CLAIM_SIZE)));
    // The symbols are gone with the file, so both claims are orphans, observed, and not lapsed.
    let orphans: Vec<RecordId> = report
        .identity
        .orphans
        .iter()
        .map(|orphan| orphan.claim.clone())
        .collect();
    assert_eq!(orphans, claim_ids());
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Observed);
    assert!(report.downgraded.is_empty());
}

#[test]
fn deleted_cited_document_holds_its_claim_despite_a_passing_check() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "base");
    fs::remove_file(change.join("docs/spec.md")).expect("remove the document");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass())
        .expect("a deleted cited document does not fail the revision");

    assert_eq!(report.missing_sources.len(), 1);
    assert_eq!(report.missing_sources[0].path, "docs/spec.md");
    assert_eq!(report.missing_sources[0].reason, MissingReason::FileMissing);
    assert_eq!(report.missing_sources[0].claims, vec![id(CLAIM_ENQUEUE)]);
    let stored: serde_json::Value =
        serde_json::from_slice(&stored_report(&ws.store, &report.revision).expect("stored report"))
            .expect("json");
    assert_eq!(stored["missing_sources"][0]["path"], "docs/spec.md");
    assert_eq!(stored["missing_sources"][0]["reason"], "file_missing");
    assert!(report.identity.orphans.is_empty());
    // A passing check describes behavior but cannot replace the missing source of intent.
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Corroborated);
    assert_eq!(report.downgraded, vec![id(CLAIM_ENQUEUE)]);
}

#[test]
fn replaced_source_stays_held_after_another_passing_check() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("changed-doc"), "base");
    fs::write(
        change.join("docs/spec.md"),
        "one\ntwo\nthree\nThe old promise is withdrawn.\n",
    )
    .expect("replace source");
    let runner = all_pass();
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert!(
        report
            .missing_sources
            .iter()
            .any(|entry| entry.path == "docs/spec.md"
                && entry.reason == MissingReason::ContentChanged
                && entry.claims.contains(&id(CLAIM_ENQUEUE)))
    );
    assert_eq!(
        status_of(&load(&ws, &report.revision), CLAIM_ENQUEUE),
        ClaimStatus::Observed
    );
    let snapshot =
        Snapshot::copy_directory(&change, &ws.scratch("check-snapshot")).expect("snapshot");
    let nonces = CounterNonce::default();
    let langs = languages();
    let checked = check(
        &ws.store,
        &report.revision,
        &snapshot,
        &Ports {
            runner: &runner,
            nonces: &nonces,
            languages: &langs,
        },
    )
    .expect("recheck");
    assert!(!checked.corroborated.contains(&id(CLAIM_ENQUEUE)));
    let saved: serde_json::Value = serde_json::from_slice(
        &stored_report(&ws.store, &report.revision).expect("stored check report"),
    )
    .expect("json");
    assert!(saved["missing_sources"].as_array().expect("sources").iter()
        .any(|source| source["path"] == "docs/spec.md" && source["reason"] == "content_changed"));

    assert_eq!(
        status_of(&load(&ws, &report.revision), CLAIM_ENQUEUE),
        ClaimStatus::Observed
    );
}

#[test]
fn a_lost_source_holds_claims_that_depend_on_its_claim() {
    fn records(revision: &Revision, base: &Snapshot) -> Vec<Record> {
        let mut records = base_records(revision, base);
        for record in &mut records {
            if let Record::Source(source) = record
                && source.common.id == id("src-size")
            {
                source.path = RelPath::new("docs/size.md").expect("path");
                source.lines = LineRange::new(1, 1).expect("line");
                source.content_digest = base.file(&source.path).expect("source").digest();
            }
        }
        records
    }
    let ws = Workspace::new();
    let source = change_tree(&ws.scratch("base-with-size"), "base");
    fs::write(source.join("docs/size.md"), "The size counts items.\n").expect("source");
    let base = Snapshot::copy_directory(&source, &ws.scratch("transitive-base")).expect("snapshot");
    let (revision, base) = bootstrap_base(&ws, base, &all_pass(), records);
    let change = ws.scratch("without-size");
    copy_tree(&source, &change);
    fs::remove_file(change.join("docs/size.md")).expect("remove source");
    let report = run_revise(&ws, &revision, &base, &change, &all_pass()).expect("revise");
    let entry = report
        .missing_sources
        .iter()
        .find(|entry| entry.path == "docs/size.md")
        .expect("held source");
    assert_eq!(entry.claims, claim_ids());
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
    assert_eq!(status_of(&network, CLAIM_SIZE), ClaimStatus::Observed);
}

#[test]
fn cited_lines_missing_from_the_new_file_are_listed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "short");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass())
        .expect("missing cited lines do not fail the revision");

    assert!(
        report
            .missing_sources
            .iter()
            .any(|entry| entry.path == "waiting_queue/queue.py"
                && entry.reason == MissingReason::LinesMissing
                && entry.claims.contains(&id(CLAIM_ENQUEUE)))
    );
    let network = load(&ws, &report.revision);
    assert_eq!(status_of(&network, CLAIM_ENQUEUE), ClaimStatus::Observed);
}

#[test]
fn parse_faults_in_the_changed_tree_are_reported() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "broken");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");

    assert!(report.base_faults.is_empty());
    assert!(
        report
            .changed_faults
            .iter()
            .any(|fault| fault.path == "waiting_queue/queue.py"),
        "{:?}",
        report.changed_faults
    );
}

#[test]
fn applying_the_same_change_twice_is_a_no_op_the_second_time() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let first = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-first"),
        &ports,
        None,
    )
    .map(made)
    .expect("first");
    assert!(!first.already_applied);
    assert_eq!(first.check_runs, 2);
    let runs = runner.runs();

    let second = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-second"),
        &ports,
        None,
    )
    .map(made)
    .expect("second");
    assert!(second.already_applied);
    assert_eq!(second.check_runs, 0);
    assert_eq!(second.revision, first.revision);
    assert_eq!(second.network, first.network);
    assert_eq!(second.identity.carried, first.identity.carried);
    assert_eq!(runner.runs(), runs, "no check runs the second time");
}

#[test]
fn consecutive_empty_commits_get_heads_and_the_next_change_uses_the_immediate_parent() {
    let ws = Workspace::new();
    let repo_dir = ws.scratch("repo");
    copy_tree(&fixture("base"), &repo_dir);
    git(&repo_dir, &["init", "-q"]);
    git(&repo_dir, &["add", "-A"]);
    git(&repo_dir, &["commit", "-q", "-m", "base"]);
    let base_hash = git(&repo_dir, &["rev-parse", "HEAD"]);
    git(
        &repo_dir,
        &["commit", "-q", "--allow-empty", "-m", "same tree"],
    );
    let same_hash = git(&repo_dir, &["rev-parse", "HEAD"]);
    git(
        &repo_dir,
        &["commit", "-q", "--allow-empty", "-m", "second empty"],
    );
    let second_hash = git(&repo_dir, &["rev-parse", "HEAD"]);
    fs::write(repo_dir.join("notes.txt"), "changed\n").expect("write change");
    git(&repo_dir, &["add", "-A"]);
    git(&repo_dir, &["commit", "-q", "-m", "change"]);
    let changed_hash = git(&repo_dir, &["rev-parse", "HEAD"]);

    let repository = hypertrial_repository::Repository::open(&repo_dir).expect("open");
    let base_revision = Revision::new(&base_hash).expect("revision");
    let base = repository
        .export(&base_revision, &ws.scratch("base-export"))
        .expect("export base");
    commit(
        &ws.store,
        &base_revision,
        &base,
        &base_records(&base_revision, &base),
    );
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &base_revision, &base, &ports).expect("check base");
    let skipped = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Commit {
            repository: &repository,
            revision: &second_hash,
        },
        &ws.scratch("skipped"),
        &ports,
        None,
    );
    assert!(
        matches!(skipped, Err(ReviseError::Base { .. })),
        "must reject a skipped parent"
    );
    assert!(
        ws.store
            .head(&Revision::new(&second_hash).expect("revision"))
            .expect("head")
            .is_none()
    );
    let wrong_snapshot = repository
        .export(
            &Revision::new(&same_hash).expect("revision"),
            &ws.scratch("wrong-snapshot"),
        )
        .expect("export");
    // Use a full copy with the same tree bytes to prove that equal content cannot substitute for origin.
    let same_tree = change_tree(&ws.scratch("directory-tree"), "base");
    let directory_snapshot =
        Snapshot::copy_directory(&same_tree, &ws.scratch("directory-base")).expect("snapshot");
    for (index, wrong) in [&wrong_snapshot, &directory_snapshot].iter().enumerate() {
        let result = revise(
            &ws.store,
            &base_revision,
            wrong,
            ChangeSource::Commit {
                repository: &repository,
                revision: &same_hash,
            },
            &ws.scratch(&format!("wrong-{index}")),
            &ports,
            None,
        );
        assert!(matches!(result, Err(ReviseError::Base { .. })));
    }
    let mut previous_revision = base_revision.clone();
    let mut previous = base;
    for (index, hash) in [&same_hash, &second_hash, &changed_hash].iter().enumerate() {
        if index == 1 {
            let old = repository
                .export(&base_revision, &ws.scratch("old-a"))
                .expect("old snapshot");
            let result = revise(
                &ws.store,
                &previous_revision,
                &old,
                ChangeSource::Commit {
                    repository: &repository,
                    revision: hash,
                },
                &ws.scratch("wrong-a"),
                &ports,
                None,
            );
            assert!(matches!(result, Err(ReviseError::Base { .. })));
        }
        let next = Revision::new(hash).expect("revision");
        let report = revise(
            &ws.store,
            &previous_revision,
            &previous,
            ChangeSource::Commit {
                repository: &repository,
                revision: hash,
            },
            &ws.scratch(&format!("out-{index}")),
            &ports,
            None,
        )
        .map(made)
        .expect("revise");
        assert_eq!(report.revision, next);
        assert!(!report.already_applied);
        assert_eq!(ws.store.head(&next).expect("head"), Some(report.network));
        previous = repository
            .export(&next, &ws.scratch(&format!("base-{index}")))
            .expect("export");
        previous_revision = next;
    }
    assert_eq!(runner.runs(), 8, "two checks on each revision");
}

#[test]
fn check_refuses_a_revision_that_a_later_network_names_as_previous() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let report = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");
    let head = ws.store.head(&base_revision).expect("head");

    let runner = all_pass();
    let nonces = CounterNonce::default();
    let languages = languages();
    let error = check(
        &ws.store,
        &base_revision,
        &base,
        &Ports {
            runner: &runner,
            nonces: &nonces,
            languages: &languages,
        },
    )
    .expect_err("the head of a revision with a successor is not rewritten");

    assert_eq!(
        error.to_string(),
        format!(
            "revision {base_revision} is the previous revision of stored network {}, so its head is not rewritten",
            report.network
        )
    );
    assert_eq!(runner.runs(), 0, "no check runs");
    assert_eq!(ws.store.head(&base_revision).expect("head"), head);
}

/// Closes the writer and opens the store read-only, as `hypertrial verify` does, and checks that it reports no faults.
fn verify_read_only(ws: Workspace) {
    let Workspace { _dir, state, store } = ws;
    drop(store);
    let read = Store::open_read_only(&state, TARGET).expect("open read-only");
    let report = read.verify();
    assert!(report.ok(), "{report:?}");
}

#[test]
fn verify_reports_no_faults_after_a_revise() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");
    verify_read_only(ws);
}

#[test]
fn verify_reports_no_faults_after_an_already_applied_revise() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = all_pass();
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    for out in ["out-first", "out-second"] {
        revise(
            &ws.store,
            &base_revision,
            &base,
            ChangeSource::Directory(&change),
            &ws.scratch(out),
            &ports,
            None,
        )
        .map(made)
        .expect("revise");
    }
    verify_read_only(ws);
}

#[test]
fn verify_reports_no_faults_after_a_revise_that_failed_mid_way() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let runner = all_pass();
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    // A record write fails: some objects are stored, and no manifest or head is.
    let crashing = Crashing {
        inner: &ws.store,
        fail_put_record_at: Some(3),
        fail_set_head: false,
        puts: Cell::new(0),
    };
    revise(
        &crashing,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-put"),
        &ports,
        None,
    )
    .expect_err("a record write fails");
    // The head write fails: the manifest is stored, and no head names it.
    let crashing = Crashing {
        inner: &ws.store,
        fail_put_record_at: None,
        fail_set_head: true,
        puts: Cell::new(0),
    };
    revise(
        &crashing,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-head"),
        &ports,
        None,
    )
    .expect_err("the head write fails");
    verify_read_only(ws);
}

#[test]
fn each_check_of_a_revise_is_run_with_the_subject_it_is_about() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    type Seen = Vec<(String, Vec<String>)>;
    let seen: std::sync::Arc<std::sync::Mutex<Seen>> = Default::default();
    let recorder = std::sync::Arc::clone(&seen);
    let runner = Scripted::new(move |_, check, inputs| {
        recorder.lock().expect("lock").push((
            check.common.id.as_str().to_owned(),
            inputs
                .subjects
                .iter()
                .map(|s| s.as_str().to_owned())
                .collect(),
        ));
        Ok(ran(check, inputs, RunOutcome::Passed))
    });
    run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    let seen = seen.lock().expect("lock");
    let enqueue = seen
        .iter()
        .find(|(id, _)| id == CHECK_ENQUEUE)
        .expect("the enqueue check ran");
    assert_eq!(enqueue.1.len(), 1, "one subject: {:?}", enqueue.1);
    assert!(enqueue.1[0].ends_with("enqueue"), "{:?}", enqueue.1);
    assert!(
        seen.iter().all(|(_, subjects)| !subjects.is_empty()),
        "{seen:?}"
    );
}

/// Every file under the state directory, with its bytes.
fn stored_bytes(ws: &Workspace) -> BTreeMap<PathBuf, Vec<u8>> {
    listing(&ws.state)
        .into_iter()
        .map(|path| {
            let bytes = fs::read(&path).expect("read");
            (path, bytes)
        })
        .collect()
}

#[test]
fn an_unavailable_runner_during_revise_commits_nothing_and_a_rerun_applies_the_change() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let changed = Snapshot::copy_directory(&change, &ws.scratch("probe")).expect("probe");
    let new_revision = directory_revision(&changed);
    let before = stored_bytes(&ws);

    let down = Scripted::new(|_, _, _| Err(CheckRunError::unavailable("the harness is down")));
    let error = run_revise(&ws, &base_revision, &base, &change, &down).expect_err("a stop");
    assert!(
        matches!(error, ReviseError::Unavailable { .. }),
        "got {error}"
    );
    assert_eq!(
        ws.store.head(&new_revision).expect("head"),
        None,
        "no head moved"
    );

    // The store numbers each identifier as it allocates it, so its counter file changes. Nothing else may.
    let after = stored_bytes(&ws);
    let without_counters = |files: &BTreeMap<PathBuf, Vec<u8>>| {
        files
            .iter()
            .filter(|(path, _)| path.file_name().is_none_or(|name| name != "ids.json"))
            .map(|(path, bytes)| (path.clone(), bytes.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        without_counters(&before),
        without_counters(&after),
        "no record, log, network or head was written"
    );

    let again = change_tree(&ws.scratch("change-again"), "comment");
    let rerun = run_revise(&ws, &base_revision, &base, &again, &all_pass()).expect("rerun");
    assert!(!rerun.already_applied, "a stopped revise was not applied");
    assert_eq!(
        ws.store.head(&new_revision).expect("head"),
        Some(rerun.network)
    );
}

/// The stored bytes, without the counter file. The store numbers each identifier as it allocates it, so `ids.json` changes
/// when a check starts, and nothing else may change for a stopped check.
fn without_counters(files: &BTreeMap<PathBuf, Vec<u8>>) -> Vec<(PathBuf, Vec<u8>)> {
    files
        .iter()
        .filter(|(path, _)| path.file_name().is_none_or(|name| name != "ids.json"))
        .map(|(path, bytes)| (path.clone(), bytes.clone()))
        .collect()
}

/// The ports of a check of the workspace's base revision, with the given runner.
fn check_with(
    ws: &Workspace,
    revision: &Revision,
    base: &Snapshot,
    runner: &dyn CheckRunner,
) -> Result<CheckReport, ReviseError> {
    let nonces = CounterNonce::default();
    let languages = languages();
    check(
        &ws.store,
        revision,
        base,
        &Ports {
            runner,
            nonces: &nonces,
            languages: &languages,
        },
    )
}

#[test]
fn an_unavailable_runner_at_the_first_check_of_a_check_commits_nothing() {
    let ws = Workspace::new();
    let (revision, base) = bootstrap(&ws);
    let head = ws.store.head(&revision).expect("head");
    let before = stored_bytes(&ws);

    let down = Scripted::new(|_, _, _| Err(CheckRunError::unavailable("the harness is down")));
    let error = check_with(&ws, &revision, &base, &down).expect_err("a stop");
    assert!(
        matches!(error, ReviseError::Unavailable { .. }),
        "got {error}"
    );
    assert_eq!(
        ws.store.head(&revision).expect("head"),
        head,
        "no head moved"
    );
    assert_eq!(
        without_counters(&before),
        without_counters(&stored_bytes(&ws)),
        "nothing was written but the counters"
    );
}

/// A runner that runs the first check, and whose later checks find the runner down. The first check's log is new to the
/// store: it is not the bootstrap's log, and it is not committed.
fn down_after_the_first_check() -> Scripted {
    let calls = AtomicUsize::new(0);
    Scripted::new(move |_, check, inputs| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut outcome = ran(check, inputs, RunOutcome::Passed);
            outcome.log =
                format!("a run of {} that is not committed\n", check.common.id).into_bytes();
            outcome.result.log_digest = Digest::of_bytes(&outcome.log);
            Ok(outcome)
        } else {
            Err(CheckRunError::unavailable("the harness is down"))
        }
    })
}

/// After a stop at a later check, the store holds only what the finished checks logged: logs that no result names, which
/// verify reports as notices and not faults. Nothing else changed but the counters.
fn assert_only_logs_and_counters_added(
    before: &BTreeMap<PathBuf, Vec<u8>>,
    after: &BTreeMap<PathBuf, Vec<u8>>,
) {
    let added: Vec<&PathBuf> = after
        .keys()
        .filter(|path| !before.contains_key(*path))
        .collect();
    assert!(!added.is_empty(), "the finished check's log is stored");
    assert!(
        added
            .iter()
            .all(|path| path.components().any(|part| part.as_os_str() == "logs")),
        "only logs were added: {added:?}"
    );
    let changed: Vec<&PathBuf> = before
        .iter()
        .filter(|(path, bytes)| after.get(*path) != Some(bytes))
        .map(|(path, _)| path)
        .collect();
    assert!(
        changed
            .iter()
            .all(|path| path.file_name().is_some_and(|name| name == "ids.json")),
        "only the counters changed: {changed:?}"
    );
}

#[test]
fn an_unavailable_runner_at_a_later_check_leaves_only_unreferenced_logs_and_a_rerun_commits() {
    let ws = Workspace::new();
    let (revision, base) = bootstrap(&ws);
    let head = ws.store.head(&revision).expect("head");
    let before = stored_bytes(&ws);

    let error =
        check_with(&ws, &revision, &base, &down_after_the_first_check()).expect_err("a stop");
    assert!(
        matches!(error, ReviseError::Unavailable { .. }),
        "got {error}"
    );
    assert_eq!(
        ws.store.head(&revision).expect("head"),
        head,
        "no head moved"
    );
    assert_only_logs_and_counters_added(&before, &stored_bytes(&ws));
    let verified = ws.store.verify();
    assert!(verified.faults.is_empty(), "{:?}", verified.faults);

    let rerun = check_with(&ws, &revision, &base, &all_pass()).expect("the rerun commits");
    assert_eq!(
        ws.store.head(&revision).expect("head"),
        Some(rerun.network),
        "the rerun moves the head"
    );
}

#[test]
fn an_unavailable_runner_at_a_later_check_during_revise_leaves_only_unreferenced_logs_and_a_rerun_applies_the_change()
 {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let changed = Snapshot::copy_directory(&change, &ws.scratch("probe")).expect("probe");
    let new_revision = directory_revision(&changed);
    let before = stored_bytes(&ws);

    let error = run_revise(
        &ws,
        &base_revision,
        &base,
        &change,
        &down_after_the_first_check(),
    )
    .expect_err("a stop");
    assert!(
        matches!(error, ReviseError::Unavailable { .. }),
        "got {error}"
    );
    assert_eq!(
        ws.store.head(&new_revision).expect("head"),
        None,
        "nothing was committed"
    );
    assert_only_logs_and_counters_added(&before, &stored_bytes(&ws));

    let again = change_tree(&ws.scratch("change-again"), "comment");
    let rerun = run_revise(&ws, &base_revision, &base, &again, &all_pass()).expect("rerun");
    assert!(!rerun.already_applied, "a stopped revise was not applied");
    assert_eq!(
        ws.store.head(&new_revision).expect("head"),
        Some(rerun.network)
    );
}

#[test]
fn the_stored_report_of_a_check_and_of_a_revise_is_the_report_each_returned() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);

    // The check replaces the head of the base revision, and its stored report is the one it returned.
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    let checked = check(&ws.store, &base_revision, &base, &ports).expect("check");
    let returned = EngineReport::from_check(&checked)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_eq!(
        stored_report(&ws.store, &base_revision).expect("stored"),
        returned
    );

    // The revise commits a new revision, and its stored report is the one it returned.
    let change = change_tree(&ws.scratch("change"), "regression");
    let runner = judged_by_source();
    let revised = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    let returned = EngineReport::from_revise(&revised)
        .expect("report")
        .canonical_json()
        .expect("canonical");
    assert_eq!(
        stored_report(&ws.store, &revised.revision).expect("stored"),
        returned
    );
    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
}

#[test]
fn a_revision_with_no_head_has_no_stored_report() {
    let ws = Workspace::new();
    let revision = Revision::new(&"a".repeat(40)).expect("revision");
    assert!(matches!(
        stored_report(&ws.store, &revision),
        Err(StoreError::NoReport { .. })
    ));
}

/// Runs a check of the base revision, so that its head names a stored report. Returns the base revision, its snapshot, the
/// network the check committed and the digest of its report.
fn checked_base(ws: &Workspace) -> (Revision, Snapshot, Digest, Digest) {
    let (base_revision, base) = bootstrap(ws);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &base_revision, &base, &ports).expect("check");
    let network = ws
        .store
        .head(&base_revision)
        .expect("head")
        .expect("a head");
    let report = ws
        .store
        .head_report(&base_revision)
        .expect("head report")
        .expect("a report");
    (base_revision, base, network, report)
}

/// The file of a stored report, below the target.
fn report_file(ws: &Workspace, digest: &Digest) -> PathBuf {
    let hex = digest.to_string();
    ws.target_dir()
        .join("reports")
        .join(&hex[..2])
        .join(format!("{hex}.json"))
}

/// The canonical bytes of an engine report that names `network` at `revision` and no run, as a check makes one.
fn report_bytes(network: &Digest, revision: &Revision) -> Vec<u8> {
    serde_json_canonicalizer::to_vec(&serde_json::json!({
        "format": "hypertrial-engine-report/1",
        "run": null,
        "revision": revision.as_str(),
        "network": network.to_string(),
    }))
    .expect("canonical")
}

/// Points HEAD of `revision` at `network`, and at `report` when one is given, by writing the file directly. This is an edit
/// of the store, not a loop's write.
fn write_head_by_hand(
    ws: &Workspace,
    revision: &Revision,
    network: &Digest,
    report: Option<&Digest>,
) {
    let line = match report {
        None => network.to_string(),
        Some(report) => format!("{network} {report}"),
    };
    fs::write(
        ws.target_dir()
            .join("revisions")
            .join(revision.as_str())
            .join("HEAD"),
        line,
    )
    .expect("HEAD written");
}

#[test]
fn a_deleted_report_is_a_fault_and_has_no_stored_report() {
    let ws = Workspace::new();
    let (revision, _, _, report) = checked_base(&ws);
    fs::remove_file(report_file(&ws, &report)).expect("report removed");
    let verified = ws.store.verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason == "HEAD names a report that is not stored"),
        "{verified:?}"
    );
    assert!(matches!(
        stored_report(&ws.store, &revision),
        Err(StoreError::Missing { .. })
    ));
}

#[test]
fn a_check_head_with_no_report_is_corrupt_not_missing() {
    let ws = Workspace::new();
    let (revision, _, network, _) = checked_base(&ws);
    write_head_by_hand(&ws, &revision, &network, None);
    assert!(matches!(
        stored_report(&ws.store, &revision),
        Err(StoreError::Corrupt { .. })
    ));
}

#[test]
fn an_edited_report_is_a_fault_and_stored_report_refuses_it() {
    let ws = Workspace::new();
    let (revision, _, _, report) = checked_base(&ws);
    let mut edited: serde_json::Value =
        serde_json::from_slice(&fs::read(report_file(&ws, &report)).expect("read")).expect("json");
    edited["error"] = serde_json::json!("edited");
    fs::write(
        report_file(&ws, &report),
        serde_json_canonicalizer::to_vec(&edited).expect("canonical"),
    )
    .expect("report edited");
    let verified = ws.store.verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.path.starts_with("reports/")),
        "{verified:?}"
    );
    assert!(matches!(
        stored_report(&ws.store, &revision),
        Err(StoreError::Corrupt { .. })
    ));
}

#[test]
fn a_report_filed_under_another_revision_or_network_is_a_fault() {
    let ws = Workspace::new();
    let (revision, _, network, _) = checked_base(&ws);
    let other_revision = Revision::new(&"d".repeat(40)).expect("revision");
    let filed = ws
        .store
        .put_report(&report_bytes(&network, &other_revision))
        .expect("report");
    write_head_by_hand(&ws, &revision, &network, Some(&filed));
    let verified = ws.store.verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason.contains("another revision")),
        "{verified:?}"
    );
    let other_network = Digest::of_bytes(b"another network");
    let filed = ws
        .store
        .put_report(&report_bytes(&other_network, &revision))
        .expect("report");
    write_head_by_hand(&ws, &revision, &network, Some(&filed));
    let verified = ws.store.verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason.contains("another network")),
        "{verified:?}"
    );
    assert!(matches!(
        stored_report(&ws.store, &revision),
        Err(StoreError::Corrupt { .. })
    ));
}

#[test]
fn a_head_that_a_check_made_with_no_report_is_a_fault() {
    let ws = Workspace::new();
    let (revision, _, network, _) = checked_base(&ws);
    write_head_by_hand(&ws, &revision, &network, None);
    let verified = ws.store.verify();
    assert!(
        verified
            .faults
            .iter()
            .any(|fault| fault.reason.contains("names no report")),
        "{verified:?}"
    );
}

#[test]
fn a_report_left_by_a_crash_before_its_head_moved_is_a_notice() {
    let ws = Workspace::new();
    let (revision, _, network, report) = checked_base(&ws);
    let left = ws
        .store
        .put_report(&report_bytes(&network, &revision))
        .expect("report");
    assert_ne!(left, report);
    let verified = ws.store.verify();
    assert!(verified.ok(), "{:?}", verified.faults);
    assert!(
        verified
            .notices
            .iter()
            .any(|notice| notice.reason.starts_with("unreferenced report")),
        "{verified:?}"
    );
    assert_eq!(
        stored_report(&ws.store, &revision).expect("stored"),
        ws.store.get_report(&report).expect("report")
    );
}

#[test]
fn an_edit_of_a_report_and_its_head_together_is_not_detected() {
    // The trust boundary: the store checks each pointer and each object against its name, and a head and its report are
    // both files a writer of the state directory can rewrite. A rewrite of both that is consistent passes `verify`.
    let ws = Workspace::new();
    let (revision, _, network, _) = checked_base(&ws);
    let forged = ws
        .store
        .put_report(&report_bytes(&network, &revision))
        .expect("report");
    write_head_by_hand(&ws, &revision, &network, Some(&forged));
    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
    assert_eq!(
        stored_report(&ws.store, &revision).expect("stored"),
        report_bytes(&network, &revision)
    );
}

#[test]
fn a_check_names_the_network_it_re_checked_as_its_previous() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let before = ws
        .store
        .head(&base_revision)
        .expect("head")
        .expect("a head");
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &base_revision, &base, &ports).expect("check");
    let after = ws
        .store
        .head(&base_revision)
        .expect("head")
        .expect("a head");
    assert_ne!(after, before, "the check replaced the head");
    let manifest = ws.store.network_manifest(&after).expect("manifest");
    assert_eq!(
        manifest.previous,
        Some(Previous {
            revision: base_revision.clone(),
            network: before,
        })
    );
    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
}

#[test]
fn a_repeated_revise_of_a_regression_is_already_applied_with_the_same_findings() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let runner = judged_by_source();
    let first = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert_eq!(first.findings.len(), 1, "{:?}", first.findings);

    let nonces = CounterNonce::default();
    let languages = languages();
    let again = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-again"),
        &Ports {
            runner: &runner,
            nonces: &nonces,
            languages: &languages,
        },
        None,
    )
    .map(made)
    .expect("repeated revise");
    assert!(again.already_applied);
    assert_eq!(again.check_runs, 0);
    assert_eq!(again.findings, first.findings);
}

#[test]
fn a_repeated_revise_after_a_check_of_the_revised_revision_is_already_applied() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let runner = judged_by_source();
    let first = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert!(!first.already_applied);

    // The check replaces the head of the revised revision. Its network names that head as its previous, so the revision's
    // base is still the base revision, and a repeated revise must find it applied from the same base.
    let changed = Snapshot::copy_directory(&change, &ws.scratch("changed")).expect("snapshot");
    let nonces = CounterNonce::default();
    let languages = languages();
    let passing = all_pass();
    let ports = Ports {
        runner: &passing,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &first.revision, &changed, &ports).expect("check of the revised revision");
    let again = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &ws.scratch("out-again"),
        &Ports {
            runner: &runner,
            nonces: &nonces,
            languages: &languages,
        },
        None,
    )
    .map(made)
    .expect("repeated revise");
    assert!(again.already_applied);
    assert_eq!(again.check_runs, 0);
    // The check above replaced the stored results with passing ones, and the rebuilt report reads the stored results. So
    // the finding that `first` raised is not in `again`: the stored network no longer shows the change.
    assert!(
        !first.findings.is_empty(),
        "the first revise raised a finding"
    );
    assert!(again.findings.is_empty(), "{:?}", again.findings);
    assert_eq!(
        Some(again.network),
        ws.store.head(&first.revision).expect("head"),
        "the repeated revise names the checked head"
    );
    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
}

// ---------------------------------------------------------------------------------------------------------------------
// The environment of the base's checks (O88)
// ---------------------------------------------------------------------------------------------------------------------

/// A runner that checks as `inner` does and reports `environment`, as a runner under another harness or image does.
struct Under<'a> {
    inner: &'a dyn CheckRunner,
    environment: RunEnvironment,
}

impl CheckRunner for Under<'_> {
    fn environment(&self) -> RunEnvironment {
        self.environment.clone()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        self.inner.run_check(snapshot, check, inputs)
    }
}

/// The environment of `all_pass`, the one the bootstrap check records.
fn recorded_environment() -> RunEnvironment {
    RunEnvironment {
        harness_sha256: Digest::of_bytes(b"harness"),
        image_id: "image-test".to_owned(),
    }
}

fn another_harness() -> RunEnvironment {
    RunEnvironment {
        harness_sha256: Digest::of_bytes(b"another harness"),
        image_id: "image-test".to_owned(),
    }
}

fn another_image() -> RunEnvironment {
    RunEnvironment {
        harness_sha256: Digest::of_bytes(b"harness"),
        image_id: "image-other".to_owned(),
    }
}

#[test]
fn a_revise_under_another_harness_is_refused_before_any_check_and_leaves_the_store_byte_identical()
{
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let before = stored_bytes(&ws);
    let inner = all_pass();
    let runner = Under {
        inner: &inner,
        environment: another_harness(),
    };
    let error = run_revise(&ws, &base_revision, &base, &change, &runner).expect_err("refused");
    let ReviseError::Environment {
        base: named,
        recorded,
        runner: runner_environment,
        successor,
    } = &error
    else {
        panic!("an environment refusal, got {error}");
    };
    assert_eq!(named, &base_revision);
    assert_eq!(
        recorded.as_deref(),
        Some(&Environment::from(recorded_environment()))
    );
    assert_eq!(**runner_environment, Environment::from(another_harness()));
    assert_eq!(successor, &None);
    assert_eq!(inner.runs(), 0, "no check ran");
    assert_eq!(
        stored_bytes(&ws),
        before,
        "nothing was written, ids.json included"
    );
}

#[test]
fn a_revise_under_another_image_is_refused_and_leaves_the_store_byte_identical() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let before = stored_bytes(&ws);
    let inner = all_pass();
    let runner = Under {
        inner: &inner,
        environment: another_image(),
    };
    let error = run_revise(&ws, &base_revision, &base, &change, &runner).expect_err("refused");
    assert!(
        matches!(error, ReviseError::Environment { .. }),
        "got {error}"
    );
    assert_eq!(inner.runs(), 0, "no check ran");
    assert_eq!(stored_bytes(&ws), before);
}

#[test]
fn after_a_check_under_the_new_environment_a_revise_under_it_runs() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let inner = all_pass();
    let runner = Under {
        inner: &inner,
        environment: another_harness(),
    };
    let checked = check_with(&ws, &base_revision, &base, &runner).expect("check");
    assert_eq!(checked.environment, Environment::from(another_harness()));
    let change = change_tree(&ws.scratch("change"), "regression");
    let revised = run_revise(&ws, &base_revision, &base, &change, &runner).expect("revise");
    assert!(!revised.already_applied);
    assert_eq!(revised.check_runs, 2);
    assert_eq!(
        revised.environment,
        Some(Environment::from(another_harness()))
    );
    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
}

#[test]
fn a_no_op_under_another_harness_still_returns_the_base_environment() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "base");
    let inner = all_pass();
    let runner = Under {
        inner: &inner,
        environment: another_harness(),
    };
    let report = run_revise(&ws, &base_revision, &base, &change, &runner).expect("no-op");
    assert!(report.already_applied);
    assert_eq!(report.check_runs, 0);
    assert_eq!(
        report.environment,
        Some(Environment::from(recorded_environment()))
    );
}

#[test]
fn an_already_applied_change_under_another_harness_returns_the_recorded_environment() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let first = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect("revise");
    let again = change_tree(&ws.scratch("change-again"), "comment");
    let inner = all_pass();
    let runner = Under {
        inner: &inner,
        environment: another_harness(),
    };
    let repeated = run_revise(&ws, &base_revision, &base, &again, &runner).expect("repeated");
    assert!(repeated.already_applied);
    assert_eq!(repeated.check_runs, 0);
    assert_eq!(repeated.network, first.network);
    assert_eq!(
        repeated.environment,
        Some(Environment::from(recorded_environment())),
        "the environment of the revision's own head, not the runner's"
    );
    assert_eq!(inner.runs(), 0, "no check ran");
}

#[test]
fn a_stored_report_without_the_environment_is_not_recorded_and_is_read_unchanged() {
    let ws = Workspace::new();
    let (base_revision, base, network, _) = checked_base(&ws);
    // The report of the check, as a store from before the field was added would hold it: the same bytes without the key.
    let mut value: serde_json::Value =
        serde_json::from_slice(&stored_report(&ws.store, &base_revision).expect("report"))
            .expect("JSON");
    value.as_object_mut().expect("object").remove("environment");
    let old = serde_json_canonicalizer::to_vec(&value).expect("canonical");
    let digest = ws.store.put_report(&old).expect("report stored");
    write_head_by_hand(&ws, &base_revision, &network, Some(&digest));

    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
    assert_eq!(
        stored_report(&ws.store, &base_revision).expect("report"),
        old,
        "report returns it unchanged"
    );
    assert_eq!(
        Ledger::environment(&ws.store, &base_revision).expect("environment"),
        None
    );
    let change = change_tree(&ws.scratch("change"), "comment");
    let error = run_revise(&ws, &base_revision, &base, &change, &all_pass()).expect_err("refused");
    assert!(
        matches!(error, ReviseError::Environment { recorded: None, .. }),
        "not recorded, got {error}"
    );
}

#[test]
fn a_base_with_a_successor_under_another_harness_is_told_to_build_in_a_new_state_directory() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let base_network = ws
        .store
        .head(&base_revision)
        .expect("head")
        .expect("a head");
    // A revise from the base gives the base a successor, which `check` refuses to rewrite.
    let first = change_tree(&ws.scratch("change"), "comment");
    run_revise(&ws, &base_revision, &base, &first, &all_pass()).expect("revise");
    let successor = ws.store.successors(&base_network).expect("successors");
    assert_eq!(successor.len(), 1);

    let second = change_tree(&ws.scratch("change-two"), "regression");
    let inner = all_pass();
    let runner = Under {
        inner: &inner,
        environment: another_harness(),
    };
    let error = run_revise(&ws, &base_revision, &base, &second, &runner).expect_err("refused");
    let message = error.to_string();
    assert!(
        matches!(&error, ReviseError::Environment { successor: Some(named), .. } if named == &successor[0]),
        "got {error}"
    );
    assert!(message.contains("new state directory"), "{message}");
    assert!(message.contains("harness"), "{message}");
    assert!(!message.contains("run `check`"), "{message}");
}

// ---------------------------------------------------------------------------------------------------------------------
// New checks in revise (O96): the step joined to the revision loop
// ---------------------------------------------------------------------------------------------------------------------

/// The package the new checks are asked for. The fixture's module is `waiting_queue.queue`, so its package is this one.
const PACKAGE_NAME: &str = "waiting_queue";

/// A base run of a new check that passes and counts (the outcome the step keeps), for `Stepping::new`.
const PASS: Option<RunOutcome> = Some(RunOutcome::Passed);
/// A run of a new check that fails.
const FAIL: Option<RunOutcome> = Some(RunOutcome::Failed);
/// A run of a new check that gives no result, as a timeout does.
const NO_RESULT: Option<RunOutcome> = None;

/// A runner for the new checks. The two stored checks always pass, as `all_pass` does. A new check takes the next outcome of
/// its purpose from a queue: `None` gives no result, and an empty queue passes. Every run from the `down_from`th on is
/// unavailable.
#[derive(Default)]
struct Stepping {
    base: Mutex<VecDeque<Option<RunOutcome>>>,
    changed: Mutex<VecDeque<Option<RunOutcome>>>,
    runs: Mutex<Vec<(String, Purpose)>>,
    down_from: Mutex<Option<usize>>,
    /// A check that gives no result at the changed revision, when set.
    silent: Mutex<Option<String>>,
}

impl Stepping {
    fn new(base: &[Option<RunOutcome>], changed: &[Option<RunOutcome>]) -> Self {
        Self {
            base: Mutex::new(base.iter().copied().collect()),
            changed: Mutex::new(changed.iter().copied().collect()),
            ..Self::default()
        }
    }

    /// The check `check` fails at the changed revision, as a stored check that stops holding does.
    fn failing_at_changed(self, check: &str) -> Self {
        *self.silent.lock().expect("lock") = Some(check.to_owned());
        self
    }

    /// Every run from the `count`th on is unavailable.
    fn down_from(self, count: usize) -> Self {
        *self.down_from.lock().expect("lock") = Some(count);
        self
    }

    /// The checks asked for at `purpose`, in order.
    fn asked(&self, purpose: Purpose) -> Vec<String> {
        self.runs
            .lock()
            .expect("lock")
            .iter()
            .filter(|(_, found)| *found == purpose)
            .map(|(check, _)| check.clone())
            .collect()
    }

    /// The number of runs asked for, of any check and purpose.
    fn total(&self) -> usize {
        self.runs.lock().expect("lock").len()
    }
}

impl CheckRunner for Stepping {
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
        let count = {
            let mut runs = self.runs.lock().expect("lock");
            runs.push((check.common.id.as_str().to_owned(), inputs.purpose));
            runs.len()
        };
        let down = *self.down_from.lock().expect("lock");
        if down.is_some_and(|from| count >= from) {
            return Err(CheckRunError::unavailable("the runner is gone"));
        }
        let silent = self.silent.lock().expect("lock").clone();
        if inputs.purpose == Purpose::Changed && silent.as_deref() == Some(check.common.id.as_str())
        {
            return Ok(ran(check, inputs, RunOutcome::Failed));
        }
        if matches!(check.common.id.as_str(), CHECK_ENQUEUE | CHECK_SIZE) {
            return Ok(ran(check, inputs, RunOutcome::Passed));
        }
        let queue = if inputs.purpose == Purpose::Base {
            &self.base
        } else {
            &self.changed
        };
        match queue.lock().expect("lock").pop_front().unwrap_or(PASS) {
            Some(outcome) => Ok(ran(check, inputs, outcome)),
            None => Err(CheckRunError::new("the runner gave no result")),
        }
    }
}

/// A trace of the fixture's enqueue: the class is built, and an item is added. Its operations are named from the package.
fn join_step(operation: &str, args: Value) -> Value {
    json!({
        "call": {"operation": operation, "args": args},
        "expect": {"returns": null},
        "observations": [],
    })
}

/// A trace that passes on the base: a queue of capacity one takes one item.
fn join_body() -> String {
    json!({"steps": [
        join_step("queue.WaitingQueue.__init__", json!([1])),
        join_step("queue.WaitingQueue.enqueue", json!(["a"])),
    ]})
    .to_string()
}

/// A trace whose second enqueue raises on the base, so the failing control fails there as it must.
fn join_control() -> String {
    json!({"steps": [
        join_step("queue.WaitingQueue.__init__", json!([1])),
        join_step("queue.WaitingQueue.enqueue", json!(["a"])),
        join_step("queue.WaitingQueue.enqueue", json!(["b"])),
    ]})
    .to_string()
}

/// The reply of `checks-change` that writes one check for each numbered obligation of the request, on `enqueue`.
fn checks_change(numbers: &[u64]) -> Value {
    let checks: Vec<Value> = numbers
        .iter()
        .map(|number| {
            json!({
                "obligation": number,
                "body": join_body(),
                "failing_control": join_control(),
                "witness": join_body(),
            })
        })
        .collect();
    json!({"checks": checks, "inexpressible": []})
}

/// The reply of `check-review` that approves each numbered check.
fn approve_all(numbers: &[usize]) -> Value {
    let reviews: Vec<Value> = numbers
        .iter()
        .map(|number| {
            json!({"check": number, "tests_obligation": true, "only_required": true, "reason": ""})
        })
        .collect();
    json!({"reviews": reviews})
}

/// The reply of `check-review` that refuses check 1.
fn refuse_first() -> Value {
    json!({"reviews": [
        {"check": 1, "tests_obligation": false, "only_required": true, "reason": "the test also checks the size"},
    ]})
}

/// A model reply with the given value, as the adapter gives it.
fn model_reply(value: Value) -> Result<ModelReply, ModelCallError> {
    Ok(ModelReply {
        value,
        call: RecordId::new("call-echo").expect("a call"),
        model: Text::new("model-test").expect("a model"),
        cost: Cost::from_micro_dollars(1_000),
    })
}

/// The ports of a revise or a check, with the given runner.
fn ports_for<'a>(
    runner: &'a dyn CheckRunner,
    nonces: &'a CounterNonce,
    languages: &'a [&'a dyn Language],
) -> Ports<'a> {
    Ports {
        runner,
        nonces,
        languages,
    }
}

/// Runs a revise of `change` over the base with the new checks, with `cap` obligations at most and `resume`, when given.
fn revise_with_checks(
    ws: &Workspace,
    base_revision: &Revision,
    base: &Snapshot,
    change: &Path,
    runner: &dyn CheckRunner,
    models: &FakeModel,
    resume: Option<&RecordId>,
) -> Result<Revised, ReviseError> {
    revise_capped(ws, base_revision, base, change, runner, models, resume, 40)
}

#[expect(
    clippy::too_many_arguments,
    reason = "a test helper that passes every input of a revise"
)]
fn revise_capped(
    ws: &Workspace,
    base_revision: &Revision,
    base: &Snapshot,
    change: &Path,
    runner: &dyn CheckRunner,
    models: &FakeModel,
    resume: Option<&RecordId>,
    cap: usize,
) -> Result<Revised, ReviseError> {
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = ports_for(runner, &nonces, &languages);
    let extend = Extend {
        store: &ws.store,
        models,
        package: PACKAGE_NAME,
        max_cost: Cost::from_micro_dollars(5_000_000),
        max_new_obligations: cap,
        resume,
    };
    let out = unique(ws, "out");
    revise(
        &ws.store,
        base_revision,
        base,
        ChangeSource::Directory(change),
        &out,
        &ports,
        Some(&extend),
    )
}

/// A reply of `sources-disagree` that the model cut off at the output limit.
fn cut() -> Result<ModelReply, ModelCallError> {
    Err(ModelCallError::Truncated {
        call: RecordId::new("call-cut").expect("a call"),
        charged: Cost::from_micro_dollars(1_000),
    })
}

/// The report of a revise that committed, or was made without the step.
fn committed(revised: Result<Revised, ReviseError>) -> ReviseReport {
    made(revised.expect("the revise"))
}

/// The canonical engine report bytes of a report, which a stored head returns.
fn engine_bytes(report: &ReviseReport) -> Vec<u8> {
    EngineReport::from_revise(report)
        .and_then(|engine| engine.canonical_json())
        .expect("the report")
}

/// A directory that no earlier call of this test used. A revise needs an empty directory for the changed tree.
fn unique(ws: &Workspace, name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    ws.scratch(&format!("{name}-{}", NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// The changed snapshot of `change`, read into a directory of its own.
fn changed_snapshot(ws: &Workspace, change: &Path) -> Snapshot {
    Snapshot::copy_directory(change, &unique(ws, "snap")).expect("the changed snapshot")
}

/// A tree of the fixture in which `enqueue` and `size` are rewritten without changing what they do on reachable states: the
/// queue never holds more than its capacity, so `>=` and `==` agree. Both symbols change, so each has its own group.
fn healthy_tree(root: &Path) -> PathBuf {
    let change = change_tree(root, "base");
    let file = change.join("waiting_queue/queue.py");
    let text = fs::read_to_string(&file).expect("queue.py");
    let rewritten = text
        .replace(
            "if len(self.items) >= self.capacity:",
            "if len(self.items) == self.capacity:",
        )
        .replace(
            "        return len(self.items)",
            "        return int(len(self.items))",
        );
    assert_ne!(rewritten, text, "the rewrite changes the file");
    fs::write(&file, rewritten).expect("write the rewrite");
    change
}

/// The index of a run, as the store keeps it: its lines are removed from the end, which is a crash before the last line.
fn drop_last_index_line(ws: &Workspace, run: &RecordId) {
    let path = ws
        .target_dir()
        .join("runs")
        .join(run.as_str())
        .join("index.jsonl");
    let text = fs::read_to_string(&path).expect("the index");
    let mut lines: Vec<&str> = text.lines().collect();
    lines.pop().expect("a line to drop");
    fs::write(&path, lines.join("\n") + "\n").expect("the index is written");
}

/// A revise of the change with no step, through the same ports as `revise_with_checks`.
fn revise_without_step(
    ws: &Workspace,
    base_revision: &Revision,
    base: &Snapshot,
    change: &Path,
    runner: &dyn CheckRunner,
) -> Result<Revised, ReviseError> {
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = ports_for(runner, &nonces, &languages);
    let out = unique(ws, "out");
    revise(
        &ws.store,
        base_revision,
        base,
        ChangeSource::Directory(change),
        &out,
        &ports,
        None,
    )
}

#[test]
fn a_defect_no_stored_check_sees_is_a_finding_on_the_stored_claim() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.checks.len(), 1, "{new_checks:?}");
    assert!(new_checks.dropped.is_empty(), "{new_checks:?}");
    // Two calls of 1000 micro-dollars each, the checks-change call and its review, are the step's cost and the revise's.
    assert_eq!(new_checks.cost_usd.micro_dollars(), 2_000);
    assert_eq!(report.model_cost.micro_dollars(), 2_000);
    assert!(
        report.findings.iter().any(|finding| matches!(
            finding,
            FindingEntry::BehaviorChanged { claim, .. } if claim.as_str() == CLAIM_ENQUEUE
        )),
        "{:?}",
        report.findings
    );
    let verified = ws.store.verify();
    assert!(verified.ok(), "{verified:?}");
}

#[test]
fn a_healthy_rewrite_gives_no_finding() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = healthy_tree(&ws.scratch("change"));
    let models = FakeModel::new();
    // Both symbols change and both claims are selected, so two groups are asked: one for each claim's obligation.
    for _ in 0..3 {
        models.script("checks-change", model_reply(checks_change(&[1])));
        models.script("check-review", model_reply(approve_all(&[1])));
    }
    let runner = judged_by_source();
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    // A step that runs to its end is not stopped, so nothing of it is unfinished. The size obligation's body is refused, since
    // it does not call `size`: the step goes on past it, and the refusal is listed.
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.checks.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "refused", "{new_checks:?}");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_check_that_fails_on_the_base_never_becomes_a_finding() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    // The first request and its second request: no review is asked, since no check qualifies.
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("checks-change", model_reply(checks_change(&[1])));
    let runner = Stepping::new(&[FAIL, FAIL], &[]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "base");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_check_the_review_refuses_never_becomes_a_finding() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(refuse_first()));
    let runner = Stepping::new(&[PASS], &[]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "review");
    assert_eq!(
        new_checks.dropped[0].reason,
        "the test also checks the size"
    );
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn an_unstable_check_never_becomes_a_finding() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    // The change fails once and then passes: the check is unstable, and it is dropped.
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, PASS]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "unstable");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_new_check_that_times_out_makes_no_orphan() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[NO_RESULT]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "no_result", "{new_checks:?}");
    assert!(report.identity.orphans.is_empty(), "{:?}", report.identity);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_budget_stop_keeps_the_changed_revision_unpublished() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = healthy_tree(&ws.scratch("change"));
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    // The second group's request is refused by the budget.
    models.script(
        "checks-change",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        }),
    );
    let runner = Stepping::new(&[PASS, PASS], &[]);
    let result = revise_with_checks(&ws, &base_revision, &base, &change, &runner, &models, None);
    assert!(
        matches!(&result, Err(ReviseError::Stopped { stage, .. }) if stage.starts_with("checks-change")),
        "{result:?}"
    );
    let changed = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(
        ws.store.head(&changed).expect("head"),
        None,
        "a stopped step never publishes a partial network"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_crash_in_a_group_is_resumed_with_no_model_call_repeated() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    // The runs are the two stored checks at the changed revision, the base run, then the changed run, which is down.
    let down = Stepping::new(&[PASS], &[]).down_from(4);
    let error = revise_with_checks(&ws, &base_revision, &base, &change, &down, &models, None)
        .expect_err("the runner is down");
    let ReviseError::Unavailable { run: Some(run), .. } = error else {
        panic!("unavailable, with its run: {error:?}");
    };
    assert!(ws.store.head(&base_revision).expect("head").is_some());
    let paid = models.requests().len();
    let changed_revision = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(
        ws.store.head(&changed_revision).expect("head"),
        None,
        "nothing is committed"
    );

    let up = Stepping::new(&[], &[FAIL, FAIL]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &up,
        &models,
        Some(&run),
    ));
    assert_eq!(
        models.requests().len(),
        paid,
        "the resume pays for no completed call"
    );
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.run, run);
    assert_eq!(new_checks.checks.len(), 1, "{new_checks:?}");
    assert!(ws.store.verify().ok());
}

#[test]
fn a_resume_after_a_base_run_does_not_run_it_again() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let down = Stepping::new(&[PASS], &[]).down_from(4);
    let ReviseError::Unavailable { run: Some(run), .. } =
        revise_with_checks(&ws, &base_revision, &base, &change, &down, &models, None)
            .expect_err("the runner is down")
    else {
        panic!("unavailable, with its run");
    };
    // The base run of the new check is in the index: the resume asks for its base run only once more, after the change.
    let up = Stepping::new(&[], &[FAIL, FAIL]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &up,
        &models,
        Some(&run),
    ));
    // The first base run is in the index, so only the second, after the changed run fails, is asked for.
    assert_eq!(
        up.asked(Purpose::Base).len(),
        1,
        "the first base run was not run again"
    );
    assert_eq!(report.new_checks.expect("the new checks").checks.len(), 1);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_resume_after_the_head_moved_only_writes_the_complete_entry() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let run = first
        .new_checks
        .as_ref()
        .expect("the new checks")
        .run
        .clone();
    let network = first.network;
    assert!(ws.store.run_manifest_of(&network).expect("read").is_some());
    // The head moved, and the crash came before the `complete` entry.
    drop_last_index_line(&ws, &run);
    assert!(ws.store.run_manifest_of(&network).expect("read").is_none());

    let runner = Stepping::new(&[], &[]);
    let paid = models.requests().len();
    let stored = match revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        Some(&run),
    )
    .expect("the resume")
    {
        Revised::Stored(stored) => stored,
        Revised::Made(_) => panic!("a head that was made is returned as stored"),
    };
    assert_eq!(stored.report, engine_bytes(&first));
    assert_eq!(runner.total(), 0, "no check runs");
    assert_eq!(models.requests().len(), paid, "no call");
    assert!(
        ws.store.run_manifest_of(&network).expect("read").is_some(),
        "the entry is written"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_repeat_returns_the_stored_report_with_and_without_flags() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let paid = models.requests().len();
    let runner = Stepping::new(&[], &[]);
    for revised in [
        revise_with_checks(&ws, &base_revision, &base, &change, &runner, &models, None),
        revise_without_step(&ws, &base_revision, &base, &change, &runner),
    ] {
        let Revised::Stored(stored) = revised.expect("the repeat") else {
            panic!("a repeat of a head made with the step is stored");
        };
        assert_eq!(stored.report, engine_bytes(&first));
    }
    assert_eq!(runner.total(), 0, "a repeat runs no check");
    assert_eq!(models.requests().len(), paid, "a repeat calls no model");
}

#[test]
fn flags_on_a_head_made_without_the_step_are_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let plain = committed(revise_without_step(
        &ws,
        &base_revision,
        &base,
        &change,
        &all_pass(),
    ));
    assert!(plain.new_checks.is_none());
    let models = FakeModel::new();
    let error = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    )
    .expect_err("the step is missing");
    assert!(
        matches!(error, ReviseError::StepMissing { .. }),
        "{error:?}"
    );
    assert_eq!(models.requests().len(), 0, "nothing is asked");
}

#[test]
fn a_repeat_after_a_check_is_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    // `check` re-checks the revision with its complete step, which moves the head.
    let snapshot = changed_snapshot(&ws, &change);
    let revision = revision_of_snapshot(&snapshot);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = ports_for(&runner, &nonces, &languages);
    check(&ws.store, &revision, &snapshot, &ports).expect("the check");
    assert_ne!(ws.store.head(&revision).expect("head"), Some(first.network));

    let error = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    )
    .expect_err("re-checked after the step");
    assert!(
        matches!(error, ReviseError::RecheckedAfterStep { .. }),
        "{error:?}"
    );
    let error = revise_without_step(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
    )
    .expect_err("re-checked after the step");
    assert!(
        matches!(error, ReviseError::RecheckedAfterStep { .. }),
        "{error:?}"
    );
}

#[test]
fn a_check_is_refused_while_the_steps_run_is_not_complete() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let run = first
        .new_checks
        .as_ref()
        .expect("the new checks")
        .run
        .clone();
    drop_last_index_line(&ws, &run);
    let snapshot = changed_snapshot(&ws, &change);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = ports_for(&runner, &nonces, &languages);
    let error = check(&ws.store, &first.revision, &snapshot, &ports).expect_err("refused");
    let flags = hypertrial_orchestration::revise::STEP_RESUME_FLAGS;
    assert!(
        error.to_string().ends_with(&format!(
            "resume it with --resume {run} {flags} before checking"
        )),
        "{error}"
    );
    match error {
        ReviseError::StepIncomplete { run: named, .. } => assert_eq!(named, run),
        other => panic!("refused while incomplete: {other:?}"),
    }
}

#[test]
fn an_unavailable_runner_in_the_step_commits_nothing_and_names_the_run() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let down = Stepping::new(&[PASS], &[]).down_from(4);
    let error = revise_with_checks(&ws, &base_revision, &base, &change, &down, &models, None)
        .expect_err("the runner is down");
    match &error {
        ReviseError::Unavailable { run: Some(run), .. } => {
            assert_eq!(run.as_str(), "run-0001", "{error:?}");
            assert!(error.to_string().contains("--resume run-0001"), "{error}");
        }
        other => panic!("unavailable, with its run: {other:?}"),
    }
    let snapshot = changed_snapshot(&ws, &change);
    assert_eq!(
        ws.store
            .head(&revision_of_snapshot(&snapshot))
            .expect("head"),
        None,
        "nothing is committed"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_resume_with_another_cap_is_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let down = Stepping::new(&[PASS], &[]).down_from(4);
    let ReviseError::Unavailable { run: Some(run), .. } =
        revise_with_checks(&ws, &base_revision, &base, &change, &down, &models, None)
            .expect_err("the runner is down")
    else {
        panic!("unavailable, with its run");
    };
    let error = revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
        41,
    )
    .expect_err("another cap");
    assert!(matches!(error, ReviseError::Resume { .. }), "{error:?}");
    assert!(ws.store.verify().ok());
}

#[test]
fn a_resume_naming_another_run_is_refused_when_the_head_is_made() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    assert_eq!(
        report.new_checks.as_ref().map(|new| new.checks.len()),
        Some(1)
    );
    // The head is made by run-0001. A resume that names another run is refused, and nothing is run or asked.
    let other = RecordId::new("run-0002").expect("a run");
    let error = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&other),
    )
    .expect_err("another run");
    assert!(matches!(error, ReviseError::Resume { .. }), "{error:?}");
    assert_eq!(
        models.requests().len(),
        2,
        "the request and the review only"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_step_on_a_base_made_with_the_step_runs_and_verifies() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    assert_eq!(
        first.new_checks.as_ref().map(|new| new.checks.len()),
        Some(1)
    );
    // The second change is made on the revision the first step made, so its base carries the first step's check.
    let made_base = Snapshot::copy_directory(&change, &ws.scratch("made-base")).expect("the base");
    let second_change = change_tree(&ws.scratch("second-change"), "init");
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    models.script("claims-inferred", model_reply(json!({"claims": []})));
    for _ in 0..3 {
        models.script("checks-change", model_reply(checks_change(&[1])));
        models.script("check-review", model_reply(approve_all(&[1])));
    }
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let second = committed(revise_with_checks(
        &ws,
        &first.revision,
        &made_base,
        &second_change,
        &runner,
        &models,
        None,
    ));
    assert_ne!(second.revision, first.revision);
    assert!(second.new_checks.is_some(), "{second:?}");
    assert!(ws.store.verify().ok());
}

#[test]
fn a_stopped_run_has_no_complete_entry_and_requires_resume() {
    let ws = Workspace::new();
    stopped_then_resumed(
        &ws,
        ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        },
        false,
    );
}

#[test]
fn two_changes_to_one_base_do_not_affect_each_other() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let base_head = ws.store.head(&base_revision).expect("head");
    let regression = change_tree(&ws.scratch("regression"), "regression");
    let healthy = healthy_tree(&ws.scratch("healthy"));
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    script_complete(&models);
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &regression,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let second = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &healthy,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    ));
    assert_ne!(first.network, second.network);
    assert_ne!(first.revision, second.revision);
    assert_eq!(
        ws.store.head(&base_revision).expect("head"),
        base_head,
        "the base is unchanged"
    );
    let (base_network, _) = ws.store.load_network(&base_revision).expect("the base");
    assert!(
        base_network
            .records()
            .all(|record| !matches!(record, Record::Check(_))
                || record.id().as_str() == CHECK_ENQUEUE
                || record.id().as_str() == CHECK_SIZE),
        "the base holds none of the new checks"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_revise_without_the_step_has_no_new_checks_key() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "comment");
    let report = committed(revise_without_step(
        &ws,
        &base_revision,
        &base,
        &change,
        &all_pass(),
    ));
    assert!(report.new_checks.is_none());
    let engine: Value = serde_json::from_slice(&engine_bytes(&report)).expect("json");
    assert!(engine.get("new_checks").is_none(), "{engine}");
}

/// The revision of a snapshot, read from its digest, as the loops name a directory's revision.
fn revision_of_snapshot(snapshot: &Snapshot) -> Revision {
    directory_revision(snapshot)
}

#[test]
fn a_malformed_reply_is_listed_and_drops_its_checks() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    // The reply has the wrong shape, and so does its repair: the group's checks are dropped and its stage is listed.
    let malformed = json!({"checks": "none", "inexpressible": []});
    models.script("checks-change", model_reply(malformed.clone()));
    models.script("checks-change", model_reply(malformed));
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(
        new_checks.malformed,
        vec!["checks-change/1/1".to_owned()],
        "{new_checks:?}"
    );
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "malformed");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_cap_of_zero_asks_nothing_and_counts_what_it_leaves_out() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        0,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(
        new_checks.selected.len(),
        1,
        "the claim is selected: {new_checks:?}"
    );
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.not_asked, 1, "{new_checks:?}");
    assert!(models.requests().is_empty(), "no model call is made");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_refusal_without_a_reason_is_listed_with_no_reason_given() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script(
        "check-review",
        model_reply(json!({"reviews": [
            {"check": 1, "tests_obligation": false, "only_required": true, "reason": ""},
        ]})),
    );
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "review");
    assert_eq!(new_checks.dropped[0].reason, "no reason given");
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_malformed_repair_keeps_the_first_replys_check_and_names_its_stage() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    // The first reply has one check for the obligation and one for a number the request does not give, which is refused.
    // Its repair is malformed as a whole, so the first reply's accepted check is kept and the stage is named.
    let mut first = checks_change(&[1]);
    first["checks"]
        .as_array_mut()
        .expect("the checks")
        .push(json!({"obligation": 99, "body": join_body(), "failing_control": join_control(), "witness": join_body()}));
    models.script("checks-change", model_reply(first));
    models.script(
        "checks-change",
        model_reply(json!({"checks": "none", "inexpressible": []})),
    );
    models.script("check-review", model_reply(approve_all(&[1])));
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(
        new_checks.malformed,
        vec!["checks-change/1/1".to_owned()],
        "{new_checks:?}"
    );
    assert_eq!(
        new_checks.checks.len(),
        1,
        "the first reply's check is kept: {new_checks:?}"
    );
    assert_eq!(
        models.requests().len(),
        3,
        "the first request, its repair and the review"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_repeat_from_another_base_is_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let regression = change_tree(&ws.scratch("regression"), "regression");
    let comment = change_tree(&ws.scratch("comment"), "comment");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &regression,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    // Another base, committed by a revise with no step: the comment tree, made from the base.
    let other = committed(revise_without_step(
        &ws,
        &base_revision,
        &base,
        &comment,
        &all_pass(),
    ));
    let other_base = changed_snapshot(&ws, &comment);
    let paid = models.requests().len();
    let runner = Stepping::new(&[], &[]);
    for revised in [
        revise_with_checks(
            &ws,
            &other.revision,
            &other_base,
            &regression,
            &runner,
            &models,
            None,
        ),
        revise_without_step(&ws, &other.revision, &other_base, &regression, &runner),
    ] {
        let error = revised.expect_err("the head was made from another base");
        assert!(matches!(error, ReviseError::Base { .. }), "{error:?}");
    }
    assert_eq!(runner.total(), 0, "no check runs");
    assert_eq!(models.requests().len(), paid, "no call");
    assert!(ws.store.verify().ok());
}

#[test]
fn a_repeat_of_an_unfinished_run_names_the_run_and_a_resume_clears_it() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let run = first
        .new_checks
        .as_ref()
        .expect("the new checks")
        .run
        .clone();
    drop_last_index_line(&ws, &run);
    let runner = Stepping::new(&[], &[]);
    let retry = revise_with_checks(&ws, &base_revision, &base, &change, &runner, &models, None);
    assert!(
        matches!(&retry, Err(ReviseError::Resume { reason }) if reason.contains(run.as_str())),
        "the repeat names the run: {retry:?}"
    );
    let Revised::Stored(resumed) = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        Some(&run),
    )
    .expect("the resume") else {
        panic!("a resume of a head is stored");
    };
    assert_eq!(
        resumed.unfinished, None,
        "the resume wrote the complete entry"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_claim_that_no_longer_counts_is_listed_as_downgraded() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = healthy_tree(&ws.scratch("change"));
    let models = FakeModel::new();
    script_complete(&models);
    // The stored check on enqueue fails at the changed revision, so its claim is held there and lapses.
    let runner = Stepping::new(&[PASS, PASS], &[]).failing_at_changed(CHECK_ENQUEUE);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(
        report
            .downgraded
            .iter()
            .any(|claim| claim.as_str() == CLAIM_ENQUEUE),
        "{:?}",
        report.downgraded
    );
    assert_eq!(new_checks.downgraded, report.downgraded);
    assert!(ws.store.verify().ok());
}

#[test]
fn an_obligation_the_model_cannot_express_is_listed_with_its_reason() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script(
        "checks-change",
        model_reply(json!({
            "checks": [],
            "inexpressible": [{"obligation": 1, "reason": "the queue cannot be set up in one trace"}],
        })),
    );
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.inexpressible.len(), 1, "{new_checks:?}");
    assert_eq!(
        new_checks.inexpressible[0].reason,
        "the queue cannot be set up in one trace"
    );
    assert_eq!(
        models.requests().len(),
        1,
        "no review is asked for an inexpressible obligation"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_symbol_with_no_claim_is_counted_as_not_filled() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    // The constructor changes and has no claim, so step 2 fills it. The fill finds no claim of it, so the symbol is counted.
    let change = change_tree(&ws.scratch("change"), "base");
    let file = change.join("waiting_queue/queue.py");
    let text = fs::read_to_string(&file).expect("queue.py");
    let rewritten = text.replace("self.capacity = capacity", "self.capacity = int(capacity)");
    assert_ne!(rewritten, text, "the rewrite changes the constructor");
    fs::write(&file, rewritten).expect("write the rewrite");
    let models = FakeModel::new();
    models.script("claims-inferred", model_reply(json!({"claims": []})));
    script_complete(&models);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.not_filled, 1, "{new_checks:?}");
    assert!(new_checks.added_claims.is_empty(), "{new_checks:?}");
    assert!(ws.store.verify().ok());
}

#[test]
fn a_changed_file_that_is_not_utf8_is_listed_with_no_diff() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "base");
    let file = change.join("waiting_queue/queue.py");
    let mut bytes = fs::read(&file).expect("queue.py");
    bytes.extend_from_slice(b"# caf\xe9\n");
    fs::write(&file, bytes).expect("write the rewrite");
    let models = FakeModel::new();
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(
        new_checks.no_diff,
        vec!["waiting_queue/queue.py".to_owned()],
        "{new_checks:?}"
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_malformed_second_request_drops_its_checks_and_names_its_stage() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    // The first check fails on the base, so the second request is asked; its reply and its repair are malformed.
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script(
        "checks-change",
        model_reply(json!({"checks": "none", "inexpressible": []})),
    );
    models.script(
        "checks-change",
        model_reply(json!({"checks": "none", "inexpressible": []})),
    );
    let runner = Stepping::new(&[FAIL, FAIL], &[]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(
        new_checks.malformed,
        vec!["checks-change/1/2".to_owned()],
        "{new_checks:?}"
    );
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "malformed");
    assert_eq!(
        models.requests().len(),
        3,
        "the first request, the second and its repair; no review"
    );
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_malformed_review_drops_its_group_and_names_its_stage() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(json!({"reviews": "none"})));
    models.script("check-review", model_reply(json!({"reviews": "none"})));
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(
        new_checks.malformed,
        vec!["check-review/1".to_owned()],
        "{new_checks:?}"
    );
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "malformed");
    assert_eq!(
        models.requests().len(),
        3,
        "the check, the review and its repair"
    );
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_resume_after_a_malformed_reply_makes_no_call() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(json!({"reviews": "none"})));
    models.script("check-review", model_reply(json!({"reviews": "none"})));
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let run = first
        .new_checks
        .as_ref()
        .expect("the new checks")
        .run
        .clone();
    drop_last_index_line(&ws, &run);
    let paid = models.requests().len();
    let runner = Stepping::new(&[], &[]);
    let Revised::Stored(resumed) = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        Some(&run),
    )
    .expect("the resume") else {
        panic!("a resume of a head is stored");
    };
    assert_eq!(
        models.requests().len(),
        paid,
        "a final malformed reply is not asked again"
    );
    assert_eq!(resumed.report, engine_bytes(&first));
    assert_eq!(resumed.unfinished, None);
    assert!(ws.store.verify().ok());
}

#[test]
fn an_approved_check_with_a_refused_duplicate_reading_is_kept() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    // Two approvals of check 1: the label refuses the duplicate, so the reply is repaired, and both readings stand, so the
    // check is kept. The repair gives the same two approvals.
    let twice = json!({"reviews": [
        {"check": 1, "tests_obligation": true, "only_required": true, "reason": ""},
        {"check": 1, "tests_obligation": true, "only_required": true, "reason": ""},
    ]});
    models.script("check-review", model_reply(twice.clone()));
    models.script("check-review", model_reply(twice));
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.checks.len(), 1, "{new_checks:?}");
    assert!(new_checks.dropped.is_empty(), "{new_checks:?}");
    assert!(ws.store.verify().ok());
}

/// The inferred claim of `__init__`, which cites one line of the base's `queue.py`.
fn init_claim(line: u64, quote: &str) -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.queue.WaitingQueue.__init__",
        "condition": "a queue is built",
        "guarantee": "the capacity is stored",
        "citations": [{"path": "waiting_queue/queue.py", "start": line, "end": line, "quote": quote}],
        "assumptions": [],
    }]})
}

/// The one obligation of the inferred claim of `__init__`.
fn init_obligations() -> Value {
    json!({"obligations": [
        {"claim": 1, "subject": "waiting_queue.queue.WaitingQueue.__init__", "condition": "the capacity is an int", "guarantee": "the capacity is stored as given"},
    ]})
}

/// The fidelity judgement of the one obligation of `__init__`, which covers its claim.
fn init_fidelity() -> Value {
    json!({
        "judgements": [{"obligation": 1, "verdict": "part_of_claim"}],
        "claim_covered": true,
        "missing": "",
    })
}

/// The stages of the fill for `__init__`, then the group of its one obligation.
fn script_init_fill(models: &FakeModel, line: u64, quote: &str) {
    models.script("claims-inferred", model_reply(init_claim(line, quote)));
    models.script("obligations", model_reply(init_obligations()));
    models.script("fidelity", model_reply(init_fidelity()));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
}

#[test]
fn a_defect_is_a_finding_on_an_added_claim_and_is_marked() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    script_init_fill(&models, 9, "def __init__(self, capacity):");
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert_eq!(new_checks.added_claims.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.checks.len(), 1, "{new_checks:?}");
    let [FindingEntry::BehaviorChanged { added_claim, .. }] = report.findings.as_slice() else {
        panic!("one finding, got {:?}", report.findings);
    };
    assert!(*added_claim, "{:?}", report.findings);
    assert!(
        !report
            .identity
            .carried
            .contains(&new_checks.added_claims[0])
    );
}

/// The step's revise on a store whose head write fails: the crash after the run's `step` line and before the head moves.
fn revise_unheaded(
    ws: &Workspace,
    base_revision: &Revision,
    base: &Snapshot,
    change: &Path,
    runner: &dyn CheckRunner,
    models: &FakeModel,
    resume: Option<&RecordId>,
) -> Result<Revised, ReviseError> {
    let nonces = CounterNonce::default();
    let languages = languages();
    let ports = ports_for(runner, &nonces, &languages);
    let extend = Extend {
        store: &ws.store,
        models,
        package: PACKAGE_NAME,
        max_cost: Cost::from_micro_dollars(5_000_000),
        max_new_obligations: 40,
        resume,
    };
    let crashing = Crashing {
        inner: &ws.store,
        fail_put_record_at: None,
        fail_set_head: true,
        puts: Cell::new(0),
    };
    let out = unique(ws, "out");
    revise(
        &crashing,
        base_revision,
        base,
        ChangeSource::Directory(change),
        &out,
        &ports,
        Some(&extend),
    )
}

/// A stopped step requires its original run to resume, preserving the already completed group.
fn stopped_then_resumed(ws: &Workspace, stop: ModelCallError, _unheaded: bool) {
    let (base_revision, base) = bootstrap(ws);
    let change = healthy_tree(&ws.scratch("change"));
    let changed_revision = revision_of_snapshot(&changed_snapshot(ws, &change));
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    models.script("checks-change", Err(stop));
    let first = revise_with_checks(
        ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    );
    let Err(ReviseError::Stopped { run, stage, .. }) = first else {
        panic!("expected stopped: {first:?}")
    };
    assert_eq!(stage, "checks-change");
    assert_eq!(ws.store.head(&changed_revision).expect("head"), None);
    let index = fs::read_to_string(
        ws.target_dir()
            .join("runs")
            .join(run.as_str())
            .join("index.jsonl"),
    )
    .expect("run index");
    assert!(
        index
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("index entry"))
            .all(|entry| entry["kind"] != "complete"),
        "a stopped run has no complete entry"
    );
    let paid = models.requests().len();
    let retry = revise_with_checks(
        ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    );
    assert!(
        matches!(retry, Err(ReviseError::Resume { .. })),
        "{retry:?}"
    );
    assert_eq!(models.requests().len(), paid, "fresh retry sends no call");
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("checks-change", model_reply(checks_change(&[1])));
    let resumed = committed(revise_with_checks(
        ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        Some(&run),
    ));
    assert_eq!(resumed.new_checks.as_ref().expect("the step").run, run);
    assert_eq!(
        ws.store.head(&resumed.revision).expect("head"),
        Some(resumed.network)
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_budget_stop_requires_explicit_resume() {
    let ws = Workspace::new();
    stopped_then_resumed(
        &ws,
        ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        },
        true,
    );
}

#[test]
fn a_failed_call_requires_explicit_resume() {
    let ws = Workspace::new();
    stopped_then_resumed(
        &ws,
        ModelCallError::Failed {
            call: RecordId::new("call-failed").expect("call"),
            charged: Cost::from_micro_dollars(0),
            reason: "the connection was refused",
        },
        true,
    );
}

#[test]
fn a_failed_call_preserves_completed_groups_on_resume() {
    let ws = Workspace::new();
    stopped_then_resumed(
        &ws,
        ModelCallError::Failed {
            call: RecordId::new("call-failed").expect("call"),
            charged: Cost::from_micro_dollars(0),
            reason: "the connection was refused",
        },
        false,
    );
}

/// The step on the regression change, with one check that the model writes and the reviewer approves.
fn regression_with_one_check(ws: &Workspace, runner: &Stepping) -> ReviseReport {
    let (base_revision, base) = bootstrap(ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    committed(revise_with_checks(
        ws,
        &base_revision,
        &base,
        &change,
        runner,
        &models,
        None,
    ))
}

#[test]
fn a_check_that_does_not_pass_the_base_again_is_dropped_as_unstable() {
    let ws = Workspace::new();
    // The first base run passes, the change fails, and the base fails again: the check is not kept, whatever the change does
    // the second time.
    let runner = Stepping::new(&[PASS, FAIL], &[FAIL, FAIL]);
    let report = regression_with_one_check(&ws, &runner);
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "unstable", "{new_checks:?}");
    assert_eq!(
        new_checks.dropped[0].reason, "the base does not pass again",
        "{new_checks:?}"
    );
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn a_change_with_no_result_the_second_time_does_not_fail_again() {
    let ws = Workspace::new();
    // The change fails once, then gives no result: that is not a second failure, so the check is dropped as unstable.
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, NO_RESULT]);
    let report = regression_with_one_check(&ws, &runner);
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(new_checks.checks.is_empty(), "{new_checks:?}");
    assert_eq!(new_checks.dropped.len(), 1, "{new_checks:?}");
    assert_eq!(new_checks.dropped[0].why, "unstable", "{new_checks:?}");
    assert_eq!(
        new_checks.dropped[0].reason, "the change does not fail again",
        "{new_checks:?}"
    );
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn a_stop_at_the_review_leaves_the_revision_unpublished() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script(
        "check-review",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        }),
    );
    let runner = Stepping::new(&[PASS, PASS], &[]);
    let result = revise_with_checks(&ws, &base_revision, &base, &change, &runner, &models, None);
    assert!(
        matches!(&result, Err(ReviseError::Stopped { stage, .. }) if stage.starts_with("check-review")),
        "{result:?}"
    );
    let changed = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(
        ws.store.head(&changed).expect("head"),
        None,
        "a stopped step never publishes a partial network"
    );
    assert!(runner.total() > 0, "the runner reached the review stage");
    assert!(ws.store.verify().ok());
}

/// The inferred claim of `__init__` as one item of a reply.
fn init_claim_item(line: u64, quote: &str) -> Value {
    json!({
        "subject": "waiting_queue.queue.WaitingQueue.__init__",
        "condition": "a queue is built",
        "guarantee": "the capacity is stored",
        "citations": [{"path": "waiting_queue/queue.py", "start": line, "end": line, "quote": quote}],
        "assumptions": [],
    })
}

/// The inferred claim of `size` as one item of a reply: a claim about another symbol of the same file.
fn size_claim_item() -> Value {
    json!({
        "subject": "waiting_queue.queue.WaitingQueue.size",
        "condition": "the queue holds items",
        "guarantee": "size reports the number of items held",
        "citations": [{"path": "waiting_queue/queue.py", "start": 18, "end": 18, "quote": "def size(self):"}],
        "assumptions": [],
    })
}

/// The answer of `claims-inferred` that is cut off at the output limit.
fn truncated_reply() -> Result<ModelReply, ModelCallError> {
    Err(ModelCallError::Truncated {
        call: RecordId::new("call-echo").expect("a call"),
        charged: Cost::from_micro_dollars(1_000),
    })
}

/// A change that rewrites the queue file as `queue`, and nothing else of the base.
fn change_queue(root: &Path, queue: &str) -> PathBuf {
    copy_tree(&fixture("base"), root);
    fs::write(root.join("waiting_queue/queue.py"), queue).expect("write the queue");
    root.to_path_buf()
}

/// A queue file that has four lines: `__init__` changed, and no line that a claim of the base cites after its fourth.
const SHORT_QUEUE: &str = "class WaitingQueue:\n    def __init__(self, capacity):\n        self.capacity = int(capacity)\n        self.items = []\n";

/// The one line of the base spec that the tests of Sources Disagree change.
const ORIGINAL_SPEC_LINE: &str =
    "- Enqueueing into a full queue is rejected and leaves the size unchanged.";
const CHANGED_SPEC_LINE: &str = "- Enqueueing into a full queue is accepted and grows the queue.";
const QUEUE_TEST: &str = "tests/test_queue.py";
const SIZE_TEST: &str = "tests/test_size.py";

/// The base tree with the two test files, and the spec with `spec_line` in place of the original line. `queue_test` keeps
/// `tests/test_queue.py`, which a test may remove.
fn pair_tree(root: &Path, spec_line: &str, queue_test: bool) -> PathBuf {
    copy_tree(&fixture("base"), root);
    let spec = fs::read_to_string(root.join("docs/spec.md")).expect("the spec");
    fs::write(
        root.join("docs/spec.md"),
        spec.replace(ORIGINAL_SPEC_LINE, spec_line),
    )
    .expect("write the spec");
    fs::create_dir_all(root.join("tests")).expect("the tests directory");
    if queue_test {
        fs::write(
            root.join(QUEUE_TEST),
            "def test_enqueue_rejects_when_full():\n    assert True\n",
        )
        .expect("write the queue test");
    }
    fs::write(
        root.join(SIZE_TEST),
        "def test_size_counts_items():\n    assert True\n",
    )
    .expect("write the size test");
    root.to_path_buf()
}

/// The records a pair test adds to the base: two stated claims on `enqueue`, one citing the spec and one the queue test, and
/// two stated claims on `size`, one citing each test file. So the `enqueue` pair cites the spec and the `size` pair cites no
/// document that changes in the tests.
fn pair_records(revision: &Revision, base: &Snapshot) -> Vec<Record> {
    let digest = |path: &str| {
        base.file(&RelPath::new(path).expect("path"))
            .expect("file")
            .digest()
    };
    let source = |id: &str, path: &str| {
        Record::Source(Source {
            common: engine(id, revision),
            path: RelPath::new(path).expect("path"),
            lines: LineRange::new(1, 1).expect("lines"),
            role: SourceRole::Test,
            content_digest: digest(path),
        })
    };
    let claim = |id: &str, subject: &str, guarantee: &str| {
        Record::Claim(
            Claim::new(
                model(id, revision),
                Symbol::new(subject).expect("symbol"),
                Basis::Stated,
                ClaimStatus::Observed,
                statement(subject, "the queue is in use", guarantee),
            )
            .expect("claim"),
        )
    };
    let cites = |id: &str, from: &str, to: &str| {
        Record::Cites(Cites {
            common: engine(id, revision),
            from: ClaimRef::new(id_of(from)),
            to: SourceRef::new(id_of(to)),
        })
    };
    vec![
        source("src-test-queue", QUEUE_TEST),
        source("src-test-size", SIZE_TEST),
        claim(
            "clm-queue-test",
            ENQUEUE,
            "enqueue rejects the new item when the queue is full",
        ),
        claim("clm-size-queue", SIZE, "size counts the items it holds"),
        claim("clm-size-size", SIZE, "size counts the items it holds"),
        cites("cites-queue-test", "clm-queue-test", "src-test-queue"),
        cites("cites-size-queue", "clm-size-queue", "src-test-queue"),
        cites("cites-size-size", "clm-size-size", "src-test-size"),
    ]
}

fn id_of(value: &str) -> RecordId {
    RecordId::new(value).expect("an id")
}

/// The base of the pair tests: the fixture with the pair records, checked as the bootstrap checks it.
fn pair_bootstrap(ws: &Workspace) -> (Revision, Snapshot) {
    let root = pair_tree(&ws.scratch("pair-tree"), ORIGINAL_SPEC_LINE, true);
    let base = Snapshot::copy_directory(&root, &ws.scratch("pair-base")).expect("the pair base");
    let revision = directory_revision(&base);
    let mut records = base_records(&revision, &base);
    records.extend(pair_records(&revision, &base));
    commit(&ws.store, &revision, &base, &records);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &revision, &base, &ports).expect("the pair check");
    (revision, base)
}

/// The text of each request of one stage: its instructions, the included file text and the records, in order.
fn requests_of(models: &FakeModel, stage: &str) -> Vec<String> {
    models
        .requests()
        .iter()
        .filter(|request| request.stage.as_str() == stage)
        .map(|request| {
            request
                .parts
                .iter()
                .map(|part| match part {
                    Part::Instruction(text) => text.clone(),
                    Part::Included(included) => {
                        String::from_utf8_lossy(included.bytes()).into_owned()
                    }
                    Part::Record { json, .. } => json.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

#[test]
fn the_fill_reads_the_base_so_its_claims_are_about_the_base_code() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    script_init_fill(&models, 9, "def __init__(self, capacity):");
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let asked = requests_of(&models, "claims-inferred");
    assert_eq!(asked.len(), 1, "one request for the one file");
    assert!(
        asked[0].contains("self.capacity = capacity"),
        "{}",
        asked[0]
    );
    assert!(!asked[0].contains("int(capacity)"), "{}", asked[0]);
}

#[test]
fn a_claim_about_another_symbol_is_dropped_from_the_fill() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    models.script(
        "claims-inferred",
        model_reply(json!({"claims": [init_claim_item(9, "def __init__(self, capacity):"), size_claim_item()]})),
    );
    models.script("obligations", model_reply(init_obligations()));
    models.script("fidelity", model_reply(init_fidelity()));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    // The size claim names another symbol, so it is left out without a refusal, and only the `__init__` claim is added.
    assert_eq!(new_checks.added_claims.len(), 1, "{new_checks:?}");
    assert!(new_checks.dropped.is_empty(), "{new_checks:?}");
}

#[test]
fn fill_is_skipped_when_tier_1_reaches_the_cap() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    // `enqueue` changed and has its stored claim, whose one obligation is the cap: the fill of `__init__` is skipped.
    let change = change_tree(&ws.scratch("change"), "init_enqueue");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    assert!(
        requests_of(&models, "claims-inferred").is_empty(),
        "the fill makes no request"
    );
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.not_filled, 1, "{new_checks:?}");
    assert!(new_checks.added_claims.is_empty(), "{new_checks:?}");
}

#[test]
fn a_missing_source_of_an_added_claim_is_listed() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    // The claim cites line 9 of the base, and the change rewrites the file in four lines, so the citation is past its end.
    let change = change_queue(&ws.scratch("change"), SHORT_QUEUE);
    let models = FakeModel::new();
    script_init_fill(&models, 9, "def __init__(self, capacity):");
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let added = report
        .new_checks
        .as_ref()
        .expect("the new checks")
        .added_claims
        .first()
        .expect("the added claim")
        .clone();
    assert!(
        report
            .missing_sources
            .iter()
            .any(|entry| entry.path == "waiting_queue/queue.py" && entry.claims.contains(&added)),
        "{:?}",
        report.missing_sources
    );
    // Its lines are not in the changed file, so its source keeps the digest of the base file it was read from.
    let base_digest = base
        .file(&RelPath::new("waiting_queue/queue.py").expect("path"))
        .expect("the base file")
        .digest();
    let network = load(&ws, &report.revision);
    let sources: Vec<&Source> = network
        .records()
        .filter_map(|record| match record {
            Record::Source(source) if source.path.as_str() == "waiting_queue/queue.py" => {
                Some(source)
            }
            _ => None,
        })
        .collect();
    assert!(!sources.is_empty(), "the queue file is cited");
    for source in sources {
        assert_eq!(source.content_digest, base_digest, "{source:?}");
    }
    assert!(ws.store.verify().ok());
}
#[test]
fn a_cut_off_claims_answer_in_the_step_is_asked_again_over_its_file() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    models.script("claims-inferred", truncated_reply());
    models.script(
        "claims-inferred",
        model_reply(json!({"claims": [init_claim_item(9, "def __init__(self, capacity):")]})),
    );
    models.script("obligations", model_reply(init_obligations()));
    models.script("fidelity", model_reply(init_fidelity()));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    assert_eq!(
        requests_of(&models, "claims-inferred").len(),
        2,
        "cut off, then once more"
    );
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.added_claims.len(), 1, "{new_checks:?}");
}

#[test]
fn a_malformed_claims_answer_ends_the_fill_and_counts_its_symbol() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    // The reply and its repair are both malformed, so the fill ends with no claim and its symbol is not filled.
    models.script("claims-inferred", model_reply(json!({"bad": true})));
    models.script("claims-inferred", model_reply(json!({"bad": true})));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.not_filled, 1, "{new_checks:?}");
    assert!(new_checks.added_claims.is_empty(), "{new_checks:?}");
    assert_eq!(
        new_checks.malformed,
        ["claims-inferred".to_owned()],
        "{new_checks:?}"
    );
    assert!(requests_of(&models, "obligations").is_empty());
}

#[test]
fn a_malformed_fidelity_reply_drops_its_claim_and_its_edges() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    models.script(
        "claims-inferred",
        model_reply(json!({"claims": [init_claim_item(9, "def __init__(self, capacity):")]})),
    );
    models.script("obligations", model_reply(init_obligations()));
    models.script("fidelity", model_reply(json!({"bad": true})));
    models.script("fidelity", model_reply(json!({"bad": true})));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let runner = Stepping::new(&[PASS, PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    // The claim has no obligation kept, so it is not added, and no edge of it is kept: the network verifies.
    assert!(new_checks.added_claims.is_empty(), "{new_checks:?}");
    assert!(ws.store.verify().ok());
}

#[test]
fn an_added_claim_has_a_succeeds_edge_to_its_base_copy_and_is_not_in_identity() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    script_init_fill(&models, 9, "def __init__(self, capacity):");
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        1,
    ));
    let added = report
        .new_checks
        .as_ref()
        .expect("the new checks")
        .added_claims
        .first()
        .expect("the added claim")
        .clone();
    let network = load(&ws, &report.revision);
    let edges: Vec<&Record> = network
        .records()
        .filter(|record| match record {
            Record::Succeeds(edge) => edge.from.id() == &added,
            _ => false,
        })
        .collect();
    let [Record::Succeeds(edge)] = edges.as_slice() else {
        panic!("one succeeds edge from the added claim: {edges:?}");
    };
    assert_eq!(edge.to.id(), &added);
    assert_eq!(edge.to_revision, base_revision);
    assert!(
        !report.identity.previous.contains(&added),
        "{:?}",
        report.identity
    );
    assert!(
        !report.identity.carried.contains(&added),
        "{:?}",
        report.identity
    );
}

#[test]
fn a_changed_document_rejudges_only_the_pairs_that_cite_it() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("change"), CHANGED_SPEC_LINE, true);
    let models = FakeModel::new();
    models.script(
        "sources-disagree",
        model_reply(agreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    let runner = Stepping::new(&[], &[]);
    committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    // Three pairs of stated claims exist, but only the one that cites the changed spec is judged again.
    assert_eq!(requests_of(&models, "sources-disagree").len(), 1);
}

#[test]
fn an_unchanged_document_makes_no_call() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    // Only the queue changes, so no document or test does.
    let root = pair_tree(&ws.scratch("change"), ORIGINAL_SPEC_LINE, true);
    fs::write(
        root.join("waiting_queue/queue.py"),
        fs::read_to_string(fixture("changes/init.py")).expect("the variant"),
    )
    .expect("write the queue");
    let models = FakeModel::new();
    script_init_fill(&models, 9, "def __init__(self, capacity):");
    let runner = Stepping::new(&[PASS], &[FAIL, FAIL]);
    let report = committed(revise_capped(
        &ws,
        &base_revision,
        &base,
        &root,
        &runner,
        &models,
        None,
        1,
    ));
    // The step reaches Sources Disagree only when it is not stopped, so the empty count below means it made no call.
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert!(requests_of(&models, "sources-disagree").is_empty());
}

#[test]
fn a_pair_whose_cited_file_is_gone_is_skipped() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    // The queue test is removed: the document changed, but the pairs that cite that file have no source to judge.
    let change = pair_tree(&ws.scratch("change"), ORIGINAL_SPEC_LINE, false);
    let models = FakeModel::new();
    let runner = Stepping::new(&[], &[]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    assert!(requests_of(&models, "sources-disagree").is_empty());
    assert!(report.suspected.is_empty(), "{:?}", report.suspected);
    assert!(
        report
            .missing_sources
            .iter()
            .any(|entry| entry.path == QUEUE_TEST),
        "{:?}",
        report.missing_sources
    );
}

#[test]
fn a_disagreeing_pair_is_suspected_and_not_a_finding() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("change"), CHANGED_SPEC_LINE, true);
    let models = FakeModel::new();
    models.script(
        "sources-disagree",
        model_reply(disagreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    let runner = Stepping::new(&[], &[]);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
    ));
    assert_eq!(report.suspected.len(), 1, "{:?}", report.suspected);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(
        report
            .new_checks
            .as_ref()
            .expect("the new checks")
            .checks
            .is_empty()
    );
    // The question is in the engine report the revise returns, in the one the store keeps, and in the one a repeat returns (O107).
    let engine = EngineReport::from_revise(&report).expect("the engine report");
    assert_eq!(engine.suspected, report.suspected);
    let stored: Value =
        serde_json::from_slice(&stored_report(&ws.store, &report.revision).expect("stored"))
            .expect("json");
    assert_eq!(stored["suspected"].as_array().map(Vec::len), Some(1));
    let runner = Stepping::new(&[], &[]);
    let Revised::Stored(repeat) =
        revise_with_checks(&ws, &base_revision, &base, &change, &runner, &models, None)
            .expect("the repeat")
    else {
        panic!("a repeat of a head made with the step is stored");
    };
    let repeated: Value = serde_json::from_slice(&repeat.report).expect("json");
    assert_eq!(repeated["suspected"].as_array().map(Vec::len), Some(1));
}

/// A reply of `sources-disagree` that finds the pair in agreement, with a passage in each file.
fn agreement(spec: &str, test: &str) -> Value {
    json!({
        "disagree": false,
        "statement": "",
        "first": {"path": "docs/spec.md", "start": 4, "end": 4, "quote": spec},
        "second": {"path": QUEUE_TEST, "start": 1, "end": 1, "quote": test},
    })
}

/// A reply of `sources-disagree` that finds the pair in disagreement, with a passage in each file.
fn disagreement(spec: &str, test: &str) -> Value {
    json!({
        "disagree": true,
        "statement": "the spec says the enqueue is accepted, and the test says it is rejected",
        "first": {"path": "docs/spec.md", "start": 4, "end": 4, "quote": spec},
        "second": {"path": QUEUE_TEST, "start": 1, "end": 1, "quote": test},
    })
}

/// The model replies of a step that stops at `place`: 0 is the first request of the first group, 1 its review, 2 the
/// request of the second group, 3 its review. Each earlier request and review is answered.
fn script_stop(models: &FakeModel, place: usize) {
    let stop = || -> Result<ModelReply, ModelCallError> {
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        })
    };
    if place == 0 {
        models.script("checks-change", stop());
        return;
    }
    models.script("checks-change", model_reply(checks_change(&[1])));
    if place == 1 {
        models.script("check-review", stop());
        return;
    }
    models.script("check-review", model_reply(approve_all(&[1])));
    if place == 2 {
        models.script("checks-change", stop());
        return;
    }
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", stop());
}

/// The model replies of a step that finishes both of its groups.
fn script_complete(models: &FakeModel) {
    // The first group is one request and its review. The second group asks once more, when its first request gives a check
    // that does not pass on the base (a second request), and is then reviewed.
    for _ in 0..3 {
        models.script("checks-change", model_reply(checks_change(&[1])));
    }
    for _ in 0..2 {
        models.script("check-review", model_reply(approve_all(&[1])));
    }
}

#[test]
fn every_group_stop_requires_explicit_resume() {
    for place in 0..4 {
        let ws = Workspace::new();
        let (base_revision, base) = bootstrap(&ws);
        let change = healthy_tree(&ws.scratch("change"));
        let models = FakeModel::new();
        script_stop(&models, place);
        let first = revise_with_checks(
            &ws,
            &base_revision,
            &base,
            &change,
            &Stepping::new(&[PASS, PASS], &[]),
            &models,
            None,
        );
        let Err(ReviseError::Stopped { run, .. }) = first else {
            panic!("place {place}: {first:?}")
        };
        let changed_revision = revision_of_snapshot(&changed_snapshot(&ws, &change));
        assert_eq!(
            ws.store.head(&changed_revision).unwrap(),
            None,
            "place {place}"
        );
        let count = models.requests().len();
        let retry = revise_with_checks(
            &ws,
            &base_revision,
            &base,
            &change,
            &Stepping::new(&[], &[]),
            &models,
            None,
        );
        assert!(
            matches!(retry, Err(ReviseError::Resume { .. })),
            "place {place}: {retry:?}"
        );
        assert_eq!(models.requests().len(), count, "place {place}");
        script_complete(&models);
        let report = committed(revise_with_checks(
            &ws,
            &base_revision,
            &base,
            &change,
            &Stepping::new(&[PASS, PASS], &[]),
            &models,
            Some(&run),
        ));
        assert_eq!(report.new_checks.unwrap().run, run, "place {place}");
    }
}

/// The run's `step` line, rewritten by `forge` as another build would have written it: the log is put back under its new
/// digest, and the index names it.
fn forge_step_line(ws: &Workspace, run: &RecordId, forge: impl FnOnce(&mut Value)) {
    let path = ws
        .target_dir()
        .join("runs")
        .join(run.as_str())
        .join("index.jsonl");
    let text = fs::read_to_string(&path).expect("the index");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let at = lines
        .iter()
        .position(|line| line.contains("\"stage\":\"step\""))
        .expect("the step line");
    let mut entry: Value = serde_json::from_str(&lines[at]).expect("an index line");
    let digest = Digest::from_hex(entry["log"].as_str().expect("the log")).expect("a digest");
    let mut payload: Value =
        serde_json::from_slice(&ws.store.get_log(&digest).expect("the step log"))
            .expect("a step payload");
    forge(&mut payload);
    let log = ws
        .store
        .put_log(&serde_json::to_vec(&payload).expect("the payload"))
        .expect("the forged log");
    entry["log"] = json!(log.to_string());
    lines[at] = entry.to_string();
    fs::write(&path, lines.join("\n") + "\n").expect("the index is written");
}

/// A step that made its calls and whose head never moved, with its step line forged by `forge`, then resumed with no runner
/// and no reply. Returns the error of the resume, which must not ask for anything.
fn forged_resume(script: impl FnOnce(&FakeModel), forge: impl FnOnce(&mut Value)) -> ReviseError {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = healthy_tree(&ws.scratch("change"));
    let models = FakeModel::new();
    script(&models);
    let error = revise_unheaded(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    )
    .expect_err("the head write fails");
    assert!(matches!(error, ReviseError::Store(_)), "got {error}");
    let run = RecordId::new("run-0001").expect("run");
    forge_step_line(&ws, &run, forge);
    let paid = models.requests().len();
    let runner = Stepping::new(&[], &[]);
    let resumed = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        Some(&run),
    );
    assert_eq!(
        models.requests().len(),
        paid,
        "a refused resume asks nothing"
    );
    resumed.expect_err("the resume is refused")
}

#[test]
fn a_step_line_counting_fewer_groups_than_a_complete_step_is_refused() {
    let error = forged_resume(script_complete, |payload| payload["groups"] = json!(1));
    assert!(
        matches!(&error, ReviseError::Resume { reason } if reason.contains("does not fit")),
        "{error}"
    );
}

#[test]
fn a_step_line_stopped_with_every_group_finished_is_refused() {
    let error = forged_resume(script_complete, |payload| {
        payload["groups"] = json!(2);
        payload["stopped"] = json!({"stage":"checks-change","reason":"legacy stop","unfinished":1});
    });
    assert!(
        matches!(&error, ReviseError::Resume { reason } if reason.contains("does not fit")),
        "{error}"
    );
}

#[test]
fn a_step_line_without_check_runs_is_refused_with_its_reason() {
    let error = forged_resume(script_complete, |payload| {
        payload
            .as_object_mut()
            .expect("an object")
            .remove("check_runs");
    });
    assert!(
        matches!(&error, ReviseError::Resume { reason } if reason.contains("check_runs")),
        "{error}"
    );
}

#[test]
fn a_step_line_saying_sources_disagree_ran_for_a_change_that_asks_for_no_document_check_is_refused()
{
    let error = forged_resume(script_complete, |payload| payload["sources"] = json!(true));
    assert!(
        matches!(&error, ReviseError::Resume { reason } if reason.contains("Sources Disagree")),
        "{error}"
    );
}

#[test]
fn a_step_line_whose_records_are_changed_is_refused_as_not_the_log_of_its_run() {
    let error = forged_resume(script_complete, |payload| payload["records"] = json!([]));
    assert!(
        matches!(&error, ReviseError::Internal(reason) if reason.contains("does not give the step line")),
        "{error}"
    );
}

#[test]
fn a_deleted_document_cited_by_a_kept_check_is_listed_as_missing() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = healthy_tree(&ws.scratch("change"));
    fs::remove_file(change.join("docs/spec.md")).expect("delete the spec");
    let models = FakeModel::new();
    script_complete(&models);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.checks.len(), 1, "{new_checks:?}");
    assert!(
        report
            .missing_sources
            .iter()
            .any(|entry| entry.path == "docs/spec.md"),
        "{:?}",
        report.missing_sources
    );
    assert!(ws.store.verify().ok());
}

#[test]
fn a_stop_in_the_fill_leaves_the_revision_unpublished() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    models.script(
        "claims-inferred",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        }),
    );
    let result = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL, FAIL]),
        &models,
        None,
    );
    assert!(
        matches!(&result, Err(ReviseError::Stopped { stage, .. }) if stage == "claims-inferred"),
        "{result:?}"
    );
    let changed = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(ws.store.head(&changed).unwrap(), None);
    assert!(ws.store.verify().ok());
}

#[test]
fn a_resume_that_only_restores_the_complete_entry_records_sources_disagree_as_it_ran() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    // Only the spec changes, so Sources Disagree runs (it finds no pair of claims to judge) and no check does.
    let change = change_tree(&ws.scratch("change"), "base");
    let spec = change.join("docs/spec.md");
    let text = fs::read_to_string(&spec).expect("the spec");
    fs::write(&spec, text.replace(ORIGINAL_SPEC_LINE, CHANGED_SPEC_LINE)).expect("write the spec");
    let models = FakeModel::new();
    let first = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    ));
    let new_checks = first.new_checks.as_ref().expect("the new checks");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    drop_last_index_line(&ws, &new_checks.run);
    let run = new_checks.run.clone();
    let resumed = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
    )
    .expect("the resume");
    // The head moved, so the resume returns it as stored and only restores the complete entry.
    assert!(matches!(resumed, Revised::Stored(_)), "{resumed:?}");
    let manifest = ws
        .store
        .run_manifest_of(&first.network)
        .expect("the manifest")
        .expect("a manifest for the network");
    assert_eq!(
        manifest.status["sources_disagree"],
        json!("ran"),
        "{:?}",
        manifest.status
    );
    assert!(ws.store.verify().ok());
}

/// The pair tree with the spec line changed, and `enqueue` and `size` changed as well, so the step has groups before Sources
/// Disagree runs.
fn pair_and_code_change(root: &Path) -> PathBuf {
    let root = pair_tree(root, CHANGED_SPEC_LINE, true);
    let file = root.join("waiting_queue/queue.py");
    let text = fs::read_to_string(&file).expect("queue.py");
    let rewritten = text
        .replace(
            "if len(self.items) >= self.capacity:",
            "if len(self.items) == self.capacity:",
        )
        .replace(
            "        return len(self.items)",
            "        return int(len(self.items))",
        );
    assert_ne!(rewritten, text, "the queue changed");
    fs::write(&file, rewritten).expect("write the queue");
    root
}

/// The replies of a step whose two groups finish, and whose Sources Disagree call stops on the budget.
fn sources_stop_script(models: &FakeModel) {
    for _ in 0..4 {
        models.script("checks-change", model_reply(checks_change(&[1])));
        models.script("check-review", model_reply(approve_all(&[1])));
    }
    models.script(
        "sources-disagree",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        }),
    );
}

/// A stop in Sources Disagree preserves the work already completed by check generation.
#[test]
fn a_stop_in_sources_disagree_preserves_finished_groups() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    let change = pair_and_code_change(&ws.scratch("change"));
    let models = FakeModel::new();
    sources_stop_script(&models);
    let first = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    );
    let Err(ReviseError::Stopped { run, stage, .. }) = first else {
        panic!("{first:?}")
    };
    assert_eq!(stage, "sources-disagree");
    let paid_group_calls = requests_of(&models, "checks-change").len();
    for _ in 0..3 {
        models.script(
            "sources-disagree",
            model_reply(agreement(
                CHANGED_SPEC_LINE,
                "def test_enqueue_rejects_when_full():",
            )),
        );
    }
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        Some(&run),
    ));
    assert_eq!(
        requests_of(&models, "checks-change").len(),
        paid_group_calls
    );
    assert_eq!(report.new_checks.unwrap().run, run);
    assert!(ws.store.verify().ok());
}

/// M2: the records a step writes are named by its index, so `verify` sees them referenced, and deleting any one of them is a
/// fault.
#[test]
fn a_step_records_are_named_by_its_index_and_each_one_is_a_fault_when_deleted() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[FAIL, FAIL]),
        &models,
        None,
    ));
    let verified = ws.store.verify();
    assert!(verified.ok(), "{verified:?}");
    assert!(verified.notices.is_empty(), "{:?}", verified.notices);

    let index =
        fs::read_to_string(ws.target_dir().join("runs/run-0001/index.jsonl")).expect("the index");
    let records: Vec<String> = index
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["kind"] == "stage" && entry["stage"] == "step")
        .flat_map(|entry| {
            entry["records"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|digest| digest.as_str().expect("a digest").to_owned())
        })
        .collect();
    assert!(!records.is_empty(), "the step wrote records: {index}");
    for digest in &records {
        let object = ws
            .target_dir()
            .join("objects")
            .join(&digest[..2])
            .join(format!("{digest}.json"));
        let kept = object.with_extension("json.kept");
        fs::rename(&object, &kept).expect("move the object aside");
        let faulted = ws.store.verify();
        assert!(!faulted.ok(), "deleting {digest} is a fault");
        fs::rename(&kept, &object).expect("move the object back");
    }
    assert!(ws.store.verify().ok());
}

/// The pair base with a second stated claim on the queue, which cites the test file: two pairs for Sources Disagree.
fn two_pairs_bootstrap(ws: &Workspace) -> (Revision, Snapshot) {
    let root = pair_tree(&ws.scratch("pair-tree"), ORIGINAL_SPEC_LINE, true);
    let base = Snapshot::copy_directory(&root, &ws.scratch("pair-base")).expect("the pair base");
    let revision = directory_revision(&base);
    let mut records = base_records(&revision, &base);
    records.extend(pair_records(&revision, &base));
    records.push(Record::Claim(
        Claim::new(
            model("clm-queue-test-two", &revision),
            Symbol::new(ENQUEUE).unwrap(),
            Basis::Stated,
            ClaimStatus::Observed,
            statement(ENQUEUE, "the queue is in use", "another reading"),
        )
        .unwrap(),
    ));
    records.push(Record::Cites(Cites {
        common: engine("cites-queue-test-two", &revision),
        from: ClaimRef::new(id_of("clm-queue-test-two")),
        to: SourceRef::new(id_of("src-test-queue")),
    }));
    commit(&ws.store, &revision, &base, &records);
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = all_pass();
    let ports = Ports {
        runner: &runner,
        nonces: &nonces,
        languages: &languages,
    };
    check(&ws.store, &revision, &base, &ports).expect("the two-pair check");
    (revision, base)
}

/// A pair whose answer is cut off twice is lost, is listed, and is not a malformed stage; the next pair is judged (O106).
#[test]
fn a_pair_lost_to_cut_off_answers_is_listed_and_names_no_malformed_stage() {
    let ws = Workspace::new();
    let (base_revision, base) = two_pairs_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("change"), CHANGED_SPEC_LINE, true);
    let models = FakeModel::new();
    for _ in 0..2 {
        models.script("sources-disagree", cut());
    }
    models.script(
        "sources-disagree",
        model_reply(disagreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the step ran");
    assert_eq!(
        new_checks.sources_cut_off.len(),
        1,
        "{:?}",
        new_checks.sources_cut_off
    );
    assert_eq!(new_checks.sources_judged, 1);
    assert_eq!(
        new_checks.sources_not_judged, 1,
        "a lost pair is not judged"
    );
    assert!(
        new_checks.stopped.is_none(),
        "one lost pair of two does not stop the step"
    );
    assert!(
        !new_checks
            .malformed
            .iter()
            .any(|stage| stage == "sources-disagree"),
        "{:?}",
        new_checks.malformed
    );
    assert_eq!(report.suspected.len(), 1);
    assert_eq!(
        requests_of(&models, "sources-disagree").len(),
        3,
        "the lost pair asked twice, the other once"
    );
}

/// Two pairs cut off at the output limit leave no published revision.
#[test]
fn two_cut_off_pairs_stop_without_publishing_a_network() {
    let ws = Workspace::new();
    let (base_revision, base) = two_pairs_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("change"), CHANGED_SPEC_LINE, true);
    let models = FakeModel::new();
    for _ in 0..4 {
        models.script("sources-disagree", cut());
    }
    let result = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    );
    assert!(
        matches!(&result, Err(ReviseError::Stopped { stage, .. }) if stage.starts_with("sources-disagree")),
        "{result:?}"
    );
    let changed = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(
        ws.store.head(&changed).expect("head"),
        None,
        "a stopped step never publishes a partial network"
    );
    assert_eq!(requests_of(&models, "sources-disagree").len(), 4);
    assert!(ws.store.verify().ok());
}

/// A step that lost a pair is resumed after a crash of the head write: the resume lists the pair again and asks nothing more
/// (O106).
#[test]
fn a_resume_of_a_step_that_lost_a_pair_lists_it_and_asks_nothing_more() {
    let ws = Workspace::new();
    let (base_revision, base) = two_pairs_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("change"), CHANGED_SPEC_LINE, true);
    let models = FakeModel::new();
    for _ in 0..2 {
        models.script("sources-disagree", cut());
    }
    models.script(
        "sources-disagree",
        model_reply(disagreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    let error = revise_unheaded(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    )
    .expect_err("the head write fails");
    assert!(matches!(error, ReviseError::Store(_)), "got {error}");
    let paid = models.requests().len();
    let run = RecordId::new("run-0001").expect("run");

    let resumed = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
    ));

    assert_eq!(
        models.requests().len(),
        paid,
        "the resume asks nothing more"
    );
    let new_checks = resumed.new_checks.as_ref().expect("the step ran");
    assert_eq!(
        new_checks.sources_cut_off.len(),
        1,
        "{:?}",
        new_checks.sources_cut_off
    );
    assert_eq!(new_checks.sources_judged, 1);
    assert_eq!(new_checks.sources_not_judged, 1);
    assert_eq!(resumed.suspected.len(), 1);
    assert!(ws.store.verify().ok(), "{:?}", ws.store.verify());
}

/// A refused pair is reported and a budget stop leaves the revision unpublished.
#[test]
fn a_step_judges_the_pairs_it_can_and_counts_what_a_stop_leaves() {
    type Reply = Result<ModelReply, ModelCallError>;
    // (case, replies, suspected, judged, not judged, left by a stop)
    type Row = (&'static str, Vec<Reply>, usize, usize, usize, Option<usize>);
    let yes = || {
        model_reply(disagreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        ))
    };
    let bad = || model_reply(json!({"bad": 1}));
    let budget = || -> Result<ModelReply, ModelCallError> {
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        })
    };
    // A pair whose quote is not in its file, refused as a whole reply does not lose its content.
    let wrong = || {
        let mut reply = disagreement(CHANGED_SPEC_LINE, "def test_enqueue_rejects_when_full():");
        reply["first"]["quote"] = json!("words that are not there at all");
        model_reply(reply)
    };
    let cases: [Row; 4] = [
        (
            "second refused in content",
            vec![yes(), wrong(), wrong()],
            1,
            1,
            1,
            None,
        ),
        ("second malformed", vec![yes(), bad(), bad()], 1, 1, 1, None),
        ("second stopped", vec![yes(), budget()], 1, 1, 0, Some(1)),
        ("first malformed", vec![bad(), bad(), yes()], 1, 1, 1, None),
    ];
    for (case, replies, suspected, judged, not_judged, left) in cases {
        let ws = Workspace::new();
        let (base_revision, base) = two_pairs_bootstrap(&ws);
        let change = pair_tree(&ws.scratch("change"), CHANGED_SPEC_LINE, true);
        let models = FakeModel::new();
        for reply in replies {
            models.script("sources-disagree", reply);
        }
        let attempt = revise_with_checks(
            &ws,
            &base_revision,
            &base,
            &change,
            &Stepping::new(&[], &[]),
            &models,
            None,
        );
        if left.is_some() {
            assert!(
                matches!(&attempt, Err(ReviseError::Stopped { stage, .. }) if stage == "sources-disagree"),
                "{case}: {attempt:?}"
            );
            assert_eq!(
                ws.store
                    .head(&revision_of_snapshot(&changed_snapshot(&ws, &change)))
                    .unwrap(),
                None
            );
            continue;
        }
        let report = committed(attempt);
        let new_checks = report.new_checks.as_ref().expect("the step ran");
        assert!(
            !requests_of(&models, "sources-disagree").is_empty(),
            "{case}: a doc change starts Sources Disagree"
        );
        assert_eq!(report.suspected.len(), suspected, "{case}");
        assert_eq!(new_checks.sources_judged, judged, "{case}");
        assert_eq!(new_checks.sources_not_judged, not_judged, "{case}");
        // Every pair ends in exactly one of judged, not judged, or left by the stop: the two pairs of the base.
        let unfinished = new_checks
            .stopped
            .as_ref()
            .map_or(0, |stopped| stopped.unfinished);
        assert_eq!(
            judged + not_judged + unfinished,
            2,
            "{case}: every pair ends in one state"
        );
        assert_eq!(
            new_checks
                .stopped
                .as_ref()
                .map(|stopped| stopped.unfinished),
            left,
            "{case}"
        );
        assert_eq!(
            new_checks
                .malformed
                .iter()
                .any(|stage| stage == "sources-disagree"),
            not_judged > 0,
            "{case}: a refused pair is named"
        );
        assert!(ws.store.verify().ok(), "{case}");
    }
}

/// The fill of `__init__` for three claims, one obligation each, with the first claim's fidelity reply refused twice.
fn three_claim_fill(models: &FakeModel, refused_obligations: bool) {
    let items: Vec<Value> = (0..3)
        .map(|index| {
            let mut item = init_claim_item(9, "def __init__(self, capacity):");
            item["guarantee"] = json!(format!("the capacity is stored, reading {index}"));
            item
        })
        .collect();
    models.script("claims-inferred", model_reply(json!({"claims": items})));
    let obligations: Vec<Value> = (1..=3)
        .map(|claim| {
            json!({"claim": claim, "subject": "waiting_queue.queue.WaitingQueue.__init__",
                   "condition": format!("the capacity is an int, {claim}"),
                   "guarantee": format!("the capacity is stored as given, {claim}")})
        })
        .collect();
    models.script(
        "obligations",
        model_reply(json!({"obligations": obligations})),
    );
    if refused_obligations {
        // The first claim is not covered, so it is derived again, and the re-derivation is refused twice.
        models.script("fidelity", model_reply(json!({"judgements": [{"obligation": 1, "verdict": "unrelated"}], "claim_covered": false, "missing": "the reason"})));
        models.script("obligations", model_reply(json!({"bad": 1})));
        models.script("obligations", model_reply(json!({"bad": 1})));
    } else {
        models.script("fidelity", model_reply(json!({"bad": 1})));
        models.script("fidelity", model_reply(json!({"bad": 1})));
    }
    for _ in 0..2 {
        models.script("fidelity", model_reply(init_fidelity()));
        models.script("fidelity", model_reply(init_fidelity()));
    }
    for _ in 0..8 {
        models.script("checks-change", model_reply(checks_change(&[1, 2])));
        models.script("check-review", model_reply(approve_all(&[1, 2])));
    }
}

/// A refused fidelity reply leaves only its claim uncovered, and the fill goes on with the others.
#[test]
fn a_refused_fidelity_reply_leaves_only_its_claim_uncovered() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    three_claim_fill(&models, false);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS, PASS, PASS], &[FAIL, FAIL, FAIL, FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the step ran");
    assert!(new_checks.stopped.is_none(), "{new_checks:?}");
    assert_eq!(new_checks.malformed, ["fidelity"], "{new_checks:?}");
    assert_eq!(new_checks.added_claims.len(), 2, "{report:?}");
    // A kept check is marked as added exactly when its claim is one the fill added.
    assert!(
        new_checks.checks.iter().any(|check| check.added_claim),
        "{new_checks:?}"
    );
    for check in &new_checks.checks {
        assert_eq!(
            check.added_claim,
            new_checks.added_claims.contains(&check.claim),
            "{check:?}"
        );
    }
    assert!(ws.store.verify().ok());
}

/// A re-derivation whose reply is refused as a whole is named by its own stage, `obligations`.
#[test]
fn a_refused_rederivation_is_named_by_its_own_stage() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    models.script(
        "claims-inferred",
        model_reply(json!({"claims": [init_claim_item(9, "def __init__(self, capacity):")]})),
    );
    models.script("obligations", model_reply(init_obligations()));
    models.script("fidelity", model_reply(json!({"judgements": [{"obligation": 1, "verdict": "unrelated"}], "claim_covered": false, "missing": "the reason"})));
    models.script("obligations", model_reply(json!({"bad": 1})));
    models.script("obligations", model_reply(json!({"bad": 1})));
    script_complete(&models);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the step ran");
    assert_eq!(new_checks.malformed, ["obligations"], "{new_checks:?}");
    assert!(new_checks.added_claims.is_empty(), "{report:?}");
    assert!(ws.store.verify().ok());
}

/// A step stopped in a group does not run Sources Disagree, even when a reply for it is scripted.
#[test]
fn sources_disagree_does_not_run_after_a_group_stops_the_step() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    models.script(
        "claims-inferred",
        model_reply(init_claim(9, "def __init__(self, capacity):")),
    );
    models.script("obligations", model_reply(init_obligations()));
    models.script("fidelity", model_reply(init_fidelity()));
    script_stop(&models, 0);
    models.script(
        "sources-disagree",
        model_reply(disagreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    let result = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL]),
        &models,
        None,
    );
    assert!(
        matches!(&result, Err(ReviseError::Stopped { stage, .. }) if stage.starts_with("checks-change")),
        "{result:?}"
    );
    let changed = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(
        ws.store.head(&changed).expect("head"),
        None,
        "a stopped step never publishes a partial network"
    );
    assert!(requests_of(&models, "sources-disagree").is_empty());
    assert!(ws.store.verify().ok());
}

/// A change to a test file alone starts Sources Disagree, so its pairs are judged again.
#[test]
fn a_test_file_change_alone_starts_sources_disagree() {
    let ws = Workspace::new();
    let (base_revision, base) = two_pairs_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("change"), ORIGINAL_SPEC_LINE, true);
    fs::write(
        change.join(QUEUE_TEST),
        "def test_enqueue_rejects_when_full():\n    assert 1 == 1\n",
    )
    .expect("write the changed queue test");
    let models = FakeModel::new();
    models.script(
        "sources-disagree",
        model_reply(agreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    models.script(
        "sources-disagree",
        model_reply(agreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        )),
    );
    for _ in 0..4 {
        models.script(
            "sources-disagree",
            model_reply(agreement(
                ORIGINAL_SPEC_LINE,
                "def test_enqueue_rejects_when_full():",
            )),
        );
    }
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    ));
    let new_checks = report.new_checks.as_ref().expect("the step ran");
    assert!(
        !requests_of(&models, "sources-disagree").is_empty(),
        "a test-file change alone starts Sources Disagree: {new_checks:?}"
    );
    assert!(ws.store.verify().ok());
}

/// The fit rule (O96, O97): a step line stopped in Sources Disagree fits only when every group finished, so a group count of
/// zero is refused, although the stop is later than the groups.
#[test]
fn a_step_line_stopped_in_sources_disagree_with_a_group_count_that_is_not_all_is_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    let change = pair_and_code_change(&ws.scratch("change"));
    let models = FakeModel::new();
    script_complete(&models);
    for _ in 0..4 {
        models.script(
            "sources-disagree",
            model_reply(agreement(
                CHANGED_SPEC_LINE,
                "def test_enqueue_rejects_when_full():",
            )),
        );
    }
    let error = revise_unheaded(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    )
    .expect_err("the head write fails");
    assert!(matches!(error, ReviseError::Store(_)), "got {error}");
    let run = RecordId::new("run-0001").expect("run");
    forge_step_line(&ws, &run, |payload| {
        payload["groups"] = json!(0);
        payload["stopped"] =
            json!({"stage":"sources-disagree","reason":"legacy stop","unfinished":1});
    });
    let error = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
    )
    .expect_err("the forged step line is refused");
    assert!(
        matches!(&error, ReviseError::Resume { reason } if reason.contains("does not fit")),
        "{error}"
    );
}

/// The fit rule: a step line stopped in the fill, which selected no group, fits only with no group finished.
#[test]
fn a_step_line_stopped_in_the_fill_with_a_finished_group_is_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("change"), "init");
    let models = FakeModel::new();
    script_init_fill(&models, 9, "def __init__(self, capacity):");
    script_complete(&models);
    let error = revise_unheaded(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL]),
        &models,
        None,
    )
    .expect_err("the head write fails");
    assert!(matches!(error, ReviseError::Store(_)), "got {error}");
    let run = RecordId::new("run-0001").expect("run");
    forge_step_line(&ws, &run, |payload| {
        payload["groups"] = json!(1);
        payload["stopped"] =
            json!({"stage":"claims-inferred","reason":"legacy stop","unfinished":1});
    });
    let error = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
    )
    .expect_err("the forged step line is refused");
    assert!(
        matches!(&error, ReviseError::Resume { reason } if reason.contains("does not fit")),
        "{error}"
    );
}

/// On a change that asks for Sources Disagree: a step stopped in its first group does not run it, although the change would
/// start it (its test file and its code changed).
#[test]
fn sources_disagree_does_not_run_after_a_group_stops_a_step_whose_change_asks_for_it() {
    let ws = Workspace::new();
    let (base_revision, base) = pair_bootstrap(&ws);
    let change = pair_and_code_change(&ws.scratch("change"));
    let models = FakeModel::new();
    script_stop(&models, 0);
    let result = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[FAIL]),
        &models,
        None,
    );
    assert!(
        matches!(&result, Err(ReviseError::Stopped { stage, .. }) if stage.starts_with("checks-change")),
        "{result:?}"
    );
    let changed = revision_of_snapshot(&changed_snapshot(&ws, &change));
    assert_eq!(
        ws.store.head(&changed).expect("head"),
        None,
        "a stopped step never publishes a partial network"
    );
    assert!(requests_of(&models, "sources-disagree").is_empty());
    assert!(ws.store.verify().ok());
}

/// The identity of a model port: its provider and its model, at the provider's default effort.
fn step_identity(provider: ModelProvider, model: &str) -> ModelIdentity {
    ModelIdentity::new(provider, Text::new(model).expect("a model name"))
}

/// A step that crashes after its first group's run line and calls, before its head moves, under `models`. Its run is
/// `run-0001`, and a resume of it names that run.
fn crashed_step(ws: &Workspace, models: &FakeModel) -> (Revision, Snapshot, PathBuf, RecordId) {
    let (base_revision, base) = bootstrap(ws);
    let change = healthy_tree(&ws.scratch("change"));
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let crashed = revise_unheaded(
        ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        models,
        None,
    );
    assert!(crashed.is_err(), "the head write fails");
    (
        base_revision,
        base,
        change,
        RecordId::new("run-0001").expect("run"),
    )
}

#[test]
fn a_step_resumed_with_another_provider_or_model_than_its_run_began_with_is_refused_before_any_call()
 {
    let ws = Workspace::new();
    let models = FakeModel::new();
    models.set_identity(step_identity(ModelProvider::OpenAi, "gpt-6.1-terra"));
    let (base_revision, base, change, run) = crashed_step(&ws, &models);

    for other in [
        step_identity(ModelProvider::Anthropic, "claude-haiku-5-5"),
        step_identity(ModelProvider::Anthropic, "claude-sonnet-5-5"),
    ] {
        let resumer = FakeModel::new();
        resumer.set_identity(other.clone());
        let refused = revise_with_checks(
            &ws,
            &base_revision,
            &base,
            &change,
            &Stepping::new(&[], &[]),
            &resumer,
            Some(&run),
        );
        let message = refused.expect_err("the resume is refused").to_string();
        assert!(
            message.contains(
                "run run-0001 began with provider openai, model gpt-6.1-terra, effort xhigh; this resume names "
            ),
            "{other}: {message}"
        );
        assert!(resumer.requests().is_empty(), "{other}: no call was sent");
    }
}

#[test]
fn a_finished_step_is_returned_as_stored_whatever_identity_its_resume_names() {
    let ws = Workspace::new();
    let models = FakeModel::new();
    models.set_identity(step_identity(ModelProvider::OpenAi, "gpt-6.1-terra"));
    let (base_revision, base, change, run) = crashed_step(&ws, &models);
    script_complete(&models);
    let finished = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
    )
    .expect("the resume finishes the step");
    assert!(
        matches!(finished, Revised::Made(_)),
        "the first resume commits it"
    );
    let paid = models.requests().len();

    let other = FakeModel::new();
    other.set_identity(step_identity(ModelProvider::Anthropic, "claude-haiku-5-5"));
    let repeat = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &other,
        Some(&run),
    )
    .expect("a finished step is returned as stored (O96, O102)");
    assert!(matches!(repeat, Revised::Stored(_)), "{repeat:?}");
    assert!(other.requests().is_empty(), "no call was sent");
    assert_eq!(models.requests().len(), paid);
}

#[test]
fn interrupted_group_requires_resume_and_reuses_completed_model_calls() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = healthy_tree(&ws.scratch("resumable-budget"));
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    models.script(
        "checks-change",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(2_000),
        }),
    );
    let result = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        None,
    );
    let Err(ReviseError::Stopped { run, .. }) = result else {
        panic!("expected stopped run: {result:?}")
    };
    let count = models.requests().len();
    let retry = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    );
    assert!(
        matches!(retry, Err(ReviseError::Resume { .. })),
        "fresh retry must be refused: {retry:?}"
    );
    assert_eq!(models.requests().len(), count);
    let bypass = revise_without_step(&ws, &base_revision, &base, &change, &all_pass());
    assert!(
        matches!(bypass, Err(ReviseError::Resume { .. })),
        "cannot skip interrupted checks: {bypass:?}"
    );
    assert_eq!(models.requests().len(), count);
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("checks-change", model_reply(checks_change(&[1])));
    let result = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS, PASS], &[]),
        &models,
        Some(&run),
    );
    let report = committed(result);
    assert_eq!(report.new_checks.as_ref().expect("step").run, run);
    assert_eq!(report.model_cost.micro_dollars(), 4_000);
    assert!(ws.store.verify().ok());
}

#[test]
fn repeated_runner_outage_preserves_resume_identifier_and_fresh_retry_is_refused() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("resume-runner"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[]).down_from(4),
        &models,
        None,
    );
    let Err(ReviseError::Unavailable { run: Some(run), .. }) = first else {
        panic!("expected run: {first:?}")
    };
    let count = models.requests().len();
    let again = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]).down_from(1),
        &models,
        Some(&run),
    );
    assert!(
        matches!(again, Err(ReviseError::Unavailable { run: Some(ref same), .. }) if same == &run)
    );
    let fresh = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    );
    assert!(matches!(fresh, Err(ReviseError::Resume { .. })));
    assert_eq!(models.requests().len(), count);
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[FAIL, FAIL]),
        &models,
        Some(&run),
    ));
    assert_eq!(report.model_cost.micro_dollars(), 2_000);
    assert_eq!(models.requests().len(), count);
    assert!(ws.store.verify().ok());
}

#[test]
fn spending_cap_is_pinned_and_a_fresh_run_cannot_evade_an_unfinished_step() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let change = change_tree(&ws.scratch("pin-spend"), "regression");
    let models = FakeModel::new();
    models.script("checks-change", model_reply(checks_change(&[1])));
    models.script("check-review", model_reply(approve_all(&[1])));
    let first = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[PASS], &[]).down_from(4),
        &models,
        None,
    );
    let Err(ReviseError::Unavailable { run: Some(run), .. }) = first else {
        panic!("expected run: {first:?}")
    };
    let count = models.requests().len();
    let nonces = CounterNonce::default();
    let languages = languages();
    let runner = Stepping::new(&[], &[]);
    let ports = ports_for(&runner, &nonces, &languages);
    let step = Extend {
        store: &ws.store,
        models: &models,
        package: PACKAGE_NAME,
        max_cost: Cost::from_micro_dollars(5_000_001),
        max_new_obligations: 40,
        resume: Some(&run),
    };
    let result = revise(
        &ws.store,
        &base_revision,
        &base,
        ChangeSource::Directory(&change),
        &unique(&ws, "cap-out"),
        &ports,
        Some(&step),
    );
    assert!(
        matches!(result, Err(ReviseError::Resume { ref reason }) if reason.contains("spending cap"))
    );
    let fresh = revise_capped(
        &ws,
        &base_revision,
        &base,
        &change,
        &runner,
        &models,
        None,
        41,
    );
    assert!(matches!(fresh, Err(ReviseError::Resume { .. })));
    assert_eq!(models.requests().len(), count);
}

#[test]
fn stopped_source_comparison_resumes_without_repeating_the_first_reply() {
    let ws = Workspace::new();
    let (base_revision, base) = two_pairs_bootstrap(&ws);
    let change = pair_tree(&ws.scratch("source-budget"), CHANGED_SPEC_LINE, true);
    let models = FakeModel::new();
    let answer = || {
        model_reply(disagreement(
            CHANGED_SPEC_LINE,
            "def test_enqueue_rejects_when_full():",
        ))
    };
    models.script("sources-disagree", answer());
    models.script(
        "sources-disagree",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(1_000),
        }),
    );
    let first = revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        None,
    );
    let Err(ReviseError::Stopped { run, stage, .. }) = first else {
        panic!("expected stop: {first:?}")
    };
    assert_eq!(stage, "sources-disagree");
    let count = models.requests().len();
    models.script("sources-disagree", answer());
    let report = committed(revise_with_checks(
        &ws,
        &base_revision,
        &base,
        &change,
        &Stepping::new(&[], &[]),
        &models,
        Some(&run),
    ));
    assert_eq!(
        models.requests().len(),
        count + 1,
        "the first comparison was reused"
    );
    assert_eq!(report.new_checks.as_ref().expect("step").run, run);
    assert!(ws.store.verify().ok());
}

#[test]
fn an_unrelated_modern_build_does_not_block_a_revision_without_new_checks() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let run = ws.store.allocate_id(IdKind::Run).expect("run id");
    ws.store
        .run_dir(&run)
        .unwrap()
        .append_index(
            &json!({
                "kind":"run", "run":run.as_str(), "build":"unrelated-build", "operation":"build",
                "max_cost_microdollars":5_000_000u64, "search":"off"
            })
            .to_string(),
        )
        .unwrap();
    let change = change_tree(&ws.scratch("unrelated-build"), "regression");
    let result = revise_without_step(&ws, &base_revision, &base, &change, &all_pass());
    assert!(
        matches!(result, Ok(Revised::Made(_))),
        "an unrelated run must not hold this change: {result:?}"
    );
}

#[test]
fn an_incomplete_legacy_run_with_ambiguous_inputs_holds_a_revision() {
    let ws = Workspace::new();
    let (base_revision, base) = bootstrap(&ws);
    let run = ws.store.allocate_id(IdKind::Run).expect("run id");
    ws.store
        .run_dir(&run)
        .unwrap()
        .append_index(
            &json!({
                "kind":"run", "run":run.as_str(), "build":"old-run", "search":"off"
            })
            .to_string(),
        )
        .unwrap();
    let change = change_tree(&ws.scratch("ambiguous-legacy"), "regression");
    let result = revise_without_step(&ws, &base_revision, &base, &change, &all_pass());
    assert!(
        matches!(&result, Err(ReviseError::Resume { reason }) if reason.contains(run.as_str())),
        "{result:?}"
    );
    assert_eq!(
        ws.store
            .head(&revision_of_snapshot(&changed_snapshot(&ws, &change)))
            .unwrap(),
        None
    );
}
