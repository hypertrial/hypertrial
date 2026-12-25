//! The reports of the loops. Every list is sorted, and the types serialise to a fixed field order, so two runs over the
//! same inputs give the same bytes.

use super::extend::{Kept, NewChecks, Why};
use super::select::{Selection, Tier};
use crate::build::{CutOffPair, Suspected};
use crate::report::Environment;
use hypertrial_contracts::{Cost, Digest, RecordId, RelPath, Revision, Symbol};
use serde::Serialize;
use serde_json::Value;

/// The report of one `revise` run.
///
/// When the changed snapshot has the same digest as the base, `revise` writes nothing, runs no check and calls no model.
/// Then `revision` is the base's revision, `network` is the base's network, and every claim is carried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviseReport {
    /// The revision the change was applied to.
    pub base: Revision,
    /// The revision the new network is at. The base revision when the change left the snapshot unchanged.
    pub revision: Revision,
    /// The digest of the network at `revision`: the new network, or the base network when unchanged.
    pub network: Digest,
    /// The environment the checks behind the report ran under: the runner's when this run ran checks, and the environment
    /// its head recorded when it ran none (a no-op copies its base's, and an already applied change its own). `None` when
    /// the head records none (O88).
    pub environment: Option<Environment>,
    /// How each claim of the base fared.
    pub identity: Identity,
    /// The counted findings, from the decision crate.
    pub findings: Vec<FindingEntry>,
    /// The blocked checks of the claims that pass the gate: a check that broke before the claim's subject had its turn, or
    /// a step that only had to end did not (O108). Not findings, and left out when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked: Vec<UncheckedEntry>,
    /// The gaps in the network's evidence, from the evidence crate. A listing, not a finding.
    pub gaps: Vec<GapEntry>,
    /// How many times the check runner was asked to run a check.
    pub check_runs: usize,
    /// The checks that did not run, with the reason given. Each such check has no result at `revision`.
    pub check_errors: Vec<CheckError>,
    /// What the model calls of this run cost. The loop makes no model call except for orphan matching, which is not
    /// built, so this is zero.
    pub model_cost: Cost,
    /// Whether nothing was run or written, and the report is rebuilt from the stored network. That holds in two cases: the
    /// changed snapshot has the base's digest (a no-op, which reports the base revision), or the changed revision already
    /// had a head committed from this base. `check_runs` is then zero and `check_errors` is empty, because runner errors
    /// are not stored.
    pub already_applied: bool,
    /// Source records whose file is gone, or whose cited lines are not in the new file. The status rule decides their
    /// claims: decision has no hold for a missing source (open decision O24).
    pub missing_sources: Vec<MissingSourceEntry>,
    /// The claims the status rule lapsed: corroborated at the base, observed at the new revision because they no longer
    /// qualify (decision's `Lapsed`). Orphans are not here; they are in `identity.orphans`, also observed. Sorted.
    pub downgraded: Vec<RecordId>,
    /// Places in the base that the repository could not read, in path order.
    pub base_faults: Vec<FaultEntry>,
    /// Places in the changed tree that the repository could not read, in path order.
    pub changed_faults: Vec<FaultEntry>,
    /// The new checks of the step (O95 to O97). Present only when the step ran, so a revise without it has no such key.
    pub new_checks: Option<NewChecksReport>,
    /// The pairs of Sources Disagree that disagree (O97). They are questions, not findings. Empty when the step did not judge them.
    pub suspected: Vec<Suspected>,
}

/// The step of new checks, as a revise reports it (O95 to O97). Every list is in the order the step made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewChecksReport {
    /// The step's run. A `check` of the revision is refused until its `complete` entry is written.
    pub run: RecordId,
    /// The claims the change selects, by tier, then stated before inferred, then identifier.
    pub selected: Vec<SelectedEntry>,
    /// The obligations of the selected claims that the cap left out.
    pub not_asked: usize,
    /// The symbols that step 2 was asked to fill and did not. Each is counted, and no claim is made for it.
    pub not_filled: usize,
    /// The claims that step 2 added, sorted by identifier.
    pub added_claims: Vec<RecordId>,
    /// The checks kept, each with its result at the base and at the changed revision.
    pub checks: Vec<KeptEntry>,
    /// The obligations that gave no kept check, with the reason.
    pub dropped: Vec<DroppedEntry>,
    /// The obligations whose check the model said cannot be expressed, with its reason.
    pub inexpressible: Vec<InexpressibleEntry>,
    /// The stages whose reply was malformed after its repair, in the order they happened.
    pub malformed: Vec<String>,
    /// The changed files with no diff, because one side is not UTF-8 text.
    pub no_diff: Vec<String>,
    /// The claims the status rule lapsed in this revise, so a repeat can print them.
    pub downgraded: Vec<RecordId>,
    /// What the model calls of the step cost, in dollars.
    pub cost_usd: Cost,
    /// The pairs of Sources Disagree whose judgement was kept (O97).
    pub sources_judged: usize,
    /// The pairs of Sources Disagree whose reply was refused as a whole or in its content, or was lost to answers cut off (O106),
    /// so they were not judged. A stop leaves its pairs as `stopped.unfinished` instead.
    pub sources_not_judged: usize,
    /// The pairs lost to answers cut off at the output limit, each with its claims and files (O106). They are counted in
    /// `sources_not_judged`. Left out when there are none, so a report without one keeps its bytes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources_cut_off: Vec<CutOffPair>,
    /// Set when a budget stop or a failed call ended the step.
    pub stopped: Option<StoppedEntry>,
}

