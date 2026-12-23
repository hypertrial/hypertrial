//! The new checks of `revise` (O95 to O97): steps 3 to 6 of the step. The obligations the selection asked for are put in
//! groups of one subject, and each group goes through the build's stages and runs. A check is kept only when it passes on the
//! base with its control and witness, its review approves it, and it fails on the changed revision twice, with the base
//! passing in between. Nothing a group wrote is kept until the group is finished, so a stop loses only that group.
//!
//! The step makes model calls through the build's stages, so it runs in a [`Run`] of its own. It reads the base revision
//! for every stage, and the changed revision only for the runs made at it.
//!
//! `revise` opens the run with [`open`], selects with [`select`], runs the groups with [`run`], writes the run's `step` line
//! with [`record`], and completes the run with [`finish`] once its network is committed.

mod group;
mod runs;
#[cfg(test)]
mod tests;

use super::ReviseError;
use super::select::{Analysis, Selection};
use crate::Error as StoreError;
use crate::build::inventory::Inventory;
use crate::build::state::{SearchStatus, StageStatus, State};
use crate::build::{self, BuildError, Halt, Run};
use crate::ports::{CheckRunner, ModelCalls, NonceSource};
use crate::prompt::PromptError;
use crate::store::Store;
use hypertrial_contracts::{Digest, Network, Obligation, Record, RecordId, Revision};
use hypertrial_repository::{Change, FileChange, Language, RepositoryError, Snapshot};
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
) -> Result<Extension, Ended> {
    let mut extension = Extension::default();
    let (groups, unsent) = group::groups(sides, asked);
    extension.report.dropped.extend(unsent);
    let (diffs, no_diff) = group::diffs(sides)?;
    extension.report.no_diff = no_diff;
    for (index, group) in groups.iter().enumerate() {
        let mut out = group::GroupOut::default();
        match group::finish(run, sides, &diffs, index + 1, group, &mut out) {
            Ok(()) => {
                extension.absorb(out);
                extension.groups += 1;
            }
            Err(Ended::Stop { stage, reason }) => {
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

/// The key of a step (O96): the base revision and network, the changed revision and snapshot, the package and the cap. A
/// resume whose run was started with another key is refused, so a changed cap changes nothing that is already paid for.
pub(super) fn key(
    base: &Revision,
    base_network: &Digest,
    changed: &Revision,
    snapshot: &Digest,
    package: &str,
    cap: usize,
) -> Result<String, ReviseError> {
    let value = json!({
        "format": "hypertrial-revise/1",
        "base": {"revision": base.as_str(), "network": base_network.to_string()},
        "revision": changed.as_str(),
        "snapshot": snapshot.to_string(),
        "package": package,
        "max_new_obligations": cap,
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
        key,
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
pub(super) fn failed(ended: Ended, run: &RecordId) -> ReviseError {
    match ended {
        Ended::Unavailable { check, reason } => ReviseError::Unavailable {
            check,
            reason,
            run: Some(run.clone()),
        },
        Ended::Failed(error) => ReviseError::Step {
            run: run.clone(),
            source: Box::new(error),
        },
        Ended::Stop { stage, reason } => ReviseError::Internal(format!(
            "stage {stage} stopped outside the groups: {reason}"
        )),
    }
}

/// Step 1 and the count of step 2 (O95), read from the base network and the change. Returns the selection and how many
/// symbols step 2 would have filled, which this build does not fill (O96). `base` is the base snapshot.
pub(super) fn select(
    extend: &Extend<'_>,
    base: &Snapshot,
    base_network: &Network,
    change: &Change,
    languages: &[&dyn Language],
) -> Result<(Selection, usize), ReviseError> {
    let input = super::select::Input {
        package: extend.package,
        base,
        change,
        languages,
    };
    let analysis = Analysis::new(&input)?;
    let cap = extend.max_new_obligations;
    let selection = analysis.select(base_network, cap, &[]);
    let not_filled = analysis.fill(base_network, &selection, cap).symbols.len();
    Ok((selection, not_filled))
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
        "filled": false,
        "groups": extension.groups,
        "sources": false,
        "stopped": stopped,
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
                &json!({"kind": "stage", "stage": STEP, "log": log.to_string(), "records": digests}),
            )
            .map_err(|halt| ReviseError::Internal(describe(halt))),
    }
}

/// Completes the run of the step once the revise made `network` (O96): stores its manifest, then appends its `complete` entry.
/// Nothing is appended when the run is complete already.
pub(super) fn finish(
    run: &mut Run<'_>,
    key: &str,
    inventory: &Inventory<'_>,
    network: &Digest,
) -> Result<(), ReviseError> {
    if run.index.complete().is_some() {
        return Ok(());
    }
    let state = State {
        search_status: Some(SearchStatus::Off),
        missing_status: Some(StageStatus::Off),
        disagree_status: Some(StageStatus::Off),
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
