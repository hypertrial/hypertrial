//! The build loop, revision 1: stages S0 to S6 of `docs/v2-orchestration.md`. It pins and exports a revision, inventories
//! its files, derives claims, edges, obligations and checks from the model, executes the checks, and writes the network.
//!
//! The model is called through the [`ModelCalls`] port, and every check runs through [`CheckRunner`]. Each stage's
//! output is journaled when the stage completes, so a build that stops at a budget can be resumed by naming its run:
//! completed calls are replayed from the index without a charge, and completed stages are restored without being run again.

pub(crate) mod call;
pub(crate) mod checks;
pub(crate) mod claims;
pub(crate) mod disagree;
mod edges;
pub(crate) mod execute;
pub(crate) mod inventory;
pub(crate) mod journal;
mod missing;
pub(crate) mod obligations;
mod report;
mod search;
pub(crate) mod state;
mod status;
pub(crate) mod stored;

pub use report::{
    BuildReport, CallCounts, CheckCounts, ClaimCounts, ObligationCounts, SearchReport, Stopped,
};
pub use state::{
    CutOffPair, DisagreeInput, Gap, HeldClaim, InconclusiveReason, Rejected, SearchEntry,
    SearchStatus, StageStatus, Survivor, Suspected,
};

use crate::Error as StoreError;
use crate::ports::{CheckRunner, IdKind, ModelCalls, NonceSource};
use crate::prompt::{self, PromptError};
use crate::store::{JournalEntry, RunCalls, RunDir, RunManifest, Store, TransferOutcome};
use hypertrial_contracts::{
    Cost, Digest, InvalidValue, NetworkError, RecordError, RecordId, Revision, Symbol, Text,
};
use hypertrial_decision::DecisionError;
use hypertrial_evidence::EvidenceError;
use hypertrial_repository::RepositoryError;
use inventory::Inventory;
use journal::{Index, Ledger, stage_from_json, stage_to_json};
use serde_json::{Value, json};
use state::{StageOut, State};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

/// Whether the search for useless implementations (V2-007) runs, and how many stub runs it may make. The search costs no
/// model spend, so the cap bounds the harness runs only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Search {
    /// The search does not run. This is the `--no-search` input of the CLI.
    Off,
    /// The search runs when the stub runs it plans do not exceed `max_stub_runs`. Otherwise it is skipped, and the report
    /// says so with the planned count.
    On {
        /// The most stub runs the search may make.
        max_stub_runs: u64,
    },
}

/// Everything a build is given. The build reads nothing else: no clock, no environment, no network.
pub struct BuildInput<'a> {
    /// The top level of the target's Git work tree. It is never written.
    pub repo: &'a Path,
    /// The commit to build, as a full hash.
    pub revision: &'a str,
    /// The package under test: a directory of the target, such as `waiting_queue`.
    pub package: &'a str,
    /// A directory where the build exports the revision. Its `<revision>` subdirectory is replaced on each build.
    pub scratch: &'a Path,
    /// The store of the target.
    pub store: &'a Store,
    /// The state directory the store lives in.
    pub state: &'a Path,
    /// The target's name, as the store was created with it.
    pub target: &'a str,
    /// The run to resume, from an earlier build of this revision and package. `None` starts a new run. A resumed run
    /// keeps its completed calls, stages and checks, and an interrupted call is charged its worst case. A run that
    /// completed is not run or written again. The CLI exposes this as `--resume RUN`.
    pub resume: Option<&'a RecordId>,
    /// The cumulative target spending cap, fixed for this run and its resumes.
    pub max_cost: Cost,
    /// The model port.
    pub models: &'a dyn ModelCalls,
    /// The check port.
    pub checks: &'a dyn CheckRunner,
    /// The nonce source. Each check run takes one.
    pub nonces: &'a dyn NonceSource,
    /// Whether the search for useless implementations runs, and its cap on stub runs.
    pub search: Search,
}

