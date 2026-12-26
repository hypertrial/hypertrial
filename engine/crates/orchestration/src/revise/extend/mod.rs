//! The new checks of `revise` (O95 to O97): steps 3 to 6 of the step. The obligations the selection asked for are put in
//! groups of one subject, and each group goes through the build's stages and runs. A check is kept when it passes on the
//! base with its control and witness and its review approves it. One that passes on the changed revision is kept; one that
//! fails there is run once more on both revisions, and kept only when the base passes and the change fails again. Nothing a group wrote is kept until the group is finished, so a stop loses only that group.
//!
//! The step makes model calls through the build's stages, so it runs in a [`Run`] of its own. It reads the base revision
//! for every stage, and the changed revision only for the runs made at it.
//!
//! `revise` opens the run with [`open`], selects with [`select`], runs the groups with [`run`], writes the run's `step` line
//! with [`record`], and completes the run with [`finish`] once its network is committed.

mod fill;
mod group;
mod runs;
#[cfg(test)]
mod tests;

use super::ReviseError;
use super::select::{Analysis, Fill, Selection};
use crate::Error as StoreError;
use crate::build::disagree;
use crate::build::inventory::{Inventory, role_of};
use crate::build::state::{CutOffPair, SearchStatus, StageStatus, State, Suspected};
use crate::build::{self, BuildError, Halt, Refusal, Run};
use crate::ports::{CheckRunner, ModelCalls, ModelProvider, NonceSource};
use crate::prompt::{PromptError, sources_disagree};
use crate::store::Store;
use hypertrial_contracts::{
    Digest, Network, Obligation, Record, RecordId, RelPath, Revision, Source, SourceRole, Symbol,
};
use hypertrial_repository::{Change, FileChange, Language, RepositoryError, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The stage name of the step's `step` line. It names the base records the step stored, and its log.
const STEP: &str = "step";

/// What a revise gives the step (O96): the store its run is written to, the model port whose budget stops it, the package the
/// obligations are asked for, the most of them asked, and the run to resume. A revise without the step gives none.
pub struct Extend<'a> {
    /// The store. The run's journal, index and logs are written to it.
    pub store: &'a Store,
    /// The model port. Its budget stops the step.
    pub models: &'a dyn ModelCalls,
    /// The package under review, such as `waiting_queue`.
    pub package: &'a str,
    /// Cumulative target spending cap, pinned for every resume.
    pub max_cost: hypertrial_contracts::Cost,
    /// The most obligations asked for (O95). The rest are counted as not asked.
    pub max_new_obligations: usize,
    /// The run of an earlier attempt to resume: one that ended before its commit, or whose head moved without its `complete`
    /// entry. `None` starts a new run.
    pub resume: Option<&'a RecordId>,
}

/// What the group loop reads of the base and of the change.
pub(super) struct Sides<'a> {
    /// The base snapshot. The requests send its code files, and the base runs read it.
    pub(super) base: &'a Snapshot,
    /// The inventory of the base: its code files, and the file that defines each symbol.
    pub(super) inventory: &'a Inventory<'a>,
    /// The changed snapshot, which the changed runs read.
    pub(super) changed: &'a Snapshot,
    /// The revision of the changed snapshot.
    pub(super) revision: &'a Revision,
    /// The files the change lists, in path order. Their diffs are sent when they are code of the package.
    pub(super) files: &'a [FileChange],
    /// The claim that each obligation of the base derives from.
    pub(super) claims: &'a BTreeMap<RecordId, RecordId>,
}

/// What the loop adds to the changed network and to the base network, and what it reports. Only finished groups are in it.
#[derive(Debug, Default)]
pub(super) struct Extension {
    /// The checks kept, with their discharges, their results at the base and their `evidences` edges. They are at the base.
    pub(super) base: Vec<Record>,
    /// The results of the kept checks at the changed revision, with their `evidences` edges.
    pub(super) changed: Vec<Record>,
    /// The report's list of what was kept, dropped and held back.
    pub(super) report: NewChecks,
    /// The runs of checks the loop asked the runner for, at either revision.
    pub(super) check_runs: usize,
    /// The groups that finished, in order. A stopped step has fewer than it asked.
    pub(super) groups: usize,
    /// Whether the fill ran (O95).
    pub(super) filled: bool,
    /// Whether Sources Disagree ran, whether it finished or a stop ended it (O97).
    pub(super) sources: bool,
    /// The pairs of Sources Disagree that disagree. They are questions, not findings, and the report lists them as `suspected`.
    pub(super) suspected: Vec<Suspected>,
    /// The pairs of Sources Disagree whose judgement was kept (O97).
    pub(super) sources_judged: usize,
    /// The pairs of Sources Disagree whose reply was refused as a whole or in its content, so they were not judged (O97).
    pub(super) sources_not_judged: usize,
    /// The pairs of Sources Disagree lost to answers cut off at the output limit (O106). They are counted in `sources_not_judged`
    /// too, and are not malformed replies.
    pub(super) sources_cut_off: Vec<CutOffPair>,
}

