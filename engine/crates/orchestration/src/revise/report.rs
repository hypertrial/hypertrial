//! The reports of the loops. Every list is sorted, and the types serialise to a fixed field order, so two runs over the
//! same inputs give the same bytes.

use crate::report::Environment;
use hypertrial_contracts::{Cost, Digest, RecordId, RelPath, Revision, Symbol};
use serde::Serialize;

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

/// A counted finding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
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
    },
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