/// The build did not finish, and nothing it did not write is in the store. A budget stop is not an error: it is reported
/// in [`BuildReport::stopped`].
#[derive(Debug)]
#[non_exhaustive]
pub enum BuildError {
    /// The input is not a build the engine can run, such as a package name with dots.
    Input(String),
    /// The repository refused the revision or the export.
    Repository(RepositoryError),
    /// The target has an entry the snapshot cannot represent, such as a symbolic link or a submodule. Phase 1 refuses
    /// such a target, anywhere in its tree.
    UnsupportedEntry {
        /// The path of the entry in the tree.
        path: String,
        /// What the entry is, in words.
        kind: String,
    },
    /// A resumed run's checks would run under another harness or image than the run was started with. Refused before the
    /// first check or stub run of this invocation, so a resume that only replays and finishes is not refused. To finish the
    /// run, resume it under the recorded environment.
    ResumeEnvironment {
        /// The run that was started under the recorded environment.
        run: RecordId,
        /// The harness digest and the image the run's `run` line records.
        recorded: (String, String),
        /// The harness digest and the image of this invocation's runner.
        current: (String, String),
    },
    /// A resume of a run whose first index line is torn. The run never recorded its start, so no call was made and nothing
    /// in it can be resumed. A new build starts over the revision.
    Unstarted {
        /// The run.
        run: RecordId,
    },
    /// A resume of a run whose `run` line records no environment, which is a run started before the environment was
    /// recorded. Such runs are not supported. A fresh build of a revision that already has a head is refused
    /// (`HeadMoved`). Refused before any
    /// call, check or write.
    LegacyRun {
        /// The run that records no environment.
        run: RecordId,
    },
    /// The store refused a read or a write.
    Store(StoreError),
    /// A record the build made did not validate. This is an engine fault, not a model fault.
    Record(String),
    /// The decision rules refused the network.
    Decision(DecisionError),
    /// The evidence rules refused the network.
    Evidence(EvidenceError),
    /// A prompt could not be built.
    Prompt(PromptError),
    /// The journal holds an entry the build cannot read.
    Journal(String),
    /// A completed check in the run's index does not match what its stored run decides, so the resume is refused. `line`
    /// is the 1-based line of the index entry that names the check.
    Index {
        /// The index line, counting from 1.
        line: usize,
        /// What does not match, in words.
        reason: String,
    },
    /// The revision already has a head, and this build may not replace it: it is not a resume of the complete run that
    /// made the head. Such a build is refused before a run is allocated, so nothing is written. The one exception is a
    /// head that appears while the build runs, which is refused at commit; the build's own records then remain.
    HeadMoved {
        /// The revision.
        revision: Revision,
        /// The network at the head.
        head: Digest,
        /// The network this run makes. `None` when the build is refused before it runs, because a fresh build's network is
        /// not known until it has run.
        network: Option<Digest>,
    },
    /// The scratch directory cannot be prepared.
    Scratch {
        /// The directory.
        path: std::path::PathBuf,
        /// The filesystem error.
        source: std::io::Error,
    },
    /// An invariant of the build failed. This is an engine fault.
    Invariant(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(reason) => write!(f, "build input refused: {reason}"),
            Self::ResumeEnvironment {
                run,
                recorded: (harness, image),
                current,
            } => write!(
                f,
                "run {run} was started under harness {harness} and image {image}, and this runner is {} and {}: resume it under the recorded environment to finish it",
                current.0, current.1
            ),
            Self::Unstarted { run } => write!(
                f,
                "run {run} never recorded its first line, so no call was made and the run cannot be resumed: start a new build"
            ),
            Self::LegacyRun { run } => write!(
                f,
                "run {run} records no environment, so it cannot be resumed: runs started before the environment was recorded are not supported, and a fresh build of a revision that already has a head is refused"
            ),
            Self::Repository(error) => write!(f, "repository: {error}"),
            Self::UnsupportedEntry { path, kind } => write!(
                f,
                "the target has {kind} at {path}: a target with a symbolic link or a submodule is refused"
            ),
            Self::Store(error) => write!(f, "store: {error}"),
            Self::Record(reason) => write!(f, "a record did not validate: {reason}"),
            Self::Decision(error) => write!(f, "decision: {error}"),
            Self::Evidence(error) => write!(f, "evidence: {error}"),
            Self::Prompt(error) => write!(f, "prompt: {error:?}"),
            Self::Journal(reason) => write!(f, "journal: {reason}"),
            Self::Index { line, reason } => write!(f, "index line {line}: {reason}"),
            Self::HeadMoved {
                revision,
                head,
                network: Some(network),
            } => write!(
                f,
                "revision {revision} has head {head}, and this run makes {network}, so the head is not moved"
            ),
            Self::HeadMoved {
                revision,
                head,
                network: None,
            } => write!(
                f,
                "revision {revision} has head {head}, and only a resume of the complete run that made it may build it, so the head is not moved"
            ),
            Self::Scratch { path, source } => write!(f, "scratch {}: {source}", path.display()),
            Self::Invariant(reason) => write!(f, "invariant: {reason}"),
        }
    }
}