/// The report's `new_checks` (O95 to O97), as the loop decides it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct NewChecks {
    /// The checks kept, in the order the groups finished.
    pub(super) checks: Vec<Kept>,
    /// The obligations that gave no kept check, with the reason.
    pub(super) dropped: Vec<Dropped>,
    /// The obligations that cannot be expressed, with the model's reason.
    pub(super) inexpressible: Vec<(RecordId, String)>,
    /// The stages whose reply was malformed after its repair, by name, in the order they happened.
    pub(super) malformed: Vec<String>,
    /// The changed files that have no diff, because one side is not UTF-8 text.
    pub(super) no_diff: Vec<String>,
    /// Set when a budget stop or a failed call ended the step.
    pub(super) stopped: Option<Stopped>,
}

/// A check kept by the step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Kept {
    /// The check.
    pub(super) check: RecordId,
    /// The obligation it discharges.
    pub(super) obligation: RecordId,
    /// The claim the obligation derives from.
    pub(super) claim: RecordId,
    /// The result of its first run at the base.
    pub(super) base_result: RecordId,
    /// The result of its run at the changed revision.
    pub(super) result: RecordId,
}

/// An obligation the step gave no kept check, with the reason and the check that was asked for, when one was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Dropped {
    /// The obligation.
    pub(super) obligation: RecordId,
    /// The check written for it, when one was.
    pub(super) check: Option<RecordId>,
    /// Why it was dropped.
    pub(super) why: Why,
    /// The reason, in words.
    pub(super) reason: String,
}

/// Why an obligation gave no kept check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Why {
    /// The model's answer for the obligation was refused, or none was given.
    Refused,
    /// The check did not pass on the base with its control and witness, even after the second request.
    Base,
    /// The review refused the check.
    Review,
    /// The review gave no answer for the check, or its answer was cut off.
    NotReviewed,
    /// The reply of its stage was malformed after its repair.
    Malformed,
    /// The check gave no result at the changed revision.
    NoResult,
    /// The check failed at the changed revision once, and did not fail there again with the base passing.
    Unstable,
    /// No code file of the base defines the obligation's subject.
    NoCodeFile,
}

/// The step stopped early: its stage, the reason, and how many asked obligations of the unfinished groups it leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stopped {
    /// The stage that was running.
    pub(super) stage: String,
    /// Why, in words.
    pub(super) reason: String,
    /// The asked obligations of the groups not finished.
    pub(super) unfinished: usize,
}

/// Why the step ended without a commit: a runner that is unavailable, or a fault of the build. A stop is not one: it is
/// reported in [`NewChecks::stopped`].
#[derive(Debug)]
pub(super) enum Ended {
    /// The check runner is unavailable, so the step cannot run its check. Nothing is committed.
    Unavailable {
        /// The check.
        check: RecordId,
        /// The runner's reason.
        reason: String,
    },
    /// A fault of the build or the store.
    Failed(BuildError),
    /// A budget stop or a failed call, which the group loop turns into [`NewChecks::stopped`].
    Stop {
        /// The stage that was running.
        stage: String,
        /// Why.
        reason: String,
    },
}

impl From<Halt> for Ended {
    fn from(halt: Halt) -> Self {
        match halt {
            Halt::Stop { stage, reason } => Self::Stop {
                stage: stage.to_owned(),
                reason,
            },
            Halt::Malformed { stage, reason } => Self::Failed(BuildError::Invariant(format!(
                "stage {stage} got a final malformed reply outside a group: {reason}"
            ))),
            Halt::Failed(error) => Self::Failed(error),
        }
    }
}

