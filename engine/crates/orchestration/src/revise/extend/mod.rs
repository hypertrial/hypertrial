//! The new checks of `revise` (O95 to O97): steps 3 to 6 of the step. The obligations the selection asked for are put in
//! groups of one subject, and each group goes through the build's stages and runs. A check is kept only when it passes on the
//! base with its control and witness, its review approves it, and it fails on the changed revision twice, with the base
//! passing in between. Nothing a group wrote is kept until the group is finished, so a stop loses only that group.
//!
//! The step makes model calls through the build's stages, so it runs in a [`Run`] of its own. It reads the base revision
//! for every stage, and the changed revision only for the runs made at it.

#![expect(
    dead_code,
    reason = "the step is not called by revise until commit 4 joins it (O95)"
)]

mod group;
mod runs;
#[cfg(test)]
mod tests;

use crate::Error as StoreError;
use crate::build::inventory::Inventory;
use crate::build::{BuildError, Halt, Run};
use crate::prompt::PromptError;
use hypertrial_contracts::{Obligation, Record, RecordId, Revision};
use hypertrial_repository::{FileChange, RepositoryError, Snapshot};
use std::collections::BTreeMap;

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
            Ok(()) => extension.absorb(out),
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