impl std::error::Error for BuildError {}

/// Why a stage stopped the run: a call that did not reply, or an error. Internal: a stop becomes a report.
#[derive(Debug)]
pub(crate) enum Halt {
    /// The run stopped in a stage, which is not journaled as complete. A resumed build runs the stage again.
    Stop {
        /// The stage that was running.
        stage: &'static str,
        /// Why: the budget, or a call that did not reply.
        reason: String,
    },
    /// A reply still refused as a whole after its repair, in a run that makes such a reply final (`Run::malformed_is_final`).
    /// No request of it is voided. The reused stages pass it up, so the step that called them decides what it drops or ends.
    /// A build never gets it, since its run does not make such a reply final. Items the stage gathered earlier in the same call
    /// are not kept with it. A step that needs them calls the stage per group or per file, and turns this halt into no items
    /// inside the closure it gives `ask_group`.
    Malformed {
        /// The stage that got the reply.
        stage: &'static str,
        /// The refusal of the reply.
        reason: String,
    },
    /// The build failed.
    Failed(BuildError),
}

/// A stage's result: the value, or the reason it stopped.
pub(crate) type Step<T> = Result<T, Halt>;

/// How a stage of a step treats a reply refused as a whole, or a stop (O97). A build ends the stage at either (S9), and its
/// output is lost with it. A step judges what it can: a refused reply is not judged, and the stage goes on with the others.
/// A stop ends the step's stage with what it judged before it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// A build: a refused reply or a stop ends the stage.
    Build,
    /// A step: a refused reply is not judged, and the stage goes on; a stop keeps what was judged before it.
    Step,
}

macro_rules! halt_from {
    ($($source:ty => $variant:expr),* $(,)?) => {
        $(impl From<$source> for Halt {
            fn from(error: $source) -> Self {
                Self::Failed(($variant)(error))
            }
        })*
    };
}

halt_from! {
    BuildError => |error| error,
    StoreError => BuildError::Store,
    RepositoryError => BuildError::Repository,
    PromptError => BuildError::Prompt,
    DecisionError => BuildError::Decision,
    EvidenceError => BuildError::Evidence,
    NetworkError => |error: NetworkError| BuildError::Record(error.to_string()),
    RecordError => |error: RecordError| BuildError::Record(error.to_string()),
    InvalidValue => |error: InvalidValue| BuildError::Record(error.to_string()),
    serde_json::Error => |error: serde_json::Error| BuildError::Record(error.to_string()),
}

/// The context of one build: the ports, the journals, the store and the revision.
pub(crate) struct Run<'a> {
    pub(crate) store: &'a Store,
    pub(crate) models: &'a dyn ModelCalls,
    pub(crate) checks: &'a dyn CheckRunner,
    pub(crate) nonces: &'a dyn NonceSource,
    pub(crate) revision: Revision,
    /// The run's directory, which holds its journal and its index. Its calls are `call-<run>-<n>`.
    pub(crate) dir: RunDir<'a>,
    pub(crate) index: Index,
    /// Calls answered from the index in this invocation.
    pub(crate) replayed: u64,
    /// Whether the search runs, and its cap.
    pub(crate) search: Search,
    /// Whether a reply still malformed after its repair is final: the gather returns `Gathered::Malformed`, voids nothing and
    /// keeps the reply in the index, so a resume refuses it again without a call (O96). A build stops its stage on such a reply
    /// instead (O28), so a build's run has this false.
    pub(crate) malformed_is_final: bool,
    /// The environment this invocation's runner runs under, when a resumed run was started under another.
    pub(crate) mismatch: Option<Mismatch>,
}

/// A resumed run whose recorded environment is not this invocation's runner's.
pub(crate) struct Mismatch {
    run: RecordId,
    recorded: (String, String),
    current: (String, String),
}