impl From<StoreError> for Ended {
    fn from(error: StoreError) -> Self {
        Halt::from(error).into()
    }
}

impl From<BuildError> for Ended {
    fn from(error: BuildError) -> Self {
        Self::Failed(error)
    }
}

impl From<PromptError> for Ended {
    fn from(error: PromptError) -> Self {
        Halt::from(error).into()
    }
}

impl From<RepositoryError> for Ended {
    fn from(error: RepositoryError) -> Self {
        Halt::from(error).into()
    }
}

/// Runs steps 3 to 6 over `asked`, the obligations the selection asked for, in rank order. Returns what the finished groups
/// add. A budget stop ends the loop and is recorded in the report; a runner that is unavailable, or a fault, is an error.
pub(super) fn run(
    run: &mut Run<'_>,
    sides: &Sides<'_>,
    asked: &[&Obligation],
    begin: Extension,
    logged: Option<&Logged>,
) -> Result<Extension, Ended> {
    let mut extension = begin;
    let (groups, unsent) = group::groups(sides, asked);
    extension.report.dropped.extend(unsent);
    let (diffs, no_diff) = group::diffs(sides)?;
    extension.report.no_diff = no_diff;
    // A run whose `step` line is written replays the groups that line counts, and the stop it records. It asks nothing more: a stop
    // is not resumed (O96).
    let limit = match logged {
        Some(logged) => {
            // A complete run finished every group. A stop in a group stage finished fewer than the groups it selected, since the
            // stop is in one of them. A stop in Sources Disagree (step 7) comes after every group (O97). Any other count is not
            // this run, so nothing is replayed or asked (O96). A stop in the fill leaves no group selected for the run, and
            // then none is finished.
            let fits = match &logged.stopped {
                None => logged.groups == groups.len(),
                Some(stopped) if stopped.stage == crate::prompt::sources_disagree::STAGE => {
                    logged.groups == groups.len()
                }
                Some(_) if groups.is_empty() => logged.groups == 0,
                Some(_) => logged.groups < groups.len(),
            };
            if !fits {
                return Err(Ended::Failed(BuildError::Input(format!(
                    "the step line counts {} finished groups, which does not fit the {} selected groups of the run",
                    logged.groups,
                    groups.len()
                ))));
            }
            extension.report.stopped = logged.stopped.clone();
            logged.groups
        }
        None => groups.len(),
    };
    for (index, group) in groups.iter().enumerate().take(limit) {
        let mut out = group::GroupOut::default();
        match group::finish(run, sides, &diffs, index + 1, group, &mut out) {
            Ok(()) => {
                extension.absorb(out);
                extension.groups += 1;
            }
            Err(Ended::Stop { stage, reason }) => {
                // The runs that were made before the stop still count (O96).
                extension.check_runs += out.check_runs;
                let unfinished = groups[index..]
                    .iter()
                    .map(|group| group.obligations.len())
                    .sum();
                extension.report.stopped = Some(Stopped {
                    stage,
                    reason,
                    unfinished,
                });
                break;
            }
            Err(error) => return Err(error),
        }
    }
    // The check runs of the groups a replay does not make include those of a stopped group, which the line counts (O96).
    if let Some(logged) = logged {
        extension.check_runs = logged.check_runs;
    }
    Ok(extension)
}

impl Extension {
    /// Adds what a finished group made.
    fn absorb(&mut self, out: group::GroupOut) {
        self.base.extend(out.base);
        self.changed.extend(out.changed);
        self.report.checks.extend(out.kept);
        self.report.dropped.extend(out.dropped);
        self.report.inexpressible.extend(out.inexpressible);
        self.report.malformed.extend(out.malformed);
        self.check_runs += out.check_runs;
    }
}

/// The `step` line of a run, read back: what the step did when the run was last written (O96).
#[derive(Debug, Clone)]
pub(super) struct Logged {
    /// Whether the fill ran.
    pub(super) filled: bool,
    /// The groups that finished.
    pub(super) groups: usize,
    /// Whether Sources Disagree ran.
    pub(super) sources: bool,
    /// The stop, when a budget stop or a failed call ended the step.
    pub(super) stopped: Option<Stopped>,
    /// The check runs of the step, including those of a stopped group.
    pub(super) check_runs: usize,
}