/// A claim the change selects, with its tier (1, 2 or 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectedEntry {
    /// The claim.
    pub claim: RecordId,
    /// Its tier.
    pub tier: u8,
}

/// A check the step kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptEntry {
    /// The check.
    pub check: RecordId,
    /// The obligation it discharges.
    pub obligation: RecordId,
    /// The claim the obligation derives from.
    pub claim: RecordId,
    /// Its result at the base.
    pub base_result: RecordId,
    /// Its result at the changed revision.
    pub result: RecordId,
    /// Whether its claim was added by step 2.
    pub added_claim: bool,
}

/// An obligation that gave no kept check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DroppedEntry {
    /// The obligation.
    pub obligation: RecordId,
    /// The check written for it, when one was.
    pub check: Option<RecordId>,
    /// Why: `refused`, `base`, `review`, `not_reviewed`, `malformed`, `no_result`, `unstable` or `no_code_file`.
    pub why: &'static str,
    /// The reason, in words.
    pub reason: String,
}

/// An obligation whose check the model said cannot be expressed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InexpressibleEntry {
    /// The obligation.
    pub obligation: RecordId,
    /// The model's reason.
    pub reason: String,
}

/// Where the step stopped early.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoppedEntry {
    /// The stage that was running.
    pub stage: String,
    /// Why.
    pub reason: String,
    /// The asked obligations of the groups that did not finish.
    pub unfinished: usize,
}

/// A place the repository could not read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct FaultEntry {
    /// The file.
    pub path: String,
    /// The line, when one is known.
    pub line: Option<u32>,
    /// What went wrong.
    pub message: String,
}

/// Why a cited source could not be carried to the new revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    /// The file is not in the new snapshot.
    FileMissing,
    /// The file is there, but the cited lines are not.
    LinesMissing,
    /// The file is there, but the repository cannot read it as text.
    Unreadable,
}

/// A cited source that could not be carried to the new revision, with the claims that cite it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct MissingSourceEntry {
    /// The path the source names.
    pub path: String,
    /// Why it could not be carried.
    pub reason: MissingReason,
    /// The claims that cite it, sorted. They are judged like any other claim and can still be corroborated on their
    /// checks: `decision` has no hold for a missing source (an open decision in `docs/v2-orchestration.md`).
    pub claims: Vec<RecordId>,
}

/// How the claims of the base network fared at the new revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Identity {
    /// Every claim of the base network, sorted.
    pub previous: Vec<RecordId>,
    /// The claims that carried over with a correct `succeeds` edge, sorted. A claim that changed behaviour is carried too.
    pub carried: Vec<RecordId>,
    /// The orphans, sorted by claim. Each says why it did not carry over.
    pub orphans: Vec<OrphanEntry>,
    /// The claims absent from the new network with no orphan reason, sorted.
    pub removed: Vec<RecordId>,
}

/// A claim that did not carry over, with the reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrphanEntry {
    /// The claim of the base network.
    pub claim: RecordId,
    /// The claim's subject in the base network.
    pub subject: Symbol,
    /// Why it did not carry over, sorted.
    pub reasons: Vec<OrphanReasonEntry>,
    /// The checks that passed before and fail now, sorted. A changed check is still listed on its orphan.
    pub behavior_changed: Vec<RecordId>,
    /// The runs of this claim's checks that ended in an error, with the reason. Empty when a rebuilt report has no record
    /// of them (see `ReviseReport::already_applied`).
    pub check_errors: Vec<CheckError>,
}