impl Run<'_> {
    /// Refuses a check or a stub run when this invocation's runner is not under the environment the run was started with.
    /// Called before the first call to the runner of each check, so nothing is begun for a refused check.
    pub(crate) fn environment_ready(&self) -> Step<()> {
        match &self.mismatch {
            None => Ok(()),
            Some(mismatch) => Err(Halt::Failed(BuildError::ResumeEnvironment {
                run: mismatch.run.clone(),
                recorded: mismatch.recorded.clone(),
                current: mismatch.current.clone(),
            })),
        }
    }
}

/// Opens the run of a step of a revise (O96), in the store. A new run is allocated and its `run` line names `key`, the step's
/// key. A resume names a run whose `run` line names `key`, so another change, package or cap is refused before anything is
/// written. A resumed run whose recorded environment is not the runner's is refused at its first check (`environment_ready`).
#[expect(
    clippy::too_many_arguments,
    reason = "a run must pin both caps alongside its ports and inputs"
)]
pub(crate) fn open_step_run<'a>(
    store: &'a Store,
    models: &'a dyn ModelCalls,
    checks: &'a dyn CheckRunner,
    nonces: &'a dyn NonceSource,
    revision: &Revision,
    changed: &Revision,
    key: &str,
    max_cost: Cost,
    max_new_obligations: usize,
    resume: Option<&RecordId>,
) -> Step<Run<'a>> {
    let run_id = match resume {
        Some(run) => run.clone(),
        None => {
            if let Some(run) = store.unfinished_step(key)? {
                return Err(Halt::Failed(BuildError::Input(format!(
                    "run {run} already started this change; resume explicitly with --resume {run}"
                ))));
            }
            store.allocate_id(IdKind::Run)?
        }
    };
    let dir = store.run_dir(&run_id)?;
    let mut index = Index::open(&dir)?;
    let environment = checks.environment();
    let harness = environment.harness_sha256.to_string();
    let identity = models.identity();
    if resume.is_some() {
        if index.build() != Some((&run_id, key)) {
            return Err(Halt::Failed(BuildError::Input(format!(
                "run {run_id} is not a run of this change, package and cap"
            ))));
        }
        let cap = dir
            .complete_index_entries()?
            .into_iter()
            .find(|entry| entry.get("kind").and_then(Value::as_str) == Some("run"))
            .and_then(|entry| entry.get("max_cost_microdollars").and_then(Value::as_u64));
        if cap != Some(max_cost.micro_dollars()) {
            return Err(Halt::Failed(BuildError::Input(format!(
                "run {run_id} has a different or unrecorded spending cap; refusing resume"
            ))));
        }
        let obligations_cap = dir
            .complete_index_entries()?
            .into_iter()
            .find(|entry| entry.get("kind").and_then(Value::as_str) == Some("run"))
            .and_then(|entry| entry.get("max_new_obligations").and_then(Value::as_u64));
        if obligations_cap != u64::try_from(max_new_obligations).ok() {
            return Err(Halt::Failed(BuildError::Input(format!(
                "run {run_id} has a different or unrecorded obligation cap; refusing resume"
            ))));
        }
        crate::identity::refuse_resume(&dir, &identity)
            .map_err(|reason| Halt::Failed(BuildError::Input(reason)))?;
    } else {
        index.append(
            &dir,
            &json!({
                "kind": "run",
                "run": run_id.as_str(),
                "build": key,
                "max_cost_microdollars": max_cost.micro_dollars(),
                "max_new_obligations": max_new_obligations,
                "operation": "revise",
                "revision_base": revision.as_str(),
                "revision_changed": changed.as_str(),
                "search": "off",
                "environment": {"harness": harness, "image": environment.image_id},
                "model": identity.to_json(),
            }),
        )?;
    }
    let mismatch = match index.environment() {
        Some((recorded_harness, recorded_image))
            if resume.is_some()
                && (recorded_harness, recorded_image)
                    != (harness.as_str(), environment.image_id.as_str()) =>
        {
            Some(Mismatch {
                run: run_id.clone(),
                recorded: (recorded_harness.to_owned(), recorded_image.to_owned()),
                current: (harness.clone(), environment.image_id.clone()),
            })
        }
        _ => None,
    };
    Ok(Run {
        store,
        models,
        checks,
        nonces,
        revision: revision.clone(),
        dir,
        index,
        replayed: 0,
        search: Search::Off,
        mismatch,
        malformed_is_final: true,
    })
}