/// The `step` line of `run`, when it has one. A line is written after the groups, so a run that has one has made its calls.
pub(super) fn logged(run: &Run<'_>) -> Result<Option<Logged>, ReviseError> {
    let Some(digest) = run.index.stage(STEP) else {
        return Ok(None);
    };
    let bytes = run.store.get_log(&digest).map_err(ReviseError::Store)?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| ReviseError::Internal(format!("the step log: {error}")))?;
    // A line without a field is one this build does not write: it cannot be resumed, and a reason is given.
    let missing = |name: &str| ReviseError::Resume {
        reason: format!(
            "the step line has no {name}; it was written by another build of the step and cannot be resumed"
        ),
    };
    let count = |name: &str| -> Result<usize, ReviseError> {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or_else(|| missing(name))
    };
    let stopped = match value.get("stopped") {
        Some(Value::Object(stop)) => Some(Stopped {
            stage: stop
                .get("stage")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("stopped stage"))?
                .to_owned(),
            reason: stop
                .get("reason")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("stopped reason"))?
                .to_owned(),
            unfinished: stop
                .get("unfinished")
                .and_then(Value::as_u64)
                .and_then(|count| usize::try_from(count).ok())
                .ok_or_else(|| missing("stopped count"))?,
        }),
        _ => None,
    };
    Ok(Some(Logged {
        filled: value
            .get("filled")
            .and_then(Value::as_bool)
            .ok_or_else(|| missing("fill flag"))?,
        groups: count("groups")?,
        check_runs: count("check_runs")?,
        sources: value
            .get("sources")
            .and_then(Value::as_bool)
            .ok_or_else(|| missing("sources flag"))?,
        stopped,
    }))
}

/// Identifies one revision step by its base, changed snapshot and package. Caps are recorded separately in the run,
/// so changing one cannot disguise a fresh duplicate and a resume must preserve both caps.
pub(super) fn key(
    base: &Revision,
    base_network: &Digest,
    changed: &Revision,
    snapshot: &Digest,
    package: &str,
    _cap: usize,
) -> Result<String, ReviseError> {
    let value = json!({
        "format": "hypertrial-revise/2",
        "base": {"revision": base.as_str(), "network": base_network.to_string()},
        "revision": changed.as_str(),
        "snapshot": snapshot.to_string(),
        "package": package,
    });
    let bytes = serde_json_canonicalizer::to_vec(&value)
        .map_err(|error| ReviseError::Internal(format!("the step key: {error}")))?;
    Ok(Digest::of_bytes(&bytes).to_string())
}

/// Opens the run of the step at `key`, a new one or the run `extend` resumes. A run that `extend` resumes must be a run of
/// this key, so it is refused before anything is written otherwise.
pub(super) fn open<'a>(
    extend: &Extend<'a>,
    base: &Revision,
    changed: &Revision,
    key: &str,
    checks: &'a dyn CheckRunner,
    nonces: &'a dyn NonceSource,
) -> Result<Run<'a>, ReviseError> {
    build::open_step_run(
        extend.store,
        extend.models,
        checks,
        nonces,
        base,
        changed,
        key,
        extend.max_cost,
        extend.max_new_obligations,
        extend.resume,
    )
    .map_err(|halt| match halt {
        Halt::Failed(BuildError::Input(reason)) => ReviseError::Resume { reason },
        Halt::Failed(BuildError::Store(error)) => ReviseError::Store(error),
        other => ReviseError::Internal(format!("opening the step's run: {}", describe(other))),
    })
}

fn describe(halt: Halt) -> String {
    match halt {
        Halt::Failed(error) => error.to_string(),
        Halt::Stop { stage, reason } => format!("stage {stage} stopped: {reason}"),
        Halt::Malformed { stage, reason } => format!("stage {stage} is malformed: {reason}"),
    }
}

/// The error of a step that ended without a commit, named with its run.
pub(super) fn failed(ended: Ended, run: &RecordId, provider: ModelProvider) -> ReviseError {
    match ended {
        Ended::Unavailable { check, reason } => ReviseError::Unavailable {
            check,
            reason,
            run: Some(run.clone()),
        },
        // A step line that does not fit the run is a resume that cannot go on, and nothing was asked for it.
        Ended::Failed(BuildError::Input(reason)) => ReviseError::Resume { reason },
        Ended::Failed(error) => ReviseError::Step {
            run: run.clone(),
            source: Box::new(error),
            provider,
        },
        Ended::Stop { stage, reason } => ReviseError::Internal(format!(
            "stage {stage} stopped outside the groups: {reason}"
        )),
    }
}