/// Why a claim's subject cannot be settled at the new revision, as the report states it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AmbiguityEntry {
    /// A module on the subject's path has a star import or a module-level `__getattr__`, which may bind the name.
    DynamicModule {
        /// The file of that module.
        path: RelPath,
    },
    /// The name is re-exported through more imports than the engine follows, or through a cycle.
    TooManyHops,
}

/// One reason a claim did not carry over.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrphanReasonEntry {
    /// The claim's subject does not resolve at the new revision, and the index does not report it as ambiguous.
    SubjectUnresolved,
    /// The claim's subject does not resolve at the new revision because the index cannot settle it. `cause` says why.
    SubjectAmbiguous {
        /// Why the subject cannot be settled.
        cause: AmbiguityEntry,
    },
    /// A check of the claim has no run: the check did not run, so it has no result.
    NotRun {
        /// The check.
        check: RecordId,
    },
    /// A check of the claim ran and its run ended in an error. The loop never produces this today: a run that
    /// errors writes no result and reaches `decision` as a check that did not run, so the reason reported is `NotRun`,
    /// with the error listed under `check_errors`.
    Errored {
        /// The check.
        check: RecordId,
    },
}

/// A counted finding. Not ordered: a `step_changed` finding holds JSON values, which have no order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingEntry {
    /// A claim has checks that passed before and fail now. `decision` raises this for a carried claim and also for an
    /// orphan whose changed check fails.
    BehaviorChanged {
        /// The claim.
        claim: RecordId,
        /// The claim's sentence, copied from its record in the base network and never re-rendered (O81).
        sentence: String,
        /// The checks that changed, sorted.
        checks: Vec<RecordId>,
        /// For each check in `checks`, in the same order: the sentence of the obligation of `claim` that the check
        /// discharges, read in the base network (O81). A check that discharges several of the claim's obligations gives
        /// the one with the lowest identifier. The rule is in `findings_of` in `revise/mod.rs`.
        obligations: Vec<String>,
        /// Whether the claim was added by step 2 of the new checks (O97), so the gate can count it apart. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        added_claim: bool,
    },
    /// A break of one step, reported once for each cause (O108): the blocked checks of the claims that pass the gate with
    /// this cause. The finding names no claim.
    StepChanged {
        /// The operation of the first mismatched step, as its cause gives it.
        operation: String,
        /// The kind of change: `raised`, `returned`, `other_exception`, `missing`, `reading` or `value`.
        change: String,
        /// The exception raised, for `raised` and `other_exception` only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exception: Option<String>,
        /// The group's check: the one whose first mismatch has the lowest position, then the lowest identifier.
        check: RecordId,
        /// The steps of the check's trace as written, up to and including the one that holds the mismatch. A repeat is given
        /// whole.
        steps: Vec<Value>,
        /// The mismatched step's expectation as written, or for `reading` the first mismatched observation as written.
        expected: Value,
        /// The outcome of the call as the log gives it, or for `reading` of the first mismatched observation.
        got: Value,
        /// Whether every claim of the group was added by step 2 of the new checks (O97). Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        added_claim: bool,
    },
}

/// A blocked check of a claim, for one cause (O108). An entry is not a finding: it says that the claim's check could not
/// test the claim, and the cause is the one of the `step_changed` finding that names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct UncheckedEntry {
    /// The claim.
    pub claim: RecordId,
    /// The claim's sentence, copied from its record in the base network (O81).
    pub sentence: String,
    /// The blocked checks of this cause, sorted.
    pub checks: Vec<RecordId>,
    /// For each check in `checks`, in the same order: the sentence of the obligation it stands for, as `FindingEntry` gives.
    pub obligations: Vec<String>,
    /// The operation of the cause.
    pub operation: String,
    /// The kind of change of the cause.
    pub change: String,
    /// The exception of the cause, for `raised` and `other_exception` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception: Option<String>,
    /// Whether the claim was added by step 2 of the new checks (O97). Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub added_claim: bool,
}

/// One gap in the evidence of the network.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GapEntry {
    /// A symbol of the code that no current result that counts as evidence reaches.
    UnreachedSymbol {
        /// The symbol.
        symbol: Symbol,
    },
    /// An obligation that no check discharges.
    ObligationWithoutCheck {
        /// The obligation.
        id: RecordId,
    },
    /// A check that no result evidences, because it did not run or was not stored.
    CheckWithoutResult {
        /// The check.
        id: RecordId,
    },
    /// A claim that derives no obligation.
    ClaimWithoutObligation {
        /// The claim.
        id: RecordId,
    },
}

/// A check that did not run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct CheckError {
    /// The check.
    pub check: RecordId,
    /// The reason the runner gave.
    pub reason: String,
}