/// The search setting, as the run's first line records it: `off`, or `on:<cap>`.
fn search_setting(search: Search) -> String {
    match search {
        Search::Off => "off".to_owned(),
        Search::On { max_stub_runs } => format!("on:{max_stub_runs}"),
    }
}

/// The manifest of a run that completed with `network`: what it was made with, what it spent, and the statuses its
/// search-dependent stages reached. It records the models that answered its calls.
pub(crate) fn manifest_of(
    run: &Run<'_>,
    key: &str,
    inventory: &Inventory,
    state: &State,
    ledger: &Ledger,
    network: Digest,
) -> Result<RunManifest, BuildError> {
    // The checks ran under the environment the run's `run` line records, which a resume under another never reaches
    // (`Run::environment_ready`). A run that finishes without a check keeps the environment of its checks. Every run that
    // reaches here has one: a run whose `run` line records none is refused at the start of `build`.
    let Some((harness, image)) = run.index.environment() else {
        return Err(BuildError::Invariant(
            "the run's run line records no environment".to_owned(),
        ));
    };
    let harness_sha256 =
        Digest::from_hex(harness).map_err(|error| BuildError::Invariant(error.to_string()))?;
    let mut models = BTreeSet::new();
    // Only a replied transfer names a model that answered. A refused, failed or not-sent call is journaled as `none` or
    // `unknown`, which are not models.
    for entry in run
        .dir
        .journal_entries_tolerant()
        .map_err(BuildError::Store)?
    {
        if let JournalEntry::Transfer {
            model,
            outcome: TransferOutcome::Replied,
            ..
        } = entry
        {
            models.insert(model);
        }
    }
    let status = json!({
        "search": serde_json::to_value(state.search_status).map_err(serde_error)?,
        "missing_claims": serde_json::to_value(state.missing_status).map_err(serde_error)?,
        "sources_disagree": serde_json::to_value(state.disagree_status).map_err(serde_error)?,
    });
    Ok(RunManifest {
        run: run.dir.id().clone(),
        revision: inventory.revision.clone(),
        package: Text::new(&inventory.package)
            .map_err(|error| BuildError::Invariant(error.to_string()))?,
        build: Digest::from_hex(key).map_err(|error| BuildError::Invariant(error.to_string()))?,
        snapshot: inventory.snapshot.digest(),
        network,
        harness_sha256,
        image_id: image.to_owned(),
        models: models.into_iter().collect(),
        spent: ledger.spent,
        calls: RunCalls {
            attempted: ledger.attempted,
            billed: ledger.billed,
            failed: ledger.failed,
        },
        search: search_setting(run.search),
        status,
    })
}

fn serde_error(error: serde_json::Error) -> BuildError {
    BuildError::Invariant(error.to_string())
}

/// Refuses a build of a revision that has a head, unless it is a resume that can finish at that head. A resume of a run
/// marked complete at the head finishes as it did. A resume of a run that is not marked complete finishes only when its
/// last stage (Sources Disagree) is logged: the replay then makes no call, and `commit` checks that its network is the
/// head, so a crash after the head moved and before the complete entry is recovered. Any other build is refused here.
/// The check reads the store and the run's index only, so a refusal writes nothing to the store: no run is allocated, and
/// no directory or counter changes. The revision was already exported to the scratch directory by the inventory.
fn refuse_over_head(
    input: &BuildInput<'_>,
    revision: &Revision,
    key: &str,
) -> Result<(), BuildError> {
    let Some(head) = input.store.head(revision).map_err(BuildError::Store)? else {
        return Ok(());
    };
    if let Some(run) = input.resume {
        let dir = input.store.run_dir(run).map_err(BuildError::Store)?;
        let index = Index::open(&dir).map_err(into_error)?;
        let finishes = match index.complete() {
            Some(done) => done == head,
            None => index.stage(prompt::sources_disagree::STAGE).is_some(),
        };
        if finishes && index.build() == Some((run, key)) {
            return Ok(());
        }
    }
    Err(BuildError::HeadMoved {
        revision: revision.clone(),
        head,
        network: None,
    })
}