/// What steps 1 and 2 give the step (O95). `selection` is what the groups ask from: the base's selection, or the selection of the
/// base with the fill's records when the fill made any, in which case `network` is that network.
pub(super) struct Planned {
    /// The selection, in `network` when it is `Some` and in the base network otherwise.
    pub(super) selection: Selection,
    /// The base records with the fill's records, when the fill made records.
    pub(super) network: Option<Network>,
    /// The symbols that the fill did not fill, which are counted (O95).
    pub(super) not_filled: usize,
    /// The records of the fill: the claims with an obligation, their obligations, and the sources the stages wrote.
    pub(super) fill: Vec<Record>,
    /// Whether the fill ran.
    pub(super) filled: bool,
    /// Set when a budget stop ended the fill. The step then asks no stored claim.
    pub(super) stopped: Option<Stopped>,
    /// The fill's stage whose reply was malformed, which ended the fill.
    pub(super) malformed: Vec<String>,
}

/// Steps 1 and 2 (O95): selects from the base, fills the symbols with no claim, and selects again with the fill's claims.
/// `base_inventory` is the base's inventory, which the fill's stages read. A fill that is skipped leaves `not_filled` at the
/// count of its symbols.
#[expect(
    clippy::too_many_arguments,
    reason = "the base's inputs of the fill and the change are passed as they are"
)]
pub(super) fn plan(
    extend: &Extend<'_>,
    run: &mut Run<'_>,
    base_inventory: &Inventory<'_>,
    base: &Snapshot,
    base_records: &[Record],
    base_network: &Network,
    change: &Change,
    languages: &[&dyn Language],
    logged: Option<&Logged>,
) -> Result<Planned, ReviseError> {
    if let Some(logged) = logged
        && let Some(stopped) = &logged.stopped
        && matches!(
            stopped.stage.as_str(),
            crate::prompt::claims_inferred::STAGE
                | crate::prompt::obligations::STAGE
                | crate::prompt::fidelity::STAGE
        )
        && (logged.filled || logged.groups != 0)
    {
        return Err(ReviseError::Resume {
            reason: "a fill-stage stop does not fit a completed fill or finished group".to_owned(),
        });
    }
    let input = super::select::Input {
        package: extend.package,
        base,
        change,
        languages,
    };
    let analysis = Analysis::new(&input)?;
    let cap = extend.max_new_obligations;
    let selection = analysis.select(base_network, cap, &[]);
    let Fill { symbols, skipped } = analysis.fill(base_network, &selection, cap);
    let total = symbols.len();
    if skipped || symbols.is_empty() {
        return Ok(Planned {
            selection,
            network: None,
            not_filled: total,
            fill: Vec::new(),
            filled: false,
            stopped: None,
            malformed: Vec::new(),
        });
    }
    // A run whose `step` line says that the fill did not run stopped in it: a resume keeps that stop and asks nothing more (O96).
    if let Some(logged) = logged
        && !logged.filled
    {
        return Ok(Planned {
            selection,
            network: None,
            not_filled: total,
            fill: Vec::new(),
            filled: false,
            stopped: logged.stopped.clone(),
            malformed: Vec::new(),
        });
    }
    let wanted: BTreeSet<Symbol> = symbols.into_iter().collect();
    let unfinished = selection.obligations.len();
    let run_id = run.dir.id().clone();
    let provider = run.models.identity().provider;
    let made = fill::run(run, base_inventory, base_records, &wanted, unfinished)
        .map_err(|ended| failed(ended, &run_id, provider))?;
    if made.stopped.is_some() {
        return Ok(Planned {
            selection,
            network: None,
            not_filled: total,
            fill: Vec::new(),
            filled: false,
            stopped: made.stopped,
            malformed: Vec::new(),
        });
    }
    let joined: Vec<Record> = base_records
        .iter()
        .chain(made.records.iter())
        .cloned()
        .collect();
    let network = super::network_of(&joined)?;
    let filled: Vec<Symbol> = made.filled.iter().cloned().collect();
    let selection = analysis.select(&network, cap, &filled);
    Ok(Planned {
        selection,
        network: Some(network),
        not_filled: total.saturating_sub(made.filled.len()),
        fill: made.records,
        filled: true,
        stopped: None,
        malformed: made.malformed,
    })
}