/// The report of one `check` run: every check of a network at one revision, run again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    /// The revision checked.
    pub revision: Revision,
    /// The digest of the network at `revision` after the run.
    pub network: Digest,
    /// The environment of the runner the checks ran under. The stored report records it, not the network (O88).
    pub environment: Environment,
    /// How many times the check runner was asked to run a check.
    pub check_runs: usize,
    /// The checks that did not run, with the reason given.
    pub check_errors: Vec<CheckError>,
    /// The claims the status rule corroborated at this revision (decision's `Moved`), including those already corroborated
    /// that still qualify. Sorted.
    pub corroborated: Vec<RecordId>,
    /// The claims that were corroborated and are observed in the network now, because the status rule no longer holds for
    /// them (decision's `Lapsed`), sorted.
    pub downgraded: Vec<RecordId>,
    /// The gaps in the network's evidence, sorted.
    pub gaps: Vec<GapEntry>,
    /// Source records whose file is gone, or whose cited lines are not in it. The status rule decides their claims; decision
    /// has no hold for a missing source (open decision O24).
    pub missing_sources: Vec<MissingSourceEntry>,
}

impl NewChecksReport {
    /// The report of a step: `selection` is what step 1 chose, `not_filled` the symbols step 2 would have filled, `step` what
    /// the groups made, `downgraded` the claims the revise lapsed, and `cost` what the step's model calls cost.
    pub(super) fn of(
        run: &RecordId,
        selection: &Selection,
        not_filled: usize,
        step: &NewChecks,
        downgraded: &[RecordId],
        cost: Cost,
    ) -> Self {
        Self {
            run: run.clone(),
            selected: selection
                .claims
                .iter()
                .map(|selected| SelectedEntry {
                    claim: selected.claim.clone(),
                    tier: match selected.tier {
                        Tier::One => 1,
                        Tier::Two => 2,
                        Tier::Three => 3,
                    },
                })
                .collect(),
            not_asked: selection.not_asked,
            not_filled,
            added_claims: Vec::new(),
            checks: step.checks.iter().map(kept_entry).collect(),
            dropped: step
                .dropped
                .iter()
                .map(|dropped| DroppedEntry {
                    obligation: dropped.obligation.clone(),
                    check: dropped.check.clone(),
                    why: why_name(dropped.why),
                    reason: dropped.reason.clone(),
                })
                .collect(),
            inexpressible: step
                .inexpressible
                .iter()
                .map(|(obligation, reason)| InexpressibleEntry {
                    obligation: obligation.clone(),
                    reason: reason.clone(),
                })
                .collect(),
            malformed: step.malformed.clone(),
            sources_judged: 0,
            sources_not_judged: 0,
            sources_cut_off: Vec::new(),
            no_diff: step.no_diff.clone(),
            downgraded: downgraded.to_vec(),
            cost_usd: cost,
            stopped: step.stopped.as_ref().map(|stopped| StoppedEntry {
                stage: stopped.stage.clone(),
                reason: stopped.reason.clone(),
                unfinished: stopped.unfinished,
            }),
        }
    }
}

fn kept_entry(kept: &Kept) -> KeptEntry {
    KeptEntry {
        check: kept.check.clone(),
        obligation: kept.obligation.clone(),
        claim: kept.claim.clone(),
        base_result: kept.base_result.clone(),
        result: kept.result.clone(),
        added_claim: false,
    }
}

/// The name of a reason in `dropped`, as the report writes it.
fn why_name(why: Why) -> &'static str {
    match why {
        Why::Refused => "refused",
        Why::Base => "base",
        Why::Review => "review",
        Why::NotReviewed => "not_reviewed",
        Why::Malformed => "malformed",
        Why::NoResult => "no_result",
        Why::Unstable => "unstable",
        Why::NoCodeFile => "no_code_file",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn too_many_hops_serializes_as_its_kind() {
        assert_eq!(
            serde_json::to_value(AmbiguityEntry::TooManyHops).expect("json"),
            json!({"kind": "too_many_hops"})
        );
    }

    #[test]
    fn a_star_import_cause_serializes_with_its_path() {
        let cause = AmbiguityEntry::DynamicModule {
            path: RelPath::new("pkg/__init__.py").expect("a path"),
        };
        assert_eq!(
            serde_json::to_value(OrphanReasonEntry::SubjectAmbiguous { cause }).expect("json"),
            json!({
                "kind": "subject_ambiguous",
                "cause": {"kind": "dynamic_module", "path": "pkg/__init__.py"},
            })
        );
    }
}