/// Runs the build and returns its report. A budget stop returns a report with `stopped` set; everything written before
/// the stop is in the store, and running the same build again resumes it.
pub fn build(input: &BuildInput<'_>) -> Result<BuildReport, BuildError> {
    let package = package_name(input.package)?;
    // A run whose `run` line records no environment was started before the environment was recorded. Its checks cannot be
    // shown to have run under an environment its manifest would name, so it is refused before any call, check or write.
    if let Some(run) = input.resume {
        let dir = input.store.run_dir(run).map_err(BuildError::Store)?;
        let index = Index::open(&dir).map_err(into_error)?;
        // The run line of a directory names that run. Another run's line is a fault in the store, not a bad argument.
        if let Some((named, _)) = index.build()
            && named != run
        {
            return Err(BuildError::Store(crate::Error::Corrupt {
                path: dir.index_path(),
                reason: format!("the run line names run {named}, not {run}"),
            }));
        }
        if index.build().is_none() {
            // A journal with entries was written by a call, so the run started: an index without a run line is a fault. An
            // index with complete lines and no run line was not written by a build either.
            let journaled = !dir
                .journal_entries_tolerant()
                .map_err(BuildError::Store)?
                .is_empty();
            if journaled || !index.is_empty() {
                return Err(BuildError::Store(crate::Error::Corrupt {
                    path: dir.index_path(),
                    reason: if index.is_empty() {
                        "the journal has entries and the index has no run line".to_owned()
                    } else {
                        "the index has entries and no run line".to_owned()
                    },
                }));
            }
            return Err(BuildError::Unstarted { run: run.clone() });
        }
        if index.environment().is_none() {
            return Err(BuildError::LegacyRun { run: run.clone() });
        }
    }
    let (revision, snapshot) = inventory::export(input.repo, input.revision, input.scratch)?;
    let inventory = Inventory::of(revision, &snapshot, &package)?;
    let key = build_key(&inventory.revision, &package)?;
    refuse_over_head(input, &inventory.revision, &key)?;
    if input.resume.is_none()
        && let Some(run) = input
            .store
            .unfinished_step(&key)
            .map_err(BuildError::Store)?
    {
        return Err(BuildError::Input(format!(
            "run {run} already started this build; resume explicitly with --resume {run}"
        )));
    }
    let run_id = match input.resume {
        Some(run) => run.clone(),
        None => input
            .store
            .allocate_id(IdKind::Run)
            .map_err(BuildError::Store)?,
    };
    let dir = input.store.run_dir(&run_id).map_err(BuildError::Store)?;
    let mut index = Index::open(&dir).map_err(into_error)?;
    let setting = search_setting(input.search);
    let environment = input.checks.environment();
    let harness = environment.harness_sha256.to_string();
    let identity = input.models.identity();
    if input.resume.is_some() {
        if index.build() != Some((&run_id, key.as_str())) {
            return Err(BuildError::Input(format!(
                "run {run_id} is not a run of this revision and package"
            )));
        }
        let cap = dir
            .complete_index_entries()
            .map_err(BuildError::Store)?
            .into_iter()
            .find(|entry| entry.get("kind").and_then(Value::as_str) == Some("run"))
            .and_then(|entry| entry.get("max_cost_microdollars").and_then(Value::as_u64));
        if cap != Some(input.max_cost.micro_dollars()) {
            return Err(BuildError::Input(format!(
                "run {run_id} has a different or unrecorded spending cap; refusing resume"
            )));
        }
        // The search is fixed by the run's first invocation. A resume with another setting would report stages that
        // the first invocation decided otherwise, so it is refused before anything is written.
        if index.search() != Some(setting.as_str()) {
            return Err(BuildError::Input(format!(
                "run {run_id} was started with search {}, not {setting}",
                index.search().unwrap_or("none")
            )));
        }
        // The provider, model and effort are fixed by the run's first invocation (O102). A resume with another is refused
        // before anything is written or sent.
        crate::identity::refuse_resume(&dir, &identity).map_err(BuildError::Input)?;
    } else {
        index
            .append(
                &dir,
                &json!({
                    "kind": "run",
                    "run": run_id.as_str(),
                    "build": key,
                    "max_cost_microdollars": input.max_cost.micro_dollars(),
                    "operation": "build",
                    "search": setting,
                    "environment": {"harness": harness, "image": environment.image_id},
                    "model": identity.to_json(),
                }),
            )
            .map_err(into_error)?;
    }
    // The checks' results are made under the harness and the image the run was started with, and its manifest records
    // them. A runner under another environment is refused at its first check or stub run (`Run::environment_ready`).
    // A resume's `run` line always records an environment: a run without one is refused above.
    let mismatch = match index.environment() {
        Some((recorded_harness, recorded_image))
            if input.resume.is_some()
                && (recorded_harness, recorded_image)
                    != (harness.as_str(), environment.image_id.as_str()) =>
        {
            Some(Mismatch {
                run: run_id.clone(),
                recorded: (recorded_harness.to_owned(), recorded_image.to_owned()),
                current: (harness.clone(), environment.image_id.clone()),
            })
        }
        _ => None,
    };
    let mut run = Run {
        store: input.store,
        models: input.models,
        checks: input.checks,
        nonces: input.nonces,
        revision: inventory.revision.clone(),
        dir,
        index,
        replayed: 0,
        search: input.search,
        mismatch,
        malformed_is_final: false,
    };
    let mut state = State::default();
    for (path, reason) in &inventory.skipped {
        state.rejected.push(Rejected {
            stage: "inventory".to_owned(),
            item: path.to_string(),
            reason: format!("skipped, because it is not UTF-8 text: {reason}"),
            record: None,
        });
    }
    let outcome = pipeline(&mut run, &inventory, &mut state);
    let ledger = run.ledger().map_err(into_error)?;
    match outcome {
        Ok(network) => {
            // The run is complete once its network is written: a resume of it writes nothing, and it is not run again.
            // The manifest is stored before the entry that names it, so a completed run always has one.
            if let (None, Some(digest)) = (run.index.complete(), network) {
                let manifest = manifest_of(&run, &key, &inventory, &state, &ledger, digest)?;
                let stored = input
                    .store
                    .put_run_manifest(&manifest)
                    .map_err(BuildError::Store)?;
                run.index
                    .append(
                        &run.dir,
                        &json!({
                            "kind": "complete",
                            "network": digest.to_string(),
                            "manifest": stored.to_string(),
                        }),
                    )
                    .map_err(into_error)?;
            }
            report::assemble(&run, &state, &ledger, network, None)
        }
        Err(Halt::Stop { stage, reason }) => {
            let stopped = Stopped {
                stage: stage.to_owned(),
                spent: ledger.spent,
                reason,
            };
            report::assemble(&run, &state, &ledger, None, Some(stopped))
        }
        Err(Halt::Malformed { stage, reason }) => Err(BuildError::Invariant(format!(
            "stage {stage} got a final malformed reply, which a build never makes final: {reason}"
        ))),
        Err(Halt::Failed(error)) => Err(error),
    }
}