/// The extension a step begins with: the fill's records and what the fill did.
pub(super) fn begin(planned: &Planned) -> Extension {
    Extension {
        base: planned.fill.clone(),
        filled: planned.filled,
        report: NewChecks {
            stopped: planned.stopped.clone(),
            malformed: planned.malformed.clone(),
            ..NewChecks::default()
        },
        ..Extension::default()
    }
}

/// The obligations of `selection`, looked up in `network`, in the order the selection gives them.
pub(super) fn asked<'n>(network: &'n Network, selection: &Selection) -> Vec<&'n Obligation> {
    let obligations: BTreeMap<&RecordId, &Obligation> = network
        .records()
        .filter_map(|record| match record {
            Record::Obligation(obligation) => Some((&obligation.common.id, obligation)),
            _ => None,
        })
        .collect();
    selection
        .obligations
        .iter()
        .filter_map(|id| obligations.get(id).copied())
        .collect()
}

/// Writes the step's `step` line (O96): the base records of its kept checks become objects that the line names, and the
/// line's log says how far the step got. A line already in the index is kept, and its log must be the one this replay makes.
pub(super) fn record(run: &mut Run<'_>, extension: &Extension) -> Result<(), ReviseError> {
    let mut digests = Vec::with_capacity(extension.base.len());
    for record in &extension.base {
        digests.push(run.store.put_record(record)?.to_string());
    }
    let stopped = match &extension.report.stopped {
        None => Value::Null,
        Some(stopped) => json!({
            "stage": stopped.stage,
            "reason": stopped.reason,
            "unfinished": stopped.unfinished,
        }),
    };
    let payload = json!({
        "filled": extension.filled,
        "groups": extension.groups,
        "check_runs": extension.check_runs,
        "sources": extension.sources,
        "stopped": stopped,
        "records": digests.clone(),
    });
    let bytes = serde_json_canonicalizer::to_vec(&payload)
        .map_err(|error| ReviseError::Internal(format!("the step log: {error}")))?;
    let log = run.store.put_log(&bytes)?;
    match run.index.stage(STEP) {
        Some(existing) if existing == log => Ok(()),
        Some(_) => Err(ReviseError::Internal(
            "the step's replay does not give the step line that its run recorded".to_owned(),
        )),
        None => run
            .index
            .append(
                &run.dir,
                // The records are named by the index as well as by the log: `verify` reads a stage line's records to see them
                // referenced (store/run.rs).
                &json!({"kind": "stage", "stage": STEP, "log": log.to_string(), "records": digests}),
            )
            .map_err(|halt| ReviseError::Internal(describe(halt))),
    }
}

/// What Sources Disagree gave a step: the pairs that disagree, the pairs judged and not judged, and the stop that ended the stage.
pub(super) struct Sources {
    /// The pairs that disagree.
    pub(super) suspected: Vec<Suspected>,
    /// The pairs whose judgement was kept.
    pub(super) judged: usize,
    /// The pairs whose reply was refused as a whole or in its content, so they were not judged.
    pub(super) not_judged: usize,
    /// The pairs lost to answers cut off at the output limit (O106).
    pub(super) cut_off: Vec<CutOffPair>,
    /// The budget stop or failed call that ended the stage, with the pairs it left unjudged as `unfinished`.
    pub(super) stopped: Option<Stopped>,
}

/// The stage's own log, which a resume replays: what the stage kept, before any stop.
#[derive(Serialize, Deserialize)]
struct SourcesLog {
    suspected: Vec<Suspected>,
    judged: usize,
    not_judged: usize,
    left: usize,
    stopped: Option<(String, String)>,
    /// Written only when a pair was lost, so a log from before O106 reads with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cut_off: Vec<CutOffPair>,
}

/// Whether the change asks for Sources Disagree: a document or a test of it changed (O97).
pub(super) fn sources_wanted(changed: &Inventory<'_>, files: &[FileChange]) -> bool {
    let package = changed.package.as_str();
    files.iter().flat_map(group::paths_of).any(|path| {
        matches!(
            role_of(package, &path),
            Some(SourceRole::Doc | SourceRole::Test)
        )
    })
}