/// The stages in order. S5, S6 and S7 make no model call. S5 and S6 are never journaled, so a stop cannot fall in them, and
/// S7 is journaled when it completes, as its stub runs are indexed one by one.
fn pipeline(run: &mut Run<'_>, inventory: &Inventory, state: &mut State) -> Step<Option<Digest>> {
    run.stage(prompt::claims_stated::STAGE, state, |run, state| {
        claims::stated(run, inventory, state)
    })?;
    run.stage(prompt::claims_inferred::STAGE, state, |run, state| {
        claims::inferred(run, inventory, state, None)
    })?;
    run.stage(prompt::edges::STAGE, state, |run, state| {
        edges::derive(run, state)
    })?;
    run.stage(prompt::obligations::STAGE, state, |run, state| {
        obligations::derive(run, inventory, state)
    })?;
    run.stage(prompt::fidelity::STAGE, state, |run, state| {
        obligations::judge(run, inventory, state)
    })?;
    run.stage(prompt::checks::STAGE, state, |run, state| {
        checks::propose(run, inventory, state)
    })?;
    execute::run(run, inventory, state)?;
    status::judge(inventory, state)?;
    let planned = search::planned_runs(state);
    let status = match run.search {
        Search::Off => SearchStatus::Off,
        Search::On { max_stub_runs } if planned > max_stub_runs => SearchStatus::Skipped {
            planned,
            cap: max_stub_runs,
        },
        Search::On { .. } => SearchStatus::Ran { runs: planned },
    };
    state.search_status = Some(status);
    // The search and the missing claims (S8), which proposes claims for the search's survivors, run together or not at
    // all. Sources Disagree (S9) does not depend on the search, so it runs under `--no-search` too.
    let searched = matches!(status, SearchStatus::Ran { .. });
    state.missing_status = Some(match status {
        SearchStatus::Ran { .. } => StageStatus::Ran,
        SearchStatus::Off => StageStatus::Off,
        SearchStatus::Skipped { .. } => StageStatus::Skipped,
    });
    if searched {
        run.stage(search::STAGE, state, |run, state| {
            search::run(run, inventory, state)
        })?;
        run.stage(prompt::missing_claim::STAGE, state, |run, state| {
            missing::run(run, inventory, state)
        })?;
    }
    run.stage(prompt::sources_disagree::STAGE, state, |run, state| {
        disagree::run(run, inventory, state, &|_, _| true)
    })?;
    state.disagree_status = Some(StageStatus::Ran);
    status::commit(run, inventory, state).map(Some)
}

impl<'a> Run<'a> {
    /// Runs one stage. A completed stage is restored from its log in the index; otherwise `work` runs, and its output is
    /// logged and indexed before its records are stored.
    pub(crate) fn stage(
        &mut self,
        name: &str,
        state: &mut State,
        work: impl FnOnce(&mut Run<'a>, &State) -> Step<StageOut>,
    ) -> Step<()> {
        let out = match self.index.stage(name) {
            Some(log) => stage_from_json(&self.store.get_log(&log)?)?,
            None => {
                let out = work(self, state)?;
                state.check_written(&out)?;
                let payload = serde_json_canonicalizer::to_vec(&stage_to_json(name, &out)?)
                    .map_err(|error| BuildError::Invariant(error.to_string()))?;
                let log = self.store.put_log(&payload)?;
                self.index.append(
                    &self.dir,
                    &json!({"kind": "stage", "stage": name, "log": log.to_string()}),
                )?;
                out
            }
        };
        // A stage's records are stored when the network is committed, and not here: a claim is written `observed` by its
        // stage and corroborated at commit, so storing it here would leave a superseded object that no network names.
        state.absorb(out)?;
        Ok(())
    }

    /// The ledger of the run's calls, as its journal holds them now.
    pub(crate) fn ledger(&self) -> Step<Ledger> {
        Ledger::read(&self.dir.journal_entries_tolerant()?)
    }

    /// Stores records. Storing a record again writes nothing, so a restored stage may store its records again.
    pub(crate) fn put_records(&self, records: &[hypertrial_contracts::Record]) -> Step<()> {
        for record in records {
            self.store.put_record(record)?;
        }
        Ok(())
    }
}

/// The package name: one dot-free symbol, so that qualified names of the package are unambiguous.
fn package_name(name: &str) -> Result<Symbol, BuildError> {
    let symbol = Symbol::new(name)
        .map_err(|error| BuildError::Input(format!("package {name:?}: {error}")))?;
    if name.contains('.') {
        return Err(BuildError::Input(format!(
            "package {name:?} has a dot in it"
        )));
    }
    Ok(symbol)
}

/// The key of this build. The index of a run names the key it was started for, so a resume with another key is refused.
fn build_key(revision: &Revision, package: &Symbol) -> Result<String, BuildError> {
    let value = json!({
        "format": "hypertrial-build/1",
        "revision": revision.as_str(),
        "package": package.as_str(),
    });
    let bytes = serde_json_canonicalizer::to_vec(&value)
        .map_err(|error| BuildError::Invariant(error.to_string()))?;
    Ok(Digest::of_bytes(&bytes).to_string())
}

fn into_error(halt: Halt) -> BuildError {
    match halt {
        Halt::Failed(error) => error,
        Halt::Malformed { stage, reason } => BuildError::Invariant(format!(
            "stage {stage} got a final malformed reply, which a build never makes final: {reason}"
        )),
        Halt::Stop { stage, reason } => {
            BuildError::Invariant(format!("{stage} stopped before the build began: {reason}"))
        }
    }
}