/// Step 7 (O97): when a document or a test of the change changed, each pair of stated claims on one subject that cites a changed
/// file is judged again by the build's stage, over `records` at the changed revision. A pair whose source is missing (`missing`) is
/// skipped. Returns `None` when no document or test changed, so the stage does not run.
pub(super) fn sources(
    run: &mut Run<'_>,
    changed: &Inventory<'_>,
    records: &[Record],
    files: &[FileChange],
    missing: &BTreeSet<RecordId>,
) -> Result<Option<Sources>, ReviseError> {
    if !sources_wanted(changed, files) {
        return Ok(None);
    }
    let paths: BTreeSet<RelPath> = files.iter().flat_map(group::paths_of).collect();
    let keep = |one: &Source, two: &Source| {
        (paths.contains(&one.path) || paths.contains(&two.path))
            && !missing.contains(&one.common.id)
            && !missing.contains(&two.common.id)
    };
    let state = State {
        records: records
            .iter()
            .map(|record| (record.id().clone(), record.clone()))
            .collect(),
        ..State::default()
    };
    // The stage's own log holds what it kept, so a resume replays it without a call, a stop included (O97). A refused pair
    // and a stop are final, as in the run's other stages.
    let log = match run.index.stage(sources_disagree::STAGE) {
        Some(log) => {
            let bytes = run.store.get_log(&log)?;
            serde_json::from_slice::<SourcesLog>(&bytes)
                .map_err(|error| ReviseError::Internal(format!("the sources log: {error}")))?
        }
        None => {
            let found = match disagree::pairs(run, changed, &state, &keep, Refusal::Step) {
                Ok(found) => found,
                Err(halt) => {
                    let run_id = run.dir.id().clone();
                    let provider = run.models.identity().provider;
                    return Err(failed(Ended::from(halt), &run_id, provider));
                }
            };
            let log = SourcesLog {
                suspected: found.out.suspected,
                judged: found.judged,
                not_judged: found.not_judged,
                left: found.left,
                stopped: found.stopped,
                cut_off: found.out.sources_cut_off,
            };
            // Do not finalize an incomplete stage. Completed calls remain available for replay.
            if let Some((stage, reason)) = &log.stopped {
                return Err(ReviseError::Stopped {
                    run: run.dir.id().clone(),
                    stage: stage.clone(),
                    reason: reason.clone(),
                    provider: run.models.identity().provider,
                });
            }
            let bytes = serde_json_canonicalizer::to_vec(&log)
                .map_err(|error| ReviseError::Internal(format!("the sources log: {error}")))?;
            let stored = run.store.put_log(&bytes)?;
            run.index
                .append(
                    &run.dir,
                    &json!({"kind": "stage", "stage": sources_disagree::STAGE, "log": stored.to_string()}),
                )
                .map_err(|halt| ReviseError::Internal(describe(halt)))?;
            log
        }
    };
    let stopped = log.stopped.map(|(stage, reason)| Stopped {
        stage,
        reason,
        unfinished: log.left,
    });
    Ok(Some(Sources {
        suspected: log.suspected,
        judged: log.judged,
        not_judged: log.not_judged,
        cut_off: log.cut_off,
        stopped,
    }))
}

/// Completes the run of the step once the revise made `network` (O96): stores its manifest, then appends its `complete` entry.
/// Nothing is appended when the run is complete already.
pub(super) fn finish(
    run: &mut Run<'_>,
    key: &str,
    inventory: &Inventory<'_>,
    network: &Digest,
    sources: bool,
) -> Result<(), ReviseError> {
    if run.index.complete().is_some() {
        return Ok(());
    }
    let state = State {
        search_status: Some(SearchStatus::Off),
        missing_status: Some(StageStatus::Off),
        disagree_status: Some(if sources {
            StageStatus::Ran
        } else {
            StageStatus::Off
        }),
        ..State::default()
    };
    let ledger = run
        .ledger()
        .map_err(|halt| ReviseError::Internal(describe(halt)))?;
    let manifest = build::manifest_of(run, key, inventory, &state, &ledger, *network)
        .map_err(|error| ReviseError::Internal(error.to_string()))?;
    let stored = run.store.put_run_manifest(&manifest)?;
    run.index
        .append(
            &run.dir,
            &json!({"kind": "complete", "network": network.to_string(), "manifest": stored.to_string()}),
        )
        .map_err(|halt| ReviseError::Internal(describe(halt)))
}
